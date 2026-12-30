//! «Скопировать отчёт для поддержки»: собирает сведения и журналы. Что в отчёт попадает
//! и как чистится — `abs_core::report`. Отчёт всегда на русском: его читает поддержка.

use abs_core::apps::{Mode, Split};
use abs_core::diagnosis;
use abs_core::key::Redactor;
use abs_core::report::{Log, build, utc};
use abs_core::state::TunnelState;
use tauri::AppHandle;
use tauri_plugin_abs_vpn::AbsVpnExt;

use crate::latency::{Latency, Prober};
use crate::subscription::now_ms;
use crate::vpn::{Settings, Vpn};
use crate::{Sub, log};

fn yes(on: bool) -> &'static str {
    if on { "да" } else { "нет" }
}

/// Что человек скрыл и переставил: «пропали серверы» иначе не отличить от сбоя. Всё как после
/// установки — `None`, лишней строки в отчёте нет.
fn look(settings: &Settings) -> Option<String> {
    let mut parts = Vec::new();
    if !settings.hidden_servers.is_empty() {
        parts.push(format!("скрыто: {}", settings.hidden_servers.join(", ")));
    }
    if settings.sort_by_ping {
        parts.push("серверы по задержке".into());
    }
    if settings.servers_on_home && cfg!(windows) {
        parts.push("серверы на главной".into());
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

/// Сколько приложений выбрано. Каких — не пишем: это дело того, кто ими пользуется.
fn split(split: Option<Split>) -> String {
    let Some(split) = split.filter(|split| split.count > 0) else {
        return "все через VPN".into();
    };
    let mut text = match split.mode {
        Mode::Except => format!("без VPN: {}", split.count.saturating_sub(split.placed)),
        Mode::Only => format!("через VPN только: {}", split.count),
    };
    if split.placed > 0 {
        text.push_str(&format!(", через свою локацию: {}", split.placed));
    }
    text
}

/// Что выбрал человек и что из этого стоит у VPN. Названий приложений и сайтов в отчёте нет.
fn choice(mode: Mode, chosen: usize, placed: usize, real: Option<Option<Split>>) -> String {
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let chosen = Split {
        mode,
        count: count(chosen),
        placed: count(placed),
    };
    let mut text = format!("выбрано: {}", split(Some(chosen)));
    if let Some(real) = real {
        text.push_str(&format!("; у VPN стоит: {}", split(real)));
    }
    text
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
    let mut build_kind = String::new();
    if !env!("ABS_BUILD").is_empty() {
        build_kind.push_str(concat!(" · сборка ", env!("ABS_BUILD")));
    }
    if app.config().identifier.ends_with(".test") {
        build_kind.push_str(" · тестовая");
    }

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
    // Отвечает ли выбранный сервер мимо VPN: сам он недоступен или мешает что-то на устройстве.
    let checked = match latency.get(&vpn.id) {
        Some(Latency::Ok { ms, .. }) => format!("отвечает, {ms} мс"),
        Some(Latency::Down) => "не отвечает".into(),
        Some(Latency::Checking) => "идёт".into(),
        None => "не было".into(),
    };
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
        ("Локация", format!("{}; проверка: {checked}", vpn.server)),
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
    let on = vpn.state == Some(TunnelState::On);
    let (apps, sites) = (settings.apps.choice(), settings.sites.picks());
    let text = choice(
        apps.mode,
        apps.apps.len(),
        apps.places.len(),
        on.then_some(vpn.apps),
    );
    facts.push(("Приложения", text));
    if !sites.sites.is_empty() {
        let (count, placed) = (sites.sites.len(), sites.places.len());
        let text = choice(sites.mode, count, placed, on.then_some(vpn.sites));
        facts.push(("Сайты", text));
    }
    if let Some(text) = look(settings) {
        facts.push(("Внешний вид", text));
    }
    let (app_log, service) = (log::own_tail(), service_log());
    if let Some((secs, verdict)) = diagnosis::last(&service) {
        // Как и выше, без секунд и без года.
        let time: String = utc(secs).chars().skip(5).take(11).collect();
        facts.push(("Разбор сбоя", format!("{verdict} ({time})")));
    }
    let near = app.abs_vpn().neighbours();
    if !near.is_empty() {
        facts.push(("Рядом работают", near.join(", ")));
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_servers_are_reported() {
        let mut settings = Settings::default();
        assert_eq!(look(&settings), None);
        settings.hidden_servers = vec!["lte".into(), "other".into()];
        settings.sort_by_ping = true;
        assert_eq!(
            look(&settings).as_deref(),
            Some("скрыто: lte, other; серверы по задержке")
        );
    }
}
