//! Подготовка конфига на всех `samples/`: совпадение с эталоном `prepare` из `scripts/sub.mjs`
//! и проверка каждого готового конфига настоящим ядром (`xray run -test`). На Windows ещё
//! проверяется вживую, на двух ядрах внутри компьютера, что любые запросы DNS идут через сервер.
//! Если Node.js нет, сверка с эталоном пропускается. Без ядра и геобаз тесты не проходят:
//! их качает `node scripts/fetch.mjs`.

mod common;

use std::process::Command;

use abs_core::prepare::{Platform, prepare};
use abs_core::routing::apply;
use abs_core::subscription::parse_body;
use common::*;
use serde_json::Value;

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
        sites: "sites".into(),
        server: "server".into(),
        connect: "connect".into(),
        failed: "failed".into(),
    };
    for (name, text) in subscriptions() {
        for (index, source) in items(&text).iter().enumerate() {
            let ready = &apply(source, &app);
            let Ok(prepared) = prepare(ready, Platform::Android, &geo, &app.geo_aliases) else {
                continue;
            };
            let built = build("best", source, &geo, &app, &labels, &Default::default());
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
