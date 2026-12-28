//! Журнал приложения: два файла по 512 КБ (`abs.log` и `abs.1.log`), всего не больше 1 МБ.
//!
//! Пишем только события, id серверов, протоколы и коды ошибок. Каждая строка дополнительно
//! проходит `Redactor`: ссылки, UUID, IP-адреса, домены и длинные токены заменяются на `***`.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use abs_core::key::Redactor;

const PART: u64 = 512 * 1024;

struct Logger {
    dir: PathBuf,
    redactor: Option<Redactor>,
    lock: Mutex<()>,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

/// Куда писать. Вызывается один раз при запуске.
pub fn init(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    let _ = LOGGER.set(Logger {
        dir,
        redactor: Redactor::new().ok(),
        lock: Mutex::new(()),
    });
}

/// Строка в журнал. Без `Redactor` (не собрался) ничего не пишем: лучше без лога, чем с ключом.
pub fn write(message: &str) {
    let Some(logger) = LOGGER.get() else { return };
    let Some(redactor) = &logger.redactor else {
        return;
    };
    let line = format!("{} {}\n", timestamp(), redactor.clean(message));
    #[cfg(debug_assertions)]
    eprint!("{line}");

    let Ok(_guard) = logger.lock.lock() else {
        return;
    };
    let path = logger.dir.join("abs.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > PART) {
        let _ = std::fs::rename(&path, logger.dir.join("abs.1.log"));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// Конец журнала `<name>.log` в папке `dir`, не больше 64 КБ, целыми строками. Только что начатый
/// файл короткий — тогда берём и хвост прошлого (`<name>.1.log`).
pub fn tail(dir: &Path, name: &str) -> String {
    const SIZE: usize = 64 * 1024;
    let read = |file: String| std::fs::read(dir.join(file)).unwrap_or_default();
    let mut bytes = read(format!("{name}.log"));
    if bytes.len() < SIZE {
        let mut old = read(format!("{name}.1.log"));
        old.append(&mut bytes);
        bytes = old;
    }
    let cut = bytes.len().saturating_sub(SIZE);
    let text = String::from_utf8_lossy(&bytes[cut..]).into_owned();
    match text.split_once('\n') {
        Some((_, rest)) if cut > 0 => rest.to_string(),
        _ => text,
    }
}

/// Конец журнала самого приложения.
pub fn own_tail() -> String {
    LOGGER
        .get()
        .map(|logger| tail(&logger.dir, "abs"))
        .unwrap_or_default()
}

fn timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    abs_core::report::utc(secs)
}
