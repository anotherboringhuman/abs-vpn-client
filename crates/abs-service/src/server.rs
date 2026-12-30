//! Связывает логику подключения с Windows и обслуживает канал.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::os::windows::io::AsRawHandle as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use abs_core::diagnosis::{Findings, Outcome};
use abs_core::geo::GeoBases;
use abs_core::ipc::{MAX_LINE, Names, RELEASE, Request, RequestError, Response};
use abs_core::prepare::TUN_NAME;
use abs_core::probe::Item;
use abs_core::split::{Package, SPARE_LINK_TAG, Spare};
use abs_core::{AppConfig, Secret};
use abs_geo::{Fetch, Store};
use rustls::ClientConfig;
use windows_sys::Win32::System::IO::CancelIoEx;

use crate::core::{self, Paths, Xray};
use crate::net::{Road, Sites};
use crate::pipe::Listener;
use crate::spare::Door;
use crate::system::{packages, plain_path, tool};
use crate::tunnel::{Engine, Gate, Platform, Probe, Remnant, Timing, Uplink};
use crate::{block, log, net, probing, routing, updates};

/// Столько соединений обслуживаем одновременно: приложению хватает двух.
const MAX_CLIENTS: usize = 32;
/// Раз в столько секунд наблюдателю уходит состояние, даже если оно не менялось:
/// так служба замечает, что приложение закрылось.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// Столько ждём запрос от подключившегося. Приложение присылает его сразу; молчащее
/// соединение не должно занимать место вечно.
pub const REQUEST_TIME: Duration = Duration::from_secs(5);

pub struct Windows {
    paths: Paths,
    sites: Sites,
    tls: Arc<ClientConfig>,
    /// Адрес сайта проверки, узнанный через туннель: пригодится, когда DNS мимо туннеля закрыт.
    known: Mutex<Option<Ipv4Addr>>,
    /// Скачанные геобазы.
    store: Store,
    /// Файлы ядра и геобазы нынешнего подключения.
    chosen: Mutex<Paths>,
    /// Конфиг, с которым ядро запущено: им проверяются новые геобазы.
    running: Mutex<Option<Secret<String>>>,
    app: AppConfig,
    /// DNS, когда выбраны программы. Не открылся — при обрыве программы без VPN останутся без
    /// адресов сайтов.
    door: Option<Door>,
    /// Как шли запросы через туннель с запуска ядра.
    probes: Mutex<Probes>,
    /// Нынешнее ядро отдаёт запросы DNS службе. Туннель тогда проверяем разделом `dns` из подписки
    /// напрямую: дверь ответила бы и без VPN.
    switched: AtomicBool,
}

/// Запросы через туннель, пока подключаемся.
#[derive(Default)]
struct Probes {
    /// Чем кончились неудачные и сколько их.
    missed: BTreeMap<String, u32>,
    /// Чем кончился последний неудачный.
    last: String,
    passed: Option<net::Passed>,
}

impl std::fmt::Display for Probes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some(passed) = &self.passed {
            let (dns, total) = (passed.dns.as_millis(), passed.total.as_millis());
            write!(f, "; удачный запрос {total}, из них DNS {dns}")?;
            if let Some(why) = &passed.instead {
                write!(f, "; открылся второй сайт проверки, первый — нет ({why})")?;
            }
        }
        for (why, count) in &self.missed {
            write!(f, "; {why} ×{count}")?;
        }
        Ok(())
    }
}

impl Windows {
    pub fn new(paths: Paths, app: &AppConfig) -> Result<Self, String> {
        let tls = abs_probe::tls_config()?;
        let dial =
            |ip, time| net::connect_outside(TUN_NAME, ip, 443, time).map_err(std::io::Error::other);
        let door = Door::new(Box::new(net::way_to_dns), Box::new(dial), Arc::clone(&tls))
            .map_err(|why| log::write(&why))
            .ok();
        Ok(Self {
            door,
            switched: AtomicBool::new(false),
            probes: Mutex::default(),
            store: Store::new(paths.downloads.clone(), core::BUILD.into()),
            chosen: Mutex::new(paths.clone()),
            running: Mutex::new(None),
            app: app.clone(),
            paths,
            sites: Sites::new(app).ok_or("probe в config/app.json: не адрес")?,
            tls,
            known: Mutex::new(None),
        })
    }

    /// Дорога к разделу `dns` через наш адаптер. С выбором программ спрашиваем его напрямую: дверь
    /// ответила бы и без VPN. `None` — адаптера нет.
    fn road(&self) -> Option<Road> {
        Some(Road {
            index: net::tun_index(TUN_NAME)?,
            dns: if self.switched.load(Ordering::SeqCst) {
                net::panel_dns()
            } else {
                net::TUN_DNS
            },
            tls: Arc::clone(&self.tls),
        })
    }

    fn chosen(&self) -> Paths {
        self.chosen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Самые новые из проверенных геобаз: скачанные или, если их нет, вшитые.
    fn newest(&self) -> Paths {
        self.store
            .current()
            .map(|bases| self.paths.with(&bases))
            .filter(|paths| core::geo(paths).is_ok())
            .unwrap_or_else(|| self.paths.clone())
    }

    /// Проверяет, не вышли ли новые геобазы. Ответ — строка для журнала, `None` — ещё рано.
    pub fn update_bases(&self, fetch: &dyn Fetch, now_ms: u64) -> Option<String> {
        let running = self
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let aliases = &self.app.geo_aliases;
        let result = updates::update(&self.store, &self.paths, fetch, running, aliases, now_ms)?;
        // Под замком: подключение не выберет папку, которую сейчас удалят.
        let chosen = self.chosen.lock().unwrap_or_else(PoisonError::into_inner);
        self.store.clean(&[chosen.assets()]);
        Some(result)
    }
}

impl Platform for Windows {
    type Core = Xray;

    fn uplink(&self) -> Uplink {
        net::uplink(TUN_NAME)
    }

    fn rival(&self) -> String {
        net::rival().map_or_else(String::new, |who| format!(": {who}"))
    }

    fn remnant(&self) -> Remnant {
        net::remnant(TUN_NAME, core::is_left())
    }

    fn rename(&self) {
        net::rename();
    }

    fn online(&self) -> bool {
        net::online(TUN_NAME)
    }

    fn changes(&self) -> u64 {
        net::changes()
    }

    fn others(&self) -> u64 {
        net::others()
    }

    fn place(&self) -> u64 {
        net::place(TUN_NAME)
    }

    fn gate(&self) -> Gate {
        let known = *self.known.lock().unwrap_or_else(PoisonError::into_inner);
        net::gate(TUN_NAME, &self.sites.main, known)
    }

    fn block(&self) -> Result<(), String> {
        let service = std::env::current_exe().map_err(|e| format!("путь службы: {}", e.kind()))?;
        let count = block::install(&block::Target {
            core: &self.paths.xray,
            service: &service,
            tunnel: net::tun_luid(TUN_NAME),
        })?;
        log::write(&format!("Kill Switch: стоит правил: {count}"));
        Ok(())
    }

    fn unblock(&self) -> Result<(), String> {
        block::remove().map(|_| ())
    }

    fn blocked(&self) -> bool {
        // При запуске Windows брандмауэр может быть ещё не готов: спрашиваем несколько раз.
        for _ in 0..10 {
            match block::is_on() {
                Ok(on) => return on,
                Err(why) => log::write(&format!("Kill Switch: проверить не удалось ({why})")),
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        // Не узнали. Лучше лишняя кнопка «Отключить блокировку», чем закрытый интернет без неё.
        true
    }

    fn verify(&self) -> Result<(), String> {
        core::verify(&self.chosen())
    }

    fn geo(&self) -> Result<GeoBases, String> {
        let mut chosen = self.chosen.lock().unwrap_or_else(PoisonError::into_inner);
        let paths = self.newest();
        let geo = core::geo(&paths)?;
        *chosen = paths;
        Ok(geo)
    }

    fn spare_geo(&self) -> Option<GeoBases> {
        let mut chosen = self.chosen.lock().unwrap_or_else(PoisonError::into_inner);
        if chosen.assets() == self.paths.assets() {
            return None;
        }
        let geo = core::geo(&self.paths).ok()?;
        *chosen = self.paths.clone();
        Some(geo)
    }

    fn test(&self, config: &Secret<String>) -> Result<(), String> {
        core::test(&self.chosen(), config)
    }

    fn spawn(&self, config: &Secret<String>) -> Result<Xray, String> {
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = Some(config.clone());
        let switched = config.expose().contains(SPARE_LINK_TAG);
        self.switched.store(switched, Ordering::SeqCst);
        net::forget_tun();
        *self.probes.lock().unwrap_or_else(PoisonError::into_inner) = Probes::default();
        match named(config, &net::take_name(TUN_NAME)) {
            Some(config) => core::spawn(&self.chosen(), &config),
            None => core::spawn(&self.chosen(), config),
        }
    }

    fn probe(&self) -> Probe {
        let Some(road) = self.road() else {
            let mut probes = self.probes.lock().unwrap_or_else(PoisonError::into_inner);
            probes.last = "адаптера VPN нет".into();
            return Probe::NotYet;
        };
        let known = *self.known.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = net::probe(&road, &self.sites, known);
        let mut probes = self.probes.lock().unwrap_or_else(PoisonError::into_inner);
        match answer {
            Ok(passed) => {
                // Адрес запоминаем только у первого сайта: его же спрашивает `gate`.
                if passed.instead.is_none() {
                    *self.known.lock().unwrap_or_else(PoisonError::into_inner) = Some(passed.ip);
                }
                probes.passed.get_or_insert(passed);
                Probe::Ok
            }
            Err(why) => {
                probes.last.clone_from(&why);
                *probes.missed.entry(why).or_default() += 1;
                Probe::NotYet
            }
        }
    }

    fn examine(&self) -> Option<Findings> {
        let split = self.switched.load(Ordering::SeqCst);
        let known = *self.known.lock().unwrap_or_else(PoisonError::into_inner);
        Some(net::examine(&self.road()?, split, &self.sites, known))
    }

    fn windows_dns(&self) -> Option<Outcome> {
        // Служба в дороге не участвует: та же дорога уже проверена в `probe`.
        if !self.switched.load(Ordering::SeqCst) {
            return None;
        }
        Some(net::windows_dns(net::tun_index(TUN_NAME)?, &self.sites))
    }

    fn probes(&self) -> String {
        let probes = self.probes.lock().unwrap_or_else(PoisonError::into_inner);
        probes.to_string()
    }

    fn missed(&self) -> String {
        let probes = self.probes.lock().unwrap_or_else(PoisonError::into_inner);
        probes.last.clone()
    }

    fn cleanup(&self) {
        net::forget_tun();
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = None;
        // Внезапно остановленное ядро не чистит кэш DNS: в нём остались ответы из туннеля.
        let _ = std::process::Command::new(tool("ipconfig.exe"))
            .arg("/flushdns")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags_no_window()
            .status();
    }

    fn adapter(&self) -> bool {
        net::tun_luid(TUN_NAME).is_some()
    }

    fn home(&self) -> String {
        // Служба, ядро и само приложение лежат в одной папке. Регистр букв ядру важен,
        // поэтому спрашиваем настоящее имя папки.
        std::env::current_exe()
            .ok()
            .and_then(|exe| plain_path(exe.parent()?))
            .unwrap_or_default()
    }

    fn packages(&self) -> Vec<Package> {
        packages()
    }

    fn spare(&self) -> Option<Spare> {
        self.door.as_ref().map(Door::spare)
    }

    fn open_spare(&self, open: bool) {
        let Some(door) = self.door.as_ref().filter(|door| door.set_open(open)) else {
            return;
        };
        let [answered, silent, crowded] = door.tally();
        if open {
            log::write("запасной DNS включён: VPN не отвечает");
        } else {
            log::write(&format!(
                "запасной DNS выключен: мимо VPN ответов {answered}, без ответа {silent}, не поместилось {crowded}"
            ));
        }
    }

    fn spare_asked(&self) -> bool {
        self.door.as_ref().is_some_and(Door::asked)
    }

    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }

    fn log(&self, message: &str) {
        log::write(message);
    }
}

/// Конфиг, в котором адаптер назван иначе. `None` — имя обычное, менять нечего.
fn named(config: &Secret<String>, name: &str) -> Option<Secret<String>> {
    if name == TUN_NAME {
        return None;
    }
    let mut value: serde_json::Value = serde_json::from_str(config.expose()).ok()?;
    for inbound in value.get_mut("inbounds")?.as_array_mut()? {
        if inbound.get("protocol").and_then(|p| p.as_str()) != Some("tun") {
            continue;
        }
        let settings = inbound.get_mut("settings")?.as_object_mut()?;
        for key in ["name", "desc"] {
            settings.insert(key.into(), name.into());
        }
    }
    Some(Secret::new(value.to_string()))
}

trait NoWindow {
    fn creation_flags_no_window(&mut self) -> &mut Self;
}

impl NoWindow for std::process::Command {
    fn creation_flags_no_window(&mut self) -> &mut Self {
        use std::os::windows::process::CommandExt as _;
        self.creation_flags(0x0800_0000)
    }
}

/// Строка запроса: до перевода строки, не длиннее `MAX_LINE`.
fn read_line(pipe: &mut File) -> Option<String> {
    let mut line = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = pipe.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        if let Some(end) = chunk[..read].iter().position(|b| *b == b'\n') {
            line.extend_from_slice(&chunk[..end]);
            return String::from_utf8(line).ok();
        }
        line.extend_from_slice(&chunk[..read]);
        if line.len() > MAX_LINE {
            return None;
        }
    }
}

/// Строка от клиента. Не пришла за `time` — чтение прерывается.
fn read_within(pipe: &mut File, time: Duration) -> Option<String> {
    let done = Arc::new(AtomicBool::new(false));
    if let Ok(twin) = pipe.try_clone() {
        let done = Arc::clone(&done);
        let _ = std::thread::Builder::new()
            .name("client-timeout".into())
            .spawn(move || {
                let deadline = Instant::now() + time;
                while !done.load(Ordering::SeqCst) {
                    if Instant::now() >= deadline {
                        // SAFETY: хэндл принадлежит этому потоку и жив до конца замыкания.
                        // Прерывает чтение, которое сейчас ждёт на этом соединении.
                        unsafe { CancelIoEx(twin.as_raw_handle(), std::ptr::null()) };
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
    }
    let line = read_line(pipe);
    done.store(true, Ordering::SeqCst);
    line
}

fn send(pipe: &mut File, response: &Response) -> bool {
    let Ok(mut text) = serde_json::to_string(response) else {
        return false;
    };
    text.push('\n');
    pipe.write_all(text.as_bytes()).is_ok()
}

/// Ядро для проверки задержек: живёт, пока приложение держит соединение.
fn serve_probe(pipe: &mut File, items: &[Item], paths: &Paths) {
    let core = match probing::start(paths, items) {
        Ok(core) => core,
        Err(code) => {
            if send(pipe, &Response::Error { code }) {
                let _ = pipe.sync_all();
            }
            return;
        }
    };
    let ready = Response::Probe {
        port: core.port,
        password: core.password.clone(),
    };
    if send(pipe, &ready) {
        // Приложение больше ничего не присылает: чтение кончится, когда оно закроет соединение.
        let _ = read_within(pipe, probing::LIFETIME);
    }
}

fn serve_client(mut pipe: File, engine: &Engine<Windows>) {
    let Some(line) = read_within(&mut pipe, REQUEST_TIME) else {
        return;
    };
    let response = match serde_json::from_str::<Request>(&line) {
        Err(_) => Response::Error {
            code: RequestError::BadRequest,
        },
        Ok(Request::Version {}) => Response::Version {
            service: env!("CARGO_PKG_VERSION").into(),
            xray: core::XRAY_VERSION.into(),
        },
        Ok(Request::Watch {}) => {
            let mut revision = None;
            loop {
                let status = engine.wait_change(revision, HEARTBEAT);
                revision = Some(status.revision);
                if !send(&mut pipe, &Response::Status(status)) {
                    return;
                }
            }
        }
        Ok(Request::Probe { items }) => {
            serve_probe(&mut pipe, &items, &engine.platform().paths);
            return;
        }
        // В настоящем релизе этой команды нет.
        Ok(Request::Route { config, host, ip }) if !RELEASE => {
            let platform = engine.platform();
            let paths = platform.newest();
            match routing::check(&paths, &platform.app, &config, &host, ip) {
                Ok(hits) => Response::Route { hits },
                Err(code) => Response::Error { code },
            }
        }
        Ok(Request::MuteDns { on }) if !RELEASE => {
            if let Some(door) = &engine.platform().door {
                door.mute(on);
            }
            Response::Ok
        }
        Ok(Request::RenameAdapter {}) if !RELEASE => {
            net::rename();
            Response::Ok
        }
        Ok(request) => engine.handle(request),
    };
    if send(&mut pipe, &response) {
        // Дожидаемся, пока приложение дочитает ответ.
        let _ = pipe.sync_all();
    }
}

/// Принимает соединения, пока жив процесс.
pub fn serve(engine: &Engine<Windows>, names: &Names) {
    let clients = Arc::new(AtomicUsize::new(0));
    loop {
        let mut listener = match Listener::new(names.pipe) {
            Ok(listener) => listener,
            Err(e) => {
                log::write(&format!("канал не создан ({}), повтор через 5 с", e.kind()));
                std::thread::sleep(Duration::from_secs(5));
                continue;
            }
        };
        log::write("канал готов");
        loop {
            let pipe = match listener.accept() {
                Ok(pipe) => pipe,
                Err(e) => {
                    log::write(&format!("канал: соединение не принято ({})", e.kind()));
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            };
            if clients.fetch_add(1, Ordering::SeqCst) >= MAX_CLIENTS {
                clients.fetch_sub(1, Ordering::SeqCst);
                continue;
            }
            let (engine, counter) = (engine.clone(), Arc::clone(&clients));
            let spawned = std::thread::Builder::new()
                .name("client".into())
                .spawn(move || {
                    serve_client(pipe, &engine);
                    counter.fetch_sub(1, Ordering::SeqCst);
                });
            if spawned.is_err() {
                clients.fetch_sub(1, Ordering::SeqCst);
            }
        }
    }
}

/// Собирает службу: журнал, платформа, логика. `installed` — файлы ядра рядом со службой.
pub fn engine(paths: Paths) -> Result<Engine<Windows>, String> {
    let app = AppConfig::bundled().map_err(|e| e.to_string())?;
    let platform = Windows::new(paths, &app)?;
    if let Err(why) = net::watch_changes() {
        log::write(&why);
    }
    Ok(Engine::new(platform, app, Timing::default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_adapter_gets_another_name() {
        let tun = abs_core::prepare::tun_inbound(abs_core::prepare::Platform::Windows);
        let other = serde_json::json!({ "protocol": "socks", "settings": { "name": "x" } });
        let config = serde_json::json!({ "inbounds": [tun, other], "outbounds": [{ "tag": "a" }] });
        let text = Secret::new(config.to_string());
        assert!(named(&text, TUN_NAME).is_none());
        let renamed = named(&text, "ABS VPN 2").map(|c| c.expose().clone());
        let mut wanted = config;
        wanted["inbounds"][0]["settings"]["name"] = "ABS VPN 2".into();
        wanted["inbounds"][0]["settings"]["desc"] = "ABS VPN 2".into();
        assert_eq!(renamed, Some(wanted.to_string()));
    }

    #[test]
    fn probes_are_told_without_addresses() {
        let mut probes = Probes::default();
        assert_eq!(probes.to_string(), "");
        probes
            .missed
            .insert("DNS: нет ответа (timed out)".into(), 2);
        probes.passed = Some(net::Passed {
            ip: Ipv4Addr::new(192, 0, 2, 7),
            dns: Duration::from_millis(120),
            total: Duration::from_millis(300),
            instead: None,
        });
        assert_eq!(
            probes.to_string(),
            "; удачный запрос 300, из них DNS 120; DNS: нет ответа (timed out) ×2"
        );
        if let Some(passed) = &mut probes.passed {
            passed.instead = Some("TLS: соединение закрыто".into());
        }
        assert!(
            probes
                .to_string()
                .contains("второй сайт проверки, первый — нет (TLS: соединение закрыто)")
        );
    }
}
