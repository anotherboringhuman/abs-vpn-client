//! Сервисы вкладки «Сайты»: какие домены и адреса относятся к YouTube, Telegram и остальным.
//!
//! Список и названия — `config/services.json`, домены собирает `node scripts/services.mjs`.
//! Это не геобаза: категории `geosite` и `geoip` остаются прежними, а домены сервисов уходят
//! в правила ядра простым списком.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

const LIST: &str = include_str!("../../../config/services.json");
const SITES: &str = include_str!("../data/services.txt");

#[derive(Debug, Default)]
pub struct Service {
    /// `example.com` — домен со всеми поддоменами, `=example.com` — только он сам,
    /// `~…` — регулярное выражение, `*…` — часть имени.
    pub sites: Vec<&'static str>,
    /// Свои сети сервиса: звонки идут по адресу, имени сайта в них нет.
    pub ips: Vec<String>,
    /// Другие сервисы в тех же сетях.
    pub neighbours: Vec<String>,
}

#[derive(Deserialize)]
struct Catalog {
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    services: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    #[serde(default)]
    ips: Vec<String>,
    #[serde(default)]
    neighbours: Vec<String>,
}

fn read() -> BTreeMap<String, Service> {
    let mut all: BTreeMap<String, Service> = serde_json::from_str::<Catalog>(LIST)
        .map(|catalog| catalog.groups)
        .unwrap_or_default()
        .into_iter()
        .flat_map(|group| group.services)
        .map(|entry| {
            let service = Service {
                ips: entry.ips,
                neighbours: entry.neighbours,
                ..Service::default()
            };
            (entry.id, service)
        })
        .collect();
    let mut service = None;
    for line in SITES.lines().filter(|line| !line.starts_with('#')) {
        if let Some(id) = line.strip_prefix('@') {
            service = all.get_mut(id);
        } else if let Some(service) = service.as_mut() {
            service.sites.push(line);
        }
    }
    all
}

/// Все сервисы по id.
pub fn all() -> &'static BTreeMap<String, Service> {
    static ALL: OnceLock<BTreeMap<String, Service>> = OnceLock::new();
    ALL.get_or_init(read)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_service_has_sites() {
        assert!(all().len() >= 80, "{}", all().len());
        for (id, service) in all() {
            assert!(!service.sites.is_empty(), "{id}: нет доменов");
            for near in &service.neighbours {
                assert!(all().contains_key(near), "{id}: нет соседа {near}");
            }
        }
        assert!(all()["youtube"].sites.contains(&"youtube.com"));
        // Сервис внутри другого — отдельная строка: Google без YouTube.
        assert!(!all()["google"].sites.contains(&"youtube.com"));
    }

    /// Общие площадки, где лежат чужие сайты: с ними «Amazon без VPN» выпустил бы наружу полсети.
    #[test]
    fn hosting_for_everyone_is_not_a_service() {
        for (id, service) in all() {
            for site in [
                "amazonaws.com",
                "cloudfront.net",
                "windows.net",
                "azureedge.net",
                "akamaized.net",
                "github.io",
                "appspot.com",
                "web.app",
                "blogspot.com",
                "cloudflare.com",
                "fastly.net",
            ] {
                assert!(!service.sites.contains(&site), "{id}: {site}");
            }
        }
    }
}
