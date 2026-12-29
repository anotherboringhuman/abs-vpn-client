//! Разбор всех подписок из `samples/` и сверка с эталоном `node scripts/sub.mjs check`.
//! Если Node.js нет, сверка пропускается, остальные проверки работают.

use std::path::{Path, PathBuf};
use std::process::Command;

use abs_core::AppConfig;
use abs_core::subscription::{BEST_ID, Parsed, Server, ServerList, parse_body};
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

/// Подписки — файлы с массивом конфигов (`normalized-windows.json` — один готовый конфиг).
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
    files
}

fn parse(text: &str) -> Parsed {
    match parse_body(text, &app()) {
        Ok(p) => p,
        Err(e) => panic!("sample does not parse: {e}"),
    }
}

#[test]
fn every_sample_parses() {
    let files = subscriptions();
    assert!(files.len() >= 3, "{files:?}");
    for (name, text) in files {
        let parsed = parse(&text);
        for server in parsed.list.servers().chain(parsed.list.best.iter()) {
            // Ни одной строки со стрелками и ни одного эмодзи в названии.
            assert!(!server.name.contains('⬇'), "{name}: {}", server.name);
            assert!(
                !server
                    .name
                    .chars()
                    .any(|c| ('\u{1F1E6}'..='\u{1F1FF}').contains(&c)),
                "{name}: {}",
                server.name
            );
            assert!(!server.id.is_empty());
        }
        for section in &parsed.list.sections {
            assert!(
                !section.servers.is_empty(),
                "{name}: пустая секция {}",
                section.id
            );
            assert!(!section.title.contains('⬇'), "{name}: {}", section.title);
        }
    }
}

#[test]
fn subscription_sample() {
    let parsed = parse(&read("subscription.json"));
    let list = &parsed.list;
    let best = list
        .best
        .as_ref()
        .map(|b| (b.id.as_str(), b.country.clone(), b.markers.len()));
    assert_eq!(
        best,
        Some((BEST_ID, None, 0)),
        "«Лучшая локация» без страны и меток"
    );
    let ids: Vec<Option<&str>> = list.sections.iter().map(|s| s.known.as_deref()).collect();
    assert_eq!(ids, vec![None, Some("mobile"), None]);
    assert_eq!(list.sections[2].title, "Новая группа");
    let all: Vec<&str> = list.sections[0]
        .servers
        .iter()
        .map(|s| s.name.as_str())
        .collect();
    assert_eq!(
        all,
        vec!["Германия", "Нидерланды", "Швеция", "Польша", "Польша 2"]
    );
    assert_eq!(list.unknown_markers, vec!["🧪".to_string()]);
    let sweden = &list.sections[0].servers[2];
    assert_eq!(sweden.protocol.map(|p| p.label()), Some("Hysteria 2"));
    assert_eq!(sweden.country.as_deref(), Some("se"));
}

#[test]
fn panel_messages_are_not_servers() {
    let parsed = parse(&read("subscription-placeholders.json"));
    assert!(parsed.list.is_empty());
    assert!(parsed.list.messages > 0);
}

#[test]
fn ids_are_stable_and_unique() {
    for (name, text) in subscriptions() {
        let a = parse(&text);
        let b = parse(&text);
        let ids: Vec<&String> = a.list.servers().map(|s| &s.id).collect();
        let again: Vec<&String> = b.list.servers().map(|s| &s.id).collect();
        assert_eq!(ids, again, "{name}");
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "{name}");
    }
}

fn read(name: &str) -> String {
    match std::fs::read_to_string(root().join("samples").join(name)) {
        Ok(t) => t,
        Err(e) => panic!("{name}: {e}"),
    }
}

/// Строка сервера в формате `check` из `scripts/sub.mjs`.
fn check_line(server: &Server, name: &str, configs: &[Value]) -> String {
    const SERVICE: [&str; 6] = ["freedom", "direct", "blackhole", "block", "dns", "loopback"];
    let names = |p: &str| match p {
        "vless" => "VLESS".to_string(),
        "hysteria" => "Hysteria 2".to_string(),
        "trojan" => "Trojan".to_string(),
        "shadowsocks" => "Shadowsocks".to_string(),
        "vmess" => "VMess".to_string(),
        other => other.to_string(),
    };
    let config = &configs[server.config];
    let mut kinds: Vec<String> = Vec::new();
    for o in config["outbounds"].as_array().into_iter().flatten() {
        let p = o["protocol"].as_str().unwrap_or("");
        if SERVICE.contains(&p) {
            continue;
        }
        let k = names(p);
        if !kinds.contains(&k) {
            kinds.push(k);
        }
    }
    let country = server
        .country
        .as_deref()
        .map_or("--".to_string(), str::to_uppercase);
    let markers = if server.markers.is_empty() {
        String::new()
    } else {
        format!("  [{}]", server.markers.join(", "))
    };
    let balancer = if server.balancer {
        format!(" · балансер, серверов: {}", server.proxies)
    } else {
        String::new()
    };
    format!(
        "  {country}  {name}{markers}  · {}{balancer}",
        kinds.join(", ")
    )
}

/// (секция, строка) для каждого сервера, как его покажет приложение.
fn rust_view(list: &ServerList, configs: &[Value]) -> Vec<(String, String)> {
    let app = app();
    let mut out = Vec::new();
    for section in &list.sections {
        let title = match &section.known {
            Some(id) => app
                .sections
                .iter()
                .find(|s| &s.id == id)
                .map(|s| s.ru.clone())
                .or_else(|| {
                    let part = app.subsections.iter().find(|s| &s.id == id);
                    part.map(|s| s.ru.clone())
                })
                .unwrap_or_default(),
            None if section.title.is_empty() => app.default_section.ru.clone(),
            None => section.title.clone(),
        };
        // Эталон не нумерует одинаковые названия: «Польша 2» сравниваем как «Польша».
        let mut seen: Vec<&str> = Vec::new();
        for server in &section.servers {
            let base = server
                .name
                .rsplit_once(' ')
                .filter(|(base, n)| n.parse::<u32>().is_ok() && seen.contains(base))
                .map_or(server.name.as_str(), |(base, _)| base);
            seen.push(&server.name);
            out.push((title.to_uppercase(), check_line(server, base, configs)));
        }
    }
    out
}

/// (секция, строка) из вывода `node scripts/sub.mjs check`.
fn node_view(output: &str) -> (bool, Vec<(String, String)>) {
    let mut section = String::new();
    let mut lines = Vec::new();
    let mut best = false;
    for line in output.lines() {
        if line.trim().is_empty() || line.starts_with("Серверов:") {
            continue;
        }
        if line.starts_with("На что обратить") || line.starts_with("Проблем не")
        {
            break;
        }
        if !line.starts_with(' ') {
            section = line.split("   (").next().unwrap_or(line).to_string();
            continue;
        }
        if line.contains('⚡') {
            best = true;
            continue;
        }
        if line.contains("[сообщение панели]") {
            continue;
        }
        lines.push((section.clone(), line.to_string()));
    }
    (
        best,
        lines
            .into_iter()
            .filter(|(s, _)| s != "АВТОМАТИЧЕСКИ")
            .collect(),
    )
}

#[test]
fn matches_reference_script() {
    let node = Command::new("node").arg("--version").output();
    if node.is_err() {
        eprintln!("Node.js не найден: сверка с scripts/sub.mjs пропущена");
        return;
    }
    for (name, text) in subscriptions() {
        let output = Command::new("node")
            .current_dir(root())
            .args(["scripts/sub.mjs", "check", &format!("samples/{name}")])
            .output();
        let Ok(output) = output else {
            panic!("node did not start")
        };
        assert!(
            output.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let (node_best, expected) = node_view(&String::from_utf8_lossy(&output.stdout));
        let parsed = parse(&text);
        let actual = rust_view(&parsed.list, parsed.configs.expose());
        assert_eq!(
            parsed.list.best.is_some(),
            node_best,
            "{name}: «Лучшая локация»"
        );
        assert_eq!(
            expected.is_empty(),
            parsed.list.servers().next().is_none(),
            "{name}: эталон не разобран"
        );
        assert_eq!(actual, expected, "{name}");
    }
}

// ---------------------------------------------------------------- ответ панели целиком

use abs_core::subscription::{Limit, ResponseError, SubscriptionError, parse_response};

#[test]
fn not_found_and_server_errors() {
    let body = read("subscription.json");
    assert_eq!(
        parse_response(404, [], &body, &app()).err(),
        Some(ResponseError::NotFound(404))
    );
    assert_eq!(
        parse_response(502, [], &body, &app()).err(),
        Some(ResponseError::Status(502))
    );
    assert_eq!(
        parse_response(200, [], "<!doctype html><html></html>", &app()).err(),
        Some(ResponseError::Body(SubscriptionError::NotArray))
    );
    assert_eq!(
        parse_response(200, [("x-hwid-not-supported", "true")], &body, &app()).err(),
        Some(ResponseError::HwidNotSupported)
    );
}

#[test]
fn expired_subscription_is_accepted_with_limit() {
    let body = read("subscription-placeholders.json");
    let headers = [(
        "subscription-userinfo",
        "upload=0; download=0; total=0; expire=1700000000",
    )];
    let Ok((info, parsed)) = parse_response(200, headers, &body, &app()) else {
        panic!("placeholders parse");
    };
    assert_eq!(info.limit(1_800_000_000_000), Some(Limit::Expired));
    assert!(parsed.list.is_empty());
}

#[test]
fn devices_limit_comes_from_header() {
    let body = read("subscription-placeholders.json");
    let headers = [("x-hwid-max-devices-reached", "true")];
    let Ok((info, _)) = parse_response(200, headers, &body, &app()) else {
        panic!("placeholders parse");
    };
    assert_eq!(info.limit(0), Some(Limit::Devices));
}
