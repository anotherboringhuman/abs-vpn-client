//! Сеть: какие адаптеры есть в системе, не мешает ли другой VPN и настоящий запрос
//! через наш туннель (DNS и HTTP), привязанный к его адаптеру.

use std::ffi::CStr;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::os::windows::io::{AsRawSocket as _, RawSocket};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use abs_core::diagnosis::{Findings, Outcome};
use abs_core::{AppConfig, dns};
use abs_probe::{Target, why};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use socket2::{Domain, Protocol, Socket, Type};
use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS, HANDLE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses,
    GetBestInterface, GetIpForwardTable2, GetIpInterfaceEntry, IP_ADAPTER_ADDRESSES_LH,
    MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
    MIB_UNICASTIPADDRESS_ROW, MibDeleteInstance, NotifyIpInterfaceChange,
    NotifyUnicastIpAddressChange,
};
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::NetworkManagement::Rras::{
    ERROR_BUFFER_TOO_SMALL, RASCONNW, RasEnumConnectionsW,
};
use windows_sys::Win32::Networking::WinSock::{
    AF_INET, AF_INET6, AF_UNSPEC, IP_UNICAST_IF, IPPROTO_IP, SOCKADDR_IN, SOCKADDR_IN6, SOCKET,
    setsockopt,
};
use windows_sys::core::GUID;

use crate::log;
use crate::tunnel::{Gate, Remnant, Uplink};

/// Тип адаптера: виртуальный (Wintun, WireGuard и другие TUN).
const IF_TYPE_PROP_VIRTUAL: u32 = 53;
/// PPP: подключение по логину. Это и встроенный VPN Windows (L2TP, SSTP, IKEv2, PPTP),
/// и обычный интернет провайдера без роутера (PPPoE). Различает их `Dial`.
const IF_TYPE_PPP: u32 = 23;
/// Так Windows называет устройство подключения PPPoE (`RASDT_PPPoE`). У VPN — `vpn`.
const PPPOE: &str = "PPPoE";
/// Windows называет вид подключения чуть позже, чем поднимает его адаптер: столько ждём ответа.
const DIAL_TIME: Duration = Duration::from_secs(3);
const DIAL_POLL: Duration = Duration::from_millis(200);
/// Тип адаптера: туннель.
const IF_TYPE_TUNNEL: u32 = 131;
/// DNS-сервер, который записан на нашем адаптере (`prepare`: `settings.dns`).
pub const TUN_DNS: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);
/// Потолок одного шага проверки: отмена подключения ждёт не дольше.
const STEP: Duration = Duration::from_secs(3);
/// Через столько повторяем вопрос DNS, на который не ответили.
const DNS_AGAIN: Duration = Duration::from_millis(500);
/// Вопрос DNS не ушёл: адаптер ещё поднимается. Сайт тут ни при чём.
const UNSENT: &str = "DNS: отправка";
/// Сайт проверки молчит столько — спрашиваем и второй.
const RESERVE_AFTER: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub struct Adapter {
    pub index: u32,
    /// Номер, который узнаёт брандмауэр Windows.
    pub luid: u64,
    pub name: String,
    pub description: String,
    pub if_type: u32,
    pub up: bool,
    /// Вид подключения PPP. `None` — это не PPP или Windows его ещё не назвала.
    pub dial: Option<Dial>,
    /// DNS-серверы, которые получил адаптер.
    pub dns: Vec<IpAddr>,
    /// Свои адреса IPv4.
    pub addresses: Vec<Ipv4Addr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dial {
    /// Интернет провайдера по логину прямо с компьютера.
    Pppoe,
    /// Встроенный VPN Windows, а также модем и прочее.
    Other,
}

/// Действующее подключение удалённого доступа Windows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Dialed {
    /// Название: такое же у его адаптера.
    entry: String,
    /// GUID записи о подключении, в фигурных скобках.
    id: String,
    /// Вид устройства: `PPPoE`, `vpn`, `modem`…
    device: String,
}

/// Строка UTF-16 до нуля или до конца массива.
fn text(chars: &[u16]) -> String {
    let len = chars.iter().position(|c| *c == 0).unwrap_or(chars.len());
    String::from_utf16_lossy(&chars[..len])
}

/// GUID в том виде, в каком Windows называет им адаптер.
fn guid(id: &GUID) -> String {
    let tail: String = id.data4[2..].iter().map(|b| format!("{b:02X}")).collect();
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{tail}}}",
        id.data1, id.data2, id.data3, id.data4[0], id.data4[1]
    )
}

/// Действующие подключения удалённого доступа. Ещё не установленных в списке нет.
fn dialed() -> Result<Vec<Dialed>, String> {
    let row = size_of::<RASCONNW>();
    let mut rows = 4;
    for _ in 0..4 {
        let mut buffer = vec![RASCONNW::default(); rows];
        let fail = |_| "RasEnumConnections: слишком много подключений".to_string();
        // По размеру первой строки система узнаёт версию структуры.
        buffer[0].dwSize = u32::try_from(row).map_err(fail)?;
        let mut size = u32::try_from(row * rows).map_err(fail)?;
        let mut count = 0u32;
        // SAFETY: в буфере rows строк, их размер в байтах передан по указателю.
        let result =
            unsafe { RasEnumConnectionsW(buffer.as_mut_ptr(), &raw mut size, &raw mut count) };
        if result == ERROR_BUFFER_TOO_SMALL {
            // В size теперь нужное число байт; одна строка — запас на новое подключение.
            rows = (size as usize).div_ceil(row).max(rows) + 1;
            continue;
        }
        if result != ERROR_SUCCESS {
            return Err(format!("RasEnumConnections: код {result}"));
        }
        // Поля структуры не выровнены, поэтому берём их копии, а не ссылки.
        return Ok(buffer
            .iter()
            .take(count as usize)
            .map(|one| Dialed {
                entry: text(&{ one.szEntryName }),
                id: guid(&{ one.guidEntry }),
                device: text(&{ one.szDeviceType }),
            })
            .collect());
    }
    Err("RasEnumConnections: буфер не подошёл".into())
}

/// Вид подключения, которому принадлежит адаптер `name` с идентификатором `id`.
///
/// Название подключению даёт человек, поэтому само по себе оно ничего не говорит: по нему мы
/// только находим подключение, а вид называет Windows. Подошло несколько, и не все PPPoE, —
/// значит, это не точно PPPoE.
fn dial_of(name: &str, id: &str, list: &[Dialed]) -> Option<Dial> {
    let mut found = None;
    for one in list
        .iter()
        .filter(|one| one.entry == name || one.id.eq_ignore_ascii_case(id))
    {
        if !one.device.eq_ignore_ascii_case(PPPOE) {
            return Some(Dial::Other);
        }
        found = Some(Dial::Pppoe);
    }
    found
}

/// Строка UTF-16 с нулём на конце.
///
/// # Safety
/// `pointer` — null или указатель на строку, которая заканчивается нулём.
unsafe fn wide(pointer: *const u16) -> String {
    if pointer.is_null() {
        return String::new();
    }
    let mut len = 0;
    // SAFETY: по условию строка заканчивается нулём.
    while unsafe { *pointer.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: len символов до нуля принадлежат строке.
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(pointer, len) })
}

pub fn adapters() -> Result<Vec<Adapter>, String> {
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    let mut size: u32 = 32 * 1024;
    for _ in 0..4 {
        // u64 — чтобы буфер был выровнен под структуру.
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: буфер длиной не меньше size байт, size передан по указателю.
        let result = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                flags,
                std::ptr::null(),
                buffer.as_mut_ptr().cast(),
                &raw mut size,
            )
        };
        if result == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if result != ERROR_SUCCESS {
            return Err(format!("GetAdaptersAddresses: код {result}"));
        }
        let mut list = Vec::new();
        // Спрашиваем один раз и только если есть о чём: у большинства людей PPP нет.
        let mut dials = None;
        let mut next = buffer.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        while !next.is_null() {
            // SAFETY: система заполнила буфер связным списком структур; он жив, пока жив buffer.
            let adapter = unsafe { &*next };
            // SAFETY: строки из той же структуры заканчиваются нулём.
            let name = unsafe { wide(adapter.FriendlyName) };
            let up = adapter.OperStatus == IfOperStatusUp;
            let dial = if up && adapter.IfType == IF_TYPE_PPP && !adapter.AdapterName.is_null() {
                // SAFETY: указатель не пустой, строка из той же структуры заканчивается нулём.
                let id = unsafe { CStr::from_ptr(adapter.AdapterName.cast()) }.to_string_lossy();
                // Не узнали — вид останется неизвестным, и подключение сочтём чужим VPN.
                dial_of(
                    &name,
                    &id,
                    dials.get_or_insert_with(|| dialed().unwrap_or_default()),
                )
            } else {
                None
            };
            list.push(Adapter {
                // SAFETY: поле объединения с длиной и индексом заполнено всегда.
                index: unsafe { adapter.Anonymous1.Anonymous.IfIndex },
                // SAFETY: LUID — то же 64-битное число, каким бы полем его ни читать.
                luid: unsafe { adapter.Luid.Value },
                name,
                // SAFETY: строки из той же структуры заканчиваются нулём.
                description: unsafe { wide(adapter.Description) },
                if_type: adapter.IfType,
                up,
                dial,
                // SAFETY: список адресов лежит в том же буфере.
                dns: unsafe { dns_servers(adapter) },
                // SAFETY: то же.
                addresses: unsafe { own_addresses(adapter) },
            });
            next = adapter.Next;
        }
        return Ok(list);
    }
    Err("GetAdaptersAddresses: буфер не подошёл".into())
}

/// DNS-серверы адаптера, до которых можно достучаться через него самого.
///
/// # Safety
/// `adapter` заполнен `GetAdaptersAddresses`, буфер с ним ещё жив.
unsafe fn dns_servers(adapter: &IP_ADAPTER_ADDRESSES_LH) -> Vec<IpAddr> {
    let mut found = Vec::new();
    let mut next = adapter.FirstDnsServerAddress;
    while !next.is_null() {
        // SAFETY: элементы связного списка лежат в буфере, который жив.
        let item = unsafe { &*next };
        let address = item.Address.lpSockaddr;
        if !address.is_null() {
            // SAFETY: семейство адреса есть в начале любой структуры sockaddr.
            let family = unsafe { (*address).sa_family };
            if family == AF_INET {
                // SAFETY: для AF_INET по указателю лежит SOCKADDR_IN; порядок байт сетевой.
                let raw = unsafe { (*address.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr };
                found.push(IpAddr::from(raw.to_ne_bytes()));
            } else if family == AF_INET6 {
                // SAFETY: для AF_INET6 по указателю лежит SOCKADDR_IN6.
                let raw = unsafe { (*address.cast::<SOCKADDR_IN6>()).sin6_addr.u.Byte };
                found.push(IpAddr::from(raw));
            }
        }
        next = item.Next;
    }
    found.retain(usable_dns);
    // IPv4 — первым: он есть почти в любой сети.
    found.sort_by_key(IpAddr::is_ipv6);
    found
}

/// Адреса IPv4 самого адаптера.
///
/// # Safety
/// `adapter` заполнен `GetAdaptersAddresses`, буфер с ним ещё жив.
unsafe fn own_addresses(adapter: &IP_ADAPTER_ADDRESSES_LH) -> Vec<Ipv4Addr> {
    let mut found = Vec::new();
    let mut next = adapter.FirstUnicastAddress;
    while !next.is_null() {
        // SAFETY: элементы связного списка лежат в буфере, который жив.
        let item = unsafe { &*next };
        let address = item.Address.lpSockaddr;
        // SAFETY: семейство адреса есть в начале любой структуры sockaddr.
        if !address.is_null() && unsafe { (*address).sa_family } == AF_INET {
            // SAFETY: для AF_INET по указателю лежит SOCKADDR_IN; порядок байт сетевой.
            let raw = unsafe { (*address.cast::<SOCKADDR_IN>()).sin_addr.S_un.S_addr };
            found.push(Ipv4Addr::from(raw.to_ne_bytes()));
        }
        next = item.Next;
    }
    found.sort_unstable();
    found
}

/// Не годятся: программа на этом же компьютере, адреса без сети и устаревшие `fec0::`,
/// которые Windows подставляет сама.
fn usable_dns(address: &IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_unspecified(),
        IpAddr::V6(v6) => {
            !v6.is_loopback() && !v6.is_unspecified() && v6.segments()[0] & 0xff80 != 0xfe80
        }
    }
}

/// Сколько раз адаптеру давали другое имя.
static NAME: AtomicU32 = AtomicU32::new(0);
/// То же, когда запускали нынешнее ядро: по этому имени ищем его адаптер.
static TAKEN: AtomicU32 = AtomicU32::new(0);
/// Имён столько: по кругу, чтобы адаптеры не множились.
const NAMES: u32 = 3;

fn numbered(own: &str, number: u32) -> String {
    match number % NAMES {
        0 => own.to_string(),
        n => format!("{own} {}", n + 1),
    }
}

/// Имя адаптера для ядра, которое сейчас запустим. `own` — обычное имя.
pub fn take_name(own: &str) -> String {
    let number = NAME.load(Ordering::SeqCst);
    TAKEN.store(number, Ordering::SeqCst);
    numbered(own, number)
}

/// Прежний адаптер застрял: следующее ядро создаст новый, с другим именем. Номер устройства ядро
/// выводит из имени, поэтому для Windows это будет совсем другой адаптер.
pub fn rename() {
    NAME.fetch_add(1, Ordering::SeqCst);
}

/// Наш ли это адаптер: `own` или `own` с номером. Номер добавляем мы сами, а бывает, что и Windows.
fn is_own(name: &str, own: &str) -> bool {
    name.strip_prefix(own).is_some_and(|rest| {
        rest.is_empty()
            || rest
                .strip_prefix(' ')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Что осталось от нашего адаптера, когда ядро не работает. `left` — прежнее ядро не закрылось и
/// само держит адаптер: тогда это не чужая сборка.
pub fn remnant(own: &str, left: bool) -> Remnant {
    let Ok(list) = adapters() else {
        return Remnant::Nothing;
    };
    let next = numbered(own, NAME.load(Ordering::SeqCst));
    remnant_of(&list, own, &next, left)
}

/// `next` — имя, которое понадобится следующему ядру: застрявший адаптер с другим именем не мешает.
fn remnant_of(list: &[Adapter], own: &str, next: &str, left: bool) -> Remnant {
    if !left && list.iter().any(|a| a.up && is_own(&a.name, own)) {
        Remnant::Alive
    } else if list.iter().any(|a| a.name == next) {
        Remnant::Dead
    } else {
        Remnant::Nothing
    }
}

/// Какой адаптер забирает трафик вместо настоящей сети: для журнала. Название подключения Windows
/// придумывает человек, поэтому его не пишем.
pub fn rival() -> Option<String> {
    let index = default_interface()?;
    let adapter = adapters().ok()?.into_iter().find(|a| a.index == index)?;
    Some(if adapter.if_type == IF_TYPE_PPP {
        "подключение Windows по логину".into()
    } else {
        format!("{}, вид {}", adapter.description, adapter.if_type)
    })
}

/// Похож ли адаптер на туннель VPN. PPP — всегда, кроме точно узнанного PPPoE.
fn is_vpn(adapter: &Adapter) -> bool {
    if adapter.if_type == IF_TYPE_PPP {
        return adapter.dial != Some(Dial::Pppoe);
    }
    let description = adapter.description.to_lowercase();
    matches!(adapter.if_type, IF_TYPE_PROP_VIRTUAL | IF_TYPE_TUNNEL)
        || ["tap-windows", "openvpn", "wireguard", "wintun"]
            .iter()
            .any(|word| description.contains(word))
}

/// Номер адаптера, через который система отправит запрос в интернет. `None` — сети нет.
pub fn default_interface() -> Option<u32> {
    let mut index = 0u32;
    // Адрес 1.1.1.1 одинаков в любом порядке байт.
    // SAFETY: index — действительный указатель на u32.
    (unsafe { GetBestInterface(0x0101_0101, &raw mut index) } == ERROR_SUCCESS).then_some(index)
}

/// Есть ли сеть и не забирает ли трафик чужой туннель. `own` — имя нашего адаптера.
pub fn uplink(own: &str) -> Uplink {
    settle(DIAL_TIME, DIAL_POLL, || look(own)).unwrap_or_else(|| {
        // Без названий: их придумывает человек.
        let why = dialed().map_or_else(|e| e, |list| format!("Windows показала: {}", list.len()));
        log::write(&format!(
            "вид подключения по логину не узнали ({why}): считаем его чужим VPN"
        ));
        Uplink::OtherVpn
    })
}

/// Спрашивает, пока ответа нет, но не дольше `time`.
fn settle<T>(time: Duration, poll: Duration, mut ask: impl FnMut() -> Option<T>) -> Option<T> {
    let begun = Instant::now();
    loop {
        let answer = ask();
        if answer.is_some() || begun.elapsed() >= time {
            return answer;
        }
        std::thread::sleep(poll);
    }
}

/// `None` — интернет идёт через подключение по логину, вид которого Windows ещё не назвала.
/// Сдаться сразу нельзя: PPPoE после обрыва поднимается как раз в этот миг.
fn look(own: &str) -> Option<Uplink> {
    let Some(index) = default_interface() else {
        return Some(Uplink::Offline);
    };
    let Ok(list) = adapters() else {
        return Some(Uplink::Ok);
    };
    Some(match list.iter().find(|a| a.index == index) {
        // Наш адаптер ещё поднят прежним подключением и закрывает собой настоящую сеть:
        // есть ли она под ним, смотрим отдельно.
        Some(adapter) if is_own(&adapter.name, own) => {
            if online(own) {
                Uplink::Ok
            } else {
                Uplink::Offline
            }
        }
        Some(adapter) if adapter.if_type == IF_TYPE_PPP && adapter.dial.is_none() => return None,
        Some(adapter) if is_vpn(adapter) => Uplink::OtherVpn,
        _ => Uplink::Ok,
    })
}

/// Адаптеры с маршрутом по умолчанию: номер и метрика (меньше — предпочтительнее).
fn default_routes() -> Result<Vec<(u32, u32)>, String> {
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    // SAFETY: система выделяет таблицу и записывает указатель; освобождаем её ниже.
    let result = unsafe { GetIpForwardTable2(AF_INET, &raw mut table) };
    if result != ERROR_SUCCESS || table.is_null() {
        return Err(format!("GetIpForwardTable2: код {result}"));
    }
    // SAFETY: таблица — заголовок и NumEntries строк подряд, жива до FreeMibTable.
    let rows = unsafe {
        std::slice::from_raw_parts(
            (&raw const (*table).Table).cast::<MIB_IPFORWARD_ROW2>(),
            usize::try_from((*table).NumEntries).unwrap_or(0),
        )
    };
    let mut found = Vec::new();
    for row in rows
        .iter()
        .filter(|r| r.DestinationPrefix.PrefixLength == 0)
    {
        // SAFETY: структура из нулей допустима; нужные поля поиска заполняем.
        let mut interface: MIB_IPINTERFACE_ROW = unsafe { std::mem::zeroed() };
        interface.Family = AF_INET;
        interface.InterfaceIndex = row.InterfaceIndex;
        // SAFETY: указатель на заполненную структуру.
        let own = if unsafe { GetIpInterfaceEntry(&raw mut interface) } == ERROR_SUCCESS {
            interface.Metric
        } else {
            0
        };
        found.push((row.InterfaceIndex, row.Metric.saturating_add(own)));
    }
    // SAFETY: таблицу выделила система, больше к ней не обращаемся.
    unsafe { FreeMibTable(table.cast()) };
    found.sort_by_key(|(_, metric)| *metric);
    Ok(found)
}

/// Настоящая сеть под туннелем: через неё проверяем серверы.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RealNetwork {
    /// Имя адаптера.
    pub name: String,
    /// Наш туннель включён — узнавать адреса серверов здесь: системный DNS в это время
    /// работает только через туннель. Пусто — хватает системного.
    pub dns: Vec<SocketAddr>,
}

/// Адаптер, через который проверять серверы: настоящая сеть, а не наш туннель.
///
/// `None` — привязывать не к чему: интернет идёт через чужой VPN, проверка пойдёт туда же.
/// Ошибка — наш туннель включён, а настоящую сеть найти не удалось: проверять нельзя,
/// цифры были бы не о серверах, а о туннеле.
pub fn real_network(own: &str) -> Result<Option<RealNetwork>, String> {
    let list = adapters()?;
    let by_index = |index: u32| list.iter().find(|a| a.index == index);
    let tunnel = list.iter().any(|a| a.up && is_own(&a.name, own));
    let network = |adapter: &Adapter| RealNetwork {
        name: adapter.name.clone(),
        dns: if !tunnel {
            Vec::new()
        } else if adapter.dns.is_empty() {
            // Как на Android: сеть своего DNS не дала.
            vec![SocketAddr::from(([1, 1, 1, 1], 53))]
        } else {
            adapter.dns.iter().map(|ip| (*ip, 53).into()).collect()
        },
    };
    match default_interface().and_then(by_index) {
        Some(adapter) if !is_own(&adapter.name, own) => {
            return Ok((!is_vpn(adapter)).then(|| network(adapter)));
        }
        None if !tunnel => return Ok(None),
        _ => {}
    }
    default_routes()?
        .into_iter()
        .filter_map(|(index, _)| by_index(index))
        .find(|a| a.up && !is_own(&a.name, own) && !is_vpn(a))
        .map(|a| Some(network(a)))
        .ok_or_else(|| "настоящая сеть под туннелем не найдена".into())
}

/// Настоящая сеть под туннелем есть: у какого-то адаптера, кроме нашего, есть выход наружу.
/// Не смогли узнать — считаем, что есть: лишняя попытка лучше вечного ожидания.
pub fn online(own: &str) -> bool {
    let (Ok(list), Ok(routes)) = (adapters(), default_routes()) else {
        return true;
    };
    routes.iter().any(|(index, _)| {
        list.iter()
            .any(|a| a.index == *index && a.up && !is_own(&a.name, own))
    })
}

/// Сколько раз с запуска службы менялась сеть: появился или пропал адаптер либо его адрес.
static CHANGES: AtomicU64 = AtomicU64::new(0);

/// То же, но без мелочей о нашем собственном адаптере.
static OTHERS: AtomicU64 = AtomicU64::new(0);
/// LUID нашего адаптера, каким его видели последний раз.
static OWN: AtomicU64 = AtomicU64::new(0);
/// И его номер.
static INDEX: AtomicU32 = AtomicU32::new(0);

pub fn changes() -> u64 {
    CHANGES.load(Ordering::SeqCst)
}

pub fn others() -> u64 {
    OTHERS.load(Ordering::SeqCst)
}

fn count(luid: Option<u64>, kind: MIB_NOTIFICATION_TYPE) {
    CHANGES.fetch_add(1, Ordering::SeqCst);
    // Наш адаптер пропал — это уже не мелочь.
    if kind == MibDeleteInstance || luid != Some(OWN.load(Ordering::SeqCst)) {
        OTHERS.fetch_add(1, Ordering::SeqCst);
    }
}

unsafe extern "system" fn interface_changed(
    _context: *const core::ffi::c_void,
    row: *const MIB_IPINTERFACE_ROW,
    kind: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: строка от Windows пустая или жива до конца вызова; LUID — обычное число.
    count(
        unsafe { row.as_ref().map(|row| row.InterfaceLuid.Value) },
        kind,
    );
}

unsafe extern "system" fn address_changed(
    _context: *const core::ffi::c_void,
    row: *const MIB_UNICASTIPADDRESS_ROW,
    kind: MIB_NOTIFICATION_TYPE,
) {
    // SAFETY: то же.
    count(
        unsafe { row.as_ref().map(|row| row.InterfaceLuid.Value) },
        kind,
    );
}

/// Просит Windows сообщать о каждой смене сети. Подписка живёт до конца процесса.
pub fn watch_changes() -> Result<(), String> {
    let mut handle: HANDLE = std::ptr::null_mut();
    // SAFETY: функции обратного вызова живут всё время работы программы и трогают только
    // атомарные счётчики; handle — действительный указатель. Подписку не отменяем намеренно.
    let first = unsafe {
        NotifyIpInterfaceChange(
            AF_UNSPEC,
            Some(interface_changed),
            std::ptr::null(),
            false,
            &raw mut handle,
        )
    };
    // SAFETY: то же.
    let second = unsafe {
        NotifyUnicastIpAddressChange(
            AF_UNSPEC,
            Some(address_changed),
            std::ptr::null(),
            false,
            &raw mut handle,
        )
    };
    if first != ERROR_SUCCESS || second != ERROR_SUCCESS {
        return Err(format!("подписка на смену сети: коды {first} и {second}"));
    }
    Ok(())
}

/// Наш адаптер, если он поднят.
fn tun(own: &str) -> Option<Adapter> {
    let before = INDEX.load(Ordering::SeqCst);
    // Имя — точное: рядом может стоять застрявший адаптер прежнего ядра.
    let name = numbered(own, TAKEN.load(Ordering::SeqCst));
    let found = adapters()
        .ok()?
        .into_iter()
        .find(|a| a.up && a.name == name);
    match &found {
        Some(found) => {
            OWN.store(found.luid, Ordering::SeqCst);
            INDEX.store(found.index, Ordering::SeqCst);
        }
        // Спрашивают сразу из нескольких потоков: пока мы смотрели, другой мог уже найти адаптер.
        None => {
            let _ = INDEX.compare_exchange(before, 0, Ordering::SeqCst, Ordering::SeqCst);
        }
    }
    found
}

/// Нашего адаптера больше нет. Его номер Windows отдаст следующему новому, а это уже чужая сеть.
pub fn forget_tun() {
    INDEX.store(0, Ordering::SeqCst);
}

/// Сокет к разделу `dns` из подписки через наш адаптер. Номер адаптера берём готовый: запросов
/// много, а список адаптеров Windows отдаёт небыстро. Узнаёт его проверка туннеля.
pub fn way_to_dns() -> std::io::Result<UdpSocket> {
    let index = match INDEX.load(Ordering::SeqCst) {
        0 => return Err(ErrorKind::NotFound.into()),
        index => index,
    };
    let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
    bind_to_interface(socket.as_raw_socket(), index)?;
    socket.connect((panel_dns(), 53))?;
    Ok(socket)
}

/// Адрес, по которому раздел `dns` отвечает службе, когда выбраны программы.
pub fn panel_dns() -> Ipv4Addr {
    abs_core::split::SPARE_DNS
        .parse()
        .unwrap_or(Ipv4Addr::UNSPECIFIED)
}

/// LUID нашего адаптера, если он поднят.
pub fn tun_luid(own: &str) -> Option<u64> {
    tun(own).map(|a| a.luid)
}

/// Номер нашего адаптера, если он поднят.
pub fn tun_index(own: &str) -> Option<u32> {
    tun(own).map(|a| a.index)
}

/// Привязывает сокет IPv4 к адаптеру: пакеты уйдут только через него, что бы ни говорили маршруты.
fn bind_to_interface(socket: RawSocket, index: u32) -> std::io::Result<()> {
    let value = index.to_be_bytes();
    // SAFETY: сокет действителен, значение — 4 байта, как требует IP_UNICAST_IF.
    let result = unsafe {
        setsockopt(
            socket as SOCKET,
            IPPROTO_IP,
            IP_UNICAST_IF,
            value.as_ptr(),
            4,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn resolve(
    index: u32,
    server: SocketAddr,
    host: &str,
    timeout: Duration,
) -> Result<Ipv4Addr, String> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(ip);
    }
    let id = u16::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos())
            % 0xffff,
    )
    .unwrap_or(1);
    let query = dns::query(id, host).ok_or("DNS: странное имя")?;
    let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))
        .map_err(|e| format!("DNS: сокет ({})", why(&e)))?;
    bind_to_interface(socket.as_raw_socket(), index)
        .map_err(|e| format!("DNS: привязка к адаптеру ({})", why(&e)))?;
    let deadline = Instant::now() + timeout;
    let mut buffer = [0u8; 1500];
    // Туннель только что поднялся, и первый вопрос теряется: спрашиваем ещё раз, а не ждём весь срок.
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        socket
            .set_read_timeout(Some(left.clamp(Duration::from_millis(1), DNS_AGAIN)))
            .map_err(|e| format!("DNS: {}", why(&e)))?;
        socket
            .send_to(&query, server)
            .map_err(|e| format!("{UNSENT} ({})", why(&e)))?;
        match socket.recv_from(&mut buffer) {
            Ok((len, _)) => {
                return dns::answer(id, &buffer[..len])
                    .ok_or_else(|| "DNS: в ответе нет адреса".into());
            }
            Err(e)
                if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
                    && Instant::now() < deadline => {}
            Err(e) => return Err(format!("DNS: {}", why(&e))),
        }
    }
}

/// Адрес сайта от DNS туннеля. Один потерянный пакет — не повод сдаваться.
pub fn resolve_in_tunnel(index: u32, host: &str, timeout: Duration) -> Result<Ipv4Addr, String> {
    let ask = || resolve(index, (TUN_DNS, 53).into(), host, timeout);
    ask().or_else(|_| ask())
}

// ---------------------------------------------------------------- HTTP

/// Код ответа HTTP.
fn status(mut stream: impl Read + Write, target: &Target) -> Result<u16, String> {
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        target.path, target.host
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("HTTP: отправка ({})", why(&e)))?;
    let mut head = [0u8; 12];
    stream
        .read_exact(&mut head)
        .map_err(|e| format!("HTTP: нет ответа ({})", why(&e)))?;
    std::str::from_utf8(&head)
        .ok()
        .filter(|text| text.starts_with("HTTP/1."))
        .and_then(|text| text.get(9..12))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| "HTTP: странный ответ".into())
}

fn is_204(stream: impl Read + Write, target: &Target) -> Result<(), String> {
    match status(stream, target)? {
        204 => Ok(()),
        _ => Err("HTTP: ответ не 204".into()),
    }
}

/// Соединение через адаптер с номером `index`: мимо него не пойдёт, даже если адаптера уже нет.
pub fn connect(
    index: u32,
    ip: Ipv4Addr,
    port: u16,
    timeout: Duration,
) -> Result<TcpStream, String> {
    let socket = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))
        .map_err(|e| format!("TCP: сокет ({})", why(&e)))?;
    bind_to_interface(socket.as_raw_socket(), index)
        .map_err(|e| format!("TCP: привязка к адаптеру ({})", why(&e)))?;
    socket
        .connect_timeout(&SocketAddr::from((ip, port)).into(), timeout)
        .map_err(|e| format!("TCP: соединение ({})", why(&e)))?;
    let stream = TcpStream::from(socket);
    stream
        .set_read_timeout(Some(timeout))
        .and_then(|()| stream.set_write_timeout(Some(timeout)))
        .map_err(|e| format!("TCP: {}", why(&e)))?;
    Ok(stream)
}

/// Шифрованное соединение. Рукопожатие — отдельно от запроса: в журнале видно, на чём оборвалось.
fn secure(
    mut stream: TcpStream,
    name: ServerName<'static>,
    tls: &Arc<ClientConfig>,
) -> Result<StreamOwned<ClientConnection, TcpStream>, String> {
    let mut connection =
        ClientConnection::new(Arc::clone(tls), name).map_err(|_| "TLS: не настроился")?;
    while connection.is_handshaking() {
        connection
            .complete_io(&mut stream)
            .map_err(|e| format!("TLS: {}", why(&e)))?;
    }
    Ok(StreamOwned::new(connection, stream))
}

/// Запрос к сайту проверки по его адресу через адаптер с номером `index`.
fn visit(
    index: u32,
    ip: Ipv4Addr,
    target: &Target,
    tls: &Arc<ClientConfig>,
    timeout: Duration,
) -> Result<(), String> {
    let stream = connect(index, ip, target.port, timeout)?;
    if !target.tls {
        return is_204(stream, target);
    }
    let name = ServerName::try_from(target.host.clone()).map_err(|_| "TLS: странное имя")?;
    is_204(secure(stream, name, tls)?, target)
}

/// Другой сайт — по адресу, поэтому DNS ему не нужен. Тот же, у кого через VPN спрашиваем имена.
fn visit_other(index: u32, tls: &Arc<ClientConfig>) -> Outcome {
    let target = Target {
        host: TUN_DNS.to_string(),
        port: 443,
        path: "/".into(),
        tls: true,
    };
    let stream = connect(index, TUN_DNS, target.port, STEP)?;
    let name = ServerName::from(IpAddr::V4(TUN_DNS));
    // Что именно ответил сайт, неважно: соединение прошло туда и обратно.
    status(secure(stream, name, tls)?, &target).map(|_| ())
}

/// Доходят ли до DNS запросы той дорогой, которой спрашивает Windows. Хватает адреса любого
/// из сайтов проверки: дорога у них одна. Не дольше одного шага, вопросы за это время повторяются.
pub fn windows_dns(index: u32, sites: &Sites) -> Outcome {
    let (send, answers) = mpsc::channel();
    for site in [&sites.main, &sites.reserve] {
        let (send, host) = (send.clone(), site.host.clone());
        let _ = std::thread::Builder::new()
            .name("windows-dns".into())
            .spawn(move || {
                let _ = send.send(resolve(index, (TUN_DNS, 53).into(), &host, STEP));
            });
    }
    drop(send);
    let mut last = Err("DNS: нет ответа".into());
    for answer in answers {
        last = answer.map(|_| ());
        if last.is_ok() {
            break;
        }
    }
    last
}

/// Что проходит через туннель, а что нет: для журнала, когда подключиться не вышло. Все запросы
/// привязаны к адаптеру, мимо VPN не уходит ничего. `split` — Windows спрашивает раздел `dns`
/// другой дорогой. Занимает не больше четырёх шагов.
pub fn examine(road: &Road, split: bool, sites: &Sites, known: Option<Ipv4Addr>) -> Findings {
    let (index, tls, target) = (road.index, &road.tls, &sites.main);
    let plain = Target {
        port: 80,
        tls: false,
        ..target.clone()
    };
    std::thread::scope(|scope| {
        let windows = split.then(|| scope.spawn(|| windows_dns(index, sites)));
        let other = scope.spawn(|| visit_other(index, tls));
        let reserve = scope.spawn(|| open(road, &sites.reserve, None, STEP).map(|_| ()));
        let found = resolve(index, (road.dns, 53).into(), &target.host, STEP);
        let ip = found.as_ref().ok().copied().or(known);
        let main = ip.map(|ip| {
            let plain = &plain;
            (
                scope.spawn(move || visit(index, ip, target, tls, STEP)),
                scope.spawn(move || visit(index, ip, plain, tls, STEP)),
            )
        });
        let end = |thread: std::thread::ScopedJoinHandle<'_, Outcome>| {
            thread.join().unwrap_or_else(|_| Err("сбой".into()))
        };
        let (site, plain) = main.map_or((None, None), |(a, b)| (Some(end(a)), Some(end(b))));
        Findings {
            dns: Some(found.map(|_| ())),
            windows: windows.map(end),
            site,
            reserve: Some(end(reserve)),
            plain,
            other: Some(end(other)),
        }
    })
}

/// Сайты, по которым видно, что туннель работает. Хватает любого: один могут не открывать сервер,
/// сеть или программа на компьютере, а VPN при этом исправен.
#[derive(Debug, Clone)]
pub struct Sites {
    pub main: Target,
    pub reserve: Target,
}

impl Sites {
    pub fn new(app: &AppConfig) -> Option<Self> {
        Some(Self {
            main: Target::parse(&app.probe.url)?,
            reserve: Target::parse(&app.probe.reserve_url)?,
        })
    }
}

/// Какой дорогой идут запросы: номер нашего адаптера и где за ним отвечает раздел `dns`.
#[derive(Clone)]
pub struct Road {
    pub index: u32,
    pub dns: Ipv4Addr,
    pub tls: Arc<ClientConfig>,
}

/// Запрос через туннель прошёл.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Passed {
    /// Адрес сайта: он пригодится, когда спросить будет негде (`gate`), и для следующей проверки.
    pub ip: Ipv4Addr,
    /// Сколько ждали DNS.
    pub dns: Duration,
    /// Сколько ждали всего.
    pub total: Duration,
    /// Ответил второй сайт: почему не первый.
    pub instead: Option<String>,
}

/// Настоящий запрос через туннель. Первый сайт отказал или молчит секунду — спрашиваем и второй,
/// засчитываем любой. Второй на DNS тратит только оставшееся время: если через VPN не проходит
/// ничего, ответ «нет» приходит так же быстро, как с одним сайтом.
pub fn probe(road: &Road, sites: &Sites, known: Option<Ipv4Addr>) -> Result<Passed, String> {
    let begun = Instant::now();
    let (send, answers) = mpsc::channel();
    let ask = |site: &Target, known: Option<Ipv4Addr>, reserve: bool| {
        let (send, road, site) = (send.clone(), road.clone(), site.clone());
        let left = STEP.saturating_sub(begun.elapsed()).max(DNS_AGAIN);
        std::thread::Builder::new()
            .name("probe-one".into())
            .spawn(move || {
                let _ = send.send((reserve, open(&road, &site, known, left)));
            })
            .map_err(|e| format!("поток: {}", e.kind()))
    };
    ask(&sites.main, known, false)?;
    let mut why = match answers.recv_timeout(RESERVE_AFTER) {
        Ok((_, Ok(passed))) => return Ok(passed),
        // Второй сайт ответил бы следом, и журнал винил бы первый. Повторят и так: `Race`.
        Ok((_, Err(why))) if why.starts_with(UNSENT) => return Err(why),
        Ok((_, Err(why))) => Some(why),
        Err(_) => None,
    };
    let _ = ask(&sites.reserve, None, true);
    drop(send);
    for (reserve, answer) in answers {
        match answer {
            Ok(passed) if reserve => {
                return Ok(Passed {
                    total: begun.elapsed(),
                    instead: Some(why.unwrap_or_else(|| "ещё не ответил".into())),
                    ..passed
                });
            }
            Ok(passed) => return Ok(passed),
            Err(first) if !reserve => why = Some(first),
            Err(_) => {}
        }
    }
    Err(why.unwrap_or_else(|| "HTTP: нет ответа".into()))
}

/// Один сайт: имя через DNS туннеля и HTTP. Нужны оба ответа. `patience` — сколько ждать DNS.
///
/// `known` — адрес сайта с прошлого раза: с ним HTTP не ждёт ответа DNS, и проверка вдвое короче.
/// DNS назвал другой адрес — спрашиваем и по нему, а засчитываем первый удачный ответ.
fn open(
    road: &Road,
    target: &Target,
    known: Option<Ipv4Addr>,
    patience: Duration,
) -> Result<Passed, String> {
    let begun = Instant::now();
    let (send, answers) = mpsc::channel();
    let ask = |ip: Ipv4Addr| {
        let (send, target, road) = (send.clone(), target.clone(), road.clone());
        std::thread::Builder::new()
            .name("probe-site".into())
            .spawn(move || {
                let _ = send.send(visit(road.index, ip, &target, &road.tls, STEP));
            })
            .map_err(|e| format!("поток: {}", e.kind()))
    };
    if let Some(ip) = known {
        ask(ip)?;
    }
    let ip = resolve(road.index, (road.dns, 53).into(), &target.host, patience)?;
    let waited = begun.elapsed();
    if known != Some(ip) {
        ask(ip)?;
    }
    drop(send);
    // Ответов столько, сколько вопросов: каждый шаг в потоках ограничен `STEP`.
    let mut last = String::from("HTTP: нет ответа");
    for answer in answers {
        match answer {
            Ok(()) => {
                return Ok(Passed {
                    ip,
                    dns: waited,
                    total: begun.elapsed(),
                    instead: None,
                });
            }
            Err(why) => last = why,
        }
    }
    Err(last)
}

/// Что ответила сеть на обычный запрос `http://` мимо туннеля.
fn gate_of(code: u16) -> Gate {
    match code {
        204 => Gate::Open,
        // Страница входа вместо пустого ответа: сама страница, переадресация на неё или
        // «нужен вход в сеть» (511).
        200..=399 | 511 => Gate::Portal,
        _ => Gate::Closed,
    }
}

/// Настоящая сеть под туннелем: адаптер, через который выходит в интернет само ядро.
fn outside(own: &str) -> Option<Adapter> {
    let (list, routes) = (adapters().ok()?, default_routes().ok()?);
    routes
        .iter()
        .filter_map(|(index, _)| list.iter().find(|a| a.index == *index))
        .find(|a| a.up && !is_own(&a.name, own) && !is_vpn(a))
        .cloned()
}

/// Отпечаток настоящей сети под туннелем: адаптер, его адрес и DNS. Windows сообщает о смене сети
/// и по мелочам, а от них отпечаток не меняется. Сравнивать можно только внутри одного запуска.
pub fn place(own: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    outside(own)
        .map(|a| (a.luid, a.index, a.addresses, a.dns))
        .hash(&mut hash);
    hash.finish()
}

/// Соединение мимо туннеля, через настоящую сеть: для запасного DNS (`spare`).
pub fn connect_outside(
    own: &str,
    ip: Ipv4Addr,
    port: u16,
    timeout: Duration,
) -> Result<TcpStream, String> {
    let adapter = outside(own).ok_or("настоящей сети нет")?;
    connect(adapter.index, ip, port, timeout)
}

/// Пускает ли настоящая сеть в интернет или просит войти на своей странице.
///
/// Мимо туннеля уходит один запрос `http://` к адресу проверки (`probe.url`) — такой же, каким
/// сеть проверяет сама Windows. `known` — адрес сайта, который узнали через туннель раньше:
/// с ним не нужен и DNS мимо туннеля (пока работает ядро, его фильтры такой запрос не пустят).
pub fn gate(own: &str, target: &Target, known: Option<Ipv4Addr>) -> Gate {
    let Some(adapter) = outside(own) else {
        return Gate::Closed;
    };
    let ask = |ip: Ipv4Addr| {
        connect(adapter.index, ip, 80, STEP)
            .and_then(|stream| status(stream, target))
            .map_or(Gate::Closed, gate_of)
    };
    if let Some(ip) = known {
        let answer = ask(ip);
        if answer != Gate::Closed {
            return answer;
        }
    }
    // Адрес мог устареть, а сеть — пускать к своей странице только по своему DNS.
    adapter
        .dns
        .iter()
        .find(|ip| ip.is_ipv4())
        .and_then(|ip| resolve(adapter.index, (*ip, 53).into(), &target.host, STEP).ok())
        .map_or(Gate::Closed, ask)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_adapters() {
        let Ok(list) = adapters() else {
            panic!("adapters")
        };
        // На любом компьютере есть хотя бы один рабочий адаптер с именем и номером.
        assert!(
            list.iter()
                .any(|a| a.up && a.index > 0 && !a.name.is_empty())
        );
    }

    #[test]
    fn finds_the_real_network() {
        let (Ok(list), Ok(routes)) = (adapters(), default_routes()) else {
            panic!("adapters, routes")
        };
        // Каждый маршрут по умолчанию ведёт на существующий адаптер, лучший — первым.
        assert!(
            routes
                .iter()
                .all(|(i, _)| list.iter().any(|a| a.index == *i))
        );
        assert!(routes.is_sorted_by_key(|(_, metric)| *metric));
        // Настоящая сеть — это никогда не туннель.
        if let Ok(Some(real)) = real_network("ABS VPN") {
            assert!(
                list.iter()
                    .any(|a| a.name == real.name && a.up && !is_vpn(a))
            );
        }
        // Если считать нынешний адаптер нашим туннелем, он не выбирается.
        if let Some(own) = default_interface().and_then(|i| list.iter().find(|a| a.index == i))
            && let Ok(Some(real)) = real_network(&own.name)
        {
            assert_ne!(real.name, own.name);
            // «Туннель» включён: адреса узнаём в настоящей сети.
            assert!(!real.dns.is_empty());
        }
    }

    #[test]
    fn online_ignores_our_own_adapter() {
        let Ok(routes) = default_routes() else {
            panic!("routes")
        };
        // Адаптера с таким именем нет: сеть есть, если есть хоть один маршрут наружу.
        assert_eq!(online("no such adapter"), !routes.is_empty());
        assert!(watch_changes().is_ok());
        assert_eq!(tun_luid("no such adapter"), None);
    }

    /// Ответ «сети» на запрос проверки: сервер на этом же компьютере.
    #[test]
    fn answer_of_the_network_is_recognized() {
        assert_eq!(gate_of(204), Gate::Open);
        for code in [200, 302, 307, 511] {
            assert_eq!(gate_of(code), Gate::Portal, "{code}");
        }
        for code in [404, 502] {
            assert_eq!(gate_of(code), Gate::Closed, "{code}");
        }
        let Some(target) = Target::parse("http://example.com/generate_204") else {
            panic!("target")
        };
        let answer = |text: &str| {
            let mut stream = std::io::Cursor::new(Vec::new());
            // Запрос пишется в начало, ответ читается после него.
            let request =
                "GET /generate_204 HTTP/1.1\r\nHost: example.com\r\nConnection: close\r\n\r\n";
            stream.get_mut().extend_from_slice(request.as_bytes());
            stream.get_mut().extend_from_slice(text.as_bytes());
            status(&mut stream, &target)
        };
        assert_eq!(answer("HTTP/1.1 204 No Content\r\n\r\n"), Ok(204));
        assert_eq!(answer("HTTP/1.0 302 Found\r\n\r\n"), Ok(302));
        assert!(answer("SSH-2.0-OpenSSH_9.9\r\n").is_err());
        assert!(answer("").is_err());
    }

    /// Соединение приняли и тут же закрыли: в журнале видно, что оборвалось именно рукопожатие.
    #[test]
    fn a_cut_handshake_is_named() {
        let Ok(server) = std::net::TcpListener::bind(("127.0.0.1", 0)) else {
            panic!("порт")
        };
        let port = server.local_addr().map_or(0, |a| a.port());
        let closes = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = server.accept() {
                let _ = stream.read(&mut [0u8; 4096]);
                let _ = stream.shutdown(std::net::Shutdown::Both);
            }
        });
        let (Ok(tls), Some(mut target)) = (
            abs_probe::tls_config(),
            Target::parse("https://example.com/generate_204"),
        ) else {
            panic!("настройка")
        };
        target.port = port;
        let answer = visit(0, Ipv4Addr::LOCALHOST, &target, &tls, STEP);
        assert_eq!(answer, Err("TLS: соединение закрыто".into()));
        assert!(closes.join().is_ok());
    }

    /// Все запросы разбора по обычной сети: `cargo test -p abs-service -- --ignored examine`.
    #[test]
    #[ignore = "нужна сеть"]
    fn examine_passes_on_a_working_network() {
        let (Some(index), Ok(tls), Ok(app)) = (
            default_interface(),
            abs_probe::tls_config(),
            AppConfig::bundled(),
        ) else {
            panic!("настройка")
        };
        let Some(sites) = Sites::new(&app) else {
            panic!("сайты")
        };
        let road = Road {
            index,
            dns: TUN_DNS,
            tls,
        };
        let found = examine(&road, true, &sites, None);
        assert_eq!(
            found.details(),
            "DNS — да; DNS для Windows — да; сайт проверки — да; второй сайт проверки — да; первый без шифрования — да; другой сайт — да"
        );
        // Первый сайт закрыт, второй настоящий.
        let closed = Sites {
            main: site(cutting()),
            ..sites
        };
        let answer = probe(&road, &closed, None);
        assert!(
            matches!(&answer, Ok(passed) if passed.instead.is_some()),
            "{answer:?}"
        );
    }

    fn listener() -> (std::net::TcpListener, u16) {
        let Ok(server) = std::net::TcpListener::bind(("127.0.0.1", 0)) else {
            panic!("порт")
        };
        let port = server.local_addr().map_or(0, |a| a.port());
        (server, port)
    }

    /// Сайт на этом компьютере, без шифрования.
    fn site(port: u16) -> Target {
        Target {
            host: "127.0.0.1".into(),
            port,
            path: "/generate_204".into(),
            tls: false,
        }
    }

    /// Принимает соединение и тут же закрывает.
    fn cutting() -> u16 {
        let (server, port) = listener();
        std::thread::spawn(move || {
            for mut stream in server.incoming().flatten() {
                let _ = stream.read(&mut [0u8; 4096]);
            }
        });
        port
    }

    /// Отвечает кодом `code`; второе число — сколько раз спросили.
    fn answering(code: u16) -> (u16, Arc<AtomicU32>) {
        let (server, port) = listener();
        let asked = Arc::new(AtomicU32::new(0));
        let count = Arc::clone(&asked);
        std::thread::spawn(move || {
            for mut stream in server.incoming().flatten() {
                count.fetch_add(1, Ordering::SeqCst);
                let _ = stream.read(&mut [0u8; 4096]);
                let _ = stream.write_all(format!("HTTP/1.1 {code} X\r\n\r\n").as_bytes());
            }
        });
        (port, asked)
    }

    /// Для проверки хватает любого из двух сайтов, но без ответа 204 не хватает ни одного.
    #[test]
    fn either_site_is_enough() {
        let Ok(tls) = abs_probe::tls_config() else {
            panic!("tls")
        };
        let road = Road {
            index: 0,
            dns: Ipv4Addr::LOCALHOST,
            tls,
        };
        let ask = |main: u16, reserve: u16| {
            let sites = Sites {
                main: site(main),
                reserve: site(reserve),
            };
            probe(&road, &sites, None).map(|passed| passed.instead)
        };
        let (good, _) = answering(204);
        // Первый ответил: второй не беспокоим.
        let (reserve, asked) = answering(204);
        assert_eq!(ask(good, reserve), Ok(None));
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        // Первый обрывается: отвечает второй, причина остаётся для журнала.
        let instead = ask(cutting(), good);
        assert!(
            matches!(&instead, Ok(Some(why)) if why.starts_with("HTTP: ")),
            "{instead:?}"
        );
        // Первый молчит: второго ждём секунду, а не весь срок.
        let (_silent, port) = listener();
        let begun = Instant::now();
        assert_eq!(ask(port, good), Ok(Some("ещё не ответил".into())));
        assert!(begun.elapsed() < STEP);
        // Адаптер есть, а дороги через него ещё нет: вопрос DNS не ушёл, и второй сайт
        // не спрашиваем, хотя он бы ответил. Адаптер 1 в Windows — сам компьютер.
        let (reserve, asked) = answering(204);
        let sites = Sites {
            main: Target {
                host: "example.com".into(),
                ..site(good)
            },
            reserve: site(reserve),
        };
        let nowhere = Road {
            index: 1,
            dns: Ipv4Addr::new(192, 0, 2, 1),
            ..road.clone()
        };
        let answer = probe(&nowhere, &sites, None);
        assert!(
            matches!(&answer, Err(why) if why.starts_with(UNSENT)),
            "{answer:?}"
        );
        assert_eq!(asked.load(Ordering::SeqCst), 0);
        // Чужая страница вместо 204 — не ответ, у обоих сайтов.
        let (page, _) = answering(200);
        assert_eq!(ask(page, page), Err("HTTP: ответ не 204".into()));
        assert!(ask(cutting(), cutting()).is_err());
    }

    /// Первый вопрос потерялся: ответ на второй приходит сразу, а не через весь срок.
    #[test]
    fn lost_dns_question_is_asked_again() {
        let Ok(server) = UdpSocket::bind(("127.0.0.1", 0)) else {
            panic!("сокет")
        };
        let Ok(address) = server.local_addr() else {
            panic!("адрес")
        };
        let answers = std::thread::spawn(move || {
            let mut buffer = [0u8; 512];
            let _ = server.recv_from(&mut buffer);
            let Ok((len, from)) = server.recv_from(&mut buffer) else {
                panic!("второго вопроса нет")
            };
            // Тот же вопрос и одна запись A.
            let mut answer = buffer[..len].to_vec();
            answer[2] = 0x81;
            answer[3] = 0x80;
            answer[7] = 1;
            answer.extend([0xc0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 7]);
            let _ = server.send_to(&answer, from);
        });
        let begun = Instant::now();
        let ip = resolve(0, address, "example.com", STEP);
        assert_eq!(ip, Ok(Ipv4Addr::new(192, 0, 2, 7)));
        assert!(begun.elapsed() < Duration::from_secs(2));
        assert!(answers.join().is_ok());
    }

    #[test]
    fn unreachable_dns_servers_are_skipped() {
        let usable = |text: &str| text.parse().is_ok_and(|ip| usable_dns(&ip));
        assert!(usable("192.168.1.1") && usable("2606:4700:4700::1111"));
        for bad in ["127.0.0.1", "0.0.0.0", "::1", "fe80::1", "fec0:0:0:ffff::1"] {
            assert!(!usable(bad), "{bad}");
        }
    }

    #[test]
    fn our_adapter_is_known_by_any_of_its_names() {
        for name in ["ABS VPN", "ABS VPN 2", "ABS VPN 13"] {
            assert!(is_own(name, "ABS VPN"), "{name}");
        }
        for name in [
            "ABS VPN Test",
            "ABS VPN ",
            "ABS VPN2",
            "ABS VPN 2 x",
            "Wi-Fi",
            "",
        ] {
            assert!(!is_own(name, "ABS VPN"), "{name}");
        }
    }

    #[test]
    fn a_stuck_adapter_is_told_from_a_working_one() {
        let adapter = |name: &str, up: bool| Adapter {
            index: 7,
            luid: 7,
            name: name.into(),
            description: "ABS VPN Tunnel".into(),
            if_type: IF_TYPE_PROP_VIRTUAL,
            up,
            dial: None,
            dns: Vec::new(),
            addresses: Vec::new(),
        };
        let own = "ABS VPN";
        let with = |list: &[Adapter], next: &str| remnant_of(list, own, next, false);
        assert_eq!(with(&[], own), Remnant::Nothing);
        assert_eq!(with(&[adapter("Wi-Fi", true)], own), Remnant::Nothing);
        assert_eq!(with(&[adapter(own, false)], own), Remnant::Dead);
        // Имя уже другое: застрявший не мешает. А работающий мешает под любым именем.
        assert_eq!(with(&[adapter(own, false)], "ABS VPN 2"), Remnant::Nothing);
        assert_eq!(with(&[adapter(own, true)], "ABS VPN 2"), Remnant::Alive);
        // Адаптер держит наше же ядро, которое не закрылось: нужно только другое имя.
        let stuck = [adapter(own, true)];
        assert_eq!(remnant_of(&stuck, own, own, true), Remnant::Dead);
        assert_eq!(remnant_of(&stuck, own, "ABS VPN 2", true), Remnant::Nothing);
    }

    #[test]
    fn vpn_adapters_are_recognized() {
        let adapter = |if_type, description: &str| Adapter {
            index: 1,
            luid: 1,
            name: "x".into(),
            description: description.into(),
            if_type,
            up: true,
            dial: None,
            dns: Vec::new(),
            addresses: Vec::new(),
        };
        assert!(is_vpn(&adapter(53, "Meta Tunnel")));
        assert!(is_vpn(&adapter(23, "WAN Miniport (IKEv2)")));
        assert!(is_vpn(&adapter(131, "Some Tunnel")));
        assert!(is_vpn(&adapter(6, "TAP-Windows Adapter V9")));
        assert!(!is_vpn(&adapter(6, "Realtek Gaming GbE Family Controller")));
        assert!(!is_vpn(&adapter(71, "Wi-Fi 7 PCIe Adapter")));
        // Подключение по логину: VPN, пока Windows не сказала, что это PPPoE. Как его назвал
        // человек, не важно.
        for (dial, vpn) in [
            (None, true),
            (Some(Dial::Other), true),
            (Some(Dial::Pppoe), false),
        ] {
            for name in ["Интернет", "PPPoE", "OpenVPN"] {
                let one = Adapter {
                    dial,
                    ..adapter(23, name)
                };
                assert_eq!(is_vpn(&one), vpn, "{dial:?} {name}");
            }
        }
        // На адаптеры других видов это не влияет.
        assert!(is_vpn(&Adapter {
            dial: Some(Dial::Pppoe),
            ..adapter(53, "Meta Tunnel")
        }));
    }

    const ID: &str = "{0E9F0A5C-1B2C-4D3E-8F90-A1B2C3D4E5F6}";

    fn dialed_as(entry: &str, id: &str, device: &str) -> Dialed {
        Dialed {
            entry: entry.into(),
            id: id.into(),
            device: device.into(),
        }
    }

    #[test]
    fn pppoe_is_told_from_the_windows_vpn() {
        let one = |device| [dialed_as("Интернет", ID, device)];
        // L2TP, SSTP, IKEv2 и PPTP Windows называет одинаково: vpn.
        for (device, dial) in [
            ("PPPoE", Dial::Pppoe),
            ("pppoe", Dial::Pppoe),
            ("vpn", Dial::Other),
            ("modem", Dial::Other),
            ("", Dial::Other),
            ("PPPoE2", Dial::Other),
        ] {
            assert_eq!(
                dial_of("Интернет", "", &one(device)),
                Some(dial),
                "{device}"
            );
            // Адаптер переименован: узнаём по идентификатору, в любом регистре.
            assert_eq!(
                dial_of("Интернет 2", &ID.to_lowercase(), &one(device)),
                Some(dial),
                "{device}"
            );
        }
        // Чужое подключение ничего не говорит о нашем адаптере.
        assert_eq!(dial_of("Работа", "{другой}", &one("PPPoE")), None);
        assert_eq!(dial_of("Интернет", ID, &[]), None);
    }

    #[test]
    fn vpn_over_pppoe_is_still_a_vpn() {
        let list = [
            dialed_as("Интернет", ID, "PPPoE"),
            dialed_as("Работа", "{1}", "vpn"),
        ];
        assert_eq!(dial_of("Интернет", ID, &list), Some(Dial::Pppoe));
        assert_eq!(dial_of("Работа", "{1}", &list), Some(Dial::Other));
        // Два подключения с одним названием, личное и общее: не точно PPPoE — значит, VPN.
        let mut twins = [
            dialed_as("Интернет", "{1}", "PPPoE"),
            dialed_as("Интернет", "{2}", "vpn"),
        ];
        assert_eq!(dial_of("Интернет", "{3}", &twins), Some(Dial::Other));
        twins.reverse();
        assert_eq!(dial_of("Интернет", "{3}", &twins), Some(Dial::Other));
    }

    #[test]
    fn dialed_connections_are_listed() {
        // Структура принята системой: с неверным размером она отвечает ошибкой 632.
        let list = dialed();
        assert!(list.is_ok(), "{list:?}");
        // Вид бывает только у поднятого PPP.
        let Ok(adapters) = adapters() else {
            panic!("adapters")
        };
        assert!(
            adapters
                .iter()
                .all(|a| a.dial.is_none() || a.if_type == IF_TYPE_PPP && a.up)
        );
        assert_eq!(text(&[0x41, 0x42, 0, 0x43]), "AB");
        assert_eq!(text(&[0x41, 0x42]), "AB");
        assert_eq!(
            guid(&GUID::from_u128(0x0e9f_0a5c_1b2c_4d3e_8f90_a1b2_c3d4_e5f6)),
            ID
        );
    }

    #[test]
    fn waits_until_windows_names_the_connection() {
        let poll = Duration::from_millis(1);
        let mut asked = 0;
        let answer = settle(Duration::from_secs(5), poll, || {
            asked += 1;
            (asked == 3).then_some(Uplink::Ok)
        });
        assert_eq!((answer, asked), (Some(Uplink::Ok), 3));
        // Известный ответ — без ожидания.
        let mut asked = 0;
        let answer = settle(Duration::from_secs(5), Duration::from_secs(5), || {
            asked += 1;
            Some(Uplink::OtherVpn)
        });
        assert_eq!((answer, asked), (Some(Uplink::OtherVpn), 1));
        // Так и не назвала — сдаёмся.
        assert_eq!(settle(poll, poll, || None::<Uplink>), None);
    }
}
