//! Windows: программы, которые работают прямо сейчас. Так в список попадает то, чего нет ни в меню
//! «Пуск», ни в магазинах игр: достаточно запустить программу и открыть экран «Приложения».

use std::collections::{BTreeMap, BTreeSet};

use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, FILETIME, HWND, INVALID_HANDLE_VALUE,
    LPARAM,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, TCP_TABLE_OWNER_PID_CONNECTIONS, UDP_TABLE_OWNER_PID,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible,
};
use windows_sys::core::BOOL;

/// Дальше этого цепочку «кто кого запустил» не смотрим.
const MAX_CHAIN: usize = 32;
/// Адреса IPv4 в таблицах соединений Windows.
const IPV4: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub parent: u32,
    pub path: String,
    /// Когда запущен. Номер закрытой программы Windows отдаёт новой, и та оказалась бы «отцом»
    /// тех, кто старше её.
    pub started: u64,
    /// У программы есть окно с заголовком.
    pub window: bool,
    /// Она сейчас связана с интернетом.
    pub online: bool,
}

/// Незнакомая работающая программа.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stranger {
    pub path: String,
    /// Номера строк списка, чьи программы её запустили.
    pub from: BTreeSet<usize>,
}

/// Программы, о которых список не знает: с окном или помощники тех, кто в списке. Помощник без
/// окна интересен, только если сам выходит в интернет: иначе выбирать его незачем.
/// `row` — чья это программа, `skip` — такие не показываем никогда.
pub fn strangers(
    all: &BTreeMap<u32, Process>,
    row: impl Fn(&str) -> Option<usize>,
    skip: impl Fn(&str) -> bool,
) -> Vec<Stranger> {
    let from = |process: &Process| {
        let mut child = process;
        for _ in 0..MAX_CHAIN {
            child = all
                .get(&child.parent)
                .filter(|parent| parent.started <= child.started)?;
            if let Some(found) = row(&child.path) {
                return Some(found);
            }
        }
        None
    };
    let mut seen: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    for process in all.values() {
        if skip(&process.path) || row(&process.path).is_some() {
            continue;
        }
        let from = from(process);
        if process.window || process.online && from.is_some() {
            seen.entry(process.path.clone()).or_default().extend(from);
        }
    }
    seen.into_iter()
        .map(|(path, from)| Stranger { path, from })
        .collect()
}

/// Все программы, про которые Windows нам рассказывает: службы и защищённые процессы — нет.
pub fn processes() -> BTreeMap<u32, Process> {
    let (windows, online) = (windows(), online());
    parents()
        .into_iter()
        .filter_map(|(id, parent)| {
            let (path, started) = image(id)?;
            Some((
                id,
                Process {
                    parent,
                    path,
                    started,
                    window: windows.contains(&id),
                    online: online.contains(&id),
                },
            ))
        })
        .collect()
}

/// Кто кого запустил: номер программы и номер запустившей.
fn parents() -> Vec<(u32, u32)> {
    snapshot(|entry| (entry.th32ProcessID, entry.th32ParentProcessID))
}

/// Имена файлов всех работающих программ и служб маленькими буквами, без папок.
pub fn names() -> BTreeSet<String> {
    let name = |entry: &PROCESSENTRY32W| {
        let name = &entry.szExeFile;
        let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
        String::from_utf16_lossy(&name[..len]).to_lowercase()
    };
    snapshot(name).into_iter().collect()
}

fn snapshot<T>(take: impl Fn(&PROCESSENTRY32W) -> T) -> Vec<T> {
    let mut list = Vec::new();
    // SAFETY: обычный вызов; снимок закрываем ниже один раз.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return list;
    }
    let mut entry = PROCESSENTRY32W {
        dwSize: u32::try_from(size_of::<PROCESSENTRY32W>()).unwrap_or(0),
        ..PROCESSENTRY32W::default()
    };
    // SAFETY: снимок открыт, размер записи указан в ней самой.
    let mut more = unsafe { Process32FirstW(snapshot, &raw mut entry) } != 0;
    while more {
        list.push(take(&entry));
        // SAFETY: то же.
        more = unsafe { Process32NextW(snapshot, &raw mut entry) } != 0;
    }
    // SAFETY: снимок наш и больше не нужен.
    unsafe { CloseHandle(snapshot) };
    list
}

/// Файл программы и когда её запустили.
fn image(id: u32) -> Option<(String, u64)> {
    // SAFETY: обычный вызов; описатель закрываем ниже один раз.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id) };
    if process.is_null() {
        return None;
    }
    let mut path = [0u16; 2048];
    let mut len = 2048;
    let mut times = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut times;
    // SAFETY: описатель открыт; длина буфера и места под времена переданы верно.
    let known = unsafe {
        let named = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &raw mut len) != 0;
        let timed = GetProcessTimes(
            process,
            &raw mut *created,
            &raw mut *exited,
            &raw mut *kernel,
            &raw mut *user,
        ) != 0;
        CloseHandle(process);
        named && timed
    };
    let path = String::from_utf16(path.get(..len as usize)?).ok()?;
    let started = u64::from(times[0].dwHighDateTime) << 32 | u64::from(times[0].dwLowDateTime);
    (known && !path.is_empty()).then_some((path, started))
}

/// Таблица Windows из чисел по 4 байта: сначала число строк, потом сами строки.
fn table(read: impl Fn(*mut core::ffi::c_void, *mut u32) -> u32) -> Vec<u32> {
    let mut data = vec![0u32; 4096];
    // Пока спрашиваем второй раз, таблица может вырасти ещё.
    for _ in 0..5 {
        let mut size = u32::try_from(size_of_val(data.as_slice())).unwrap_or(0);
        match read(data.as_mut_ptr().cast(), &raw mut size) {
            ERROR_SUCCESS => return data,
            ERROR_INSUFFICIENT_BUFFER => data = vec![0; size as usize / 4 + 1024],
            _ => break,
        }
    }
    Vec::new()
}

/// Строки таблицы, по `N` чисел в каждой.
fn table_rows<const N: usize>(table: &[u32]) -> impl Iterator<Item = &[u32; N]> {
    let (count, rows) = table.split_first().unwrap_or((&0, &[]));
    rows.as_chunks::<N>().0.iter().take(*count as usize)
}

/// Номера программ, которые сейчас связаны с кем-то вне этого компьютера. По UDP собеседника
/// Windows не знает, поэтому верим любому открытому порту.
fn online() -> BTreeSet<u32> {
    // SAFETY: место под таблицу и его размер переданы вместе, больше Windows не запишет.
    let tcp = table(|data, size| unsafe {
        GetExtendedTcpTable(data, size, 0, IPV4, TCP_TABLE_OWNER_PID_CONNECTIONS, 0)
    });
    // SAFETY: то же.
    let udp = table(|data, size| unsafe {
        GetExtendedUdpTable(data, size, 0, IPV4, UDP_TABLE_OWNER_PID, 0)
    });
    // Адреса записаны байтами по порядку: 127 — сам компьютер.
    let outside = |address: u32| address.to_ne_bytes()[0] != 127;
    let tcp = table_rows::<6>(&tcp)
        .filter(|[_, _, _, address, ..]| *address != 0 && outside(*address))
        .map(|row| row[5]);
    let udp = table_rows::<3>(&udp)
        .filter(|[address, ..]| outside(*address))
        .map(|row| row[2]);
    tcp.chain(udp).collect()
}

/// Номера программ, у которых есть видимое окно с заголовком.
fn windows() -> BTreeSet<u32> {
    unsafe extern "system" fn each(window: HWND, list: LPARAM) -> BOOL {
        let mut id = 0;
        // SAFETY: окно только что назвала Windows, а list — указатель на множество из `windows`:
        // оно живёт дольше перебора, и больше его никто не трогает.
        unsafe {
            if IsWindowVisible(window) != 0 && GetWindowTextLengthW(window) > 0 {
                GetWindowThreadProcessId(window, &raw mut id);
                (*(list as *mut BTreeSet<u32>)).insert(id);
            }
        }
        1
    }
    let mut list = BTreeSet::new();
    // SAFETY: each не хранит указатель и не паникует; перебор кончается до выхода из функции.
    unsafe { EnumWindows(Some(each), &raw mut list as LPARAM) };
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows называет и саму проверку, и системные службы, к которым доступа нет.
    #[test]
    fn names_of_running_programs_are_read() {
        let names = names();
        let own = std::env::current_exe().ok();
        let own = own.and_then(|p| Some(p.file_name()?.to_string_lossy().to_lowercase()));
        assert!(own.is_some_and(|own| names.contains(&own)));
        assert!(names.contains("services.exe"));
    }

    fn process(parent: u32, path: &str, started: u64, window: bool) -> Process {
        Process {
            parent,
            path: path.into(),
            started,
            window,
            online: false,
        }
    }

    #[test]
    fn finds_who_started_a_program() {
        let mut all: BTreeMap<u32, Process> = [
            (1, process(0, r"C:\Windows\explorer.exe", 1, true)),
            (2, process(1, r"D:\Prism\prism.exe", 2, true)),
            // Через командную строку — всё равно от Prism.
            (3, process(2, r"C:\Windows\System32\cmd.exe", 3, false)),
            (4, process(3, r"C:\Java\bin\javaw.exe", 4, true)),
            (5, process(1, r"D:\Моя игра\game.exe", 5, true)),
            (6, process(1, r"C:\Drivers\tray.exe", 6, false)),
            // Номер 2 раньше был у другой программы: Prism моложе своего «сына».
            (7, process(2, r"D:\Old\old.exe", 1, true)),
            // Сам себе отец: перебор всё равно кончается.
            (8, process(8, r"D:\Loop\loop.exe", 8, false)),
            (9, process(2, r"D:\Quiet\quiet.exe", 9, false)),
            (10, process(4, r"D:\Online\online.exe", 10, false)),
            // Одного помощника запускают разные программы.
            (11, process(0, r"D:\Chat\chat.exe", 1, true)),
            (12, process(11, r"D:\Online\online.exe", 12, false)),
        ]
        .into();
        for id in [6, 10, 12] {
            if let Some(process) = all.get_mut(&id) {
                process.online = true;
            }
        }
        let row = |path: &str| match path {
            r"D:\Prism\prism.exe" => Some(7),
            r"D:\Chat\chat.exe" => Some(3),
            _ => None,
        };
        let skip = |path: &str| path.starts_with(r"C:\Windows\");
        let found = strangers(&all, row, skip);
        let list: Vec<(&str, Vec<usize>)> = found
            .iter()
            .map(|s| (s.path.as_str(), s.from.iter().copied().collect()))
            .collect();
        assert_eq!(
            list,
            [
                (r"C:\Java\bin\javaw.exe", vec![7]),
                (r"D:\Old\old.exe", vec![]),
                (r"D:\Online\online.exe", vec![3, 7]),
                (r"D:\Моя игра\game.exe", vec![]),
            ]
        );
    }

    #[test]
    fn a_table_is_read_by_rows() {
        let table = [2, 1, 2, 3, 4, 5, 6, 7, 8, 9];
        let rows: Vec<_> = table_rows::<3>(&table).collect();
        assert_eq!(rows, [&[1, 2, 3], &[4, 5, 6]]);
        assert_eq!(table_rows::<3>(&[]).count(), 0);
        assert_eq!(table_rows::<6>(&[9, 1, 2]).count(), 0);
    }

    #[test]
    fn sees_itself() {
        let socket = std::net::UdpSocket::bind("0.0.0.0:0");
        let inner = std::net::UdpSocket::bind("127.0.0.1:0");
        let all = processes();
        let us = all.get(&std::process::id());
        let exe = std::env::current_exe().unwrap_or_default();
        assert_eq!(
            us.map(|p| p.path.to_lowercase()),
            exe.to_str().map(str::to_lowercase)
        );
        assert!(us.is_some_and(|p| p.started > 0 && p.parent > 0 && p.online));
        assert!(socket.is_ok() && inner.is_ok());
    }
}
