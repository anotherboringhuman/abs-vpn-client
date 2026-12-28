//! Правила для сайтов и DNS из `config/app.json → routing` и `dns`: они заменяют то, что прислала
//! панель (`docs/core.md`, «Правила для сайтов» и «DNS»). Эталон — `route` в `scripts/sub.mjs`.
//!
//! Меняются только `routing.rules`, `routing.domainStrategy` и `dns`. Серверы и балансеры остаются
//! от панели. Результат — такой же элемент подписки, дальше он идёт в `prepare`.

use serde_json::{Map, Value, json};

use crate::config::{AppConfig, Profile};
use crate::remark::{Remark, RemarkParser};
use crate::subscription::{is_proxy, protocol};

/// Свои выходы на случай, если панель не прислала простых `direct` и `block`.
const DIRECT_TAG: &str = "abs-route-direct";
const BLOCK_TAG: &str = "abs-route-block";

/// Поля правила, которые не сужают его: с ними одними оно ловит весь трафик.
const PLAIN: [&str; 7] = [
    "type",
    "network",
    "inboundTag",
    "outboundTag",
    "balancerTag",
    "ruleTag",
    "domainMatcher",
];

/// Какие списки действуют для сервера с таким названием: первый подходящий профиль.
pub fn profile<'a>(remark: &str, app: &'a AppConfig) -> Option<&'a Profile> {
    let (title, markers) = match RemarkParser::new(app).map(|parser| parser.parse(remark)) {
        Ok(Remark::Server(name)) => (name.title, name.markers),
        Ok(Remark::Section { title }) => (title, Vec::new()),
        Err(_) => (remark.to_string(), Vec::new()),
    };
    let title = title.to_lowercase();
    let has_word = |word: &str| {
        let word = word.to_lowercase();
        title
            .split(|c: char| !c.is_alphanumeric())
            .any(|part| part == word)
    };
    app.routing.iter().find(|p| {
        p.word.as_deref().is_none_or(has_word)
            && p.marker.as_ref().is_none_or(|m| markers.contains(m))
    })
}

fn outbounds(source: &Value) -> &[Value] {
    source["outbounds"].as_array().map_or(&[], Vec::as_slice)
}

fn tag(value: &Value) -> Option<&str> {
    value.as_str().filter(|tag| !tag.is_empty())
}

/// Правило, под которое подходит любой трафик.
fn catches_all(rule: &Value) -> bool {
    let network = match &rule["network"] {
        Value::Null => true,
        Value::String(list) => list.contains("tcp") && list.contains("udp"),
        Value::Array(list) => ["tcp", "udp"].iter().all(|n| list.iter().any(|v| v == n)),
        _ => false,
    };
    network
        && rule
            .as_object()
            .is_some_and(|map| map.keys().all(|key| PLAIN.contains(&key.as_str())))
}

/// Куда панель отправляет трафик через VPN: последнее правило на весь трафик, а если такого нет —
/// первый выход, как это делает само ядро.
fn vpn(source: &Value) -> Option<(&'static str, String)> {
    let server = |name: &str| {
        outbounds(source)
            .iter()
            .any(|o| o["tag"] == name && is_proxy(o))
    };
    let rules = source["routing"]["rules"].as_array();
    let last = rules.into_iter().flatten().rev().find_map(|rule| {
        if !catches_all(rule) {
            return None;
        }
        if let Some(name) = tag(&rule["balancerTag"]) {
            return Some(("balancerTag", name.to_string()));
        }
        let name = tag(&rule["outboundTag"]).filter(|name| server(name))?;
        Some(("outboundTag", name.to_string()))
    });
    last.or_else(|| {
        let mut servers = outbounds(source).iter().filter(|o| is_proxy(o));
        let name = servers.find_map(|o| tag(&o["tag"]))?;
        Some(("outboundTag", name.to_string()))
    })
}

/// Метка выхода панели с этим названием, если он такой, как мы ждём. Иначе добавляет свой.
fn exit(list: &mut Vec<Value>, name: &str, protocols: [&str; 2], own: Value) -> Value {
    let plain = |o: &Value| {
        o["tag"] == name
            && protocol(o).is_some_and(|p| protocols.contains(&p.as_str()))
            && o["proxySettings"].is_null()
            && o["streamSettings"]["sockopt"]["dialerProxy"].is_null()
    };
    if list.iter().any(plain) {
        return json!(name);
    }
    let tag = own["tag"].clone();
    list.push(own);
    tag
}

/// Ядро видит адрес сайта, а не только имя, лишь когда `sniffing` не подменяет одно другим.
/// Вход тот же, что возьмёт подготовка: первый с включённым `sniffing`.
fn keeps_address(source: &Value) -> bool {
    let inbounds = source["inbounds"].as_array();
    inbounds
        .into_iter()
        .flatten()
        .map(|i| &i["sniffing"])
        .find(|s| s["enabled"] == true)
        .is_none_or(|s| s["routeOnly"] == true)
}

/// Раздел `dns` из `config/app.json`. От панели остаются только адреса, записанные в ней вручную
/// (`hosts`), и метка: на неё могут ссылаться другие части конфига.
fn dns(source: &Value, app: &AppConfig) -> Value {
    let mut dns = app.dns.clone();
    for key in ["hosts", "tag"] {
        if let Some(value) = source["dns"].get(key) {
            dns.insert(key.into(), value.clone());
        }
    }
    Value::Object(dns)
}

/// Заменяет правила и DNS панели теми, что в `config/app.json`. Элемент без серверов не меняется:
/// отправлять трафик всё равно некуда.
///
/// Порядок: блокировка → QUIC закрыт → сайты через VPN → напрямую → всё остальное через VPN.
/// Сайты «через VPN» стоят раньше прямых, потому что списки вложены: `twitch-ads` целиком внутри
/// `twitch`, а `2ip.ru` — внутри `category-ru`.
pub fn apply(source: &Value, app: &AppConfig) -> Value {
    let remark = source["remarks"].as_str().unwrap_or_default();
    let (Some(lists), Some((kind, vpn))) = (profile(remark, app), vpn(source)) else {
        return source.clone();
    };
    let dns = dns(source, app);
    let mut source = source.clone();
    let domain_strategy = if keeps_address(&source) {
        "AsIs"
    } else {
        "IPOnDemand"
    };
    let Some(Value::Array(list)) = source.get_mut("outbounds") else {
        return source;
    };
    let direct = exit(
        list,
        "direct",
        ["freedom", "direct"],
        json!({ "tag": DIRECT_TAG, "protocol": "freedom", "settings": { "domainStrategy": "UseIPv4" } }),
    );
    let block = exit(
        list,
        "block",
        ["blackhole", "block"],
        json!({ "tag": BLOCK_TAG, "protocol": "blackhole" }),
    );

    let mut rules = Vec::new();
    let mut add = |condition: Value, exit: &str, to: &Value| {
        let mut rule = Map::from_iter([("type".to_string(), json!("field"))]);
        if let Value::Object(condition) = condition {
            rule.extend(condition);
        }
        rule.insert(exit.into(), to.clone());
        rules.push(Value::Object(rule));
    };
    // Каждой категории — своё правило: пропадёт она из геобаз, подготовка уберёт только его.
    let each = |sites: &[String], ips: &[String]| -> Vec<Value> {
        let sites = sites.iter().map(|site| json!({ "domain": [site] }));
        sites
            .chain(ips.iter().map(|ip| json!({ "ip": [ip] })))
            .collect()
    };
    if lists.block_torrents {
        add(json!({ "protocol": ["bittorrent"] }), "outboundTag", &block);
    }
    for condition in each(&lists.block_sites, &lists.block_ip) {
        add(condition, "outboundTag", &block);
    }
    add(json!({ "protocol": ["quic"] }), "outboundTag", &block);
    let vpn = json!(vpn);
    for condition in each(&lists.proxy_sites, &lists.proxy_ip) {
        add(condition, kind, &vpn);
    }
    for condition in each(&lists.direct_sites, &lists.direct_ip) {
        add(condition, "outboundTag", &direct);
    }
    add(json!({ "network": "tcp,udp" }), kind, &vpn);

    if !source["routing"].is_object() {
        source["routing"] = json!({});
    }
    source["routing"]["rules"] = Value::Array(rules);
    source["routing"]["domainStrategy"] = json!(domain_strategy);
    source["dns"] = dns;
    source
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> AppConfig {
        let Ok(app) = AppConfig::bundled() else {
            panic!("bundled config")
        };
        app
    }

    fn source(remark: &str, routing: Value) -> Value {
        json!({
            "remarks": remark,
            "outbounds": [
                { "tag": "main", "protocol": "vless" },
                { "tag": "direct", "protocol": "freedom" },
                { "tag": "block", "protocol": "blackhole" }
            ],
            "routing": routing,
        })
    }

    fn rules(config: &Value) -> Vec<Value> {
        config["routing"]["rules"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    #[test]
    fn every_server_finds_its_lists() {
        let app = app();
        for (remark, id) in [
            ("🇷🇺 Россия", "russia"),
            ("🇷🇺 РОССИЯ ⭐️", "russia"),
            ("🇷🇺 Россия LTE", "russia"),
            ("🇷🇺 LTE №1 | Россия", "russia"),
            ("🇷🇺 Россия 🏴‍☠️", "russia"),
            ("🇩🇪 Германия LTE", "lte"),
            ("🇩🇪 LTE №1 | Германия", "lte"),
            ("🇩🇪 Германия LTE 🏴‍☠️", "lte"),
            ("🇵🇱 Польша ⭐ 🏴‍☠️", "torrent"),
            ("🇫🇮 Hysteria | Финляндия 🏴‍☠️", "torrent"),
            ("🇦🇹 Австрия ⭐️", "regular"),
            ("🇪🇺 Авто | Лучшая локация", "regular"),
            ("🇦🇹 Альтернатива", "regular"),
            ("", "regular"),
        ] {
            assert_eq!(
                profile(remark, &app).map(|p| p.id.as_str()),
                Some(id),
                "{remark}"
            );
        }
    }

    /// Последний профиль подходит всем: иначе часть серверов осталась бы с правилами панели.
    #[test]
    fn the_last_profile_has_no_conditions() {
        let app = app();
        let last = app.routing.last();
        assert!(last.is_some_and(|p| p.word.is_none() && p.marker.is_none() && p.block_torrents));
        for profile in &app.routing {
            if let Some(marker) = &profile.marker {
                assert!(app.markers.iter().any(|m| m.id == *marker), "{marker}");
            }
        }
    }

    #[test]
    fn quic_is_blocked_right_after_the_block_lists() {
        for remark in ["🇷🇺 Россия", "🇩🇪 LTE", "🇵🇱 Польша 🏴‍☠️", "🇦🇹 Австрия"]
        {
            let rules = rules(&apply(&source(remark, json!({})), &app()));
            let quic = json!({ "type": "field", "protocol": ["quic"], "outboundTag": "block" });
            let Some(at) = rules.iter().position(|r| *r == quic) else {
                panic!("{remark}")
            };
            let blocked = |r: &Value| r["outboundTag"] == "block";
            assert!(at > 0 && rules[..at].iter().all(blocked), "{remark}");
            assert!(!rules[at + 1..].iter().any(blocked), "{remark}");
        }
    }

    /// Просьба владельца: у «России» нет других правил, всё идёт через её сервер.
    #[test]
    fn russia_has_only_the_named_rules() {
        let config = apply(&source("🇷🇺 Россия", json!({})), &app());
        assert_eq!(
            config["routing"]["rules"],
            json!([
                { "type": "field", "domain": ["geosite:category-ads"], "outboundTag": "block" },
                { "type": "field", "protocol": ["quic"], "outboundTag": "block" },
                { "type": "field", "domain": ["geosite:private"], "outboundTag": "direct" },
                { "type": "field", "ip": ["geoip:private"], "outboundTag": "direct" },
                { "type": "field", "network": "tcp,udp", "outboundTag": "main" }
            ])
        );
    }

    #[test]
    fn torrents_are_open_only_where_allowed() {
        let torrents = |remark: &str| {
            let config = apply(&source(remark, json!({})), &app());
            !rules(&config)
                .iter()
                .any(|r| r["protocol"] == json!(["bittorrent"]))
        };
        assert!(torrents("🇵🇱 Польша 🏴‍☠️"));
        assert!(torrents("🇷🇺 Россия"));
        assert!(!torrents("🇵🇱 Польша"));
        assert!(!torrents("🇵🇱 Польша LTE"));
    }

    #[test]
    fn balancer_of_the_panel_stays() {
        let routing = json!({
            "balancers": [{ "tag": "auto", "selector": ["main"] }],
            "rules": [
                { "domain": ["domain:example.com"], "outboundTag": "direct" },
                { "network": "tcp,udp", "inboundTag": ["socks"], "balancerTag": "auto" }
            ]
        });
        let config = apply(&source("🇦🇹 Австрия", routing.clone()), &app());
        assert_eq!(config["routing"]["balancers"], routing["balancers"]);
        assert_eq!(
            rules(&config).last(),
            Some(&json!({ "type": "field", "network": "tcp,udp", "balancerTag": "auto" }))
        );
        assert!(!config.to_string().contains("example.com"));
    }

    /// Правило «всё напрямую» от панели не делает VPN прямым выходом.
    #[test]
    fn vpn_is_always_a_server() {
        let routing = json!({ "rules": [{ "network": "tcp,udp", "outboundTag": "direct" }] });
        let config = apply(&source("🇦🇹 Австрия", routing), &app());
        assert_eq!(
            rules(&config).last().map(|r| &r["outboundTag"]),
            Some(&json!("main"))
        );
    }

    /// Российские сайты — у Яндекса, остальные — у Cloudflare и Google. Всё шифрованно и по
    /// IP-адресам: имя самого DNS-сервера спрашивать было бы не у кого.
    #[test]
    fn dns_is_ours_whatever_the_panel_sends() {
        let app = app();
        let mut item = source("🇦🇹 Австрия", json!({}));
        assert_eq!(apply(&item, &app)["dns"], Value::Object(app.dns.clone()));
        item["dns"] = json!({
            "servers": ["8.8.4.4"], "script": "x", "disableFallback": true,
            "tag": "panel-dns", "hosts": { "a.b": "10.0.0.1" }
        });
        let dns = &apply(&item, &app)["dns"];
        assert_eq!(dns["servers"], app.dns["servers"]);
        assert_eq!(dns["tag"], "panel-dns");
        assert_eq!(dns["hosts"]["a.b"], "10.0.0.1");
        assert!(dns["script"].is_null() && dns["disableFallback"].is_null());

        let servers = dns["servers"].as_array().cloned().unwrap_or_default();
        let addresses: Vec<&str> = servers
            .iter()
            .filter_map(|s| s["address"].as_str().or(s.as_str()))
            .collect();
        assert_eq!(
            addresses,
            [
                "https://77.88.8.8/dns-query",
                "https://1.1.1.1/dns-query",
                "https://8.8.8.8/dns-query"
            ]
        );
        // Яндекс отвечает только за свой список: про чужие сайты его не спрашивают.
        assert_eq!(servers[0]["skipFallback"], true);
        assert!(
            servers[0]["domains"]
                .as_array()
                .is_some_and(|d| d.len() > 5)
        );
    }

    #[test]
    fn own_exits_replace_missing_and_chained_ones() {
        let mut item = source("🇦🇹 Австрия", json!({}));
        item["outbounds"] = json!([
            { "tag": "main", "protocol": "vless" },
            { "tag": "direct", "protocol": "freedom",
              "streamSettings": { "sockopt": { "dialerProxy": "main" } } }
        ]);
        let config = apply(&item, &app());
        assert_eq!(config["outbounds"][0]["tag"], "main");
        assert_eq!(config["outbounds"][2]["tag"], DIRECT_TAG);
        assert_eq!(config["outbounds"][3]["tag"], BLOCK_TAG);
        let rules = rules(&config);
        assert_eq!(rules[0]["outboundTag"], BLOCK_TAG);
        assert!(rules.iter().any(|r| r["outboundTag"] == DIRECT_TAG));
        assert!(!rules.iter().any(|r| r["outboundTag"] == "direct"));
    }

    #[test]
    fn address_is_looked_up_only_when_the_core_loses_it() {
        let mut item = source("🇦🇹 Австрия", json!({ "domainStrategy": "IPIfNonMatch" }));
        assert_eq!(apply(&item, &app())["routing"]["domainStrategy"], "AsIs");
        for (route_only, strategy) in [(true, "AsIs"), (false, "IPOnDemand")] {
            item["inbounds"] = json!([
                { "tag": "http", "sniffing": { "enabled": false } },
                { "tag": "socks", "sniffing": { "enabled": true, "routeOnly": route_only } }
            ]);
            assert_eq!(apply(&item, &app())["routing"]["domainStrategy"], strategy);
        }
    }

    #[test]
    fn items_without_servers_are_kept() {
        for item in [
            json!({ "remarks": "⬇️ Прочие ⬇️" }),
            json!({ "remarks": "x", "outbounds": [{ "tag": "direct", "protocol": "freedom" }] }),
            json!([]),
            json!("x"),
        ] {
            assert_eq!(apply(&item, &app()), item);
        }
    }
}
