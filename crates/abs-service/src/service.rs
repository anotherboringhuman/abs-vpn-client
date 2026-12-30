//! Служба в Windows: запуск диспетчером служб, установка и удаление.
//!
//! `abs-service.exe install`, `uninstall`, `prepare` и `restore` вызывает установщик с правами
//! администратора.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use abs_core::ipc::NAMES;
use windows_service::service::{
    PowerEventParam, ServiceAccess, ServiceAction, ServiceActionType, ServiceControl,
    ServiceControlAccept, ServiceErrorControl, ServiceExitCode, ServiceFailureActions,
    ServiceFailureResetPeriod, ServiceInfo, ServiceStartType, ServiceState, ServiceStatus,
    ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

use crate::core::Paths;
use crate::system::tool;
use crate::{block, log, server, swap, updates};

const DESCRIPTION: &str =
    "Держит VPN-соединение приложения ABS VPN. Если службу остановить, VPN не включится.";

/// Журнал лежит в каталоге службы: писать туда могут только система и администраторы.
/// В общей папке вроде ProgramData обычный пользователь мог бы заранее подложить ссылку
/// и заставить службу писать от имени системы в чужое место.
fn log_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default()
        .join("logs")
}

define_windows_service!(ffi_service_main, service_main);

fn service_main(_arguments: Vec<OsString>) {
    log::init(log_dir(), false);
    if let Err(e) = run_service() {
        log::write(&format!("служба остановилась с ошибкой: {e}"));
    }
}

fn status(state: ServiceState, exit: u32) -> ServiceStatus {
    ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: if state == ServiceState::Running {
            ServiceControlAccept::STOP
                | ServiceControlAccept::SHUTDOWN
                | ServiceControlAccept::POWER_EVENT
        } else {
            ServiceControlAccept::empty()
        },
        exit_code: ServiceExitCode::Win32(exit),
        checkpoint: 0,
        wait_hint: Duration::from_secs(10),
        process_id: None,
    }
}

/// Что Windows просит у службы.
enum Signal {
    Stop,
    /// Компьютер выключается или перезагружается.
    PowerOff,
    /// Компьютер проснулся.
    Wake,
}

fn run_service() -> Result<(), String> {
    let (sender, signals) = mpsc::channel::<Signal>();
    let handle = service_control_handler::register(NAMES.service, move |control| {
        let signal = match control {
            ServiceControl::Stop => Signal::Stop,
            ServiceControl::Shutdown => Signal::PowerOff,
            ServiceControl::PowerEvent(
                PowerEventParam::ResumeAutomatic | PowerEventParam::ResumeSuspend,
            ) => Signal::Wake,
            // Остальные новости о питании службе не нужны.
            ServiceControl::Interrogate | ServiceControl::PowerEvent(_) => {
                return ServiceControlHandlerResult::NoError;
            }
            _ => return ServiceControlHandlerResult::NotImplemented,
        };
        let _ = sender.send(signal);
        ServiceControlHandlerResult::NoError
    })
    .map_err(|e| e.to_string())?;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let engine = match server::engine(Paths::installed(&exe)) {
        Ok(engine) => engine,
        Err(why) => {
            // Служба работать не будет, а без неё блокировку в приложении не снять.
            release_block();
            let _ = handle.set_service_status(status(ServiceState::Stopped, 1));
            return Err(why);
        }
    };
    handle
        .set_service_status(status(ServiceState::Running, 0))
        .map_err(|e| e.to_string())?;
    log::write(&format!(
        "служба {} запущена, ядро {}",
        env!("CARGO_PKG_VERSION"),
        crate::core::XRAY_VERSION
    ));

    let serving = engine.clone();
    std::thread::Builder::new()
        .name("pipe".into())
        .spawn(move || server::serve(&serving, &NAMES))
        .map_err(|e| e.to_string())?;
    updates::start(engine.clone());

    let power_off = loop {
        match signals.recv() {
            Ok(Signal::Wake) => {
                log::write("компьютер проснулся");
                engine.wake();
            }
            Ok(Signal::PowerOff) => break true,
            Ok(Signal::Stop) | Err(_) => break false,
        }
    };
    let _ = handle.set_service_status(status(ServiceState::StopPending, 0));
    // Ядро останавливается вместе со службой: адаптер, маршруты и фильтры уходят с ним.
    if power_off {
        engine.halt();
    } else {
        engine.shutdown();
    }
    log::write("служба остановлена");
    let _ = handle.set_service_status(status(ServiceState::Stopped, 0));
    Ok(())
}

fn release_block() {
    match block::remove() {
        Ok(0) => {}
        Ok(_) => log::write("Kill Switch: блокировка снята"),
        Err(why) => log::write(&format!("Kill Switch: блокировка не снялась ({why})")),
    }
}

/// Каталог службы — на запись только системе и администраторам, остальным чтение и запуск.
fn protect_directory(dir: &Path) -> Result<(), String> {
    if dir.components().count() < 3 {
        return Err("служба лежит слишком близко к корню диска".into());
    }
    // Владелец — администраторы: прежний владелец папки не сможет вернуть себе право записи.
    icacls(dir, &["/setowner", "*S-1-5-32-544", "/T", "/C", "/Q"])
        .map_err(|why| format!("владелец каталога не сменился ({why})"))?;
    set_rights(dir)
}

fn icacls(dir: &Path, args: &[&str]) -> Result<(), String> {
    let status = std::process::Command::new(tool("icacls.exe"))
        .arg(dir)
        .args(args)
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("icacls: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "icacls {}: код {status}",
            args.first().unwrap_or(&"")
        ))
    }
}

/// Права каталога: система и администраторы — всё, пользователи и приложения из магазина —
/// чтение и запуск. Файлы внутри получают те же права по наследству.
pub fn set_rights(dir: &Path) -> Result<(), String> {
    // Сначала у всего внутри — только унаследованные права: чужих разрешений не остаётся.
    icacls(dir, &["/reset", "/T", "/C", "/Q"])?;
    // Потом права на сам каталог, без /T: Windows сама раздаёт их файлам внутри.
    // С /T icacls ставит те же записи и на файлы, а флаги (OI)(CI) бывают только у папок:
    // файл остаётся совсем без прав, и даже система не может его запустить (так сломалась 0.4.0).
    icacls(
        dir,
        &[
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-544:(OI)(CI)F",
            "*S-1-5-32-545:(OI)(CI)RX",
            "*S-1-15-2-1:(OI)(CI)RX",
            "/C",
            "/Q",
        ],
    )?;
    // Ядру Kill Switch выход в интернет разрешает. Поэтому запускать его может только служба:
    // иначе любая программа вышла бы мимо блокировки через наш же xray.exe. Остальным — чтение.
    let xray = Paths::installed(&dir.join("abs-service.exe")).xray;
    if xray.exists() {
        // Флагов (OI)(CI) здесь нет нарочно: это файл, а не папка.
        icacls(
            &xray,
            &[
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-18:F",
                "*S-1-5-32-544:F",
                "*S-1-5-32-545:R",
                "/C",
                "/Q",
            ],
        )?;
    }
    Ok(())
}

/// Права на саму службу. Система и администраторы — как обычно. Вошедшие за компьютером — смотреть
/// состояние и запускать (`RP`): остановленную службу приложение поднимет само, без перезагрузки.
/// Останавливать и менять её они по-прежнему не могут.
const SERVICE_RIGHTS: &str = "D:(A;;CCLCSWRPWPDTLOCRRC;;;SY)(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;BA)\
                              (A;;CCLCSWRPLOCRRC;;;IU)(A;;CCLCSWLOCRRC;;;SU)";

fn allow_start() -> Result<(), String> {
    let status = std::process::Command::new(tool("sc.exe"))
        .args(["sdset", NAMES.service, SERVICE_RIGHTS])
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("sc: {}", e.kind()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("sc sdset: код {status}"))
    }
}

fn wait_for(
    service: &windows_service::service::Service,
    state: ServiceState,
    time: Duration,
) -> bool {
    let deadline = Instant::now() + time;
    loop {
        if service
            .query_status()
            .is_ok_and(|s| s.current_state == state)
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn stop_and_wait(service: &windows_service::service::Service) {
    if service
        .query_status()
        .is_ok_and(|s| s.current_state != ServiceState::Stopped)
    {
        let _ = service.stop();
        wait_for(service, ServiceState::Stopped, Duration::from_secs(20));
    }
}

fn install() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // Служба ставится только из папки приложения, где рядом лежит ядро: так случайный запуск
    // из папки сборки не закроет её и не зарегистрирует службу без ядра.
    let paths = Paths::installed(&exe);
    crate::core::verify(&paths)
        .map_err(|why| format!("рядом нет файлов ядра ({why}): службу ставит установщик"))?;
    if let Some(dir) = exe.parent() {
        protect_directory(dir)?;
        // Скачанные базы служба сверяет с записью, которая лежит рядом с ними. До смены прав
        // положить их сюда мог кто угодно, а от прежней сборки они всё равно не действуют.
        match std::fs::remove_dir_all(&paths.downloads) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!("старые геобазы не удалились: {}", e.kind()));
            }
            _ => {}
        }
    }
    // Ещё раз после смены прав: файлы целы и читаются от имени системы.
    crate::core::verify(&paths).map_err(|why| format!("ядро после смены прав: {why}"))?;
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .map_err(|e| format!("диспетчер служб: {e}"))?;
    let info = ServiceInfo {
        name: OsString::from(NAMES.service),
        display_name: OsString::from(NAMES.display),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: vec![OsString::from("run")],
        dependencies: vec![],
        account_name: None,
        account_password: None,
    };
    let access = ServiceAccess::CHANGE_CONFIG
        | ServiceAccess::START
        | ServiceAccess::STOP
        | ServiceAccess::QUERY_STATUS;
    // Обновление поверх: служба уже есть — останавливаем и меняем путь.
    let service = match manager.open_service(NAMES.service, access) {
        Ok(service) => {
            stop_and_wait(&service);
            service
                .change_config(&info)
                .map_err(|e| format!("настройка службы: {e}"))?;
            service
        }
        Err(_) => manager
            .create_service(&info, access)
            .map_err(|e| format!("создание службы: {e}"))?,
    };
    let _ = service.set_description(DESCRIPTION);
    // Упала — Windows запускает её заново.
    let restart = |seconds| ServiceAction {
        action_type: ServiceActionType::Restart,
        delay: Duration::from_secs(seconds),
    };
    let _ = service.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart(1), restart(3), restart(10)]),
    });
    let _ = service.set_failure_actions_on_non_crash_failures(true);
    // Не вышло — приложение просто дождётся службы, как раньше.
    if let Err(why) = allow_start() {
        eprintln!("abs-service: право запускать службу не выдалось ({why})");
    }
    service
        .start(&[] as &[&OsStr])
        .map_err(|e| format!("запуск службы: {e}"))?;
    if !wait_for(&service, ServiceState::Running, Duration::from_secs(15)) {
        return Err("служба не запустилась за 15 секунд".into());
    }
    // Новая версия работает: прежние файлы больше не понадобятся.
    if let Some(dir) = paths.xray.parent().and_then(Path::parent) {
        swap::clean(dir);
    }
    Ok(())
}

fn uninstall() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("диспетчер служб: {e}"))?;
    let access = ServiceAccess::STOP | ServiceAccess::QUERY_STATUS | ServiceAccess::DELETE;
    let Ok(service) = manager.open_service(NAMES.service, access) else {
        // Службы нет, но блокировка от неё могла остаться.
        return block::remove().map(|_| ());
    };
    // Остановка службы останавливает ядро: адаптер, маршруты и фильтры исчезают вместе с ним.
    stop_and_wait(&service);
    let deleted = service
        .delete()
        .map_err(|e| format!("удаление службы: {e}"));
    // Служба снимает блокировку сама. Ещё раз — на случай, если она зависла или упала:
    // после удаления приложения интернет обязан работать.
    block::remove()?;
    deleted
}

/// Останавливает службу и ждёт, пока она отпустит свои файлы: перед обновлением приложения.
/// Эта же команда возвращает интернет, если что-то пошло не так: блокировка снимается всегда.
fn stop() -> Result<(), String> {
    let stopped = stop_service();
    block::remove()?;
    stopped
}

fn stop_service() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| format!("диспетчер служб: {e}"))?;
    let access = ServiceAccess::STOP | ServiceAccess::QUERY_STATUS;
    let Ok(service) = manager.open_service(NAMES.service, access) else {
        return Ok(());
    };
    stop_and_wait(&service);
    if !wait_for(&service, ServiceState::Stopped, Duration::from_secs(1)) {
        return Err("служба не остановилась".into());
    }
    // Состояние «остановлена» приходит чуть раньше, чем процесс закрывает файлы.
    std::thread::sleep(Duration::from_millis(700));
    Ok(())
}

/// Папка приложения, которую назвал установщик.
fn app_dir() -> Result<PathBuf, String> {
    std::env::args_os()
        .nth(2)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute() && dir.components().count() >= 3)
        .ok_or_else(|| "не названа папка приложения".into())
}

/// Перед обновлением: остановить прежнюю службу и отодвинуть её файлы. Запускает эту команду
/// новая `abs-service.exe` из установщика. Не вышло — файлы остались на месте.
fn prepare() -> Result<(), String> {
    let dir = app_dir()?;
    stop_service()?;
    // Не снялась — снимет или поставит заново служба новой версии.
    let _ = block::remove();
    swap::set_aside(&dir)
}

/// Запуск без диспетчера служб, от имени разработчика: только в отладочной сборке.
#[cfg(debug_assertions)]
fn console() -> Result<(), String> {
    log::init(std::env::temp_dir().join("abs-service-dev"), true);
    let engine = server::engine(Paths::workspace())?;
    log::write("отладочный запуск без службы");
    updates::start(engine.clone());
    server::serve(&engine, &NAMES);
    Ok(())
}

pub fn main() -> ExitCode {
    let command = std::env::args().nth(1).unwrap_or_default();
    let result = match command.as_str() {
        "run" => service_dispatcher::start(NAMES.service, ffi_service_main)
            .map_err(|e| format!("запускается только диспетчером служб Windows: {e}")),
        "install" => install(),
        "uninstall" => uninstall(),
        "stop" => stop(),
        "prepare" => prepare(),
        "restore" => app_dir().and_then(|dir| swap::restore(&dir)),
        #[cfg(debug_assertions)]
        "console" => console(),
        _ => Err("использование: abs-service install | uninstall | stop".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("abs-service: {why}");
            ExitCode::FAILURE
        }
    }
}
