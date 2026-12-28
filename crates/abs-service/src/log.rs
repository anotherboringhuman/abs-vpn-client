//! Журнал службы: два файла по 512 КБ в папке `logs` рядом со службой. Пишем только события, id серверов
//! и коды ошибок; каждая строка дополнительно проходит `Redactor` (ссылки, UUID, адреса,
//! домены и длинные токены заменяются на `***`).

use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use abs_core::key::Redactor;

const PART: u64 = 512 * 1024;

struct Logger {
    dir: PathBuf,
    redactor: Option<Redactor>,
    lock: Mutex<()>,
    /// Повторять строки в консоль (отладочный запуск без службы).
    echo: bool,
}

static LOGGER: OnceLock<Logger> = OnceLock::new();

pub fn init(dir: PathBuf, echo: bool) {
    let _ = std::fs::create_dir_all(&dir);
    let _ = LOGGER.set(Logger {
        dir,
        redactor: Redactor::new().ok(),
        lock: Mutex::new(()),
        echo,
    });
}

/// Строка без адресов и ключей. Без `Redactor` возвращает пустую: лучше без текста, чем с ключом.
pub fn clean(message: &str) -> String {
    LOGGER
        .get()
        .and_then(|l| l.redactor.as_ref())
        .map(|r| r.clean(message))
        .unwrap_or_default()
}

pub fn write(message: &str) {
    let Some(logger) = LOGGER.get() else { return };
    let Some(redactor) = &logger.redactor else {
        return;
    };
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let line = format!("{secs} {}\n", redactor.clean(message));
    if logger.echo {
        eprint!("{line}");
    }
    let Ok(_guard) = logger.lock.lock() else {
        return;
    };
    let path = logger.dir.join("service.log");
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > PART) {
        let _ = std::fs::rename(&path, logger.dir.join("service.1.log"));
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}
