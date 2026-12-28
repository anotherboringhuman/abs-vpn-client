//! Windows: DPAPI (`CryptProtectData`) в области текущего пользователя и сведения о системе из реестра.

use std::ptr::{null, null_mut};

use abs_core::key::Device;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};

use crate::{Error, Result};

/// Дополнительная «соль» DPAPI: другая программа того же пользователя не расшифрует наши файлы
/// простым вызовом `CryptUnprotectData` без неё.
const ENTROPY: &[u8] = b"ABS VPN vault v1";

fn blob(data: &[u8]) -> Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len())
            .map_err(|_| Error::Vault("слишком большие данные".into()))?,
        pbData: data.as_ptr().cast_mut(),
    })
}

/// Копирует результат DPAPI и освобождает его память.
fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
    if out.pbData.is_null() {
        return Vec::new();
    }
    // SAFETY: DPAPI вернула буфер pbData длиной cbData; копируем его до LocalFree.
    let bytes = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize) }.to_vec();
    // SAFETY: буфер выделен DPAPI через LocalAlloc и больше не используется.
    unsafe { LocalFree(out.pbData.cast()) };
    bytes
}

pub fn seal(data: &[u8]) -> Result<Vec<u8>> {
    let input = blob(data)?;
    let entropy = blob(ENTROPY)?;
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: все указатели живы на время вызова, out заполняет DPAPI.
    let ok = unsafe {
        CryptProtectData(
            &input,
            null(),
            &entropy,
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(Error::Vault(format!(
            "CryptProtectData: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(take(out))
}

pub fn open(data: &[u8]) -> Result<Vec<u8>> {
    let input = blob(data)?;
    let entropy = blob(ENTROPY)?;
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // SAFETY: все указатели живы на время вызова, out заполняет DPAPI.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            null_mut(),
            &entropy,
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        return Err(Error::Vault(format!(
            "CryptUnprotectData: {}",
            std::io::Error::last_os_error()
        )));
    }
    Ok(take(out))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Строковое значение из `HKEY_LOCAL_MACHINE`, пусто — если его нет.
fn registry(key: &str, value: &str) -> String {
    let key = wide(key);
    let value = wide(value);
    let mut buffer = [0u16; 256];
    let mut size = u32::try_from(std::mem::size_of_val(&buffer)).unwrap_or(0);
    // SAFETY: буфер и его размер в байтах переданы вместе; строки заканчиваются нулём.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return String::new();
    }
    let len = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..len]).trim().to_string()
}

/// Язык интерфейса Windows двумя буквами: `ru`, `en`; для остальных — пусто.
pub fn language() -> String {
    // SAFETY: функция без параметров, возвращает число.
    let id = unsafe { GetUserDefaultUILanguage() };
    // Младшие 10 бит — основной язык: 0x19 русский, 0x09 английский.
    match id & 0x3ff {
        0x19 => "ru".into(),
        0x09 => "en".into(),
        _ => String::new(),
    }
}

pub fn device() -> Device {
    const NT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    const BIOS: &str = r"HARDWARE\DESCRIPTION\System\BIOS";
    let build = registry(NT, "CurrentBuild");
    // В реестре у Windows 11 по-прежнему «Windows 10»: различаем по номеру сборки.
    let major = if build.parse::<u32>().is_ok_and(|b| b >= 22000) {
        "11"
    } else {
        "10"
    };
    let display = registry(NT, "DisplayVersion");
    let os_version = match (build.is_empty(), display.is_empty()) {
        (true, _) => major.to_string(),
        (false, true) => format!("{major} ({build})"),
        (false, false) => format!("{major} {display} ({build})"),
    };
    let maker = registry(BIOS, "SystemManufacturer");
    let product = registry(BIOS, "SystemProductName");
    let model = format!("{maker} {product}").trim().to_string();
    Device {
        os: "Windows".into(),
        os_version,
        model: if model.is_empty() { "PC".into() } else { model },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open() {
        let Ok(sealed) = seal(b"secret text") else {
            panic!("seal")
        };
        assert!(!sealed.windows(6).any(|w| w == b"secret"));
        assert_eq!(open(&sealed).ok(), Some(b"secret text".to_vec()));
        // Испорченные данные не расшифровываются.
        let mut broken = sealed;
        if let Some(last) = broken.last_mut() {
            *last ^= 0xff;
        }
        assert!(open(&broken).is_err());
    }

    #[test]
    fn device_is_windows() {
        let d = device();
        assert_eq!(d.os, "Windows");
        assert!(d.os_version.starts_with("1"), "{}", d.os_version);
    }
}
