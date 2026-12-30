//! Windows: клиент канала службы (`abs_core::ipc`). Одна строка JSON — запрос, одна — ответ.

use std::fs::{File, OpenOptions};
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::time::Duration;

use abs_core::ipc::{NAMES, PIPE_CLIENT_ACCESS, Request, Response};
use abs_core::state::Status;
use windows_sys::Win32::Foundation::{ERROR_PIPE_BUSY, ERROR_SERVICE_ALREADY_RUNNING};
use windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION;
use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
use windows_sys::Win32::System::Services::{
    CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
    SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START,
    SERVICE_STATUS_PROCESS, SERVICE_STOPPED, StartServiceW,
};

use crate::{Error, Result};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Номер процесса нашей службы по данным Windows. `None` — служба не установлена или остановлена.
fn service_pid() -> Option<u32> {
    service_status(NAMES.service)
        .map(|status| status.dwProcessId)
        .filter(|pid| *pid != 0)
}

/// Работает ли драйвер с таким именем: Windows ведёт их вместе со службами.
pub fn driver_works(name: &str) -> bool {
    service_status(name).is_some_and(|status| status.dwCurrentState == SERVICE_RUNNING)
}

/// Запускает нашу службу, если она остановлена: право на это даёт установщик (`service.rs`,
/// `allow_start`). Остановить её без прав администратора нельзя.
pub fn start_service() -> Result<bool> {
    let stopped = service_status(NAMES.service)
        .ok_or_else(|| Error::Service("служба не установлена".into()))?
        .dwCurrentState
        == SERVICE_STOPPED;
    if !stopped {
        return Ok(false);
    }
    // SAFETY: строки заканчиваются нулём, хэндлы закрываются здесь же. Код ошибки читаем в том же
    // потоке сразу после вызова.
    let result = unsafe {
        let manager = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if manager.is_null() {
            return Err(Error::Service(std::io::Error::last_os_error().to_string()));
        }
        let service = OpenServiceW(manager, wide(NAMES.service).as_ptr(), SERVICE_START);
        let result = if !service.is_null() && StartServiceW(service, 0, std::ptr::null()) != 0 {
            Ok(true)
        } else {
            Err(std::io::Error::last_os_error())
        };
        if !service.is_null() {
            CloseServiceHandle(service);
        }
        CloseServiceHandle(manager);
        result
    };
    match result {
        // Windows успела раньше нас.
        Err(e) if e.raw_os_error() == i32::try_from(ERROR_SERVICE_ALREADY_RUNNING).ok() => {
            Ok(false)
        }
        result => result.map_err(|e| Error::Service(e.to_string())),
    }
}

/// Что Windows знает о службе или драйвере. `None` — такой нет.
fn service_status(name: &str) -> Option<SERVICE_STATUS_PROCESS> {
    // SAFETY: строки заканчиваются нулём, хэндлы закрываются ниже.
    unsafe {
        let manager = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if manager.is_null() {
            return None;
        }
        let service = OpenServiceW(manager, wide(name).as_ptr(), SERVICE_QUERY_STATUS);
        let mut found = None;
        if !service.is_null() {
            let mut status: SERVICE_STATUS_PROCESS = std::mem::zeroed();
            let mut needed = 0u32;
            let ok = QueryServiceStatusEx(
                service,
                SC_STATUS_PROCESS_INFO,
                (&raw mut status).cast(),
                u32::try_from(size_of::<SERVICE_STATUS_PROCESS>()).unwrap_or(0),
                &raw mut needed,
            );
            if ok != 0 {
                found = Some(status);
            }
            CloseServiceHandle(service);
        }
        CloseServiceHandle(manager);
        found
    }
}

/// На другом конце канала — именно наша служба, а не программа, занявшая её имя.
fn is_our_service(pipe: &File) -> bool {
    // Отладочная сборка работает и со службой, запущенной разработчиком без установки.
    if cfg!(debug_assertions) {
        return true;
    }
    let mut server = 0u32;
    // SAFETY: хэндл канала действителен, server — указатель на u32.
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &raw mut server) } == 0 {
        return false;
    }
    service_pid() == Some(server)
}

fn open() -> Result<File> {
    let unavailable = |why: String| Error::Service(why);
    for _ in 0..40 {
        // SECURITY_IDENTIFICATION: служба может узнать, кто подключился, но не действовать от нашего имени.
        let opened = OpenOptions::new()
            .access_mode(PIPE_CLIENT_ACCESS)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(NAMES.pipe);
        match opened {
            Ok(pipe) if is_our_service(&pipe) => return Ok(pipe),
            Ok(_) => return Err(unavailable("на канале не наша служба".into())),
            Err(e) if e.raw_os_error() == i32::try_from(ERROR_PIPE_BUSY).ok() => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(unavailable(format!("канал не открылся ({})", e.kind()))),
        }
    }
    Err(unavailable("канал занят".into()))
}

fn send(pipe: &mut File, request: &Request) -> Result<()> {
    let mut line = serde_json::to_string(request).map_err(|e| Error::Service(e.to_string()))?;
    line.push('\n');
    pipe.write_all(line.as_bytes())
        .map_err(|e| Error::Service(format!("запрос не отправлен ({})", e.kind())))
}

/// Одна команда службе.
pub fn request(request: &Request) -> Result<Response> {
    let mut pipe = open()?;
    send(&mut pipe, request)?;
    let mut answer = String::new();
    BufReader::new(pipe)
        .read_line(&mut answer)
        .map_err(|e| Error::Service(format!("нет ответа ({})", e.kind())))?;
    serde_json::from_str(&answer).map_err(|_| Error::Service("ответ службы не разобран".into()))
}

/// Команда, действие которой длится, пока открыто соединение: закрыли — служба всё остановила.
pub fn hold(request: &Request) -> Result<(File, Response)> {
    let mut pipe = open()?;
    send(&mut pipe, request)?;
    let mut answer = String::new();
    BufReader::new(&pipe)
        .read_line(&mut answer)
        .map_err(|e| Error::Service(format!("нет ответа ({})", e.kind())))?;
    let response = serde_json::from_str(&answer)
        .map_err(|_| Error::Service("ответ службы не разобран".into()))?;
    Ok((pipe, response))
}

/// Следит за состоянием службы, пока жив процесс. `None` — служба недоступна.
pub fn watch(mut on_status: impl FnMut(Option<Status>)) -> ! {
    let mut available = true;
    loop {
        if let Ok(mut pipe) = open()
            && send(&mut pipe, &Request::Watch {}).is_ok()
        {
            for line in BufReader::new(pipe).lines() {
                let Ok(line) = line else { break };
                if let Ok(Response::Status(status)) = serde_json::from_str(&line) {
                    available = true;
                    on_status(Some(status));
                }
            }
        }
        if available {
            available = false;
            on_status(None);
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}
