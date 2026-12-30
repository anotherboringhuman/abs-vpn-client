//! Оболочка Tauri: команды для интерфейса, ссылки `absvpn://`, хранение ключа и подписки,
//! подключение, трей и запуск вместе с Windows.

mod http;
mod i18n;
mod latency;
mod log;
mod notices;
mod report;
mod route;
mod subscription;
#[cfg(desktop)]
mod tray;
mod update;
mod vpn;

use std::sync::{Arc, Mutex};

use abs_core::AppConfig;
use latency::Prober;
use notices::Notices;
use subscription::{KeyErrorCode, Subscription, View};
use tauri::{AppHandle, Emitter, Listener, Manager, Wry};
use tauri_plugin_clipboard_manager::ClipboardExt;
use tauri_plugin_deep_link::DeepLinkExt;
use update::Updates;
use vpn::{Command, SettingsPatch, Vpn};

type Sub = Arc<Subscription<Wry>>;

/// Событие для интерфейса: пришла ссылка `absvpn://` с ключом.
const LINK_EVENT: &str = "abs://key-link";

/// Ключ из ссылки, пришедшей до того, как интерфейс успел подписаться на событие.
#[derive(Default)]
struct PendingLink(Mutex<Option<String>>);

/// Окно на передний план. На телефоне система сама открывает приложение по ссылке.
pub(crate) fn show_window(app: &AppHandle) {
    #[cfg(desktop)]
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    #[cfg(mobile)]
    let _ = app;
}

/// Ссылка `absvpn://…` → ключ для поля ввода. Домен и формат проверит `submit_key`.
fn handle_link(app: &AppHandle, url: &str) {
    if abs_core::key::from_deep_link(url).is_none() {
        return;
    }
    // Не на месте: ради незнакомого домена приложение может пойти в сеть.
    let (app, url) = (app.clone(), url.to_string());
    std::thread::spawn(move || open_link(&app, &url));
}

fn open_link(app: &AppHandle, url: &str) {
    let Some(sub) = app.try_state::<Sub>() else {
        return;
    };
    let Ok(key) = sub.parse_key(url) else {
        log::write("пришла ссылка absvpn://, но в ней не ключ ABS VPN");
        return;
    };
    log::write("пришла ссылка absvpn:// с ключом");
    show_window(app);
    let text = key.expose().clone();
    if let Some(pending) = app.try_state::<PendingLink>()
        && let Ok(mut slot) = pending.0.lock()
    {
        *slot = Some(text.clone());
    }
    let _ = app.emit(LINK_EVENT, text);
}

/// Чёткий значок в заголовке и на панели задач при масштабе экрана `scale`.
#[cfg(windows)]
fn set_window_icon(window: &tauri::Window, scale: f64) {
    if let Ok(hwnd) = window.hwnd() {
        tauri_plugin_abs_vpn::icon::set(hwnd.0 as isize, scale);
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
}

/// Снимок ключа и подписки. Первый вызов ждёт чтения сохранённых файлов.
#[tauri::command]
async fn subscription_state(sub: tauri::State<'_, Sub>) -> Result<View, String> {
    let sub = Arc::clone(&sub);
    blocking(move || {
        sub.ensure_loaded();
        sub.view()
    })
    .await
}

/// Проверить и сохранить ключ. `null` — принят, иначе код ошибки для экрана «Ключ».
#[tauri::command]
async fn submit_key(
    sub: tauri::State<'_, Sub>,
    prober: tauri::State<'_, Arc<Prober>>,
    key: String,
) -> Result<Option<KeyErrorCode>, String> {
    let (sub, prober) = (Arc::clone(&sub), Arc::clone(&prober));
    blocking(move || {
        let error = sub.submit(&key).err();
        if error.is_none() {
            prober.reset();
        }
        error
    })
    .await
}

/// Задержка серверов по id.
#[tauri::command]
fn latency_state(prober: tauri::State<'_, Arc<Prober>>) -> latency::View {
    prober.view()
}

/// Проверить задержку. `visible` — строки на экране, они первые; `force` — попросил человек.
/// Результат приходит событиями.
#[tauri::command]
async fn latency_check(
    prober: tauri::State<'_, Arc<Prober>>,
    visible: Vec<String>,
    force: bool,
) -> Result<(), String> {
    let prober = Arc::clone(&prober);
    blocking(move || prober.check(visible, force)).await
}

#[tauri::command]
async fn refresh_subscription(sub: tauri::State<'_, Sub>) -> Result<(), String> {
    let sub = Arc::clone(&sub);
    // Не ждём: интерфейс увидит refreshing в снимке и новый список по событию.
    std::thread::spawn(move || sub.refresh());
    Ok(())
}

/// Скопировать ключ в буфер. Сам ключ в интерфейс не отдаётся.
#[tauri::command]
async fn copy_key(app: AppHandle, sub: tauri::State<'_, Sub>) -> Result<bool, String> {
    let sub = Arc::clone(&sub);
    let Some(key) = blocking(move || {
        sub.ensure_loaded();
        sub.key()
    })
    .await?
    else {
        return Ok(false);
    };
    Ok(app.clipboard().write_text(key.expose().clone()).is_ok())
}

/// Скопировать отчёт для поддержки. Интерфейсу текст не отдаётся: показывать его негде.
#[tauri::command]
async fn copy_report(
    app: AppHandle,
    sub: tauri::State<'_, Sub>,
    prober: tauri::State<'_, Arc<Prober>>,
    vpn: tauri::State<'_, Arc<Vpn>>,
) -> Result<bool, String> {
    let (sub, prober, vpn) = (Arc::clone(&sub), Arc::clone(&prober), Arc::clone(&vpn));
    let handle = app.clone();
    let text = blocking(move || {
        sub.ensure_loaded();
        report::text(&handle, &sub, &prober, &vpn)
    })
    .await?;
    Ok(text.is_some_and(|text| app.clipboard().write_text(text).is_ok()))
}

/// Ключ из ссылки `absvpn://`, если она пришла до запуска интерфейса. Отдаётся один раз.
#[tauri::command]
fn take_key_link(pending: tauri::State<'_, PendingLink>) -> Option<String> {
    pending.0.lock().ok().and_then(|mut slot| slot.take())
}

/// Снимок подключения, выбранного сервера и настроек.
#[tauri::command]
async fn vpn_state(
    sub: tauri::State<'_, Sub>,
    vpn: tauri::State<'_, Arc<Vpn>>,
) -> Result<vpn::View, String> {
    let (sub, vpn) = (Arc::clone(&sub), Arc::clone(&vpn));
    blocking(move || {
        sub.ensure_loaded();
        vpn.view()
    })
    .await
}

// Команды ниже не ждут результата: интерфейс увидит его в снимке по событию.

#[tauri::command]
fn vpn_connect(vpn: tauri::State<'_, Arc<Vpn>>) {
    vpn.send(Command::Connect);
}

#[tauri::command]
fn vpn_disconnect(vpn: tauri::State<'_, Arc<Vpn>>) {
    vpn.send(Command::Disconnect);
}

/// Выбрать сервер; `null` — «Лучшая локация».
#[tauri::command]
fn vpn_select(vpn: tauri::State<'_, Arc<Vpn>>, id: Option<String>) {
    vpn.send(Command::Select(id));
}

#[tauri::command]
fn vpn_update_settings(vpn: tauri::State<'_, Arc<Vpn>>, patch: SettingsPatch) {
    vpn.send(Command::Update(patch));
}

/// Приложения для экрана «Приложения»; `null` — список не прочитался.
#[tauri::command]
async fn apps_list(
    vpn: tauri::State<'_, Arc<Vpn>>,
) -> Result<Option<Vec<tauri_plugin_abs_vpn::InstalledApp>>, String> {
    let vpn = Arc::clone(&vpn);
    blocking(move || vpn.installed_apps()).await
}

/// Windows: добавить приложение, которого нет в списке: окно «Открыть».
#[tauri::command]
async fn apps_pick(
    window: tauri::WebviewWindow,
    vpn: tauri::State<'_, Arc<Vpn>>,
) -> Result<tauri_plugin_abs_vpn::Picked, String> {
    #[cfg(windows)]
    let owner = window.hwnd().map_or(0, |hwnd| hwnd.0 as isize);
    #[cfg(not(windows))]
    let owner = {
        let _ = window;
        0
    };
    let vpn = Arc::clone(&vpn);
    blocking(move || vpn.pick_app(owner)).await
}

/// Значки приложений: id → картинка `data:`.
#[tauri::command]
async fn apps_icons(
    vpn: tauri::State<'_, Arc<Vpn>>,
    ids: Vec<String>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    let vpn = Arc::clone(&vpn);
    blocking(move || vpn.app_icons(&ids)).await
}

/// Свой сайт на экране «Сайты»: домен из того, что ввёл человек, хоть из ссылки целиком.
/// `null` — это не похоже на адрес сайта.
#[tauri::command]
fn site_domain(input: &str) -> Option<String> {
    abs_core::sites::domain_of(input)
}

/// Android: дать разрешение на VPN и подключиться.
#[tauri::command]
fn vpn_grant(vpn: tauri::State<'_, Arc<Vpn>>) {
    vpn.send(Command::Grant);
}

/// Сеть просит войти на своей странице: приостановить VPN и открыть её.
#[tauri::command]
fn vpn_sign_in(vpn: tauri::State<'_, Arc<Vpn>>) {
    vpn.send(Command::SignIn);
}

/// «Отключить блокировку». Android: открыть настройку, которая её держит.
#[tauri::command]
fn vpn_release_block(vpn: tauri::State<'_, Arc<Vpn>>) {
    vpn.send(Command::ReleaseBlock);
}

/// Android: разрешить приложению работать в фоне (снять ограничение батареи).
#[tauri::command]
fn vpn_allow_background(vpn: tauri::State<'_, Arc<Vpn>>) {
    vpn.send(Command::AllowBackground);
}

/// Android: поставить виджет на рабочий стол (`button` или `status`). `false` — рабочий стол
/// не умеет ставить их по просьбе приложения.
#[tauri::command]
async fn widget_add(vpn: tauri::State<'_, Arc<Vpn>>, kind: String) -> Result<bool, String> {
    let vpn = Arc::clone(&vpn);
    blocking(move || vpn.pin_widget(&kind)).await
}

/// Новая версия приложения; `null` — обновляться не на что.
#[tauri::command]
fn update_state(updates: tauri::State<'_, Arc<Updates>>) -> Option<update::View> {
    updates.view()
}

/// Скачать новую версию и запустить установку. Ход приходит событиями.
#[tauri::command]
fn update_install(updates: tauri::State<'_, Arc<Updates>>) {
    updates.install();
}

/// Скрытая панель разработчика: куда пойдёт сайт по правилам из подписки.
#[tauri::command]
async fn dev_route(
    app: AppHandle,
    sub: tauri::State<'_, Sub>,
    prober: tauri::State<'_, Arc<Prober>>,
    host: String,
    server: Option<String>,
) -> Result<route::RouteView, route::RouteError> {
    let (sub, prober) = (Arc::clone(&sub), Arc::clone(&prober));
    blocking(move || {
        let config = AppConfig::bundled().map_err(|_| route::RouteError::Failed)?;
        route::check(&app, &sub, &prober, &config, &host, server.as_deref())
    })
    .await
    .unwrap_or(Err(route::RouteError::Failed))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let config = match AppConfig::bundled() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ABS VPN: {e}");
            std::process::exit(1);
        }
    };

    #[cfg_attr(mobile, allow(unused_mut))]
    let mut builder = tauri::Builder::default();
    // Второй запуск (в том числе по ссылке absvpn://) отдаёт ссылку уже открытому окну.
    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
            // Приложение уже открыто, а Windows запускает его вместе с системой: окно не нужно.
            if !argv.iter().any(|arg| arg == tauri_plugin_abs_vpn::HIDDEN) {
                show_window(app);
            }
        }));
    }

    let result = builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_abs_vpn::init())
        .manage(PendingLink::default());
    // Крестик прячет окно в трей: VPN и приложение продолжают работать.
    #[cfg(desktop)]
    let result = result
        .plugin(tauri_plugin_notification::init())
        .on_window_event(|window, event| {
            #[cfg(windows)]
            if let tauri::WindowEvent::ScaleFactorChanged { scale_factor, .. } = event {
                set_window_icon(window, *scale_factor);
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
                let app = window.app_handle();
                if let Some(vpn) = app.try_state::<Arc<Vpn>>() {
                    tray::hint(app, &vpn);
                }
            }
        });
    let result = result
        .setup(move |app| {
            let handle = app.handle().clone();
            log::init(app.path().app_log_dir()?);
            log::write(&format!("ABS VPN {} запущен", app.package_info().version));

            let data = app.path().app_data_dir()?;
            let notices = Arc::new(Notices::new(config.clone(), data.clone()));
            let sub = Subscription::new(
                handle.clone(),
                config.clone(),
                Arc::clone(&notices),
                data.clone(),
            );
            app.manage(Arc::clone(&sub));
            sub.start();
            app.manage(Prober::new(handle.clone(), Arc::clone(&sub), &config));

            let vpn = Vpn::new(handle.clone(), Arc::clone(&sub), config.clone(), data);
            app.manage(Arc::clone(&vpn));
            #[cfg(desktop)]
            {
                let tray = tray::create(&handle, &vpn)?;
                app.manage(tray);
                let on_change = handle.clone();
                vpn.on_change(move || {
                    if let (Some(tray), Some(vpn)) = (
                        on_change.try_state::<tray::Tray>(),
                        on_change.try_state::<Arc<Vpn>>(),
                    ) {
                        tray.refresh(&vpn.summary());
                    }
                });
            }
            if std::env::args().any(|arg| arg == tauri_plugin_abs_vpn::RESUME) {
                vpn.resume();
            }
            vpn.start();
            // Подписка загрузилась или обновилась: свежие серверы нужны плитке и виджетам, а службе
            // Windows — своим локациям.
            {
                let vpn = Arc::clone(&vpn);
                handle.listen(subscription::EVENT, move |_| vpn.send(Command::Stage));
            }

            let cache = app.path().app_cache_dir()?;
            let updates = Updates::new(handle.clone(), notices, Arc::clone(&vpn), &cache);
            updates.start();
            app.manage(updates);

            #[cfg(windows)]
            if let Some(window) = handle.get_webview_window("main") {
                let window = window.as_ref().window();
                set_window_icon(&window, window.scale_factor().unwrap_or(1.0));
            }

            // Окно создаётся спрятанным. Вместе с Windows приложение запускается сразу в трей,
            // но без ключа ему нечего делать в фоне: показываем экран «Ключ».
            #[cfg(desktop)]
            if std::env::args().any(|arg| arg == tauri_plugin_abs_vpn::HIDDEN) {
                let app = handle.clone();
                std::thread::spawn(move || {
                    let sub = Arc::clone(&app.state::<Sub>());
                    sub.ensure_loaded();
                    if sub.key().is_none() {
                        show_window(&app);
                    }
                });
            } else {
                show_window(&handle);
            }

            // Схему absvpn:// регистрирует установщик. При `npm run app` сами не регистрируем:
            // запись в реестре пережила бы запуск и перехватывала ссылки у установленного приложения.
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                for url in urls {
                    handle_link(&handle, url.as_str());
                }
            }
            let on_link = handle.clone();
            app.deep_link().on_open_url(move |event| {
                for url in event.urls() {
                    handle_link(&on_link, url.as_str());
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            subscription_state,
            submit_key,
            refresh_subscription,
            copy_key,
            copy_report,
            take_key_link,
            latency_state,
            latency_check,
            vpn_state,
            vpn_connect,
            vpn_disconnect,
            vpn_select,
            vpn_update_settings,
            apps_list,
            apps_icons,
            apps_pick,
            site_domain,
            vpn_grant,
            vpn_sign_in,
            vpn_release_block,
            vpn_allow_background,
            widget_add,
            update_state,
            update_install,
            dev_route
        ])
        .run(tauri::generate_context!());
    if let Err(e) = result {
        eprintln!("ABS VPN: приложение не запустилось: {e}");
        std::process::exit(1);
    }
}
