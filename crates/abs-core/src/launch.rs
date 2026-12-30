//! Запуск VPN на Android (`docs/architecture.md`, «Android»).
//!
//! Процесс `:vpn` поднимается без приложения: из плитки, после перезагрузки, как «Постоянная
//! VPN». Поэтому приложение готовит всё заранее и кладёт на диск в зашифрованном виде:
//! готовый конфиг, адрес проверки и надписи для уведомления и плитки.
//!
//! Номер дескриптора TUN и папка с геобазами известны только в момент запуска. В конфиге
//! на их месте стоят метки, которые `:vpn` заменяет перед передачей ядру. Больше он в конфиге
//! ничего не трогает.
//!
//! Сайты и свои локации — тоже правила этого конфига. Приложение со своей локацией ядро узнаёт
//! по номеру: его подставляет `:vpn` вместо меток `__ABS_UID_…__` (`split::uid_mark`).

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Value, json};

use crate::apps::{Chosen, Done, Split};
use crate::geo::GeoBases;
use crate::prepare::{Platform, PrepareError, flatten_server, prepare};
use crate::split::{self, Here};
use crate::{AppConfig, Secret, routing};

/// Вместо этой метки `:vpn` подставит номер дескриптора TUN (`xray.tun.fd`).
pub const TUN_FD_MARK: &str = "__ABS_TUN_FD__";
/// Вместо этой метки `:vpn` подставит папку с геобазами (`xray.location.asset`).
pub const ASSETS_MARK: &str = "__ABS_ASSETS__";

/// Так начинаются все метки. В подписке им взяться неоткуда.
const MARKS: &str = "__ABS_";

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
    /// То же про сайты: в том режиме, который выбран сейчас.
    pub sites: String,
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
    /// Тот же сервер без сайтов и локаций: если ядро не примет `config`. `None` — их и не выбирали.
    plain: Option<String>,
    /// Что из выбора стоит в `config`: число приложений со своей локацией и сайты.
    placed: u32,
    sites: Option<Split>,
    /// Выбор сайтов и локаций текстом: изменился — ядро надо запустить заново.
    choice: String,
    probe_url: &'a str,
    /// Второй сайт проверки: хватает любого из двух.
    probe_reserve: &'a str,
    labels: &'a Labels,
}

/// Готовит элемент подписки для Android. `notes` — что пришлось поправить из-за геобаз и почему
/// не действует выбор сайтов или локаций.
pub fn build(
    server: &str,
    source: &Value,
    geo: &GeoBases,
    app: &AppConfig,
    labels: &Labels,
    chosen: &Chosen,
) -> Result<(Secret<String>, Vec<String>), PrepareError> {
    let ready = |source: &Value| {
        let source = routing::apply(source, app);
        // Метка, пришедшая из подписки, подменила бы чужое поле номером дескриптора.
        if source.to_string().contains(MARKS) {
            return Err(PrepareError::OddField);
        }
        prepare(&source, Platform::Android, geo, &app.geo_aliases)
    };
    let prepared = ready(source)?;
    let mut notes = prepared.notes;
    let plain = prepared.config.expose();
    let (config, done) = with_choice(server, plain, chosen, app, &mut notes, ready);
    let launch = Launch {
        app: env!("CARGO_PKG_VERSION"),
        server,
        plain: (!done.is_empty()).then(|| with_env(plain)).transpose()?,
        config: &with_env(&config)?,
        placed: done.apps.map_or(0, |apps| apps.placed),
        sites: done.sites,
        choice: json!([chosen.choice.places, chosen.choice.sites]).to_string(),
        probe_url: &app.probe.url,
        probe_reserve: &app.probe.reserve_url,
        labels,
    };
    let text = serde_json::to_string(&launch).map_err(|_| PrepareError::NotObject)?;
    Ok((Secret::new(text), notes))
}

/// Конфиг с сайтами и локациями. Не вышло — прежний: через VPN и его главный сервер идут все, кого
/// не выпустила сама система.
fn with_choice(
    server: &str,
    plain: &Value,
    chosen: &Chosen,
    app: &AppConfig,
    notes: &mut Vec<String>,
    ready: impl Fn(&Value) -> Result<crate::prepare::Prepared, PrepareError>,
) -> (Value, Done) {
    let mut config = plain.clone();
    let mut places = BTreeMap::new();
    for (id, source) in &chosen.servers {
        match ready(source.expose()) {
            Ok(prepared) => {
                places.insert(id.clone(), prepared.config.expose().clone());
            }
            Err(why) => notes.push(format!("локация {id}: {why}")),
        }
    }
    let here = Here {
        server,
        places: &places,
        hosts: &app.own_hosts(),
        ..Here::bare(Platform::Android)
    };
    match split::apply(&mut config, &chosen.choice, &here) {
        Ok(done) => (config, done),
        Err(why) => {
            notes.push(format!("выбор сайтов и локаций не действует: {why}"));
            (config, Done::default())
        }
    }
}

/// `env` из подписки подготовка убрала. Свой нужен: так Xray узнаёт дескриптор TUN,
/// который Android выдаёт только при запуске, и папку с геобазами.
fn with_env(config: &Value) -> Result<String, PrepareError> {
    let mut config = config.clone();
    let root = config.as_object_mut().ok_or(PrepareError::NotObject)?;
    root.insert(
        "env".into(),
        json!({ "xray.tun.fd": TUN_FD_MARK, "xray.location.asset": ASSETS_MARK }),
    );
    Ok(config.to_string())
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
    use crate::apps::Choice;
    use crate::sites::Picks;

    fn labels() -> Labels {
        Labels {
            on: "Подключено · Германия".into(),
            connecting: "Подключение".into(),
            off: "Отключено".into(),
            disconnect: "Отключить".into(),
            channel: "Состояние VPN".into(),
            except: "Выбранные приложения без VPN".into(),
            only: "Через VPN только выбранные приложения".into(),
            sites: "Выбранные сайты без VPN".into(),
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

    fn run_with(source: &Value, chosen: &Chosen) -> Result<Value, PrepareError> {
        let Ok(mut app) = AppConfig::bundled() else {
            panic!("app.json")
        };
        app.probe.url = "https://example.com/204".into();
        app.probe.reserve_url = "https://example.org/204".into();
        let geo = GeoBases::default();
        let (text, _) = build("best", source, &geo, &app, &labels(), chosen)?;
        Ok(serde_json::from_str(text.expose()).unwrap_or(Value::Null))
    }

    fn run(source: &Value) -> Result<Value, PrepareError> {
        run_with(source, &Chosen::default())
    }

    /// Приложение со своей локацией, сайт мимо VPN и сайт через ту же локацию.
    fn chosen(place: Value) -> Chosen {
        let owned = |list: &[(&str, &str)]| -> BTreeMap<String, String> {
            let list = list.iter();
            list.map(|(a, b)| (a.to_string(), b.to_string())).collect()
        };
        Chosen {
            choice: Choice {
                apps: ["ru.bank".to_string(), "org.app".to_string()].into(),
                places: owned(&[("org.app", "pl")]),
                sites: Picks {
                    sites: ["ozon".to_string(), "youtube".to_string()].into(),
                    places: owned(&[("youtube", "pl")]),
                    ..Picks::default()
                },
                ..Choice::default()
            },
            servers: [("pl".to_string(), Secret::new(place))].into(),
        }
    }

    #[test]
    fn sites_and_places_travel_with_the_launch() {
        let vless = |address: &str| {
            json!({ "outbounds": [{ "tag": "proxy", "protocol": "vless",
                "settings": { "address": address, "port": 443 } }] })
        };
        let (main, place) = (vless("main.example"), vless("place.example"));
        let Ok(launch) = run_with(&main, &chosen(place.clone())) else {
            panic!("build")
        };
        let text = |key: &str| launch[key].as_str().unwrap_or_default().to_string();
        assert!(text("config").contains("place.example"));
        assert!(text("config").contains("\"__ABS_UID_org.app__\""));
        // Запасной конфиг: тот же сервер, а выбора в нём нет.
        assert!(text("plain").contains("main.example") && text("plain").contains(TUN_FD_MARK));
        assert!(!text("plain").contains("place.example") && !text("plain").contains("__ABS_UID"));
        assert_eq!(launch["placed"], 1);
        assert_eq!(
            launch["sites"],
            json!({ "mode": "except", "count": 2, "placed": 1 })
        );
        // По этой строке `:vpn` видит, что выбор другой. Обновилась подписка — строка прежняя.
        let again = run_with(&main, &chosen(vless("new.example")));
        assert_eq!(
            again.map(|l| l["choice"].clone()),
            Ok(launch["choice"].clone())
        );

        // Ничего не выбрано — в запуске только обычный конфиг.
        let Ok(launch) = run(&main) else {
            panic!("build")
        };
        assert!(launch["plain"].is_null() && launch["sites"].is_null());
        assert_eq!(launch["placed"], 0);

        // Локация с чужой меткой не годится, а главный сервер работает.
        let Ok(launch) = run_with(&main, &chosen(vless("__ABS_UID_ru.bank__"))) else {
            panic!("build")
        };
        let config = launch["config"].as_str().unwrap_or_default();
        assert!(!config.contains("__ABS_UID_ru.bank__") && config.contains("main.example"));
        assert_eq!(launch["placed"], 0);
        assert_eq!(launch["sites"]["placed"], 0);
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
