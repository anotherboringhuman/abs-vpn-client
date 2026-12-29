//! Подготовка конфига на всех `samples/`: совпадение с эталоном `prepare` из `scripts/sub.mjs`
//! и проверка каждого готового конфига настоящим ядром (`xray run -test`). На Windows ещё
//! проверяется вживую, на двух ядрах внутри компьютера, что любые запросы DNS идут через сервер.
//! Если Node.js нет, сверка с эталоном пропускается. Без ядра и геобаз тесты не проходят:
//! их качает `node scripts/fetch.mjs`.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use abs_core::AppConfig;
use abs_core::geo::GeoBases;
use abs_core::prepare::{Platform, prepare};
use abs_core::routing::apply;
use abs_core::subscription::parse_body;
use serde_json::Value;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn app() -> AppConfig {
    let Ok(config) = AppConfig::bundled() else {
        panic!("bundled config");
    };
    config
}

fn geo() -> GeoBases {
    let read = |name: &str| match std::fs::read(root().join("core/geo").join(name)) {
        Ok(bytes) => bytes,
        Err(e) => panic!("нет геобаз ({name}: {e}). Сначала: node scripts/fetch.mjs"),
    };
    match GeoBases::parse(&read("geoip.dat"), &read("geosite.dat")) {
        Ok(geo) => geo,
        Err(e) => panic!("геобазы не читаются: {e}"),
    }
}

/// Подписки из `samples/`: файлы с массивом конфигов.
fn subscriptions() -> Vec<(String, String)> {
    let Ok(dir) = std::fs::read_dir(root().join("samples")) else {
        panic!("samples/ is missing");
    };
    let mut files: Vec<(String, String)> = dir
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| {
            let text = std::fs::read_to_string(&p).ok()?;
            let name = p.file_name()?.to_string_lossy().into_owned();
            text.trim_start().starts_with('[').then_some((name, text))
        })
        .collect();
    files.sort();
    assert!(files.len() >= 3, "{files:?}");
    files
}

fn items(text: &str) -> Vec<Value> {
    match serde_json::from_str(text.trim_start_matches('\u{FEFF}')) {
        Ok(Value::Array(items)) => items,
        _ => panic!("sample is not an array"),
    }
}

#[test]
fn geo_bases_have_the_documented_categories() {
    let geo = geo();
    assert!(geo.has("geoip", "direct") && geo.has("geoip", "private"));
    assert!(
        !geo.has("geoip", "ru"),
        "geoip:ru появилась: обновите docs/core.md"
    );
    assert!(geo.has("geosite", "category-ru") && geo.has("geosite", "epicgames"));
}

#[test]
fn matches_reference_script() {
    if Command::new("node").arg("--version").output().is_err() {
        eprintln!("Node.js не найден: сверка с scripts/sub.mjs пропущена");
        return;
    }
    let (app, geo) = (app(), geo());
    for (name, text) in subscriptions() {
        for (platform, arg) in [
            (Platform::Windows, "windows"),
            (Platform::Android, "android"),
        ] {
            let output = Command::new("node")
                .current_dir(root())
                .args([
                    "scripts/sub.mjs",
                    "prepare-all",
                    &format!("samples/{name}"),
                    arg,
                ])
                .output();
            let Ok(output) = output else {
                panic!("node did not start")
            };
            assert!(
                output.status.success(),
                "{name}: эталон завершился с ошибкой"
            );
            let Ok(Value::Array(expected)) = serde_json::from_slice::<Value>(&output.stdout) else {
                panic!("{name}: эталон вывел не JSON")
            };
            let sources = items(&text);
            assert_eq!(expected.len(), sources.len(), "{name}");
            for (index, (source, expected)) in sources.iter().zip(&expected).enumerate() {
                let Ok(prepared) = prepare(&apply(source, &app), platform, &geo, &app.geo_aliases)
                else {
                    assert!(expected.is_null(), "{name}[{index}] {arg}: не подготовился");
                    continue;
                };
                // Сам конфиг в сообщение не выводим: в настоящих подписках там ключи.
                assert!(
                    prepared.config.expose() == &expected["config"],
                    "{name}[{index}] {arg}: конфиг отличается от эталона"
                );
                let notes: Vec<Value> = prepared.notes.into_iter().map(Value::String).collect();
                assert_eq!(
                    Value::Array(notes),
                    expected["notes"],
                    "{name}[{index}] {arg}"
                );
            }
        }
    }
}

#[test]
fn normalized_sample_is_up_to_date() {
    let text = match std::fs::read_to_string(root().join("samples/subscription.json")) {
        Ok(t) => t,
        Err(e) => panic!("subscription.json: {e}"),
    };
    let expected = std::fs::read_to_string(root().join("samples/normalized-windows.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let first = &items(&text)[0];
    let Ok(prepared) = prepare(
        &apply(first, &app()),
        Platform::Windows,
        &geo(),
        &app().geo_aliases,
    ) else {
        panic!("prepare")
    };
    assert_eq!(Some(prepared.config.expose()), expected.as_ref());
}

/// Каждый сервер, к которому можно подключиться, проходит `xray run -test`.
#[cfg(windows)]
#[test]
fn xray_accepts_every_prepared_config() {
    let (app, geo) = (app(), geo());
    let mut jobs: Vec<(String, String)> = Vec::new();
    for (name, text) in subscriptions() {
        let Ok(parsed) = parse_body(&text, &app) else {
            panic!("{name}: не разобрался")
        };
        let configs = parsed.configs.expose();
        for server in parsed.list.best.iter().chain(parsed.list.servers()) {
            let Ok(prepared) = prepare(
                &apply(&configs[server.config], &app),
                Platform::Windows,
                &geo,
                &app.geo_aliases,
            ) else {
                panic!("{name}: сервер {} не подготовился", server.id)
            };
            jobs.push((
                format!("{name}: сервер {}", server.id),
                prepared.config.expose().to_string(),
            ));
        }
    }
    assert!(jobs.len() > 10, "мало серверов в samples: {}", jobs.len());
    let failures = rejected(jobs);
    assert!(failures.is_empty(), "ядро отклонило: {failures:?}");
}

/// Прогоняет конфиги через `xray run -test` и возвращает названия тех, что ядро не приняло.
#[cfg(windows)]
fn rejected(jobs: Vec<(String, String)>) -> Vec<String> {
    let xray = root().join("core/bin/windows/xray.exe");
    assert!(xray.exists(), "нет ядра. Сначала: node scripts/fetch.mjs");
    let jobs = std::sync::Mutex::new(jobs);
    let failures = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                loop {
                    let Some((label, config)) = jobs.lock().ok().and_then(|mut j| j.pop()) else {
                        return;
                    };
                    // Конфиг передаём через stdin, как это делает служба: на диск он не попадает.
                    let child = Command::new(&xray)
                        .args(["run", "-test", "-c", "stdin:"])
                        .env("XRAY_LOCATION_ASSET", root().join("core/geo"))
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                    let ok = child.ok().and_then(|mut child| {
                        child.stdin.take()?.write_all(config.as_bytes()).ok()?;
                        child.wait().ok()
                    });
                    if !ok.is_some_and(|status| status.success())
                        && let Ok(mut list) = failures.lock()
                    {
                        list.push(label);
                    }
                }
            });
        }
    });
    failures.into_inner().unwrap_or_default()
}

/// Поддельный DNS-сервер: знает только имя `abs-test.invalid`. На A отвечает 203.0.113.7,
/// на TXT — «through-vpn», на SRV — одной записью. Возвращает порт и список типов запросов.
#[cfg(windows)]
fn fake_dns() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<u16>>>) {
    use std::net::UdpSocket;
    let Ok(socket) = UdpSocket::bind("127.0.0.1:0") else {
        panic!("udp")
    };
    let port = socket.local_addr().map(|a| a.port()).unwrap_or(0);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = std::sync::Arc::clone(&seen);
    std::thread::spawn(move || {
        let mut buf = [0u8; 1500];
        while let Ok((len, from)) = socket.recv_from(&mut buf) {
            let query = &buf[..len];
            // Заголовок 12 байт, потом имя до нулевого байта, тип и класс.
            let Some(end) = query
                .iter()
                .skip(12)
                .position(|b| *b == 0)
                .map(|p| 12 + p + 1)
            else {
                continue;
            };
            if query.len() < end + 4 {
                continue;
            }
            let qtype = u16::from_be_bytes([query[end], query[end + 1]]);
            let ours = query[12..end].windows(8).any(|w| w == b"abs-test");
            if let Ok(mut list) = log.lock() {
                list.push(qtype);
            }
            let rdata: Option<Vec<u8>> = match qtype {
                1 if ours => Some(vec![203, 0, 113, 7]),
                16 if ours => Some([&[11u8][..], b"through-vpn"].concat()),
                33 if ours => Some(
                    [
                        &[0u8, 10, 0, 5, 0x14, 0x66][..],
                        b"\x03srv\x08abs-test\x07invalid\x00",
                    ]
                    .concat(),
                ),
                _ => None,
            };
            let mut answer = query[..end + 4].to_vec();
            answer[2] |= 0x80; // ответ
            answer[3] = if ours { 0x80 } else { 0x83 }; // NOERROR или NXDOMAIN
            if let Some(rdata) = rdata {
                answer[7] = 1; // одна запись
                answer.extend_from_slice(&[0xC0, 0x0C]);
                answer.extend_from_slice(&qtype.to_be_bytes());
                answer.extend_from_slice(&[0, 1, 0, 0, 0, 60]);
                answer.extend_from_slice(&u16::try_from(rdata.len()).unwrap_or(0).to_be_bytes());
                answer.extend_from_slice(&rdata);
            }
            let _ = socket.send_to(&answer, from);
        }
    });
    (port, seen)
}

#[cfg(windows)]
fn dns_query(port: u16, name: &str, qtype: u16) -> Option<Vec<u8>> {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").ok()?;
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(3)))
        .ok()?;
    let mut query = vec![0x12, 0x34, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in name.split('.') {
        query.push(u8::try_from(label.len()).ok()?);
        query.extend_from_slice(label.as_bytes());
    }
    query.extend_from_slice(&[0]);
    query.extend_from_slice(&qtype.to_be_bytes());
    query.extend_from_slice(&[0, 1]);
    let mut buf = [0u8; 1500];
    // Ядро может ещё запускаться: несколько попыток.
    for _ in 0..5 {
        socket.send_to(&query, ("127.0.0.1", port)).ok()?;
        if let Ok(len) = socket.recv(&mut buf) {
            return Some(buf[..len].to_vec());
        }
    }
    None
}

#[cfg(windows)]
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map_or(0, |a| a.port())
}

#[cfg(windows)]
struct Running(std::process::Child);

#[cfg(windows)]
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(windows)]
fn run_xray(config: &Value) -> Running {
    let child = Command::new(root().join("core/bin/windows/xray.exe"))
        .args(["run", "-c", "stdin:"])
        .env("XRAY_LOCATION_ASSET", root().join("core/geo"))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        panic!("xray не запустился")
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(config.to_string().as_bytes());
    }
    Running(child)
}

/// Запросы DNS кроме A и AAAA (SRV, TXT…) уходят через сервер VPN по маршрутизации подписки
/// и получают ответ. Всё внутри компьютера: «сервер VPN» — второе ядро на 127.0.0.1, которое
/// отправляет всё, что получило, на поддельный DNS-сервер. Ответ от него можно получить
/// только через «сервер VPN»: напрямую по адресу 1.1.1.1 такого имени нет.
#[cfg(windows)]
#[test]
fn every_dns_query_type_goes_through_the_server() {
    use serde_json::json;

    let (fake, seen) = fake_dns();
    let (server_port, entry_port) = (free_port(), free_port());
    let id = "8f6a7a4e-0d1c-4b9a-9f00-5a8b1c2d3e4f";
    let _server = run_xray(&json!({
        "log": { "loglevel": "warning", "access": "none" },
        "inbounds": [{ "listen": "127.0.0.1", "port": server_port, "protocol": "vless",
            "settings": { "clients": [{ "id": id }], "decryption": "none" } }],
        // Сервер на входе vless по умолчанию не пускает в частные сети: для поддельного DNS разрешаем.
        "outbounds": [{ "protocol": "freedom", "settings": { "redirect": format!("127.0.0.1:{fake}"),
            "finalRules": [{ "action": "allow", "network": "tcp,udp", "ip": ["127.0.0.0/8"] }] } }],
    }));
    // Как в подписке: вход socks, балансер, правило, привязанное к входу, DNS через 1.1.1.1.
    let source = json!({
        "remarks": "test",
        "inbounds": [{ "tag": "socks", "listen": "127.0.0.1", "port": 10808, "protocol": "socks",
            "settings": { "udp": true }, "sniffing": { "enabled": true, "destOverride": ["http", "tls"] } }],
        "outbounds": [
            { "tag": "proxy", "protocol": "vless", "settings": { "vnext": [{ "address": "127.0.0.1",
                "port": server_port, "users": [{ "id": id, "encryption": "none" }] }] } },
            { "tag": "direct", "protocol": "freedom" },
        ],
        "dns": { "servers": ["1.1.1.1"], "queryStrategy": "UseIPv4" },
        "routing": {
            "balancers": [{ "tag": "auto", "selector": ["proxy"] }],
            "rules": [{ "type": "field", "inboundTag": ["socks"], "network": "tcp,udp", "balancerTag": "auto" }],
        },
    });
    // Вместо TUN — вход, который всё отправляет на 1.1.1.1:53, как это делает Windows.
    let entry = json!({ "tag": abs_core::prepare::TUN_TAG, "listen": "127.0.0.1", "port": entry_port,
        "protocol": "dokodemo-door", "settings": { "address": "1.1.1.1", "port": 53, "network": "tcp,udp" } });
    let Ok(prepared) =
        abs_core::prepare::prepare_with_inbound(&source, entry, &geo(), &app().geo_aliases)
    else {
        panic!("prepare")
    };
    let _client = run_xray(prepared.config.expose());
    std::thread::sleep(std::time::Duration::from_millis(1500));

    let records = |answer: &Option<Vec<u8>>| answer.as_ref().map_or(0, |a| a[7]);
    let a = dns_query(entry_port, "abs-test.invalid", 1);
    assert!(
        a.as_ref().is_some_and(|a| a.ends_with(&[203, 0, 113, 7])),
        "A: {a:?}"
    );
    let txt = dns_query(entry_port, "abs-test.invalid", 16);
    assert!(
        txt.as_ref()
            .is_some_and(|t| t.windows(11).any(|w| w == b"through-vpn")),
        "TXT не дошёл через сервер: {txt:?}"
    );
    let srv = dns_query(entry_port, "_xmpp._tcp.abs-test.invalid", 33);
    assert_eq!(records(&srv), 1, "SRV: {srv:?}");
    let types = seen.lock().map(|l| l.clone()).unwrap_or_default();
    for qtype in [1, 16, 33] {
        assert!(types.contains(&qtype), "тип {qtype} не дошёл: {types:?}");
    }
}

/// Android: запуск для процесса `:vpn` собирается на всех примерах, и конфиг в нём — тот же
/// подготовленный конфиг плюс наш `env` с метками.
#[test]
fn android_launch_builds_for_every_sample() {
    use abs_core::launch::{ASSETS_MARK, Labels, TUN_FD_MARK, build};
    let (app, geo) = (app(), geo());
    let labels = Labels {
        on: "on".into(),
        connecting: "connecting".into(),
        off: "off".into(),
        disconnect: "disconnect".into(),
        channel: "channel".into(),
        except: "except".into(),
        only: "only".into(),
        server: "server".into(),
        connect: "connect".into(),
        failed: "failed".into(),
    };
    for (name, text) in subscriptions() {
        for (index, source) in items(&text).iter().enumerate() {
            let source = &apply(source, &app);
            let Ok(prepared) = prepare(source, Platform::Android, &geo, &app.geo_aliases) else {
                continue;
            };
            let built = build("best", source, &geo, &app.geo_aliases, &app.probe, &labels);
            let Ok((launch, notes)) = built else {
                panic!("{name}[{index}]: запуск не собрался")
            };
            assert_eq!(notes, prepared.notes, "{name}[{index}]");
            let launch: Value = serde_json::from_str(launch.expose()).unwrap_or(Value::Null);
            let config = launch["config"].as_str().unwrap_or_default();
            for mark in [TUN_FD_MARK, ASSETS_MARK] {
                assert_eq!(
                    config.matches(&format!("\"{mark}\"")).count(),
                    1,
                    "{name}[{index}]"
                );
            }
            let mut config: Value = serde_json::from_str(config).unwrap_or(Value::Null);
            let env = config.as_object_mut().and_then(|root| root.remove("env"));
            assert!(env.is_some(), "{name}[{index}]: нет env");
            assert!(
                &config == prepared.config.expose(),
                "{name}[{index}]: конфиг в запуске отличается от подготовленного"
            );
        }
    }
}

// ---------------------------------------------------------------- выбор программ (split)

#[cfg(windows)]
fn chosen(mode: abs_core::apps::Mode, apps: &[&str]) -> abs_core::apps::Choice {
    abs_core::apps::Choice {
        mode,
        apps: apps.iter().map(ToString::to_string).collect(),
        ..Default::default()
    }
}

#[cfg(windows)]
fn with_split(config: &mut Value, choice: &abs_core::apps::Choice, home: &str) {
    split_with(config, choice, home, true);
}

/// `detour` — Windows спрашивает DNS через службу; иначе прямо у раздела `dns`.
#[cfg(windows)]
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
    };
    match abs_core::split::apply(config, choice, &here) {
        Ok(Some(_)) => {}
        Ok(None) => panic!("выбор пуст"),
        Err(e) => panic!("выбор не применился: {e}"),
    }
}

/// С выбором программ ядро принимает конфиг каждого сервера: режимы чередуются, DNS — обеими
/// дорогами.
#[cfg(windows)]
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
#[cfg(windows)]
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
#[cfg(windows)]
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
#[cfg(windows)]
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
#[cfg(windows)]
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
