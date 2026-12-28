//! Ядро для проверки задержек (`docs/core.md`, «Задержка и доступность»).
//!
//! Отдельный `xray.exe`: в нём только проверяемые серверы и вход на `127.0.0.1` с паролем
//! (`abs_core::probe`). Туннель он не трогает и сам в него не попадает: соединения привязаны
//! к настоящему сетевому адаптеру. Замер делает приложение, служба только запускает ядро
//! и держит его, пока приложение не закроет соединение.

use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use abs_core::Secret;
use abs_core::ipc::{RequestError, valid_server_id};
use abs_core::prepare::{Platform, TUN_NAME};
use abs_core::probe::{self, Entry, Item, MAX_ROWS};

use crate::core::{self, Paths, Xray};
use crate::net::RealNetwork;
use crate::tunnel::{Core as _, Uplink};
use crate::{log, net};

/// Дольше ядро для проверки не живёт, даже если приложение забыло закрыть соединение.
pub const LIFETIME: Duration = Duration::from_secs(60);
/// Столько ждём, пока ядро откроет вход.
pub(crate) const START: Duration = Duration::from_secs(8);

/// Сколько запросов сразу: одно ядро работает, один запрос ждёт очереди. Остальным — «занято»,
/// чтобы чужая программа не заняла проверками все соединения службы.
pub(crate) const MAX_REQUESTS: usize = 2;
/// Сколько ждать своей очереди.
pub(crate) const TURN_TIME: Duration = Duration::from_secs(5);

/// Место в очереди. Освобождается вместе со значением.
pub(crate) struct Turn {
    _guard: MutexGuard<'static, ()>,
    _place: Place,
}

struct Place;

static REQUESTS: AtomicUsize = AtomicUsize::new(0);

impl Drop for Place {
    fn drop(&mut self) {
        REQUESTS.fetch_sub(1, Ordering::SeqCst);
    }
}

pub(crate) fn turn(limit: usize, time: Duration) -> Result<Turn, RequestError> {
    static TURN: Mutex<()> = Mutex::new(());
    let before = REQUESTS.fetch_add(1, Ordering::SeqCst);
    let place = Place;
    if before >= limit {
        return Err(RequestError::Busy);
    }
    let deadline = Instant::now() + time;
    loop {
        let guard = match TURN.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            Err(TryLockError::WouldBlock) => return Err(RequestError::Busy),
        };
        return Ok(Turn {
            _guard: guard,
            _place: place,
        });
    }
}

/// Запущенное ядро. Останавливается, когда значение уничтожено.
pub struct Probing {
    _core: Xray,
    pub port: u16,
    pub password: Secret<String>,
    /// Ядро для проверки одно: следующая проверка ждёт, пока закончится эта.
    _turn: Turn,
}

pub(crate) fn password() -> Result<Secret<String>, String> {
    let mut random = [0u8; 24];
    getrandom::fill(&mut random).map_err(|e| format!("случайные числа: {e}"))?;
    Ok(Secret::new(
        random.iter().map(|b| format!("{b:02x}")).collect(),
    ))
}

/// Свободный порт. Займёт его другая программа раньше нас — ядро не запустится, и приложение
/// повторит проверку.
pub(crate) fn free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
        .local_addr()?
        .port())
}

fn broken(why: &str) -> RequestError {
    log::write(&format!("проверка серверов: {why}"));
    RequestError::Broken
}

/// Запускает ядро и ждёт, пока оно откроет вход. `BadConfig` — ядро не приняло какой-то
/// из серверов: какой именно, приложение узнаёт, повторяя запрос по частям.
pub fn start(paths: &Paths, items: &[Item]) -> Result<Probing, RequestError> {
    if items.is_empty() || items.len() > MAX_ROWS {
        return Err(RequestError::BadRequest);
    }
    if !items.iter().all(|item| valid_server_id(&item.server)) {
        return Err(RequestError::BadServer);
    }
    let turn = turn(MAX_REQUESTS, TURN_TIME)?;
    if net::uplink(TUN_NAME) == Uplink::Offline {
        return Err(RequestError::Offline);
    }
    let network = net::real_network(TUN_NAME).map_err(|e| broken(&e))?;
    launch(paths, items, network.as_ref(), turn)
}

/// То же в заданной сети (`None` — куда ведёт система). Для тестов: они идут одновременно
/// и ждут друг друга.
#[doc(hidden)]
pub fn start_in(
    paths: &Paths,
    items: &[Item],
    network: Option<&RealNetwork>,
) -> Result<Probing, RequestError> {
    let turn = turn(usize::MAX, Duration::from_secs(60))?;
    launch(paths, items, network, turn)
}

fn launch(
    paths: &Paths,
    items: &[Item],
    network: Option<&RealNetwork>,
    turn: Turn,
) -> Result<Probing, RequestError> {
    core::verify(paths).map_err(|e| broken(&e))?;
    let password = password().map_err(|e| broken(&e))?;
    let port = free_port().map_err(|e| broken(&format!("порт ({})", e.kind())))?;
    let entry = Entry {
        platform: Platform::Windows,
        port,
        password: &password,
        interface: network.map(|n| n.name.as_str()),
        dns: network.map_or(&[], |n| &n.dns),
    };
    let config = probe::build(items, &entry).map_err(|_| RequestError::BadConfig)?;
    // Негодный сервер отличаем от прочих бед: порт заняли, ядро закрыл антивирус.
    core::test(paths, &config).map_err(|_| RequestError::BadConfig)?;
    let mut core = core::spawn(paths, &config).map_err(|e| broken(&e))?;
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let deadline = Instant::now() + START;
    loop {
        let open = TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok();
        if core.exited() {
            return Err(broken("ядро закрылось само"));
        }
        if open {
            return Ok(Probing {
                _core: core,
                port,
                password,
                _turn: turn,
            });
        }
        if Instant::now() >= deadline {
            return Err(broken("ядро не открыло вход"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
