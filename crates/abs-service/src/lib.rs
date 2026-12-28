//! Служба Windows ABS VPN (`docs/architecture.md`, «Windows»).
//!
//! Работает с правами системы, поэтому всё, что приходит из канала, — недоверенное:
//! только команды из `abs_core::ipc`. Пути в них бывают лишь в `set_apps`: с ними ядро сравнивает
//! программу, а служба их не открывает. Запускает только свой
//! `xray.exe` после сверки SHA-256 и только с конфигом, который подготовила сама.

pub mod tunnel;

#[cfg(windows)]
pub mod block;
#[cfg(windows)]
pub mod core;
#[cfg(windows)]
pub mod log;
#[cfg(windows)]
pub mod net;
#[cfg(windows)]
pub mod pipe;
#[cfg(windows)]
pub mod probing;
#[cfg(windows)]
pub mod routing;
#[cfg(windows)]
pub mod server;
#[cfg(windows)]
pub mod service;
#[cfg(windows)]
pub mod spare;
#[cfg(windows)]
pub mod swap;
#[cfg(windows)]
pub mod system;
#[cfg(windows)]
pub mod updates;
