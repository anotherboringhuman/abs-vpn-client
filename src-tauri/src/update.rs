//! Обновление приложения: узнать о новой версии (`notices`), скачать, проверить и отдать системе.
//!
//! Размер и SHA-256 файла лежат в подписанном файле, поэтому сайт, с которого он скачан,
//! подменить его не может. Ставит обновление сама система: установщик Windows или окно Android.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use abs_core::notice::File;
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tauri_plugin_abs_vpn::{AbsVpnExt, Install};

use crate::notices::Notices;
use crate::vpn::Vpn;
use crate::{http, log};

pub const EVENT: &str = "abs://update";

/// Какой файл установки подходит этой сборке.
const PLATFORM: &str = if cfg!(windows) {
    "windows-x64"
} else if cfg!(all(target_os = "android", target_arch = "aarch64")) {
    "android-arm64"
} else if cfg!(all(target_os = "android", target_arch = "arm")) {
    "android-armv7"
} else {
    // Эмулятор: настоящих файлов для него нет, только при проверке обновлений.
    "android-x64"
};

/// У тестовой сборки другое имя: настоящая версия встала бы рядом с ней, а не вместо неё.
const ENABLED: bool = abs_core::ipc::RELEASE || abs_core::config::TEST_UPDATES;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    #[default]
    Available,
    Downloading,
    /// Файл отдан системе: дальше отвечает человек в её окне.
    Installing,
    /// Android: человек не разрешил приложению ставить обновления.
    Permission,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct View {
    version: String,
    phase: Phase,
    /// Сколько скачано, 0–100.
    percent: u8,
}

#[derive(Default)]
struct State {
    phase: Phase,
    percent: u8,
    busy: bool,
}

pub struct Updates {
    app: AppHandle,
    notices: Arc<Notices>,
    vpn: Arc<Vpn>,
    dir: PathBuf,
    state: Mutex<State>,
}

/// Как часто смотрим, не пора ли спросить о новой версии.
const STEP: Duration = Duration::from_secs(5);
/// Столько ждём, что VPN включат, прежде чем спросить без него.
const WITHOUT_VPN: Duration = Duration::from_secs(5 * 60);

impl Updates {
    pub fn new(app: AppHandle, notices: Arc<Notices>, vpn: Arc<Vpn>, cache: &Path) -> Arc<Self> {
        Arc::new(Self {
            app,
            notices,
            vpn,
            dir: cache.join("update"),
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn offer(&self) -> Option<(String, File)> {
        if !ENABLED {
            return None;
        }
        let current = self.app.package_info().version.to_string();
        let notice = self.notices.notice()?;
        let (version, file) = notice.update(&current, PLATFORM)?;
        Some((version.to_string(), file.clone()))
    }

    pub fn view(&self) -> Option<View> {
        let (version, _) = self.offer()?;
        let state = self.state();
        Some(View {
            version,
            phase: state.phase,
            percent: state.percent,
        })
    }

    fn emit(&self) {
        let _ = self.app.emit(EVENT, self.view());
    }

    fn set(&self, phase: Phase, percent: u8) {
        {
            let mut state = self.state();
            if (state.phase, state.percent) == (phase, percent) {
                return;
            }
            (state.phase, state.percent) = (phase, percent);
        }
        self.emit();
    }

    /// Опрос после запуска и раз в сутки. Лучше через VPN: провайдеру незачем видеть, куда мы
    /// обращаемся. Не включают его — спрашиваем напрямую: вдруг подключиться и мешает то, что
    /// исправлено в новой версии. Срок проверяем часто: после сна компьютера не ждём лишнего.
    pub fn start(self: &Arc<Self>) {
        let this = Arc::downgrade(self);
        self.notices.on_change(move || {
            if let Some(this) = this.upgrade() {
                this.emit();
            }
        });
        let this = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("updates".into())
            .spawn(move || {
                if this.offer().is_none() {
                    // Обновление уже стоит: файл установки больше не нужен.
                    let _ = std::fs::remove_dir_all(&this.dir);
                }
                let mut waited = Duration::ZERO;
                loop {
                    if !this.notices.due() {
                        waited = Duration::ZERO;
                    } else if this.vpn.is_on() || waited >= WITHOUT_VPN {
                        this.notices.refresh(Duration::ZERO);
                        waited = Duration::ZERO;
                    } else {
                        waited += STEP;
                    }
                    std::thread::sleep(STEP);
                }
            });
    }

    /// «Обновить»: скачать, если ещё не скачано, проверить и отдать системе. Не ждёт.
    pub fn install(self: &Arc<Self>) {
        if std::mem::replace(&mut self.state().busy, true) {
            return;
        }
        let this = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("update".into())
            .spawn(move || {
                let phase = this.run().unwrap_or_else(|why| {
                    log::write(&format!("обновление не получилось: {why}"));
                    Phase::Failed
                });
                this.set(phase, 0);
                this.state().busy = false;
            });
        if spawned.is_err() {
            self.state().busy = false;
            self.set(Phase::Failed, 0);
        }
    }

    fn run(&self) -> Result<Phase, String> {
        let (version, file) = self.offer().ok_or("новой версии нет")?;
        let path = self.dir.join(&file.name);
        if !is_ready(&path, &file) {
            self.set(Phase::Downloading, 0);
            self.download(&file, &path)?;
        }
        self.set(Phase::Installing, 100);
        // Приложение закроется, а VPN на время установки выключится: новая версия включит его сама.
        let resume = self.vpn.is_active();
        log::write(&format!("обновление до {version}: запускаем установку"));
        match self
            .app
            .abs_vpn()
            .install(&path, &file.sha256, resume)
            .map_err(|e| e.to_string())?
        {
            Install::Started if cfg!(windows) => {
                // Файл заперт от подмены, пока мы живы: даём установщику открыть его самому.
                std::thread::sleep(Duration::from_millis(1500));
                self.app.exit(0);
                Ok(Phase::Installing)
            }
            // Окно системы можно закрыть, и тогда кнопка нужна снова.
            Install::Started | Install::Cancelled => Ok(Phase::Available),
            Install::NeedsPermission => Ok(Phase::Permission),
        }
    }

    fn download(&self, file: &File, path: &Path) -> Result<(), String> {
        let _ = std::fs::remove_dir_all(&self.dir);
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("папка ({})", e.kind()))?;
        let mut last = String::from("скачивать неоткуда");
        for (i, base) in self.notices.config().updates.downloads.iter().enumerate() {
            match self.download_from(&format!("{base}{}", file.name), file, path) {
                Ok(()) => return Ok(()),
                Err(why) => {
                    last = format!("место {}: {why}", i + 1);
                    log::write(&format!("обновление не скачалось, {last}"));
                }
            }
        }
        Err(last)
    }

    fn download_from(&self, url: &str, file: &File, path: &Path) -> Result<(), String> {
        let part = path.with_extension("part");
        let disk = |e: std::io::Error| format!("запись на диск ({})", e.kind());
        let mut out = std::fs::File::create(&part).map_err(disk)?;
        let mut got = 0u64;
        http::download(url, file.size, |chunk| {
            out.write_all(chunk).map_err(|_| "запись на диск")?;
            got += u64::try_from(chunk.len()).unwrap_or(u64::MAX);
            let percent = got.saturating_mul(100) / file.size.max(1);
            self.set(
                Phase::Downloading,
                u8::try_from(percent).unwrap_or(100).min(100),
            );
            Ok(())
        })
        .map_err(|e| e.why().to_string())?;
        out.sync_all().map_err(disk)?;
        drop(out);
        if !is_ready(&part, file) {
            let _ = std::fs::remove_file(&part);
            return Err("файл не тот: размер или SHA-256 не совпали".into());
        }
        std::fs::rename(&part, path).map_err(disk)
    }
}

/// Файл уже скачан и цел: человек отказался в прошлый раз или давал разрешение.
fn is_ready(path: &Path, file: &File) -> bool {
    std::fs::File::open(path).is_ok_and(|opened| file.matches(opened))
}
