//! Ядро: сверка файлов, проверка конфига и запуск `xray.exe`.
//!
//! - Запускается только `xray.exe` из каталога службы и только после сверки SHA-256.
//! - Конфиг уходит в ядро через stdin: на диск он не попадает.
//! - Служба и всё, что она запускает, живут в одном Job Object с «убить всё при закрытии»:
//!   служба завершилась — ядро завершается тоже.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::{BufRead as _, BufReader, Read, Write as _};
use std::os::windows::io::{AsHandle as _, AsRawHandle as _, OwnedHandle};
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use abs_core::Secret;
use abs_core::geo::GeoBases;
use abs_geo::{Bases, GEOIP, GEOSITE};
use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, WaitForSingleObject};

use crate::log;
use crate::tunnel;

/// Без окна консоли.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Сколько последних строк вывода ядра держим в памяти.
const OUTPUT_LINES: usize = 12;
/// То же для сверки маршрутов: там нужен журнал с самого запуска.
const ROUTE_LINES: usize = 2000;
const TEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Файл ядра не открылся: антивирус мог как раз его проверять. Столько раз пробуем ещё.
const READ_AGAIN: u32 = 5;
const READ_PAUSE: Duration = Duration::from_millis(300);
/// Столько ждём, пока завершённое ядро и правда закроется. Дольше не ждём: повиснув в драйвере, оно
/// не дало бы включить VPN до перезагрузки.
const STOP_TIME: Duration = Duration::from_secs(5);

/// Версия ядра, с которой собрана служба.
pub const XRAY_VERSION: &str = env!("ABS_XRAY_VERSION");

/// Где лежат файлы ядра.
#[derive(Debug, Clone)]
pub struct Paths {
    pub xray: PathBuf,
    pub wintun: PathBuf,
    pub geoip: PathBuf,
    pub geosite: PathBuf,
    /// Папка скачанных геобаз (`abs_geo::Store`).
    pub downloads: PathBuf,
    /// Контрольные суммы скачанных геобаз. `None` — базы вшитые, их суммы знает служба.
    pub sums: Option<(String, String)>,
}

impl Paths {
    /// Те же файлы ядра, но скачанные геобазы.
    pub fn with(&self, bases: &Bases) -> Self {
        Self {
            geoip: bases.dir.join(GEOIP),
            geosite: bases.dir.join(GEOSITE),
            sums: Some((bases.geoip.clone(), bases.geosite.clone())),
            ..self.clone()
        }
    }

    /// Папка, где лежат обе геобазы.
    pub fn assets(&self) -> &Path {
        self.geoip.parent().unwrap_or_else(|| Path::new("."))
    }

    /// Установленное приложение: всё в папке `core` рядом со службой.
    pub fn installed(service_exe: &Path) -> Self {
        let home = service_exe.parent().unwrap_or_else(|| Path::new("."));
        let dir = home.join("core");
        Self {
            // Каталог службы: писать туда могут только система и администраторы.
            downloads: home.join("geo"),
            sums: None,
            xray: dir.join("xray.exe"),
            wintun: dir.join("wintun.dll"),
            geoip: dir.join("geoip.dat"),
            geosite: dir.join("geosite.dat"),
        }
    }

    /// Папка проекта: для отладочного запуска и тестов.
    pub fn workspace() -> Self {
        let core = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../core");
        Self {
            downloads: core.join("../target/geo"),
            sums: None,
            xray: core.join("bin/windows/xray.exe"),
            wintun: core.join("bin/windows/wintun.dll"),
            geoip: core.join("geo/geoip.dat"),
            geosite: core.join("geo/geosite.dat"),
        }
    }

    fn checked(&self) -> [(&Path, &str); 4] {
        let (geoip, geosite) = self.sums.as_ref().map_or(
            (env!("ABS_SHA_GEOIP"), env!("ABS_SHA_GEOSITE")),
            |(geoip, geosite)| (geoip.as_str(), geosite.as_str()),
        );
        [
            (&self.xray, env!("ABS_SHA_XRAY")),
            (&self.wintun, env!("ABS_SHA_WINTUN")),
            (&self.geoip, geoip),
            (&self.geosite, geosite),
        ]
    }
}

/// Отметка сборки: скачанные геобазы действуют только с тем ядром и теми вшитыми базами,
/// при которых их проверили.
pub const BUILD: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " ",
    env!("ABS_XRAY_VERSION"),
    " ",
    env!("ABS_SHA_GEOIP"),
    " ",
    env!("ABS_SHA_GEOSITE")
);

/// Читает файл ядра. Не вышло — пробует ещё, если файл вообще есть.
fn patiently<T>(mut read: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut left = READ_AGAIN;
    loop {
        match read() {
            Err(e) if left > 0 && e.kind() != std::io::ErrorKind::NotFound => {
                left -= 1;
                std::thread::sleep(READ_PAUSE);
            }
            result => return result,
        }
    }
}

fn sha256(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Файлы ядра и геобаз те самые, с которыми собрана служба.
pub fn verify(paths: &Paths) -> Result<(), String> {
    for (path, expected) in paths.checked() {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if expected.is_empty() {
            return Err(format!("служба собрана без файла {name}"));
        }
        match patiently(|| sha256(path)) {
            Ok(actual) if actual == expected => {}
            Ok(_) => return Err(format!("файл {name} подменён или повреждён")),
            Err(e) => return Err(format!("файл {name} не читается ({})", e.kind())),
        }
    }
    Ok(())
}

pub fn geo(paths: &Paths) -> Result<GeoBases, String> {
    let read = |path: &Path| {
        patiently(|| std::fs::read(path)).map_err(|e| format!("геобаза: {}", e.kind()))
    };
    GeoBases::parse(&read(&paths.geoip)?, &read(&paths.geosite)?).map_err(|e| e.to_string())
}

/// Job Object с «убить всё при закрытии». Хэндл живёт, пока жив процесс службы.
///
/// В него входит сам процесс службы: тогда ядро попадает в Job Object в момент запуска,
/// и нет мгновения, когда оно могло бы пережить службу. Второе значение — получилось ли так;
/// если нет, ядро добавляется в Job Object сразу после запуска.
fn job() -> Result<(*mut c_void, bool), String> {
    static JOB: OnceLock<Result<(usize, bool), String>> = OnceLock::new();
    JOB.get_or_init(|| {
        // SAFETY: создаём безымянный объект без особых прав доступа.
        let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if job.is_null() {
            return Err(format!(
                "CreateJobObject: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: структура из нулей допустима, заполняем только флаги.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: указатель и размер описывают одну и ту же структуру.
        let ok = unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                u32::try_from(size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>()).unwrap_or(0),
            )
        };
        if ok == 0 {
            return Err(format!(
                "SetInformationJobObject: {}",
                std::io::Error::last_os_error()
            ));
        }
        // SAFETY: оба хэндла действительны; псевдохэндл текущего процесса закрывать не нужно.
        let own = unsafe { AssignProcessToJobObject(job, GetCurrentProcess()) } != 0;
        Ok((job as usize, own))
    })
    .clone()
    .map(|(job, own)| (job as *mut c_void, own))
}

type Output = Arc<Mutex<VecDeque<String>>>;

/// Что делать с выводом ядра.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Keep {
    /// Для журнала службы. В строках могут быть адреса: чистим сразу.
    Clean,
    /// Для сверки маршрутов: строки как есть. Серверов в таком конфиге нет, а журнал не покидает
    /// память.
    Raw,
}

/// Читает вывод ядра в кольцо из последних строк.
fn collect(stream: impl Read + Send + 'static, output: &Output, keep: Keep) {
    let output = Arc::clone(output);
    let _ = std::thread::Builder::new()
        .name("xray-output".into())
        .spawn(move || {
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                let (line, limit) = match keep {
                    Keep::Clean => (log::clean(line.trim()), OUTPUT_LINES),
                    Keep::Raw => (line, ROUTE_LINES),
                };
                if line.is_empty() {
                    continue;
                }
                let mut lines = output.lock().unwrap_or_else(PoisonError::into_inner);
                if lines.len() == limit {
                    lines.pop_front();
                }
                lines.push_back(line);
            }
        });
}

/// Запущенный `xray.exe`.
pub struct Xray {
    child: Child,
    output: Output,
    /// Не закрылся, и больше его не ждём.
    left: bool,
}

/// Ядра, которые не закрылись: их адаптер ещё стоит, хотя VPN уже не работает.
static LEFT: Mutex<Vec<OwnedHandle>> = Mutex::new(Vec::new());

/// Жив ли ещё процесс ядра, которого мы не дождались.
pub fn is_left() -> bool {
    let mut left = LEFT.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: хэндлы наши, действительны, ожидания нет.
    left.retain(
        |process| unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_OBJECT_0,
    );
    !left.is_empty()
}

fn launch(
    paths: &Paths,
    args: &[&str],
    config: &Secret<String>,
    keep: Keep,
) -> Result<Xray, String> {
    let (job, inherited) = job()?;
    let dir = paths.xray.parent().unwrap_or_else(|| Path::new("."));
    let mut child = Command::new(&paths.xray)
        .args(args)
        .current_dir(dir)
        .env("XRAY_LOCATION_ASSET", paths.assets())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("запуск: {}", e.kind()))?;
    // SAFETY: оба хэндла действительны: job живёт весь процесс, child — до конца функции.
    if !inherited && unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) } == 0 {
        let error = std::io::Error::last_os_error();
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("AssignProcessToJobObject: {error}"));
    }
    let output: Output = Arc::default();
    if let Some(stdout) = child.stdout.take() {
        collect(stdout, &output, keep);
    }
    if let Some(stderr) = child.stderr.take() {
        collect(stderr, &output, keep);
    }
    let mut xray = Xray {
        child,
        output,
        left: false,
    };
    // Закрытый stdin — конец конфига.
    let written = xray
        .child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(config.expose().as_bytes()));
    if !matches!(written, Some(Ok(()))) {
        xray.stop();
        return Err("конфиг не передан ядру".into());
    }
    Ok(xray)
}

impl Xray {
    fn stop(&mut self) {
        if self.left {
            return;
        }
        let _ = self.child.kill();
        let deadline = Instant::now() + STOP_TIME;
        while matches!(self.child.try_wait(), Ok(None)) {
            if Instant::now() >= deadline {
                log::write("ядро не закрывается: дальше его не ждём");
                self.left = true;
                if let Ok(process) = self.child.as_handle().try_clone_to_owned() {
                    LEFT.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(process);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Номер процесса: для журнала и тестов.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        self.output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }
}

impl tunnel::Core for Xray {
    fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    fn kill(&mut self) {
        self.stop();
    }

    fn output(&self) -> Vec<String> {
        self.lines()
    }
}

impl Drop for Xray {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `xray run -test`: конфиг принят ядром.
pub fn test(paths: &Paths, config: &Secret<String>) -> Result<(), String> {
    let mut xray = launch(
        paths,
        &["run", "-test", "-c", "stdin:"],
        config,
        Keep::Clean,
    )?;
    let deadline = Instant::now() + TEST_TIMEOUT;
    loop {
        match xray.child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => {
                // Вывод дочитывают потоки: даём им мгновение.
                std::thread::sleep(Duration::from_millis(50));
                return Err(xray.lines().last().cloned().unwrap_or_default());
            }
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => return Err("проверка конфига зависла".into()),
            Err(e) => return Err(format!("ожидание: {}", e.kind())),
        }
    }
}

/// Запускает туннель.
pub fn spawn(paths: &Paths, config: &Secret<String>) -> Result<Xray, String> {
    launch(paths, &["run", "-c", "stdin:"], config, Keep::Clean)
}

/// Запускает ядро для сверки маршрутов: его журнал нужен целиком. Только для конфига
/// из `abs_core::route`: серверов в нём нет.
pub fn spawn_for_route(paths: &Paths, config: &Secret<String>) -> Result<Xray, String> {
    launch(paths, &["run", "-c", "stdin:"], config, Keep::Raw)
}
