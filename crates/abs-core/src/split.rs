//! Windows: выбор программ (`apps`) становится правилами ядра. `docs/core.md`, «Приложения».
//!
//! Работает поверх готового конфига (`prepare`), правил владельца для сайтов не касается:
//!
//! ```text
//! вход abs-tun ─┬ DNS ────────────────→ abs-spare → служба ─┬ VPN работает: обратно к нам,
//!               │                                          │   на `SPARE_DNS`
//!               │                                          └ VPN молчит: напрямую, шифрованно
//!               ├ DNS на `SPARE_DNS` ──→ раздел dns из подписки, как и без выбора
//!               ├ программа без VPN ──→ abs-direct, прямо в настоящую сеть
//!               └ остальное ──────────→ abs-apps → правила владельца
//! ```
//!
//! Два адреса DNS у адаптера не годятся: Windows спрашивает оба с одного порта, а ядро выбирает
//! дорогу по первому пакету с этого порта. Поэтому запасной DNS решает не Windows, а служба.
//!
//! Программу по соединению узнаёт само ядро (условие `process`). Не узнало — соединение идёт
//! через VPN: ошибка никогда не выпускает трафик наружу.

use serde_json::{Value, json};

use crate::Secret;
use crate::apps::{Choice, Mode, Split, valid_program};
use crate::prepare::{DNS_OUTBOUND_TAG, TUN_TAG, WINDOWS_TUN_DNS};

/// Прямой выход для программ без VPN.
pub const DIRECT_TAG: &str = "abs-direct";
/// Loopback: с этой меткой соединение программы, которая идёт через VPN, попадает
/// в правила владельца. Отрицания в условии `process` нет, иначе он был бы не нужен.
pub const ENTRY_TAG: &str = "abs-apps";
/// Все запросы DNS: их принимает служба.
pub const SPARE_TAG: &str = "abs-spare";
/// Соединение с ней.
pub const SPARE_LINK_TAG: &str = "abs-spare-link";

/// Выдуманный адрес, по которому служба через наш адаптер спрашивает раздел `dns` из подписки.
/// Он же — единственное место, куда ведёт её вход.
pub const SPARE_DNS: &str = "172.19.0.2";
/// Имя для входа в службу.
pub const SPARE_USER: &str = "abs";

/// Где служба ждёт запросы DNS: порт на `127.0.0.1` и пароль.
#[derive(Debug, Clone)]
pub struct Spare {
    pub port: u16,
    pub password: Secret<String>,
}

/// Что служба знает об этом компьютере.
#[derive(Debug, Clone, Copy)]
pub struct Here<'a> {
    /// Папка самого приложения: оно всегда идёт через VPN.
    pub home: &'a str,
    pub packages: &'a [Package],
    pub spare: Option<&'a Spare>,
}

/// Установленная программа из Microsoft Store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// Папка, как она записана в Windows: в её имени есть семейство программы.
    pub path: String,
    /// Где файлы лежат на самом деле. Папка игры из приложения Xbox — только ссылка
    /// в `C:\XboxGames\…`, а ядро видит программу по настоящему пути.
    pub real: Option<String>,
}

impl Package {
    fn is(&self, family: &str) -> bool {
        self::family(&self.path).is_some_and(|name| name.eq_ignore_ascii_case(family))
    }

    /// Настоящая папка, если она похожа на папку игры: `…\Игра\Content` или с тем же именем
    /// на другом диске. Папку игры может подменить любая программа, и ссылка на весь диск
    /// увела бы мимо VPN всё, что на нём есть.
    fn real(&self) -> Option<&str> {
        let last = |path: &str| {
            let name = path.trim_end_matches('\\').rsplit('\\').next();
            name.unwrap_or_default().to_ascii_lowercase()
        };
        self.real.as_deref().filter(|real| {
            let name = last(real);
            valid_program(&format!(r"{}\", real.trim_end_matches('\\')))
                && (name == "content" || name == last(&self.path))
        })
    }

    fn folders(&self) -> Vec<String> {
        let mut list = vec![folder(&self.path)];
        list.extend(self.real().map(folder));
        list.dedup();
        list
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SplitError {
    /// Балансер владельца выбирает серверы по началу метки и взял бы наш прямой выход за сервер.
    #[error("балансер из подписки выбирает и служебные выходы")]
    Selector,
    #[error("в конфиге нет разделов, без которых выбор не работает")]
    Shape,
}

/// Путь Windows в том виде, в каком его сравнивает ядро.
fn slashed(path: &str) -> String {
    path.replace('\\', "/")
}

/// Семейство программы из Microsoft Store по имени её папки: `Имя_1.2.3.0_x64__издатель`.
fn family(package: &str) -> Option<String> {
    let folder = package.trim_end_matches('\\').rsplit('\\').next()?;
    let parts: Vec<&str> = folder.split('_').collect();
    match parts.as_slice() {
        [name, _, _, _, publisher] => Some(format!("{name}_{publisher}")),
        _ => None,
    }
}

fn folder(package: &str) -> String {
    format!("{}/", slashed(package.trim_end_matches('\\')))
}

/// Условия `process` для выбранных программ и сколько программ они покрывают. Удалённой
/// программы из Microsoft Store здесь нет: её папка неизвестна. Помощники программ — тоже
/// в списке, но в счёт не идут.
pub fn programs(choice: &Choice, packages: &[Package]) -> (Vec<String>, u32) {
    let mut list = Vec::new();
    let mut count = 0;
    for id in &choice.apps {
        let before = list.len();
        if id.contains('\\') {
            list.push(slashed(id));
        } else {
            list.extend(
                packages
                    .iter()
                    .filter(|package| package.is(id))
                    .flat_map(Package::folders),
            );
        }
        count += u32::from(list.len() > before);
    }
    list.extend(choice.helpers.iter().map(|path| slashed(path)));
    (list, count)
}

fn drives(suffix: &str) -> impl Iterator<Item = String> {
    ('A'..='Z').map(move |letter| format!("{letter}:/{suffix}"))
}

/// Любая программа, которую ядро узнало: на диске, в сетевой папке или сама система.
fn everything() -> Vec<String> {
    drives("")
        .chain(["//", ":System", ":System Idle Process"].map(String::from))
        .collect()
}

/// Список в конфиге: массив или одна строка через запятую, ядро понимает оба вида.
fn list(value: &Value) -> Vec<&str> {
    match value {
        Value::String(line) => line.split(',').map(str::trim).collect(),
        Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    }
}

/// Выбор владельца по началу метки, в который попал бы наш выход.
fn selected(config: &Value) -> bool {
    let balancers = config["routing"]["balancers"].as_array();
    let selectors = balancers
        .into_iter()
        .flatten()
        .map(|b| &b["selector"])
        .chain(["observatory", "burstObservatory"].map(|o| &config[o]["subjectSelector"]));
    selectors.flat_map(list).any(|start| {
        [DIRECT_TAG, ENTRY_TAG, SPARE_TAG, SPARE_LINK_TAG]
            .iter()
            .any(|tag| tag.starts_with(start))
    })
}

/// Правило для соединений нашего входа.
fn rule(condition: Value, outbound: &str) -> Value {
    let mut rule = json!({ "type": "field", "inboundTag": [TUN_TAG], "outboundTag": outbound });
    if let (Some(rule), Value::Object(condition)) = (rule.as_object_mut(), condition) {
        rule.extend(condition);
    }
    rule
}

/// Игры внутри выбранного магазина: отмеченные идут, куда велел человек, остальные — туда же,
/// куда всё невыбранное. Стоят раньше правила для самого магазина: ядро берёт первое подходящее.
fn apart_rules(choice: &Choice, chosen: &str, others: &str) -> Vec<Value> {
    let within = |id: &&String| choice.apart.iter().any(|a| id.starts_with(a.as_str()));
    let slashed = |id: &String| slashed(id);
    let marked = choice.apps.iter().chain(&choice.helpers);
    let marked: Vec<String> = marked.filter(within).map(slashed).collect();
    let apart: Vec<String> = choice.apart.iter().map(slashed).collect();
    [(marked, chosen), (apart, others)]
        .into_iter()
        .filter(|(list, _)| !list.is_empty())
        .map(|(list, tag)| rule(json!({ "process": list }), tag))
        .collect()
}

/// Правила, по которым вход делит программы.
fn split_rules(choice: &Choice, here: &Here) -> Vec<Value> {
    let (programs, _) = programs(choice, here.packages);
    let home = folder(here.home);
    let mut rules = vec![rule(json!({ "process": [home] }), ENTRY_TAG)];
    match choice.mode {
        Mode::Except => {
            rules.extend(apart_rules(choice, DIRECT_TAG, ENTRY_TAG));
            rules.push(rule(json!({ "process": programs }), DIRECT_TAG));
        }
        Mode::Only => {
            rules.extend(apart_rules(choice, ENTRY_TAG, DIRECT_TAG));
            rules.push(rule(json!({ "process": programs }), ENTRY_TAG));
            // Windows умеет сама шифровать DNS на известных адресах (порт 443). Такой запрос тоже
            // должен идти через VPN: в нём имена сайтов, которые открывают выбранные программы.
            rules.push(rule(
                json!({ "process": ["svchost"], "ip": [WINDOWS_TUN_DNS] }),
                ENTRY_TAG,
            ));
            if choice.apps.iter().any(|id| !id.contains('\\')) {
                // Обновилась программа из Microsoft Store — у неё новая папка, и мы о ней
                // ещё не знаем. Незнакомое из магазина идёт через VPN.
                let others: Vec<String> = here
                    .packages
                    .iter()
                    .filter(|package| !choice.apps.iter().any(|id| package.is(id)))
                    .flat_map(Package::folders)
                    .collect();
                if !others.is_empty() {
                    rules.push(rule(json!({ "process": others }), DIRECT_TAG));
                }
                let store: Vec<String> = drives("Program Files/WindowsApps/")
                    .chain(drives("WindowsApps/"))
                    .collect();
                rules.push(rule(json!({ "process": store }), ENTRY_TAG));
            }
            rules.push(rule(json!({ "process": everything() }), DIRECT_TAG));
        }
    }
    rules.push(rule(json!({ "network": "tcp,udp" }), ENTRY_TAG));
    rules
}

fn uses_fakedns(sniffing: &Value) -> bool {
    sniffing["destOverride"].as_array().is_some_and(|list| {
        list.iter()
            .filter_map(Value::as_str)
            .any(|s| s.to_ascii_lowercase().starts_with("fakedns"))
    })
}

/// Добавляет в готовый конфиг деление по программам. `None` — выбирать нечего, конфиг не изменён:
/// через VPN идут все. При ошибке конфиг тоже остаётся прежним.
pub fn apply(
    config: &mut Value,
    choice: &Choice,
    here: &Here,
) -> Result<Option<Split>, SplitError> {
    let (_, count) = programs(choice, here.packages);
    if count == 0 {
        return Ok(None);
    }
    if selected(config) {
        return Err(SplitError::Selector);
    }
    if !config["outbounds"].is_array() || !config["inbounds"][0].is_object() {
        return Err(SplitError::Shape);
    }

    // Сниффинг нужен правилам владельца, поэтому он переезжает к ним. Программа без VPN уходит
    // ровно по тому адресу, который запросила. Выдуманные адреса (fakedns) узнать надо сразу.
    let sniffing = std::mem::replace(
        &mut config["inbounds"][0]["sniffing"],
        json!({ "enabled": false }),
    );
    if uses_fakedns(&sniffing) {
        config["inbounds"][0]["sniffing"] =
            json!({ "enabled": true, "destOverride": ["fakedns"], "metadataOnly": true });
    }

    if !config["routing"].is_object() {
        config["routing"] = json!({});
    }
    let mut owner = match config["routing"]["rules"].take() {
        Value::Array(rules) => rules,
        _ => Vec::new(),
    };
    let mut rules = Vec::new();
    // DNS у всех программ общий, из подписки. Своё правило для него ставит подготовка; если DNS
    // владелец настроил сам, запросы идут по его правилам, мимо службы.
    let ours = |rule: &Value| rule["outboundTag"] == DNS_OUTBOUND_TAG && rule["port"] == "53";
    let ours = owner.first().is_some_and(ours);
    let spare = here.spare.filter(|_| ours);
    if ours {
        let mut dns = owner.remove(0);
        if spare.is_some() {
            dns["ip"] = json!([SPARE_DNS]);
        }
        rules.push(dns);
    }
    if spare.is_some() {
        // По TCP спрашивают то, что не поместилось в обычный ответ: это редкость, и служба тут
        // только мешала бы.
        rules.push(rule(
            json!({ "network": "tcp", "port": "53" }),
            DNS_OUTBOUND_TAG,
        ));
    }
    let dns = if spare.is_some() {
        SPARE_TAG
    } else {
        ENTRY_TAG
    };
    rules.push(rule(json!({ "port": "53" }), dns));
    rules.extend(split_rules(choice, here));
    for mut rule in owner {
        if let Some(Value::Array(tags)) = rule.get_mut("inboundTag") {
            for tag in tags.iter_mut().filter(|tag| *tag == TUN_TAG) {
                *tag = json!(ENTRY_TAG);
            }
        }
        rules.push(rule);
    }
    config["routing"]["rules"] = Value::Array(rules);

    let mut outbounds = vec![
        // IPv6 в туннеле нет, поэтому и адреса нужны только IPv4. Имя здесь бывает лишь
        // при fakedns, и узнаёт его раздел dns из подписки. Запрет на порт 53 действует на каждый
        // пакет: ядро помнит дорогу порта ещё несколько минут, и Windows может отдать его под DNS.
        json!({ "tag": DIRECT_TAG, "protocol": "freedom",
            "settings": { "domainStrategy": "ForceIPv4",
                "firewall": [{ "action": "block", "port": "53" }] } }),
        json!({ "tag": ENTRY_TAG, "protocol": "loopback",
            "settings": { "inboundTag": ENTRY_TAG, "sniffing": sniffing } }),
    ];
    if let Some(spare) = spare {
        outbounds.push(json!({
            "tag": SPARE_TAG,
            "protocol": "dns",
            "settings": { "rewriteNetwork": "tcp", "rewriteAddress": SPARE_DNS,
                "rules": [{ "action": "direct" }] },
            "streamSettings": { "sockopt": { "dialerProxy": SPARE_LINK_TAG } },
        }));
        outbounds.push(json!({
            "tag": SPARE_LINK_TAG,
            "protocol": "socks",
            "settings": { "address": "127.0.0.1", "port": spare.port, "user": SPARE_USER,
                "pass": spare.password.expose() },
        }));
    }
    if let Some(Value::Array(list)) = config.get_mut("outbounds") {
        if spare.is_some()
            && let Some(dns) = list.iter_mut().find(|o| o["tag"] == DNS_OUTBOUND_TAG)
        {
            // Запросы, кроме A и AAAA, уходят дальше на тот адрес, куда пришли, а он выдуманный.
            dns["settings"]["rewriteAddress"] = json!(WINDOWS_TUN_DNS);
        }
        list.extend(outbounds);
    }
    Ok(Some(Split {
        mode: choice.mode,
        count,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geo::GeoBases;
    use crate::prepare::{Platform, prepare};

    const HOME: &str = r"C:\Program Files\ABS VPN\";
    const HOME_RULE: &str = "C:/Program Files/ABS VPN/";

    fn choice(mode: Mode, apps: &[&str]) -> Choice {
        Choice {
            mode,
            apps: apps.iter().map(ToString::to_string).collect(),
            ..Choice::default()
        }
    }

    fn packages() -> Vec<Package> {
        let package = |path: &str, real: Option<&str>| Package {
            path: path.into(),
            real: real.map(Into::into),
        };
        const NEW: &str = r"C:\Program Files\WindowsApps\Bank_1.1.0.0_x64__8wekyb3d8bbwe";
        vec![
            package(
                r"C:\Program Files\WindowsApps\Bank_1.0.0.0_x64__8wekyb3d8bbwe",
                None,
            ),
            package(NEW, Some(NEW)),
            package(
                r"D:\WindowsApps\Game_2.0.0.0_x64__0123456789abc",
                Some(r"D:\XboxGames\Game\Content\"),
            ),
        ]
    }

    fn source() -> Value {
        json!({
            "inbounds": [{ "tag": "socks", "protocol": "socks",
                "sniffing": { "enabled": true, "destOverride": ["http", "tls"] } }],
            "dns": { "servers": ["https://1.1.1.1/dns-query"] },
            "outbounds": [{ "tag": "proxy", "protocol": "vless" }, { "tag": "direct", "protocol": "freedom" }],
            "routing": {
                "balancers": [{ "tag": "auto", "selector": ["proxy"] }],
                "rules": [
                    { "type": "field", "domain": ["domain:example.com"], "outboundTag": "direct" },
                    { "type": "field", "inboundTag": ["socks"], "network": "tcp,udp", "balancerTag": "auto" }
                ]
            }
        })
    }

    fn prepared(source: &Value) -> Value {
        match prepare(
            source,
            Platform::Windows,
            &GeoBases::default(),
            &Default::default(),
        ) {
            Ok(p) => p.config.expose().clone(),
            Err(e) => panic!("prepare: {e}"),
        }
    }

    fn split(config: &mut Value, choice: &Choice, spare: Option<&Spare>) -> Option<Split> {
        let packages = packages();
        let here = Here {
            home: HOME,
            packages: &packages,
            spare,
        };
        match apply(config, choice, &here) {
            Ok(split) => split,
            Err(e) => panic!("apply: {e}"),
        }
    }

    fn rules(config: &Value) -> Vec<Value> {
        config["routing"]["rules"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    fn outbound(config: &Value, tag: &str) -> Value {
        let list = config["outbounds"].as_array().cloned().unwrap_or_default();
        let mut found = list.into_iter().filter(|o| o["tag"] == tag);
        let first = found.next().unwrap_or(Value::Null);
        assert!(found.next().is_none(), "{tag} два раза");
        first
    }

    #[test]
    fn nothing_chosen_changes_nothing() {
        let before = prepared(&source());
        for choice in [
            choice(Mode::Except, &[]),
            choice(Mode::Only, &[]),
            // Программу из Microsoft Store удалили: иначе «Только выбранные» выпустили бы всё.
            choice(Mode::Only, &["Gone_8wekyb3d8bbwe"]),
        ] {
            let mut config = before.clone();
            assert_eq!(split(&mut config, &choice, None), None);
            assert_eq!(config, before);
        }
    }

    #[test]
    fn chosen_programs_go_past_the_vpn() {
        let mut config = prepared(&source());
        let chosen = choice(Mode::Except, &[r"D:\Steam\", "Bank_8wekyb3d8bbwe"]);
        assert_eq!(
            split(&mut config, &chosen, None),
            Some(Split {
                mode: Mode::Except,
                count: 2
            })
        );
        let rules = rules(&config);
        // DNS — раздел из подписки у всех программ.
        assert_eq!(rules[0]["outboundTag"], DNS_OUTBOUND_TAG);
        assert_eq!(rules[1]["port"], "53");
        assert_eq!(rules[1]["outboundTag"], ENTRY_TAG);
        // Само приложение — всегда через VPN.
        assert_eq!(rules[2]["process"], json!([HOME_RULE]));
        assert_eq!(rules[2]["outboundTag"], ENTRY_TAG);
        // У программы из магазина бывает сразу две папки: старая и новая версии.
        assert_eq!(
            rules[3]["process"],
            json!([
                "C:/Program Files/WindowsApps/Bank_1.0.0.0_x64__8wekyb3d8bbwe/",
                "C:/Program Files/WindowsApps/Bank_1.1.0.0_x64__8wekyb3d8bbwe/",
                "D:/Steam/"
            ])
        );
        assert_eq!(rules[3]["outboundTag"], DIRECT_TAG);
        // Всё остальное — по правилам владельца.
        assert_eq!(
            rules[4],
            json!({ "type": "field", "inboundTag": [TUN_TAG], "network": "tcp,udp", "outboundTag": ENTRY_TAG })
        );
        assert_eq!(outbound(&config, DIRECT_TAG)["protocol"], "freedom");
    }

    #[test]
    fn only_chosen_programs_go_through_the_vpn() {
        let mut config = prepared(&source());
        let chosen = choice(Mode::Only, &[r"D:\Tools\app.exe"]);
        assert_eq!(split(&mut config, &chosen, None).map(|s| s.count), Some(1));
        let rules = rules(&config);
        assert_eq!(rules[2]["process"], json!([HOME_RULE]));
        assert_eq!(rules[2]["outboundTag"], ENTRY_TAG);
        assert_eq!(rules[3]["process"], json!(["D:/Tools/app.exe"]));
        assert_eq!(rules[3]["outboundTag"], ENTRY_TAG);
        assert_eq!(rules[4]["process"], json!(["svchost"]));
        assert_eq!(rules[4]["outboundTag"], ENTRY_TAG);
        let all = rules[5]["process"].as_array().cloned().unwrap_or_default();
        assert_eq!(rules[5]["outboundTag"], DIRECT_TAG);
        for part in ["A:/", "C:/", "Z:/", "//", ":System"] {
            assert!(all.contains(&json!(part)), "{part}");
        }
        // Чью программу ядро не узнало, идёт через VPN.
        assert_eq!(rules[6]["outboundTag"], ENTRY_TAG);
        assert!(rules[6].get("process").is_none());
    }

    /// Помощник программы идёт вместе с ней, а игры внутри Steam отмечаются отдельно.
    #[test]
    fn helpers_follow_the_program_and_games_do_not() {
        const GAME: &str = r"D:\Steam\steamapps\common\Game\";
        let chosen = |mode, apps: &[&str]| Choice {
            helpers: [r"C:\Users\U\AppData\Roaming\Steam\".to_string()].into(),
            apart: [r"D:\Steam\steamapps\common\".to_string()].into(),
            ..choice(mode, apps)
        };
        let look = |mode, apps: &[&str]| {
            let mut config = prepared(&source());
            let count = split(&mut config, &chosen(mode, apps), None).map(|s| s.count);
            let list: Vec<(Value, Value)> = rules(&config)[3..6]
                .iter()
                .map(|rule| (rule["process"].clone(), rule["outboundTag"].clone()))
                .collect();
            (count, list)
        };
        let (game, games) = (
            "D:/Steam/steamapps/common/Game/",
            "D:/Steam/steamapps/common/",
        );
        let (steam, helper) = ("D:/Steam/", "C:/Users/U/AppData/Roaming/Steam/");
        for (mode, to, other) in [
            (Mode::Except, DIRECT_TAG, ENTRY_TAG),
            (Mode::Only, ENTRY_TAG, DIRECT_TAG),
        ] {
            let (count, list) = look(mode, &[r"D:\Steam\"]);
            assert_eq!(count, Some(1), "помощника человек не выбирал");
            assert_eq!(
                list[..2],
                [
                    (json!([games]), json!(other)),
                    (json!([steam, helper]), json!(to))
                ]
            );
            let (count, list) = look(mode, &[r"D:\Steam\", GAME]);
            assert_eq!(count, Some(2));
            assert_eq!(
                list,
                [
                    (json!([game]), json!(to)),
                    (json!([games]), json!(other)),
                    (json!([steam, game, helper]), json!(to))
                ]
            );
        }
    }

    /// Игру из приложения Xbox ядро видит в настоящей папке, а не по ссылке на неё.
    #[test]
    fn xbox_games_are_found_in_their_real_folder() {
        for (mode, tag) in [(Mode::Except, DIRECT_TAG), (Mode::Only, ENTRY_TAG)] {
            let mut config = prepared(&source());
            split(&mut config, &choice(mode, &["Game_0123456789abc"]), None);
            assert_eq!(
                (
                    &rules(&config)[3]["process"],
                    &rules(&config)[3]["outboundTag"]
                ),
                (
                    &json!([
                        "D:/WindowsApps/Game_2.0.0.0_x64__0123456789abc/",
                        "D:/XboxGames/Game/Content/"
                    ]),
                    &json!(tag)
                )
            );
        }
    }

    /// Папку игры подменили ссылкой: ни весь диск, ни чужая программа вместе с ней не идут.
    #[test]
    fn a_replaced_game_folder_is_not_followed() {
        let look = |real: &str| {
            let package = Package {
                path: r"D:\WindowsApps\Game_2.0.0.0_x64__0123456789abc".into(),
                real: Some(real.into()),
            };
            package.folders().len()
        };
        for real in [
            r"C:\",
            r"C:\Program Files",
            r"C:\Windows\Content",
            r"C:\Users\U\AppData\Local\Discord",
        ] {
            assert_eq!(look(real), 1, "{real}");
        }
        assert_eq!(look(r"E:\Игры\Game\Content"), 2);
        assert_eq!(look(r"E:\WindowsApps\Game_2.0.0.0_x64__0123456789abc"), 2);
    }

    /// Обновилась выбранная программа из Microsoft Store: пока мы не знаем её новой папки,
    /// мимо VPN она не идёт.
    #[test]
    fn unknown_store_folder_stays_inside() {
        let mut config = prepared(&source());
        split(
            &mut config,
            &choice(Mode::Only, &["Bank_8wekyb3d8bbwe"]),
            None,
        );
        let rules = rules(&config);
        assert_eq!(rules[3]["process"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            (&rules[5]["process"], &rules[5]["outboundTag"]),
            (
                &json!([
                    "D:/WindowsApps/Game_2.0.0.0_x64__0123456789abc/",
                    "D:/XboxGames/Game/Content/"
                ]),
                &json!(DIRECT_TAG)
            )
        );
        let store = rules[6]["process"].as_array().cloned().unwrap_or_default();
        assert!(store.contains(&json!("C:/Program Files/WindowsApps/")));
        assert!(store.contains(&json!("D:/WindowsApps/")));
        assert_eq!(rules[6]["outboundTag"], ENTRY_TAG);
        assert_eq!(rules[7]["outboundTag"], DIRECT_TAG);
    }

    #[test]
    fn rules_of_the_owner_stay_as_they_are() {
        let before = prepared(&source());
        let mut config = before.clone();
        split(&mut config, &choice(Mode::Except, &[r"D:\Steam\"]), None);
        let (old, new) = (rules(&before), rules(&config));
        // Все правила владельца на месте и в том же порядке; наш вход в них — теперь `abs-apps`.
        let tail = &new[new.len() - 2..];
        assert_eq!(tail[0], old[1]);
        assert_eq!(tail[1]["balancerTag"], "auto");
        assert_eq!(
            tail[1]["inboundTag"],
            json!([ENTRY_TAG, "abs-dns-out", "abs-dns-loop"])
        );
        for part in ["dns", "log"] {
            assert_eq!(config[part], before[part], "{part}");
        }
        assert_eq!(
            config["routing"]["balancers"],
            before["routing"]["balancers"]
        );
        // Сниффинг владельца — у его правил, а не у всего входа.
        assert_eq!(
            outbound(&config, ENTRY_TAG)["settings"]["sniffing"],
            before["inbounds"][0]["sniffing"]
        );
        assert_eq!(
            config["inbounds"][0]["sniffing"],
            json!({ "enabled": false })
        );
        let count = |c: &Value| c["outbounds"].as_array().map_or(0, Vec::len);
        assert_eq!(count(&config), count(&before) + 2);
    }

    #[test]
    fn made_up_addresses_are_recognized_at_the_door() {
        let mut src = source();
        src["inbounds"][0]["sniffing"]["destOverride"] = json!(["http", "fakedns+others"]);
        let mut config = prepared(&src);
        split(&mut config, &choice(Mode::Except, &[r"D:\Steam\"]), None);
        assert_eq!(
            config["inbounds"][0]["sniffing"],
            json!({ "enabled": true, "destOverride": ["fakedns"], "metadataOnly": true })
        );
    }

    /// Балансер, который взял бы наш прямой выход за сервер, выпустил бы трафик мимо VPN.
    #[test]
    fn greedy_selector_turns_the_choice_off() {
        let packages = packages();
        let here = Here {
            home: HOME,
            packages: &packages,
            spare: None,
        };
        // Одну строку вместо списка ядро тоже принимает.
        for selector in [
            json!([""]),
            json!(["proxy", "a"]),
            json!("abs-"),
            json!("proxy,a"),
        ] {
            for place in ["balancer", "observatory", "burstObservatory"] {
                let mut src = source();
                if place == "balancer" {
                    src["routing"]["balancers"][0]["selector"] = selector.clone();
                } else {
                    src[place] = json!({ "subjectSelector": selector.clone() });
                }
                let before = prepared(&src);
                let mut config = before.clone();
                assert_eq!(
                    apply(&mut config, &choice(Mode::Except, &[r"D:\Steam\"]), &here),
                    Err(SplitError::Selector),
                    "{place} {selector}"
                );
                assert_eq!(config, before);
            }
        }
    }

    #[test]
    fn spare_dns_has_its_own_address_and_a_password() {
        let spare = Spare {
            port: 5353,
            password: Secret::new("secret".into()),
        };
        let mut config = prepared(&source());
        split(
            &mut config,
            &choice(Mode::Except, &[r"D:\Steam\"]),
            Some(&spare),
        );
        // Адрес у адаптера один: два Windows спрашивает с одного порта, и ядро их не различает.
        assert_eq!(
            config["inbounds"][0]["settings"]["dns"],
            json!([WINDOWS_TUN_DNS])
        );
        // Раздел dns из подписки отвечает службе, а она — всем остальным.
        assert_eq!(
            rules(&config)[0],
            json!({ "type": "field", "inboundTag": [TUN_TAG], "port": "53", "ip": [SPARE_DNS],
                "outboundTag": DNS_OUTBOUND_TAG })
        );
        assert_eq!(
            rules(&config)[1],
            json!({ "type": "field", "inboundTag": [TUN_TAG], "network": "tcp", "port": "53",
                "outboundTag": DNS_OUTBOUND_TAG })
        );
        assert_eq!(
            rules(&config)[2],
            json!({ "type": "field", "inboundTag": [TUN_TAG], "port": "53", "outboundTag": SPARE_TAG })
        );
        // Открытым текстом DNS не уходит и через прямой выход.
        assert_eq!(
            outbound(&config, DIRECT_TAG)["settings"]["firewall"],
            json!([{ "action": "block", "port": "53" }])
        );
        assert_eq!(
            outbound(&config, DNS_OUTBOUND_TAG)["settings"]["rewriteAddress"],
            WINDOWS_TUN_DNS
        );
        let link = outbound(&config, SPARE_LINK_TAG);
        assert_eq!(link["settings"]["address"], "127.0.0.1");
        assert_eq!(link["settings"]["pass"], "secret");
        assert!(!format!("{spare:?}").contains("secret"));
        // Раздел dns из подписки не тронут.
        assert_eq!(config["dns"], prepared(&source())["dns"]);
    }

    /// Прямая дорога: службы в конфиге нет, все запросы DNS отвечает раздел `dns`, а программы
    /// делятся так же.
    #[test]
    fn without_the_spare_dns_goes_straight_to_the_section() {
        let mut config = prepared(&source());
        let steam = choice(Mode::Except, &[r"D:\Steam\"]);
        split(&mut config, &steam, None);
        assert_eq!(
            rules(&config)[0],
            json!({ "type": "field", "inboundTag": [TUN_TAG], "port": "53",
                "outboundTag": DNS_OUTBOUND_TAG })
        );
        let text = config.to_string();
        assert!(!text.contains(SPARE_TAG) && !text.contains(SPARE_DNS));
        assert!(text.contains(DIRECT_TAG) && text.contains("D:/Steam/"));
        // Открытым текстом DNS не уходит и здесь.
        assert_eq!(
            outbound(&config, DIRECT_TAG)["settings"]["firewall"],
            json!([{ "action": "block", "port": "53" }])
        );
        assert_eq!(config["dns"], prepared(&source())["dns"]);
    }

    /// DNS владелец настроил сам: его запросы идут по его правилам, служба в них не вмешивается.
    #[test]
    fn own_dns_of_the_owner_is_left_alone() {
        let spare = Spare {
            port: 5353,
            password: Secret::new("secret".into()),
        };
        let mut src = source();
        if let Some(list) = src["outbounds"].as_array_mut() {
            list.push(json!({ "tag": "dns-out", "protocol": "dns" }));
        }
        let mut config = prepared(&src);
        split(
            &mut config,
            &choice(Mode::Except, &[r"D:\Steam\"]),
            Some(&spare),
        );
        assert_eq!(rules(&config)[0]["port"], "53");
        assert_eq!(rules(&config)[0]["outboundTag"], ENTRY_TAG);
        assert!(!config.to_string().contains(SPARE_LINK_TAG));
    }

    #[test]
    fn config_without_rules_works_too() {
        let mut config = prepared(&json!({ "outbounds": [{ "protocol": "vless" }] }));
        split(&mut config, &choice(Mode::Only, &[r"D:\Steam\"]), None);
        let rules = rules(&config);
        // DNS владелец не настроил: запросы идут туда же, куда и всё, — через VPN.
        assert_eq!(rules[0]["port"], "53");
        assert_eq!(rules[0]["outboundTag"], ENTRY_TAG);
        // Первым остаётся сервер: он и есть выход по умолчанию.
        assert_eq!(config["outbounds"][0]["protocol"], "vless");
    }
}
