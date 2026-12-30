//! Выбор человека на настоящем ядре: программы, сайты и свои локации (`docs/core.md`,
//! «Приложения», «Сайты», «Свои локации»). Всё происходит внутри компьютера.
#![cfg(windows)]

mod common;

use std::io::Write as _;
use std::path::Path;
use std::process::Command;

use abs_core::prepare::{Platform, prepare};
use abs_core::routing::apply;
use common::*;
use serde_json::Value;

fn chosen(mode: abs_core::apps::Mode, apps: &[&str]) -> abs_core::apps::Choice {
    abs_core::apps::Choice {
        mode,
        apps: apps.iter().map(ToString::to_string).collect(),
        ..Default::default()
    }
}

fn with_split(config: &mut Value, choice: &abs_core::apps::Choice, home: &str) {
    split_with(config, choice, home, true);
}

/// `detour` — Windows спрашивает DNS через службу; иначе прямо у раздела `dns`.
fn split_with(config: &mut Value, choice: &abs_core::apps::Choice, home: &str, detour: bool) {
    use abs_core::split::{Here, Package, Spare};
    assert!(choice.valid_programs(), "{choice:?}");
    let packages = [Package {
        path: r"C:\Program Files\WindowsApps\Bank_1.0.0.0_x64__8wekyb3d8bbwe".into(),
        real: Some(r"C:\XboxGames\Bank\Content".into()),
    }];
    let spare = Spare {
        port: 9,
        password: abs_core::Secret::new("password".into()),
    };
    let here = Here {
        home,
        packages: &packages,
        spare: detour.then_some(&spare),
        ..Here::bare(Platform::Windows)
    };
    match abs_core::split::apply(config, choice, &here) {
        Ok(done) if done.is_empty() => panic!("выбор пуст"),
        Ok(_) => {}
        Err(e) => panic!("выбор не применился: {e}"),
    }
}

/// С выбором программ ядро принимает конфиг каждого сервера: режимы чередуются, DNS — обеими
/// дорогами.
#[test]
fn xray_accepts_every_config_with_chosen_programs() {
    use abs_core::apps::Mode;
    let (app, geo) = (app(), geo());
    let mut jobs = Vec::new();
    for (name, text) in subscriptions() {
        for (index, source) in items(&text).iter().enumerate() {
            let source = &apply(source, &app);
            let Ok(prepared) = prepare(source, Platform::Windows, &geo, &app.geo_aliases) else {
                continue;
            };
            let config = prepared.config.expose();
            // Заголовки секций — заглушки: в ядро они не уходят.
            if config["outbounds"].as_array().is_none_or(Vec::is_empty) {
                continue;
            }
            let mode = if index % 2 == 0 {
                Mode::Except
            } else {
                Mode::Only
            };
            let apps = [r"D:\Steam\", r"D:\Tools\app.exe", "Bank_8wekyb3d8bbwe"];
            let choice = abs_core::apps::Choice {
                helpers: [r"C:\Users\U\AppData\Roaming\Steam\".to_string()].into(),
                apart: [r"D:\Steam\steamapps\common\".to_string()].into(),
                ..chosen(mode, &apps)
            };
            for detour in [true, false] {
                let mut config = config.clone();
                split_with(&mut config, &choice, r"C:\Program Files\ABS VPN\", detour);
                let name = format!("{name}[{index}] {mode:?}, через службу: {detour}");
                jobs.push((name, config.to_string()));
            }
        }
    }
    assert!(jobs.len() > 10, "мало серверов в samples: {}", jobs.len());
    let failures = rejected(jobs);
    assert!(failures.is_empty(), "ядро отклонило: {failures:?}");
}

/// Сервер, который отвечает своим именем: HTTP по TCP и просто строкой по UDP. Порт у обоих один.
fn named_server(name: &'static str) -> u16 {
    use std::io::Read as _;
    let (tcp, udp) = loop {
        let Ok(tcp) = std::net::TcpListener::bind("127.0.0.1:0") else {
            panic!("tcp")
        };
        let port = tcp.local_addr().map_or(0, |a| a.port());
        if let Ok(udp) = std::net::UdpSocket::bind(("127.0.0.1", port)) {
            break (tcp, udp);
        }
    };
    let port = tcp.local_addr().map_or(0, |a| a.port());
    std::thread::spawn(move || {
        for mut stream in tcp.incoming().flatten() {
            let _ = stream.read(&mut [0u8; 1024]);
            let _ = write!(stream, "HTTP/1.0 200 OK\r\n\r\n{name}");
        }
    });
    std::thread::spawn(move || {
        let mut buffer = [0u8; 100];
        while let Ok((_, from)) = udp.recv_from(&mut buffer) {
            let _ = udp.send_to(name.as_bytes(), from);
        }
    });
    port
}

/// Что ответили этой программе: по TCP и по UDP.
fn asked_by_us(port: u16) -> (String, String) {
    use std::io::Read as _;
    let time = Some(std::time::Duration::from_secs(5));
    let mut tcp = String::new();
    if let Ok(mut stream) = std::net::TcpStream::connect(("127.0.0.1", port)) {
        let _ = stream.set_read_timeout(time);
        let _ = stream.write_all(b"GET / HTTP/1.0\r\nHost: example.com\r\n\r\n");
        let _ = stream.read_to_string(&mut tcp);
    }
    let mut buffer = [0u8; 100];
    let udp = std::net::UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| {
            socket.set_read_timeout(time)?;
            socket.send_to(b"?", ("127.0.0.1", port))?;
            socket.recv(&mut buffer)
        })
        .map(|len| String::from_utf8_lossy(&buffer[..len]).into_owned());
    let tcp = tcp.rsplit('\n').next().unwrap_or_default().to_string();
    (tcp, udp.unwrap_or_default())
}

/// То же, но спрашивает другая программа.
fn asked_by_curl(port: u16) -> String {
    let curl =
        Path::new(&std::env::var("SystemRoot").unwrap_or_default()).join("System32/curl.exe");
    Command::new(curl)
        .args(["-s", "-m", "5", "--noproxy", "*"])
        .arg(format!("http://127.0.0.1:{port}/"))
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default()
}

/// Настоящее ядро отличает одну программу от другой и отправляет их разными путями: «напрямую»
/// и «через VPN» — два сервера на этом компьютере. Вместо TUN — вход на 127.0.0.1: программу
/// по соединению ядро ищет в обоих случаях одинаково.
#[test]
fn xray_tells_programs_apart() {
    use abs_core::apps::{Choice, Mode};
    use serde_json::json;

    let Some(us) = std::env::current_exe()
        .and_then(|exe| exe.canonicalize())
        .ok()
        .and_then(|exe| Some(exe.to_str()?.trim_start_matches(r"\\?\").to_string()))
    else {
        panic!("путь теста")
    };
    let folder = us[..=us.rfind('\\').unwrap_or(0)].to_string();
    let other = r"C:\Program Files\ABS VPN\";
    let (direct, vpn) = (named_server("direct"), named_server("vpn"));
    let source = json!({
        "inbounds": [{ "tag": "socks", "protocol": "socks",
            "sniffing": { "enabled": true, "destOverride": ["http", "tls"], "routeOnly": true } }],
        "outbounds": [
            { "tag": "other", "protocol": "blackhole" },
            { "tag": "proxy", "protocol": "freedom", "settings": { "redirect": format!("127.0.0.1:{vpn}") } },
        ],
        "dns": { "servers": ["1.1.1.1"] },
        // Правило по имени сайта: сниффинг у программ с VPN работает.
        "routing": { "rules": [
            { "type": "field", "domain": ["full:example.com"], "outboundTag": "proxy" },
            { "type": "field", "inboundTag": ["socks"], "network": "udp", "outboundTag": "proxy" },
            { "type": "field", "ip": ["127.0.0.0/8"], "network": "tcp", "outboundTag": "proxy" },
        ] },
    });
    let above = &folder[..=folder.trim_end_matches('\\').rfind('\\').unwrap_or(0)];
    let nowhere = r"D:\Nowhere\app.exe";
    let helper = |mode| Choice {
        helpers: [folder.clone()].into(),
        ..chosen(mode, &[nowhere])
    };
    let game = |mode, apps: &[&str]| Choice {
        apart: [folder.clone()].into(),
        ..chosen(mode, apps)
    };
    let cases = [
        (chosen(Mode::Except, &[&us]), other, "direct", "vpn"),
        (chosen(Mode::Except, &[&folder]), other, "direct", "vpn"),
        (chosen(Mode::Only, &[&us]), other, "vpn", "direct"),
        (chosen(Mode::Only, &[&folder]), other, "vpn", "direct"),
        // Свою папку мимо VPN не выпускаем, даже если её выбрали.
        (chosen(Mode::Except, &[&us]), folder.as_str(), "vpn", "vpn"),
        // Выбрана программа, которой здесь нет.
        (chosen(Mode::Except, &[nowhere]), other, "vpn", "vpn"),
        (chosen(Mode::Only, &[nowhere]), other, "direct", "direct"),
        // Мы — помощник выбранной программы: дорога у нас та же, что у неё.
        (helper(Mode::Except), other, "direct", "vpn"),
        (helper(Mode::Only), other, "vpn", "direct"),
        // Мы — игра внутри выбранного магазина: пока её саму не отметили, выбор не про нас.
        (game(Mode::Except, &[above]), other, "vpn", "vpn"),
        (game(Mode::Only, &[above]), other, "direct", "direct"),
        (game(Mode::Except, &[above, &us]), other, "direct", "vpn"),
        (game(Mode::Only, &[above, &us]), other, "vpn", "direct"),
    ];
    std::thread::scope(|scope| {
        for (choice, home, ours, curls) in &cases {
            let (home, ours, curls) = (*home, *ours, *curls);
            let (source, geo, aliases) = (&source, geo(), app().geo_aliases);
            scope.spawn(move || {
                let start = || {
                    let port = free_port();
                    let entry = json!({ "tag": abs_core::prepare::TUN_TAG, "listen": "127.0.0.1",
                        "port": port, "protocol": "dokodemo-door",
                        "settings": { "address": "127.0.0.1", "port": direct, "network": "tcp,udp" } });
                    let prepared =
                        abs_core::prepare::prepare_with_inbound(source, entry, &geo, &aliases);
                    let Ok(prepared) = prepared else {
                        panic!("prepare")
                    };
                    let mut config = prepared.config.expose().clone();
                    with_split(&mut config, choice, home);
                    let mut xray = run_xray(&config);
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
                    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
                        // Порт успел занять кто-то другой: ядро сразу закрылось.
                        if !matches!(xray.0.try_wait(), Ok(None)) {
                            return None;
                        }
                        assert!(std::time::Instant::now() < deadline, "ядро не запустилось");
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    Some((xray, port))
                };
                let Some((_xray, port)) = (0..5).find_map(|_| start()) else {
                    panic!("ядро не запустилось пять раз подряд")
                };
                let label = format!("{choice:?}");
                assert_eq!(asked_by_us(port), (ours.into(), ours.into()), "{label}");
                assert_eq!(asked_by_curl(port), curls, "curl, {label}");
            });
        }
    });
}

// ---------------------------------------------------------------- сайты и свои локации

/// Выбор сайтов: «id» или «id → локация».
fn picks(mode: abs_core::apps::Mode, sites: &[&str]) -> abs_core::sites::Picks {
    let mut picks = abs_core::sites::Picks {
        mode,
        ..Default::default()
    };
    for site in sites {
        let (id, place) = site
            .split_once('>')
            .map_or((*site, None), |(a, b)| (a, Some(b)));
        picks.sites.insert(id.to_string());
        if let Some(place) = place {
            picks.places.insert(id.to_string(), place.to_string());
        }
    }
    assert!(picks.is_valid(), "{sites:?}");
    picks
}

/// Ставит выбор в подготовленный конфиг. Главный сервер — `main`, локации — в `places`.
fn choose(
    config: &mut Value,
    choice: &abs_core::apps::Choice,
    places: &std::collections::BTreeMap<String, Value>,
    platform: Platform,
) {
    use abs_core::split::Here;
    let here = Here {
        home: r"C:\Program Files\ABS VPN\",
        server: "main",
        places,
        hosts: &app().own_hosts(),
        ..Here::bare(platform)
    };
    match abs_core::split::apply(config, choice, &here) {
        Ok(done) => assert!(!done.is_empty(), "выбор пуст"),
        Err(e) => panic!("выбор не применился: {e}"),
    }
}

/// Любые два сервера подписки уживаются в одном конфиге: сайты, программы и локации вместе, на
/// обеих платформах.
#[test]
fn xray_accepts_every_place_in_every_config() {
    use abs_core::apps::{Choice, Mode};
    let (app, geo) = (app(), geo());
    let mut jobs = Vec::new();
    for (name, text) in subscriptions() {
        for platform in [Platform::Windows, Platform::Android] {
            let ready: Vec<Value> = items(&text)
                .iter()
                .filter_map(|source| {
                    prepare(&apply(source, &app), platform, &geo, &app.geo_aliases).ok()
                })
                .map(|prepared| prepared.config.expose().clone())
                .filter(|config| {
                    config["outbounds"]
                        .as_array()
                        .is_some_and(|o| !o.is_empty())
                })
                .collect();
            for (index, config) in ready.iter().enumerate() {
                let near = |step: usize| ready[(index + step) % ready.len()].clone();
                let places = [("s1".to_string(), near(1)), ("s2".to_string(), near(7))].into();
                let mode = [Mode::Except, Mode::Only][index % 2];
                let (id, other) = match platform {
                    Platform::Windows => (r"D:\Steam\", r"D:\Tools\app.exe"),
                    Platform::Android => ("org.telegram.messenger", "ru.bank"),
                };
                let choice = Choice {
                    sites: picks(
                        mode,
                        &[
                            "google",
                            "gemini>s1",
                            "whatsapp>s2",
                            "telegram",
                            "a.com>main",
                        ],
                    ),
                    places: [(id.to_string(), "s1".to_string())].into(),
                    ..chosen(mode, &[id, other])
                };
                let mut config = config.clone();
                choose(&mut config, &choice, &places, platform);
                jobs.push((
                    format!("{name}[{index}] {platform:?} {mode:?}"),
                    config.to_string(),
                ));
            }
        }
    }
    assert!(jobs.len() > 20, "мало серверов в samples: {}", jobs.len());
    let failures = rejected(jobs);
    assert!(failures.is_empty(), "ядро отклонило: {failures:?}");
}

/// Подписка из одного сервера: всё, что идёт через VPN, приходит на `port` этого компьютера
/// (см. `stand_in`).
fn server(port: u16, dns: &Value) -> Value {
    use serde_json::json;
    json!({
        "inbounds": [{ "tag": "socks", "protocol": "socks",
            "sniffing": { "enabled": true, "destOverride": ["http", "tls"], "routeOnly": true } }],
        "outbounds": [
            { "tag": "proxy-1", "protocol": "socks", "settings": { "address": "127.0.0.1", "port": port } },
            { "tag": "direct", "protocol": "freedom",
                "settings": { "finalRules": [{ "action": "allow", "network": "tcp,udp", "ip": ["127.0.0.0/8"] }] } },
            { "tag": "block", "protocol": "blackhole" },
        ],
        "dns": dns,
        "routing": {
            "balancers": [{ "tag": "auto", "selector": ["proxy"] }],
            "rules": [
                { "type": "field", "domain": ["domain:ads.example"], "outboundTag": "block" },
                { "type": "field", "domain": ["domain:shop.example"], "outboundTag": "direct" },
                { "type": "field", "inboundTag": ["socks"], "network": "tcp,udp", "balancerTag": "auto" },
            ],
        },
    })
}

/// Настоящих серверов в тестах нет: в готовом конфиге на их место встаёт выход, который отдаёт
/// соединение прямо на порт. Правила к этому времени уже собраны.
fn stand_in(config: &mut Value) {
    let outbounds = config["outbounds"].as_array_mut().into_iter().flatten();
    for outbound in outbounds.filter(|o| o["protocol"] == "socks") {
        let to = format!("127.0.0.1:{}", outbound["settings"]["port"]);
        outbound["protocol"] = "freedom".into();
        outbound["settings"] = serde_json::json!({ "redirect": to,
            "finalRules": [{ "action": "allow", "network": "tcp,udp", "ip": ["127.0.0.0/8"] }] });
    }
}

/// Запускает ядро с выбором: главный сервер и одна локация `pl`. Вход вместо TUN — `entry`.
fn start(
    entry: &dyn Fn(u16) -> Value,
    main: &Value,
    place: &Value,
    choice: &abs_core::apps::Choice,
) -> (Running, u16) {
    let ready = |source: &Value, port: u16| {
        let (geo, aliases) = (geo(), app().geo_aliases);
        match abs_core::prepare::prepare_with_inbound(source, entry(port), &geo, &aliases) {
            Ok(prepared) => prepared.config.expose().clone(),
            Err(e) => panic!("prepare: {e}"),
        }
    };
    let mut why = String::new();
    for _ in 0..5 {
        let port = free_port();
        let mut config = ready(main, port);
        let places = [("pl".to_string(), ready(place, port))].into();
        choose(&mut config, choice, &places, Platform::Windows);
        stand_in(&mut config);
        let mut xray = run_xray(&config);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while std::time::Instant::now() < deadline {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return (xray, port);
            }
            // Порт успел занять кто-то другой: ядро сразу закрылось.
            if !matches!(xray.0.try_wait(), Ok(None)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        why = verdict(&config);
    }
    panic!("ядро не запустилось пять раз подряд: {why}")
}

/// Настоящее ядро ведёт сайты туда, куда велел человек. Чей ответ пришёл — туда соединение и ушло.
#[test]
fn xray_sends_sites_their_own_way() {
    use abs_core::apps::{Choice, Mode};
    use serde_json::json;

    let (direct, vpn, pl) = (
        named_server("direct"),
        named_server("vpn"),
        named_server("pl"),
    );
    let dns = json!({ "servers": ["1.1.1.1"] });
    let (main, place) = (server(vpn, &dns), server(pl, &dns));
    // Ядро сравнивает путь с настоящим, поэтому буквы нужны те же: «Windows», а не «WINDOWS».
    let curl = std::env::var("SystemRoot").unwrap_or_default() + r"\System32\curl.exe";
    let curl = std::fs::canonicalize(curl).unwrap_or_default();
    let curl = curl
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();
    let just = |mode, sites: &[&str]| Choice {
        sites: picks(mode, sites),
        ..Choice::default()
    };
    let app = |mode, app: &str, place: Option<&str>, sites| Choice {
        places: place
            .map(|place| (app.to_string(), place.to_string()))
            .into_iter()
            .collect(),
        sites,
        ..chosen(mode, &[app])
    };
    let mixed = [
        "google",
        "gemini>pl",
        "whatsapp>pl",
        "own.example",
        "ads.example",
        "deep.own.example>pl",
    ];
    // Адреса: `-` — сайт на этом компьютере; иначе — сеть Meta и Telegram, имени в соединении нет.
    let cases: Vec<(Choice, Vec<(&str, &str)>)> = vec![
        (
            just(Mode::Except, &mixed),
            vec![
                ("mail.google.com", "direct"),
                ("gemini.google.com", "pl"),
                ("www.youtube.com", "vpn"),
                // Проверка связи и подписка — всегда через VPN, хотя Google отмечен.
                ("www.gstatic.com", "vpn"),
                ("own.example", "direct"),
                ("a.own.example", "direct"),
                ("a.deep.own.example", "pl"),
                ("other.example", "vpn"),
                // Правила владельца на месте: реклама закрыта, даже если её отметили.
                ("ads.example", ""),
                ("shop.example", "direct"),
                // Звонок WhatsApp имени не называет, а у Instagram те же адреса, но имя есть.
                ("@157.240.0.60", "pl"),
                ("www.instagram.com@157.240.0.60", "vpn"),
                ("web.whatsapp.com@157.240.0.60", "pl"),
                ("@149.154.167.51", "vpn"),
            ],
        ),
        (
            just(
                Mode::Only,
                &["youtube", "gemini>pl", "telegram", "shop.example"],
            ),
            vec![
                ("www.youtube.com", "vpn"),
                ("gemini.google.com", "pl"),
                ("www.google.com", "direct"),
                ("other.example", "direct"),
                ("www.gstatic.com", "vpn"),
                // Отметил — значит через VPN, хотя у владельца этот сайт идёт напрямую.
                ("shop.example", "vpn"),
                ("@149.154.167.51", "vpn"),
                // Windows сама шифрует DNS до этого адреса.
                ("@1.1.1.1", "vpn"),
            ],
        ),
        // Локация пропала из подписки: сайт остаётся в VPN.
        (
            just(Mode::Except, &["google>gone"]),
            vec![("mail.google.com", "vpn")],
        ),
        // Локация — тот же сервер, что и главный.
        (
            just(Mode::Except, &["shop.example>main"]),
            vec![("shop.example", "vpn"), ("other.example", "vpn")],
        ),
        // Выбор приложения сильнее выбора сайтов.
        (
            app(
                Mode::Except,
                &curl,
                Some("pl"),
                picks(Mode::Except, &["own.example"]),
            ),
            vec![
                ("own.example", "pl"),
                ("other.example", "pl"),
                ("shop.example", "direct"),
                ("ads.example", ""),
            ],
        ),
        (
            app(
                Mode::Except,
                &curl,
                Some("main"),
                picks(Mode::Except, &["own.example"]),
            ),
            vec![("own.example", "vpn"), ("shop.example", "direct")],
        ),
        (
            app(
                Mode::Except,
                &curl,
                Some("gone"),
                picks(Mode::Except, &["own.example"]),
            ),
            vec![("other.example", "vpn"), ("own.example", "vpn")],
        ),
        // Локации приложения больше нет: выбор сайтов не уводит его мимо VPN.
        (
            app(
                Mode::Except,
                &curl,
                Some("gone"),
                picks(Mode::Only, &["youtube"]),
            ),
            vec![("other.example", "vpn"), ("shop.example", "direct")],
        ),
        (
            app(
                Mode::Except,
                &curl,
                None,
                picks(Mode::Only, &["own.example"]),
            ),
            vec![("own.example", "direct"), ("ads.example", "direct")],
        ),
        // Приложение идёт через VPN — его сайты делятся.
        (
            app(
                Mode::Only,
                &curl,
                None,
                picks(Mode::Only, &["own.example>pl", "youtube"]),
            ),
            vec![
                ("own.example", "pl"),
                ("www.youtube.com", "vpn"),
                ("other.example", "direct"),
            ],
        ),
        (
            app(
                Mode::Only,
                r"D:\Nowhere\app.exe",
                None,
                picks(Mode::Only, &["youtube"]),
            ),
            vec![("www.youtube.com", "direct")],
        ),
    ];
    let entry = |port: u16| {
        json!({ "tag": abs_core::prepare::TUN_TAG, "listen": "127.0.0.1", "port": port,
            "protocol": "socks", "settings": { "auth": "noauth", "udp": false } })
    };
    std::thread::scope(|scope| {
        for (choice, asked) in &cases {
            let (main, place, curl) = (&main, &place, &curl);
            scope.spawn(move || {
                let (_xray, port) = start(&entry, main, place, choice);
                for (site, expected) in asked {
                    let (name, ip) = site.split_once('@').unwrap_or((site, ""));
                    let to = if ip.is_empty() {
                        format!("127.0.0.1:{direct}")
                    } else {
                        ip.to_string()
                    };
                    // Без имени: соединение, в котором сайт не назван.
                    let host = if name.is_empty() {
                        "Host:".to_string()
                    } else {
                        format!("Host: {name}")
                    };
                    let out = Command::new(curl)
                        .args(["-s", "-m", "5", "-H", &host, "-x"])
                        .arg(format!("socks5://127.0.0.1:{port}"))
                        .arg(format!("http://{to}/"))
                        .output();
                    let answer = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
                    assert_eq!(answer.unwrap_or_default(), *expected, "{site}: {choice:?}");
                }
            });
        }
    });
}

/// DNS-сервер, который на всё отвечает одним адресом и помнит, о чём его спрашивали.
fn names_server(ip: [u8; 4]) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    let Ok(socket) = std::net::UdpSocket::bind("127.0.0.1:0") else {
        panic!("udp")
    };
    let port = socket.local_addr().map_or(0, |a| a.port());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = std::sync::Arc::clone(&seen);
    std::thread::spawn(move || {
        let mut buf = [0u8; 1500];
        while let Ok((len, from)) = socket.recv_from(&mut buf) {
            let (mut at, mut labels) = (12, Vec::new());
            while at < len && buf[at] != 0 {
                let end = at + 1 + usize::from(buf[at]);
                labels.push(String::from_utf8_lossy(&buf[at + 1..end]).into_owned());
                at = end;
            }
            if let Ok(mut list) = log.lock() {
                list.push(labels.join("."));
            }
            let mut answer = buf[..at + 5].to_vec();
            answer[2] |= 0x80;
            answer[3] = 0x80;
            answer[6..12].copy_from_slice(&[0, 1, 0, 0, 0, 0]);
            answer.extend_from_slice(&[0xC0, 0x0C, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4]);
            answer.extend_from_slice(&ip);
            let _ = socket.send_to(&answer, from);
        }
    });
    (port, seen)
}

/// Имя сайта без VPN спрашивают напрямую, поэтому оно находится и при мёртвом сервере. Имена
/// всего остального прямой DNS-сервер не видит, даже когда через VPN никто не отвечает.
#[test]
fn names_of_sites_do_not_leak() {
    use abs_core::apps::{Choice, Mode};
    use serde_json::json;

    let cases = [
        (
            Mode::Except,
            true,
            vec![
                ("www.ozon.ru", Some(7)),
                ("a.example", Some(8)),
                ("youtube.com", Some(8)),
            ],
        ),
        (
            Mode::Except,
            false,
            vec![
                ("www.ozon.ru", Some(7)),
                ("a.example", None),
                ("youtube.com", None),
            ],
        ),
        (
            Mode::Only,
            true,
            vec![
                ("a.example", Some(7)),
                ("youtube.com", Some(8)),
                ("www.gstatic.com", Some(8)),
            ],
        ),
        (
            Mode::Only,
            false,
            vec![
                ("a.example", Some(7)),
                ("youtube.com", None),
                ("www.gstatic.com", None),
            ],
        ),
    ];
    std::thread::scope(|scope| {
        for (mode, alive, asked) in &cases {
            scope.spawn(move || {
                let (past, past_seen) = names_server([203, 0, 113, 7]);
                let (inside, _) = names_server([203, 0, 113, 8]);
                let dead = free_port();
                let dns = json!({ "servers": [
                    { "address": "127.0.0.1", "port": past, "domains": ["domain:ru"],
                        "skipFallback": true, "timeoutMs": 1000 },
                    { "address": "9.9.9.9", "timeoutMs": 1000 },
                    { "address": "9.9.9.10", "timeoutMs": 1000 },
                ], "queryStrategy": "UseIPv4", "enableParallelQuery": true });
                let main = server(if *alive { inside } else { dead }, &dns);
                let choice = Choice {
                    sites: match mode {
                        Mode::Except => picks(Mode::Except, &["ozon", "youtube>pl"]),
                        Mode::Only => picks(Mode::Only, &["youtube"]),
                    },
                    ..Choice::default()
                };
                let entry = |port: u16| {
                    json!({ "tag": abs_core::prepare::TUN_TAG, "listen": "127.0.0.1", "port": port,
                        "protocol": "dokodemo-door",
                        "settings": { "address": "1.1.1.1", "port": 53, "network": "tcp,udp" } })
                };
                let (_xray, port) = start(&entry, &main, &main, &choice);
                for (name, expected) in asked {
                    let answer = dns_query(port, name, 1);
                    let found = answer.filter(|a| a[7] > 0).and_then(|a| a.last().copied());
                    assert_eq!(found, *expected, "{name}, {mode:?}, VPN: {alive}");
                    // Ключ для скрытия имени: ответ пустой и сразу.
                    let hidden = dns_query(port, name, 65);
                    let empty = hidden.map(|a| (a[3] & 0x0F, a[7]));
                    assert_eq!(empty, Some((0, 0)), "{name}: запись HTTPS");
                }
                let seen = past_seen.lock().map(|l| l.clone()).unwrap_or_default();
                for (name, expected) in asked.iter().filter(|(_, e)| *e != Some(7)) {
                    assert!(
                        !seen.iter().any(|s| s == name),
                        "{name} ({expected:?}) ушло мимо VPN: {seen:?}, {mode:?}, VPN: {alive}"
                    );
                }
            });
        }
    });
}
