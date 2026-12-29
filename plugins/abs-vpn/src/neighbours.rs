//! Программы, которые вмешиваются в сеть и могут мешать VPN: обход блокировок, антивирусы, фильтры,
//! другие VPN. В отчёт попадают только названия из этого списка: что ещё работает на компьютере,
//! поддержке знать незачем.

use std::collections::BTreeSet;

/// Драйвер, через который zapret, GoodbyeDPI и похожие программы правят чужие пакеты. Программу
/// могут переименовать, а драйвер называется одинаково.
const DRIVERS: [&str; 2] = ["WinDivert", "WinDivert14"];

/// Имя файла маленькими буквами и название. Точек в названиях нет: очистка отчёта приняла бы
/// «Dr.Web» за адрес сайта.
const PROGRAMS: [(&str, &str); 44] = [
    ("winws.exe", "zapret"),
    ("winws2.exe", "zapret"),
    ("goodbyedpi.exe", "GoodbyeDPI"),
    ("ciadpi.exe", "ByeDPI"),
    ("spoofdpi.exe", "SpoofDPI"),
    ("avp.exe", "Kaspersky"),
    ("avastsvc.exe", "Avast"),
    ("avgsvc.exe", "AVG"),
    ("ekrn.exe", "ESET"),
    ("dwservice.exe", "DrWeb"),
    ("dwengine.exe", "DrWeb"),
    ("bdservicehost.exe", "Bitdefender"),
    ("mbamservice.exe", "Malwarebytes"),
    ("nortonsvc.exe", "Norton"),
    ("nortonsecurity.exe", "Norton"),
    ("mcshield.exe", "McAfee"),
    ("360tray.exe", "360 Total Security"),
    ("adguardsvc.exe", "AdGuard"),
    ("adguardvpnsvc.exe", "AdGuard VPN"),
    ("cmdagent.exe", "Comodo"),
    ("simplewall.exe", "simplewall"),
    ("tinywall.exe", "TinyWall"),
    ("glasswire.exe", "GlassWire"),
    ("nlsvc.exe", "NetLimiter"),
    ("proxifier.exe", "Proxifier"),
    ("dnscrypt-proxy.exe", "DNSCrypt"),
    ("yogadns.exe", "YogaDNS"),
    ("exitlag.exe", "ExitLag"),
    ("warp-svc.exe", "Cloudflare WARP"),
    ("amneziavpn.exe", "AmneziaVPN"),
    ("happ.exe", "Happ"),
    ("v2rayn.exe", "v2rayN"),
    ("hiddify.exe", "Hiddify"),
    ("nekoray.exe", "NekoRay"),
    ("nekobox.exe", "NekoBox"),
    ("throne.exe", "Throne"),
    ("mihomo.exe", "mihomo"),
    ("verge-mihomo.exe", "Clash Verge"),
    ("sing-box.exe", "sing-box"),
    ("openvpn.exe", "OpenVPN"),
    ("wireguard.exe", "WireGuard"),
    ("tailscaled.exe", "Tailscale"),
    ("hamachi-2.exe", "Hamachi"),
    ("rvcontrolsvc.exe", "Radmin VPN"),
];

/// `running` — имена файлов работающих программ, `driver` — работает ли такой драйвер.
pub fn known(running: &BTreeSet<String>, driver: impl Fn(&str) -> bool) -> Vec<&'static str> {
    let mut found: Vec<&'static str> = Vec::new();
    for (file, name) in PROGRAMS {
        if running.contains(file) && !found.contains(&name) {
            found.push(name);
        }
    }
    if DRIVERS.into_iter().any(driver) {
        found.push("драйвер WinDivert");
    }
    found
}

#[cfg(test)]
mod tests {
    use abs_core::key::Redactor;

    use super::*;

    #[test]
    fn only_listed_programs_are_named() {
        let running = ["winws.exe", "winws2.exe", "avp.exe", "secret-game.exe"];
        let running = running.map(String::from).into();
        assert_eq!(known(&running, |_| false), ["zapret", "Kaspersky"]);
        assert_eq!(known(&BTreeSet::new(), |_| true), ["драйвер WinDivert"]);
    }

    /// Очистка отчёта не принимает названия за адреса и ключи, а имена файлов написаны так,
    /// как их сравнивают.
    #[test]
    fn names_survive_the_report() {
        let Ok(redactor) = Redactor::new() else {
            panic!("regexes compile")
        };
        for (file, name) in PROGRAMS {
            assert_eq!(redactor.clean(name), name);
            assert_eq!(file.to_lowercase(), file);
        }
    }
}
