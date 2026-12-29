//! Проверки службы на настоящей Windows без туннеля и без прав администратора:
//! сверка файлов ядра, `xray run -test`, запуск и остановка ядра, канал.
//! Туннель здесь не поднимается: вместо TUN — локальный вход с паролем на случайном порту.
#![cfg(windows)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use abs_core::ipc::{Names, RequestError, Response};
use abs_core::prepare::{TUN_TAG, prepare_with_inbound};
use abs_core::state::TunnelState;
use abs_core::{AppConfig, Secret};
use abs_service::core::{self, Paths};
use abs_service::tunnel::Core as _;
use abs_service::{net, server};
use serde_json::{Value, json};

fn paths() -> Paths {
    let paths = Paths::workspace();
    assert!(
        paths.xray.exists(),
        "нет ядра. Сначала: node scripts/fetch.mjs"
    );
    paths
}

fn free_port() -> u16 {
    let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
        panic!("bind")
    };
    listener.local_addr().map(|a| a.port()).unwrap_or(0)
}

/// Первый сервер из `samples/subscription.json` с локальным входом вместо TUN.
fn local_config() -> Secret<String> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../samples/subscription.json");
    let items: Vec<Value> = std::fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let Ok(app) = AppConfig::bundled() else {
        panic!("bundled config")
    };
    let Ok(geo) = core::geo(&paths()) else {
        panic!("geo")
    };
    let inbound = json!({
        "tag": TUN_TAG, "listen": "127.0.0.1", "port": free_port(), "protocol": "socks",
        "settings": { "auth": "password", "accounts": [{ "user": "test", "pass": "test-only" }] }
    });
    let Ok(prepared) = prepare_with_inbound(&items[0], inbound, &geo, &app.geo_aliases) else {
        panic!("prepare")
    };
    Secret::new(prepared.config.expose().to_string())
}

#[test]
fn core_files_match_the_build() {
    assert_eq!(core::verify(&paths()), Ok(()));
}

#[test]
fn tampered_core_is_refused() {
    let real = paths();
    let dir = std::env::temp_dir().join(format!("abs-verify-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let copy = |from: &Path, name: &str| {
        let to = dir.join(name);
        assert!(std::fs::copy(from, &to).is_ok());
        to
    };
    let fake = Paths {
        xray: copy(&real.xray, "xray.exe"),
        wintun: copy(&real.wintun, "wintun.dll"),
        geoip: copy(&real.geoip, "geoip.dat"),
        geosite: copy(&real.geosite, "geosite.dat"),
        ..real
    };
    assert_eq!(core::verify(&fake), Ok(()));
    // Один лишний байт в конце геобазы.
    let appended = std::fs::OpenOptions::new()
        .append(true)
        .open(&fake.geosite)
        .and_then(|mut f| f.write_all(b"x"));
    assert!(appended.is_ok());
    let error = core::verify(&fake).err().unwrap_or_default();
    assert!(error.contains("geosite.dat"), "{error}");
    assert!(std::fs::remove_file(&fake.wintun).is_ok());
    assert!(core::verify(&fake).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn xray_tests_the_config_from_stdin() {
    assert_eq!(core::test(&paths(), &local_config()), Ok(()));
    let broken = Secret::new(r#"{"inbounds":[{"protocol":"no-such-protocol"}]}"#.to_string());
    assert!(core::test(&paths(), &broken).is_err());
    assert!(core::test(&paths(), &Secret::new("not json".to_string())).is_err());
}

#[test]
fn xray_starts_and_stops() {
    let Ok(mut xray) = core::spawn(&paths(), &local_config()) else {
        panic!("spawn")
    };
    std::thread::sleep(Duration::from_millis(700));
    assert!(!xray.exited(), "ядро работает: {:?}", xray.output());
    xray.kill();
    assert!(xray.exited());
}

fn process_exists(pid: u32) -> bool {
    Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")))
}

/// Вторая роль этого же теста: держит запущенное ядро, пока процесс не убьют.
fn hold_xray_forever() -> ! {
    let Ok(xray) = core::spawn(&paths(), &local_config()) else {
        panic!("spawn")
    };
    println!("xray-pid={}", xray.pid());
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}

/// Служба убита — ядро не остаётся сиротой (Job Object).
#[test]
fn xray_dies_with_its_parent() {
    if std::env::var_os("ABS_TEST_HOLD_XRAY").is_some() {
        hold_xray_forever();
    }
    let Ok(exe) = std::env::current_exe() else {
        panic!("current_exe")
    };
    let Ok(mut parent) = Command::new(exe)
        .args(["xray_dies_with_its_parent", "--exact", "--nocapture"])
        .env("ABS_TEST_HOLD_XRAY", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        panic!("spawn parent")
    };
    let Some(stdout) = parent.stdout.take() else {
        panic!("stdout")
    };
    let pid = BufReader::new(stdout)
        .lines()
        .map_while(Result::ok)
        .find_map(|line| line.trim().strip_prefix("xray-pid=")?.parse::<u32>().ok());
    let Some(pid) = pid else {
        let _ = parent.kill();
        panic!("ядро не запустилось")
    };
    assert!(process_exists(pid));
    assert!(parent.kill().is_ok());
    let _ = parent.wait();
    let deadline = Instant::now() + Duration::from_secs(5);
    while process_exists(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!process_exists(pid), "ядро пережило службу");
}

/// Права, которые служба ставит на свою папку при установке, не отнимают у файлов внутри
/// чтение и запуск. В 0.4.0 файлы оставались совсем без прав, и служба не запускалась.
#[test]
fn installed_files_stay_readable() {
    let dir = std::env::temp_dir().join(format!("abs-rights-{}", std::process::id()));
    let reset = |dir: &std::path::Path| {
        // Владелец папки (этот тест) возвращает себе права, чтобы её убрать.
        let _ = std::process::Command::new("icacls.exe")
            .arg(dir)
            .args(["/reset", "/T", "/C", "/Q"])
            .stdout(std::process::Stdio::null())
            .status();
        let _ = std::fs::remove_dir_all(dir);
    };
    reset(&dir);
    let file = dir.join("core").join("xray.exe");
    assert!(std::fs::create_dir_all(dir.join("core")).is_ok());
    // Настоящая программа: проверяем и запуск.
    let program = std::path::Path::new(r"C:\Windows\System32\where.exe");
    let service_file = dir.join("abs-service.exe");
    assert!(std::fs::copy(program, &file).is_ok());
    assert!(std::fs::write(&service_file, b"service").is_ok());
    let starts = |file: &std::path::Path| {
        std::process::Command::new(file)
            .arg("/?")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok()
    };
    assert!(starts(&file));

    // Второй раз — как при обновлении поверх: права уже стоят.
    let result = abs_service::service::set_rights(&dir)
        .and_then(|()| abs_service::service::set_rights(&dir));
    let core = std::fs::read(&file);
    let started = starts(&file);
    let saved = dir.with_extension("acl");
    let _ = std::process::Command::new("icacls.exe")
        .arg(&file)
        .arg("/save")
        .arg(&saved)
        .args(["/C", "/Q"])
        .stdout(std::process::Stdio::null())
        .status();
    let rights: String = std::fs::read(&saved)
        .unwrap_or_default()
        .as_chunks::<2>()
        .0
        .iter()
        .filter_map(|pair| char::from_u32(u32::from(u16::from_le_bytes(*pair))))
        .collect();
    let _ = std::fs::remove_file(&saved);
    let service = std::fs::read(&service_file);
    // Обычный пользователь писать в папку больше не может.
    let write = std::fs::write(dir.join("planted.exe"), b"x");
    reset(&dir);

    assert_eq!(result, Ok(()));
    assert_eq!(
        core.ok(),
        std::fs::read(program).ok(),
        "файл ядра не читается"
    );
    // Kill Switch выпускает xray.exe в интернет: чужим программам запускать его нельзя,
    // а системе (от её имени работает служба) — можно всё.
    assert!(!started, "ядро может запустить любая программа");
    assert!(rights.contains("(A;;FA;;;SY)"), "{rights}");
    assert_eq!(service.ok().as_deref(), Some(&b"service"[..]));
    assert!(write.is_err(), "пользователь может подложить файл");
}

/// Открывает канал так же, как приложение: только читать и писать данные.
fn open(pipe: &str) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    std::fs::OpenOptions::new()
        .access_mode(abs_core::ipc::PIPE_CLIENT_ACCESS)
        .open(pipe)
        .ok()
}

fn ask(pipe: &str, line: &[u8]) -> Option<Response> {
    let mut file = open(pipe)?;
    file.write_all(line).ok()?;
    let mut answer = String::new();
    BufReader::new(file).read_line(&mut answer).ok()?;
    serde_json::from_str(&answer).ok()
}

#[test]
fn pipe_accepts_only_known_commands() {
    let pipe: &'static str =
        Box::leak(format!(r"\\.\pipe\abs-vpn-selftest-{}", std::process::id()).into_boxed_str());
    let names = Names {
        service: "none",
        display: "none",
        pipe,
    };
    // Ядра по этим путям нет: даже если команда «подключить» пройдёт, туннель не поднимется.
    let nowhere = std::env::temp_dir().join("abs-no-core");
    let Ok(engine) = server::engine(Paths::installed(&nowhere.join("abs-service.exe"))) else {
        panic!("engine")
    };
    let serving = engine.clone();
    std::thread::spawn(move || server::serve(&serving, &names));
    let deadline = Instant::now() + Duration::from_secs(5);
    while ask(pipe, b"{\"cmd\":\"status\"}\n").is_none() {
        assert!(Instant::now() < deadline, "канал не поднялся");
        std::thread::sleep(Duration::from_millis(50));
    }

    let Some(Response::Version { service, xray }) = ask(pipe, b"{\"cmd\":\"version\"}\n") else {
        panic!("version")
    };
    assert_eq!(service, env!("CARGO_PKG_VERSION"));
    assert!(!xray.is_empty());

    let Some(Response::Status(status)) = ask(pipe, b"{\"cmd\":\"status\"}\n") else {
        panic!("status")
    };
    assert_eq!(status.state, TunnelState::Off);

    let error = |code| Some(Response::Error { code });
    for bad in [
        &b"hello\n"[..],
        b"{\"cmd\":\"run\",\"path\":\"C:/Windows/System32/cmd.exe\"}\n",
        b"{\"cmd\":\"connect\",\"server\":\"best\"}\n",
        b"{\"cmd\":\"connect\",\"server\":\"best\",\"config\":{},\"args\":[\"-c\",\"x\"]}\n",
        b"{\"cmd\":\"status\",\"path\":\"C:/x\"}\n",
    ] {
        assert_eq!(ask(pipe, bad), error(RequestError::BadRequest), "{bad:?}");
    }
    assert_eq!(
        ask(
            pipe,
            b"{\"cmd\":\"connect\",\"server\":\"../x\",\"config\":{}}\n"
        ),
        error(RequestError::BadServer)
    );
    assert_eq!(
        ask(
            pipe,
            b"{\"cmd\":\"connect\",\"server\":\"best\",\"config\":\"C:/c.json\"}\n"
        ),
        error(RequestError::BadConfig)
    );
    // При выключенном VPN Kill Switch — только настройка: интернет не закрывается.
    for good in [
        &b"{\"cmd\":\"set_kill_switch\",\"on\":true}\n"[..],
        b"{\"cmd\":\"set_kill_switch\",\"on\":false}\n",
        b"{\"cmd\":\"sign_in\"}\n",
    ] {
        assert_eq!(ask(pipe, good), Some(Response::Ok), "{good:?}");
    }
    assert_eq!(
        ask(
            pipe,
            b"{\"cmd\":\"set_kill_switch\",\"on\":true,\"path\":\"x\"}\n"
        ),
        error(RequestError::BadRequest)
    );
    // Слишком длинная строка: соединение закрывается без ответа.
    let long = vec![b'a'; abs_core::ipc::MAX_LINE + 10_000];
    assert_eq!(ask(pipe, &long), None);

    // Наблюдатель сразу получает состояние.
    let Some(mut watch) = open(pipe) else {
        panic!("watch")
    };
    assert!(watch.write_all(b"{\"cmd\":\"watch\"}\n").is_ok());
    let mut first = [0u8; 1];
    assert!(watch.read_exact(&mut first).is_ok());
    assert_eq!(first[0], b'{');
    // Ничего из перечисленного не изменило состояние.
    assert_eq!(engine.status().revision, 0);

    // Молчащее соединение служба закрывает сама: оно не занимает место вечно.
    let Some(mut idle) = open(pipe) else {
        panic!("idle")
    };
    let started = Instant::now();
    let mut byte = [0u8; 1];
    assert!(!matches!(idle.read(&mut byte), Ok(1)));
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_secs(3) && waited < abs_service::server::REQUEST_TIME * 3,
        "закрыто через {waited:?}"
    );
    // После этого служба по-прежнему отвечает.
    assert!(ask(pipe, b"{\"cmd\":\"status\"}\n").is_some());
}

/// Запрос через адаптер, которым система ходит в интернет. Нужен интернет, поэтому запускается вручную:
/// `cargo test -p abs-service --test windows -- --ignored`.
#[test]
#[ignore = "нужен интернет"]
fn probe_goes_through_the_chosen_adapter() {
    let Some(index) = net::default_interface() else {
        panic!("нет сети")
    };
    let Ok(app) = AppConfig::bundled() else {
        panic!("bundled config")
    };
    let Some(sites) = net::Sites::new(&app) else {
        panic!("probe")
    };
    let Ok(tls) = abs_probe::tls_config() else {
        panic!("tls")
    };
    let probe = |index, known| {
        let road = net::Road {
            index,
            dns: net::TUN_DNS,
            tls: std::sync::Arc::clone(&tls),
        };
        net::probe(&road, &sites, known)
    };
    let result = probe(index, None);
    let Ok(first) = result else {
        panic!("{result:?}")
    };
    // Адрес с прошлого раза; старый адрес, который уже не отвечает, проверке не мешает.
    for known in [first.ip, std::net::Ipv4Addr::new(192, 0, 2, 1)] {
        let result = probe(index, Some(known));
        assert!(result.is_ok(), "{result:?}");
    }
    // Адаптера с таким номером нет: запрос не уходит никуда.
    assert!(probe(9_999_999, None).is_err());
    assert!(probe(9_999_999, Some(first.ip)).is_err());
}

/// Сверка маршрутов через канал — так, как её просит приложение, с настоящим ядром.
/// Имя сайта и конфиг из канала недоверенные: лишнее служба не принимает.
#[test]
fn pipe_answers_where_a_site_goes() {
    let pipe: &'static str =
        Box::leak(format!(r"\\.\pipe\abs-vpn-routetest-{}", std::process::id()).into_boxed_str());
    let names = Names {
        service: "none",
        display: "none",
        pipe,
    };
    let Ok(engine) = server::engine(Paths::workspace()) else {
        panic!("engine")
    };
    std::thread::spawn(move || server::serve(&engine, &names));
    let deadline = Instant::now() + Duration::from_secs(5);
    while ask(pipe, b"{\"cmd\":\"status\"}\n").is_none() {
        assert!(Instant::now() < deadline, "канал не поднялся");
        std::thread::sleep(Duration::from_millis(50));
    }
    let route = |host: &str, extra: &str| {
        let line = format!(
            r#"{{"cmd":"route","host":"{host}","ip":"1.2.3.4","config":{{"outbounds":[{{"tag":"direct","protocol":"freedom"{extra}}},{{"tag":"block","protocol":"blackhole"}}],"routing":{{"rules":[{{"domain":["domain:github.com"],"outboundTag":"block"}}]}}}}}}"#
        );
        ask(pipe, format!("{line}\n").as_bytes())
    };
    let Some(Response::Route { hits }) = route("github.com", "") else {
        panic!("route")
    };
    assert_eq!(hits[0].exit, abs_core::route::Exit::Block);
    assert_eq!(hits[0].rule, Some(1));
    for bad in ["../x", "a b", "", "https://github.com/"] {
        assert!(
            matches!(route(bad, ""), Some(Response::Error { .. })),
            "{bad:?}"
        );
    }
}
