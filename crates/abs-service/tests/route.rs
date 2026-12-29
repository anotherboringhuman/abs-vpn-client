//! Сверка маршрутов настоящим ядром на всех `samples/`: сайты из списка владельца и те,
//! что стоят на стыке правил. Что должно получиться, считает отдельная маленькая программа ниже —
//! прямо по правилам в JSON и файлам геобаз, без Xray и без `abs_core::route`. Туннель и интернет не нужны.
#![cfg(windows)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use abs_core::route::{Exit, Kind, Query};
use abs_core::{AppConfig, Secret};
use abs_service::core::Paths;
use abs_service::routing;
use serde_json::{Value, json};

/// Настоящие адреса сайтов (декабрь 2026). У `steamcontent.com` самого по себе адреса нет:
/// взят обычный адрес из интернета. У `2ip.io` — тот же, что у `2ip.ru`.
const SITES: [(&str, [u8; 4]); 17] = [
    ("2ip.ru", [188, 40, 167, 82]),
    ("2ip.io", [188, 40, 167, 82]),
    ("mail.ru", [90, 156, 232, 4]),
    ("yandex.ru", [5, 255, 255, 77]),
    ("gosuslugi.ru", [213, 59, 253, 7]),
    ("faceit.com", [193, 41, 200, 101]),
    ("steamcontent.com", [23, 55, 163, 1]),
    ("youtube.com", [142, 251, 152, 4]),
    ("instagram.com", [57, 144, 34, 34]),
    ("chatgpt.com", [104, 18, 32, 47]),
    ("github.com", [74, 161, 79, 192]),
    ("tiktok.com", [23, 55, 163, 2]),
    ("twitch.tv", [151, 101, 2, 167]),
    ("gql.twitch.tv", [151, 101, 2, 168]),
    ("ad.mail.ru", [90, 156, 232, 5]),
    ("web.telegram.org", [149, 154, 167, 99]),
    // Выдуманный сайт на российском адресе: ни в одном списке имён его нет.
    ("shop.example", [5, 255, 255, 78]),
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// ------------------------------------------------------------ геобазы

/// Поля protobuf: (номер, содержимое, число).
fn fields(data: &[u8]) -> Vec<(u64, &[u8], u64)> {
    let mut at = 0;
    let number = |at: &mut usize| {
        let (mut value, mut shift) = (0u64, 0);
        loop {
            let byte = data[*at];
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            shift += 7;
            if byte < 0x80 {
                return value;
            }
        }
    };
    let mut out = Vec::new();
    while at < data.len() {
        let key = number(&mut at);
        if key & 7 == 2 {
            let len = number(&mut at) as usize;
            out.push((key >> 3, &data[at..at + len], 0));
            at += len;
        } else {
            out.push((key >> 3, &data[..0], number(&mut at)));
        }
    }
    out
}

struct Geo {
    /// Категория → записи: для сайтов (вид, имя), для адресов (`[4 байта]`, длина).
    sites: BTreeMap<String, Vec<(u64, String)>>,
    nets: BTreeMap<String, Vec<(u32, u64)>>,
}

impl Geo {
    fn read() -> Self {
        let file =
            |name: &str| std::fs::read(root().join("core/geo").join(name)).unwrap_or_default();
        let (mut sites, mut nets) = (BTreeMap::new(), BTreeMap::new());
        let name = |entry: &[u8]| {
            let fields = fields(entry);
            let name = fields.iter().find(|f| f.0 == 1).map_or(&b""[..], |f| f.1);
            String::from_utf8_lossy(name).to_lowercase()
        };
        for (_, entry, _) in fields(&file("geosite.dat")) {
            let list = fields(entry).into_iter().filter(|f| f.0 == 2);
            let list = list.map(|(_, record, _)| {
                let (mut kind, mut value) = (0, String::new());
                for (number, bytes, n) in fields(record) {
                    match number {
                        1 => kind = n,
                        2 => value = String::from_utf8_lossy(bytes).into_owned(),
                        _ => {}
                    }
                }
                (kind, value)
            });
            sites.insert(name(entry), list.collect());
        }
        for (_, entry, _) in fields(&file("geoip.dat")) {
            let list = fields(entry).into_iter().filter(|f| f.0 == 2);
            let list = list.filter_map(|(_, record, _)| {
                let parts = fields(record);
                let ip: [u8; 4] = parts.iter().find(|f| f.0 == 1)?.1.try_into().ok()?;
                let len = parts.iter().find(|f| f.0 == 2).map_or(0, |f| f.2);
                Some((u32::from_be_bytes(ip), len))
            });
            nets.insert(name(entry), list.collect());
        }
        assert!(sites.len() > 10 && nets.len() > 1, "нет геобаз");
        Self { sites, nets }
    }
}

// ------------------------------------------------------------ правила владельца

/// Что известно о соединении.
struct Traffic {
    host: Option<&'static str>,
    ip: Option<Ipv4Addr>,
    udp: bool,
    port: u16,
    protocol: &'static str,
}

fn in_net(ip: Ipv4Addr, net: u32, len: u64) -> bool {
    len == 0 || (u32::from(ip) ^ net) >> (32 - len) == 0
}

fn under(host: &str, domain: &str) -> bool {
    host == domain || host.strip_suffix(domain).is_some_and(|h| h.ends_with('.'))
}

fn site(host: &str, condition: &str, geo: &Geo, app: &AppConfig) -> bool {
    if let Some(category) = condition.strip_prefix("geosite:") {
        let renamed = app.geo_aliases.get(condition).cloned().unwrap_or_default();
        let category = renamed.strip_prefix("geosite:").unwrap_or(category);
        return geo.sites.get(category).is_some_and(|list| {
            list.iter().any(|(kind, value)| match kind {
                0 => host.contains(value.as_str()),
                2 => under(host, value),
                3 => host == value,
                // Регулярные выражения: ни один из этих сайтов под них не подходит.
                _ => false,
            })
        });
    }
    match condition.split_once(':') {
        Some(("domain", value)) => under(host, value),
        Some(("full", value)) => host == value,
        None => host.contains(condition),
        _ => panic!("условие, которого тест не знает: {condition}"),
    }
}

fn address(ip: Ipv4Addr, condition: &str, geo: &Geo, app: &AppConfig) -> bool {
    if condition.starts_with("geoip:") {
        let name = app
            .geo_aliases
            .get(condition)
            .map_or(condition, String::as_str);
        let list = geo.nets.get(name.trim_start_matches("geoip:"));
        return list.is_some_and(|list| list.iter().any(|(net, len)| in_net(ip, *net, *len)));
    }
    let (net, len) = condition.split_once('/').unwrap_or((condition, "32"));
    let (Ok(net), Ok(len)) = (net.parse::<Ipv4Addr>(), len.parse()) else {
        return false;
    };
    in_net(ip, u32::from(net), len)
}

fn texts(value: &Value) -> Vec<String> {
    match value {
        Value::String(text) => text.split(',').map(|t| t.trim().to_string()).collect(),
        Value::Array(list) => list
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Value::Number(n) => vec![n.to_string()],
        _ => Vec::new(),
    }
}

fn matches(rule: &Value, t: &Traffic, geo: &Geo, app: &AppConfig) -> bool {
    let mut conditions = 0;
    for (key, value) in rule.as_object().into_iter().flatten() {
        let list = texts(value);
        let fits = match key.as_str() {
            "type" | "outboundTag" | "balancerTag" | "ruleTag" => continue,
            "domain" => t
                .host
                .is_some_and(|h| list.iter().any(|c| site(h, c, geo, app))),
            "ip" => {
                t.ip.is_some_and(|ip| list.iter().any(|c| address(ip, c, geo, app)))
            }
            "network" => list.contains(&if t.udp { "udp" } else { "tcp" }.to_string()),
            "protocol" => list.contains(&t.protocol.to_string()),
            "port" => list.iter().any(|p| {
                let (from, to) = p.split_once('-').unwrap_or((p, p));
                (from.parse().unwrap_or(0)..=to.parse().unwrap_or(0)).contains(&t.port)
            }),
            // Вход подписки приложение заменяет своим: правило про любой её вход — про наш.
            "inboundTag" => true,
            _ => panic!("поле правила, которого тест не знает: {key}"),
        };
        if !fits {
            return false;
        }
        conditions += 1;
    }
    conditions > 0
}

/// Номер правила (`None` — ни одно) и куда оно ведёт.
fn expected(
    config: &Value,
    kind: Kind,
    host: &'static str,
    ip: Ipv4Addr,
    geo: &Geo,
    app: &AppConfig,
) -> (Option<usize>, Exit) {
    let routing = &config["routing"];
    let mut traffic = Traffic {
        // Торрент имени не называет.
        host: (kind != Kind::Torrent).then_some(host),
        // Адрес сайта ядро теряет, только если имя подставлено вместо него (без `routeOnly`).
        // Тогда оно спрашивает адрес у DNS, если так велит `domainStrategy`.
        ip: (kind == Kind::Torrent
            || routing["domainStrategy"] == "IPOnDemand"
            || config["inbounds"][0]["sniffing"]["routeOnly"] == true)
            .then_some(ip),
        udp: kind == Kind::Quic,
        port: kind.port(),
        protocol: match kind {
            Kind::Site => "tls",
            Kind::Quic => "quic",
            Kind::Torrent => "bittorrent",
        },
    };
    let rules = routing["rules"].as_array().cloned().unwrap_or_default();
    let find = |t: &Traffic| rules.iter().position(|r| matches(r, t, geo, app));
    let mut found = find(&traffic);
    if found.is_none() && routing["domainStrategy"] == "IPIfNonMatch" {
        traffic.ip = Some(ip);
        found = find(&traffic);
    }
    let exit = |tag: &Value| {
        let outbounds = config["outbounds"].as_array().cloned().unwrap_or_default();
        let outbound = outbounds.iter().find(|o| o["tag"] == *tag);
        match outbound.and_then(|o| o["protocol"].as_str()) {
            Some("freedom") => Exit::Direct,
            Some("blackhole") => Exit::Block,
            Some("dns") => Exit::Dns,
            _ => Exit::Vpn,
        }
    };
    let exit = match found.map(|i| &rules[i]) {
        // Балансеры владельца выбирают только между серверами.
        Some(rule) if rule["balancerTag"].is_string() => Exit::Vpn,
        Some(rule) => exit(&rule["outboundTag"]),
        None => exit(&config["outbounds"][0]["tag"]),
    };
    (found.map(|i| i + 1), exit)
}

// ------------------------------------------------------------ проверки

/// Конфиги с разным роутингом: по одному на каждый вариант.
fn variants() -> Vec<(String, Value)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for name in ["demo.json", "subscription.json"] {
        let text = std::fs::read_to_string(root().join("samples").join(name)).unwrap_or_default();
        let items: Vec<Value> = serde_json::from_str(&text).unwrap_or_default();
        assert!(!items.is_empty(), "{name}");
        for (index, item) in items.into_iter().enumerate() {
            let known = item["outbounds"].is_array() && item["routing"]["rules"].is_array();
            let item = abs_core::routing::apply(&item, &app());
            let kind = format!(
                "{}{}",
                item["routing"], item["inbounds"][0]["sniffing"]["routeOnly"]
            );
            if known && seen.insert(kind) {
                out.push((format!("{name}[{index}]"), item));
            }
        }
    }
    out
}

fn app() -> AppConfig {
    let Ok(app) = AppConfig::bundled() else {
        panic!("bundled config")
    };
    app
}

#[test]
fn sites_go_where_the_owner_says() {
    let (geo, app, paths) = (Geo::read(), app(), Paths::workspace());
    let jobs: Vec<(String, Value, &str, Ipv4Addr)> = variants()
        .into_iter()
        .flat_map(|(name, config)| {
            SITES.map(|(host, ip)| (name.clone(), config.clone(), host, Ipv4Addr::from(ip)))
        })
        .collect();
    assert!(jobs.len() >= 70, "вариантов роутинга мало: {}", jobs.len());
    let next = AtomicUsize::new(0);
    let wrong = Mutex::new(Vec::new());
    let exits = Mutex::new(BTreeMap::<String, usize>::new());
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                while let Some((name, config, host, ip)) =
                    jobs.get(next.fetch_add(1, Ordering::SeqCst))
                {
                    let Some(query) = Query::new(host, *ip) else {
                        panic!("{host}")
                    };
                    let source = Secret::new(config.clone());
                    let hits = match routing::check_now(&paths, &app, &source, &query) {
                        Ok(hits) => hits,
                        Err(e) => panic!("{name} {host}: {e:?}"),
                    };
                    assert_eq!(hits.len(), Kind::ALL.len());
                    for hit in hits {
                        let should = expected(config, hit.kind, host, *ip, &geo, &app);
                        let is = (hit.rule, hit.exit);
                        if is != should {
                            let text = format!(
                                "{name} {host} {:?}: ядро {is:?}, по JSON {should:?}",
                                hit.kind
                            );
                            wrong.lock().map(|mut w| w.push(text)).unwrap_or_default();
                        }
                        let key = format!("{:?}", hit.exit);
                        exits
                            .lock()
                            .map(|mut e| *e.entry(key).or_default() += 1)
                            .unwrap_or_default();
                    }
                }
            });
        }
    });
    let wrong = wrong.into_inner().unwrap_or_default();
    assert!(
        wrong.is_empty(),
        "не совпало {}:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    // Проверка чего-то стоит, только если встретились все три пути.
    let exits = exits.into_inner().unwrap_or_default();
    println!("{} вопросов: {exits:?}", jobs.len() * Kind::ALL.len());
    for exit in ["Direct", "Vpn", "Block"] {
        assert!(exits.contains_key(exit), "{exits:?}");
    }
}

/// Главное из просьбы владельца, без пересказа правил: сайт → куда он идёт.
#[test]
fn owner_lists_work_for_every_kind_of_server() {
    use Exit::{Block, Direct, Vpn};
    let item = |remark: &str| {
        json!({
            "remarks": remark,
            "inbounds": [{ "tag": "socks", "sniffing": { "enabled": true, "routeOnly": false,
                "destOverride": ["http", "tls", "quic"] } }],
            "outbounds": [
                { "tag": "proxy", "protocol": "shadowsocks", "settings": {
                    "address": "server.example", "port": 443, "method": "aes-256-gcm", "password": "x" } },
                { "tag": "direct", "protocol": "freedom" },
                { "tag": "block", "protocol": "blackhole" }
            ],
            "dns": { "servers": ["https://dns.google/dns-query"], "queryStrategy": "UseIPv4" }
        })
    };
    // Сайт для LTE, для обычных и торрентных, для «России». HTTP/3 закрыт везде.
    let sites = [
        ("gosuslugi.ru", [Direct, Direct, Vpn]),
        ("2ip.ru", [Vpn, Vpn, Vpn]),
        ("2ip.io", [Vpn, Vpn, Vpn]),
        ("faceit.com", [Vpn, Direct, Vpn]),
        ("steamcontent.com", [Vpn, Direct, Vpn]),
        ("twitch.tv", [Vpn, Direct, Vpn]),
        ("gql.twitch.tv", [Vpn, Vpn, Vpn]),
        ("youtube.com", [Vpn, Vpn, Vpn]),
        ("tiktok.com", [Vpn, Vpn, Vpn]),
        ("chatgpt.com", [Vpn, Vpn, Vpn]),
        ("ad.mail.ru", [Block, Block, Block]),
    ];
    for (remark, lists, torrent) in [
        ("🇩🇪 LTE №1 | Германия", 0, Block),
        ("🇩🇪 Германия ⭐️", 1, Block),
        ("🇵🇱 Польша 🏴‍☠️", 1, Vpn),
        ("🇷🇺 Россия", 2, Vpn),
        ("🇷🇺 LTE №1 | Россия", 2, Vpn),
    ] {
        let source = Secret::new(abs_core::routing::apply(&item(remark), &app()));
        for (host, exits) in sites {
            let ip = SITES.iter().find(|s| s.0 == host).map(|s| s.1);
            let query = ip.and_then(|ip| Query::new(host, Ipv4Addr::from(ip)));
            let Some(query) = query else { panic!("{host}") };
            let hits = match routing::check_now(&Paths::workspace(), &app(), &source, &query) {
                Ok(hits) => hits,
                Err(e) => panic!("{remark} {host}: {e:?}"),
            };
            assert_eq!(hits[0].exit, exits[lists], "{remark} {host}");
            assert_eq!(hits[1].exit, Block, "{remark} {host} HTTP/3");
            // Обмен торрентов на российский адрес у торрентных серверов идёт напрямую.
            if host == "youtube.com" {
                assert_eq!(hits[2].exit, torrent, "{remark} торрент");
            }
        }
    }
}

/// По сайтам проверки решаем, что VPN работает: ни одно правило не должно пускать их мимо.
#[test]
fn probe_sites_go_through_the_vpn() {
    let app = app();
    // Адреса — декабрь 2026.
    let sites = [
        (&app.probe.url, [142, 251, 156, 120]),
        (&app.probe.reserve_url, [104, 16, 132, 229]),
    ];
    std::thread::scope(|scope| {
        for (url, ip) in sites {
            let app = &app;
            scope.spawn(move || {
                let host = url.split('/').nth(2).unwrap_or_default();
                let Some(query) = Query::new(host, Ipv4Addr::from(ip)) else {
                    panic!("{url}")
                };
                for (name, config) in variants() {
                    let source = Secret::new(config);
                    let hits = match routing::check_now(&Paths::workspace(), app, &source, &query) {
                        Ok(hits) => hits,
                        Err(e) => panic!("{name} {host}: {e:?}"),
                    };
                    assert_eq!(hits[0].exit, Exit::Vpn, "{name} {host}");
                }
            });
        }
    });
}

/// `geoip:ru` нет в базах RoscomVPN: заменяется на `geoip:direct`. Правило с незнакомой
/// категорией убирается, и подписка с ней всё равно работает.
#[test]
fn unknown_categories_do_not_break_routing() {
    let source = json!({
        "inbounds": [{ "tag": "socks", "sniffing": { "enabled": true, "destOverride": ["http", "tls", "quic"] } }],
        "outbounds": [
            { "tag": "proxy", "protocol": "shadowsocks", "settings": {
                "address": "server.example", "port": 443, "method": "aes-256-gcm", "password": "x" } },
            { "tag": "direct", "protocol": "freedom" },
            { "tag": "block", "protocol": "blackhole" }
        ],
        "routing": { "domainStrategy": "IPIfNonMatch", "rules": [
            { "domain": ["geosite:no-such-category"], "outboundTag": "block" },
            { "domain": ["domain:github.com"], "outboundTag": "block" },
            { "ip": ["geoip:ru"], "outboundTag": "direct" }
        ] }
    });
    let source = Secret::new(source);
    for (host, ip, exit, rule) in [
        ("github.com", [74, 161, 79, 192], Exit::Block, Some(2)),
        ("yandex.ru", [5, 255, 255, 77], Exit::Direct, Some(3)),
        ("instagram.com", [57, 144, 34, 34], Exit::Vpn, None),
    ] {
        let Some(query) = Query::new(host, Ipv4Addr::from(ip)) else {
            panic!("{host}")
        };
        let hits = match routing::check_now(&Paths::workspace(), &app(), &source, &query) {
            Ok(hits) => hits,
            Err(e) => panic!("{host}: {e:?}"),
        };
        assert_eq!((hits[0].exit, hits[0].rule), (exit, rule), "{host}");
    }
}
