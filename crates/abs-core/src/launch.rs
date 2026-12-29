//! Запуск VPN на Android (`docs/architecture.md`, «Android»).
//!
//! Процесс `:vpn` поднимается без приложения: из плитки, после перезагрузки, как «Постоянная
//! VPN». Поэтому приложение готовит всё заранее и кладёт на диск в зашифрованном виде:
//! готовый конфиг, адрес проверки и надписи для уведомления и плитки.
//!
//! Номер дескриптора TUN и папка с геобазами известны только в момент запуска. В конфиге
//! на их месте стоят метки, которые `:vpn` заменяет перед передачей ядру. Больше он в конфиге
//! ничего не трогает.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Value, json};

use crate::Secret;
use crate::config::Probe;
use crate::geo::GeoBases;
use crate::prepare::{Platform, PrepareError, flatten_server, prepare};

/// Вместо этой метки `:vpn` подставит номер дескриптора TUN (`xray.tun.fd`).
pub const TUN_FD_MARK: &str = "__ABS_TUN_FD__";
/// Вместо этой метки `:vpn` подставит папку с геобазами (`xray.location.asset`).
pub const ASSETS_MARK: &str = "__ABS_ASSETS__";

/// Надписи для уведомления, плитки и виджетов. Берутся из `src/locales`, как и тексты трея.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Labels {
    /// «Подключено · Германия»: с названием сервера.
    pub on: String,
    pub connecting: String,
    pub off: String,
    /// Кнопка в уведомлении.
    pub disconnect: String,
    /// Название канала уведомлений в настройках Android.
    pub channel: String,
    /// Вторая строка уведомления, когда выбраны приложения: режим «Все, кроме выбранных».
    pub except: String,
    /// То же для режима «Только выбранные».
    pub only: String,
    /// Виджеты: название сервера отдельной строкой.
    pub server: String,
    /// Виджеты: что сделает кнопка, для читалки экрана.
    pub connect: String,
    /// Виджеты: подключиться не удалось.
    pub failed: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Launch<'a> {
    /// Какая версия приложения готовила конфиг: другая — `:vpn` сначала вызовет [`upgrade`].
    app: &'a str,
    server: &'a str,
    /// Готовый конфиг текстом: `:vpn` передаёт его ядру как есть, заменив только две метки.
    config: &'a str,
    probe_url: &'a str,
    /// Второй сайт проверки: хватает любого из двух.
    probe_reserve: &'a str,
    labels: &'a Labels,
}

/// Готовит элемент подписки для Android. `notes` — что пришлось поправить из-за геобаз.
pub fn build(
    server: &str,
    source: &Value,
    geo: &GeoBases,
    aliases: &BTreeMap<String, String>,
    probe: &Probe,
    labels: &Labels,
) -> Result<(Secret<String>, Vec<String>), PrepareError> {
    let prepared = prepare(source, Platform::Android, geo, aliases)?;
    let mut config = prepared.config.expose().clone();
    // Метка, пришедшая из подписки, подменила бы чужое поле номером дескриптора.
    let text = config.to_string();
    if text.contains(TUN_FD_MARK) || text.contains(ASSETS_MARK) {
        return Err(PrepareError::OddField);
    }
    let Some(root) = config.as_object_mut() else {
        return Err(PrepareError::NotObject);
    };
    // `env` из подписки подготовка убрала. Свой нужен: так Xray узнаёт дескриптор TUN,
    // который Android выдаёт только при запуске, и папку с геобазами.
    root.insert(
        "env".into(),
        json!({ "xray.tun.fd": TUN_FD_MARK, "xray.location.asset": ASSETS_MARK }),
    );
    let launch = Launch {
        app: env!("CARGO_PKG_VERSION"),
        server,
        config: &config.to_string(),
        probe_url: &probe.url,
        probe_reserve: &probe.reserve_url,
        labels,
    };
    let text = serde_json::to_string(&launch).map_err(|_| PrepareError::NotObject)?;
    Ok((Secret::new(text), prepared.notes))
}

/// Приводит конфиг, который готовила прошлая версия приложения, к виду, понятному нынешнему ядру.
/// После обновления `:vpn` поднимает VPN сам, раньше, чем человек откроет приложение: без этого
/// новое ядро отклонило бы старый конфиг и телефон остался бы без защиты. Перестало ядро понимать
/// ещё что-то из готовых конфигов — переделка добавляется и сюда.
pub fn upgrade(config: &str) -> Option<String> {
    let mut config: Value = serde_json::from_str(config).ok()?;
    if let Some(Value::Array(outbounds)) = config.get_mut("outbounds") {
        outbounds.iter_mut().for_each(flatten_server);
    }
    Some(config.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels() -> Labels {
        Labels {
            on: "Подключено · Германия".into(),
            connecting: "Подключение".into(),
            off: "Отключено".into(),
            disconnect: "Отключить".into(),
            channel: "Состояние VPN".into(),
            except: "Выбранные приложения без VPN".into(),
            only: "Через VPN только выбранные приложения".into(),
            server: "Германия".into(),
            connect: "Подключить".into(),
            failed: "Не удалось подключиться".into(),
        }
    }

    fn source() -> Value {
        json!({
            "remarks": "🇩🇪 Тест",
            "env": { "xray.location.asset": "/sdcard" },
            "inbounds": [{ "tag": "socks", "protocol": "socks", "port": 10808 }],
            "outbounds": [{ "tag": "proxy", "protocol": "freedom" }],
            "routing": { "rules": [{ "inboundTag": ["socks"], "outboundTag": "proxy" }] }
        })
    }

    fn run(source: &Value) -> Result<Value, PrepareError> {
        let (text, _) = build(
            "best",
            source,
            &GeoBases::default(),
            &BTreeMap::new(),
            &Probe {
                url: "https://example.com/204".into(),
                reserve_url: "https://example.org/204".into(),
                timeout_sec: 5,
                parallel: 1,
            },
            &labels(),
        )?;
        Ok(serde_json::from_str(text.expose()).unwrap_or(Value::Null))
    }

    #[test]
    fn launch_carries_everything_the_vpn_process_needs() {
        let Ok(launch) = run(&source()) else {
            panic!("build")
        };
        assert_eq!(launch["app"], env!("CARGO_PKG_VERSION"));
        assert_eq!(launch["server"], "best");
        assert_eq!(launch["probeUrl"], "https://example.com/204");
        assert_eq!(launch["probeReserve"], "https://example.org/204");
        assert_eq!(launch["labels"]["on"], "Подключено · Германия");
        assert_eq!(launch["labels"]["server"], "Германия");
        let text = launch["config"].as_str().unwrap_or_default();
        let config: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        // Вход — TUN без системных настроек, `env` — только наш, с метками вместо значений.
        assert_eq!(config["inbounds"][0]["protocol"], "tun");
        assert!(config["inbounds"][0]["settings"].get("gateway").is_none());
        assert_eq!(
            config["env"],
            json!({ "xray.tun.fd": TUN_FD_MARK, "xray.location.asset": ASSETS_MARK })
        );
        // `:vpn` заменяет метки вместе с кавычками: каждая встречается ровно один раз.
        for mark in [TUN_FD_MARK, ASSETS_MARK] {
            assert_eq!(text.matches(&format!("\"{mark}\"")).count(), 1, "{mark}");
        }
    }

    /// Так конфиг сохраняла версия 0.10.0.
    #[test]
    fn launch_saved_by_an_older_version_is_brought_up_to_date() {
        let user = json!({ "id": "11111111-2222-4333-8444-555555555555", "encryption": "none" });
        let old = json!({
            "env": { "xray.tun.fd": TUN_FD_MARK, "xray.location.asset": ASSETS_MARK },
            "outbounds": [{ "tag": "proxy", "protocol": "vless", "settings": {
                "vnext": [{ "address": "example.com", "port": 443, "users": [user] }]
            } }, { "tag": "direct", "protocol": "freedom" }]
        });
        let text = upgrade(&old.to_string()).unwrap_or_default();
        let new: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let settings = &new["outbounds"][0]["settings"];
        assert_eq!(settings["address"], "example.com");
        assert_eq!(settings["id"], user["id"]);
        assert!(settings.get("vnext").is_none());
        assert_eq!(new["env"], old["env"]);
        assert_eq!(new["outbounds"][1], old["outbounds"][1]);
        // Конфиг нынешнего вида не меняется.
        assert_eq!(upgrade(&text), Some(text));
        assert_eq!(upgrade("не JSON"), None);
    }

    #[test]
    fn a_mark_from_the_subscription_is_refused() {
        let mut odd = source();
        odd["outbounds"][0]["tag"] = json!(TUN_FD_MARK);
        assert_eq!(run(&odd).err(), Some(PrepareError::OddField));
        assert_eq!(run(&json!([])).err(), Some(PrepareError::NotObject));
    }
}
