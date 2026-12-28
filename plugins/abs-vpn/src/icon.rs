//! Windows: значок окна нужного размера. Tauri даёт окну одну картинку 32×32, и Windows грубо
//! сжимает её до 16×16 в заголовке. В `icon.ico` есть готовые картинки для каждого масштаба:
//! просим систему взять их.

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXSMICON,
    SendMessageW, WM_SETICON,
};

/// Под этим номером Tauri вшивает `icon.ico` в приложение (`WINDOWS_APP_ICON_RESOURCE_ID`).
pub const RESOURCE: u16 = 32512;

/// Сторона значка в трее при масштабе основного экрана.
pub fn tray_size() -> u32 {
    // SAFETY: функция без указателей; при ошибке возвращает 0.
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
    u32::try_from(size).ok().filter(|n| *n > 0).unwrap_or(16)
}

/// Ставит окну значки для заголовка (16) и панели задач (32) с учётом масштаба экрана.
/// `window` — HWND числом. Вызывать при создании окна и когда окно перенесли на экран с другим масштабом.
pub fn set(window: isize, scale: f64) {
    for (kind, side) in [(ICON_SMALL, 16.0), (ICON_BIG, 32.0)] {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "размер значка — десятки пикселей"
        )]
        let side = (side * scale).round() as i32;
        // SAFETY: номер ресурса вместо строки (MAKEINTRESOURCE); картинка живёт до конца процесса,
        // окно может пользоваться ею всё это время.
        unsafe {
            let icon = LoadImageW(
                GetModuleHandleW(std::ptr::null()),
                RESOURCE as usize as *const u16,
                IMAGE_ICON,
                side,
                side,
                LR_DEFAULTCOLOR,
            );
            if !icon.is_null() {
                SendMessageW(window as HWND, WM_SETICON, kind as usize, icon as isize);
            }
        }
    }
}
