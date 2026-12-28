//! Скрытая страница «Куда пойдёт сайт» (`docs/core.md`, «Сверка маршрутов»). Только в тестовых
//! сборках: в настоящем релизе команда отвечает отказом. Введённые сайты в журнал не пишутся;
//! на Android ответ ядра на время вопроса лежит во временном файле приложения.

use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs as _};

use abs_core::AppConfig;
use abs_core::ipc::RELEASE;
use abs_core::route::{Hit, Query, host_of};
use abs_core::subscription::BEST_ID;
use serde::Serialize;
use tauri::AppHandle;
use tauri_plugin_abs_vpn::{AbsVpnExt, ProbeError};

use crate::latency::Prober;
use crate::{Sub, log};

/// То же, что `RouteView` в `src/vpn/mock.ts`.
#[derive(Debug, Serialize)]
pub struct RouteView {
    host: String,
    /// Адрес сайта узнать не удалось: правила по адресам проверены не до конца.
    no_address: bool,
    hits: Vec<Hit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RouteError {
    /// Это не адрес сайта.
    Host,
    /// Нет подписки или такого сервера.
    Server,
    /// Ядро не приняло конфиг.
    Config,
    Offline,
    Failed,
}

/// Обычный адрес в интернете, который не принадлежит ни одной частной сети. Нужен, когда
/// своего адреса у сайта нет: правила по имени работают и с ним.
const STAND_IN: Ipv4Addr = Ipv4Addr::new(1, 2, 3, 4);

/// Адрес из интернета. Ненастоящие адреса раздаёт, например, чужой VPN (198.18.0.0/15):
/// с ними сработали бы не те правила.
fn public(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || a == 100 && (64..128).contains(&b)
        || a == 198 && (18..20).contains(&b)
        || a >= 224)
}

fn address(host: &str) -> Option<Ipv4Addr> {
    (host, 443)
        .to_socket_addrs()
        .ok()?
        .find_map(|a| match a.ip() {
            IpAddr::V4(ip) if public(ip) => Some(ip),
            _ => None,
        })
}

/// `server` — id из списка; `None` — «Лучшая локация».
pub fn check(
    app: &AppHandle,
    sub: &Sub,
    prober: &Prober,
    config: &AppConfig,
    input: &str,
    server: Option<&str>,
) -> Result<RouteView, RouteError> {
    if RELEASE {
        return Err(RouteError::Failed);
    }
    let host = host_of(input).ok_or(RouteError::Host)?;
    let source = sub
        .server_config(server.unwrap_or(BEST_ID))
        .ok_or(RouteError::Server)?;
    let found = address(&host);
    let query = Query::new(&host, found.unwrap_or(STAND_IN)).ok_or(RouteError::Host)?;
    // Ядро для проверки одно: ждём, пока закончится замер задержек.
    let _turn = prober.turn();
    match app.abs_vpn().route(&source, &query, config) {
        Ok(hits) => Ok(RouteView {
            no_address: found.is_none() && query.host.is_some(),
            host,
            hits,
        }),
        Err(ProbeError::Rejected) => Err(RouteError::Config),
        Err(ProbeError::Offline) => Err(RouteError::Offline),
        Err(ProbeError::Unavailable(why)) => {
            log::write(&format!("сверка маршрутов: {why}"));
            Err(RouteError::Failed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_up_addresses_are_skipped() {
        for bad in [
            "198.18.0.7",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "0.0.0.0",
        ] {
            assert!(!bad.parse().is_ok_and(public), "{bad}");
        }
        assert!(public(STAND_IN) && public(Ipv4Addr::new(77, 88, 55, 88)));
    }
}
