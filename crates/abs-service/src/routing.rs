//! Сверка маршрутов: какое правило владельца сработает для сайта (`docs/core.md`).
//! Только для тестовой сборки.
//!
//! Отдельное ядро с копией конфига, в которой вместо серверов заглушки (`abs_core::route`):
//! туннель оно не трогает и наружу ничего не отправляет.

use std::net::Ipv4Addr;

use abs_core::ipc::RequestError;
use abs_core::prepare::Platform;
use abs_core::route::{self, Hit, Query};
use abs_core::{AppConfig, Secret};
use abs_probe::route::{ask, wait_open};
use serde_json::Value;

use crate::core::{self, Paths};
use crate::log;
use crate::probing::{MAX_REQUESTS, START, TURN_TIME, free_port, password, turn};

fn broken(why: &str) -> RequestError {
    log::write(&format!("сверка маршрутов: {why}"));
    RequestError::Broken
}

/// `paths` — с теми геобазами, с которыми подключится VPN.
pub fn check(
    paths: &Paths,
    app: &AppConfig,
    config: &Secret<Value>,
    host: &str,
    ip: Ipv4Addr,
) -> Result<Vec<Hit>, RequestError> {
    let query = Query::new(host, ip).ok_or(RequestError::BadRequest)?;
    let _turn = turn(MAX_REQUESTS, TURN_TIME)?;
    core::verify(paths).map_err(|e| broken(&e))?;
    let source = Secret::new(abs_core::routing::apply(config.expose(), app));
    check_now(paths, app, &source, &query)
}

/// То же без очереди и сверки файлов, правила — какие есть в `config`. Для тестов: их сотни, и они идут одновременно.
#[doc(hidden)]
pub fn check_now(
    paths: &Paths,
    app: &AppConfig,
    config: &Secret<Value>,
    query: &Query,
) -> Result<Vec<Hit>, RequestError> {
    let geo = core::geo(paths).map_err(|e| broken(&e))?;
    let password = password().map_err(|e| broken(&e))?;
    let port = free_port().map_err(|e| broken(&format!("порт ({})", e.kind())))?;
    let entry = route::Entry {
        platform: Platform::Windows,
        port,
        password: &password,
        log: None,
        assets: None,
    };
    let plan = route::build(config.expose(), query, &entry, &geo, &app.geo_aliases)
        .map_err(|_| RequestError::BadConfig)?;
    core::test(paths, &plan.config).map_err(|_| RequestError::BadConfig)?;
    let core = core::spawn_for_route(paths, &plan.config).map_err(|e| broken(&e))?;
    if !wait_open(port, START) {
        return Err(broken("ядро не открыло вход"));
    }
    let entry = abs_probe::Entry { port, password };
    Ok(ask(&plan, &entry, query, &|| core.lines().join("\n")))
}
