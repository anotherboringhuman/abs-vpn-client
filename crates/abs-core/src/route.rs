//! Куда пойдёт сайт: какое правило владельца сработает и какой это выход (`docs/core.md`,
//! «Сверка маршрутов»). Для скрытой страницы разработчика и тестов, не для работы VPN.
//!
//! Ответ даёт само ядро: отдельный процесс с копией конфига, где вместо серверов заглушки.
//! Условия и порядок правил в копии те же. Меняется только то, что на выбор правила не влияет:
//!
//! - вход — SOCKS на `127.0.0.1` с паролем, с той же меткой и тем же `sniffing`;
//! - у каждого правила своя метка `ruleTag`: по ней журнал ядра называет сработавшее;
//! - все выходы — `blackhole` с прежними метками, вместо балансера — заглушка с его именем:
//!   ни одного соединения наружу;
//! - адрес сайта уже известен (`dns.hosts`), DNS-серверов нет.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Secret;
use crate::geo::GeoBases;

use crate::prepare::{Platform, PrepareError, TUN_TAG, prepare};
use crate::subscription::protocol;

/// Имя пользователя на входе.
pub const USER: &str = "abs";
const RULE: &str = "abs-rule-";
const OWN: &str = "abs-own-";
const BALANCER: &str = "abs-balancer-";

/// Какой трафик спрашиваем: у них бывают разные правила (`protocol`, `network`, `port`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Обычный сайт: HTTPS.
    Site,
    /// HTTP/3: тот же сайт по UDP.
    Quic,
    /// Торрент-клиент с тем же адресом.
    Torrent,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Site, Self::Quic, Self::Torrent];

    pub const fn port(self) -> u16 {
        match self {
            Self::Site | Self::Quic => 443,
            Self::Torrent => 6881,
        }
    }

    const fn network(self) -> &'static str {
        match self {
            Self::Site | Self::Torrent => "tcp",
            Self::Quic => "udp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Exit {
    Direct,
    Vpn,
    Block,
    /// Ответит модуль DNS.
    Dns,
    /// Ядро не назвало выход.
    Unknown,
}

/// Ответ на один вопрос.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    pub kind: Kind,
    pub exit: Exit,
    /// Метка выхода или балансера из конфига владельца.
    pub tag: String,
    /// Номер правила в конфиге владельца, с единицы. `None` — не сработало ни одно
    /// (выход по умолчанию) или сработало наше служебное.
    pub rule: Option<usize>,
    /// Правило так, как его написал владелец.
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    /// Имя сайта; `None` — спрашивают про адрес.
    pub host: Option<String>,
    pub ip: Ipv4Addr,
}

impl Query {
    /// `host` из недоверенного ввода: имя сайта латиницей (или в punycode) либо адрес IPv4.
    pub fn new(host: &str, ip: Ipv4Addr) -> Option<Self> {
        if let Ok(ip) = host.parse() {
            return Some(Self { host: None, ip });
        }
        let label = |l: &str| {
            (1..=63).contains(&l.len())
                && l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        };
        (host.len() <= 253 && host.contains('.') && host.split('.').all(label)).then(|| Self {
            host: Some(host.to_string()),
            ip,
        })
    }
}

impl Query {
    /// Имя сайта или адрес: то, из чего вопрос собирается снова.
    pub fn name(&self) -> String {
        self.host.clone().unwrap_or_else(|| self.ip.to_string())
    }
}

/// Имя сайта из того, что ввёл человек: можно вставить и ссылку целиком.
pub fn host_of(input: &str) -> Option<String> {
    let text = input.trim().to_lowercase();
    let text = text
        .split_once("://")
        .map_or(text.as_str(), |(_, rest)| rest);
    let text = text.split(['/', '?', '#']).next()?;
    let text = text.rsplit('@').next()?;
    let text = text.split(':').next()?.trim_end_matches('.');
    Query::new(text, Ipv4Addr::UNSPECIFIED).map(|_| text.to_string())
}

/// Вход ядра, у которого спрашиваем.
pub struct Entry<'a> {
    pub platform: Platform,
    pub port: u16,
    pub password: &'a Secret<String>,
    /// Файл журнала ядра. На Windows не нужен: там ядро пишет в свой вывод.
    pub log: Option<&'a str>,
    /// Папка геобаз. На Windows её называет служба при запуске ядра.
    pub assets: Option<&'a str>,
}

/// Конфиг для ядра и то, чем расшифровать его ответы.
#[derive(Debug)]
pub struct Plan {
    pub config: Secret<String>,
    /// Правила владельца по порядку.
    rules: Vec<String>,
    exits: BTreeMap<String, Exit>,
    /// Метка первого выхода: туда идёт всё, для чего правила нет.
    default: String,
    loops: Vec<String>,
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

fn exit_of(outbound: &Value) -> Exit {
    match protocol(outbound).as_deref() {
        Some("freedom" | "direct") => Exit::Direct,
        Some("blackhole" | "block") => Exit::Block,
        Some("dns") => Exit::Dns,
        Some("loopback") | None => Exit::Unknown,
        Some(_) => Exit::Vpn,
    }
}

/// Куда ведёт балансер: все его серверы — VPN, обычно так и есть.
fn exit_of_balancer(balancer: &Value, exits: &BTreeMap<String, Exit>) -> Exit {
    let prefixes: Vec<&str> = balancer["selector"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let fallback = balancer["fallbackTag"].as_str();
    let mut found: Option<Exit> = None;
    for (tag, exit) in exits {
        if prefixes.iter().any(|p| tag.starts_with(p)) || fallback == Some(tag) {
            match found {
                // Серверы ведут в разные стороны: какой из них выберет ядро, заранее не сказать.
                Some(other) if other != *exit => return Exit::Unknown,
                _ => found = Some(*exit),
            }
        }
    }
    found.unwrap_or(Exit::Unknown)
}

/// Собирает конфиг. `source` — элемент подписки как есть.
pub fn build(
    source: &Value,
    query: &Query,
    entry: &Entry,
    geo: &GeoBases,
    aliases: &BTreeMap<String, String>,
) -> Result<Plan, PrepareError> {
    // Метки ставим до подготовки: она может убрать правило, а номера нужны владельца.
    let mut marked = source.clone();
    let mut rules = Vec::new();
    if let Some(Value::Array(list)) = marked.get_mut("routing").and_then(|r| r.get_mut("rules")) {
        for (index, rule) in list.iter_mut().enumerate() {
            let Some(rule) = rule.as_object_mut() else {
                rules.push(String::new());
                continue;
            };
            let mut shown = rule.clone();
            shown.remove("type");
            rules.push(Value::Object(shown).to_string());
            // `webhook` сообщает о каждом срабатывании наружу: вопрос — не срабатывание.
            rule.retain(|key, _| {
                !key.eq_ignore_ascii_case("ruleTag") && !key.eq_ignore_ascii_case("webhook")
            });
            rule.insert("ruleTag".into(), json!(format!("{RULE}{index}")));
        }
    }
    let prepared = prepare(&marked, entry.platform, geo, aliases)?;
    let mut config = prepared.config.expose().clone();

    let mut exits = BTreeMap::new();
    let mut loops = Vec::new();
    let mut outbounds = Vec::new();
    let mut default = None;
    for outbound in config["outbounds"].as_array().into_iter().flatten() {
        let tag = text(outbound, "tag");
        default.get_or_insert_with(|| tag.clone());
        exits.insert(tag.clone(), exit_of(outbound));
        // `loopback` возвращает трафик в правила: это часть маршрута, а не выход.
        if protocol(outbound).as_deref() == Some("loopback") {
            loops.push(tag);
            outbounds.push(outbound.clone());
        } else {
            outbounds.push(json!({ "tag": tag, "protocol": "blackhole" }));
        }
    }
    let mut balancers = BTreeMap::new();
    for balancer in config["routing"]["balancers"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let tag = format!("{BALANCER}{}", text(balancer, "tag"));
        balancers.insert(tag.clone(), exit_of_balancer(balancer, &exits));
        outbounds.push(json!({ "tag": tag, "protocol": "blackhole" }));
    }
    exits.extend(balancers);

    if let Some(routing) = config.get_mut("routing").and_then(Value::as_object_mut) {
        routing.remove("balancers");
        for (index, rule) in routing
            .get_mut("rules")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
            .enumerate()
        {
            let Some(rule) = rule.as_object_mut() else {
                continue;
            };
            rule.entry("ruleTag")
                .or_insert_with(|| json!(format!("{OWN}{index}")));
            if let Some(tag) = rule.remove("balancerTag").as_ref().and_then(Value::as_str) {
                rule.insert("outboundTag".into(), json!(format!("{BALANCER}{tag}")));
            }
        }
    }

    // Имя сайта ядро узнаёт отсюда, а не из сети: серверы DNS в копии — тоже заглушки.
    let mut hosts = config["dns"]["hosts"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if let Some(host) = &query.host {
        hosts.insert(format!("full:{host}"), json!([query.ip.to_string()]));
    }
    let dns_tag = config["dns"]["tag"].clone();
    let mut dns = json!({ "hosts": hosts, "servers": ["127.0.0.1"], "queryStrategy": "UseIPv4" });
    if dns_tag.is_string() {
        dns["tag"] = dns_tag;
    }

    let sniffing = config["inbounds"][0]["sniffing"].clone();
    config["inbounds"] = json!([{
        "tag": TUN_TAG,
        "listen": "127.0.0.1",
        "port": entry.port,
        "protocol": "socks",
        "settings": {
            "auth": "password",
            "accounts": [{ "user": USER, "pass": entry.password.expose() }],
            "udp": true,
            "ip": "127.0.0.1",
        },
        "sniffing": sniffing,
    }]);
    config["outbounds"] = Value::Array(outbounds);
    config["dns"] = dns;
    // Правила ядро называет только на этом уровне. Журнал читаем сразу и нигде не храним.
    config["log"] = json!({ "loglevel": "info", "access": "none" });
    if let Some(path) = entry.log {
        config["log"]["error"] = json!(path);
    }
    if let Some(dir) = entry.assets {
        config["env"] = json!({ "xray.location.asset": dir });
    }
    if let Some(root) = config.as_object_mut() {
        root.remove("observatory");
        root.remove("burstObservatory");
    }
    Ok(Plan {
        config: Secret::new(config.to_string()),
        rules,
        exits,
        default: default.unwrap_or_default(),
        loops,
    })
}

/// Строка журнала ядра о выборе выхода: (метка правила, метка выхода, куда шёл трафик).
/// Проверено на 26.12.22 (`app/dispatcher/default.go`).
fn decision(line: &str) -> Option<(Option<&str>, Option<&str>, &str)> {
    let (_, said) = line.split_once("app/dispatcher: ")?;
    if let Some(target) = said.strip_prefix("default route for ") {
        return Some((None, None, target.trim()));
    }
    let (rule, rest) = match said.strip_prefix("Hit route rule: [") {
        Some(rest) => {
            let (rule, rest) = rest.split_once("] so ")?;
            (Some(rule), rest)
        }
        None => (None, said),
    };
    let (exit, target) = rest
        .strip_prefix("taking detour [")?
        .split_once("] for [")?;
    Some((rule, Some(exit), target.trim().strip_suffix(']')?))
}

impl Plan {
    /// Ядро так и не ответило.
    pub fn silent(kind: Kind) -> Hit {
        Hit {
            kind,
            exit: Exit::Unknown,
            tag: String::new(),
            rule: None,
            text: None,
        }
    }

    /// Что ядро решило. `None` — в журнале этого ещё нет.
    pub fn hit(&self, log: &str, query: &Query, kind: Kind) -> Option<Hit> {
        let (network, port) = (kind.network(), kind.port());
        let by_ip = format!("{network}:{}:{port}", query.ip);
        let by_name = query
            .host
            .as_ref()
            .map(|host| format!("{network}:{host}:{port}"));
        let (rule, exit) = log
            .lines()
            .filter_map(decision)
            .filter(|(_, _, target)| *target == by_ip || Some(*target) == by_name.as_deref())
            .map(|(rule, exit, _)| (rule, exit.unwrap_or(&self.default)))
            .rfind(|(_, exit)| !self.loops.iter().any(|l| l == exit))?;
        let index = rule
            .and_then(|tag| tag.strip_prefix(RULE))
            .and_then(|n| n.parse::<usize>().ok());
        Some(Hit {
            kind,
            exit: self.exits.get(exit).copied().unwrap_or(Exit::Unknown),
            tag: exit.strip_prefix(BALANCER).unwrap_or(exit).to_string(),
            rule: index.map(|i| i + 1),
            text: index.and_then(|i| self.rules.get(i)).cloned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan() -> (Plan, Query) {
        let source = json!({
            "inbounds": [{ "tag": "socks", "sniffing": { "enabled": true, "destOverride": ["tls"] } }],
            "dns": { "servers": ["https://1.1.1.1/dns-query"], "hosts": { "a.b": "10.0.0.1" } },
            "outbounds": [
                { "tag": "main", "protocol": "vless", "settings": { "address": "secret.example.com" } },
                { "tag": "reserve", "protocol": "hysteria" },
                { "tag": "direct", "protocol": "freedom" },
                { "tag": "block", "protocol": "blackhole" }
            ],
            "burstObservatory": { "subjectSelector": ["main"] },
            "routing": {
                "domainStrategy": "IPIfNonMatch",
                "balancers": [
                    { "tag": "auto", "selector": ["main", "res"], "fallbackTag": "reserve" },
                    { "tag": "odd", "selector": ["main"], "fallbackTag": "direct" }
                ],
                "rules": [
                    { "type": "field", "domain": ["geosite:missing"], "outboundTag": "direct" },
                    { "type": "field", "domain": ["domain:shop.ru"], "outboundTag": "direct",
                      "ruleTag": "shops", "webhook": { "url": "https://example.com" } },
                    { "type": "field", "inboundTag": ["socks"], "balancerTag": "auto" },
                    { "type": "field", "network": "udp", "balancerTag": "odd" }
                ]
            }
        });
        let Some(query) = Query::new("shop.ru", Ipv4Addr::new(8, 8, 8, 8)) else {
            panic!("query")
        };
        let password = Secret::new("pass".to_string());
        let entry = Entry {
            platform: Platform::Windows,
            port: 1080,
            password: &password,
            log: None,
            assets: None,
        };
        match build(
            &source,
            &query,
            &entry,
            &GeoBases::default(),
            &BTreeMap::new(),
        ) {
            Ok(plan) => (plan, query),
            Err(e) => panic!("{e}"),
        }
    }

    #[test]
    fn copy_has_no_servers_and_the_same_rules() {
        let (plan, _) = plan();
        let text = plan.config.expose();
        assert!(!text.contains("secret.example.com") && !text.contains("webhook"));
        assert!(!text.contains("1.1.1.1") && !text.contains("Observatory"));
        let config: Value = serde_json::from_str(text).unwrap_or_default();
        for outbound in config["outbounds"].as_array().into_iter().flatten() {
            let protocol = outbound["protocol"].as_str().unwrap_or_default();
            assert!(["blackhole", "loopback"].contains(&protocol), "{protocol}");
        }
        let inbound = &config["inbounds"][0];
        assert_eq!(inbound["listen"], "127.0.0.1");
        assert_eq!(inbound["settings"]["auth"], "password");
        assert_eq!(inbound["sniffing"]["destOverride"], json!(["tls"]));
        assert_eq!(config["dns"]["hosts"]["full:shop.ru"], json!(["8.8.8.8"]));
        assert_eq!(config["routing"]["domainStrategy"], "IPIfNonMatch");
        let tags: Vec<&str> = config["routing"]["rules"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| r["ruleTag"].as_str())
            .collect();
        // Первое — наше правило DNS, правило с незнакомой категорией убрала подготовка.
        assert_eq!(
            tags,
            ["abs-own-0", "abs-rule-1", "abs-rule-2", "abs-rule-3"]
        );
    }

    #[test]
    fn log_is_understood() {
        let (plan, query) = plan();
        let line = |text: &str| format!("2026/12/23 00:00:00 [Info] [42] app/dispatcher: {text}\n");
        let mut log = line("sniffed domain: shop.ru");
        assert_eq!(plan.hit(&log, &query, Kind::Site), None);
        // Чужой адрес и чужая сеть — не наш ответ.
        log += &line(
            "Hit route rule: [abs-rule-2] so taking detour [abs-balancer-auto] for [tcp:1.1.1.1:443]",
        );
        log += &line(
            "Hit route rule: [abs-rule-3] so taking detour [abs-balancer-odd] for [udp:8.8.8.8:443]",
        );
        assert_eq!(plan.hit(&log, &query, Kind::Site), None);
        log +=
            &line("Hit route rule: [abs-rule-1] so taking detour [direct] for [tcp:shop.ru:443]");
        let Some(site) = plan.hit(&log, &query, Kind::Site) else {
            panic!("site")
        };
        assert_eq!((site.exit, site.rule), (Exit::Direct, Some(2)));
        assert_eq!(site.tag, "direct");
        assert!(
            site.text
                .is_some_and(|t| t.contains("shops") && t.contains("domain:shop.ru"))
        );
        // Серверы балансера ведут в разные стороны: не выдумываем.
        let quic = plan.hit(&log, &query, Kind::Quic);
        assert_eq!(
            quic.map(|h| (h.exit, h.tag)),
            Some((Exit::Unknown, "odd".into()))
        );
        // Нет правила — первый выход.
        log += &line("default route for tcp:8.8.8.8:6881");
        let torrent = plan.hit(&log, &query, Kind::Torrent);
        assert_eq!(
            torrent.map(|h| (h.exit, h.tag, h.rule)),
            Some((Exit::Vpn, "main".into(), None))
        );
        // Прошло через loopback — считается последнее решение.
        log += &line(
            "Hit route rule: [abs-own-0] so taking detour [abs-dns-loop] for [tcp:8.8.8.8:443]",
        );
        let site = plan.hit(&log, &query, Kind::Site);
        assert_eq!(site.map(|h| h.exit), Some(Exit::Direct));
    }

    #[test]
    fn typed_hosts() {
        for (input, host) in [
            (" Yandex.RU ", Some("yandex.ru")),
            ("https://www.youtube.com/watch?v=1", Some("www.youtube.com")),
            ("example.com:8443", Some("example.com")),
            ("192.168.1.1", Some("192.168.1.1")),
            ("xn--p1ai.xn--p1ai", Some("xn--p1ai.xn--p1ai")),
            ("", None),
            ("localhost", None),
            ("пример.рф", None),
            ("a b.ru", None),
            ("\"x\".ru", None),
        ] {
            assert_eq!(host_of(input).as_deref(), host, "{input}");
        }
    }
}
