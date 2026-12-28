//! Обновление геобаз в фоне (`docs/core.md`, «Геобазы»).
//!
//! Только пока VPN включён и только через него: каждый сокет привязан к адаптеру туннеля.
//! Туннель пропал — загрузка обрывается, а не уходит мимо него. Провайдер загрузок не видит.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use abs_core::Secret;
use abs_core::prepare::{TUN_NAME, adapt};
use abs_core::state::TunnelState;
use abs_geo::http::{Dial, Http};
use abs_geo::{Step, Store};

use crate::core::{self, Paths};
use crate::server::Windows;
use crate::tunnel::{Engine, Platform as _};
use crate::{log, net};

/// Как часто смотрим, не пора ли. Сама проверка — раз в сутки (`abs_geo`).
const PERIOD: Duration = Duration::from_secs(5 * 60);
const DNS_TIME: Duration = Duration::from_secs(5);

struct Tunnel;

fn adapter() -> Result<u32, String> {
    net::tun_index(TUN_NAME).ok_or_else(|| "VPN выключен".into())
}

impl Dial for Tunnel {
    fn resolve(&self, host: &str) -> Result<Ipv4Addr, String> {
        net::resolve_in_tunnel(adapter()?, host, DNS_TIME)
    }

    fn connect(&self, to: SocketAddr, timeout: Duration) -> Result<TcpStream, String> {
        let IpAddr::V4(ip) = to.ip() else {
            return Err("не IPv4".into());
        };
        net::connect(adapter()?, ip, to.port(), timeout)
    }
}

/// Одна проверка. `None` — ещё рано. Новые базы заработают со следующего подключения.
pub fn update(
    store: &Store,
    paths: &Paths,
    fetch: &dyn abs_geo::Fetch,
    running: Option<Secret<String>>,
    aliases: &BTreeMap<String, String>,
    now_ms: u64,
) -> Option<String> {
    let candidate = match store.check(paths.assets(), fetch, now_ms) {
        Step::NotDue => return None,
        Step::Same => return Some("новых нет".into()),
        Step::Doubt(why) => return Some(format!("новые выглядят подозрительно, ждём: {why}")),
        Step::Failed(why) => return Some(format!("не обновились: {why}")),
        Step::Ready(candidate) => candidate,
    };
    let new = paths.with(&candidate.bases);
    // Конфиг, с которым VPN работает сейчас, готовили по прежним базам. Категория могла исчезнуть
    // насовсем: при следующем подключении правило с ней уберётся, убираем и здесь.
    let running = running.and_then(|config| {
        let mut config: serde_json::Value = serde_json::from_str(config.expose()).ok()?;
        adapt(&mut config, &core::geo(&new).ok()?, aliases);
        Some(Secret::new(config.to_string()))
    });
    // Сначала все категории, потом этот конфиг.
    for config in std::iter::once(Secret::new(candidate.everything)).chain(running) {
        if core::verify(&new).is_err() || core::test(&new, &config).is_err() {
            store.refuse(now_ms);
            return Some("ядро не приняло новые, остались прежние".into());
        }
    }
    Some(match store.accept(&candidate.bases, now_ms) {
        Ok(()) => "обновились, заработают со следующего подключения".into(),
        Err(why) => format!("не обновились: {why}"),
    })
}

/// Живёт столько же, сколько служба.
pub fn start(engine: Engine<Windows>) {
    let _ = std::thread::Builder::new()
        .name("geo".into())
        .spawn(move || {
            let http = Http::through(Tunnel);
            loop {
                std::thread::sleep(PERIOD);
                if engine.status().state != TunnelState::On {
                    continue;
                }
                let platform = engine.platform();
                if let Some(result) = platform.update_bases(&http, platform.now_ms()) {
                    log::write(&format!("геобазы: {result}"));
                }
            }
        });
}
