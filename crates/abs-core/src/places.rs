//! Отдельные локации: выбранное приложение или сайт идёт не через главный сервер, а через свой
//! (`docs/core.md`, «Свои локации»).
//!
//! Ядро одно, поэтому серверы такой локации добавляются в конфиг главного сервера. Её элемент
//! подписки готовится точно так же, как если бы человек выбрал его на главной, а потом все метки
//! в нём получают свою приставку: балансеры, запасные серверы и проверка живых остаются такими,
//! какими их задал владелец, и не пересекаются с главными. Правила для сайтов тоже его:
//! они действуют только для соединений с меткой входа этой локации.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::prepare::{ANDROID_BLOCK_TAG, DNS_LOOP_TAG, DNS_MODULE_TAG, DNS_OUTBOUND_TAG, TUN_TAG};
use crate::split::SplitError;
use crate::subscription::is_proxy;

/// Больше локаций сразу не бывает: каждая — ещё один набор серверов, которые ядро проверяет.
pub const MAX_PLACES: usize = 8;

/// С этого начинаются все наши метки. Метки панели так не называются.
pub const OUR_TAGS: &str = "abs-";
/// Вход «как на главной»: правила владельца без выбора сайтов.
pub const OWN_ENTRY: &str = "abs-own";

/// Куда отправить соединение: выход или балансер.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exit {
    /// `outboundTag` или `balancerTag`.
    pub kind: &'static str,
    pub tag: String,
}

/// Локация внутри общего конфига.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// Метка loopback: соединение приложения попадает в правила этой локации.
    pub entry: String,
    /// Её серверы напрямую: для сайтов, правила им уже не нужны.
    pub exit: Exit,
}

/// Метка первого выхода, если владелец его не назвал.
const MAIN_TAG: &str = "abs-main";

/// Где в этом конфиге VPN: куда ведёт последнее правило на весь трафик, а если такого нет — первый
/// выход, ядро само отправляет туда всё, что не подошло правилам. Ведёт не к серверу — `None`:
/// элемент подписки без серверов выпустил бы трафик напрямую.
pub fn exit(config: &mut Value) -> Option<Exit> {
    if let Some(exit) = last_exit(config) {
        return leads_to_server(config, &exit).then_some(exit);
    }
    let first = config["outbounds"].as_array_mut()?.first_mut()?;
    if !is_proxy(first) {
        return None;
    }
    if first["tag"].as_str().is_none_or(str::is_empty) {
        first["tag"] = json!(MAIN_TAG);
    }
    Some(Exit {
        kind: "outboundTag",
        tag: first["tag"].as_str()?.to_string(),
    })
}

fn last_exit(config: &Value) -> Option<Exit> {
    let last = config["routing"]["rules"].as_array()?.last()?;
    if last["network"] != "tcp,udp" || !last["domain"].is_null() || !last["ip"].is_null() {
        return None;
    }
    ["balancerTag", "outboundTag"].into_iter().find_map(|kind| {
        let tag = last[kind].as_str().filter(|tag| !tag.is_empty())?;
        Some(Exit {
            kind,
            tag: tag.to_string(),
        })
    })
}

fn leads_to_server(config: &Value, exit: &Exit) -> bool {
    let outbounds = config["outbounds"].as_array().into_iter().flatten();
    let mut servers = outbounds
        .filter(|o| is_proxy(o))
        .filter_map(|o| o["tag"].as_str());
    if exit.kind == "outboundTag" {
        return servers.any(|tag| tag == exit.tag);
    }
    let balancers = config["routing"]["balancers"].as_array();
    let balancer = balancers
        .into_iter()
        .flatten()
        .find(|b| b["tag"] == exit.tag);
    let starts = balancer.map_or_else(Vec::new, |b| list(&b["selector"]));
    servers.any(|tag| starts.iter().any(|start| tag.starts_with(start)))
}

/// Список в конфиге: массив или одна строка через запятую, ядро понимает оба вида.
fn list(value: &Value) -> Vec<&str> {
    match value {
        Value::String(line) => line.split(',').map(str::trim).collect(),
        Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

/// Не пересекается ли подписка с нашими метками. Серверы владелец выбирает по началу метки, и туда
/// попали бы наши выходы. А запросы DNS с нашей меткой пошли бы по нашим правилам, хоть и напрямую.
pub fn takes_ours(config: &Value) -> bool {
    let dns = config["dns"]["tag"].as_str().unwrap_or_default();
    if dns.starts_with(OUR_TAGS) && dns != DNS_MODULE_TAG {
        return true;
    }
    let balancers = config["routing"]["balancers"].as_array();
    let selectors = balancers
        .into_iter()
        .flatten()
        .map(|b| &b["selector"])
        .chain(OBSERVERS.map(|o| &config[o]["subjectSelector"]));
    selectors
        .flat_map(list)
        .any(|start| OUR_TAGS.starts_with(start) || start.starts_with(OUR_TAGS))
}

const OBSERVERS: [&str; 2] = ["observatory", "burstObservatory"];

/// Приставка к метке в поле `key`, если она там есть.
fn rename(value: &mut Value, key: &str, prefix: &str) {
    if let Some(Value::String(tag)) = value.get_mut(key)
        && !tag.is_empty()
    {
        tag.insert_str(0, prefix);
    }
}

/// Метки других выходов внутри одного: цепочки серверов, в том числе на загрузку (`downloadSettings`).
fn rename_links(value: &mut Value, prefix: &str) {
    match value {
        Value::Object(map) => {
            if let Some(proxy) = map.get_mut("proxySettings") {
                rename(proxy, "tag", prefix);
            }
            for (key, value) in map.iter_mut() {
                match (key.as_str(), value) {
                    ("dialerProxy", Value::String(tag)) if !tag.is_empty() => {
                        tag.insert_str(0, prefix);
                    }
                    (_, value) => rename_links(value, prefix),
                }
            }
        }
        Value::Array(list) => list.iter_mut().for_each(|v| rename_links(v, prefix)),
        _ => {}
    }
}

fn rename_selector(value: &mut Value, key: &str, prefix: &str) {
    if let Some(selector) = value.get_mut(key) {
        let renamed = list(selector);
        let renamed: Vec<String> = renamed.iter().map(|s| format!("{prefix}{s}")).collect();
        *selector = json!(renamed);
    }
}

fn rename_balancer(balancer: &mut Value, prefix: &str) {
    rename(balancer, "tag", prefix);
    rename(balancer, "fallbackTag", prefix);
    rename_selector(balancer, "selector", prefix);
    // Цены серверов ищутся по части метки, поэтому приставка им не мешает. Кроме одного случая:
    // регулярное выражение, которое ждёт начало метки.
    let costs = balancer.pointer_mut("/strategy/settings/costs");
    for cost in costs.and_then(Value::as_array_mut).into_iter().flatten() {
        if cost["regexp"] == true
            && let Some(rest) = cost["match"].as_str().and_then(|m| m.strip_prefix('^'))
        {
            cost["match"] = json!(format!("^{prefix}{rest}"));
        }
    }
}

/// Правило локации: только для соединений с её меткой. `None` — правило было про другое.
fn own_rule(mut rule: Value, prefix: &str, entry: &str) -> Option<Value> {
    let service = [DNS_OUTBOUND_TAG, ANDROID_BLOCK_TAG];
    if service.iter().any(|tag| rule["outboundTag"] == *tag) {
        return None;
    }
    if rule["inboundTag"].is_array() && !list(&rule["inboundTag"]).contains(&TUN_TAG) {
        return None;
    }
    rename(&mut rule, "outboundTag", prefix);
    rename(&mut rule, "balancerTag", prefix);
    let map = rule.as_object_mut()?;
    map.insert("inboundTag".into(), json!([entry]));
    map.remove("ruleTag");
    Some(rule)
}

/// Добавляет в конфиг локации: выходы — после главных (первый в списке ядро берёт, когда ни одно
/// правило не подошло), правила — в `rules`, их место выбирает `split`.
///
/// `places` — подготовленные конфиги по id сервера. Локации, у которой не нашлось выхода, в ответе
/// нет: её приложения и сайты пойдут через главный сервер.
pub fn join(
    config: &mut Value,
    places: &BTreeMap<&str, &Value>,
    rules: &mut Vec<Value>,
) -> Result<BTreeMap<String, Place>, SplitError> {
    let mut joined = BTreeMap::new();
    for (number, (id, place)) in places.iter().take(MAX_PLACES).enumerate() {
        let mut place = (*place).clone();
        let Some(exit) = exit(&mut place) else {
            continue;
        };
        let prefix = format!("abs-p{number}-");
        let entry = format!("abs-place-{number}");

        let mut outbounds = Vec::new();
        for mut outbound in place["outbounds"].as_array().cloned().unwrap_or_default() {
            // DNS у всех общий, его отдаёт главный конфиг.
            if [DNS_OUTBOUND_TAG, DNS_LOOP_TAG, ANDROID_BLOCK_TAG]
                .iter()
                .any(|tag| outbound["tag"] == *tag)
            {
                continue;
            }
            rename(&mut outbound, "tag", &prefix);
            rename_links(&mut outbound, &prefix);
            outbounds.push(outbound);
        }
        outbounds.push(json!({ "tag": entry, "protocol": "loopback", "settings": {
            "inboundTag": entry, "sniffing": place["inbounds"][0]["sniffing"] } }));
        let Some(Value::Array(all)) = config.get_mut("outbounds") else {
            return Err(SplitError::Shape);
        };
        all.extend(outbounds);

        if let Value::Array(own) = place["routing"]["rules"].take() {
            rules.extend(own.into_iter().filter_map(|r| own_rule(r, &prefix, &entry)));
        }
        if let Value::Array(mut balancers) = place["routing"]["balancers"].take()
            && !balancers.is_empty()
        {
            balancers
                .iter_mut()
                .for_each(|b| rename_balancer(b, &prefix));
            match config["routing"]["balancers"].as_array_mut() {
                Some(all) => all.extend(balancers),
                None => config["routing"]["balancers"] = Value::Array(balancers),
            }
        }
        watch(config, &mut place, &prefix);
        let exit = Exit {
            tag: format!("{prefix}{}", exit.tag),
            ..exit
        };
        joined.insert((*id).to_string(), Place { entry, exit });
    }
    Ok(joined)
}

/// Проверка живых серверов в ядре одна на всех: серверы локации добавляются в ту, что уже есть.
/// Как часто и чем проверять, задаёт главный сервер.
fn watch(config: &mut Value, place: &mut Value, prefix: &str) {
    for kind in OBSERVERS {
        let mut observer = place[kind].take();
        if !observer.is_object() {
            continue;
        }
        rename_selector(&mut observer, "subjectSelector", prefix);
        let Some(present) = OBSERVERS.into_iter().find(|o| config[o].is_object()) else {
            config[kind] = observer;
            continue;
        };
        let mut all: Vec<Value> = list(&config[present]["subjectSelector"])
            .into_iter()
            .map(|s| json!(s))
            .collect();
        all.extend(
            observer["subjectSelector"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
        );
        config[present]["subjectSelector"] = Value::Array(all);
        // Простая проверка спрашивает серверы по одному и ждёт между ними: с новыми серверами
        // главные проверялись бы реже.
        if present == "observatory" {
            config[present]["enableConcurrency"] = json!(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn place(tag: &str) -> Value {
        json!({
            "inbounds": [{ "tag": TUN_TAG, "sniffing": { "enabled": true } }],
            "outbounds": [
                { "tag": tag, "protocol": "vless",
                    "streamSettings": { "sockopt": { "dialerProxy": "front" },
                        "xhttpSettings": { "extra": { "downloadSettings":
                            { "sockopt": { "dialerProxy": "front" } } } } } },
                { "tag": "front", "protocol": "freedom", "proxySettings": { "tag": "direct" } },
                { "tag": "direct", "protocol": "freedom" },
                { "tag": DNS_OUTBOUND_TAG, "protocol": "dns" },
            ],
            "observatory": { "subjectSelector": [tag] },
            "routing": {
                "balancers": [{ "tag": "auto", "selector": [tag], "fallbackTag": tag,
                    "strategy": { "type": "leastLoad", "settings": { "costs": [
                        { "regexp": true, "match": "^main", "value": 1 },
                        { "regexp": false, "match": "main", "value": 2 } ] } } }],
                "rules": [
                    { "type": "field", "inboundTag": [TUN_TAG], "port": "53", "outboundTag": DNS_OUTBOUND_TAG },
                    { "type": "field", "inboundTag": ["another"], "outboundTag": "direct" },
                    { "type": "field", "domain": ["domain:ru"], "outboundTag": "direct" },
                    { "type": "field", "inboundTag": [TUN_TAG, "abs-dns-out"], "network": "tcp,udp",
                        "balancerTag": "auto" }
                ]
            }
        })
    }

    #[test]
    fn a_place_brings_its_servers_and_rules() {
        let (mut config, other) = (place("main"), place("main"));
        let before = config.clone();
        let mut rules = Vec::new();
        let places: BTreeMap<&str, &Value> = [("pl", &other)].into();
        let Ok(joined) = join(&mut config, &places, &mut rules) else {
            panic!("не добавилась")
        };
        assert_eq!(
            joined.get("pl"),
            Some(&Place {
                entry: "abs-place-0".into(),
                exit: Exit {
                    kind: "balancerTag",
                    tag: "abs-p0-auto".into()
                }
            })
        );
        let new = config["outbounds"].as_array().cloned().unwrap_or_default();
        let tags: Vec<&str> = new.iter().filter_map(|o| o["tag"].as_str()).collect();
        assert_eq!(
            tags,
            [
                "main",
                "front",
                "direct",
                DNS_OUTBOUND_TAG,
                "abs-p0-main",
                "abs-p0-front",
                "abs-p0-direct",
                "abs-place-0"
            ]
        );
        // Свои цепочки ведут к своим же серверам.
        assert_eq!(
            new[4]["streamSettings"]["sockopt"]["dialerProxy"],
            "abs-p0-front"
        );
        let download = "/streamSettings/xhttpSettings/extra/downloadSettings/sockopt/dialerProxy";
        assert_eq!(new[4].pointer(download), Some(&json!("abs-p0-front")));
        assert_eq!(new[5]["proxySettings"]["tag"], "abs-p0-direct");
        // Балансер — тот же, что у владельца, только со своими серверами.
        assert_eq!(
            config["routing"]["balancers"][1],
            json!({ "tag": "abs-p0-auto", "selector": ["abs-p0-main"], "fallbackTag": "abs-p0-main",
                "strategy": { "type": "leastLoad", "settings": { "costs": [
                    { "regexp": true, "match": "^abs-p0-main", "value": 1 },
                    { "regexp": false, "match": "main", "value": 2 } ] } } })
        );
        assert_eq!(
            config["observatory"],
            json!({ "subjectSelector": ["main", "abs-p0-main"], "enableConcurrency": true })
        );
        // Правила действуют только на её соединения: ни DNS, ни чужих входов среди них нет.
        assert_eq!(
            rules,
            [
                json!({ "type": "field", "inboundTag": ["abs-place-0"], "domain": ["domain:ru"],
                    "outboundTag": "abs-p0-direct" }),
                json!({ "type": "field", "inboundTag": ["abs-place-0"], "network": "tcp,udp",
                    "balancerTag": "abs-p0-auto" })
            ]
        );
        // Главное не тронуто.
        assert_eq!(config["routing"]["rules"], before["routing"]["rules"]);
        assert_eq!(
            config["routing"]["balancers"][0],
            before["routing"]["balancers"][0]
        );
    }

    /// Владелец не написал правила на весь трафик: VPN — первый выход, и он получает метку.
    #[test]
    fn without_a_last_rule_the_first_outbound_is_the_vpn() {
        let mut plain =
            json!({ "outbounds": [{ "protocol": "vless" }, { "protocol": "freedom" }] });
        assert_eq!(exit(&mut plain).map(|e| e.tag), Some(MAIN_TAG.into()));
        assert_eq!(plain["outbounds"][0]["tag"], MAIN_TAG);
        let mut open = json!({ "outbounds": [{ "tag": "direct", "protocol": "freedom" }] });
        assert_eq!(exit(&mut open), None, "мимо VPN — это не локация");
    }

    /// Элемент подписки без единого сервера отправляет всё напрямую. Локацией он быть не может.
    #[test]
    fn a_place_without_servers_is_not_a_way_out() {
        let open = |to: Value| {
            let mut rule = json!({ "type": "field", "network": "tcp,udp" });
            if let (Some(rule), Value::Object(to)) = (rule.as_object_mut(), to) {
                rule.extend(to);
            }
            json!({
                "outbounds": [{ "tag": "direct", "protocol": "freedom" }],
                "routing": { "rules": [rule],
                    "balancers": [{ "tag": "auto", "selector": ["dir"] }] },
            })
        };
        for to in [
            json!({ "outboundTag": "direct" }),
            json!({ "outboundTag": "nothing" }),
            json!({ "balancerTag": "auto" }),
            json!({ "balancerTag": "nothing" }),
        ] {
            let mut place = open(to);
            assert_eq!(exit(&mut place), None, "{place}");
            let mut config = self::place("main");
            let before = config.clone();
            let joined = join(&mut config, &[("open", &place)].into(), &mut Vec::new());
            assert!(joined.is_ok_and(|j| j.is_empty()));
            assert_eq!(config, before);
        }
    }

    /// Метка DNS из подписки совпала с нашей: его запросы попали бы под наши правила.
    #[test]
    fn dns_with_our_tag_is_refused() {
        for (tag, taken) in [
            (json!("abs-tun"), true),
            (json!("abs-dns-past"), true),
            (json!(DNS_MODULE_TAG), false),
            (json!("panel"), false),
            (Value::Null, false),
        ] {
            assert_eq!(
                takes_ours(&json!({ "dns": { "tag": tag } })),
                taken,
                "{tag}"
            );
        }
    }

    /// Секция подписки или заглушка — не локация: её приложения пойдут через главный сервер.
    #[test]
    fn a_place_without_an_exit_is_left_out() {
        let mut config = place("main");
        let before = config.clone();
        let empty = json!({ "outbounds": [], "routing": { "rules": [] } });
        let places: BTreeMap<&str, &Value> = [("empty", &empty)].into();
        let mut rules = Vec::new();
        let joined = join(&mut config, &places, &mut rules);
        assert!(joined.is_ok_and(|j| j.is_empty()) && rules.is_empty());
        assert_eq!(config, before);
    }
}
