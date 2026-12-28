//! Битая, обрезанная, подменённая и подозрительная база не применяется; верная — только после
//! проверки ядром. Базы настоящие (`core/geo`, их качает `node scripts/fetch.mjs`), сервер — нет.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use abs_core::geo::inspect;
use abs_geo::{Bases, Fetch, GEOIP, GEOSITE, Step, Store, sha256};

const DAY: u64 = 24 * 60 * 60 * 1000;
const NOW: u64 = 1_800_000_000_000;

fn bundled() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core/geo")
}

fn own(name: &str) -> Vec<u8> {
    match std::fs::read(bundled().join(name)) {
        Ok(bytes) => bytes,
        Err(e) => panic!("нет геобаз ({name}: {e}). Сначала: node scripts/fetch.mjs"),
    }
}

/// Своя папка на каждый тест; удаляется в конце.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!(
            "abs-geo-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::SeqCst)
        );
        Self(std::env::temp_dir().join(name))
    }

    fn store(&self) -> Store {
        Store::new(self.0.clone(), "сборка 1".into())
    }

    fn folders(&self) -> usize {
        std::fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().is_dir())
            .count()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Сервер с заданными файлами. Помнит, что у него просили.
#[derive(Default)]
struct Server {
    files: HashMap<String, Vec<u8>>,
    asked: RefCell<Vec<String>>,
}

impl Server {
    fn new(geoip: Vec<u8>, geosite: Vec<u8>) -> Self {
        let mut server = Self::default();
        for (name, data) in [(GEOIP, geoip), (GEOSITE, geosite)] {
            let sum = format!("{}  release/{name}\n", sha256(&data));
            server.files.insert(format!("{name}.sha256"), sum.into());
            server.files.insert(name.into(), data);
        }
        server
    }

    fn put(mut self, name: &str, data: Vec<u8>) -> Self {
        self.files.insert(name.into(), data);
        self
    }
}

impl Fetch for Server {
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, String> {
        let name = url.rsplit('/').next().unwrap_or_default();
        let from = if name.starts_with(GEOSITE) {
            "https://github.com/anotherboringhuman/roscomvpn-geosite/"
        } else {
            "https://github.com/hydraponique/roscomvpn-geoip/"
        };
        assert!(url.starts_with(from), "{url}");
        self.asked.borrow_mut().push(name.into());
        let data = self.files.get(name).cloned().ok_or("нет файла")?;
        if data.len() as u64 > limit {
            return Err("файл слишком большой".into());
        }
        Ok(data)
    }
}

/// Запись protobuf: поле с длиной.
fn field(number: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![number << 3 | 2];
    let mut len = data.len();
    while len >= 0x80 {
        out.push((len & 0x7f) as u8 | 0x80);
        len >>= 7;
    }
    out.push(len as u8);
    out.extend_from_slice(data);
    out
}

/// Настоящая база и ещё одна категория.
fn with_category(mut base: Vec<u8>, name: &str) -> Vec<u8> {
    let domain = [vec![0x08, 0x02], field(2, b"example.com")].concat();
    let entry = [field(1, name.as_bytes()), field(2, &domain)].concat();
    base.extend(field(1, &entry));
    base
}

fn ready(step: Step) -> abs_geo::Candidate {
    match step {
        Step::Ready(candidate) => candidate,
        other => panic!("ждали новую базу, а вышло {other:?}"),
    }
}

fn failed(step: Step) -> String {
    match step {
        Step::Failed(why) => why,
        other => panic!("ждали отказ, а вышло {other:?}"),
    }
}

#[test]
fn nothing_new_downloads_only_the_sums() {
    let folder = Folder::new();
    let (store, server) = (folder.store(), Server::new(own(GEOIP), own(GEOSITE)));
    assert!(matches!(store.check(&bundled(), &server, NOW), Step::Same));
    let asked = server.asked.borrow().join(" ");
    assert_eq!(asked, "geoip.dat.sha256 geosite.dat.sha256");
    assert_eq!(store.current(), None);
    // До завтра больше не спрашиваем.
    assert!(matches!(
        store.check(&bundled(), &server, NOW + DAY - 1),
        Step::NotDue
    ));
    assert!(store.due(NOW + DAY));
    // Часы перевели назад на годы: не ждём, пока они нагонят.
    assert!(store.due(NOW - 300 * DAY));
}

#[test]
fn new_base_works_only_after_the_core_agrees() {
    let folder = Folder::new();
    let store = folder.store();
    let new = with_category(own(GEOSITE), "NEW");
    let server = Server::new(own(GEOIP), new.clone());
    let candidate = ready(store.check(&bundled(), &server, NOW));
    // Неизменившийся файл не качаем.
    assert!(!server.asked.borrow().contains(&GEOIP.to_string()));
    assert!(candidate.everything.contains("geosite:new"));
    assert_eq!(store.current(), None, "ядро ещё не ответило");
    // Служба упала во время проверки: осталась прежняя база.
    assert_eq!(folder.store().current(), None);
    // Ядро отказало.
    store.refuse(NOW);
    store.clean(&[]);
    assert_eq!((store.current(), folder.folders()), (None, 0));
    assert!(!store.due(NOW + DAY - 1));
    // Ядро согласилось.
    let candidate = ready(store.check(&bundled(), &server, NOW + DAY));
    assert_eq!(store.accept(&candidate.bases, NOW + DAY), Ok(()));
    let Some(current) = store.current() else {
        panic!("новая база не применилась")
    };
    assert_eq!(std::fs::read(current.dir.join(GEOSITE)).ok(), Some(new));
    assert_eq!(
        std::fs::read(current.dir.join(GEOIP)).ok(),
        Some(own(GEOIP))
    );
    // Следующая проверка сравнивает уже с ней.
    let step = store.check(&bundled(), &server, NOW + 2 * DAY);
    assert!(matches!(step, Step::Same), "{step:?}");
    // Вышла ещё одна: прежняя папка живёт, пока с ней работает ядро.
    let server = Server::new(own(GEOIP), with_category(own(GEOSITE), "NEWER"));
    let old = current.dir;
    // `new` пропала: это подозрительно, ждём.
    assert!(matches!(
        store.check(&bundled(), &server, NOW + 3 * DAY),
        Step::Doubt(_)
    ));
    let candidate = ready(store.check(&bundled(), &server, NOW + 6 * DAY));
    assert_eq!(store.accept(&candidate.bases, NOW + 6 * DAY), Ok(()));
    store.clean(&[&old]);
    assert_eq!(folder.folders(), 2);
    store.clean(&[]);
    assert_eq!((folder.folders(), old.exists()), (1, false));
}

#[test]
fn broken_downloads_are_refused() {
    let geoip = own(GEOIP);
    let half = geoip[..geoip.len() / 2].to_vec();
    let mut swapped = geoip.clone();
    swapped[geoip.len() / 3] ^= 1;
    let page = b"<!DOCTYPE html><title>Sign in</title>".to_vec();
    let fresh = with_category(geoip.clone(), "new");
    let server = || Server::new(fresh.clone(), own(GEOSITE));
    for (what, server, word) in [
        ("обрезана", server().put(GEOIP, half.clone()), "сумма"),
        ("подменена", server().put(GEOIP, swapped), "сумма"),
        ("страница", server().put(GEOIP, page.clone()), "сумма"),
        ("пустая", server().put(GEOIP, Vec::new()), "сумма"),
        (
            "страница вместо суммы",
            server().put("geoip.dat.sha256", page.clone()),
            "не контрольная сумма",
        ),
        // Сумма сошлась, но сам файл негодный: таким его и выложили.
        ("обрезана у автора", Server::new(half, own(GEOSITE)), GEOIP),
        ("не база", Server::new(page, own(GEOSITE)), GEOIP),
        ("пустая у автора", Server::new(geoip, Vec::new()), GEOSITE),
    ] {
        let folder = Folder::new();
        let store = folder.store();
        let why = failed(store.check(&bundled(), &server, NOW));
        assert!(why.contains(word), "{what}: {why}");
        assert_eq!((store.current(), folder.folders()), (None, 0), "{what}");
        // Попробуем снова через час, а не через сутки и не сразу.
        assert!(
            !store.due(NOW + 1) && store.due(NOW + 60 * 60 * 1000),
            "{what}"
        );
    }
}

/// База без категории `name`.
fn without(base: &[u8], name: &str) -> Vec<u8> {
    let (mut out, mut at) = (Vec::new(), 0);
    while at < base.len() {
        let (start, mut len, mut shift) = (at, 0usize, 0);
        at += 1;
        loop {
            let byte = base[at];
            at += 1;
            len |= usize::from(byte & 0x7f) << shift;
            shift += 7;
            if byte < 0x80 {
                break;
            }
        }
        let entry = &base[at..at + len];
        at += len;
        if !entry[2..].to_ascii_lowercase().starts_with(name.as_bytes()) {
            out.extend_from_slice(&base[start..at]);
        }
    }
    assert!(inspect(&out).is_ok_and(|c| !c.contains_key(name)));
    out
}

#[test]
fn shrunken_base_waits_three_days() {
    let folder = Folder::new();
    let store = folder.store();
    let server = Server::new(own(GEOIP), without(&own(GEOSITE), "steam"));
    for day in 0..3 {
        let step = store.check(&bundled(), &server, NOW + day * DAY);
        let Step::Doubt(why) = step else {
            panic!("день {day}: {step:?}")
        };
        assert!(why.contains("geosite:steam"), "{why}");
        assert_eq!(store.current(), None);
    }
    // Ошибку исправили: счёт начинается заново.
    let fixed = Server::new(own(GEOIP), own(GEOSITE));
    let step = store.check(&bundled(), &fixed, NOW + 3 * DAY);
    assert!(matches!(step, Step::Same));
    for day in 4..7 {
        let step = store.check(&bundled(), &server, NOW + day * DAY);
        assert!(matches!(step, Step::Doubt(_)), "день {day}: {step:?}");
    }
    // Три дня без перемен: значит, так и задумано.
    let candidate = ready(store.check(&bundled(), &server, NOW + 7 * DAY));
    assert_eq!(store.accept(&candidate.bases, NOW + 7 * DAY), Ok(()));
    assert!(store.current().is_some());
}

/// Часы спешили на год, потом их поправили: три дня считаются заново, а не через год.
#[test]
fn clock_moved_back_does_not_freeze_the_wait() {
    let folder = Folder::new();
    let store = folder.store();
    let server = Server::new(own(GEOIP), without(&own(GEOSITE), "steam"));
    for now in [NOW + 365 * DAY, NOW] {
        let step = store.check(&bundled(), &server, now);
        assert!(matches!(step, Step::Doubt(_)), "{step:?}");
    }
    ready(store.check(&bundled(), &server, NOW + 3 * DAY));
}

#[test]
fn damaged_files_and_another_build_fall_back_to_the_bundled_bases() {
    let folder = Folder::new();
    let store = folder.store();
    let server = Server::new(own(GEOIP), with_category(own(GEOSITE), "new"));
    let candidate = ready(store.check(&bundled(), &server, NOW));
    assert_eq!(store.accept(&candidate.bases, NOW), Ok(()));
    // Приложение обновилось: свои базы свежее.
    let updated = Store::new(folder.0.clone(), "сборка 2".into());
    assert_eq!(updated.current(), None);
    // Файл на диске испортился.
    let path = candidate.bases.dir.join(GEOSITE);
    let mut data = std::fs::read(&path).unwrap_or_default();
    data.truncate(1000);
    assert!(std::fs::write(&path, data).is_ok());
    assert_eq!(store.current(), None);
    assert!(store.accept(&candidate.bases, NOW).is_err());
    // Испортился и список.
    assert!(std::fs::write(folder.0.join("state.json"), "{").is_ok());
    assert_eq!(store.current(), None);
    assert!(store.due(NOW));
    // Папка из списка не может увести наружу.
    let bases = Bases::read(&bundled());
    let Ok(bases) = bases else { panic!("bundled") };
    let text = format!(
        r#"{{"next_at":0,"current":{{"dir":"../geo","geoip":"{}","geosite":"{}","origin":"сборка 1"}}}}"#,
        bases.geoip, bases.geosite
    );
    assert!(std::fs::write(folder.0.join("state.json"), text).is_ok());
    assert_eq!(store.current(), None);
}
