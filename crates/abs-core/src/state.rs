//! Состояние туннеля (`docs/architecture.md`, «Состояния»). Одна машина для обеих платформ:
//! она живёт в службе Windows или в процессе VPN на Android, интерфейс только рисует.
//!
//! ```text
//! off → connecting → on → off
//!         ↓           ↓
//!        off + ошибка  reconnecting → on
//!                         ↓
//!                       off + ошибка
//! ```
//!
//! Время передаётся снаружи. Kill Switch — не отдельное состояние, а пометка `blocked` поверх
//! любого, кроме `on`: VPN не работает, и интернет закрыт, чтобы трафик не пошёл мимо.
//! Что мешает прямо сейчас, пока VPN поднимается, говорит `error` в `connecting`
//! и `reconnecting`: нет сети или сеть просит войти.
//!
//! Процесс VPN на Android написан на Kotlin и повторяет эту машину один в один:
//! `plugins/abs-vpn/android/src/main/java/top/absvpn/vpn/Machine.kt`. Меняешь переходы
//! здесь — поменяй там и в его тесте `MachineTest.kt`.

use serde::{Deserialize, Serialize};

use crate::apps::{Done, Split};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelState {
    #[default]
    Off,
    Connecting,
    /// Только после настоящего запроса через туннель.
    On,
    /// Ядро упало, поднимаем заново. Для человека выглядит как подключение, таймер идёт дальше.
    Reconnecting,
}

/// Почему не подключились или отключились сами.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelError {
    /// Нет сети.
    Offline,
    /// Туннель поднялся, но запрос через него не прошёл, или ядро не приняло конфиг сервера.
    ServerDown,
    /// Включён другой VPN: два туннеля сразу не работают.
    OtherVpn,
    /// Сломано само приложение: нет ядра, не сошлась контрольная сумма, не создался адаптер.
    Broken,
    /// Android: человек не дал или отозвал разрешение на VPN.
    NoPermission,
    /// Сеть просит войти на своей странице (Wi-Fi в кафе): до этого интернета в ней нет.
    Portal,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub state: TunnelState,
    /// Начало сессии, мс. Переподключение его не сбрасывает, смена сервера — сбрасывает.
    pub since: Option<u64>,
    /// id сервера, к которому подключены или подключаемся.
    pub server: Option<String>,
    /// В `off` — почему не подключились. В `connecting` и `reconnecting` — что мешает сейчас:
    /// попытки продолжаются.
    pub error: Option<TunnelError>,
    /// VPN не работает, и интернет закрыт (Kill Switch).
    #[serde(default)]
    pub blocked: bool,
    /// Windows: с каким выбором программ сейчас работает ядро. `None` — через VPN идут все
    /// или ядро не запущено. На Android выбор исполняет система, и он приходит отдельно.
    #[serde(default)]
    pub split: Option<Split>,
    /// То же о выборе сайтов.
    #[serde(default)]
    pub sites: Option<Split>,
    /// Растёт при каждом изменении.
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Человек нажал «Подключить» или выбрал другой сервер.
    Connect { server: String },
    /// Запрос через туннель прошёл.
    Ready { now_ms: u64 },
    /// Подключиться или переподключиться не получилось.
    Failed(TunnelError),
    /// Ядро завершилось само или пропала сеть.
    CoreLost,
    /// Что мешает подняться прямо сейчас; `None` — ничего, пробуем дальше.
    Waiting(Option<TunnelError>),
    /// Интернет закрыт, пока VPN не работает; `false` — открыт.
    Blocked(bool),
    /// Windows: ядро запущено с этим выбором программ и сайтов; пусто — остановлено или выбора нет.
    Split(Done),
    /// Человек нажал «Отключить».
    Disconnect,
}

#[derive(Debug, Default)]
pub struct Machine {
    status: Status,
}

impl Status {
    /// Что из выбора человека стоит в туннеле.
    pub const fn done(&self) -> Done {
        Done {
            apps: self.split,
            sites: self.sites,
        }
    }
}

impl Machine {
    pub const fn status(&self) -> &Status {
        &self.status
    }

    /// Применяет событие. `true` — состояние изменилось.
    pub fn apply(&mut self, event: Event) -> bool {
        let old = &self.status;
        let next = match (old.state, event) {
            (_, Event::Connect { server }) => Status {
                state: TunnelState::Connecting,
                since: None,
                server: Some(server),
                error: None,
                blocked: false,
                split: None,
                sites: None,
                revision: old.revision,
            },
            (TunnelState::Connecting, Event::Ready { now_ms }) => Status {
                state: TunnelState::On,
                since: Some(now_ms),
                error: None,
                blocked: false,
                ..old.clone()
            },
            (TunnelState::Reconnecting, Event::Ready { now_ms }) => Status {
                state: TunnelState::On,
                since: old.since.or(Some(now_ms)),
                error: None,
                blocked: false,
                ..old.clone()
            },
            (TunnelState::Connecting | TunnelState::Reconnecting, Event::Failed(error)) => Status {
                state: TunnelState::Off,
                since: None,
                error: Some(error),
                split: None,
                sites: None,
                ..old.clone()
            },
            (TunnelState::On, Event::CoreLost) => Status {
                state: TunnelState::Reconnecting,
                ..old.clone()
            },
            (TunnelState::Connecting | TunnelState::Reconnecting, Event::Waiting(error))
                if old.error != error =>
            {
                Status {
                    error,
                    ..old.clone()
                }
            }
            // Работающий VPN интернет не закрывает: правила есть, но трафик идёт через него.
            (state, Event::Blocked(blocked))
                if old.blocked != blocked && !(blocked && state == TunnelState::On) =>
            {
                Status {
                    blocked,
                    ..old.clone()
                }
            }
            (state, Event::Split(done))
                if (old.split, old.sites) != (done.apps, done.sites)
                    && state != TunnelState::Off =>
            {
                Status {
                    split: done.apps,
                    sites: done.sites,
                    ..old.clone()
                }
            }
            (TunnelState::Off, Event::Disconnect) if old.error.is_none() && !old.blocked => {
                return false;
            }
            (_, Event::Disconnect) => Status {
                state: TunnelState::Off,
                since: None,
                error: None,
                blocked: false,
                split: None,
                sites: None,
                ..old.clone()
            },
            // Опоздавшие события: запрос прошёл после «Отключить», ядро упало во время подключения.
            _ => return false,
        };
        self.status = Status {
            revision: old.revision + 1,
            ..next
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connect(id: &str) -> Event {
        Event::Connect { server: id.into() }
    }

    #[test]
    fn on_only_after_a_real_request() {
        let mut m = Machine::default();
        assert!(m.apply(connect("best")));
        assert_eq!(m.status().state, TunnelState::Connecting);
        assert_eq!(m.status().since, None);
        assert!(m.apply(Event::Ready { now_ms: 1000 }));
        assert_eq!(m.status().state, TunnelState::On);
        assert_eq!(m.status().since, Some(1000));
        assert_eq!(m.status().server.as_deref(), Some("best"));
    }

    #[test]
    fn failure_turns_off_with_an_error() {
        let mut m = Machine::default();
        m.apply(connect("best"));
        assert!(m.apply(Event::Failed(TunnelError::ServerDown)));
        assert_eq!(m.status().state, TunnelState::Off);
        assert_eq!(m.status().error, Some(TunnelError::ServerDown));
        // «Отключить» убирает ошибку, новое подключение — тоже.
        assert!(m.apply(Event::Disconnect));
        assert_eq!(m.status().error, None);
        assert!(!m.apply(Event::Disconnect));
    }

    #[test]
    fn reconnect_keeps_the_timer() {
        let mut m = Machine::default();
        m.apply(connect("best"));
        m.apply(Event::Ready { now_ms: 1000 });
        assert!(m.apply(Event::CoreLost));
        assert_eq!(m.status().state, TunnelState::Reconnecting);
        assert_eq!(m.status().since, Some(1000));
        assert!(m.apply(Event::Ready { now_ms: 9000 }));
        assert_eq!(m.status().state, TunnelState::On);
        assert_eq!(m.status().since, Some(1000));
        m.apply(Event::CoreLost);
        assert!(m.apply(Event::Failed(TunnelError::ServerDown)));
        assert_eq!(m.status().state, TunnelState::Off);
        assert_eq!(m.status().since, None);
    }

    #[test]
    fn another_server_restarts_the_session() {
        let mut m = Machine::default();
        m.apply(connect("best"));
        m.apply(Event::Ready { now_ms: 1000 });
        assert!(m.apply(connect("s1")));
        assert_eq!(m.status().state, TunnelState::Connecting);
        assert_eq!(m.status().since, None);
        assert_eq!(m.status().server.as_deref(), Some("s1"));
    }

    #[test]
    fn late_events_are_ignored() {
        let mut m = Machine::default();
        assert!(!m.apply(Event::Ready { now_ms: 1 }));
        assert!(!m.apply(Event::CoreLost));
        assert!(!m.apply(Event::Failed(TunnelError::Offline)));
        m.apply(connect("best"));
        let revision = m.status().revision;
        assert!(!m.apply(Event::CoreLost));
        assert_eq!(m.status().revision, revision);
        m.apply(Event::Disconnect);
        assert!(!m.apply(Event::Ready { now_ms: 1 }));
        assert_eq!(m.status().state, TunnelState::Off);
    }

    #[test]
    fn waiting_explains_the_delay() {
        let mut m = Machine::default();
        // Выключенный VPN ничего не ждёт.
        assert!(!m.apply(Event::Waiting(Some(TunnelError::Offline))));
        m.apply(connect("best"));
        assert!(m.apply(Event::Waiting(Some(TunnelError::Offline))));
        assert_eq!(m.status().state, TunnelState::Connecting);
        assert_eq!(m.status().error, Some(TunnelError::Offline));
        assert!(!m.apply(Event::Waiting(Some(TunnelError::Offline))));
        m.apply(Event::Ready { now_ms: 1000 });
        assert_eq!(m.status().error, None);
        // Включённый VPN тоже.
        assert!(!m.apply(Event::Waiting(Some(TunnelError::Offline))));
        m.apply(Event::CoreLost);
        assert!(m.apply(Event::Waiting(Some(TunnelError::Portal))));
        assert_eq!(m.status().since, Some(1000), "таймер идёт дальше");
        assert!(m.apply(Event::Waiting(None)));
        assert_eq!(m.status().error, None);
    }

    #[test]
    fn block_is_shown_only_without_a_working_vpn() {
        let mut m = Machine::default();
        m.apply(connect("best"));
        m.apply(Event::Ready { now_ms: 1000 });
        assert!(!m.apply(Event::Blocked(true)), "VPN работает");
        m.apply(Event::CoreLost);
        assert!(m.apply(Event::Blocked(true)));
        assert!(!m.apply(Event::Blocked(true)));
        m.apply(Event::Failed(TunnelError::ServerDown));
        assert!(m.status().blocked, "интернет закрыт и после неудачи");
        // Новая попытка и «Отключить» начинают с чистого листа.
        m.apply(connect("s1"));
        assert!(!m.status().blocked);
        m.apply(Event::Failed(TunnelError::ServerDown));
        m.apply(Event::Blocked(true));
        assert!(m.apply(Event::Disconnect));
        assert!(!m.status().blocked);
        assert!(!m.apply(Event::Disconnect));
        // Служба перезапустилась и нашла свою блокировку: снять её можно и без подключения.
        assert!(m.apply(Event::Blocked(true)));
        assert!(m.apply(Event::Disconnect));
        assert!(!m.status().blocked);
    }

    /// Выбор программ виден, только пока ядро с ним запущено.
    #[test]
    fn split_is_shown_while_the_core_runs() {
        let split = |count| {
            Some(Split {
                mode: crate::apps::Mode::Only,
                count,
                placed: 0,
            })
        };
        let done = Done {
            apps: split(2),
            sites: split(3),
        };
        let seen = |m: &Machine| Done {
            apps: m.status().split,
            sites: m.status().sites,
        };
        let mut m = Machine::default();
        assert!(!m.apply(Event::Split(done)), "VPN выключен");
        m.apply(connect("best"));
        assert!(m.apply(Event::Split(done)));
        assert!(!m.apply(Event::Split(done)));
        m.apply(Event::Ready { now_ms: 1000 });
        assert_eq!(seen(&m), done);
        // Сервер пропал, но ядро работает: программы без VPN идут мимо него, как шли.
        m.apply(Event::CoreLost);
        assert_eq!(seen(&m), done);
        assert!(m.apply(Event::Split(Done::default())));
        m.apply(Event::Split(done));
        m.apply(Event::Failed(TunnelError::ServerDown));
        assert!(seen(&m).is_empty());
        m.apply(connect("best"));
        m.apply(Event::Split(done));
        m.apply(Event::Disconnect);
        assert!(seen(&m).is_empty());
    }

    /// Процесс `:vpn` на Android не присылает `split` и может не прислать `blocked`.
    #[test]
    fn status_without_blocked_is_readable() {
        let text = r#"{"state":"off","since":null,"server":null,"error":null,"revision":0}"#;
        assert_eq!(
            serde_json::from_str::<Status>(text).ok(),
            Some(Status::default())
        );
    }

    #[test]
    fn revision_grows_with_every_change() {
        let mut m = Machine::default();
        m.apply(connect("best"));
        m.apply(Event::Ready { now_ms: 1 });
        m.apply(Event::Disconnect);
        assert_eq!(m.status().revision, 3);
    }
}
