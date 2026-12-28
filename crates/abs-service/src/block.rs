//! Kill Switch: правила брандмауэра Windows (WFP), которые закрывают интернет мимо VPN
//! (`docs/core.md`, «Kill Switch на Windows»).
//!
//! Правила ставит служба, а не ядро, поэтому они переживают падение и ядра, и самой службы.
//! Живут до снятия или перезагрузки: `static`-объекты WFP на диск не записываются.
//!
//! Все правила — в своём провайдере и подслое: по ним служба находит и удаляет именно их.
//! Набор описан данными (`rules`), чтобы проверять его тестами без прав администратора;
//! перевод в вызовы Windows — ниже и без решений.

use std::io;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::os::windows::io::AsRawHandle as _;
use std::path::Path;
use std::time::Duration;

use abs_core::ipc::{NAMES, RELEASE};
use wfp::{
    ActionType, AppIdConditionBuilder, Condition, FilterBuilder, FilterEngine, FilterEngineBuilder,
    FilterEnumerator, FilterWeight, Guid, IcmpConditionBuilder, InterfaceConditionBuilder,
    IpAddressConditionBuilder, Layer, LoopbackConditionBuilder, PortConditionBuilder,
    ProtocolConditionBuilder, ProviderBuilder, SubLayerBuilder, Transaction, WeightRange,
    delete_filter, delete_provider, delete_sublayer,
};
use windows_sys::Win32::Foundation::{
    ERROR_SUCCESS, FWP_E_PROVIDER_NOT_FOUND, FWP_E_SUBLAYER_NOT_FOUND, HANDLE,
};
use windows_sys::Win32::NetworkManagement::WindowsFilteringPlatform::{
    FWP_ACTION_BLOCK, FWP_ACTION_PERMIT, FWP_CONDITION_VALUE0, FWP_CONDITION_VALUE0_0,
    FWP_MATCH_EQUAL, FWP_UINT8, FWP_UINT64, FWP_V4_ADDR_AND_MASK, FWP_V4_ADDR_MASK,
    FWP_V6_ADDR_AND_MASK, FWP_V6_ADDR_MASK, FWPM_CONDITION_IP_DESTINATION_ADDRESS,
    FWPM_CONDITION_IP_FORWARD_INTERFACE, FWPM_FILTER_CONDITION0, FWPM_FILTER0,
    FWPM_LAYER_IPFORWARD_V4, FWPM_LAYER_IPFORWARD_V6, FwpmFilterAdd0,
};
use windows_sys::core::GUID;

/// Тестовая и настоящая сборки стоят рядом и не должны снимать правила друг друга.
const PROVIDER: Guid = Guid::from_u128(if RELEASE {
    0x0ee5_5ce1_bb1f_4a5b_a559_392f_caa8_17f6
} else {
    0x3d9a_8d69_0f78_45c6_a18b_c0f6_351c_0126
});
const SUBLAYER: Guid = Guid::from_u128(if RELEASE {
    0x85b8_1fce_2851_45dd_9b97_22f1_e620_19c9
} else {
    0x4532_e178_d3e8_421f_bfb8_bbf1_65a1_78d6
});

/// Не ждать дольше, если правилами сейчас занята другая программа.
const TRANSACTION_TIME: Duration = Duration::from_secs(5);

/// Адреса и длина префикса.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Net {
    V4(Ipv4Addr, u8),
    V6(Ipv6Addr, u8),
}

/// Локальная сеть: частные и местные адреса, рассылки. Тот же список, что у Xray.
const LAN_V4: [Net; 6] = [
    Net::V4(Ipv4Addr::new(10, 0, 0, 0), 8),
    Net::V4(Ipv4Addr::new(172, 16, 0, 0), 12),
    Net::V4(Ipv4Addr::new(192, 168, 0, 0), 16),
    Net::V4(Ipv4Addr::new(169, 254, 0, 0), 16),
    Net::V4(Ipv4Addr::new(224, 0, 0, 0), 4),
    Net::V4(Ipv4Addr::new(255, 255, 255, 255), 32),
];
const LAN_V6: [Net; 3] = [
    Net::V6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0), 7),
    Net::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0), 10),
    Net::V6(Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0), 8),
];

const fn lan(v6: bool) -> &'static [Net] {
    if v6 { &LAN_V6 } else { &LAN_V4 }
}

/// Условие правила. Несколько условий одного вида — «любое из них», разных видов — «все сразу»:
/// так складывает их сама WFP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Is {
    /// Программа — `xray.exe` (туннель и проверка задержек).
    Core,
    /// Программа — сама служба: проверка туннеля и страницы входа Wi-Fi.
    Service,
    /// Идёт через наш адаптер.
    Tunnel,
    /// Не выходит за пределы компьютера.
    Loopback,
    Tcp,
    Udp,
    IcmpV6,
    IcmpType(u8),
    LocalPort(u16),
    RemotePort(u16),
    Remote(Net),
}

#[derive(Debug, Clone)]
struct Rule {
    name: &'static str,
    /// Среди подходящих решает правило с большим весом (0–15).
    weight: u8,
    allow: bool,
    when: Vec<Is>,
}

const ALWAYS: u8 = 15;
const DNS: u8 = 14;
const SYSTEM: u8 = 13;
const LOCAL: u8 = 12;
const REST: u8 = 0;

/// Правила для исходящих (`outgoing`) или входящих соединений одной версии IP.
/// `tunnel` — наш адаптер сейчас есть.
fn rules(v6: bool, outgoing: bool, tunnel: bool) -> Vec<Rule> {
    let rule = |name, weight, allow, when: &[Is]| Rule {
        name,
        weight,
        allow,
        when: when.to_vec(),
    };
    let mut list = vec![
        rule("ядро VPN", ALWAYS, true, &[Is::Core]),
        rule("служба VPN", ALWAYS, true, &[Is::Service]),
        rule("этот компьютер", ALWAYS, true, &[Is::Loopback]),
    ];
    if tunnel {
        list.push(rule("через VPN", ALWAYS, true, &[Is::Tunnel]));
    }
    if outgoing {
        // Локальная сеть открыта, но не для имён сайтов: DNS роутера — это уже утечка.
        list.push(rule(
            "DNS мимо VPN",
            DNS,
            false,
            &[Is::Tcp, Is::Udp, Is::RemotePort(53), Is::RemotePort(853)],
        ));
    }
    // Без этого компьютер потеряет адрес в сети, и VPN будет нечем восстановить.
    if v6 {
        let mut neighbours = vec![Is::IcmpV6];
        neighbours.extend([130, 131, 132, 133, 134, 135, 136, 137, 143].map(Is::IcmpType));
        list.push(rule("соседи IPv6", SYSTEM, true, &neighbours));
        list.push(rule(
            "адрес IPv6",
            SYSTEM,
            true,
            &[Is::Udp, Is::LocalPort(546), Is::RemotePort(547)],
        ));
    } else {
        list.push(rule(
            "адрес в сети (DHCP)",
            SYSTEM,
            true,
            &[Is::Udp, Is::LocalPort(68), Is::RemotePort(67)],
        ));
    }
    let local: Vec<Is> = lan(v6).iter().copied().map(Is::Remote).collect();
    list.push(rule("локальная сеть", LOCAL, true, &local));
    list.push(rule("всё остальное", REST, false, &[]));
    list
}

/// Что нужно знать о компьютере, чтобы поставить правила.
pub struct Target<'a> {
    pub core: &'a Path,
    pub service: &'a Path,
    /// LUID нашего адаптера. `None` — адаптера нет: через него ничего и не идёт.
    pub tunnel: Option<u64>,
}

fn open() -> io::Result<FilterEngine> {
    FilterEngineBuilder::default()
        .transaction_timeout(TRANSACTION_TIME)
        .open()
}

fn code(what: &str) -> impl Fn(io::Error) -> String {
    let what = what.to_string();
    move |e| format!("{what}: код {:#x}", e.raw_os_error().unwrap_or(0))
}

/// Номера наших правил.
fn own(transaction: &Transaction<'_>) -> io::Result<Vec<u64>> {
    let mut found = Vec::new();
    let mut filters = FilterEnumerator::new(transaction)?;
    while let Some(filter) = filters.next() {
        let filter = filter?;
        if filter.provider() == Some(PROVIDER) {
            found.push(filter.id());
        }
    }
    Ok(found)
}

/// Стоит ли сейчас наша блокировка, в том числе оставшаяся от прежнего запуска службы.
/// Без прав администратора (отладочный запуск) правил не посмотреть, но и не поставить: их нет.
pub fn is_on() -> Result<bool, String> {
    let mut engine = open().map_err(code("WFP не открылся"))?;
    let transaction = match Transaction::new(&mut engine) {
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Ok(false),
        other => other.map_err(code("WFP: начало"))?,
    };
    let found = own(&transaction).map_err(code("WFP: список правил"))?;
    Ok(!found.is_empty())
}

fn clear(transaction: &Transaction<'_>) -> Result<usize, String> {
    let found = own(transaction).map_err(code("WFP: список правил"))?;
    for id in &found {
        delete_filter(transaction, *id).map_err(code("WFP: удаление правила"))?;
    }
    let missing = |result: io::Result<()>, not_found: i32| match result {
        Err(e) if e.raw_os_error() != Some(not_found) => Err(e),
        _ => Ok(()),
    };
    missing(
        delete_sublayer(transaction, SUBLAYER),
        FWP_E_SUBLAYER_NOT_FOUND,
    )
    .map_err(code("WFP: удаление подслоя"))?;
    missing(
        delete_provider(transaction, PROVIDER),
        FWP_E_PROVIDER_NOT_FOUND,
    )
    .map_err(code("WFP: удаление провайдера"))?;
    Ok(found.len())
}

/// Снимает блокировку. Ответ — сколько правил было.
pub fn remove() -> Result<usize, String> {
    let mut engine = open().map_err(code("WFP не открылся"))?;
    let transaction = Transaction::new(&mut engine).map_err(code("WFP: начало"))?;
    let count = clear(&transaction)?;
    transaction.commit().map_err(code("WFP: запись"))?;
    Ok(count)
}

fn condition(is: Is, target: &Target<'_>) -> Result<Condition, String> {
    let app = |path: &Path| {
        AppIdConditionBuilder::new()
            .equal(path)
            .map(wfp::AppIdConditionBuilder::build)
            .map_err(code("WFP: программа"))
    };
    Ok(match is {
        Is::Core => app(target.core)?,
        Is::Service => app(target.service)?,
        Is::Tunnel => InterfaceConditionBuilder::local()
            .luid(target.tunnel.ok_or("WFP: нет адаптера")?)
            .build(),
        Is::Loopback => LoopbackConditionBuilder::new().build(),
        Is::Tcp => ProtocolConditionBuilder::tcp().build(),
        Is::Udp => ProtocolConditionBuilder::udp().build(),
        Is::IcmpV6 => ProtocolConditionBuilder::icmpv6().build(),
        Is::IcmpType(kind) => IcmpConditionBuilder::r#type().equal(kind).build(),
        Is::LocalPort(port) => PortConditionBuilder::local().equal(port).build(),
        Is::RemotePort(port) => PortConditionBuilder::remote().equal(port).build(),
        Is::Remote(Net::V4(address, prefix)) => IpAddressConditionBuilder::remote()
            .subnet_v4(address, prefix)
            .build(),
        Is::Remote(Net::V6(address, prefix)) => IpAddressConditionBuilder::remote()
            .subnet_v6(address, prefix)
            .build(),
    })
}

/// Ставит блокировку заново: старые правила и новые меняются одним действием, щели между ними
/// нет. Ответ — сколько правил стоит.
pub fn install(target: &Target<'_>) -> Result<usize, String> {
    let mut engine = open().map_err(code("WFP не открылся"))?;
    let raw: HANDLE = engine.as_raw_handle();
    let transaction = Transaction::new(&mut engine).map_err(code("WFP: начало"))?;
    clear(&transaction)?;
    ProviderBuilder::default()
        .name(NAMES.display)
        .description("Kill Switch")
        .guid(PROVIDER)
        .add(&transaction)
        .map_err(code("WFP: провайдер"))?;
    SubLayerBuilder::default()
        .name(NAMES.display)
        .description("Kill Switch")
        .guid(SUBLAYER)
        .provider(PROVIDER)
        // Ниже подслоя Xray (0xffff): его разрешения для ядра остаются в силе.
        .weight(0xfff0)
        .add(&transaction)
        .map_err(code("WFP: подслой"))?;
    let mut count = 0;
    for (layer, v6, outgoing) in [
        (Layer::ConnectV4, false, true),
        (Layer::AcceptV4, false, false),
        (Layer::ConnectV6, true, true),
        (Layer::AcceptV6, true, false),
    ] {
        for rule in rules(v6, outgoing, target.tunnel.is_some()) {
            let weight = WeightRange::try_from(rule.weight).map_err(|e| e.to_string())?;
            let mut filter = FilterBuilder::default()
                .name(format!("{}: {}", NAMES.display, rule.name))
                .action(if rule.allow {
                    ActionType::Permit
                } else {
                    ActionType::Block
                })
                .layer(layer)
                .sublayer(SUBLAYER)
                .provider(PROVIDER)
                .weight(FilterWeight::from(weight));
            for is in &rule.when {
                filter = filter.condition(condition(*is, target)?);
            }
            filter
                .add(&transaction)
                .map_err(code(&format!("WFP: правило «{}»", rule.name)))?;
            count += 1;
        }
    }
    for v6 in [false, true] {
        // SAFETY: raw — движок, в котором открыта эта транзакция; он жив до конца функции.
        count += unsafe { forward(raw, v6, target.tunnel) }?;
    }
    transaction.commit().map_err(code("WFP: запись"))?;
    Ok(count)
}

/// Трафик, который компьютер пересылает за других: WSL, виртуальные машины, раздача Wi-Fi.
/// Он не проходит через слои соединений выше, поэтому без своих правил ушёл бы мимо VPN.
/// Слоя пересылки в крейте `wfp` нет — вызываем Windows напрямую.
///
/// # Safety
/// `engine` — открытый движок WFP с начатой транзакцией.
unsafe fn forward(engine: HANDLE, v6: bool, tunnel: Option<u64>) -> Result<usize, String> {
    let value = |kind, value| FWP_CONDITION_VALUE0 {
        r#type: kind,
        Anonymous: value,
    };
    let equal = |field: GUID, value| FWPM_FILTER_CONDITION0 {
        fieldKey: field,
        matchType: FWP_MATCH_EQUAL,
        conditionValue: value,
    };
    let v4: Vec<FWP_V4_ADDR_AND_MASK> = LAN_V4
        .iter()
        .filter_map(|net| match net {
            Net::V4(address, prefix) => Some(FWP_V4_ADDR_AND_MASK {
                addr: u32::from(*address),
                mask: u32::MAX << (32 - u32::from(*prefix)),
            }),
            Net::V6(..) => None,
        })
        .collect();
    let v6_masks: Vec<FWP_V6_ADDR_AND_MASK> = LAN_V6
        .iter()
        .filter_map(|net| match net {
            Net::V6(address, prefix) => Some(FWP_V6_ADDR_AND_MASK {
                addr: address.octets(),
                prefixLength: *prefix,
            }),
            Net::V4(..) => None,
        })
        .collect();
    let to = FWPM_CONDITION_IP_DESTINATION_ADDRESS;
    let local: Vec<FWPM_FILTER_CONDITION0> = if v6 {
        v6_masks
            .iter()
            .map(|net| {
                let pointer = (&raw const *net).cast_mut();
                equal(
                    to,
                    value(
                        FWP_V6_ADDR_MASK,
                        FWP_CONDITION_VALUE0_0 {
                            v6AddrMask: pointer,
                        },
                    ),
                )
            })
            .collect()
    } else {
        v4.iter()
            .map(|net| {
                let pointer = (&raw const *net).cast_mut();
                equal(
                    to,
                    value(
                        FWP_V4_ADDR_MASK,
                        FWP_CONDITION_VALUE0_0 {
                            v4AddrMask: pointer,
                        },
                    ),
                )
            })
            .collect()
    };
    let luid = tunnel.unwrap_or(0);
    let through: Vec<FWPM_FILTER_CONDITION0> = tunnel
        .map(|_| {
            let pointer = (&raw const luid).cast_mut();
            equal(
                FWPM_CONDITION_IP_FORWARD_INTERFACE,
                value(FWP_UINT64, FWP_CONDITION_VALUE0_0 { uint64: pointer }),
            )
        })
        .into_iter()
        .collect();
    let mut plan = vec![
        ("пересылка в локальную сеть", LOCAL, true, local),
        ("остальная пересылка", REST, false, Vec::new()),
    ];
    if tunnel.is_some() {
        plan.push(("пересылка через VPN", ALWAYS, true, through));
    }
    let layer = if v6 {
        FWPM_LAYER_IPFORWARD_V6
    } else {
        FWPM_LAYER_IPFORWARD_V4
    };
    let mut provider = GUID::from(PROVIDER);
    let count = plan.len();
    for (name, weight, allow, mut conditions) in plan {
        let mut title: Vec<u16> = format!("{}: {name}", NAMES.display)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: структура из нулей допустима, нужные поля заполняем ниже.
        let mut filter: FWPM_FILTER0 = unsafe { std::mem::zeroed() };
        filter.displayData.name = title.as_mut_ptr();
        filter.providerKey = &raw mut provider;
        filter.layerKey = layer;
        filter.subLayerKey = GUID::from(SUBLAYER);
        filter.weight.r#type = FWP_UINT8;
        filter.weight.Anonymous.uint8 = weight;
        filter.action.r#type = if allow {
            FWP_ACTION_PERMIT
        } else {
            FWP_ACTION_BLOCK
        };
        if !conditions.is_empty() {
            filter.numFilterConditions = u32::try_from(conditions.len()).unwrap_or(0);
            filter.filterCondition = conditions.as_mut_ptr();
        }
        // SAFETY: движок открыт (условие функции); всё, на что указывает filter, живо до конца
        // тела цикла; описатель безопасности и номер правила не нужны.
        let status = unsafe {
            FwpmFilterAdd0(
                engine,
                &raw const filter,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!("WFP: правило «{name}»: код {status:#x}"));
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {

    use std::net::IpAddr;

    use super::*;

    #[derive(Clone, Copy, PartialEq)]
    enum App {
        Core,
        Service,
        Other,
    }

    /// Соединение, для которого решаем: пустить или нет.
    #[derive(Clone, Copy)]
    struct Flow {
        app: App,
        tunnel: bool,
        loopback: bool,
        /// 6 — TCP, 17 — UDP, 1 — ICMP, 58 — ICMPv6.
        protocol: u8,
        local_port: u16,
        remote_port: u16,
        remote: IpAddr,
        outgoing: bool,
    }

    fn inside(net: Net, address: IpAddr) -> bool {
        match (net, address) {
            (Net::V4(base, prefix), IpAddr::V4(ip)) => {
                let shift = 32 - u32::from(prefix);
                u32::from(base) >> shift == u32::from(ip) >> shift
            }
            (Net::V6(base, prefix), IpAddr::V6(ip)) => {
                let shift = 128 - u32::from(prefix);
                u128::from(base) >> shift == u128::from(ip) >> shift
            }
            _ => false,
        }
    }

    /// Поле WFP, к которому относится условие, и подходит ли оно соединению.
    fn check(is: Is, flow: &Flow) -> (u8, bool) {
        match is {
            Is::Core => (0, flow.app == App::Core),
            Is::Service => (0, flow.app == App::Service),
            Is::Tunnel => (1, flow.tunnel),
            Is::Loopback => (2, flow.loopback),
            Is::Tcp => (3, flow.protocol == 6),
            Is::Udp => (3, flow.protocol == 17),
            Is::IcmpV6 => (3, flow.protocol == 58),
            // У ICMP тип и код лежат на месте портов.
            Is::IcmpType(kind) => (4, flow.local_port == u16::from(kind)),
            Is::LocalPort(port) => (4, flow.local_port == port),
            Is::RemotePort(port) => (5, flow.remote_port == port),
            Is::Remote(net) => (6, inside(net, flow.remote)),
        }
    }

    /// Решает так же, как WFP внутри одного подслоя.
    fn allowed(flow: &Flow) -> bool {
        let matches = |rule: &Rule| {
            (0..7).all(|field| {
                let mut same = rule
                    .when
                    .iter()
                    .map(|is| check(*is, flow))
                    .filter(|(f, _)| *f == field)
                    .peekable();
                same.peek().is_none() || same.any(|(_, ok)| ok)
            })
        };
        rules(flow.remote.is_ipv6(), flow.outgoing, true)
            .into_iter()
            .filter(matches)
            .max_by_key(|rule| rule.weight)
            .is_some_and(|rule| rule.allow)
    }

    fn flow(remote: &str, protocol: u8, remote_port: u16) -> Flow {
        let Ok(remote) = remote.parse() else {
            panic!("адрес {remote}")
        };
        Flow {
            app: App::Other,
            tunnel: false,
            loopback: false,
            protocol,
            local_port: 50000,
            remote_port,
            remote,
            outgoing: true,
        }
    }

    #[test]
    fn internet_is_closed_for_everyone_but_the_vpn() {
        for remote in ["203.0.113.7", "8.8.8.8", "100.64.0.1", "2001:db8::1"] {
            for protocol in [1, 6, 17, 58] {
                let one = flow(remote, protocol, 443);
                assert!(!allowed(&one), "{remote} {protocol}");
                let back = Flow {
                    outgoing: false,
                    ..one
                };
                assert!(!allowed(&back), "входящее {remote} {protocol}");
                for app in [App::Core, App::Service] {
                    assert!(allowed(&Flow { app, ..one }));
                }
                assert!(allowed(&Flow {
                    tunnel: true,
                    ..one
                }));
            }
        }
    }

    #[test]
    fn local_network_works_but_its_dns_does_not() {
        for (remote, port) in [
            ("192.168.1.10", 445),
            ("10.1.2.3", 80),
            ("172.31.0.5", 9100),
            ("169.254.10.10", 80),
            // Поиск устройств: mDNS, SSDP, LLMNR.
            ("224.0.0.251", 5353),
            ("239.255.255.250", 1900),
            ("255.255.255.255", 9),
            ("fe80::1", 80),
            ("fd12::5", 443),
            ("ff02::fb", 5353),
        ] {
            assert!(allowed(&flow(remote, 17, port)), "{remote}:{port}");
        }
        for (remote, protocol, port) in [
            ("192.168.1.1", 17, 53),
            ("192.168.1.1", 6, 53),
            ("192.168.1.1", 6, 853),
            ("10.0.0.1", 17, 853),
            ("fe80::1", 17, 53),
        ] {
            assert!(!allowed(&flow(remote, protocol, port)), "{remote}:{port}");
        }
        // Соседние с частными адреса — уже интернет.
        for remote in ["172.32.0.1", "11.0.0.1", "192.169.0.1", "223.255.255.1"] {
            assert!(!allowed(&flow(remote, 6, 443)), "{remote}");
        }
        // DNS через туннель и на этом же компьютере работает.
        let dns = flow("1.1.1.1", 17, 53);
        assert!(allowed(&Flow {
            tunnel: true,
            ..dns
        }));
        assert!(allowed(&Flow {
            loopback: true,
            ..flow("127.0.0.1", 17, 53)
        }));
    }

    #[test]
    fn computer_keeps_its_address() {
        let dhcp = |remote, local_port, remote_port| Flow {
            local_port,
            ..flow(remote, 17, remote_port)
        };
        assert!(allowed(&dhcp("255.255.255.255", 68, 67)));
        // Сервер DHCP бывает и не в частной сети.
        assert!(allowed(&dhcp("203.0.113.1", 68, 67)));
        assert!(allowed(&dhcp("ff02::1:2", 546, 547)));
        for kind in [133, 134, 135, 136, 143] {
            let neighbour = Flow {
                local_port: kind,
                remote_port: 0,
                ..flow("2001:db8::1", 58, 0)
            };
            assert!(allowed(&neighbour), "ICMPv6 {kind}");
        }
        // Обычный ping по IPv6 — нет.
        let ping = Flow {
            local_port: 128,
            ..flow("2001:db8::1", 58, 0)
        };
        assert!(!allowed(&ping));
    }

    #[test]
    fn without_an_adapter_there_is_no_way_out() {
        for v6 in [false, true] {
            for outgoing in [false, true] {
                let list = rules(v6, outgoing, false);
                assert!(!list.iter().any(|r| r.when.contains(&Is::Tunnel)));
                // Последнее слово — закрыть, и у него самый маленький вес.
                assert!(
                    list.iter()
                        .any(|r| r.when.is_empty() && !r.allow && r.weight == REST)
                );
                // Разрешения без условий нет.
                assert!(list.iter().all(|r| !(r.allow && r.when.is_empty())));
                assert!(list.iter().all(|r| r.weight <= 15));
            }
        }
    }

    /// Условия собираются в структуры Windows без ошибок. Правила при этом не ставятся.
    #[test]
    fn conditions_are_built() {
        let Ok(exe) = std::env::current_exe() else {
            panic!("current_exe")
        };
        let target = Target {
            core: &exe,
            service: &exe,
            tunnel: Some(1),
        };
        for v6 in [false, true] {
            for rule in rules(v6, true, true) {
                for is in rule.when {
                    assert!(condition(is, &target).is_ok(), "{is:?}");
                }
            }
        }
        let missing = Target {
            core: Path::new(r"C:\no\such\xray.exe"),
            service: &exe,
            tunnel: None,
        };
        assert!(condition(Is::Core, &missing).is_err());
    }

    /// Настоящая установка и снятие правил: на секунду закрывает интернет. Нужны права
    /// администратора: `cargo test -p abs-service -- --ignored installs_and_removes`.
    #[test]
    #[ignore = "меняет сеть, нужны права администратора"]
    fn installs_and_removes() {
        let Ok(exe) = std::env::current_exe() else {
            panic!("current_exe")
        };
        let target = Target {
            core: &exe,
            service: &exe,
            tunnel: None,
        };
        let first = install(&target);
        let again = install(&target);
        let on = is_on();
        let removed = remove();
        let off = is_on();
        assert!(first.is_ok(), "{first:?}");
        assert_eq!(first, again, "повторная установка не копит правила");
        assert_eq!(on, Ok(true));
        assert_eq!(removed, first);
        assert_eq!(off, Ok(false));
        assert_eq!(remove(), Ok(0));
    }
}
