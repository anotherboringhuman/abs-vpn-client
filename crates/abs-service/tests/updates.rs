//! Обновление геобаз с настоящим ядром: негодная база не применяется, верная — работает
//! со следующего подключения. Сервер здесь ненастоящий, интернет не нужен.
//!
//! Загрузка с настоящего сервера: `cargo test -p abs-service --test updates -- --ignored`.
#![cfg(windows)]

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use abs_core::{AppConfig, Secret};
use abs_geo::http::{Dial, Http};
use abs_geo::{Bases, Fetch, GEOIP, GEOSITE, Store, sha256};
use abs_service::core::{self, Paths};
use abs_service::server::Windows;
use abs_service::tunnel::Platform as _;
use abs_service::updates::update;
use serde_json::json;

const DAY: u64 = 24 * 60 * 60 * 1000;
const NOW: u64 = 1_800_000_000_000;

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let next = NEXT.fetch_add(1, Ordering::SeqCst);
        Self(std::env::temp_dir().join(format!("abs-updates-{}-{next}", std::process::id())))
    }

    fn paths(&self) -> Paths {
        Paths {
            downloads: self.0.clone(),
            ..Paths::workspace()
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Server(HashMap<String, Vec<u8>>);

impl Server {
    fn new(geoip: Vec<u8>, geosite: Vec<u8>) -> Self {
        let mut files = HashMap::new();
        for (name, data) in [(GEOIP, geoip), (GEOSITE, geosite)] {
            files.insert(format!("{name}.sha256"), sha256(&data).into_bytes());
            files.insert(name.to_string(), data);
        }
        Self(files)
    }
}

impl Fetch for Server {
    fn get(&self, url: &str, _: u64) -> Result<Vec<u8>, String> {
        let name = url.rsplit('/').next().unwrap_or_default();
        self.0.get(name).cloned().ok_or("нет файла".into())
    }
}

fn own(name: &str) -> Vec<u8> {
    let bytes = std::fs::read(Paths::workspace().assets().join(name)).unwrap_or_default();
    assert!(!bytes.is_empty(), "нет геобаз: node scripts/fetch.mjs");
    bytes
}

/// База и ещё одна категория `new` с одной записью: `value` — содержимое записи.
fn with_new(mut base: Vec<u8>, value: &[u8]) -> Vec<u8> {
    let mut entry = b"\x0a\x03NEW\x12".to_vec();
    entry.push(value.len() as u8);
    entry.extend_from_slice(value);
    base.push(0x0a);
    base.push(entry.len() as u8);
    base.extend(entry);
    base
}

fn using(category: &str) -> Secret<String> {
    Secret::new(
        json!({
            "outbounds": [{ "tag": "x", "protocol": "blackhole" }],
            "routing": { "rules": [{ "domain": [category], "outboundTag": "x" }] }
        })
        .to_string(),
    )
}

fn app() -> AppConfig {
    let Ok(app) = AppConfig::bundled() else {
        panic!("app")
    };
    app
}

#[test]
fn good_base_is_used_from_the_next_connection() {
    let folder = Folder::new();
    let paths = folder.paths();
    let Ok(app) = AppConfig::bundled() else {
        panic!("app")
    };
    let Ok(platform) = Windows::new(paths.clone(), &app) else {
        panic!("platform")
    };
    // Подключились со вшитыми базами.
    assert!(platform.geo().is_ok_and(|g| !g.has("geosite", "new")));
    let server = Server::new(
        own(GEOIP),
        with_new(own(GEOSITE), b"\x08\x02\x12\x07new.com"),
    );
    let said = platform.update_bases(&server, NOW).unwrap_or_default();
    assert!(said.contains("обновились"), "{said}");
    assert_eq!(platform.update_bases(&server, NOW + 1), None, "раз в сутки");
    // Нынешнее подключение, даже если ядро перезапустится, остаётся на прежних.
    assert_eq!(platform.verify(), Ok(()));
    assert!(platform.test(&using("geosite:new")).is_err());
    // Следующее — уже на новых.
    assert!(platform.geo().is_ok_and(|g| g.has("geosite", "new")));
    assert_eq!(platform.verify(), Ok(()));
    assert_eq!(platform.test(&using("geosite:new")), Ok(()));
    // Со скачанными ядро конфиг не приняло — берём вшитые, но только один раз.
    assert!(
        platform
            .spare_geo()
            .is_some_and(|g| !g.has("geosite", "new"))
    );
    assert!(platform.spare_geo().is_none());
    assert!(platform.geo().is_ok_and(|g| g.has("geosite", "new")));
    // Скачанный файл испортился: перед запуском это видно, и дальше работают вшитые.
    let store = Store::new(paths.downloads.clone(), core::BUILD.into());
    let Some(current) = store.current() else {
        panic!("current")
    };
    let path = current.dir.join(GEOSITE);
    let data = std::fs::read(&path).unwrap_or_default();
    assert!(std::fs::write(&path, &data[..data.len() / 2]).is_ok());
    assert!(platform.verify().is_err());
    assert!(platform.geo().is_ok_and(|g| !g.has("geosite", "new")));
    assert_eq!(platform.verify(), Ok(()));
}

#[test]
fn base_refused_by_the_core_is_not_used() {
    // Нынешний конфиг с новой базой не запустится.
    let geoip = with_new(own(GEOIP), b"\x0a\x04\x01\x02\x03\x04\x10\x20");
    let folder = Folder::new();
    let paths = folder.paths();
    let store = Store::new(paths.downloads.clone(), core::BUILD.into());
    let server = Server::new(geoip, own(GEOSITE));
    let running = Some(Secret::new(
        json!({ "outbounds": [{ "protocol": "no-such-protocol" }] }).to_string(),
    ));
    let said = update(&store, &paths, &server, running, &app().geo_aliases, NOW);
    let said = said.unwrap_or_default();
    assert!(said.contains("ядро не приняло"), "{said}");
    assert_eq!(store.current(), None);
    assert!(!store.due(NOW + DAY - 1) && store.due(NOW + DAY));
}

/// Автор базы убрал категорию насовсем, а в JSON владельца она осталась: новая база всё равно
/// применится, как только пройдут три дня. Иначе обновления остановились бы навсегда.
#[test]
fn category_gone_for_good_does_not_stop_updates() {
    let folder = Folder::new();
    let paths = folder.paths();
    let store = Store::new(paths.downloads.clone(), core::BUILD.into());
    // Имя категории в файле — той же длины, поэтому остальной файл цел.
    let mut geosite = own(GEOSITE);
    let Some(at) = geosite.windows(7).position(|w| w == b"\x0a\x05STEAM") else {
        panic!("в базе нет steam")
    };
    geosite[at + 2..at + 7].copy_from_slice(b"STEAN");
    let server = Server::new(own(GEOIP), geosite);
    let ask = |now| {
        let running = Some(using("geosite:steam"));
        update(&store, &paths, &server, running, &app().geo_aliases, now).unwrap_or_default()
    };
    for day in 0..3 {
        let said = ask(NOW + day * DAY);
        assert!(said.contains("подозрительно"), "{said}");
    }
    let said = ask(NOW + 3 * DAY);
    assert!(said.contains("обновились"), "{said}");
    assert!(store.current().is_some());
}

/// Обычная проверка конфига обрезанный файл пропускает: ядро читает его только до нужной
/// категории. Конфиг со всеми категориями — нет.
#[test]
fn everything_makes_the_core_read_the_whole_file() {
    let folder = Folder::new();
    let whole = own(GEOSITE);
    assert!(std::fs::create_dir_all(&folder.0).is_ok());
    assert!(std::fs::write(folder.0.join(GEOIP), own(GEOIP)).is_ok());
    let Ok(everything) = core::geo(&Paths::workspace()).map(|g| g.everything().to_string()) else {
        panic!("geo")
    };
    let everything = Secret::new(everything);
    for (len, fine) in [(whole.len(), true), (whole.len() - 1, false)] {
        assert!(std::fs::write(folder.0.join(GEOSITE), &whole[..len]).is_ok());
        let Ok(bases) = Bases::read(&folder.0) else {
            panic!("bases")
        };
        let paths = Paths::workspace().with(&bases);
        assert_eq!(core::test(&paths, &everything).is_ok(), fine, "{len}");
    }
}

/// Обычные соединения компьютера вместо туннеля.
struct Direct;

impl Dial for Direct {
    fn resolve(&self, host: &str) -> Result<Ipv4Addr, String> {
        (host, 443)
            .to_socket_addrs()
            .map_err(|e| e.to_string())?
            .find_map(|a| match a {
                SocketAddr::V4(a) => Some(*a.ip()),
                SocketAddr::V6(_) => None,
            })
            .ok_or("нет адреса".into())
    }

    fn connect(&self, to: SocketAddr, timeout: Duration) -> Result<TcpStream, String> {
        TcpStream::connect_timeout(&to, timeout).map_err(|e| e.to_string())
    }
}

#[test]
#[ignore = "качает базы из интернета"]
fn real_server() {
    for http in [Http::plain(), Http::through(Direct)] {
        let folder = Folder::new();
        let paths = folder.paths();
        let store = Store::new(paths.downloads.clone(), core::BUILD.into());
        let mut said = Vec::new();
        for day in [0, 1, 3] {
            said.extend(update(
                &store,
                &paths,
                &http,
                None,
                &app().geo_aliases,
                NOW + day * DAY,
            ));
        }
        println!("{}", said.join("\n"));
        let last = said.last().cloned().unwrap_or_default();
        assert!(
            last.contains("обновились") || last.contains("новых нет"),
            "{last}"
        );
    }
}
