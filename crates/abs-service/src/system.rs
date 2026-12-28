//! Программы самой Windows.

use std::os::windows::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};

use abs_core::split::Package;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW,
    RegOpenKeyExW,
};
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

/// Программа из папки `System32`. Папку спрашиваем у Windows, а не берём из переменной
/// `SystemRoot`: переменные окружения обычный пользователь меняет без прав администратора,
/// и установщик, запущенный с этими правами, выполнил бы чужую программу.
pub fn tool(name: &str) -> PathBuf {
    let mut buffer = [0u16; 512];
    let size = u32::try_from(buffer.len()).unwrap_or(0);
    // SAFETY: буфер жив до конца вызова, его длина передана верно.
    let written = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), size) } as usize;
    // Ноль — ошибка, больше буфера — столько нужно места: ни того ни другого на деле не бывает.
    let dir = match buffer.get(..written) {
        Some(path) if !path.is_empty() => PathBuf::from(std::ffi::OsString::from_wide(path)),
        _ => PathBuf::from(r"C:\Windows\System32"),
    };
    dir.join(name)
}

/// Полный путь с настоящими именами папок, какими их видит ядро. `None` — такого пути нет.
pub fn plain_path(path: &Path) -> Option<String> {
    let full = path.canonicalize().ok()?;
    let full = full.to_str()?;
    Some(match full.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => full.strip_prefix(r"\\?\").unwrap_or(full).to_string(),
    })
}

/// Папки всех программ из Microsoft Store: список, который Windows ведёт для всего компьютера.
/// Писать в него могут только система и администраторы. Если папка — ссылка на другую (игры
/// из приложения Xbox), узнаём и настоящую: сами файлы не открываем.
pub fn packages() -> Vec<Package> {
    let Some(list) = Key::open(PACKAGES) else {
        return Vec::new();
    };
    (0..MAX_PACKAGES)
        .map_while(|index| list.child(index))
        .filter_map(|name| list.text(&name, "Path"))
        .filter(|path| {
            path.to_ascii_lowercase().contains(r"\windowsapps\") && !path.contains(['/', '\0'])
        })
        .map(|path| Package {
            real: plain_path(Path::new(&path)).filter(|real| *real != path),
            path,
        })
        .collect()
}

const PACKAGES: &str = r"SOFTWARE\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\PackageRepository\Packages";
/// На обычном компьютере их сотни.
const MAX_PACKAGES: u32 = 20_000;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Раздел реестра компьютера, открытый на чтение.
struct Key(HKEY);

impl Key {
    fn open(path: &str) -> Option<Self> {
        let mut key = std::ptr::null_mut();
        // SAFETY: строка оканчивается нулём, указатель на key действителен.
        let code = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                wide(path).as_ptr(),
                0,
                KEY_READ,
                &raw mut key,
            )
        };
        (code == ERROR_SUCCESS).then_some(Self(key))
    }

    /// Имя вложенного раздела с номером `index`; `None` — их меньше.
    fn child(&self, index: u32) -> Option<String> {
        let mut name = [0u16; 256];
        let mut len = 256;
        // SAFETY: ключ открыт, в name места ровно на len знаков, остальное не нужно.
        let code = unsafe {
            RegEnumKeyExW(
                self.0,
                index,
                name.as_mut_ptr(),
                &raw mut len,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        (code == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&name[..len as usize]))
    }

    fn text(&self, child: &str, value: &str) -> Option<String> {
        let mut data = [0u16; 1024];
        let mut size = u32::try_from(size_of_val(&data)).ok()?;
        // SAFETY: строки оканчиваются нулём, в data места ровно на size байт. Функция сама
        // проверяет, что значение — строка, и дописывает ноль.
        let code = unsafe {
            RegGetValueW(
                self.0,
                wide(child).as_ptr(),
                wide(value).as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        let len = data.iter().position(|c| *c == 0)?;
        (code == ERROR_SUCCESS && len > 0).then(|| String::from_utf16_lossy(&data[..len]))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: ключ открыт в `open` и больше нигде не закрывается.
        unsafe { RegCloseKey(self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::{Package, packages, plain_path, tool};

    /// Игра из приложения Xbox: её папка — ссылка на настоящую.
    #[test]
    fn a_link_leads_to_the_real_folder() {
        let folder = std::env::temp_dir().join(format!("abs-link-{}", std::process::id()));
        let (real, link) = (folder.join("Content"), folder.join("link"));
        assert!(std::fs::create_dir_all(&real).is_ok());
        let made = std::process::Command::new(tool("cmd.exe"))
            .args(["/c", "mklink", "/J"])
            .args([&link, &real])
            .output();
        assert!(made.is_ok_and(|out| out.status.success()));
        assert_eq!(plain_path(&link), plain_path(&real));
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// В любой Windows есть программы из магазина: калькулятор, сам магазин.
    #[test]
    fn store_programs_have_folders() {
        let list = packages();
        assert!(!list.is_empty());
        for Package { path, real } in &list {
            assert_eq!(
                path.split('\\').next_back().map(|n| n.contains('_')),
                Some(true)
            );
            assert!(real.as_ref().is_none_or(|real| real != path));
        }
    }

    #[test]
    fn plain_path_has_the_real_names() {
        let Some(path) = plain_path(std::path::Path::new(r"c:\WINDOWS\system32")) else {
            panic!("путь")
        };
        assert!(path.starts_with(r"C:\"), "{path}");
        assert!(path.ends_with("System32"), "{path}");
        assert!(plain_path(std::path::Path::new(r"C:\no such folder")).is_none());
    }

    #[test]
    fn tools_come_from_the_real_system_folder() {
        for name in ["icacls.exe", "ipconfig.exe"] {
            let path = tool(name);
            assert!(path.is_absolute() && path.is_file(), "{}", path.display());
            let parent = path.parent().and_then(|p| p.file_name());
            assert!(parent.is_some_and(|p| p.eq_ignore_ascii_case("System32")));
        }
    }
}
