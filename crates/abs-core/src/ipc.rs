//! Канал между приложением и службой Windows: имена и сообщения.
//!
//! Одна строка JSON — один запрос или ответ. Набор команд фиксированный (`docs/architecture.md`):
//! аргументов, готовых конфигов и файлов для запуска служба не принимает. Пути есть только
//! в `set_apps`: по ним узнаются соединения программ, сама служба ничего по ним не открывает.
//! В `connect` приходит элемент подписки как есть: служба сама готовит его (`prepare`), проверяет
//! ядром и только потом запускает.
//! Элемент, в котором есть путь к файлу или папке, не запускается (`prepare::file_field`).

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::Secret;
use crate::apps::Mode;
use crate::probe::Item;
use crate::route::Hit;
use crate::sites::Picks;
use crate::state::Status;

/// Самая длинная строка в канале. Один конфиг сервера — десятки килобайт.
pub const MAX_LINE: usize = 1024 * 1024;

/// С какими правами приложение открывает канал на Windows: читать и писать данные
/// (`FILE_GENERIC_READ | FILE_WRITE_DATA`). Обычное «открыть на запись» просит ещё и право
/// создавать свои экземпляры канала, а его служба пользователям не даёт: иначе чужая
/// программа могла бы отвечать вместо службы.
pub const PIPE_CLIENT_ACCESS: u32 = 0x0012_008B;

/// Имена, которые различаются у тестовой и настоящей сборки: их можно поставить рядом.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Names {
    /// Имя службы в Windows.
    pub service: &'static str,
    /// Название службы в списке служб.
    pub display: &'static str,
    /// Именованный канал.
    pub pipe: &'static str,
}

/// Имена для сборки. `release` — настоящий релиз (`ABS_RELEASE=1`).
pub const fn names(release: bool) -> Names {
    if release {
        Names {
            service: "AbsVpnService",
            display: "ABS VPN",
            pipe: r"\\.\pipe\abs-vpn",
        }
    } else {
        Names {
            service: "AbsVpnTestService",
            display: "ABS VPN Test",
            pipe: r"\\.\pipe\abs-vpn-test",
        }
    }
}

/// Это настоящий релиз, а не тестовая сборка.
pub const RELEASE: bool = cfg!(abs_release);

/// Имена этой сборки.
pub const NAMES: Names = names(RELEASE);

/// id сервера из списка: `best` или `s` + 16 шестнадцатеричных цифр, иногда с `+` в конце.
pub fn valid_server_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'+')
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Подключиться к серверу. `config` — элемент подписки без изменений.
    Connect {
        server: String,
        config: Secret<Value>,
        /// Приложение подключается само (запуск с системой, служба перезапустилась): сети может
        /// ещё не быть, поэтому ждём её и повторяем попытки. Когда подключает человек, ошибка
        /// нужна сразу.
        #[serde(default)]
        patient: bool,
    },
    // Пустые скобки, а не просто имя: так лишние поля в команде — ошибка разбора.
    Disconnect {},
    Status {},
    /// Присылать состояние при каждом изменении, пока канал открыт.
    Watch {},
    Version {},
    /// Проверка задержек: запустить отдельное ядро с этими серверами (`crate::probe`).
    /// Ответ — `Response::Probe`. Ядро живёт, пока приложение не закроет соединение.
    Probe {
        items: Vec<Item>,
    },
    /// Kill Switch: закрывать интернет, когда VPN был включён и оборвался. При включённом VPN
    /// действует сразу.
    SetKillSwitch {
        on: bool,
    },
    /// Какие программы (`crate::apps`) и сайты (`crate::sites`) идут через VPN: режим и его список.
    /// Пустой список — все. При включённом VPN действует сразу: ядро перезапускается, таймер идёт
    /// дальше.
    SetApps {
        mode: Mode,
        apps: BTreeSet<String>,
        /// Папки помощников выбранных программ (`Choice::helpers`).
        #[serde(default)]
        helpers: BTreeSet<String>,
        /// Папки внутри выбранных, на которые выбор не действует (`Choice::apart`).
        #[serde(default)]
        apart: BTreeSet<String>,
        /// Своя локация программы или помощника: id сервера.
        #[serde(default)]
        places: BTreeMap<String, String>,
        /// Сайты: id сервисов и домены, со своим режимом и локациями.
        #[serde(default)]
        sites: Picks,
        /// Элементы подписки для этих локаций, как в `connect`: без изменений.
        #[serde(default)]
        servers: BTreeMap<String, Secret<Value>>,
    },
    /// Сеть просит войти на своей странице, и человек согласился: приостановить VPN и снять
    /// блокировку. Ответ — когда страницу уже можно открыть. После входа VPN включится сам.
    SignIn {},
    /// Только тестовая сборка: какое правило владельца сработает для сайта (`crate::route`).
    /// `config` — элемент подписки без изменений, `ip` — адрес сайта.
    Route {
        config: Secret<Value>,
        host: String,
        ip: Ipv4Addr,
    },
    /// Только тестовая сборка, для живой проверки: служба не отвечает Windows на запросы DNS,
    /// как если бы ей мешала другая программа. Действует до отмены или перезапуска службы.
    MuteDns {
        on: bool,
    },
    /// Только тестовая сборка, для живой проверки: следующее ядро назовёт адаптер иначе, как если бы
    /// прежний застрял.
    RenameAdapter {},
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestError {
    /// Строка — не команда из списка.
    BadRequest,
    /// Эту команду обрабатывает не логика подключения, а сам канал.
    Unsupported,
    /// id сервера не похож на id.
    BadServer,
    /// Конфиг не подготовился: не объект или в нём пути к файлам.
    BadConfig,
    /// В списке программ или сайтов есть то, чего там быть не может.
    BadApps,
    /// Проверка серверов уже идёт.
    Busy,
    /// Нет сети: проверять серверы бессмысленно.
    Offline,
    /// Файлы ядра повреждены или служба не смогла его запустить.
    Broken,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    /// Команда принята. Что получилось — в состоянии.
    Ok,
    Status(Status),
    Version {
        service: String,
        xray: String,
    },
    /// Ядро для проверки задержек готово: вход SOCKS5 на `127.0.0.1` с этим портом и паролем.
    Probe {
        port: u16,
        password: Secret<String>,
    },
    Route {
        hits: Vec<Hit>,
    },
    Error {
        code: RequestError,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_differ_between_builds() {
        let (test, release) = (names(false), names(true));
        assert_ne!(test.service, release.service);
        assert_ne!(test.pipe, release.pipe);
    }

    #[test]
    fn server_ids() {
        for ok in ["best", "s0123456789abcdef", "s0123456789abcdef++"] {
            assert!(valid_server_id(ok), "{ok}");
        }
        for bad in ["", "..\\x", "a/b", "S01", "id with space", &"a".repeat(65)] {
            assert!(!valid_server_id(bad), "{bad}");
        }
    }

    #[test]
    fn requests_are_json_lines() {
        let line = r#"{"cmd":"connect","server":"best","config":{"outbounds":[]}}"#;
        let Ok(Request::Connect {
            server,
            config,
            patient,
        }) = serde_json::from_str::<Request>(line)
        else {
            panic!("connect parses")
        };
        assert_eq!(server, "best");
        assert!(!patient, "по умолчанию подключает человек");
        assert!(config.expose()["outbounds"].is_array());
        assert!(matches!(
            serde_json::from_str::<Request>(r#"{"cmd":"disconnect"}"#),
            Ok(Request::Disconnect {})
        ));
        // Незнакомая команда и лишние поля с путями — не команда.
        assert!(serde_json::from_str::<Request>(r#"{"cmd":"run","path":"C:/x.exe"}"#).is_err());
        // Лишние поля — тоже не команда: ни аргументов, ни путей протащить нельзя.
        let extra = r#"{"cmd":"connect","server":"best","config":{},"args":["-c","x"]}"#;
        assert!(serde_json::from_str::<Request>(extra).is_err());
        assert!(serde_json::from_str::<Request>(r#"{"cmd":"disconnect","path":"x"}"#).is_err());
        assert!(serde_json::from_str::<Request>(r#"{"cmd":"sign_in","url":"http://x"}"#).is_err());
        assert!(matches!(
            serde_json::from_str::<Request>(r#"{"cmd":"set_kill_switch","on":true}"#),
            Ok(Request::SetKillSwitch { on: true })
        ));
        let apps = r#"{"cmd":"set_apps","mode":"only","apps":["D:\\Steam\\"]}"#;
        assert!(matches!(
            serde_json::from_str::<Request>(apps),
            Ok(Request::SetApps { mode: Mode::Only, apps, .. }) if apps.contains(r"D:\Steam\")
        ));
        for bad in [
            r#"{"cmd":"set_apps","mode":"all","apps":[]}"#,
            r#"{"cmd":"set_apps","mode":"only"}"#,
            r#"{"cmd":"set_apps","mode":"only","apps":[],"run":"x"}"#,
        ] {
            assert!(serde_json::from_str::<Request>(bad).is_err(), "{bad}");
        }
        let probe = r#"{"cmd":"probe","items":[{"server":"best","config":{}}]}"#;
        assert!(matches!(
            serde_json::from_str::<Request>(probe),
            Ok(Request::Probe { items }) if items.len() == 1
        ));
        let extra = r#"{"cmd":"probe","items":[{"server":"best","config":{},"port":1}]}"#;
        assert!(serde_json::from_str::<Request>(extra).is_err());
        let route = r#"{"cmd":"route","config":{},"host":"example.com","ip":"8.8.8.8"}"#;
        assert!(matches!(
            serde_json::from_str::<Request>(route),
            Ok(Request::Route { host, .. }) if host == "example.com"
        ));
        assert!(matches!(
            serde_json::from_str::<Request>(r#"{"cmd":"mute_dns","on":true}"#),
            Ok(Request::MuteDns { on: true })
        ));
        assert!(matches!(
            serde_json::from_str::<Request>(r#"{"cmd":"rename_adapter"}"#),
            Ok(Request::RenameAdapter {})
        ));
        // Конфиг не попадает в отладочный вывод.
        let debug = format!("{:?}", serde_json::from_str::<Request>(line));
        assert!(!debug.contains("outbounds"), "{debug}");
    }

    #[test]
    fn responses_round_trip() {
        for response in [
            Response::Ok,
            Response::Status(Status::default()),
            Response::Error {
                code: RequestError::Unsupported,
            },
        ] {
            let text = serde_json::to_string(&response).unwrap_or_default();
            assert!(!text.contains('\n'));
            assert_eq!(serde_json::from_str::<Response>(&text).ok(), Some(response));
        }
    }
}
