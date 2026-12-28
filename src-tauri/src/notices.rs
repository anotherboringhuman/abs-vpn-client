//! Подписанный файл с доменами и последней версией (`abs_core::notice`): скачать, проверить,
//! запомнить. Место, откуда файл пришёл, доверия не добавляет: решает только подпись.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use abs_core::AppConfig;
use abs_core::notice::{self, MAX_NOTICE, Notice, NoticeError};

use crate::subscription::now_ms;
use crate::{http, log};

/// Удачно спросили — следующий раз через сутки.
const EVERY: u64 = 24 * 3_600_000;
/// Не вышло — через четверть часа.
const RETRY: u64 = 15 * 60_000;

struct State {
    /// Настройки приложения с действующими доменами.
    config: AppConfig,
    notice: Option<Notice>,
    /// Последняя попытка и последняя удача, мс.
    asked_at: u64,
    done_at: u64,
}

type OnChange = Box<dyn Fn() + Send + Sync>;

pub struct Notices {
    bundled: AppConfig,
    /// Файл с номером меньше не принимаем, даже если своего ещё нет.
    oldest: u64,
    file: PathBuf,
    state: Mutex<State>,
    /// Держится на весь опрос: второй, кому нужен список, дождётся первого.
    asking: Mutex<()>,
    on_change: Mutex<Option<OnChange>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Notices {
    pub fn new(bundled: AppConfig, dir: PathBuf) -> Self {
        Self::since(bundled, dir, abs_core::config::oldest_notice())
    }

    fn since(bundled: AppConfig, dir: PathBuf, oldest: u64) -> Self {
        let file = dir.join("notice.json");
        // Файл на диске мог поменять кто угодно: подпись проверяем и у него.
        let saved = std::fs::read(&file)
            .ok()
            .and_then(|text| notice::open(&text, &bundled.updates.public_key).ok())
            .filter(|notice| notice.seq >= oldest);
        let config = saved
            .as_ref()
            .map_or_else(|| bundled.clone(), |notice| bundled.with_notice(notice));
        Self {
            bundled,
            oldest,
            file,
            state: Mutex::new(State {
                config,
                notice: saved,
                asked_at: 0,
                done_at: 0,
            }),
            asking: Mutex::new(()),
            on_change: Mutex::new(None),
        }
    }

    pub fn on_change(&self, callback: impl Fn() + Send + Sync + 'static) {
        *lock(&self.on_change) = Some(Box::new(callback));
    }

    /// Настройки приложения с действующими доменами.
    pub fn config(&self) -> AppConfig {
        lock(&self.state).config.clone()
    }

    pub fn notice(&self) -> Option<Notice> {
        lock(&self.state).notice.clone()
    }

    pub fn due(&self) -> bool {
        let state = lock(&self.state);
        let now = now_ms();
        now.saturating_sub(state.done_at) >= EVERY && now.saturating_sub(state.asked_at) >= RETRY
    }

    /// Спрашивает файл во всех местах сразу и берёт самый новый. Если спрашивали меньше `pause`
    /// назад, ничего не делает. Стало ли лучше, вызывающий видит по `config()`.
    pub fn refresh(&self, pause: Duration) {
        // Ключа нет только в тестовой сборке: проверить ответ нечем, и спрашивать незачем.
        if self.bundled.updates.public_key == abs_core::config::TODO {
            return;
        }
        let _asking = lock(&self.asking);
        {
            let mut state = lock(&self.state);
            let pause = u64::try_from(pause.as_millis()).unwrap_or(u64::MAX);
            if state.asked_at != 0 && now_ms().saturating_sub(state.asked_at) < pause {
                return;
            }
            state.asked_at = now_ms();
        }
        let updates = &self.bundled.updates;
        let answers: Vec<_> = std::thread::scope(|scope| {
            let asked: Vec<_> = updates
                .places
                .iter()
                .map(|place| scope.spawn(move || ask(place, &updates.public_key)))
                .collect();
            asked
                .into_iter()
                .map(|thread| thread.join().unwrap_or(Err("сбой".into())))
                .collect()
        });
        // В журнал — номер места из config/app.json, а не адрес.
        let told: Vec<String> = answers
            .iter()
            .enumerate()
            .map(|(i, answer)| match answer {
                Ok((_, notice)) => format!("{}: №{}", i + 1, notice.seq),
                Err(why) => format!("{}: {why}", i + 1),
            })
            .collect();
        log::write(&format!("список адресов: {}", told.join(", ")));
        let Some((text, best)) = answers
            .into_iter()
            .flatten()
            .max_by_key(|(_, notice)| notice.seq)
        else {
            return;
        };
        if self.accept(&text, best)
            && let Some(callback) = lock(&self.on_change).as_ref()
        {
            callback();
        }
    }

    /// `true` — файл новее того, что был.
    fn accept(&self, text: &[u8], notice: Notice) -> bool {
        let mut state = lock(&self.state);
        state.done_at = now_ms();
        let known = state
            .notice
            .as_ref()
            .is_some_and(|old| old.seq >= notice.seq);
        if known || notice.seq < self.oldest {
            return false;
        }
        state.config = self.bundled.with_notice(&notice);
        state.notice = Some(notice);
        drop(state);
        if let Err(e) = crate::vpn::replace(&self.file, text) {
            log::write(&format!("список адресов не сохранился ({})", e.kind()));
        }
        true
    }
}

fn ask(place: &str, public_key: &str) -> Result<(Vec<u8>, Notice), String> {
    let text = http::fetch(place, MAX_NOTICE).map_err(|e| e.why().to_string())?;
    let notice = notice::open(&text, public_key).map_err(|e: NoticeError| e.to_string())?;
    Ok((text, notice))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notices(dir: &str) -> Notices {
        let Ok(config) = AppConfig::bundled() else {
            panic!("config/app.json");
        };
        let dir = std::env::temp_dir().join(format!("abs-notices-{dir}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Notices::new(config, dir)
    }

    fn notice(seq: u64, host: &str) -> Notice {
        Notice {
            seq,
            subscription_hosts: vec![host.into()],
            old_subscription_hosts: vec![],
            downloads: vec![],
            release: None,
        }
    }

    #[test]
    fn older_file_never_replaces_a_newer_one() {
        let notices = notices("seq");
        assert!(notices.accept(b"x", notice(5, "b.example.com")));
        assert!(!notices.accept(b"x", notice(4, "a.example.com")));
        assert!(!notices.accept(b"x", notice(5, "a.example.com")));
        assert_eq!(notices.config().subscription_hosts, ["b.example.com"]);
        assert!(notices.accept(b"x", notice(6, "c.example.com")));
        assert_eq!(notices.config().subscription_hosts, ["c.example.com"]);
        let _ = std::fs::remove_dir_all(notices.file.parent().unwrap_or(&notices.file));
    }

    #[test]
    fn fresh_install_refuses_files_older_than_itself() {
        let mut notices = notices("oldest");
        notices.oldest = 5;
        let bundled = notices.config().subscription_hosts;
        assert!(!notices.accept(b"x", notice(4, "a.example.com")));
        assert_eq!(notices.config().subscription_hosts, bundled);
        assert!(notices.accept(b"x", notice(5, "b.example.com")));
        let _ = std::fs::remove_dir_all(notices.file.parent().unwrap_or(&notices.file));
    }

    #[test]
    fn unsigned_file_on_disk_is_ignored() {
        let first = notices("disk");
        first.accept(
            br#"{"data":"e30=","sig":"e30="}"#,
            notice(5, "b.example.com"),
        );
        let dir = first.file.parent().map(PathBuf::from).unwrap_or_default();
        let again = Notices::new(first.bundled.clone(), dir.clone());
        assert!(again.notice().is_none());
        assert_eq!(again.config(), again.bundled);
        let _ = std::fs::remove_dir_all(dir);
    }
}
