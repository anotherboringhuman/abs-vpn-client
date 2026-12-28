//! Конфиг для проверки задержек на всех `samples/`: у каждой строки есть что проверять,
//! и настоящее ядро принимает каждый конфиг (`xray run -test`).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use abs_core::prepare::Platform;
use abs_core::probe::{Entry, Item, MAX_ROWS, build, plan};
use abs_core::subscription::parse_body;
use abs_core::{AppConfig, Secret};
use serde_json::Value;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Строки списка из `samples/`, как их увидит приложение.
fn samples() -> Vec<(String, Vec<Item>)> {
    let Ok(app) = AppConfig::bundled() else {
        panic!("bundled config")
    };
    ["demo", "subscription", "subscription-placeholders"]
        .into_iter()
        .map(|name| {
            let path = root().join("samples").join(format!("{name}.json"));
            let Ok(text) = std::fs::read_to_string(&path) else {
                panic!("{name}: файла нет")
            };
            let Ok(parsed) = parse_body(&text, &app) else {
                panic!("{name}: не разобралась")
            };
            let Ok(configs) = serde_json::from_str::<Vec<Value>>(&text) else {
                panic!("{name}: не массив")
            };
            let rows = parsed.list.best.iter().chain(parsed.list.servers());
            let items = rows
                .map(|s| Item {
                    server: s.id.clone(),
                    config: Secret::new(configs[s.config].clone()),
                })
                .collect();
            (name.to_string(), items)
        })
        .collect()
}

#[test]
fn xray_accepts_every_probe_config() {
    let exe = if cfg!(windows) {
        "windows/xray.exe"
    } else {
        "linux/xray"
    };
    let exe = root().join("core/bin").join(exe);
    if !cfg!(windows) && !exe.exists() {
        eprintln!("ядра для этой ОС нет: проверка пропущена");
        return;
    }
    let password = Secret::new("p".repeat(48));
    let dns = [std::net::SocketAddr::from(([192, 168, 1, 1], 53))];
    let mut running = Vec::new();
    for (name, items) in samples() {
        for (index, row) in plan(&items).iter().enumerate() {
            assert!(!row.groups.is_empty(), "{name}[{index}]: нечего проверять");
        }
        for (platform, interface) in [
            (Platform::Windows, Some("Ethernet")),
            (Platform::Android, None),
        ] {
            for chunk in items.chunks(MAX_ROWS) {
                let entry = Entry {
                    platform,
                    port: 20808,
                    password: &password,
                    interface,
                    dns: if interface.is_some() { &dns } else { &[] },
                };
                let Ok(config) = build(chunk, &entry) else {
                    panic!("{name}: конфиг не собрался")
                };
                let child = Command::new(&exe)
                    .args(["run", "-test", "-c", "stdin:"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn();
                let Ok(mut child) = child else {
                    panic!("нет ядра. Сначала: node scripts/fetch.mjs")
                };
                if let Some(mut stdin) = child.stdin.take() {
                    assert!(stdin.write_all(config.expose().as_bytes()).is_ok());
                }
                running.push((name.clone(), child));
            }
        }
    }
    assert!(running.len() >= 4);
    for (name, mut child) in running {
        // Конфиг и вывод ядра не печатаем: в подписке ключи и адреса.
        assert!(
            child.wait().is_ok_and(|s| s.success()),
            "{name}: ядро отказало"
        );
    }
}
