//! Логика клиента ABS VPN без обращений к ОС и сети: на входе текст, на выходе структуры.
//!
//! - `apps` — какие приложения идут через VPN;
//! - `config` — настройки приложения из `config/app.json`;
//! - `diagnosis` — разбор сбоя: что проходит через VPN и на что это похоже;
//! - `geo` — какие категории есть в геобазах;
//! - `ipc` — сообщения канала между приложением и службой Windows;
//! - `launch` — всё, что нужно процессу VPN на Android, чтобы подняться без приложения;
//! - `key` — проверка ключа, ссылки `absvpn://`, заголовки запроса, очистка логов;
//! - `notice` — подписанный файл владельца: домены и последняя версия;
//! - `places` — отдельные локации для выбранных приложений и сайтов;
//! - `prepare` — подготовка конфига к запуску;
//! - `probe` — какие серверы проверять для строки списка и конфиг для проверки;
//! - `remark` — названия из подписки: секции, флаги, метки;
//! - `report` — отчёт для поддержки без ключей и адресов;
//! - `route` — куда пойдёт сайт по этим правилам (скрытая страница разработчика);
//! - `routing` — правила для сайтов из `config/app.json` вместо правил панели;
//! - `services` — домены и адреса сервисов для вкладки «Сайты»;
//! - `sites` — какие сайты идут через VPN;
//! - `split` — выбор приложений и сайтов в правилах ядра;
//! - `state` — состояние туннеля;
//! - `subscription` — ответ панели: заголовки, список серверов, «Лучшая локация».
#![forbid(unsafe_code)]

pub mod apps;
pub mod config;
pub mod country;
pub mod diagnosis;
pub mod dns;
pub mod geo;
pub mod ipc;
pub mod key;
pub mod launch;
pub mod notice;
pub mod places;
pub mod prepare;
pub mod probe;
pub mod remark;
pub mod report;
pub mod route;
pub mod routing;
pub mod secret;
pub mod services;
pub mod sites;
pub mod split;
pub mod state;
pub mod subscription;

pub use config::{AppConfig, ConfigError};
pub use secret::Secret;
