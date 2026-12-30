//! Какие сайты идут через VPN: выбор человека на экране «Сайты» (`docs/core.md`, «Сайты»).
//!
//! Действует для тех соединений, которые живут по правилам главного сервера. Приложение, которое
//! человек пустил мимо VPN или через свою локацию, сюда не попадает: выбор приложения сильнее.
//!
//! Сайт узнаётся по имени. Если имени в соединении нет, работают сети сервиса (звонки Telegram),
//! а если не помогли и они — обычный путь этого режима: «Все, кроме выбранных» — правила владельца,
//! «Только выбранные» — напрямую.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::apps::{Mode, Split};
use crate::ipc::valid_server_id;
use crate::places::{Exit, Place};
use crate::prepare::{TUN_TAG, WINDOWS_TUN_DNS};
use crate::services;
use crate::split::{DIRECT_TAG, tally};

/// Столько своих сайтов в списке не бывает: длиннее — файл испорчен.
const MAX_SITES: usize = 2_000;

/// Метка запросов DNS об именах сайтов, которые идут мимо VPN.
pub const DNS_PAST_TAG: &str = "abs-dns-past";

/// Настройка целиком: то же, что `Sites` в `src/vpn/types.ts`. Сайт — id сервиса (`youtube`)
/// или свой домен (`example.com`): в домене всегда есть точка, в id сервиса её нет.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Sites {
    pub mode: Mode,
    /// Отмеченные в режиме «Все, кроме выбранных».
    pub except: BTreeSet<String>,
    /// Отмеченные в режиме «Только выбранные».
    pub only: BTreeSet<String>,
    /// Своя локация сайта: id сервера. Общая для обоих режимов.
    pub places: BTreeMap<String, String>,
}

/// Выбор для туннеля: режим и список только этого режима.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Picks {
    pub mode: Mode,
    pub sites: BTreeSet<String>,
    pub places: BTreeMap<String, String>,
}

/// Домен в том виде, в каком его пишет приложение: латиница или punycode, без схемы и пути.
pub fn valid_domain(text: &str) -> bool {
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    };
    let end = text.rsplit('.').next().unwrap_or_default();
    text.len() <= 253
        && text.contains('.')
        && text.split('.').all(label)
        // Не адрес: у домена верхнего уровня есть буквы.
        && end.bytes().any(|b| b.is_ascii_lowercase())
}

/// Домен из того, что ввёл человек: можно вставить ссылку целиком, можно по-русски.
pub fn domain_of(input: &str) -> Option<String> {
    let text = input.trim();
    let text = text.split_once("://").map_or(text, |(_, rest)| rest);
    let host = text.split(['/', '?', '#', ':']).next()?;
    let host = host.trim_start_matches("*.").trim_matches('.');
    let host = match url::Host::parse(host).ok()? {
        url::Host::Domain(host) => host,
        url::Host::Ipv4(_) | url::Host::Ipv6(_) => return None,
    };
    let short = host.strip_prefix("www.").filter(|h| h.contains('.'));
    let host = short.unwrap_or(&host).to_string();
    valid_domain(&host).then_some(host)
}

fn valid(id: &str) -> bool {
    if id.contains('.') {
        valid_domain(id)
    } else {
        services::all().contains_key(id)
    }
}

impl Sites {
    /// Список нынешнего режима.
    pub fn chosen(&self) -> &BTreeSet<String> {
        match self.mode {
            Mode::Except => &self.except,
            Mode::Only => &self.only,
        }
    }

    /// Убирает то, чего нет среди сервисов и что не похоже на домен.
    #[must_use]
    pub fn clean(self) -> Self {
        let clean = |list: BTreeSet<String>| -> BTreeSet<String> {
            list.into_iter()
                .filter(|id| valid(id))
                .take(MAX_SITES)
                .collect()
        };
        let (except, only) = (clean(self.except), clean(self.only));
        let mut places = self.places;
        places.retain(|id, server| {
            (except.contains(id) || only.contains(id)) && valid_server_id(server)
        });
        Self {
            mode: self.mode,
            except,
            only,
            places,
        }
    }

    /// Ничего не отмечено — режим ни на что не влияет, и выбор одинаковый.
    pub fn picks(&self) -> Picks {
        let sites = self.chosen().clone();
        if sites.is_empty() {
            return Picks::default();
        }
        let mut places = self.places.clone();
        places.retain(|id, _| sites.contains(id));
        Picks {
            mode: self.mode,
            sites,
            places,
        }
    }
}

impl Picks {
    /// Служба Windows проверяет выбор сама: в канал может написать любая программа.
    pub fn is_valid(&self) -> bool {
        self.sites.len() <= MAX_SITES
            && self.sites.iter().all(|id| valid(id))
            && self
                .places
                .iter()
                .all(|(id, server)| self.sites.contains(id) && valid_server_id(server))
    }

    /// Куда идёт отмеченный сайт.
    fn goal(&self, id: &str) -> Goal {
        match (self.places.get(id), self.mode) {
            (Some(server), _) => Goal::Place(server.clone()),
            (None, Mode::Except) => Goal::Past,
            (None, Mode::Only) => Goal::Vpn,
        }
    }
}

/// Куда отправить то, что отметил человек.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Goal {
    /// Мимо VPN.
    Past,
    /// Как всё, что идёт через VPN.
    Vpn,
    /// Через эту локацию.
    Place(String),
}

/// Раскладывает вложенные друг в друга вещи (поддомены, папки) по слоям: чем точнее указано, тем
/// раньше правило. Ядро берёт первое подходящее, и «Gemini через Польшу» должно стоять раньше
/// «Google без VPN». Внутри слоя порядок не важен: там нет вложенных с разной дорогой.
///
/// `parents` — всё, что может содержать эту вещь, от ближнего к дальнему.
pub fn layers(
    items: &BTreeMap<String, Goal>,
    parents: fn(&str) -> Vec<&str>,
) -> Vec<(Goal, Vec<String>)> {
    let mut found: BTreeMap<(usize, &Goal), Vec<String>> = BTreeMap::new();
    for (item, goal) in items {
        let (mut layer, mut last) = (0, goal);
        for parent in parents(item).into_iter().filter_map(|p| items.get(p)) {
            layer += usize::from(parent != last);
            last = parent;
        }
        found.entry((layer, goal)).or_default().push(item.clone());
    }
    let list = found.into_iter().rev();
    list.map(|((_, goal), items)| (goal.clone(), items))
        .collect()
}

/// Домены, внутри которых лежит этот. Шаблоны (`~`, `*`) ни во что не вложены.
fn parents(site: &str) -> Vec<&str> {
    if site.starts_with(['~', '*']) {
        return Vec::new();
    }
    let host = site.strip_prefix('=').unwrap_or(site);
    let inside = host.match_indices('.').map(|(dot, _)| &host[dot + 1..]);
    let itself = site.starts_with('=').then_some(host);
    itself.into_iter().chain(inside).collect()
}

/// Имена, за которыми может прятаться любой сайт. В «Только выбранных» они идут через VPN: иначе
/// выбранный сайт пошёл бы напрямую.
const VEILS: [&str; 2] = [
    // Так называет себя сайт на Cloudflare, когда браузер прячет его имя (ECH).
    "cloudflare-ech.com",
    // Свой шифрованный DNS Chrome и Edge. Они включают его сами, когда у адаптера DNS 1.1.1.1, а
    // у нашего он такой.
    "chrome.cloudflare-dns.com",
];

/// Куда идёт каждый домен. Отмеченное точнее — важнее, свой домен важнее сервиса. `hosts` — сайты
/// самого приложения (`Roads::hosts`), их дорога от выбора не зависит.
fn goals(picks: &Picks, hosts: &[String]) -> BTreeMap<String, Goal> {
    let rest = match picks.mode {
        Mode::Except => Goal::Vpn,
        Mode::Only => Goal::Past,
    };
    let (own, chosen): (Vec<&String>, Vec<&String>) =
        picks.sites.iter().partition(|id| id.contains('.'));
    let mut goals = BTreeMap::new();
    for id in &own {
        goals.insert((*id).clone(), picks.goal(id));
    }
    let services = services::all();
    for id in &chosen {
        let Some(service) = services.get(*id) else {
            continue;
        };
        for site in &service.sites {
            goals
                .entry((*site).to_string())
                .or_insert_with(|| picks.goal(id));
        }
    }
    // Неотмеченный сервис внутри отмеченного (Gemini на поддомене Google) идёт, как всё
    // остальное: человек видит его отдельной строкой без отметки.
    let mut others = Vec::new();
    for (id, service) in services {
        if picks.sites.contains(id) {
            continue;
        }
        let near = chosen
            .iter()
            .filter_map(|chosen| services.get(*chosen))
            .any(|chosen| chosen.neighbours.contains(id));
        for site in &service.sites {
            let inside = || {
                let parent = parents(site).into_iter().find(|p| goals.contains_key(*p));
                parent.is_some_and(|p| !own.iter().any(|own| *own == p))
            };
            if near || inside() {
                others.push(*site);
            }
        }
    }
    for site in others {
        goals
            .entry(site.to_string())
            .or_insert_with(|| rest.clone());
    }
    let veils = VEILS.iter().filter(|_| picks.mode == Mode::Only);
    let hosts = hosts.iter().map(String::as_str).chain(veils.copied());
    goals.extend(hosts.map(|host| (format!("={host}"), Goal::Vpn)));
    goals
}

/// Условие в том виде, в каком его читает ядро.
fn condition(site: &str) -> String {
    let kinds = [('=', "full"), ('~', "regexp"), ('*', "keyword")];
    kinds
        .iter()
        .find_map(|(mark, kind)| site.strip_prefix(*mark).map(|s| format!("{kind}:{s}")))
        .unwrap_or_else(|| format!("domain:{site}"))
}

/// Имена сайтов спрашиваем там же, где идут сами сайты: без VPN — напрямую, у того сервера, которому
/// владелец доверил российские имена; через VPN — у остальных, через VPN, и больше нигде.
///
/// Так сайт без VPN открывается, даже когда сервер VPN молчит, а имена сайтов, которые человек
/// пустил через VPN, не видит никто снаружи. Ответ — нужно ли правило для прямых запросов.
fn ask(dns: &mut Value, layers: &[(Goal, Vec<String>)], mode: Mode) -> bool {
    let Some(Value::Array(servers)) = dns.get_mut("servers") else {
        return false;
    };
    let limited = |s: &&Value| s["domains"].as_array().is_some_and(|d| !d.is_empty());
    let straight = servers
        .iter()
        .find(|s| limited(s) && s["skipFallback"] == true)
        .cloned();
    let object = |server: &Value| match server {
        Value::String(address) => json!({ "address": address }),
        other => other.clone(),
    };
    let through: Vec<Value> = servers.iter().filter(|s| !limited(s)).map(object).collect();
    let mut added = Vec::new();
    let past = |domains: Option<Vec<String>>| {
        let Some(mut server) = straight.clone() else {
            return Vec::new();
        };
        server["tag"] = json!(DNS_PAST_TAG);
        match domains {
            Some(domains) => server["domains"] = json!(domains),
            None => {
                server["skipFallback"] = json!(false);
                if let Some(map) = server.as_object_mut() {
                    map.remove("domains");
                }
            }
        }
        vec![server]
    };
    for (goal, sites) in layers {
        let domains: Vec<String> = sites.iter().map(|site| condition(site)).collect();
        if *goal == Goal::Past {
            added.extend(past(Some(domains)));
            continue;
        }
        for (index, server) in through.iter().enumerate() {
            let mut server = server.clone();
            server["domains"] = json!(domains);
            server["skipFallback"] = json!(true);
            if index + 1 == through.len() {
                server["finalQuery"] = json!(true);
            }
            added.push(server);
        }
    }
    if mode == Mode::Only {
        // Остальные имена — как без VPN. Не ответил прямой сервер — спросим через VPN.
        added.extend(past(None));
    }
    let straight = added.iter().any(|s| s["tag"] == DNS_PAST_TAG);
    added.append(servers);
    *servers = added;
    straight
}

/// Что нужно правилам о конфиге, в который они встают.
pub struct Roads<'a> {
    /// Выход главного сервера.
    pub main: &'a Exit,
    /// Добавленные локации по id сервера.
    pub places: &'a BTreeMap<String, Place>,
    /// Сайты самого приложения: проверка связи и подписка. Всегда через VPN, иначе «Защищено»
    /// зависело бы от того, что человек отметил.
    pub hosts: &'a [String],
}

/// Правила для выбранных сайтов.
pub struct Rules {
    /// Стоят раньше блокировок владельца.
    pub first: Vec<Value>,
    /// Стоят после блокировок владельца и раньше его списков.
    pub rules: Vec<Value>,
}

/// Добавляет в готовый конфиг DNS для выбранных сайтов и отдаёт правила. Правила действуют только
/// на вход `abs-tun`: запросы самого DNS живут по прежним. `None` — ничего не выбрано.
pub fn apply(config: &mut Value, picks: &Picks, roads: &Roads) -> Option<(Rules, Split)> {
    if picks.sites.is_empty() {
        return None;
    }
    let rule = |condition: Value, exit: &Exit| {
        let mut rule = json!({ "type": "field", "inboundTag": [TUN_TAG] });
        if let (Some(rule), Value::Object(condition)) = (rule.as_object_mut(), condition) {
            rule.extend(condition);
            rule.insert(exit.kind.into(), json!(exit.tag));
        }
        rule
    };
    let past = Exit {
        kind: "outboundTag",
        tag: DIRECT_TAG.into(),
    };
    let exit = |goal: &Goal| match goal {
        Goal::Past => &past,
        Goal::Vpn => roads.main,
        // Локации больше нет в подписке — сайт идёт через главный сервер, а не мимо VPN.
        Goal::Place(server) => roads.places.get(server).map_or(roads.main, |p| &p.exit),
    };

    let layers = layers(&goals(picks, roads.hosts), parents);
    let mut first = Vec::new();
    let mut rules = Vec::new();
    if picks.mode == Mode::Only {
        // Windows умеет сама шифровать DNS на известных адресах (порт 443). В таком запросе
        // бывают имена выбранных сайтов.
        rules.push(rule(json!({ "ip": [WINDOWS_TUN_DNS] }), roads.main));
        // Торренты владелец закрывает, чтобы их не качали через его серверы. Здесь они и так
        // идут мимо.
        first.push(rule(json!({ "protocol": ["bittorrent"] }), &past));
    }
    for (goal, sites) in &layers {
        let sites: Vec<String> = sites.iter().map(|site| condition(site)).collect();
        rules.push(rule(json!({ "domain": sites }), exit(goal)));
    }
    let services = services::all();
    for id in &picks.sites {
        if let Some(service) = services.get(id).filter(|s| !s.ips.is_empty()) {
            rules.push(rule(json!({ "ip": service.ips }), exit(&picks.goal(id))));
        }
    }
    if picks.mode == Mode::Only {
        rules.push(rule(json!({ "network": "tcp,udp" }), &past));
    }
    if ask(&mut config["dns"], &layers, picks.mode) {
        first.push(json!({ "type": "field", "inboundTag": [DNS_PAST_TAG],
            "outboundTag": DIRECT_TAG }));
    }
    let sites = picks.sites.iter().map(|id| picks.places.get(id));
    let split = tally(picks.mode, sites, roads.places);
    Some((Rules { first, rules }, split))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Имя сайта спрятано: в «Только выбранных» это мог быть выбранный сайт, и мимо VPN он не идёт.
    #[test]
    fn a_hidden_name_stays_in_the_vpn() {
        for veil in VEILS {
            let only = picks(Mode::Only, &["ozon"], &[]);
            assert_eq!(way(&only, veil), Some(Goal::Vpn), "{veil}");
            // Во «Все, кроме» ничего не отмеченное и так идёт через VPN.
            let except = picks(Mode::Except, &["ozon"], &[]);
            assert_eq!(way(&except, veil), None, "{veil}");
        }
    }

    fn picks(mode: Mode, sites: &[&str], places: &[(&str, &str)]) -> Picks {
        let own = |(a, b): &(&str, &str)| (a.to_string(), b.to_string());
        Picks {
            mode,
            sites: sites.iter().map(ToString::to_string).collect(),
            places: places.iter().map(own).collect(),
        }
    }

    /// Куда попадёт сайт: первый слой, в котором он есть, как в ядре. `None` — ни в какой.
    fn way(picks: &Picks, site: &str) -> Option<Goal> {
        let hosts = ["www.gstatic.com".to_string()];
        let layers = layers(&goals(picks, &hosts), parents);
        let hit = |rule: &String| match rule.strip_prefix('=') {
            Some(full) => full == site,
            None if rule.starts_with(['~', '*']) => false,
            None => site == rule || site.ends_with(&format!(".{rule}")),
        };
        let mut found = layers
            .into_iter()
            .filter(|(_, rules)| rules.iter().any(hit));
        found.next().map(|(goal, _)| goal)
    }

    fn place(id: &str) -> Option<Goal> {
        Some(Goal::Place(id.into()))
    }

    #[test]
    fn a_link_becomes_a_domain() {
        for (input, expected) in [
            ("example.com", Some("example.com")),
            (" https://WWW.Example.com/path?q=1#x ", Some("example.com")),
            ("example.com:8443", Some("example.com")),
            ("*.example.com", Some("example.com")),
            (".example.com.", Some("example.com")),
            ("m.example.co.uk", Some("m.example.co.uk")),
            ("пример.рф", Some("xn--e1afmkfd.xn--p1ai")),
            ("https://пример.рф/страница", Some("xn--e1afmkfd.xn--p1ai")),
            ("www.ru", Some("www.ru")),
            ("example", None),
            ("", None),
            ("https://", None),
            ("1.1.1.1", None),
            ("[::1]", None),
            ("два слова.рф", None),
            ("a..b", None),
            ("geosite:google", None),
            ("user@example.com", None),
        ] {
            assert_eq!(domain_of(input).as_deref(), expected, "{input}");
        }
    }

    #[test]
    fn odd_sites_never_reach_the_tunnel() {
        let sites = Sites {
            except: [
                "youtube",
                "example.com",
                "geosite:ru",
                "nothing",
                "a b.com",
                "1.2.3.4",
            ]
            .map(String::from)
            .into(),
            places: [("youtube", "s1"), ("example.com", "s2"), ("gone.com", "s3")]
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .into(),
            ..Sites::default()
        }
        .clean();
        let left: Vec<&str> = sites.except.iter().map(String::as_str).collect();
        assert_eq!(left, ["example.com", "youtube"]);
        assert_eq!(sites.places.len(), 2);
        assert!(sites.picks().is_valid());

        assert!(!picks(Mode::Except, &["regexp:.*"], &[]).is_valid());
        assert!(!picks(Mode::Except, &["nothing"], &[]).is_valid());
        // Локация есть, а самого сайта в списке нет, или вместо id сервера — что-то другое.
        assert!(!picks(Mode::Except, &["youtube"], &[("discord", "s1")]).is_valid());
        assert!(!picks(Mode::Except, &["youtube"], &[("youtube", "a b")]).is_valid());
    }

    #[test]
    fn a_mode_takes_only_its_own_list() {
        let mut sites = Sites {
            except: ["ozon".to_string()].into(),
            only: ["youtube".to_string()].into(),
            places: [("youtube".to_string(), "s1".to_string())].into(),
            ..Sites::default()
        };
        assert_eq!(sites.picks(), picks(Mode::Except, &["ozon"], &[]));
        sites.mode = Mode::Only;
        assert_eq!(
            sites.picks(),
            picks(Mode::Only, &["youtube"], &[("youtube", "s1")])
        );
    }

    /// Отмеченное точнее важнее, а неотмеченный сервис внутри отмеченного идёт, как всё остальное.
    #[test]
    fn the_closest_choice_wins() {
        let google = picks(Mode::Except, &["google", "gemini"], &[("gemini", "pl")]);
        assert_eq!(way(&google, "mail.google.com"), Some(Goal::Past));
        assert_eq!(way(&google, "gemini.google.com"), place("pl"));
        // YouTube — отдельная строка, и человек её не отмечал.
        assert_ne!(way(&google, "www.youtube.com"), Some(Goal::Past));

        let google = picks(Mode::Except, &["google"], &[]);
        assert_eq!(way(&google, "gemini.google.com"), Some(Goal::Vpn));
        let google = picks(Mode::Only, &["google"], &[]);
        assert_eq!(way(&google, "gemini.google.com"), Some(Goal::Past));
        assert_eq!(way(&google, "google.com"), Some(Goal::Vpn));
        assert_eq!(way(&google, "example.com"), None);
    }

    #[test]
    fn an_own_site_is_stronger_than_a_service() {
        let mixed = picks(
            Mode::Except,
            &["google", "mail.google.com", "google.ru"],
            &[("mail.google.com", "de"), ("google.ru", "pl")],
        );
        assert_eq!(way(&mixed, "mail.google.com"), place("de"));
        assert_eq!(way(&mixed, "a.mail.google.com"), place("de"));
        assert_eq!(way(&mixed, "www.google.ru"), place("pl"));
        assert_eq!(way(&mixed, "www.google.com"), Some(Goal::Past));
        // Свой домен шире сервиса: отмечен весь Google целиком, со всем, что в нём есть.
        let whole = picks(Mode::Except, &["google.com"], &[]);
        assert_eq!(way(&whole, "gemini.google.com"), Some(Goal::Past));
    }

    /// Проверка связи идёт через VPN, даже если Google отмечен «Без VPN» и записан как свой сайт.
    #[test]
    fn our_own_checks_stay_inside() {
        for sites in [&["google"][..], &["gstatic.com"], &["www.gstatic.com"]] {
            let past = picks(Mode::Except, sites, &[]);
            assert_eq!(way(&past, "www.gstatic.com"), Some(Goal::Vpn), "{sites:?}");
        }
        assert_eq!(
            way(&picks(Mode::Only, &["ozon"], &[]), "www.gstatic.com"),
            Some(Goal::Vpn)
        );
    }

    #[test]
    fn nested_layers_keep_their_order() {
        let items: BTreeMap<String, Goal> = [
            ("a.b.c.com", Goal::Past),
            ("b.c.com", Goal::Vpn),
            ("c.com", Goal::Past),
            ("x.c.com", Goal::Past),
            ("d.com", Goal::Vpn),
        ]
        .map(|(site, goal)| (site.to_string(), goal))
        .into();
        let list = layers(&items, parents);
        let at = |site: &str| list.iter().position(|(_, l)| l.iter().any(|s| s == site));
        assert!(at("a.b.c.com") < at("b.c.com") && at("b.c.com") < at("c.com"));
        // Лишних правил нет: одинаковое собирается вместе.
        assert_eq!(at("x.c.com"), at("c.com"));
        assert_eq!(list.len(), 4);
    }

    fn dns() -> Value {
        json!({ "servers": [
            { "address": "https://77.88.8.8/dns-query", "domains": ["domain:ru"],
                "skipFallback": true, "timeoutMs": 1500 },
            "https://1.1.1.1/dns-query",
            "https://8.8.8.8/dns-query"
        ], "enableParallelQuery": true })
    }

    /// Имя сайта спрашивают там же, куда идёт сам сайт.
    #[test]
    fn names_are_asked_on_the_same_road() {
        let mut section = dns();
        let layers = [
            (Goal::Past, vec!["ozon.ru".to_string()]),
            (Goal::Vpn, vec!["=a.com".to_string()]),
        ];
        assert!(ask(&mut section, &layers, Mode::Except));
        assert_eq!(
            section["servers"],
            json!([
                { "tag": DNS_PAST_TAG, "address": "https://77.88.8.8/dns-query",
                    "domains": ["domain:ozon.ru"], "skipFallback": true, "timeoutMs": 1500 },
                { "address": "https://1.1.1.1/dns-query", "domains": ["full:a.com"],
                    "skipFallback": true },
                { "address": "https://8.8.8.8/dns-query", "domains": ["full:a.com"],
                    "skipFallback": true, "finalQuery": true },
                { "address": "https://77.88.8.8/dns-query", "domains": ["domain:ru"],
                    "skipFallback": true, "timeoutMs": 1500 },
                "https://1.1.1.1/dns-query",
                "https://8.8.8.8/dns-query"
            ])
        );

        let mut section = dns();
        assert!(ask(&mut section, &layers[1..], Mode::Only));
        // Невыбранное — прямой сервер первым.
        assert_eq!(
            section["servers"][2],
            json!({ "tag": DNS_PAST_TAG, "address": "https://77.88.8.8/dns-query",
                "skipFallback": false, "timeoutMs": 1500 })
        );

        // Прямого сервера владелец не задал: все имена по-прежнему через VPN.
        let mut section = json!({ "servers": ["https://1.1.1.1/dns-query"] });
        assert!(!ask(&mut section, &layers, Mode::Except));
        assert!(!section.to_string().contains(DNS_PAST_TAG));
    }
}
