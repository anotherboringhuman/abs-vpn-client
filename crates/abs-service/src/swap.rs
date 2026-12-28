//! Замена файлов при обновлении: старые отодвигаются, новые ложатся на пустое место.
//!
//! Через секунду-две после закрытия программы Windows сама открывает её файл («Служба
//! инвентаризации и оценки совместимости»), то же делают антивирусы. Записать поверх в этот
//! миг нельзя, и установщик останавливался на полпути: приложение новое, ядро старое, службы нет.
//! Поэтому занятый файл ждём, а при неудаче возвращаем всё как было.

use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Столько ждём, пока файл освободится.
const PATIENCE: Duration = Duration::from_secs(30);
const PAUSE: Duration = Duration::from_millis(100);

/// Файлы, которые кладёт установщик. Список точный: человек мог выбрать папку, где лежит
/// и что-то своё, и чужого не трогаем.
const FILES: [&str; 9] = [
    "abs-vpn.exe",
    "abs-service.exe",
    "uninstall.exe",
    r"core\xray.exe",
    r"core\wintun.dll",
    r"core\geoip.dat",
    r"core\geosite.dat",
    r"core\LICENSE-Xray.txt",
    r"core\LICENSE-Wintun.txt",
];

/// `xray.exe` → `xray.exe.old`.
fn old_name(path: &Path) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(".old");
    PathBuf::from(name)
}

/// Повторяет, пока файл занят.
fn patiently(
    deadline: Instant,
    mut action: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    loop {
        match action() {
            Err(e) if e.kind() != ErrorKind::NotFound && Instant::now() < deadline => {
                std::thread::sleep(PAUSE);
            }
            done => return done,
        }
    }
}

fn name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Отодвигает все файлы приложения. Не вышло с одним — возвращает на место остальные.
pub fn set_aside(dir: &Path) -> Result<(), String> {
    set_aside_within(dir, PATIENCE)
}

fn set_aside_within(dir: &Path, patience: Duration) -> Result<(), String> {
    let deadline = Instant::now() + patience;
    let mut moved: Vec<PathBuf> = Vec::new();
    for file in FILES.map(|file| dir.join(file)) {
        if !file.exists() {
            continue;
        }
        let old = old_name(&file);
        if let Err(e) = patiently(deadline, || std::fs::rename(&file, &old)) {
            let why = format!("файл {} занят ({})", name(&file), e.kind());
            for file in moved {
                put_back(&file)?;
            }
            return Err(why);
        }
        moved.push(file);
    }
    Ok(())
}

fn put_back(file: &Path) -> Result<(), String> {
    patiently(Instant::now() + PATIENCE, || {
        std::fs::rename(old_name(file), file)
    })
    .map_err(|e| format!("файл {} не вернулся ({})", name(file), e.kind()))
}

/// Возвращает прежние файлы вместо новых.
pub fn restore(dir: &Path) -> Result<(), String> {
    let mut result = Ok(());
    for file in FILES.map(|file| dir.join(file)) {
        if !old_name(&file).exists() {
            continue;
        }
        // Один не вернулся — остальные всё равно возвращаем.
        if let Err(why) = put_back(&file) {
            result = Err(why);
        }
    }
    result
}

/// Удаляет прежние файлы. Занятый останется до следующего обновления: работе он не мешает.
pub fn clean(dir: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    for old in FILES.map(|file| old_name(&dir.join(file))) {
        // Нет такого файла — тоже хорошо.
        let _ = patiently(deadline, || std::fs::remove_file(&old));
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::os::windows::fs::OpenOptionsExt as _;

    use super::*;

    const ALL: [&str; 4] = [
        "abs-vpn.exe",
        "abs-service.exe",
        "core/xray.exe",
        "core/geoip.dat",
    ];

    /// Журнал и файлы самого человека.
    const FOREIGN: [&str; 4] = [
        "logs/service.log",
        "photo.jpg",
        "notes.txt.old",
        "core/mine.exe",
    ];

    fn app(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("abs-swap-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["core", "logs", "geo"] {
            assert!(std::fs::create_dir_all(dir.join(folder)).is_ok());
        }
        write(&dir, "old");
        for file in FOREIGN {
            assert!(std::fs::write(dir.join(file), "mine").is_ok());
        }
        dir
    }

    fn write(dir: &Path, text: &str) {
        for file in ALL {
            assert!(std::fs::write(dir.join(file), text).is_ok());
        }
    }

    fn all_are(dir: &Path, text: &str) -> bool {
        ALL.iter()
            .all(|file| std::fs::read_to_string(dir.join(file)).is_ok_and(|t| t == text))
    }

    fn leftovers(dir: &Path) -> usize {
        FILES
            .iter()
            .filter(|file| old_name(&dir.join(file)).exists())
            .count()
    }

    /// Чужая программа держит файл и никого к нему не пускает.
    fn hold(path: PathBuf, time: Duration) -> std::thread::JoinHandle<()> {
        let file = OpenOptions::new().read(true).share_mode(0).open(path);
        assert!(file.is_ok());
        std::thread::spawn(move || {
            std::thread::sleep(time);
            drop(file);
        })
    }

    /// Добавили файл в установщик, а сюда забыли — обновление снова споткнётся о занятый файл.
    #[test]
    fn every_installed_file_is_in_the_list() {
        for config in [
            include_str!("../../../src-tauri/tauri.windows.conf.json"),
            include_str!("../../../src-tauri/tauri.service.conf.json"),
        ] {
            let config: serde_json::Value = serde_json::from_str(config).unwrap_or_default();
            let resources = config["bundle"]["resources"].as_object();
            assert!(resources.is_some_and(|list| !list.is_empty()));
            for file in resources.into_iter().flatten().map(|(_, to)| to) {
                let file = file.as_str().unwrap_or_default().replace('/', r"\");
                assert!(FILES.contains(&file.as_str()), "{file}");
            }
        }
    }

    #[test]
    fn new_files_replace_old_ones() {
        let dir = app("replace");
        assert_eq!(set_aside(&dir), Ok(()));
        assert!(ALL.iter().all(|file| !dir.join(file).exists()));
        write(&dir, "new");
        clean(&dir);
        assert!(all_are(&dir, "new"));
        assert_eq!(leftovers(&dir), 0);
        for file in FOREIGN {
            assert!(std::fs::read_to_string(dir.join(file)).is_ok_and(|t| t == "mine"));
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn waits_for_a_busy_file() {
        let dir = app("busy");
        let holder = hold(dir.join("core/xray.exe"), Duration::from_millis(700));
        assert_eq!(set_aside(&dir), Ok(()));
        assert!(!dir.join("core/xray.exe").exists());
        assert!(holder.join().is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn gives_up_and_returns_everything() {
        let dir = app("locked");
        let holder = hold(dir.join("core/xray.exe"), Duration::from_millis(900));
        assert!(set_aside_within(&dir, Duration::from_millis(300)).is_err());
        assert!(holder.join().is_ok());
        assert!(all_are(&dir, "old"));
        assert_eq!(leftovers(&dir), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn restore_brings_the_previous_version_back() {
        let dir = app("restore");
        assert_eq!(set_aside(&dir), Ok(()));
        // Новые файлы легли не все: место на диске кончилось.
        assert!(std::fs::write(dir.join("abs-vpn.exe"), "new").is_ok());
        assert_eq!(restore(&dir), Ok(()));
        assert!(all_are(&dir, "old"));
        assert_eq!(leftovers(&dir), 0);
        let _ = std::fs::remove_dir_all(dir);
    }
}
