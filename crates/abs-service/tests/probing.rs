//! Проверка задержек на настоящем ядре. Всё внутри компьютера: «сервер VPN» — ещё одно ядро
//! на 127.0.0.1, а вместо Google — маленький сервер, который отвечает 204. Туннель не нужен.
#![cfg(windows)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use abs_core::ipc::{Names, PIPE_CLIENT_ACCESS, RequestError, Response};
use abs_core::probe::{Item, plan};
use abs_core::subscription::Protocol;
use abs_core::{AppConfig, Secret};
use abs_probe::{Entry, Meter, Outcome};
use abs_service::core::{self, Paths, Xray};
use abs_service::net::RealNetwork;
use abs_service::{probing, server};
use serde_json::{Value, json};

const GOOD: &str = "8f6a7a4e-0d1c-4b9a-9f00-5a8b1c2d3e4f";
const STRANGER: &str = "11111111-2222-4333-8444-555555555555";

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map_or(0, |a| a.port())
}

/// Отвечает 204 на каждый запрос с заданной паузой. Считает соединения и запросы.
struct Web {
    port: u16,
    connections: Arc<AtomicUsize>,
    requests: Arc<AtomicUsize>,
}

fn web(pause: Duration) -> Web {
    let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
        panic!("bind")
    };
    let port = listener.local_addr().map_or(0, |a| a.port());
    let (connections, requests) = (Arc::<AtomicUsize>::default(), Arc::<AtomicUsize>::default());
    let (c, r) = (Arc::clone(&connections), Arc::clone(&requests));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let r = Arc::clone(&r);
            let c = Arc::clone(&c);
            std::thread::spawn(move || {
                let Ok(mut writer) = stream.try_clone() else {
                    return;
                };
                let mut first = true;
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if first {
                        c.fetch_add(1, Ordering::SeqCst);
                        first = false;
                    }
                    if line.is_empty() {
                        r.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(pause);
                        let _ = writer.write_all(b"HTTP/1.1 204 No Content\r\n\r\n");
                    }
                }
            });
        }
    });
    Web {
        port,
        connections,
        requests,
    }
}

/// «Сервер VPN»: принимает только `GOOD`.
fn vpn_server() -> (Xray, u16) {
    let port = free_port();
    let config = json!({
        "log": { "loglevel": "none" },
        "inbounds": [{ "listen": "127.0.0.1", "port": port, "protocol": "vless",
            "settings": { "clients": [{ "id": GOOD }], "decryption": "none" } }],
        "outbounds": [{ "protocol": "freedom", "settings": {
            "finalRules": [{ "action": "allow", "network": "tcp,udp", "ip": ["127.0.0.0/8"] }] } }],
    });
    let Ok(xray) = core::spawn(&Paths::workspace(), &Secret::new(config.to_string())) else {
        panic!("сервер не запустился")
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < deadline, "сервер не открыл порт");
        std::thread::sleep(Duration::from_millis(20));
    }
    (xray, port)
}

fn vless(tag: &str, port: u16, id: &str) -> Value {
    json!({ "tag": tag, "protocol": "vless", "settings": { "vnext": [{ "address": "127.0.0.1",
        "port": port, "users": [{ "id": id, "encryption": "none" }] }] } })
}

fn item(server: &str, config: Value) -> Item {
    Item {
        server: server.into(),
        config: Secret::new(config),
    }
}

fn meter(web: &Web, timeout: u32) -> Meter {
    let Ok(mut app) = AppConfig::bundled() else {
        panic!("bundled config")
    };
    app.probe.url = format!("http://127.0.0.1:{}/generate_204", web.port);
    app.probe.timeout_sec = timeout;
    let Ok(meter) = Meter::new(&app) else {
        panic!("meter")
    };
    meter
}

fn balanced(outbounds: Vec<Value>) -> Value {
    json!({ "outbounds": outbounds, "routing": {
        "rules": [{ "type": "field", "network": "tcp,udp", "balancerTag": "auto" }],
        "balancers": [{ "tag": "auto", "selector": ["main", "reserve"], "fallbackTag": "backup",
            "strategy": { "type": "leastLoad", "settings": { "costs": [
                { "match": "main", "value": 1 }, { "match": "reserve", "value": 10000 }] } } }] } })
}

fn run(meter: &Meter, items: &[Item], network: Option<&RealNetwork>) -> Vec<(String, Outcome)> {
    timed(meter, items, network).0
}

/// Ответы и время самой проверки. Запуск ядра не считаем: оно одно на всех, и соседние тесты
/// ждут его в очереди.
fn timed(
    meter: &Meter,
    items: &[Item],
    network: Option<&RealNetwork>,
) -> (Vec<(String, Outcome)>, Duration) {
    let Ok(core) = probing::start_in(&Paths::workspace(), items, network) else {
        panic!("ядро для проверки не запустилось")
    };
    let entry = Entry {
        port: core.port,
        password: core.password.clone(),
    };
    let results = Mutex::new(Vec::new());
    let started = Instant::now();
    let whole = meter.run(&entry, &plan(items), &|| true, &|id, outcome| {
        if let Ok(mut list) = results.lock() {
            list.push((id.to_string(), outcome));
        }
    });
    let time = started.elapsed();
    assert!(whole, "ядро пропало");
    (results.into_inner().unwrap_or_default(), time)
}

fn outcome(results: &[(String, Outcome)], id: &str) -> Outcome {
    let found: Vec<_> = results.iter().filter(|(i, _)| i == id).collect();
    assert_eq!(found.len(), 1, "{id}: {results:?}");
    found[0].1
}

/// Главный критерий этапа: порт сервера открыт, но VPN не работает — «Недоступен».
#[test]
fn rows_show_whether_the_server_really_works() {
    let pause = Duration::from_millis(60);
    let web = web(pause);
    let (_server, port) = vpn_server();
    let dead = free_port();
    let items = [
        item(
            "works",
            json!({ "outbounds": [vless("proxy", port, GOOD)] }),
        ),
        // Порт тот же и открыт, но сервер такого пользователя не знает.
        item(
            "stranger",
            json!({ "outbounds": [vless("proxy", port, STRANGER)] }),
        ),
        item(
            "closed",
            json!({ "outbounds": [vless("proxy", dead, GOOD)] }),
        ),
        // Основной сервер балансера не работает: строка показывает следующий по приоритету.
        item(
            "balancer",
            balanced(vec![
                vless("main", dead, GOOD),
                vless("reserve", port, GOOD),
                vless("backup", dead, GOOD),
            ]),
        ),
        item(
            "alldead",
            balanced(vec![
                vless("main", dead, GOOD),
                vless("backup", port, STRANGER),
            ]),
        ),
    ];
    let (results, time) = timed(&meter(&web, 3), &items, None);
    // Два прохода по 3 секунды и запас: неработающие серверы не задерживают остальных.
    assert!(time < Duration::from_secs(8), "проверка шла {time:?}");
    for id in ["works", "balancer"] {
        let Outcome::Alive { ms, protocol } = outcome(&results, id) else {
            panic!("{id}: {results:?}")
        };
        assert_eq!(protocol, Some(Protocol::Vless));
        // Время второго запроса: пауза сервера и немного сверху, без установки соединения.
        assert!((60..500).contains(&ms), "{id}: {ms} мс");
    }
    for id in ["stranger", "closed", "alldead"] {
        assert_eq!(outcome(&results, id), Outcome::Down, "{id}");
    }
    // Два запроса на одно соединение (keep-alive), и только через работающие серверы.
    assert_eq!(web.connections.load(Ordering::SeqCst), 2);
    assert_eq!(web.requests.load(Ordering::SeqCst), 4);
}

/// Проверка идёт через указанный адаптер: с несуществующим работающий сервер недоступен.
#[test]
fn servers_are_reached_only_through_the_given_adapter() {
    let web = web(Duration::ZERO);
    let (_server, port) = vpn_server();
    let items = [item(
        "works",
        json!({ "outbounds": [vless("proxy", port, GOOD)] }),
    )];
    let meter = meter(&web, 2);
    let nowhere = RealNetwork {
        name: "abs-no-such-adapter".into(),
        dns: Vec::new(),
    };
    assert!(matches!(
        outcome(&run(&meter, &items, None), "works"),
        Outcome::Alive { .. }
    ));
    assert_eq!(
        outcome(&run(&meter, &items, Some(&nowhere)), "works"),
        Outcome::Down
    );
}

/// Отвечает на любой запрос A адресом 127.0.0.1, на остальные — пустым ответом.
fn dns_server() -> (std::net::SocketAddr, Arc<AtomicUsize>) {
    let Ok(socket) = std::net::UdpSocket::bind("127.0.0.1:0") else {
        panic!("bind")
    };
    let Ok(address) = socket.local_addr() else {
        panic!("address")
    };
    let asked = Arc::<AtomicUsize>::default();
    let seen = Arc::clone(&asked);
    std::thread::spawn(move || {
        let mut buffer = [0u8; 1500];
        while let Ok((len, from)) = socket.recv_from(&mut buffer) {
            seen.fetch_add(1, Ordering::SeqCst);
            // Вопрос: 12 байт заголовка, имя до нуля, тип и класс.
            let Some(zero) = buffer[12..len].iter().position(|b| *b == 0) else {
                continue;
            };
            let end = 12 + zero + 5;
            let is_a = buffer[end - 3] == 1;
            let mut answer = buffer[..end].to_vec();
            answer[2..12].copy_from_slice(&[0x81, 0x80, 0, 1, 0, u8::from(is_a), 0, 0, 0, 0]);
            if is_a {
                answer.extend_from_slice(&[0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 127, 0, 0, 1]);
            }
            let _ = socket.send_to(&answer, from);
        }
    });
    (address, asked)
}

/// При включённом VPN системный DNS работает только через туннель. Адрес сервера узнаётся
/// через DNS настоящей сети: такого имени больше не знает никто.
#[test]
fn server_names_are_resolved_in_the_given_network() {
    let web = web(Duration::ZERO);
    let (_server, port) = vpn_server();
    let (dns, asked) = dns_server();
    let mut outbound = vless("proxy", port, GOOD);
    outbound["settings"]["vnext"][0]["address"] = "vpn.abs-probe.invalid".into();
    let items = [item("named", json!({ "outbounds": [outbound] }))];
    let Ok(list) = abs_service::net::adapters() else {
        panic!("adapters")
    };
    // Адаптер самого компьютера: 127.0.0.1 доступен только через него.
    let Some(loopback) = list.iter().find(|a| a.if_type == 24) else {
        panic!("loopback")
    };
    let network = RealNetwork {
        name: loopback.name.clone(),
        dns: vec![dns],
    };
    let meter = meter(&web, 4);
    assert!(matches!(
        outcome(&run(&meter, &items, Some(&network)), "named"),
        Outcome::Alive { .. }
    ));
    assert!(asked.load(Ordering::SeqCst) > 0);
    assert_eq!(outcome(&run(&meter, &items, None), "named"), Outcome::Down);
}

/// Умерло само ядро — это не «Недоступен»: строки остаются непроверенными.
#[test]
fn dead_core_is_not_a_dead_server() {
    let web = web(Duration::ZERO);
    let items = [item(
        "s",
        json!({ "outbounds": [vless("proxy", free_port(), GOOD)] }),
    )];
    let entry = Entry {
        port: free_port(),
        password: Secret::new("p".into()),
    };
    let whole = meter(&web, 1).run(&entry, &plan(&items), &|| true, &|id, _| {
        panic!("{id}: сообщили о строке")
    });
    assert!(!whole);
}

/// Сервер, который ядро не понимает, — ошибка на весь запрос: приложение повторит по частям.
#[test]
fn unknown_server_is_reported() {
    let items = [item(
        "odd",
        json!({ "outbounds": [{ "tag": "p", "protocol": "no-such-protocol" }] }),
    )];
    let result = probing::start_in(&Paths::workspace(), &items, None);
    assert_eq!(result.err(), Some(RequestError::BadConfig));
    assert_eq!(
        probing::start(&Paths::workspace(), &[]).err(),
        Some(RequestError::BadRequest)
    );
}

/// Служба работает от имени системы. Транспорт XDRIVE создаёт и удаляет файлы по пути из конфига:
/// такой сервер до ядра не доходит, как бы его ни записали.
#[test]
fn a_server_cannot_touch_files() {
    let folder = std::env::temp_dir().join(format!("abs-xdrive-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    for (network, section) in [
        ("network", "xdriveSettings"),
        ("method", "xdriveSettings"),
        ("network", "XDRIVESettings"),
    ] {
        let mut server = vless("p", free_port(), GOOD);
        // С таким шифрованием и mux ядро принимает XDRIVE: отказать должны мы, а не оно.
        let key = format!("mlkem768x25519plus.native.0rtt.{}CQk", "CQkJ".repeat(10));
        server["settings"]["vnext"][0]["users"][0]["encryption"] = json!(key);
        server["mux"] = json!({ "enabled": true });
        server["streamSettings"] = json!({ network: "xdrive",
            section: { "service": "local", "remoteFolder": folder.to_string_lossy() } });
        let items = [item("files", json!({ "outbounds": [server] }))];
        let result = probing::start_in(&Paths::workspace(), &items, None);
        assert_eq!(result.err(), Some(RequestError::BadConfig), "{section}");
    }
    assert!(!folder.exists(), "ядро создало папку");
}

/// Прямой выход под вторым именем — не сервер: запустить через службу выход мимо VPN нельзя.
#[test]
fn a_direct_exit_is_not_a_server() {
    let web = web(Duration::ZERO);
    // Всё это настоящее ядро понимает как прямой выход.
    for (key, protocol) in [
        ("protocol", "freedom"),
        ("protocol", "direct"),
        ("protocol", "Direct"),
        ("protocol", "d\u{130}rect"),
        ("Protocol", "freedom"),
        ("PROTOCOL", "direct"),
    ] {
        let items = [item(
            "open",
            json!({ "outbounds": [{ "tag": "p", key: protocol }] }),
        )];
        assert!(plan(&items)[0].groups.is_empty(), "{key}: {protocol}");
        // Либо отказ, либо ядро без единого разрешённого имени: войти нельзя никак.
        let Ok(core) = probing::start_in(&Paths::workspace(), &items, None) else {
            continue;
        };
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", core.port)) else {
            panic!("вход закрыт")
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let (user, password) = (b"r0-0", core.password.expose().as_bytes());
        let mut hello = vec![5, 1, 2, 1, 4];
        hello.extend_from_slice(user);
        hello.push(u8::try_from(password.len()).unwrap_or(0));
        hello.extend_from_slice(password);
        hello.extend_from_slice(&[5, 1, 0, 1, 127, 0, 0, 1]);
        hello.extend_from_slice(&web.port.to_be_bytes());
        hello.extend_from_slice(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n");
        let _ = stream.write_all(&hello);
        let mut answer = Vec::new();
        let _ = stream.read_to_end(&mut answer);
        assert_eq!(
            web.requests.load(Ordering::SeqCst),
            0,
            "{protocol}: вышли напрямую"
        );
    }
}

fn open(pipe: &str) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .access_mode(PIPE_CLIENT_ACCESS)
        .open(pipe)
        .ok()
}

/// Как это делает приложение: запрос по каналу, замер, закрытое соединение — ядро остановлено.
#[test]
fn core_lives_while_the_application_holds_the_pipe() {
    let pipe: &'static str =
        Box::leak(format!(r"\\.\pipe\abs-vpn-probetest-{}", std::process::id()).into_boxed_str());
    let names = Names {
        service: "none",
        display: "none",
        pipe,
    };
    let Ok(engine) = server::engine(Paths::workspace()) else {
        panic!("engine")
    };
    let watched = engine.clone();
    std::thread::spawn(move || server::serve(&engine, &names));
    let request = json!({ "cmd": "probe", "items": [
        { "server": "best", "config": { "outbounds": [vless("proxy", free_port(), GOOD)] } }] });
    let deadline = Instant::now() + Duration::from_secs(60);
    let (client, line) = loop {
        assert!(Instant::now() < deadline, "служба не ответила");
        let Some(mut client) = open(pipe) else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        assert!(client.write_all(format!("{request}\n").as_bytes()).is_ok());
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while client.read_exact(&mut byte).is_ok() && byte[0] != b'\n' {
            line.push(byte[0]);
        }
        // Соседние тесты держат единственное ядро для проверки: служба отвечает «занято».
        if !String::from_utf8_lossy(&line).contains("busy") {
            break (client, line);
        }
    };
    let Ok(Response::Probe { port, password }) = serde_json::from_slice(&line) else {
        // Компьютер без сети: служба честно отвечает, что проверять нечего.
        assert!(String::from_utf8_lossy(&line).contains("offline"));
        return;
    };
    assert_eq!(password.expose().len(), 48);
    let alive = || TcpStream::connect(("127.0.0.1", port)).is_ok();
    assert!(alive());
    // Состояние VPN проверка не трогает.
    assert_eq!(watched.status().revision, 0);
    drop(client);
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive() {
        assert!(Instant::now() < deadline, "ядро пережило соединение");
        std::thread::sleep(Duration::from_millis(50));
    }
}
