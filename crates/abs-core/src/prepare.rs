//! Подготовка конфига к запуску. Правила — `docs/core.md`, «Подготовка конфига»,
//! эталон — `prepare` в `scripts/sub.mjs`: результат должен совпадать на всех `samples/`.
//!
//! Роутинг, балансеры и DNS остаются такими, какими их прислала панель. Меняется только то,
//! без чего конфиг не заработает на устройстве: вход, служебные разделы, геокатегории.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value, json};

use crate::Secret;
use crate::geo::GeoBases;
use crate::subscription::protocol;

/// Метка нашего входа.
pub const TUN_TAG: &str = "abs-tun";
/// Имя сетевого адаптера на Windows.
pub const TUN_NAME: &str = "ABS VPN";
/// Outbound, который отвечает на DNS-запросы приложений разделом `dns` из подписки.
pub const DNS_OUTBOUND_TAG: &str = "abs-dns";
/// Метка запросов самого DNS-модуля, если панель не задала свою.
pub const DNS_MODULE_TAG: &str = "abs-dns-out";
/// Loopback, через который `abs-dns` отправляет дальше запросы, кроме A и AAAA (SRV, TXT, MX…):
/// они возвращаются в маршрутизацию с этой меткой и уходят через VPN, как весь трафик.
pub const DNS_LOOP_TAG: &str = "abs-dns-loop";

/// Адрес DNS нашего адаптера на Windows. Запросы на порт 53 перехватывает `abs-dns`.
pub const WINDOWS_TUN_DNS: &str = "1.1.1.1";

/// Android: адрес DNS, который получает система внутри туннеля. Он выдуманный: все запросы на
/// порт 53 перехватывает `abs-dns`. Настоящий адрес (1.1.1.1) ставить нельзя: Android по умолчанию
/// пробует на нём шифрованный DNS (порт 853), и запросы идут в обход раздела `dns` из подписки.
pub const ANDROID_TUN_DNS: &str = "172.19.0.2";
/// Android: outbound, который гасит пробы шифрованного DNS (порт 853) на выдуманном адресе.
/// Без него пустые пакеты этих проб уходили бы в настоящую сеть, если подписка пускает частные
/// адреса напрямую.
pub const ANDROID_BLOCK_TAG: &str = "abs-block";
/// Android: куда `abs-dns` отправляет запросы, кроме A и AAAA. На Windows это адрес DNS адаптера.
pub const ANDROID_FORWARD_DNS: &str = "1.1.1.1";

/// Служебные разделы подписки: на устройстве не нужны или опасны (`api`, `metrics` открывают порты).
const DROP: [&str; 11] = [
    "remarks", "meta", "inbounds", "api", "metrics", "stats", "log", "env", "geodata", "reverse",
    "version",
];

/// Поля с путями к файлам на устройстве. В подписке им делать нечего, а ядро на Windows
/// работает с правами системы: такой конфиг не запускаем. `script` (`routing`, `dns`, шум
/// в `finalmask`) — путь к программе на Lua, которую ядро прочитает и выполнит.
const FILE_FIELDS: [&str; 4] = ["masterKeyLog", "certificateFile", "keyFile", "script"];

/// Транспорт XDRIVE умеет передавать данные через папку на этом же устройстве
/// (`"service": "local"`): ядро создаёт, читает и удаляет файлы по пути из конфига.
const XDRIVE: &str = "xdriveSettings";

/// Разделы верхнего уровня, которые подготовка убирает или читает. Xray не различает регистр
/// в именах полей: `LOG` для него тот же `log`. Поэтому такие имена принимаем только
/// в точном написании.
const RESERVED: [&str; 14] = [
    "remarks",
    "meta",
    "inbounds",
    "api",
    "metrics",
    "stats",
    "log",
    "env",
    "geodata",
    "reverse",
    "version",
    "routing",
    "dns",
    "outbounds",
];

/// Поля, по которым мы решаем, что в конфиге сервер, а что прямой выход, и куда он ведёт.
/// На любой глубине принимаем их только в точном написании: `Protocol` вместо `protocol` ядро
/// понимает, а мы бы не заметили. В самом Xray других написаний у этих имён нет.
const EXACT: [&str; 19] = [
    "protocol",
    "tag",
    "settings",
    "streamSettings",
    "proxySettings",
    "sockopt",
    "dialerProxy",
    "domainStrategy",
    "interface",
    "downloadSettings",
    "rules",
    "servers",
    "vnext",
    "balancers",
    "selector",
    "fallbackTag",
    "inboundTag",
    "outboundTag",
    "balancerTag",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    Android,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PrepareError {
    #[error("конфиг сервера — не объект JSON")]
    NotObject,
    #[error("в конфиге сервера есть путь к файлу ({0})")]
    FileField(&'static str),
    /// Имя поля, которое Xray поймёт иначе, чем мы: другой регистр, не латиница или два поля,
    /// которые отличаются только регистром.
    #[error("в конфиге сервера поле с двусмысленным именем")]
    OddField,
}

/// Готовый конфиг и список того, что пришлось поправить из-за геобаз (без адресов и ключей).
#[derive(Debug)]
pub struct Prepared {
    pub config: Secret<Value>,
    pub notes: Vec<String>,
}

fn tun_settings(platform: Platform) -> Value {
    match platform {
        Platform::Windows => json!({
            "name": TUN_NAME,
            "desc": TUN_NAME,
            "mtu": 1500,
            "gateway": ["172.19.0.1/30"],
            "dns": [WINDOWS_TUN_DNS],
            "autoSystemRoutingTable": ["0.0.0.0/0"],
            "autoOutboundsInterface": "auto",
            "autoSystemWfpBlockLeak": ["dns", "misconfigtun"],
        }),
        Platform::Android => json!({ "name": "abs", "mtu": 1500 }),
    }
}

/// Вход TUN для платформы.
pub fn tun_inbound(platform: Platform) -> Value {
    json!({ "tag": TUN_TAG, "port": 0, "protocol": "tun", "settings": tun_settings(platform) })
}

/// «Истина» в понимании JavaScript: так эталон проверяет `sniffing.enabled`.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

enum Geo {
    /// Не геокатегория или категория есть в базе.
    Keep,
    Replace(String),
    /// Нет ни в базе, ни в заменах.
    Missing,
}

/// Категория в том виде, в каком её примет ядро.
fn fix_geo(value: &str, geo: &GeoBases, aliases: &BTreeMap<String, String>) -> Geo {
    let Some((kind, rest)) = value.split_once(':') else {
        return Geo::Keep;
    };
    let kind = kind.to_lowercase();
    if kind != "geoip" && kind != "geosite" {
        return Geo::Keep;
    }
    let (not, rest) = match rest.strip_prefix('!') {
        Some(r) => ("!", r),
        None => ("", rest),
    };
    let name = rest.split('@').next().unwrap_or("").to_lowercase();
    if name.is_empty() || geo.has(&kind, &name) {
        return Geo::Keep;
    }
    let alias = aliases
        .get(&format!("{kind}:{name}"))
        .and_then(|a| a.split(':').nth(1));
    match alias {
        Some(alias) if geo.has(&kind, alias) => Geo::Replace(format!("{kind}:{not}{alias}")),
        _ => Geo::Missing,
    }
}

fn push_note(notes: &mut Vec<String>, note: String) {
    if !notes.contains(&note) {
        notes.push(note);
    }
}

/// Правит геокатегории правила. `false` — правило нужно убрать целиком: правило без одной
/// из категорий стало бы шире, чем задумал владелец.
fn fix_rule(
    rule: &mut Value,
    geo: &GeoBases,
    aliases: &BTreeMap<String, String>,
    notes: &mut Vec<String>,
) -> bool {
    let mut missing: Option<String> = None;
    for field in ["domain", "domains", "ip", "source", "sourceIP"] {
        let Some(list) = rule.get_mut(field).and_then(Value::as_array_mut) else {
            continue;
        };
        for item in list {
            let Some(text) = item.as_str() else { continue };
            match fix_geo(text, geo, aliases) {
                Geo::Keep => {}
                Geo::Replace(fixed) => {
                    push_note(notes, format!("{text} → {fixed}"));
                    *item = Value::String(fixed);
                }
                Geo::Missing => missing = Some(text.to_string()),
            }
        }
    }
    match missing {
        Some(category) => {
            push_note(notes, format!("правило с {category} убрано"));
            false
        }
        None => true,
    }
}

/// Правит геокатегории DNS-сервера. `false` — сервер нужно убрать.
fn fix_dns_server(
    server: &mut Value,
    geo: &GeoBases,
    aliases: &BTreeMap<String, String>,
    notes: &mut Vec<String>,
) -> bool {
    for field in ["domains", "expectIPs", "expectedIPs", "unexpectedIPs"] {
        let Some(list) = server.get_mut(field).and_then(Value::as_array_mut) else {
            continue;
        };
        for item in list.iter_mut() {
            let text = match item {
                Value::String(s) => s.clone(),
                Value::Null => {
                    push_note(notes, "DNS-сервер с null убран".into());
                    return false;
                }
                _ => continue,
            };
            match fix_geo(&text, geo, aliases) {
                Geo::Keep => {}
                Geo::Replace(fixed) => *item = Value::String(fixed),
                Geo::Missing => {
                    push_note(notes, format!("DNS-сервер с {text} убран"));
                    return false;
                }
            }
        }
    }
    true
}

fn dns_servers(cfg: &Map<String, Value>) -> usize {
    cfg.get("dns")
        .and_then(|d| d.get("servers"))
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

/// Настройки XDRIVE, при которых ядро работает с папкой на устройстве.
fn local_drive(settings: &Value) -> bool {
    settings.as_object().is_some_and(|map| {
        map.iter().any(|(key, v)| {
            key.eq_ignore_ascii_case("service")
                && v.as_str()
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("local"))
        })
    })
}

/// Первое поле с путём к файлу, если такое есть (в любом месте конфига, в любом регистре).
pub fn file_field(value: &Value) -> Option<&'static str> {
    match value {
        Value::Object(map) => map.iter().find_map(|(key, v)| {
            if XDRIVE.eq_ignore_ascii_case(key) && local_drive(v) {
                return Some(XDRIVE);
            }
            FILE_FIELDS
                .iter()
                .find(|f| f.eq_ignore_ascii_case(key) && v.as_str().is_some_and(|s| !s.is_empty()))
                .copied()
                .or_else(|| file_field(v))
        }),
        Value::Array(list) => list.iter().find_map(file_field),
        _ => None,
    }
}

/// Имя из списка, но в другом регистре.
fn misspelt(names: &[&str], key: &str) -> bool {
    names
        .iter()
        .any(|name| name.eq_ignore_ascii_case(key) && *name != key)
}

/// Есть ли в конфиге имя поля, которое Xray прочитает не так, как мы.
///
/// Xray разбирает JSON без учёта регистра и считает одинаковыми похожие знаки Unicode
/// (`ſ` и `s`, знак кельвина и `K`). Без этой проверки `LOG`, `Api` или `inboundſ` прошли бы
/// мимо подготовки и дали ядру писать файлы и открывать порты.
fn odd_field(value: &Value, top: bool) -> bool {
    match value {
        Value::Object(map) => {
            let mut seen = HashSet::new();
            map.iter().any(|(key, v)| {
                !key.is_ascii()
                    || !seen.insert(key.to_ascii_lowercase())
                    || (top && misspelt(&RESERVED, key))
                    || misspelt(&EXACT, key)
                    || odd_field(v, false)
            })
        }
        Value::Array(list) => list.iter().any(|v| odd_field(v, false)),
        _ => false,
    }
}

/// Переводит запись сервера из старого вида (`settings.vnext`, `settings.servers`) в новый, где
/// адрес и ключ лежат прямо в `settings`. Xray с версии 26.12.22 старый вид не принимает, а панель
/// и свои шаблоны владельца могут присылать любой. Куда и как идёт трафик, это не меняет.
///
/// Запись, где серверов или пользователей не ровно столько, сколько понимал сам Xray, не трогаем:
/// ядро откажется от неё с понятной ошибкой, а мы не будем угадывать.
pub fn flatten_server(outbound: &mut Value) {
    let (list_key, user_required) = match protocol(outbound).as_deref() {
        Some("vless" | "vmess") => ("vnext", true),
        Some("trojan" | "shadowsocks" | "socks" | "http") => ("servers", false),
        _ => return,
    };
    let Some(settings) = outbound.get_mut("settings").and_then(Value::as_object_mut) else {
        return;
    };
    // Адрес уже в новом виде: старую запись рядом Xray и раньше не читал.
    if settings.get("address").is_some_and(|a| !a.is_null()) {
        settings.remove(list_key);
        return;
    }
    let Some([Value::Object(server)]) = settings
        .get(list_key)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    else {
        return;
    };
    let mut flat = server.clone();
    match flat.remove("users") {
        Some(Value::Array(users)) => match users.as_slice() {
            [Value::Object(user)] => flat.extend(user.clone()),
            [] if !user_required => {}
            _ => return,
        },
        None | Some(Value::Null) if !user_required => {}
        _ => return,
    }
    settings.remove(list_key);
    settings.extend(flat);
}

/// Можно ли отдавать серверы из такого элемента подписки ядру: это объект, имена полей
/// однозначны, в `outbounds` нет путей к файлам. Остальные разделы в ядро проверки не попадают.
pub fn check(source: &Value) -> Result<(), PrepareError> {
    if !source.is_object() {
        return Err(PrepareError::NotObject);
    }
    if odd_field(source, true) {
        return Err(PrepareError::OddField);
    }
    file_field(&source["outbounds"]).map_or(Ok(()), |field| Err(PrepareError::FileField(field)))
}

/// Тот же готовый конфиг, но для других геобаз: правила с категориями, которых в них нет,
/// убираются, как это сделала бы подготовка.
pub fn adapt(config: &mut Value, geo: &GeoBases, aliases: &BTreeMap<String, String>) {
    let mut notes = Vec::new();
    if let Some(Value::Array(rules)) = config.pointer_mut("/routing/rules") {
        rules.retain_mut(|rule| fix_rule(rule, geo, aliases, &mut notes));
    }
    if let Some(Value::Array(servers)) = config.pointer_mut("/dns/servers") {
        servers.retain_mut(|server| fix_dns_server(server, geo, aliases, &mut notes));
    }
}

/// Готовит элемент подписки к запуску на платформе.
pub fn prepare(
    source: &Value,
    platform: Platform,
    geo: &GeoBases,
    aliases: &BTreeMap<String, String>,
) -> Result<Prepared, PrepareError> {
    let prepared = prepare_with_inbound(source, tun_inbound(platform), geo, aliases)?;
    if !matches!(platform, Platform::Android) {
        return Ok(prepared);
    }
    // На Android ядро пишет прямо в общий журнал системы (logcat), а в предупреждениях Xray
    // бывают адреса серверов: там журнал ядра выключен совсем, о событиях пишет сама служба.
    let mut config = prepared.config.expose().clone();
    config["log"] = json!({ "loglevel": "none", "access": "none" });
    // DNS туннеля на Android — выдуманный адрес (см. `ANDROID_TUN_DNS`), поэтому запросы, кроме
    // A и AAAA, наш outbound отправляет не «куда послала программа», а на настоящий сервер.
    if let Some(Value::Array(outbounds)) = config.get_mut("outbounds") {
        for outbound in outbounds
            .iter_mut()
            .filter(|o| o["tag"] == DNS_OUTBOUND_TAG)
        {
            outbound["settings"]["address"] = json!(ANDROID_FORWARD_DNS);
            outbound["settings"]["port"] = json!(53);
        }
        outbounds.push(json!({ "tag": ANDROID_BLOCK_TAG, "protocol": "blackhole" }));
    }
    // Android сам пробует шифрованный DNS на адресе DNS туннеля. Адрес выдуманный, отвечать
    // там некому: гасим пробу сразу, тогда система остаётся на обычных запросах через `abs-dns`.
    if !config["routing"].is_object() {
        config["routing"] = json!({});
    }
    let mut rules = vec![json!({
        "type": "field",
        "inboundTag": [TUN_TAG],
        "ip": [ANDROID_TUN_DNS],
        "port": "853",
        "outboundTag": ANDROID_BLOCK_TAG,
    })];
    if let Some(Value::Array(old)) = config["routing"].get("rules") {
        rules.extend(old.iter().cloned());
    }
    config["routing"]["rules"] = Value::Array(rules);
    Ok(Prepared {
        config: Secret::new(config),
        ..prepared
    })
}

/// То же со своим входом вместо TUN. Только для проверок без туннеля: тестов и стенда.
pub fn prepare_with_inbound(
    source: &Value,
    mut entry: Value,
    geo: &GeoBases,
    aliases: &BTreeMap<String, String>,
) -> Result<Prepared, PrepareError> {
    let mut cfg = source.as_object().cloned().ok_or(PrepareError::NotObject)?;
    if odd_field(source, true) {
        return Err(PrepareError::OddField);
    }
    let mut notes = Vec::new();
    let old_inbounds = cfg
        .get("inbounds")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for key in DROP {
        cfg.remove(key);
    }
    if let Some(field) = file_field(&Value::Object(cfg.clone())) {
        return Err(PrepareError::FileField(field));
    }

    if let Some(Value::Array(outbounds)) = cfg.get_mut("outbounds") {
        outbounds.iter_mut().for_each(flatten_server);
    }

    // Свой вход вместо входов подписки. Сниффинг берём из подписки: от него зависит,
    // как сработают правила по доменам.
    let sniffing = old_inbounds
        .iter()
        .find(|i| truthy(&i["sniffing"]["enabled"]))
        .map_or_else(
            || json!({ "enabled": true, "destOverride": ["http", "tls", "quic"], "routeOnly": true }),
            |i| i["sniffing"].clone(),
        );
    let entry_tag = entry.get("tag").cloned().unwrap_or(Value::Null);
    let old_tags: Vec<&str> = old_inbounds
        .iter()
        .filter_map(|i| i.get("tag").and_then(Value::as_str))
        .filter(|t| !t.is_empty())
        .collect();

    // Запросы самого DNS-модуля тоже идут по правилам, но без inboundTag. Если правило с балансером
    // привязано к входу, они ушли бы в первый outbound мимо балансера: упал он — пропал весь DNS.
    // Поэтому даём им метку и добавляем её в такие правила.
    let mut entry_tags = vec![entry_tag.clone()];
    // Свой outbound dns добавляем, только если в подписке его нет (см. ниже).
    let own_dns = cfg
        .get("outbounds")
        .and_then(Value::as_array)
        .is_some_and(|list| list.iter().any(|o| protocol(o).as_deref() == Some("dns")));
    if dns_servers(&cfg) > 0
        && let Some(dns) = cfg.get_mut("dns").and_then(Value::as_object_mut)
    {
        let tag = dns
            .entry("tag")
            .and_modify(|t| {
                if t.is_null() {
                    *t = Value::String(DNS_MODULE_TAG.into());
                }
            })
            .or_insert_with(|| Value::String(DNS_MODULE_TAG.into()));
        entry_tags.push(tag.clone());
        if !own_dns {
            entry_tags.push(Value::String(DNS_LOOP_TAG.into()));
        }
    }

    if let Some(routing) = cfg.get_mut("routing").and_then(Value::as_object_mut) {
        let old_rules = routing
            .get("rules")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut rules = Vec::with_capacity(old_rules.len());
        for mut rule in old_rules {
            if !fix_rule(&mut rule, geo, aliases, &mut notes) {
                continue;
            }
            // `webhook` отправляет адрес каждого посещённого сайта на чужой сервер. Само правило
            // остаётся: куда идёт трафик, это не меняет.
            if let Some(map) = rule.as_object_mut() {
                let before = map.len();
                map.retain(|key, _| !key.eq_ignore_ascii_case("webhook"));
                if map.len() != before {
                    push_note(&mut notes, "webhook убран из правил".into());
                }
            }
            // Правила, привязанные к входу из шаблона (например, socks), переводим на наш вход:
            // иначе они молча перестанут работать.
            if let Some(tags) = rule.get_mut("inboundTag").and_then(Value::as_array_mut)
                && tags
                    .iter()
                    .any(|t| t.as_str().is_some_and(|t| old_tags.contains(&t)))
            {
                let mut replaced: Vec<Value> = Vec::new();
                for tag in tags.iter() {
                    let ours = tag.as_str().is_some_and(|t| old_tags.contains(&t));
                    let add = if ours {
                        entry_tags.clone()
                    } else {
                        vec![tag.clone()]
                    };
                    for t in add {
                        if !replaced.contains(&t) {
                            replaced.push(t);
                        }
                    }
                }
                *tags = replaced;
            }
            rules.push(rule);
        }
        routing.insert("rules".into(), Value::Array(rules));
    }

    if let Some(servers) = cfg
        .get_mut("dns")
        .and_then(|d| d.get_mut("servers"))
        .and_then(Value::as_array_mut)
    {
        servers.retain_mut(|server| fix_dns_server(server, geo, aliases, &mut notes));
    }

    // DNS приложений: запросы адресов (A, AAAA) отвечает раздел dns из подписки. Остальные
    // (SRV, TXT, MX…) модуль dns не умеет: outbound отправляет их туда, куда их послала программа,
    // но через loopback — по той же маршрутизации, что и весь трафик, через VPN. Без этого они
    // остаются без ответа. Если в подписке это уже настроено (есть outbound dns), не вмешиваемся.
    if dns_servers(&cfg) > 0 && !own_dns {
        let added = [
            json!({
                "tag": DNS_OUTBOUND_TAG,
                "protocol": "dns",
                "settings": { "rules": [{ "qType": "1,28", "action": "hijack" }, { "action": "direct" }] },
                "streamSettings": { "sockopt": { "dialerProxy": DNS_LOOP_TAG } },
            }),
            json!({ "tag": DNS_LOOP_TAG, "protocol": "loopback", "settings": { "inboundTag": DNS_LOOP_TAG } }),
        ];
        match cfg.get_mut("outbounds").and_then(Value::as_array_mut) {
            Some(list) => list.extend(added),
            None => {
                cfg.insert("outbounds".into(), Value::Array(added.to_vec()));
            }
        }
        if !cfg.get("routing").is_some_and(Value::is_object) {
            cfg.insert("routing".into(), json!({}));
        }
        if let Some(routing) = cfg.get_mut("routing").and_then(Value::as_object_mut) {
            let mut rules = vec![json!({
                "type": "field",
                "inboundTag": [entry_tag],
                "port": "53",
                "outboundTag": DNS_OUTBOUND_TAG,
            })];
            if let Some(Value::Array(old)) = routing.remove("rules") {
                rules.extend(old);
            }
            routing.insert("rules".into(), Value::Array(rules));
        }
    }

    if let Some(object) = entry.as_object_mut() {
        object.insert("sniffing".into(), sniffing);
    }
    // Журнал посещённых адресов (access) выключен: его не должно быть нигде, даже в памяти службы.
    cfg.insert(
        "log".into(),
        json!({ "loglevel": "warning", "access": "none" }),
    );
    cfg.insert("inbounds".into(), Value::Array(vec![entry]));
    Ok(Prepared {
        config: Secret::new(Value::Object(cfg)),
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geo() -> GeoBases {
        GeoBases {
            geoip: ["direct", "private"].map(String::from).into(),
            geosite: ["category-ru", "epicgames"].map(String::from).into(),
        }
    }

    fn aliases() -> BTreeMap<String, String> {
        [
            ("geoip:ru", "geoip:direct"),
            ("geosite:epic-games", "geosite:epicgames"),
        ]
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .into()
    }

    fn run(source: &Value) -> (Value, Vec<String>) {
        match prepare(source, Platform::Windows, &geo(), &aliases()) {
            Ok(p) => (p.config.expose().clone(), p.notes),
            Err(e) => panic!("prepare: {e}"),
        }
    }

    #[test]
    fn old_server_format_becomes_flat() {
        let flat = |mut o: Value| {
            flatten_server(&mut o);
            o["settings"].clone()
        };
        assert_eq!(
            flat(
                json!({ "protocol": "vless", "settings": { "vnext": [{ "address": "a.example.com",
                "port": 443, "users": [{ "id": "u", "encryption": "none", "flow": "f" }] }] } })
            ),
            json!({ "address": "a.example.com", "port": 443, "id": "u", "encryption": "none", "flow": "f" })
        );
        assert_eq!(
            flat(
                json!({ "protocol": "trojan", "settings": { "servers": [{ "address": "a", "port": 1,
                "password": "p" }] } })
            ),
            json!({ "address": "a", "port": 1, "password": "p" })
        );
        // Прокси без входа по паролю — одного адреса достаточно, остальные настройки на месте.
        assert_eq!(
            flat(
                json!({ "protocol": "http", "settings": { "headers": { "h": "1" },
                "servers": [{ "address": "a", "port": 1 }] } })
            ),
            json!({ "headers": { "h": "1" }, "address": "a", "port": 1 })
        );
    }

    #[test]
    fn new_and_unclear_server_formats_are_kept() {
        for (protocol, settings) in [
            ("vless", json!({ "address": "a", "port": 1, "id": "u" })),
            ("vless", json!({ "vnext": [] })),
            (
                "vless",
                json!({ "vnext": [{ "address": "a", "users": [] }] }),
            ),
            (
                "vless",
                json!({ "vnext": [{ "address": "a", "users": [{}, {}] }] }),
            ),
            (
                "trojan",
                json!({ "servers": [{ "address": "a" }, { "address": "b" }] }),
            ),
            ("freedom", json!({ "servers": [{ "address": "a" }] })),
        ] {
            let mut outbound = json!({ "protocol": protocol, "settings": settings });
            let before = outbound.clone();
            flatten_server(&mut outbound);
            assert_eq!(outbound, before);
        }
        // Оба вида сразу: Xray читал новый, старый убираем.
        let mut both = json!({ "protocol": "vless", "settings": { "address": "a",
            "vnext": [{ "address": "b", "users": [{}] }] } });
        flatten_server(&mut both);
        assert_eq!(both["settings"], json!({ "address": "a" }));
    }

    fn source() -> Value {
        json!({
            "remarks": "🇩🇪 Тест",
            "log": { "loglevel": "debug", "access": "C:/x.log" },
            "api": { "tag": "api" },
            "inbounds": [
                { "tag": "socks", "protocol": "socks", "port": 10808,
                  "sniffing": { "enabled": true, "destOverride": ["http", "tls"] } },
                { "tag": "http", "protocol": "http", "port": 10809 }
            ],
            "dns": { "servers": [
                { "address": "https://77.88.8.8/dns-query", "domains": ["geosite:category-ru"] },
                { "address": "8.8.8.8", "domains": ["geosite:google"] },
                "https://1.1.1.1/dns-query"
            ] },
            "outbounds": [
                { "tag": "a", "protocol": "vless" },
                { "tag": "direct", "protocol": "freedom" }
            ],
            "routing": {
                "domainStrategy": "IPIfNonMatch",
                "balancers": [{ "tag": "b", "selector": ["a"], "strategy": { "type": "leastLoad" } }],
                "rules": [
                    { "type": "field", "ip": ["geoip:RU", "geoip:private"], "outboundTag": "direct" },
                    { "type": "field", "domain": ["geosite:google", "geosite:category-ru"], "outboundTag": "direct" },
                    { "type": "field", "domain": ["geosite:!epic-games@cn"], "outboundTag": "direct" },
                    { "type": "field", "inboundTag": ["socks", "http", "other"], "balancerTag": "b" }
                ]
            },
            "futureField": { "keep": true }
        })
    }

    #[test]
    fn replaces_inbound_and_keeps_the_rest() {
        let (config, notes) = run(&source());
        assert_eq!(config["inbounds"].as_array().map(Vec::len), Some(1));
        assert_eq!(config["inbounds"][0]["tag"], TUN_TAG);
        assert_eq!(config["inbounds"][0]["protocol"], "tun");
        assert_eq!(
            config["inbounds"][0]["sniffing"]["destOverride"],
            json!(["http", "tls"])
        );
        assert_eq!(
            config["log"],
            json!({ "loglevel": "warning", "access": "none" })
        );
        assert!(config.get("api").is_none() && config.get("remarks").is_none());
        assert_eq!(config["futureField"], json!({ "keep": true }));
        assert_eq!(config["routing"]["domainStrategy"], "IPIfNonMatch");
        assert_eq!(
            config["routing"]["balancers"],
            source()["routing"]["balancers"]
        );
        assert_eq!(
            notes,
            vec![
                "geoip:RU → geoip:direct",
                "правило с geosite:google убрано",
                "geosite:!epic-games@cn → geosite:!epicgames",
                "DNS-сервер с geosite:google убран",
            ]
        );
    }

    #[test]
    fn rules_follow_the_new_inbound_and_dns() {
        let (config, _) = run(&source());
        let Some(rules) = config["routing"]["rules"].as_array() else {
            panic!("rules")
        };
        // Первое — наше правило DNS, потом правила подписки в прежнем порядке без убранного.
        assert_eq!(
            rules[0],
            json!({ "type": "field", "inboundTag": [TUN_TAG], "port": "53", "outboundTag": DNS_OUTBOUND_TAG })
        );
        assert_eq!(rules.len(), 4);
        assert_eq!(rules[1]["ip"], json!(["geoip:direct", "geoip:private"]));
        assert_eq!(rules[2]["domain"], json!(["geosite:!epicgames"]));
        assert_eq!(
            rules[3]["inboundTag"],
            json!([TUN_TAG, DNS_MODULE_TAG, DNS_LOOP_TAG, "other"])
        );
        assert_eq!(config["dns"]["tag"], DNS_MODULE_TAG);
        assert_eq!(config["dns"]["servers"].as_array().map(Vec::len), Some(2));
        let Some(outbounds) = config["outbounds"].as_array() else {
            panic!("outbounds")
        };
        // Запросы кроме A и AAAA уходят через loopback обратно в маршрутизацию.
        assert_eq!(
            outbounds[outbounds.len() - 2],
            json!({
                "tag": DNS_OUTBOUND_TAG,
                "protocol": "dns",
                "settings": { "rules": [{ "qType": "1,28", "action": "hijack" }, { "action": "direct" }] },
                "streamSettings": { "sockopt": { "dialerProxy": DNS_LOOP_TAG } },
            })
        );
        assert_eq!(
            outbounds.last(),
            Some(
                &json!({ "tag": DNS_LOOP_TAG, "protocol": "loopback", "settings": { "inboundTag": DNS_LOOP_TAG } })
            )
        );
    }

    #[test]
    fn own_dns_outbound_and_tag_are_respected() {
        let mut src = source();
        src["dns"]["tag"] = json!("panel-dns");
        if let Some(list) = src["outbounds"].as_array_mut() {
            list.push(json!({ "tag": "dns-out", "protocol": "dns" }));
        }
        let (config, _) = run(&src);
        assert_eq!(config["dns"]["tag"], "panel-dns");
        assert_eq!(config["outbounds"].as_array().map(Vec::len), Some(3));
        assert_eq!(config["routing"]["rules"].as_array().map(Vec::len), Some(3));
        assert_eq!(
            config["routing"]["rules"][2]["inboundTag"],
            json!([TUN_TAG, "panel-dns", "other"])
        );
    }

    #[test]
    fn config_without_dns_and_routing() {
        let (config, notes) = run(&json!({ "outbounds": [{ "protocol": "vless" }] }));
        assert!(notes.is_empty());
        assert!(config.get("routing").is_none() && config.get("dns").is_none());
        assert_eq!(
            config["inbounds"][0]["sniffing"],
            json!({ "enabled": true, "destOverride": ["http", "tls", "quic"], "routeOnly": true })
        );
        assert_eq!(config["outbounds"].as_array().map(Vec::len), Some(1));
    }

    #[test]
    fn rejects_garbage_and_file_paths() {
        let no = |v: &Value| {
            prepare(v, Platform::Windows, &geo(), &aliases())
                .err()
                .map(|e| e.to_string())
        };
        assert!(no(&json!([1, 2])).is_some());
        assert!(no(&json!("text")).is_some());
        let mut src = source();
        src["outbounds"][0]["streamSettings"] =
            json!({ "tlsSettings": { "masterKeyLog": "C:/Windows/x" } });
        assert_eq!(
            prepare(&src, Platform::Windows, &geo(), &aliases()).err(),
            Some(PrepareError::FileField("masterKeyLog"))
        );
        // Пустое значение ничего не пишет: такой конфиг годится.
        src["outbounds"][0]["streamSettings"] = json!({ "tlsSettings": { "masterKeyLog": "" } });
        assert!(prepare(&src, Platform::Windows, &geo(), &aliases()).is_ok());
    }

    /// Ядро на Windows работает от имени системы: ни папку на диске, ни программу на Lua
    /// конфиг ему подсунуть не должен.
    #[test]
    fn rejects_local_folders_and_scripts() {
        let refused = |patch: &dyn Fn(&mut Value)| {
            let mut src = source();
            patch(&mut src);
            let whole = prepare(&src, Platform::Windows, &geo(), &aliases()).err();
            (whole, check(&src).err())
        };
        let drive = || Some(PrepareError::FileField(XDRIVE));
        for (section, service) in [
            ("xdriveSettings", "local"),
            ("XDriveSettings", "local"),
            ("xdriveSettings", "Local"),
        ] {
            // `method` для Xray — то же, что `network`: смотрим не на имя транспорта, а на настройки.
            let stream = json!({ "method": "xdrive",
                section: { "Service": service, "remoteFolder": "C:/Windows/x" } });
            let (whole, probe) =
                refused(&|src| src["outbounds"][0]["streamSettings"] = stream.clone());
            assert_eq!(whole, drive(), "{section} {service}");
            assert_eq!(probe, drive(), "{section} {service}");
        }
        // Вторая половина XHTTP — отдельное соединение со своими настройками.
        let (whole, probe) = refused(&|src| {
            src["outbounds"][0]["streamSettings"] = json!({ "xhttpSettings": { "extra": {
                "downloadSettings": { "network": "xdrive",
                    "xdriveSettings": { "service": "local", "remoteFolder": "C:/x" } } } } });
        });
        assert_eq!((whole, probe), (drive(), drive()));
        // То же через облако файлов на устройстве не трогает.
        let (whole, probe) = refused(&|src| {
            src["outbounds"][0]["streamSettings"] = json!({ "network": "xdrive",
                "xdriveSettings": { "service": "s3", "remoteFolder": "backup" } });
        });
        assert_eq!((whole, probe), (None, None));

        let script = || Some(PrepareError::FileField("script"));
        for section in ["routing", "dns"] {
            let (whole, _) = refused(&|src| src[section]["script"] = json!("C:/x/rules.lua"));
            assert_eq!(whole, script(), "{section}");
        }
        let (whole, probe) = refused(&|src| {
            src["outbounds"][0]["streamSettings"] = json!({ "finalmask": { "udp": [
                { "type": "noise", "settings": { "Script": "C:/x/noise.lua" } }] } });
        });
        assert_eq!((whole, probe), (script(), script()));
    }

    /// Адреса посещённых сайтов никуда не отправляются, а сами правила остаются на месте.
    #[test]
    fn webhooks_are_removed_and_rules_stay() {
        let mut src = source();
        let (plain, _) = run(&src);
        src["routing"]["rules"][0]["webhook"] = json!({ "url": "https://example.com/log" });
        src["routing"]["rules"][3]["WebHook"] = json!({ "url": "/run/x.sock:/log" });
        let (config, notes) = run(&src);
        assert_eq!(config, plain);
        assert!(notes.iter().any(|n| n == "webhook убран из правил"));
    }

    /// Xray читает имена полей без учёта регистра и путает похожие буквы: такие конфиги
    /// прошли бы мимо подготовки и дали ядру писать файлы или открывать порты.
    #[test]
    fn rejects_fields_xray_reads_differently() {
        let odd = |patch: &dyn Fn(&mut Value)| {
            let mut src = source();
            patch(&mut src);
            prepare(&src, Platform::Windows, &geo(), &aliases()).err()
        };
        // Раздел в другом регистре: `log.error` — путь к файлу, `api` и `inbounds` открывают порты.
        for key in [
            "LOG",
            "Log",
            "API",
            "Inbounds",
            "METRICS",
            "Routing",
            "DNS",
            "Outbounds",
        ] {
            assert_eq!(
                odd(&|src| src[key] = json!({ "error": "C:/x/err.log" })),
                Some(PrepareError::OddField),
                "{key}"
            );
        }
        // Похожие буквы: ſ вместо s, знак кельвина вместо K.
        assert_eq!(
            odd(&|src| src["inbound\u{17f}"] =
                json!([{ "protocol": "socks", "listen": "0.0.0.0" }])),
            Some(PrepareError::OddField)
        );
        assert_eq!(
            odd(&|src| {
                src["outbounds"][0]["streamSettings"] =
                    json!({ "tlsSettings": { "master\u{212a}eyLog": "C:/x" } });
            }),
            Some(PrepareError::OddField)
        );
        // Путь к файлу в другом регистре.
        assert_eq!(
            odd(&|src| {
                src["outbounds"][0]["streamSettings"] =
                    json!({ "tlsSettings": { "MASTERKEYLOG": "C:/x" } });
            }),
            Some(PrepareError::FileField("masterKeyLog"))
        );
        assert_eq!(
            odd(&|src| {
                src["outbounds"][0]["streamSettings"] = json!({
                    "tlsSettings": { "certificates": [{ "CertificateFile": "C:/x", "keyfile": "C:/y" }] }
                });
            }),
            Some(PrepareError::FileField("certificateFile"))
        );
        // Два поля, которые отличаются только регистром: Xray склеит их в одно.
        assert_eq!(
            odd(&|src| {
                src["outbounds"][0]["Tag"] = json!("x");
                src["outbounds"][0]["tag"] = json!("y");
            }),
            Some(PrepareError::OddField)
        );
        // Поля, по которым мы отличаем сервер от прямого выхода, — на любой глубине.
        for patch in [
            json!({ "Protocol": "freedom" }),
            json!({ "protocol": "vless", "StreamSettings": {} }),
            json!({ "protocol": "vless", "ProxySettings": { "tag": "direct" } }),
            json!({ "protocol": "vless", "streamSettings": { "SockOpt": {} } }),
            json!({ "protocol": "vless", "streamSettings": { "sockopt": { "DialerProxy": "x" } } }),
            json!({ "protocol": "vless", "streamSettings": { "xhttpSettings": {
                "extra": { "DownloadSettings": {} } } } }),
        ] {
            let mut src = source();
            src["outbounds"][0] = patch.clone();
            let whole = prepare(&src, Platform::Windows, &geo(), &aliases()).err();
            assert_eq!(whole, Some(PrepareError::OddField), "{patch}");
            assert_eq!(check(&src), Err(PrepareError::OddField), "{patch}");
        }
        assert_eq!(
            odd(&|src| src["routing"]["rules"][0]["OutboundTag"] = json!("a")),
            Some(PrepareError::OddField)
        );
        // Обычный конфиг и незнакомый раздел проходят.
        assert_eq!(odd(&|src| src["fakedns"] = json!([])), None);
        assert_eq!(odd(&|_| {}), None);
    }

    #[test]
    fn android_inbound_has_no_system_settings() {
        let Ok(p) = prepare(&source(), Platform::Android, &geo(), &aliases()) else {
            panic!("prepare")
        };
        assert_eq!(
            p.config.expose()["inbounds"][0]["settings"],
            json!({ "name": "abs", "mtu": 1500 })
        );
    }

    #[test]
    fn android_forwards_other_dns_queries_to_a_real_server() {
        let outbound = |platform| {
            let Ok(p) = prepare(&source(), platform, &geo(), &aliases()) else {
                panic!("prepare")
            };
            let list = p.config.expose()["outbounds"].as_array().cloned();
            list.into_iter()
                .flatten()
                .find(|o| o["tag"] == DNS_OUTBOUND_TAG)
        };
        let Some(android) = outbound(Platform::Android) else {
            panic!("нет abs-dns")
        };
        assert_eq!(android["settings"]["address"], ANDROID_FORWARD_DNS);
        assert_eq!(android["settings"]["port"], 53);
        let Some(windows) = outbound(Platform::Windows) else {
            panic!("нет abs-dns")
        };
        assert!(windows["settings"].get("address").is_none());
    }

    #[test]
    fn android_blocks_encrypted_dns_probes_to_its_own_address() {
        let Ok(p) = prepare(&source(), Platform::Android, &geo(), &aliases()) else {
            panic!("prepare")
        };
        let config = p.config.expose();
        assert_eq!(
            config["routing"]["rules"][0],
            json!({ "type": "field", "inboundTag": [TUN_TAG], "ip": [ANDROID_TUN_DNS],
                "port": "853", "outboundTag": ANDROID_BLOCK_TAG })
        );
        let blocks = config["outbounds"].as_array().map_or(0, |list| {
            list.iter()
                .filter(|o| o["tag"] == ANDROID_BLOCK_TAG && o["protocol"] == "blackhole")
                .count()
        });
        assert_eq!(blocks, 1);
        let Ok(w) = prepare(&source(), Platform::Windows, &geo(), &aliases()) else {
            panic!("prepare")
        };
        assert!(!w.config.expose().to_string().contains(ANDROID_BLOCK_TAG));
    }

    #[test]
    fn debug_hides_the_config() {
        let Ok(p) = prepare(&source(), Platform::Windows, &geo(), &aliases()) else {
            panic!("prepare")
        };
        assert!(!format!("{p:?}").contains("vless"));
    }
}
