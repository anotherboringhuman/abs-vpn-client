//! Windows: запуск скачанного установщика новой версии.

use std::fs::OpenOptions;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_CANCELLED, GetLastError};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows_sys::Win32::UI::Shell::{
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::{Error, Install, RESUME, Result};

/// Ключи установщика Tauri (NSIS): только полоса прогресса без вопросов, потом запустить
/// приложение; `/UPDATE` — не создавать ярлыки заново. `/ARGS` — последним: до конца строки.
fn arguments(resume: bool) -> String {
    let args = if resume {
        format!(" /ARGS {RESUME}")
    } else {
        String::new()
    };
    format!("/P /R /UPDATE{args}")
}

fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// Права администратора Windows спрашивает сама: они указаны в самом установщике.
pub fn run(path: &Path, sha256: &str, resume: bool) -> Result<Install> {
    let failed = |what: &str| Error::Service(format!("установщик: {what}"));
    // Пока файл открыт, никто не может его поменять: запускаем то же самое, что проверили.
    // Закроется он вместе с приложением.
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
        .map_err(|_| failed("файл не открылся"))?;
    let (found, _) = abs_core::notice::sha256(&file).map_err(|_| failed("файл не прочитался"))?;
    if !found.eq_ignore_ascii_case(sha256) {
        return Err(failed("SHA-256 не совпал"));
    }
    let (name, args) = (wide(path.as_os_str()), wide(arguments(resume).as_ref()));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: u32::try_from(size_of::<SHELLEXECUTEINFOW>()).unwrap_or(0),
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: name.as_ptr(),
        lpParameters: args.as_ptr(),
        nShow: SW_SHOWNORMAL,
        hwnd: null_mut(),
        ..SHELLEXECUTEINFOW::default()
    };
    // SAFETY: структура заполнена целиком, строки с нулём на конце живы до возврата.
    let started = unsafe { ShellExecuteExW(&raw mut info) } != 0;
    if started {
        std::mem::forget(file);
        return Ok(Install::Started);
    }
    // SAFETY: функция без аргументов, вызвана сразу после неудачи.
    match unsafe { GetLastError() } {
        ERROR_CANCELLED => Ok(Install::Cancelled),
        code => Err(failed(&format!("не запустился ({code})"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_flag_goes_last() {
        assert_eq!(arguments(false), "/P /R /UPDATE");
        assert_eq!(arguments(true), "/P /R /UPDATE /ARGS --connect");
    }

    #[test]
    fn changed_file_does_not_start() {
        let path = std::env::temp_dir().join(format!("abs-installer-{}.exe", std::process::id()));
        let _ = std::fs::write(&path, b"abc");
        assert!(run(&path, &"0".repeat(64), false).is_err());
        let _ = std::fs::remove_file(path);
    }
}
