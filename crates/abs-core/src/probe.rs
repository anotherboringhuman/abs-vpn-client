//! Проверка задержки (`docs/core.md`, «Задержка и доступность»): какие серверы стоят за строкой
//! списка и конфиг отдельного ядра, через которое их проверяют.
//!
//! Это не рабочий конфиг: в нём нет ни маршрутизации, ни DNS подписки — только сами серверы
//! и один вход на `127.0.0.1` с паролем. У каждого сервера своё имя пользователя: под каким
//! именем пришёл запрос, через тот сервер он и уходит. На рабочий конфиг проверка не влияет.

use std::collections::BTreeMap;
use std::net::SocketAddr;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Secret;
use crate::prepare::{Platform, PrepareError, check, flatten_server};
use crate::subscription::{Protocol, is_proxy};

/// Больше строк за один запуск ядра не принимаем.
pub const MAX_ROWS: usize = 32;
/// Больше серверов в одной строке не проверяем: берём первые по приоритету.
const MAX_CANDIDATES: usize = 8;
/// Метки DNS-модуля и его выхода в настоящую сеть.
const DNS_TAG: &str = "abs-probe-dns";
const DNS_OUT_TAG: &str = "abs-probe-dns-out";
/// Метка входа.
const ENTRY_TAG: &str = "abs-probe";

/// Строка списка: id и её элемент подписки как есть.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub server: String,
    pub config: Secret<Value>,
}

/// Один сервер за строкой.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Имя пользователя на входе ядра: по нему запрос попадает на этот сервер.
    pub user: String,
    pub protocol: Option<Protocol>,
}

/// Что проверять для строки. Группы — по приоритету балансера: строка показывает самый быстрый
/// сервер первой группы, где кто-то ответил. Пусто — такой конфиг не запустится совсем.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub server: String,
    pub groups: Vec<Vec<Candidate>>,
}

/// Вход ядра для проверки.
pub struct Entry<'a> {
    pub platform: Platform,
    pub port: u16,
    pub password: &'a Secret<String>,
    /// Windows: сетевой адаптер, через который идти. Так проверка не попадает в наш же туннель.
    pub interface: Option<&'a str>,
    /// Windows, наш туннель включён: DNS настоящей сети. Системный DNS в это время работает только
    /// через туннель, и с упавшим сервером все адреса-домены выглядели бы недоступными.
    /// Пусто — адреса узнаёт система.
    pub dns: &'a [SocketAddr],
}

fn outbounds(config: &Value) -> &[Value] {
    config["outbounds"].as_array().map_or(&[], Vec::as_slice)
}

fn tag(outbound: &Value) -> &str {
    outbound["tag"].as_str().unwrap_or("")
}

fn find(list: &[Value], name: &str) -> Option<usize> {
    list.iter().position(|o| !name.is_empty() && tag(o) == name)
}

/// Правило без условий, кроме входа и сети: по нему идёт весь обычный трафик. Правила для чужих
/// входов (`api`, запросы DNS-модуля) не в счёт: `entries` — метки входов этого конфига.
fn is_general(rule: &Value, entries: &[&str]) -> bool {
    if let Some(tags) = rule["inboundTag"].as_array().filter(|t| !t.is_empty())
        && !tags
            .iter()
            .filter_map(Value::as_str)
            .any(|t| entries.contains(&t))
    {
        return false;
    }
    let Some(rule) = rule.as_object() else {
        return false;
    };
    let known = [
        "type",
        "ruleTag",
        "inboundTag",
        "network",
        "outboundTag",
        "balancerTag",
    ];
    rule.keys().all(|key| known.contains(&key.as_str()))
        && rule
            .get("network")
            .and_then(Value::as_str)
            .is_none_or(|n| n.contains("tcp"))
}

/// Вес сервера в `leastLoad` (`costs`): чем меньше, тем раньше балансер его выбирает.
/// Повторяет `WeightManager` из Xray: первое совпадение, по умолчанию 1.
fn cost(costs: &[Value], name: &str) -> f64 {
    for rule in costs {
        let pattern = rule["match"].as_str().unwrap_or("");
        let matched = if rule["regexp"].as_bool().unwrap_or(false) {
            Regex::new(pattern)
                .ok()
                .and_then(|re| re.find(name).map(|m| m.as_str().to_string()))
                .unwrap_or_default()
        } else if name.contains(pattern) {
            pattern.to_string()
        } else {
            String::new()
        };
        if matched.is_empty() {
            continue;
        }
        if let Some(value) = rule["value"].as_f64().filter(|v| *v > 0.0) {
            return value;
        }
        // Вес не задан: Xray берёт первое число из совпавшего текста.
        return Regex::new(r"\d+(\.\d+)?")
            .ok()
            .and_then(|re| re.find(&matched).and_then(|m| m.as_str().parse().ok()))
            .unwrap_or(1.0);
    }
    1.0
}

/// Серверы балансера по приоритету: группы с одинаковым весом, последним — запасной.
fn balancer_groups(list: &[Value], balancer: &Value) -> Vec<Vec<usize>> {
    let selectors: Vec<&str> = balancer["selector"]
        .as_array()
        .map(|s| s.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let costs = balancer["strategy"]["settings"]["costs"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let weighted = balancer["strategy"]["type"]
        .as_str()
        .is_some_and(|t| t.eq_ignore_ascii_case("leastLoad"));
    let mut members: Vec<(f64, usize)> = list
        .iter()
        .enumerate()
        .filter(|(_, o)| {
            is_proxy(o) && !tag(o).is_empty() && selectors.iter().any(|s| tag(o).starts_with(s))
        })
        .map(|(i, o)| (if weighted { cost(costs, tag(o)) } else { 1.0 }, i))
        .collect();
    members.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut groups: Vec<(f64, Vec<usize>)> = Vec::new();
    for (weight, index) in members {
        match groups.last_mut() {
            Some((last, group)) if last.total_cmp(&weight).is_eq() => group.push(index),
            _ => groups.push((weight, vec![index])),
        }
    }
    let mut groups: Vec<Vec<usize>> = groups.into_iter().map(|(_, group)| group).collect();
    if let Some(index) = find(list, balancer["fallbackTag"].as_str().unwrap_or(""))
        && is_proxy(&list[index])
        && !groups.iter().flatten().any(|i| *i == index)
    {
        groups.push(vec![index]);
    }
    groups
}

/// Через какие серверы пойдёт обычный трафик: номера в `outbounds`, по приоритету.
fn route(config: &Value) -> Vec<Vec<usize>> {
    let list = outbounds(config);
    let entries: Vec<&str> = config["inbounds"]
        .as_array()
        .map(|list| list.iter().map(tag).filter(|t| !t.is_empty()).collect())
        .unwrap_or_default();
    let rules = config["routing"]["rules"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    for rule in rules.iter().filter(|r| is_general(r, &entries)) {
        if let Some(index) = find(list, rule["outboundTag"].as_str().unwrap_or(""))
            && is_proxy(&list[index])
        {
            return vec![vec![index]];
        }
        let name = rule["balancerTag"].as_str().unwrap_or("");
        let groups = config["routing"]["balancers"]
            .as_array()
            .and_then(|b| b.iter().find(|b| !name.is_empty() && tag(b) == name))
            .map(|balancer| balancer_groups(list, balancer))
            .unwrap_or_default();
        if !groups.is_empty() {
            return groups;
        }
    }
    // Общего правила нет: Xray отправляет остальное в первый outbound.
    list.iter()
        .position(is_proxy)
        .map(|index| vec![vec![index]])
        .unwrap_or_default()
}

/// То же, но не больше `MAX_CANDIDATES` серверов на строку.
fn candidates(config: &Value) -> Vec<Vec<usize>> {
    let mut left = MAX_CANDIDATES;
    route(config)
        .into_iter()
        .map(|mut group| {
            group.truncate(left);
            left -= group.len();
            group
        })
        .filter(|group| !group.is_empty())
        .collect()
}

fn user(row: usize, outbound: usize) -> String {
    format!("r{row}-{outbound}")
}

/// Что проверять и под какими именами. Порядок строк тот же, что в `build`.
pub fn plan(items: &[Item]) -> Vec<Row> {
    items
        .iter()
        .enumerate()
        .map(|(row, item)| {
            let config = item.config.expose();
            let groups = if check(config).is_ok() {
                candidates(config)
            } else {
                Vec::new()
            };
            Row {
                server: item.server.clone(),
                groups: groups
                    .into_iter()
                    .map(|group| {
                        group
                            .into_iter()
                            .map(|index| Candidate {
                                user: user(row, index),
                                protocol: Protocol::of(&outbounds(config)[index]),
                            })
                            .collect()
                    })
                    .collect(),
            }
        })
        .collect()
}

fn object<'a>(parent: &'a mut Map<String, Value>, key: &str) -> Option<&'a mut Map<String, Value>> {
    let value = parent.entry(key).or_insert_with(|| json!({}));
    if value.is_null() {
        *value = json!({});
    }
    value.as_object_mut()
}

/// Что поправить в настройках соединения.
struct Fix<'a> {
    interface: Option<&'a str>,
    /// Узнавать адреса через `dns` этого конфига.
    resolve: bool,
    rename: &'a dyn Fn(&str) -> String,
}

/// Правит `streamSettings`: метку сервера-посредника, сетевой адаптер, способ узнать адрес.
/// У XHTTP загрузка может идти отдельным соединением (`downloadSettings`) со своими
/// настройками: правим и их.
fn fix_stream(stream: &mut Map<String, Value>, fix: &Fix<'_>) {
    let dialer = stream
        .get("sockopt")
        .and_then(|s| s.get("dialerProxy"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(fix.rename);
    if (fix.interface.is_some() || fix.resolve || dialer.is_some())
        && let Some(sockopt) = object(stream, "sockopt")
    {
        // Через посредника адрес узнаёт он сам.
        let own = sockopt
            .get("domainStrategy")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty() && !s.eq_ignore_ascii_case("AsIs"));
        if fix.resolve && !own && dialer.is_none() {
            sockopt.insert("domainStrategy".into(), "UseIPv4v6".into());
        }
        if let Some(name) = dialer {
            sockopt.insert("dialerProxy".into(), Value::String(name));
        }
        if let Some(interface) = fix.interface {
            sockopt.insert("interface".into(), Value::String(interface.into()));
        }
    }
    for (_, value) in stream.iter_mut() {
        fix_download(value, fix);
    }
}

fn fix_download(value: &mut Value, fix: &Fix<'_>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                match value {
                    Value::Object(stream) if key == "downloadSettings" => {
                        fix_stream(stream, fix);
                    }
                    _ => fix_download(value, fix),
                }
            }
        }
        Value::Array(list) => {
            for value in list {
                fix_download(value, fix);
            }
        }
        _ => {}
    }
}

/// Все `dialerProxy` внутри outbound: серверы-посредники, без которых он не работает.
fn dialer_proxies(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                match value.as_str() {
                    Some(name) if key == "dialerProxy" && !name.is_empty() => {
                        found.push(name.to_string());
                    }
                    _ => dialer_proxies(value, found),
                }
            }
        }
        Value::Array(list) => list.iter().for_each(|v| dialer_proxies(v, found)),
        _ => {}
    }
}

/// Конфиг ядра для проверки. Любая негодная строка — ошибка на всех: вызывающий делит список.
pub fn build(items: &[Item], entry: &Entry<'_>) -> Result<Secret<String>, PrepareError> {
    // Первым — «никуда»: запрос с неизвестным именем не должен уйти через случайный сервер.
    let mut result = vec![json!({ "tag": "none", "protocol": "blackhole" })];
    let mut accounts = Vec::new();
    let mut rules = Vec::new();
    for (row, item) in items.iter().enumerate() {
        let config = item.config.expose();
        check(config)?;
        let list = outbounds(config);
        let mut needed: Vec<usize> = Vec::new();
        for index in candidates(config).into_iter().flatten() {
            let name = user(row, index);
            accounts.push(json!({ "user": name, "pass": entry.password.expose() }));
            rules.push(json!({ "type": "field", "user": [name], "outboundTag": name }));
            needed.push(index);
        }
        let mut ready: BTreeMap<usize, Value> = BTreeMap::new();
        while let Some(index) = needed.pop() {
            if ready.contains_key(&index) {
                continue;
            }
            let mut outbound = list[index].clone();
            flatten_server(&mut outbound);
            let mut names = Vec::new();
            dialer_proxies(&outbound["streamSettings"], &mut names);
            let chain = outbound["proxySettings"]["tag"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            names.extend(chain.clone());
            needed.extend(names.iter().filter_map(|name| find(list, name)));
            if let Some(map) = outbound.as_object_mut() {
                map.insert("tag".into(), Value::String(user(row, index)));
                let rename = |name: &str| {
                    find(list, name)
                        .map_or_else(|| format!("r{row}-missing"), |index| user(row, index))
                };
                if let Some(chain) = chain
                    && let Some(settings) = object(map, "proxySettings")
                {
                    settings.insert("tag".into(), Value::String(rename(&chain)));
                }
                let fix = Fix {
                    interface: entry.interface,
                    resolve: !entry.dns.is_empty(),
                    rename: &rename,
                };
                if (fix.interface.is_some() || fix.resolve || map.contains_key("streamSettings"))
                    && let Some(stream) = object(map, "streamSettings")
                {
                    fix_stream(stream, &fix);
                }
            }
            ready.insert(index, outbound);
        }
        result.extend(ready.into_values());
    }
    // На Android ядро пишет в общий журнал системы, а в предупреждениях бывают адреса серверов.
    let level = match entry.platform {
        Platform::Windows => "warning",
        Platform::Android => "none",
    };
    if !entry.dns.is_empty() {
        let mut sockopt = json!({});
        if let Some(interface) = entry.interface {
            sockopt["interface"] = interface.into();
        }
        result.push(json!({
            "tag": DNS_OUT_TAG,
            "protocol": "freedom",
            "settings": { "firewall": [{ "action": "allow", "network": "tcp,udp" }] },
            "streamSettings": { "sockopt": sockopt },
        }));
        rules.push(json!({ "type": "field", "inboundTag": [DNS_TAG], "outboundTag": DNS_OUT_TAG }));
    }
    let mut config = json!({
        "log": { "loglevel": level, "access": "none" },
        "inbounds": [{
            "tag": ENTRY_TAG,
            "listen": "127.0.0.1",
            "port": entry.port,
            "protocol": "socks",
            "settings": { "auth": "password", "accounts": accounts, "udp": false },
        }],
        "outbounds": result,
        "routing": { "domainStrategy": "AsIs", "rules": rules },
    });
    if !entry.dns.is_empty() {
        let servers: Vec<Value> = entry
            .dns
            .iter()
            .map(|s| json!({ "address": s.ip().to_string(), "port": s.port() }))
            .collect();
        config["dns"] = json!({ "tag": DNS_TAG, "servers": servers });
    }
    Ok(Secret::new(config.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vless(name: &str) -> Value {
        json!({ "tag": name, "protocol": "vless", "settings": { "address": name } })
    }

    fn item(config: Value) -> Item {
        Item {
            server: "s1".into(),
            config: Secret::new(config),
        }
    }

    fn balanced(strategy: Value) -> Value {
        json!({
            "remarks": "x",
            "outbounds": [vless("backup"), vless("reserve"), vless("main"), vless("main-2"),
                { "tag": "direct", "protocol": "freedom" }],
            "routing": {
                "rules": [
                    { "type": "field", "domain": ["geosite:category-ru"], "outboundTag": "direct" },
                    { "type": "field", "network": "tcp,udp", "balancerTag": "auto" },
                ],
                "balancers": [{ "tag": "auto", "selector": ["main", "reserve"],
                    "strategy": strategy, "fallbackTag": "backup" }],
            },
        })
    }

    fn names(config: &Value) -> Vec<Vec<&str>> {
        candidates(config)
            .into_iter()
            .map(|g| g.into_iter().map(|i| tag(&outbounds(config)[i])).collect())
            .collect()
    }

    fn built(items: &[Item], interface: Option<&str>) -> Value {
        let password = Secret::new("secret".to_string());
        let entry = Entry {
            platform: Platform::Windows,
            port: 1234,
            password: &password,
            interface,
            dns: &[],
        };
        match build(items, &entry) {
            Ok(text) => serde_json::from_str(text.expose()).unwrap_or(Value::Null),
            Err(e) => panic!("build: {e}"),
        }
    }

    #[test]
    fn balancer_order_follows_costs() {
        let config = balanced(json!({ "type": "leastLoad", "settings": { "costs": [
            { "match": "main", "value": 1 }, { "match": "reserve", "value": 10000 }] } }));
        assert_eq!(
            names(&config),
            vec![vec!["main", "main-2"], vec!["reserve"], vec!["backup"]]
        );
        // Без весов все серверы балансера равны, запасной — последний.
        assert_eq!(
            names(&balanced(json!({ "type": "leastPing" }))),
            vec![vec!["reserve", "main", "main-2"], vec!["backup"]]
        );
    }

    #[test]
    fn row_without_balancer() {
        // Общее правило ведёт на сервер.
        let config = json!({
            "outbounds": [{ "tag": "direct", "protocol": "freedom" }, vless("a"), vless("b")],
            "routing": { "rules": [
                { "ip": ["geoip:private"], "outboundTag": "direct" },
                { "network": "tcp,udp", "outboundTag": "b" }] }
        });
        assert_eq!(names(&config), vec![vec!["b"]]);
        // Правил нет: первый сервер.
        let config = json!({ "outbounds": [vless("a"), vless("b")] });
        assert_eq!(names(&config), vec![vec!["a"]]);
        // Серверов нет совсем.
        assert!(names(&json!({})).is_empty());
        // Прямой выход — не сервер, как его ни назови: иначе через ядро проверки любая
        // программа вышла бы в интернет мимо Kill Switch.
        for protocol in [
            "freedom",
            "direct",
            "Direct",
            "FREEDOM",
            "block",
            "blackhole",
            "d\u{130}rect",
            "",
        ] {
            let config = json!({ "outbounds": [{ "tag": "out", "protocol": protocol }],
                "routing": {
                    "rules": [{ "network": "tcp,udp", "balancerTag": "b" }],
                    "balancers": [{ "tag": "b", "selector": ["out"], "fallbackTag": "out" }] } });
            assert!(names(&config).is_empty(), "{protocol}");
            let built = built(&[item(config)], None);
            assert_eq!(outbounds(&built).len(), 1, "{protocol}");
        }
    }

    #[test]
    fn rules_for_other_entries_do_not_count() {
        let mut config = balanced(json!({ "type": "leastPing" }));
        config["inbounds"] = json!([{ "tag": "socks", "protocol": "socks" }]);
        config["routing"]["rules"] = json!([
            { "inboundTag": ["dns-in"], "outboundTag": "reserve" },
            { "inboundTag": ["api"], "outboundTag": "api" },
            { "network": "tcp,udp", "outboundTag": "no-such" },
            { "inboundTag": ["socks"], "balancerTag": "auto" },
        ]);
        assert_eq!(names(&config)[0], vec!["reserve", "main", "main-2"]);
    }

    #[test]
    fn addresses_are_resolved_in_the_real_network() {
        let config = json!({ "outbounds": [
            vless("plain"),
            { "tag": "own", "protocol": "vless", "proxySettings": { "tag": "plain" },
                "streamSettings": { "sockopt": { "domainStrategy": "ForceIPv4" } } },
        ], "routing": { "rules": [{ "network": "tcp", "outboundTag": "own" }] } });
        let password = Secret::new("p".to_string());
        let entry = Entry {
            platform: Platform::Windows,
            port: 1,
            password: &password,
            interface: Some("Ethernet"),
            dns: &[SocketAddr::from(([192, 168, 1, 1], 53))],
        };
        let ready = match build(&[item(config)], &entry) {
            Ok(text) => serde_json::from_str::<Value>(text.expose()).unwrap_or(Value::Null),
            Err(e) => panic!("build: {e}"),
        };
        let list = outbounds(&ready);
        let sockopt =
            |name: &str| find(list, name).map(|i| list[i]["streamSettings"]["sockopt"].clone());
        assert_eq!(
            sockopt("r0-0"),
            Some(json!({ "domainStrategy": "UseIPv4v6", "interface": "Ethernet" }))
        );
        // Выбор владельца не трогаем.
        assert_eq!(
            sockopt("r0-1"),
            Some(json!({ "domainStrategy": "ForceIPv4", "interface": "Ethernet" }))
        );
        // Цепочка через другой сервер сохранилась.
        assert_eq!(list[2]["proxySettings"]["tag"], "r0-0");
        // Сами запросы DNS тоже привязаны к настоящему адаптеру.
        assert_eq!(
            sockopt(DNS_OUT_TAG),
            Some(json!({ "interface": "Ethernet" }))
        );
        assert_eq!(ready["dns"]["servers"][0]["address"], "192.168.1.1");
        assert_eq!(ready["dns"]["tag"], DNS_TAG);
    }

    #[test]
    fn files_outside_servers_do_not_matter() {
        // Такой элемент подключается: `inbounds` в ядро не идут. Значит, и проверять его можно.
        let config = json!({ "outbounds": [vless("a")],
            "inbounds": [{ "streamSettings": { "tlsSettings": {
                "certificates": [{ "certificateFile": "C:/x" }] } } }] });
        assert_eq!(plan(&[item(config)])[0].groups.len(), 1);
    }

    #[test]
    fn config_has_only_servers_and_a_local_entry() {
        let config = built(
            &[item(balanced(json!({}))), item(balanced(json!({})))],
            None,
        );
        assert_eq!(config["inbounds"][0]["listen"], "127.0.0.1");
        assert_eq!(config["inbounds"][0]["settings"]["auth"], "password");
        assert_eq!(config["outbounds"][0]["protocol"], "blackhole");
        // По четыре сервера на строку, freedom из подписки не попал.
        assert_eq!(outbounds(&config).len(), 1 + 4 + 4);
        assert!(
            outbounds(&config)
                .iter()
                .all(|o| o["protocol"] != "freedom")
        );
        assert!(config.get("dns").is_none());
        let plan = plan(&[item(balanced(json!({}))), item(balanced(json!({})))]);
        for candidate in plan.iter().flat_map(|r| r.groups.iter().flatten()) {
            assert!(find(outbounds(&config), &candidate.user).is_some());
            assert_eq!(candidate.protocol, Some(Protocol::Vless));
        }
    }

    #[test]
    fn helpers_and_interface() {
        let config = json!({ "outbounds": [
            { "tag": "proxy", "protocol": "vless", "streamSettings": {
                "sockopt": { "dialerProxy": "fragment", "tcpFastOpen": true },
                "xhttpSettings": { "extra": { "downloadSettings": { "sockopt": { "dialerProxy": "fragment" } } } } } },
            { "tag": "fragment", "protocol": "freedom", "settings": { "fragment": {} } },
            { "tag": "direct", "protocol": "freedom" },
        ] });
        let ready = built(&[item(config)], Some("Ethernet"));
        let list = outbounds(&ready);
        // Сервер-посредник взят вместе с сервером, лишний freedom — нет.
        assert_eq!(list.len(), 3);
        let proxy = &list[1]["streamSettings"];
        assert_eq!(
            proxy["sockopt"],
            json!({ "dialerProxy": "r0-1", "tcpFastOpen": true, "interface": "Ethernet" })
        );
        assert_eq!(
            proxy["xhttpSettings"]["extra"]["downloadSettings"]["sockopt"],
            json!({ "dialerProxy": "r0-1", "interface": "Ethernet" })
        );
        assert_eq!(list[2]["tag"], "r0-1");
        assert_eq!(
            list[2]["streamSettings"]["sockopt"]["interface"],
            "Ethernet"
        );
    }

    #[test]
    fn dangerous_configs_are_refused() {
        let bad = json!({ "outbounds": [{ "tag": "p", "protocol": "vless",
            "streamSettings": { "tlsSettings": { "masterKeyLog": "C:/x" } } }] });
        assert!(plan(&[item(bad.clone())])[0].groups.is_empty());
        let password = Secret::new(String::new());
        let entry = Entry {
            platform: Platform::Android,
            port: 1,
            password: &password,
            interface: None,
            dns: &[],
        };
        assert!(build(&[item(bad)], &entry).is_err());
        assert!(build(&[item(json!([]))], &entry).is_err());
    }

    #[test]
    fn too_many_servers_are_cut() {
        let list: Vec<Value> = (0..20).map(|i| vless(&format!("p{i}"))).collect();
        let config = json!({ "outbounds": list, "routing": {
            "rules": [{ "network": "tcp", "balancerTag": "b" }],
            "balancers": [{ "tag": "b", "selector": ["p"] }] } });
        assert_eq!(candidates(&config).concat().len(), MAX_CANDIDATES);
    }
}
