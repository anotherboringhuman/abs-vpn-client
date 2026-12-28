//! Именованный канал службы. Доступ — системе, администраторам и тем, кто вошёл в систему
//! за этим компьютером; по сети подключиться нельзя.

use std::fs::File;
use std::os::windows::io::FromRawHandle as _;

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

/// Система, администраторы и владелец канала (сама служба) — всё. Вошедшие за компьютером
/// (INTERACTIVE) — только читать и писать данные (`PIPE_CLIENT_ACCESS`): без права создавать
/// свои экземпляры канала, то есть отвечать приложению вместо службы.
const ACCESS: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;0x12008b;;;IU)";
const BUFFER: u32 = 64 * 1024;

pub struct Listener {
    name: Vec<u16>,
    descriptor: PSECURITY_DESCRIPTOR,
    /// Экземпляр, который ждёт следующего клиента. Он есть всегда: имя канала никто не займёт.
    waiting: HANDLE,
}

// SAFETY: хэндлы и описатель безопасности не привязаны к потоку.
unsafe impl Send for Listener {}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

impl Listener {
    /// Создаёт канал. Ошибка, если канал с таким именем уже кто-то создал.
    pub fn new(name: &str) -> std::io::Result<Self> {
        let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let sddl = wide(ACCESS);
        // SAFETY: строка заканчивается нулём, descriptor получает память от LocalAlloc.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &raw mut descriptor,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut listener = Self {
            name: wide(name),
            descriptor,
            waiting: INVALID_HANDLE_VALUE,
        };
        listener.waiting = listener.instance(true)?;
        Ok(listener)
    }

    fn instance(&self, first: bool) -> std::io::Result<HANDLE> {
        let attributes = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
            lpSecurityDescriptor: self.descriptor,
            bInheritHandle: 0,
        };
        let open_mode = PIPE_ACCESS_DUPLEX
            | if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            };
        // SAFETY: имя заканчивается нулём, attributes и описатель живы на время вызова.
        let handle = unsafe {
            CreateNamedPipeW(
                self.name.as_ptr(),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                BUFFER,
                BUFFER,
                0,
                &raw const attributes,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        Ok(handle)
    }

    /// Ждёт клиента и отдаёт его соединение.
    pub fn accept(&mut self) -> std::io::Result<File> {
        if self.waiting == INVALID_HANDLE_VALUE {
            self.waiting = self.instance(false)?;
        }
        // SAFETY: waiting — действительный экземпляр канала.
        let connected = unsafe { ConnectNamedPipe(self.waiting, std::ptr::null_mut()) } != 0
            // SAFETY: читаем код ошибки предыдущего вызова в этом же потоке.
            || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        let error = std::io::Error::last_os_error();
        // Следующий экземпляр создаём до того, как отдать этот.
        let next = self.instance(false);
        let current = std::mem::replace(&mut self.waiting, INVALID_HANDLE_VALUE);
        // SAFETY: хэндл наш, File закроет его при удалении.
        let file = unsafe { File::from_raw_handle(current) };
        self.waiting = next?;
        if !connected {
            return Err(error);
        }
        Ok(file)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if self.waiting != INVALID_HANDLE_VALUE {
            // SAFETY: хэндл наш и больше не используется.
            unsafe { CloseHandle(self.waiting) };
        }
        // SAFETY: память выделена ConvertStringSecurityDescriptor через LocalAlloc.
        unsafe { LocalFree(self.descriptor) };
    }
}
