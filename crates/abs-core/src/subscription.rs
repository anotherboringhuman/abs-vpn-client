//! Ответ панели Remnawave: заголовки и тело. Правила — `docs/subscription.md`,
//! эталон — `check` в `scripts/sub.mjs`.
//!
//! Данные недоверенные: размер ограничен, ошибки разбора не роняют приложение.

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::{AppConfig, Subsection};
use crate::remark::{Remark, RemarkParser};
use crate::secret::Secret;

/// Больше подписка быть не может: защита от бесконечного ответа.
pub const MAX_BODY: usize = 16 * 1024 * 1024;

/// Обновление подписки, если панель не прислала `profile-update-interval`.
pub const DEFAULT_UPDATE_HOURS: u32 = 12;

/// id «Лучшей локации» в списке и в проверке задержки.
pub const BEST_ID: &str = "best";

/// id секции «Все локации» (серверы до первого заголовка).
pub const DEFAULT_SECTION_ID: &str = "all";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SubscriptionError {
    #[error("подписка больше 16 МБ")]
    TooLarge,
    #[error("ответ не массив конфигов: в панели не настроено правило для User-Agent приложения")]
    NotArray,
    #[error("в config/app.json неверное регулярное выражение: {0}")]
    Pattern(String),
}

impl From<regex::Error> for SubscriptionError {
    fn from(e: regex::Error) -> Self {
        Self::Pattern(e.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Vless,
    Hysteria2,
    Trojan,
    Shadowsocks,
    Vmess,
}

impl Protocol {
    fn from_outbound(protocol: &str) -> Option<Self> {
        match protocol {
            "vless" => Some(Self::Vless),
            "hysteria" | "hysteria2" => Some(Self::Hysteria2),
            "trojan" => Some(Self::Trojan),
            "shadowsocks" => Some(Self::Shadowsocks),
            "vmess" => Some(Self::Vmess),
            _ => None,
        }
    }

    /// Протокол outbound из конфига.
    pub fn of(outbound: &Value) -> Option<Self> {
        outbound
            .get("protocol")
            .and_then(Value::as_str)
            .and_then(Self::from_outbound)
    }

    /// Название для логов и проверок.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Vless => "VLESS",
            Self::Hysteria2 => "Hysteria 2",
            Self::Trojan => "Trojan",
            Self::Shadowsocks => "Shadowsocks",
            Self::Vmess => "VMess",
        }
    }
}

// ---------------------------------------------------------------- заголовки

/// Что панель сообщила в заголовках ответа.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    /// До какого момента действует подписка, мс; None — без срока (`expire=0`) или не сообщили.
    pub expires_at: Option<u64>,
    /// Израсходовано байт.
    pub used: u64,
    /// Лимит трафика в байтах; 0 — без лимита.
    pub total: u64,
    /// Когда обновится трафик, мс (`subscription-refill-date`).
    pub refill_at: Option<u64>,
    /// `x-hwid-max-devices-reached: true`.
    pub devices_limit: bool,
    /// `x-hwid-not-supported: true`: панель не получила `x-hwid`, это ошибка клиента.
    pub hwid_not_supported: bool,
    /// `profile-update-interval`, часы.
    pub update_hours: Option<u32>,
}

/// Почему подписка не работает, если не работает.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Limit {
    Expired,
    Traffic,
    Devices,
}

impl Info {
    /// Разбирает заголовки ответа. Имена — без учёта регистра.
    pub fn from_headers<'a>(headers: impl IntoIterator<Item = (&'a str, &'a str)>) -> Self {
        let mut info = Self::default();
        for (name, value) in headers {
            let value = decode_value(value);
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "subscription-userinfo" => {
                    let mut upload = 0u64;
                    let mut download = 0u64;
                    for part in value.split(';') {
                        let Some((k, v)) = part.split_once('=') else {
                            continue;
                        };
                        let n = parse_number(v);
                        match k.trim() {
                            "upload" => upload = n,
                            "download" => download = n,
                            "total" => info.total = n,
                            "expire" => info.expires_at = seconds_to_ms(n),
                            _ => {}
                        }
                    }
                    info.used = upload.saturating_add(download);
                }
                "subscription-refill-date" => info.refill_at = seconds_to_ms(parse_number(value)),
                "x-hwid-max-devices-reached" => {
                    info.devices_limit = value.eq_ignore_ascii_case("true")
                }
                "x-hwid-not-supported" => {
                    info.hwid_not_supported = value.eq_ignore_ascii_case("true")
                }
                "profile-update-interval" => {
                    info.update_hours = value.parse::<u32>().ok().filter(|h| *h > 0);
                }
                _ => {}
            }
        }
        info
    }

    /// Причина, по которой серверы могли подмениться сообщениями панели. Срок проверяется на `now_ms`.
    pub fn limit(&self, now_ms: u64) -> Option<Limit> {
        if self.devices_limit {
            Some(Limit::Devices)
        } else if self.expires_at.is_some_and(|t| t <= now_ms) {
            Some(Limit::Expired)
        } else if self.total > 0 && self.used >= self.total {
            Some(Limit::Traffic)
        } else {
            None
        }
    }

    /// Через сколько часов обновлять подписку: из панели, от 1 часа до недели.
    pub fn update_every_hours(&self) -> u32 {
        self.update_hours
            .unwrap_or(DEFAULT_UPDATE_HOURS)
            .clamp(1, 24 * 7)
    }
}

/// Значения с префиксом `base64:` панель кодирует.
fn decode_value(value: &str) -> String {
    use base64::Engine as _;
    let Some(encoded) = value.trim().strip_prefix("base64:") else {
        return value.to_string();
    };
    base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .unwrap_or_default()
}

fn parse_number(value: &str) -> u64 {
    let value = value.trim();
    value
        .parse::<u64>()
        .ok()
        // Панель иногда присылает дробные числа.
        .or_else(|| {
            value
                .parse::<f64>()
                .ok()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f as u64)
        })
        .unwrap_or(0)
}

fn seconds_to_ms(seconds: u64) -> Option<u64> {
    (seconds > 0).then(|| seconds.saturating_mul(1000))
}

// ---------------------------------------------------------------- тело

/// Строка списка серверов. Сериализуется для интерфейса (`src/vpn/types.ts → Server`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub id: String,
    pub name: String,
    pub country: Option<String>,
    pub protocol: Option<Protocol>,
    pub markers: Vec<String>,
    /// Номер конфига в ответе панели.
    #[serde(skip)]
    pub config: usize,
    /// Сколько серверов стоит за строкой (больше одного — балансер).
    #[serde(skip)]
    pub proxies: usize,
    /// Сервер выбирается сам из нескольких.
    pub balancer: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Section {
    pub id: String,
    /// id секции из `config/app.json → sections` или `subsections`; None — «Все локации»
    /// или незнакомая.
    pub known: Option<String>,
    /// Текст заголовка без стрелок; пусто — «Все локации».
    pub title: String,
    pub servers: Vec<Server>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerList {
    /// «Лучшая локация»: хост с «лучш» в названии, иначе первый сервер.
    pub best: Option<Server>,
    pub sections: Vec<Section>,
    /// Сколько «хостов-сообщений» панели (адрес `0.0.0.0`) пропущено.
    #[serde(skip)]
    pub messages: usize,
    /// Эмодзи, которых нет в `config/app.json → markers`.
    #[serde(skip)]
    pub unknown_markers: Vec<String>,
}

impl ServerList {
    /// Все серверы, кроме «Лучшей локации», по порядку.
    pub fn servers(&self) -> impl Iterator<Item = &Server> {
        self.sections.iter().flat_map(|s| s.servers.iter())
    }

    pub fn len(&self) -> usize {
        self.servers().count()
    }

    pub fn is_empty(&self) -> bool {
        self.best.is_none() && self.len() == 0
    }
}

/// Разобранная подписка: список для экрана и конфиги для ядра.
#[derive(Debug)]
pub struct Parsed {
    pub list: ServerList,
    /// Конфиги из ответа по номерам (`Server::config`). Внутри адреса и ключи.
    pub configs: Secret<Vec<Value>>,
}

/// Служебные выходы. `direct` и `block` — вторые имена `freedom` и `blackhole` в Xray.
const SERVICE: [&str; 6] = ["freedom", "direct", "blackhole", "block", "dns", "loopback"];

/// Протокол outbound так, как его поймёт Xray: регистр он не различает. `None` — протокола нет
/// или в названии не латиница: Xray сводит часть чужих букв к латинским (`dİrect` для него —
/// `direct`), и такое название значило бы для ядра не то, что для нас.
pub(crate) fn protocol(outbound: &Value) -> Option<String> {
    outbound
        .get("protocol")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty() && name.is_ascii())
        .map(str::to_ascii_lowercase)
}

/// Outbound — сервер, а не служебный выход.
pub(crate) fn is_proxy(outbound: &Value) -> bool {
    protocol(outbound).is_some_and(|name| !SERVICE.contains(&name.as_str()))
}

fn proxies(config: &Value) -> Vec<&Value> {
    config
        .get("outbounds")
        .and_then(Value::as_array)
        .map(|list| list.iter().filter(|o| is_proxy(o)).collect())
        .unwrap_or_default()
}

fn address(outbound: &Value) -> &str {
    let settings = &outbound["settings"];
    settings["vnext"][0]["address"]
        .as_str()
        .or_else(|| settings["servers"][0]["address"].as_str())
        .or_else(|| settings["address"].as_str())
        .unwrap_or("")
}

/// «Хост-сообщение» панели: все прокси указывают на `0.0.0.0`.
fn is_message(config: &Value) -> bool {
    let list = proxies(config);
    !list.is_empty() && list.iter().all(|o| address(o) == "0.0.0.0")
}

/// Короткий устойчивый id из текста (FNV-1a): тот же сервер после обновления — тот же id.
fn stable_id(prefix: &str, text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{prefix}{hash:016x}")
}

fn case_insensitive(pattern: &str) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pattern).case_insensitive(true).build()
}

/// Серверы секции `part.from` с общим началом названия — в свою секцию сразу после неё, без этого
/// начала. id серверов прежние: выбранный остаётся выбранным.
fn split_section(
    sections: &mut Vec<Section>,
    pattern: &Regex,
    part: &Subsection,
    seen_ids: &mut std::collections::HashSet<String>,
) {
    let mut at = 0;
    while at < sections.len() {
        let section = &mut sections[at];
        at += 1;
        if section.known.as_deref() != Some(part.from.as_str()) {
            continue;
        }
        let (mut servers, rest) = std::mem::take(&mut section.servers)
            .into_iter()
            .partition::<Vec<_>, _>(|s| pattern.find(&s.name).is_some_and(|m| m.start() == 0));
        section.servers = rest;
        if servers.is_empty() {
            continue;
        }
        for server in &mut servers {
            let name = pattern.replace(&server.name, "").trim().to_string();
            // Кроме этого начала, в названии ничего нет: пустой строки в списке быть не должно.
            if !name.is_empty() {
                server.name = name;
            }
        }
        let mut id = part.id.clone();
        while !seen_ids.insert(id.clone()) {
            id.push('+');
        }
        sections.insert(
            at,
            Section {
                id,
                known: Some(part.id.clone()),
                title: String::new(),
                servers,
            },
        );
        at += 1;
    }
}

/// Разбирает тело ответа: массив конфигов Xray с `remarks`.
pub fn parse_body(text: &str, app: &AppConfig) -> Result<Parsed, SubscriptionError> {
    if text.len() > MAX_BODY {
        return Err(SubscriptionError::TooLarge);
    }
    let text = text.trim_start_matches('\u{FEFF}');
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else {
        return Err(SubscriptionError::NotArray);
    };

    let remarks = RemarkParser::new(app)?;
    let known_sections = app
        .sections
        .iter()
        .map(|s| case_insensitive(&s.pattern).map(|re| (re, s.id.clone())))
        .collect::<Result<Vec<_>, _>>()?;
    let subsections = app
        .subsections
        .iter()
        .map(|s| case_insensitive(&s.pattern).map(|re| (re, s)))
        .collect::<Result<Vec<_>, _>>()?;
    let best_pattern = case_insensitive(&app.best_location.pattern)?;

    let mut list = ServerList::default();
    let mut sections = vec![Section {
        id: DEFAULT_SECTION_ID.into(),
        known: None,
        title: String::new(),
        servers: Vec::new(),
    }];
    let mut best_index: Option<(usize, usize)> = None;
    let mut first: Option<Server> = None;
    let mut seen_ids = std::collections::HashSet::new();

    for (index, config) in items.iter().enumerate() {
        let Some(object) = config.as_object() else {
            continue;
        };
        let remark = object.get("remarks").and_then(Value::as_str).unwrap_or("");
        let name = match remarks.parse(remark) {
            Remark::Section { title } => {
                let known = known_sections
                    .iter()
                    .find(|(re, _)| re.is_match(&title))
                    .map(|(_, id)| id.clone());
                let mut id = known.clone().unwrap_or_else(|| stable_id("g", &title));
                while !seen_ids.insert(id.clone()) {
                    id.push('+');
                }
                sections.push(Section {
                    id,
                    known,
                    title,
                    servers: Vec::new(),
                });
                continue;
            }
            Remark::Server(name) => name,
        };
        if is_message(config) {
            list.messages += 1;
            continue;
        }
        for u in name.unknown {
            if !list.unknown_markers.contains(&u) {
                list.unknown_markers.push(u);
            }
        }

        let outbounds = proxies(config);
        let protocol = outbounds.first().and_then(|o| Protocol::of(o));
        let balancer = config["routing"]["balancers"]
            .as_array()
            .is_some_and(|b| !b.is_empty());
        let section = sections.len() - 1;
        let mut id = stable_id("s", &format!("{}\n{remark}", sections[section].id));
        while !seen_ids.insert(id.clone()) {
            id.push('+');
        }
        let server = Server {
            id,
            name: name.title,
            country: name.country,
            protocol,
            markers: name.markers,
            config: index,
            proxies: outbounds.len(),
            balancer,
        };
        if first.is_none() {
            first = Some(server.clone());
        }
        if best_index.is_none() && best_pattern.is_match(&server.name) {
            best_index = Some((section, sections[section].servers.len()));
        }
        sections[section].servers.push(server);
    }

    // «Лучшая локация»: найденная по названию убирается из секции, первая по порядку — остаётся.
    let best = match best_index {
        Some((section, at)) => Some(sections[section].servers.remove(at)),
        None => first,
    };
    list.best = best.map(|server| Server {
        id: BEST_ID.into(),
        country: None,
        markers: Vec::new(),
        name: app.best_location.ru.clone(),
        ..server
    });

    for (pattern, part) in &subsections {
        split_section(&mut sections, pattern, part, &mut seen_ids);
    }

    // Одинаковые названия в секции: «Польша», «Польша 2». Номер не совпадает с названием,
    // которое уже есть в панели («Польша 2» из панели → следующая копия станет «Польша 3»).
    for section in &mut sections {
        let mut taken: std::collections::HashSet<String> =
            section.servers.iter().map(|s| s.name.clone()).collect();
        let mut seen = std::collections::HashSet::new();
        for server in &mut section.servers {
            if seen.insert(server.name.clone()) {
                continue;
            }
            let mut n = 2;
            while taken.contains(&format!("{} {n}", server.name)) {
                n += 1;
            }
            server.name = format!("{} {n}", server.name);
            taken.insert(server.name.clone());
        }
    }

    list.sections = sections
        .into_iter()
        .filter(|s| !s.servers.is_empty())
        .collect();
    Ok(Parsed {
        list,
        configs: Secret::new(items),
    })
}

// ---------------------------------------------------------------- ответ целиком

/// Почему ответ панели не подписка.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ResponseError {
    /// 404 или 410: панель не знает такой ключ.
    #[error("панель ответила {0}: ключ не найден")]
    NotFound(u16),
    /// Другой код ответа: сбой панели или прокси перед ней.
    #[error("панель ответила {0}")]
    Status(u16),
    /// `x-hwid-not-supported: true`: панель не получила id устройства — ошибка в клиенте.
    #[error("панель не получила x-hwid")]
    HwidNotSupported,
    #[error(transparent)]
    Body(#[from] SubscriptionError),
}

/// Разбирает ответ панели целиком: код, заголовки, тело. Лимит устройств и конец подписки —
/// не ошибка ответа: это `Info::limit`, решает вызывающий.
pub fn parse_response<'a>(
    status: u16,
    headers: impl IntoIterator<Item = (&'a str, &'a str)>,
    body: &str,
    app: &AppConfig,
) -> Result<(Info, Parsed), ResponseError> {
    match status {
        200..=299 => {}
        404 | 410 => return Err(ResponseError::NotFound(status)),
        other => return Err(ResponseError::Status(other)),
    }
    let info = Info::from_headers(headers);
    if info.hwid_not_supported {
        return Err(ResponseError::HwidNotSupported);
    }
    let parsed = parse_body(body, app)?;
    Ok((info, parsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> AppConfig {
        let Ok(config) = AppConfig::bundled() else {
            panic!("bundled config");
        };
        config
    }

    #[test]
    fn userinfo_and_flags() {
        let info = Info::from_headers([
            (
                "Subscription-Userinfo",
                "upload=10; download=20; total=30; expire=1700000000",
            ),
            ("subscription-refill-date", "1700001000"),
            ("profile-update-interval", "6"),
            ("x-hwid-max-devices-reached", "true"),
        ]);
        assert_eq!(info.used, 30);
        assert_eq!(info.total, 30);
        assert_eq!(info.expires_at, Some(1_700_000_000_000));
        assert_eq!(info.refill_at, Some(1_700_001_000_000));
        assert_eq!(info.update_every_hours(), 6);
        assert!(info.devices_limit);
        assert_eq!(info.limit(0), Some(Limit::Devices));
    }

    #[test]
    fn zero_means_unlimited() {
        let info = Info::from_headers([(
            "subscription-userinfo",
            "upload=5; download=5; total=0; expire=0",
        )]);
        assert_eq!(info.expires_at, None);
        assert_eq!(info.limit(u64::MAX), None);
        assert_eq!(info.update_every_hours(), DEFAULT_UPDATE_HOURS);
    }

    #[test]
    fn expired_and_traffic() {
        let info = Info::from_headers([(
            "subscription-userinfo",
            "upload=0; download=0; total=0; expire=100",
        )]);
        assert_eq!(info.limit(99_999), None);
        assert_eq!(info.limit(100_000), Some(Limit::Expired));
        let info = Info::from_headers([(
            "subscription-userinfo",
            "upload=60; download=40; total=100; expire=0",
        )]);
        assert_eq!(info.limit(0), Some(Limit::Traffic));
    }

    #[test]
    fn base64_values() {
        // "upload=1; download=2; total=0; expire=0"
        let info = Info::from_headers([(
            "subscription-userinfo",
            "base64:dXBsb2FkPTE7IGRvd25sb2FkPTI7IHRvdGFsPTA7IGV4cGlyZT0w",
        )]);
        assert_eq!(info.used, 3);
    }

    #[test]
    fn not_an_array() {
        assert_eq!(
            parse_body("<html>", &app()).err(),
            Some(SubscriptionError::NotArray)
        );
        assert_eq!(
            parse_body("{\"a\":1}", &app()).err(),
            Some(SubscriptionError::NotArray)
        );
    }

    #[test]
    fn too_large() {
        let text = " ".repeat(MAX_BODY + 1);
        assert_eq!(
            parse_body(&text, &app()).err(),
            Some(SubscriptionError::TooLarge)
        );
    }

    #[test]
    fn best_falls_back_to_first_server() {
        let body = r#"[{"remarks":"🇩🇪 Германия","outbounds":[{"protocol":"vless","settings":{"vnext":[{"address":"s1.example.com"}]}}]}]"#;
        let Ok(parsed) = parse_body(body, &app()) else {
            panic!("parses")
        };
        let best = parsed
            .list
            .best
            .as_ref()
            .map(|b| (b.id.as_str(), b.config, b.country.clone()));
        assert_eq!(best, Some((BEST_ID, 0, None)));
        // Первый сервер остаётся и в общем списке.
        assert_eq!(parsed.list.len(), 1);
    }

    #[test]
    fn duplicate_numbers_do_not_collide() {
        let server =
            |name: &str| format!(r#"{{"remarks":"{name}","outbounds":[{{"protocol":"vless"}}]}}"#);
        let body = format!(
            "[{},{},{},{}]",
            server("🇩🇪 Лучшая"),
            server("🇵🇱 Польша"),
            server("🇵🇱 Польша 2"),
            server("🇵🇱 Польша")
        );
        let Ok(parsed) = parse_body(&body, &app()) else {
            panic!("parses")
        };
        let names: Vec<&str> = parsed.list.servers().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Польша", "Польша 2", "Польша 3"]);
    }

    #[test]
    fn hysteria_gets_its_own_section() {
        let server =
            |name: &str| format!(r#"{{"remarks":"{name}","outbounds":[{{"protocol":"vless"}}]}}"#);
        let body = format!(
            "[{},{},{},{},{},{},{},{},{}]",
            server("Лучшая локация"),
            server("🇩🇪 Hysteria | Германия"),
            server("⬇️ Быстрые локации ⬇️"),
            server("🇵🇱 Польша"),
            server("🇵🇱 Hysteria | Польша ⭐️"),
            server("🇵🇱 hysteria|Польша"),
            server("Hysteria |"),
            server("⬇️ Прочие ⬇️"),
            server("🇮🇹 Италия | Hysteria"),
        );
        let Ok(parsed) = parse_body(&body, &app()) else {
            panic!("parses")
        };
        let view: Vec<(&str, Vec<&str>)> = parsed
            .list
            .sections
            .iter()
            .map(|s| {
                let names = s.servers.iter().map(|s| s.name.as_str()).collect();
                (s.id.as_str(), names)
            })
            .collect();
        assert_eq!(
            view,
            [
                // Делим только «Быстрые»: в остальных секциях названия — как в панели.
                ("all", vec!["Hysteria | Германия"]),
                ("fast", vec!["Польша"]),
                ("hysteria", vec!["Польша", "Польша 2", "Hysteria |"]),
                ("other", vec!["Италия | Hysteria"]),
            ]
        );
        // Прежний id: выбранный в 1.0.0 сервер не сбрасывается на «Лучшую локацию».
        let hysteria = &parsed.list.sections[2];
        assert_eq!(hysteria.known.as_deref(), Some("hysteria"));
        assert_eq!(
            hysteria.servers[0].id,
            stable_id("s", "fast\n🇵🇱 Hysteria | Польша ⭐️")
        );
        assert_eq!(hysteria.servers[0].country.as_deref(), Some("pl"));
    }

    #[test]
    fn configs_are_hidden_from_debug() {
        let Ok(parsed) = parse_body("[]", &app()) else {
            panic!("parses")
        };
        assert!(format!("{parsed:?}").contains("configs: ***"));
    }
}
