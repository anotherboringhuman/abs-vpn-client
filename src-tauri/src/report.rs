//! «Скопировать отчёт для поддержки»: собирает сведения и журналы. Что в отчёт попадает
//! и как чистится — `abs_core::report`. Отчёт всегда на русском: его читает поддержка.

use abs_core::apps::{Mode, Split};
use abs_core::key::Redactor;
use abs_core::report::{Log, build, utc};
use abs_core::state::TunnelState;
use tauri::AppHandle;
use tauri_plugin_abs_vpn::AbsVpnExt;

use crate::latency::{Latency, Prober};
use crate::subscription::now_ms;
use crate::vpn::Vpn;
use crate::{Sub, log};

fn yes(on: bool) -> &'static str {
    if on { "да" } else { "нет" }
}

/// Сколько приложений выбрано. Каких — не пишем: это дело того, кто ими пользуется.
fn apps(split: Option<Split>) -> String {
    match split {
        None | Some(Split { count: 0, .. }) => "все через VPN".into(),
        Some(Split { mode, count }) => match mode {
            Mode::Except => format!("без VPN: {count}"),
            Mode::Only => format!("через VPN только: {count}"),
        },
    }
}

/// Версия ядра из того же файла, по которому его скачивает сборка.
fn core_version() -> String {
    serde_json::from_str::<serde_json::Value>(include_str!("../../core/versions.json"))
        .ok()
        .and_then(|v| Some(v.get("xray")?.get("version")?.as_str()?.to_string()))
        .unwrap_or_default()
}

/// Журнал службы лежит рядом с приложением, читать его могут все.
#[cfg(windows)]
fn service_log() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("logs")))
        .map(|dir| log::tail(&dir, "service"))
        .unwrap_or_default()
}

/// Процесс `:vpn` пишет в журнал Android. Свои строки приложению отдают без разрешений.
#[cfg(target_os = "android")]
fn service_log() -> String {
    let output = std::process::Command::new("/system/bin/logcat")
        .args(["-d", "-v", "epoch", "-t", "200", "-s", "AbsVpn:I"])
        .output();
    let Ok(output) = output else {
        return String::new();
    };
    // `  1798020247.123  4321  4399 I AbsVpn  : текст` → `1798020247 текст`.
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let secs = line.trim_start().split('.').next()?;
            secs.parse::<u64>().ok()?;
            let (_, text) = line.split_once("AbsVpn")?;
            Some(format!("{secs} {}\n", text.trim_start_matches([' ', ':'])))
        })
        .collect()
}

#[cfg(not(any(windows, target_os = "android")))]
fn service_log() -> String {
    String::new()
}

/// Текст отчёта; `None` — очистка не собралась, и показывать ничего нельзя.
pub fn text(app: &AppHandle, sub: &Sub, prober: &Prober, vpn: &Vpn) -> Option<String> {
    let redactor = Redactor::new().ok()?;
    let now = now_ms();
    let device = app.abs_vpn().device();
    let vpn = vpn.facts();
    let build_kind = if app.config().identifier.ends_with(".test") {
        " · тестовая"
    } else {
        ""
    };

    let mut state = match vpn.state {
        None => "служба не отвечает".to_string(),
        Some(TunnelState::Off) => "выключен".into(),
        Some(TunnelState::Connecting) => "подключается".into(),
        Some(TunnelState::Reconnecting) => "переподключается".into(),
        Some(TunnelState::On) => match vpn.since {
            Some(since) => format!("включён {} мин", now.saturating_sub(since) / 60_000),
            None => "включён".into(),
        },
    };
    if let Some(error) = vpn.error {
        state.push_str(&format!(", ошибка {error:?}"));
    }
    if let Some(reason) = vpn.reason {
        state.push_str(&format!(", причина {reason:?}"));
    }

    let latency = prober.view();
    let count = |f: fn(&Latency) -> bool| latency.values().filter(|l| f(l)).count();
    let servers = format!(
        "{}, отвечают {}, недоступны {}",
        sub.server_ids().len(),
        count(|l| matches!(l, Latency::Ok { .. })),
        count(|l| matches!(l, Latency::Down)),
    );
    let settings = &vpn.settings;
    let mut facts = vec![
        (
            "",
            format!(
                "ABS VPN {} · Xray {}{build_kind}",
                app.package_info().version,
                core_version()
            ),
        ),
        (
            "Устройство",
            format!("{} {}, {}", device.os, device.os_version, device.model),
        ),
        // Без секунд: «10:04:05» очистка приняла бы за адрес IPv6.
        ("Время (UTC)", utc(now / 1000).chars().take(16).collect()),
        ("VPN", state),
        ("Локация", vpn.server),
        ("Подписка", sub.report(now)),
        ("Серверов", servers),
        (
            "Настройки",
            format!(
                "автоподключение {}, Kill Switch {}, запуск с системой {}, язык {:?}",
                yes(settings.auto_connect),
                yes(settings.kill_switch),
                yes(settings.launch_at_startup),
                settings.language
            ),
        ),
    ];
    let chosen = Split {
        mode: settings.apps.mode,
        count: u32::try_from(settings.apps.chosen().len()).unwrap_or(u32::MAX),
    };
    let mut text = format!("выбрано: {}", apps(Some(chosen)));
    if vpn.state == Some(TunnelState::On) {
        text.push_str(&format!("; у VPN стоит: {}", apps(vpn.apps)));
    }
    facts.push(("Приложения", text));
    let (app_log, service) = (log::own_tail(), service_log());
    let name = if cfg!(windows) { "служба" } else { "vpn" };
    Some(build(
        &redactor,
        &facts,
        &[
            Log {
                name: "",
                text: &app_log,
            },
            Log {
                name,
                text: &service,
            },
        ],
    ))
}
