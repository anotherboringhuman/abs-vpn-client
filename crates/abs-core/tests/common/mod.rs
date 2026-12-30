//! Общее для проверок настоящим ядром и на `samples/`.
#![allow(dead_code)]

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use abs_core::AppConfig;
use abs_core::geo::GeoBases;
use serde_json::Value;

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

pub fn app() -> AppConfig {
    let Ok(config) = AppConfig::bundled() else {
        panic!("bundled config");
    };
    config
}

pub fn geo() -> GeoBases {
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
pub fn subscriptions() -> Vec<(String, String)> {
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

pub fn items(text: &str) -> Vec<Value> {
    match serde_json::from_str(text.trim_start_matches('\u{FEFF}')) {
        Ok(Value::Array(items)) => items,
        _ => panic!("sample is not an array"),
    }
}

/// Прогоняет конфиги через `xray run -test` и возвращает названия тех, что ядро не приняло.
#[cfg(windows)]
pub fn rejected(jobs: Vec<(String, String)>) -> Vec<String> {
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

#[cfg(windows)]
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map_or(0, |a| a.port())
}

#[cfg(windows)]
pub struct Running(pub std::process::Child);

#[cfg(windows)]
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(windows)]
pub fn run_xray(config: &Value) -> Running {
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

#[cfg(windows)]
pub fn dns_query(port: u16, name: &str, qtype: u16) -> Option<Vec<u8>> {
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

/// Что ядро говорит о конфиге: для сообщений об ошибках в тестах.
pub fn verdict(config: &Value) -> String {
    let child = Command::new(root().join("core/bin/windows/xray.exe"))
        .args(["run", "-test", "-c", "stdin:"])
        .env("XRAY_LOCATION_ASSET", root().join("core/geo"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn();
    let output = child.ok().and_then(|mut child| {
        let mut stdin = child.stdin.take()?;
        stdin.write_all(config.to_string().as_bytes()).ok()?;
        drop(stdin);
        child.wait_with_output().ok()
    });
    let text = output.map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let text = text.unwrap_or_default();
    text.lines().last().unwrap_or_default().to_string()
}
