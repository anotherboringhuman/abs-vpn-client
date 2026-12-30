//! Выбор приложений (`apps`) и сайтов (`sites`) становится правилами ядра. `docs/core.md`,
//! «Приложения», «Сайты» и «Свои локации».
//!
//! Работает поверх готового конфига (`prepare`), правил владельца не меняет:
//!
//! ```text
//! вход abs-tun ─┬ DNS ────────────────→ abs-spare → служба ─┬ VPN работает: обратно к нам,
//!               │                                          │   на `SPARE_DNS`
//!               │                                          └ VPN молчит: напрямую, шифрованно
//!               ├ DNS на `SPARE_DNS` ──→ раздел dns из подписки, как и без выбора
//!               ├ программа без VPN ──→ abs-direct, прямо в настоящую сеть
//!               ├ программа со своей
//!               │ локацией ───────────→ abs-place-N → правила владельца для этой локации
//!               └ остальное ──────────→ abs-apps → блокировки → выбранные сайты → правила владельца
//! ```
//!
//! На Android программы мимо VPN не пускает сюда сама система, запасного DNS нет, а программу ядро
//! узнаёт по номеру (UID): его подставляет процесс `:vpn` вместо метки [`uid_mark`].
//!
//! Два адреса DNS у адаптера не годятся: Windows спрашивает оба с одного порта, а ядро выбирает
//! дорогу по первому пакету с этого порта. Поэтому запасной DNS решает не Windows, а служба.
//!
//! Программу по соединению узнаёт само ядро (условие `process`). Не узнало — соединение идёт
//! через VPN: ошибка никогда не выпускает трафик наружу. Если выбраны и сайты, а у какой-то
//! программы своя локация, то неузнанное идёт мимо выбора сайтов ([`stray`]).

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::Secret;
use crate::apps::{Choice, Done, Mode, Split, valid_program};
use crate::places::{self, OWN_ENTRY, Place};
use crate::prepare::{ANDROID_BLOCK_TAG, DNS_OUTBOUND_TAG, Platform, TUN_TAG, WINDOWS_TUN_DNS};
use crate::sites::{self, Goal, Roads, layers};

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

/// Что известно об этом устройстве и о подключении.
#[derive(Debug, Clone, Copy)]
pub struct Here<'a> {
    pub platform: Platform,
    /// Windows: папка самого приложения, оно всегда идёт через VPN.
    pub home: &'a str,
    pub packages: &'a [Package],
    pub spare: Option<&'a Spare>,
    /// id главного сервера.
    pub server: &'a str,
    /// Подготовленные конфиги своих локаций по id сервера.
    pub places: &'a BTreeMap<String, Value>,
    /// Сайты самого приложения (`Roads::hosts`).
    pub hosts: &'a [String],
}

static NO_PLACES: BTreeMap<String, Value> = BTreeMap::new();

impl Here<'static> {
    /// Устройство, о котором ничего не известно.
    pub const fn bare(platform: Platform) -> Self {
        Self {
            platform,
            home: "",
            packages: &[],
            spare: None,
            server: "",
            places: &NO_PLACES,
            hosts: &[],
        }
    }
}

/// Android: вместо этой метки `:vpn` подставит номер приложения. Приложения на телефоне нет —
/// метка останется и ни с чем не совпадёт.
pub fn uid_mark(package: &str) -> String {
    format!("__ABS_UID_{package}__")
}

/// Android: так ядро называет приложение, когда система не сказала, чьё это соединение.
const UNKNOWN_UID: &str = "-1";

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
    /// Или метка DNS из подписки такая же, как наша.
    #[error("метки из подписки пересекаются со служебными")]
    Tags,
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

/// Условия `process` для одной программы. Удалённая программа из Microsoft Store — пустой список:
/// её папка неизвестна.
fn conditions(id: &str, packages: &[Package]) -> Vec<String> {
    if id.contains('\\') {
        return vec![slashed(id)];
    }
    let packages = packages.iter().filter(|package| package.is(id));
    packages.flat_map(Package::folders).collect()
}

/// Все условия `process` этого выбора: по ним видно, что выбранная программа переехала.
pub fn programs(choice: &Choice, packages: &[Package]) -> Vec<String> {
    let ids = choice.apps.iter().chain(&choice.helpers);
    ids.flat_map(|id| conditions(id, packages)).collect()
}

/// Есть ли на компьютере хоть одна выбранная программа.
fn present(choice: &Choice, packages: &[Package]) -> bool {
    let mut apps = choice.apps.iter();
    apps.any(|id| !conditions(id, packages).is_empty())
}

/// Сколько из выбранного работает на самом деле. `ids` — выбранное и его локация, `places` —
/// локации, которые есть в конфиге. Локации нет — программа или сайт идёт через главный сервер, и
/// во «Все, кроме выбранных» от остальных уже не отличается.
pub fn tally<'a>(
    mode: Mode,
    ids: impl Iterator<Item = Option<&'a String>>,
    places: &BTreeMap<String, Place>,
) -> Split {
    let mut split = Split {
        mode,
        count: 0,
        placed: 0,
    };
    for place in ids {
        let placed = place.map(|server| places.contains_key(server));
        split.count += u32::from(mode == Mode::Only || placed != Some(false));
        split.placed += u32::from(placed == Some(true));
    }
    split
}

/// Папки, внутри которых лежит эта папка или файл, от ближней к дальней.
fn parents(path: &str) -> Vec<&str> {
    let inner = path.strip_suffix('/').unwrap_or(path);
    let ends = inner.rmatch_indices('/').map(|(slash, _)| slash);
    ends.map(|slash| &path[..=slash]).collect()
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

/// Правило для соединений нашего входа.
fn rule(condition: Value, outbound: &str) -> Value {
    let mut rule = json!({ "type": "field", "inboundTag": [TUN_TAG], "outboundTag": outbound });
    if let (Some(rule), Value::Object(condition)) = (rule.as_object_mut(), condition) {
        rule.extend(condition);
    }
    rule
}

/// Вход программы, которая должна была идти через свою локацию, а локации нет, или самой программы
/// ядро не узнало. Выбор сайтов таких программ не касается: в «Только выбранных» он увёл бы их
/// мимо VPN.
fn stray(choice: &Choice) -> &'static str {
    if choice.places.is_empty() || choice.sites.sites.is_empty() {
        ENTRY_TAG
    } else {
        OWN_ENTRY
    }
}

/// Правила для отмеченных программ и для игр внутри выбранного магазина: неотмеченные игры идут,
/// как всё невыбранное. Чем точнее путь, тем раньше правило: ядро берёт первое подходящее.
/// Каждое условие `process` ядро проверяет заново, поэтому правил — как можно меньше.
fn program_rules(choice: &Choice, here: &Here, entries: &BTreeMap<&str, &str>) -> Vec<Value> {
    let (chosen, others) = match choice.mode {
        Mode::Except => (Goal::Past, Goal::Vpn),
        Mode::Only => (Goal::Vpn, Goal::Past),
    };
    let mut goals: BTreeMap<String, Goal> = BTreeMap::new();
    for id in choice.apps.iter().chain(&choice.helpers) {
        let place = choice.places.get(id).cloned();
        let goal = place.map_or_else(|| chosen.clone(), Goal::Place);
        for path in conditions(id, here.packages) {
            goals.entry(path).or_insert_with(|| goal.clone());
        }
    }
    for path in &choice.apart {
        goals.entry(slashed(path)).or_insert_with(|| others.clone());
    }
    layers(&goals, parents)
        .into_iter()
        .map(|(goal, programs)| {
            let tag = match &goal {
                Goal::Past => DIRECT_TAG,
                Goal::Vpn => ENTRY_TAG,
                // Локации больше нет в подписке — программа идёт через главный сервер, а не мимо VPN.
                Goal::Place(server) => {
                    let entry = entries.get(server.as_str()).copied();
                    entry.unwrap_or_else(|| stray(choice))
                }
            };
            rule(json!({ "process": programs }), tag)
        })
        .collect()
}

/// Правила, по которым вход делит программы. `entries` — вход каждой локации по id сервера.
fn split_rules(choice: &Choice, here: &Here, entries: &BTreeMap<&str, &str>) -> Vec<Value> {
    let stray = stray(choice);
    if here.platform == Platform::Android {
        // Кого пускать в VPN, решает система по тому же выбору. Здесь — только локации.
        let mut found: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (id, server) in &choice.places {
            let entry = entries.get(server.as_str()).copied().unwrap_or(stray);
            found.entry(entry).or_default().push(uid_mark(id));
        }
        found.entry(stray).or_default().push(UNKNOWN_UID.into());
        found.remove(ENTRY_TAG);
        let mut rules: Vec<Value> = found
            .into_iter()
            .map(|(entry, marks)| rule(json!({ "process": marks }), entry))
            .collect();
        rules.push(rule(json!({ "network": "tcp,udp" }), ENTRY_TAG));
        return rules;
    }
    let home = folder(here.home);
    let mut rules = vec![rule(json!({ "process": [home] }), ENTRY_TAG)];
    rules.extend(program_rules(choice, here, entries));
    match choice.mode {
        // Узнали, и своей дороги у программы нет.
        Mode::Except if stray != ENTRY_TAG => {
            rules.push(rule(json!({ "process": everything() }), ENTRY_TAG));
        }
        Mode::Except => {}
        Mode::Only => {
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
                rules.push(rule(json!({ "process": store }), stray));
            }
            rules.push(rule(json!({ "process": everything() }), DIRECT_TAG));
        }
    }
    rules.push(rule(json!({ "network": "tcp,udp" }), stray));
    rules
}

fn uses_fakedns(sniffing: &Value) -> bool {
    sniffing["destOverride"].as_array().is_some_and(|list| {
        list.iter()
            .filter_map(Value::as_str)
            .any(|s| s.to_ascii_lowercase().starts_with("fakedns"))
    })
}

/// Делит ли ядро программы: на Android оно этим занято, только если у программы своя локация.
fn divides(choice: &Choice, here: &Here) -> bool {
    match here.platform {
        Platform::Windows => present(choice, here.packages),
        Platform::Android => !choice.places.is_empty(),
    }
}

/// Добавляет в готовый конфиг выбор человека. Выбирать нечего — конфиг не изменён: через VPN идут
/// все. При ошибке конфиг тоже остаётся прежним.
pub fn apply(config: &mut Value, choice: &Choice, here: &Here) -> Result<Done, SplitError> {
    let divides = divides(choice, here);
    if !divides && choice.sites.sites.is_empty() {
        return Ok(Done::default());
    }
    if places::takes_ours(config) {
        return Err(SplitError::Tags);
    }
    if !config["outbounds"].is_array() || !config["inbounds"][0].is_object() {
        return Err(SplitError::Shape);
    }
    let mut ready = config.clone();
    let done = apply_to(&mut ready, choice, here, divides)?;
    *config = ready;
    Ok(done)
}

fn apply_to(
    config: &mut Value,
    choice: &Choice,
    here: &Here,
    divides: bool,
) -> Result<Done, SplitError> {
    if !config["routing"].is_object() {
        config["routing"] = json!({});
    }
    let main = choice.wants_exit().then(|| places::exit(config)).flatten();
    let mut owner = match config["routing"]["rules"].take() {
        Value::Array(rules) => rules,
        _ => Vec::new(),
    };
    // Служебные правила подготовки (порт 53 и пробы шифрованного DNS на Android) остаются первыми.
    let service = |rule: &Value| {
        let dns = rule["outboundTag"] == DNS_OUTBOUND_TAG && rule["port"] == "53";
        dns || rule["outboundTag"] == ANDROID_BLOCK_TAG
    };
    let service = owner.iter().take_while(|rule| service(rule)).count();
    let mut rules: Vec<Value> = owner.drain(..service).collect();

    // Главный сервер отдельной локацией не бывает: для него в конфиге уже всё есть.
    let wanted = choice.servers();
    let extra: BTreeMap<&str, &Value> = here
        .places
        .iter()
        .filter(|(id, _)| wanted.contains(id.as_str()) && *id != here.server)
        .map(|(id, place)| (id.as_str(), place))
        .collect();
    let mut own = Vec::new();
    let mut places = places::join(config, &extra, &mut own)?;
    // Сайтам нужны только серверы локации. Её вход и правила — приложениям.
    let entries: Vec<&str> = places
        .iter()
        .filter(|(id, _)| divides && choice.places.values().any(|server| server == *id))
        .map(|(_, place)| place.entry.as_str())
        .collect();
    let idle = |tag: &Value| {
        let mut all = places.values().map(|place| place.entry.as_str());
        all.any(|entry| tag == entry && !entries.contains(&entry))
    };
    own.retain(|rule| !idle(&rule["inboundTag"][0]));
    if let Some(Value::Array(outbounds)) = config.get_mut("outbounds") {
        outbounds.retain(|outbound| !idle(&outbound["tag"]));
    }
    if wanted.contains(here.server)
        && let Some(exit) = main.clone()
    {
        let entry = OWN_ENTRY.to_string();
        places.insert(here.server.to_string(), Place { entry, exit });
    }

    let mut done = Done::default();
    if !choice.sites.sites.is_empty() {
        let roads = Roads {
            main: main.as_ref().ok_or(SplitError::Shape)?,
            places: &places,
            hosts: here.hosts,
        };
        if let Some((chosen, split)) = sites::apply(config, &choice.sites, &roads) {
            // Блокировки владельца действуют и на выбранные сайты.
            let blocks: Vec<&Value> = config["outbounds"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|o| o["protocol"] == "blackhole" || o["protocol"] == "block")
                .map(|o| &o["tag"])
                .collect();
            let after = owner
                .iter()
                .take_while(|rule| blocks.contains(&&rule["outboundTag"]))
                .count();
            owner.splice(after..after, chosen.rules);
            owner.splice(0..0, chosen.first);
            quiet_dns(config);
            done.sites = Some(split);
        }
    }

    // Сниффинг нужен правилам владельца, поэтому он переезжает к ним. Программа без VPN уходит
    // ровно по тому адресу, который запросила. Выдуманные адреса (fakedns) узнать надо сразу.
    let sniffing = config["inbounds"][0]["sniffing"].clone();
    if divides {
        config["inbounds"][0]["sniffing"] = if uses_fakedns(&sniffing) {
            json!({ "enabled": true, "destOverride": ["fakedns"], "metadataOnly": true })
        } else {
            json!({ "enabled": false })
        };
        rules = divide(rules, choice, here, &places);
        // Помощники в счёт не идут, удалённые программы Windows — тоже. Про удалённые на Android
        // знает `:vpn`.
        let here = |id: &&String| {
            here.platform == Platform::Android || !conditions(id, here.packages).is_empty()
        };
        let apps = choice.apps.iter().filter(here);
        let apps = apps.map(|id| choice.places.get(id));
        done.apps = Some(tally(choice.mode, apps, &places));
        for rule in &mut owner {
            if let Some(Value::Array(tags)) = rule.get_mut("inboundTag") {
                for tag in tags.iter_mut().filter(|tag| *tag == TUN_TAG) {
                    *tag = json!(ENTRY_TAG);
                }
            }
        }
    }
    // Правила локаций — раньше главных: у тех нет метки входа, и они поймали бы и чужое.
    rules.extend(own);
    rules.extend(owner);
    config["routing"]["rules"] = Value::Array(rules);
    add_outbounds(config, here, divides, &sniffing);
    Ok(done)
}

/// Браузер спрашивает у DNS и ключ, которым прячет имя сайта (ECH, запись HTTPS). Спрятанное имя
/// не увидит и ядро, и выбранный сайт пошёл бы не туда. Без ответа браузер открывает сайт
/// обычным способом.
fn quiet_dns(config: &mut Value) {
    let outbounds = config["outbounds"].as_array_mut();
    let dns = outbounds
        .into_iter()
        .flatten()
        .find(|o| o["tag"] == DNS_OUTBOUND_TAG);
    if let Some(Value::Array(rules)) = dns.and_then(|dns| dns.pointer_mut("/settings/rules")) {
        rules.insert(0, json!({ "qType": "64-65", "action": "return" }));
    }
}

/// Правила входа, когда программы идут разными дорогами. `service` — служебные, они уже есть.
fn divide(
    service: Vec<Value>,
    choice: &Choice,
    here: &Here,
    places: &BTreeMap<String, Place>,
) -> Vec<Value> {
    // DNS у всех программ общий, из подписки. Своё правило для него ставит подготовка; если DNS
    // владелец настроил сам, запросы идут по его правилам, мимо службы.
    let ours = |rule: &Value| rule["outboundTag"] == DNS_OUTBOUND_TAG;
    let spare = spare(here, &service).is_some();
    let mut rules = Vec::new();
    for mut rule in service {
        if spare && ours(&rule) {
            rule["ip"] = json!([SPARE_DNS]);
        }
        rules.push(rule);
    }
    if spare {
        // По TCP спрашивают то, что не поместилось в обычный ответ: это редкость, и служба тут
        // только мешала бы.
        rules.push(rule(
            json!({ "network": "tcp", "port": "53" }),
            DNS_OUTBOUND_TAG,
        ));
    }
    let dns = if spare { SPARE_TAG } else { ENTRY_TAG };
    rules.push(rule(json!({ "port": "53" }), dns));
    let entries = places.iter().map(|(id, p)| (id.as_str(), p.entry.as_str()));
    rules.extend(split_rules(choice, here, &entries.collect()));
    rules
}

/// Запасной DNS службы нужен, только если порт 53 перехватываем мы, а не владелец.
fn spare<'a>(here: &Here<'a>, rules: &[Value]) -> Option<&'a Spare> {
    let ours = rules.iter().any(|r| r["outboundTag"] == DNS_OUTBOUND_TAG);
    here.spare.filter(|_| ours)
}

/// Выходы, на которые ссылаются наши правила.
fn add_outbounds(config: &mut Value, here: &Here, divides: bool, sniffing: &Value) {
    let loopback = |tag: &str| {
        json!({ "tag": tag, "protocol": "loopback",
            "settings": { "inboundTag": tag, "sniffing": sniffing } })
    };
    let mut outbounds = vec![
        // IPv6 в туннеле нет, поэтому и адреса нужны только IPv4. Имя здесь бывает лишь
        // при fakedns, и узнаёт его раздел dns из подписки. Запрет на порт 53 действует на каждый
        // пакет: ядро помнит дорогу порта ещё несколько минут, и Windows может отдать его под DNS.
        json!({ "tag": DIRECT_TAG, "protocol": "freedom",
            "settings": { "domainStrategy": "ForceIPv4",
                "firewall": [{ "action": "block", "port": "53" }] } }),
    ];
    if divides {
        outbounds.push(loopback(ENTRY_TAG));
    }
    let rules = config["routing"]["rules"].as_array();
    if rules.is_some_and(|rules| rules.iter().any(|r| r["outboundTag"] == OWN_ENTRY)) {
        outbounds.push(loopback(OWN_ENTRY));
    }
    let spare = spare(here, rules.map_or(&[], Vec::as_slice)).filter(|_| divides);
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
            ..Here::bare(Platform::Windows)
        };
        match apply(config, choice, &here) {
            Ok(done) => done.apps,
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
                count: 2,
                placed: 0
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
                    (json!([helper, steam]), json!(to))
                ]
            );
            let (count, list) = look(mode, &[r"D:\Steam\", GAME]);
            assert_eq!(count, Some(2));
            assert_eq!(
                list,
                [
                    (json!([game]), json!(to)),
                    (json!([games]), json!(other)),
                    (json!([helper, steam]), json!(to))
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
            ..Here::bare(Platform::Windows)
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
                    Err(SplitError::Tags),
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

    // ------------------------------------------------------------ сайты и свои локации

    /// Конфиг с выбором: главный сервер — `main`, своя локация — `pl`.
    fn with_places(choice: &Choice, platform: Platform) -> (Value, Done) {
        let ready = |source: &Value| {
            let aliases = Default::default();
            match prepare(source, platform, &GeoBases::default(), &aliases) {
                Ok(p) => p.config.expose().clone(),
                Err(e) => panic!("prepare: {e}"),
            }
        };
        let mut source = source();
        if let Some(list) = source["outbounds"].as_array_mut() {
            list.push(json!({ "tag": "block", "protocol": "blackhole" }));
        }
        if let Some(rules) = source["routing"]["rules"].as_array_mut() {
            rules.insert(
                0,
                json!({ "type": "field", "domain": ["domain:ads.com"], "outboundTag": "block" }),
            );
        }
        let mut config = ready(&source);
        let places = [("pl".to_string(), config.clone())].into();
        let (packages, hosts) = (packages(), ["check.com".to_string()]);
        let here = Here {
            home: HOME,
            packages: &packages,
            server: "main",
            places: &places,
            hosts: &hosts,
            ..Here::bare(platform)
        };
        match apply(&mut config, choice, &here) {
            Ok(done) => (config, done),
            Err(e) => panic!("apply: {e}"),
        }
    }

    fn placed(mut choice: Choice, places: &[(&str, &str)]) -> Choice {
        choice.places = places
            .iter()
            .map(|(id, server)| (id.to_string(), server.to_string()))
            .collect();
        choice
    }

    fn sites(mode: Mode, sites: &[&str], places: &[(&str, &str)]) -> crate::sites::Picks {
        crate::sites::Picks {
            mode,
            sites: sites.iter().map(ToString::to_string).collect(),
            places: placed(Choice::default(), places).places,
        }
    }

    /// Куда ведёт правило и чем оно ограничено.
    fn brief(config: &Value) -> Vec<(String, String)> {
        let text = |v: &Value| match v {
            Value::String(s) => s.clone(),
            Value::Array(list) => list
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(","),
            _ => String::new(),
        };
        rules(config)
            .iter()
            .map(|rule| {
                let to = ["outboundTag", "balancerTag"].map(|k| text(&rule[k]));
                (text(&rule["inboundTag"]), to.concat())
            })
            .collect()
    }

    #[test]
    fn a_program_goes_through_its_own_place() {
        const BANK: &str = "Bank_8wekyb3d8bbwe";
        const APP: &str = r"D:\Tools\app.exe";
        let apps = choice(Mode::Except, &[r"D:\Steam\", BANK, APP]);
        let apps = placed(apps, &[(BANK, "pl"), (APP, "main")]);
        let (config, done) = with_places(&apps, Platform::Windows);
        assert_eq!(
            done.apps.map(|s| (s.count, s.placed)),
            Some((3, 2)),
            "мимо VPN идёт одна"
        );
        let to = |program: &str| {
            let found = rules(&config).into_iter().find(|rule| {
                let list = rule["process"].as_array();
                list.is_some_and(|l| l.contains(&json!(program)))
            });
            found.map_or(Value::Null, |rule| rule["outboundTag"].clone())
        };
        assert_eq!(to("D:/Steam/"), DIRECT_TAG);
        assert_eq!(
            to("C:/Program Files/WindowsApps/Bank_1.1.0.0_x64__8wekyb3d8bbwe/"),
            "abs-place-0"
        );
        assert_eq!(to("D:/Tools/app.exe"), OWN_ENTRY);
        assert_eq!(outbound(&config, OWN_ENTRY)["protocol"], "loopback");
        // Правила локации — раньше главных: у тех нет метки входа.
        let brief = brief(&config);
        let last_own = brief.iter().rposition(|(from, _)| from == "abs-place-0");
        let first_main = brief.iter().position(|(from, _)| from.is_empty());
        assert!(last_own.is_some() && last_own < first_main, "{brief:?}");
    }

    /// Локации больше нет в подписке: программа остаётся в VPN в обоих режимах.
    #[test]
    fn a_missing_place_never_opens_the_way_out() {
        for mode in [Mode::Except, Mode::Only] {
            let apps = placed(choice(mode, &[r"D:\Steam\"]), &[(r"D:\Steam\", "gone")]);
            let (config, done) = with_places(&apps, Platform::Windows);
            let count = u32::from(mode == Mode::Only);
            assert_eq!(
                done.apps,
                Some(Split {
                    mode,
                    count,
                    placed: 0
                })
            );
            let rule = rules(&config)
                .into_iter()
                .find(|rule| rule["process"] == json!(["D:/Steam/"]));
            assert_eq!(
                rule.map(|r| r["outboundTag"].clone()),
                Some(json!(ENTRY_TAG))
            );
        }
        let gone = Choice {
            sites: sites(Mode::Except, &["ozon"], &[("ozon", "gone")]),
            ..Choice::default()
        };
        let (config, _) = with_places(&gone, Platform::Windows);
        let rule = rules(&config)
            .into_iter()
            .find(|rule| rule["domain"].to_string().contains("domain:ozon.ru"));
        assert_eq!(rule.map(|r| r["balancerTag"].clone()), Some(json!("auto")));
        assert!(
            !brief(&config).iter().any(|(_, to)| to == DIRECT_TAG),
            "мимо VPN не идёт ничего"
        );
    }

    /// У программы своя локация, а отмечены ещё и сайты. Не узнало ядро программу или локации
    /// больше нет — соединение идёт через главный сервер: «Только выбранные» сайты увели бы его
    /// мимо VPN.
    #[test]
    fn an_unknown_program_does_not_follow_the_sites() {
        for platform in [Platform::Windows, Platform::Android] {
            for (mode, place) in [
                (Mode::Except, "pl"),
                (Mode::Only, "pl"),
                (Mode::Except, "gone"),
                (Mode::Only, "gone"),
            ] {
                let id = match platform {
                    Platform::Windows => r"D:\Tools\app.exe",
                    Platform::Android => "com.example.app",
                };
                let mut both = placed(choice(mode, &[id]), &[(id, place)]);
                let to = |config: &Value, program: &str| {
                    let found = rules(config).into_iter().find(|rule| {
                        rule["inboundTag"] == json!([TUN_TAG])
                            && rule["port"] != "53"
                            && rule["ip"].is_null()
                            && (rule["process"].is_null()
                                || rule["process"].to_string().contains(program))
                    });
                    found.map_or(Value::Null, |rule| rule["outboundTag"].clone())
                };
                let (name, unknown, other) = match platform {
                    Platform::Windows => ("D:/Tools/app.exe", "нет такой", "\"E:/\""),
                    Platform::Android => ("com.example.app", "\"-1\"", "нет такой"),
                };
                let label = format!("{platform:?} {mode:?} {place}");

                // Сайтов нет: неузнанное идёт через VPN, как и раньше.
                let (config, _) = with_places(&both, platform);
                assert_eq!(to(&config, unknown), ENTRY_TAG, "{label}");
                assert!(outbound(&config, OWN_ENTRY).is_null(), "{label}");

                both.sites = sites(Mode::Only, &["youtube"], &[]);
                let (config, _) = with_places(&both, platform);
                assert_eq!(to(&config, unknown), OWN_ENTRY, "{label}");
                assert_eq!(outbound(&config, OWN_ENTRY)["protocol"], "loopback");
                let own = if place == "pl" {
                    "abs-place-0"
                } else {
                    OWN_ENTRY
                };
                assert_eq!(to(&config, name), own, "{label}");
                // Остальные программы сайтам подчиняются.
                if platform == Platform::Android || mode == Mode::Except {
                    assert_eq!(to(&config, other), ENTRY_TAG, "{label}");
                }
            }
        }
    }

    /// Сайты стоят после блокировок владельца и раньше его списков, DNS главного конфига — первым.
    #[test]
    fn chosen_sites_stand_between_blocks_and_lists() {
        let picks = sites(Mode::Except, &["ozon", "youtube"], &[("youtube", "pl")]);
        let only_sites = Choice {
            sites: picks.clone(),
            ..Choice::default()
        };
        let (config, done) = with_places(&only_sites, Platform::Windows);
        assert_eq!(done.apps, None);
        assert_eq!(done.sites.map(|s| (s.count, s.placed)), Some((2, 1)));
        let brief = brief(&config);
        let at = |to: &str| brief.iter().position(|(_, t)| t == to);
        assert_eq!(at(DNS_OUTBOUND_TAG), Some(0));
        assert!(at("block") < at(DIRECT_TAG) && at(DIRECT_TAG) < at("direct"));
        assert!(at("block") < at("abs-p0-auto") && at("abs-p0-auto") < at("direct"));
        // Приложений у локации нет — её правилам в конфиге делать нечего.
        assert!(!config.to_string().contains("abs-place-0"), "{brief:?}");
        // Сниффинг остался у входа: без него имён сайтов не видно.
        assert_eq!(config["inbounds"][0]["sniffing"]["enabled"], true);
        // Спрятать имя сайта браузер не может: ключа для этого DNS не даёт.
        assert_eq!(
            outbound(&config, DNS_OUTBOUND_TAG)["settings"]["rules"][0],
            json!({ "qType": "64-65", "action": "return" })
        );

        // Вместе с программами сайты действуют на те, что идут через VPN.
        let both = Choice {
            sites: picks,
            ..choice(Mode::Except, &[r"D:\Steam\"])
        };
        let (config, done) = with_places(&both, Platform::Windows);
        assert!(done.apps.is_some() && done.sites.is_some());
        let site = rules(&config)
            .into_iter()
            .find(|rule| rule["domain"].to_string().contains("domain:ozon.ru"));
        assert_eq!(
            site.map(|r| (r["inboundTag"].clone(), r["outboundTag"].clone())),
            Some((json!([ENTRY_TAG]), json!(DIRECT_TAG)))
        );
        let text = config["outbounds"].to_string();
        assert_eq!(
            text.matches(&format!("\"tag\":\"{DIRECT_TAG}\"")).count(),
            1
        );
    }

    /// «Только выбранные» сайты: остальное — мимо VPN, а проверка связи — всегда через него.
    #[test]
    fn only_chosen_sites_go_through_the_vpn() {
        let only = Choice {
            sites: sites(Mode::Only, &["youtube"], &[]),
            ..Choice::default()
        };
        let (config, _) = with_places(&only, Platform::Windows);
        let list = rules(&config);
        let ours: Vec<&Value> = list
            .iter()
            .filter(|rule| rule["inboundTag"] == json!([TUN_TAG]))
            .collect();
        assert_eq!(
            ours.last().map(|r| (&r["network"], &r["outboundTag"])),
            Some((&json!("tcp,udp"), &json!(DIRECT_TAG)))
        );
        let check = ours
            .iter()
            .find(|r| r["domain"].to_string().contains("full:check.com"));
        assert_eq!(check.map(|r| &r["balancerTag"]), Some(&json!("auto")));
    }

    /// На Android программы мимо VPN сюда не попадают, а локацию ядро узнаёт по номеру программы.
    #[test]
    fn android_marks_the_programs() {
        let apps = placed(
            choice(Mode::Except, &["ru.bank", "org.messenger"]),
            &[("org.messenger", "pl")],
        );
        let (config, done) = with_places(&apps, Platform::Android);
        assert_eq!(done.apps.map(|s| (s.count, s.placed)), Some((2, 1)));
        let list = rules(&config);
        let marked = list
            .iter()
            .find(|r| r["process"] == json!(["__ABS_UID_org.messenger__"]));
        assert_eq!(
            marked.map(|r| &r["outboundTag"]),
            Some(&json!("abs-place-0"))
        );
        assert!(!config.to_string().contains("ru.bank"));
        // Пробы шифрованного DNS по-прежнему закрыты раньше всего.
        assert_eq!(list[0]["outboundTag"], ANDROID_BLOCK_TAG);
        // Своих локаций нет — ядро программами не занимается.
        let plain = choice(Mode::Except, &["ru.bank"]);
        let (config, done) = with_places(&plain, Platform::Android);
        assert!(done.is_empty() && !config.to_string().contains(ENTRY_TAG));
    }
}
