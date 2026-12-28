//! Windows: запуск приложения при входе в систему. Запись в `Run` текущего пользователя:
//! её видно и можно выключить в диспетчере задач, прав администратора она не требует.

use abs_core::ipc::NAMES;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
    RegSetKeyValueW,
};

use crate::{Autostart, Error, HIDDEN, Result};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Здесь диспетчер задач запоминает, что человек выключил запись.
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// `"C:\…\ABS VPN.exe" --hidden`.
fn command() -> Result<String> {
    let exe = std::env::current_exe()
        .map_err(|e| Error::Service(format!("путь приложения ({})", e.kind())))?;
    Ok(format!("\"{}\" {HIDDEN}", exe.display()))
}

fn delete(key: &str, name: &str) -> Result<()> {
    // SAFETY: строки заканчиваются нулём и живы на время вызова.
    let status =
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) };
    match status {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        code => Err(Error::Service(format!("автозапуск: код {code}"))),
    }
}

fn write(key: &str, name: &str, text: &str) -> Result<()> {
    let value = wide(text);
    let size = u32::try_from(size_of_val(value.as_slice())).unwrap_or(0);
    // SAFETY: буфер и его размер в байтах переданы вместе; строки заканчиваются нулём.
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            size,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(Error::Service(format!("автозапуск: код {status}")))
    }
}

/// Есть ли текстовая запись.
fn exists(key: &str, name: &str) -> bool {
    // SAFETY: данные не запрашиваем, только проверяем, что запись есть.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    status == ERROR_SUCCESS
}

/// Диспетчер задач запретил запуск: первый байт записи нечётный.
fn forbidden(key: &str, name: &str) -> bool {
    let mut data = [0u8; 64];
    let mut size = 64u32;
    // SAFETY: буфер и его размер в байтах переданы вместе.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            RRF_RT_REG_BINARY,
            std::ptr::null_mut(),
            data.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    status == ERROR_SUCCESS && size > 0 && data[0] & 1 == 1
}

pub fn get() -> Autostart {
    if !exists(RUN, NAMES.display) {
        Autostart::Off
    } else if forbidden(APPROVED, NAMES.display) {
        Autostart::TurnedOff
    } else {
        Autostart::On
    }
}

/// Отладочная сборка (`npm run app`) себя не записывает: запись пережила бы запуск и открывала
/// приложение из папки сборки.
pub fn set(on: bool, asked: bool) -> Result<()> {
    if cfg!(debug_assertions) {
        return Ok(());
    }
    if !on {
        return delete(RUN, NAMES.display);
    }
    write(RUN, NAMES.display, &command()?)?;
    if asked {
        delete(APPROVED, NAMES.display)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::{REG_BINARY, RegDeleteKeyW};

    use super::*;

    /// Запись и удаление проверяем в своём разделе реестра: настоящий автозапуск не трогаем.
    #[test]
    fn entry_round_trip() {
        let key = format!(r"Software\ABS VPN autostart test {}", std::process::id());
        assert!(!exists(&key, "a"));
        assert!(delete(&key, "a").is_ok(), "удалять нечего — не ошибка");
        assert!(write(&key, "a", "\"C:\\app.exe\" --hidden").is_ok());
        assert!(exists(&key, "a"));
        for (byte, expected) in [(2u8, false), (3, true)] {
            let data = [byte, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            // SAFETY: буфер и размер переданы вместе.
            unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    wide(&key).as_ptr(),
                    wide("b").as_ptr(),
                    REG_BINARY,
                    data.as_ptr().cast(),
                    12,
                );
            }
            assert_eq!(forbidden(&key, "b"), expected);
        }
        assert!(delete(&key, "a").is_ok());
        assert!(!exists(&key, "a"));
        // SAFETY: строка заканчивается нулём; раздел создан этим тестом.
        unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, wide(&key).as_ptr()) };
        assert!(command().is_ok_and(|c| c.starts_with('"') && c.ends_with("\" --hidden")));
    }
}
