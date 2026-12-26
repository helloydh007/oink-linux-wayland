//! Linux product shell.
//!
//! The macOS and Windows shells own native trays, menus and panel windows.
//! Wayland has none of those contracts, so this shell is deliberately small:
//! one main window (plus about/panel windows), the authenticated backend IPC
//! proxy, and desktop integration through `xdg-open`.
//!
//! The UI spawns the same executable with `--backend`; `main.rs` turns that
//! into the headless service process. That keeps the AppImage a single binary.

use std::{
    path::{Path, PathBuf},
    process::Child,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use oink_agent::{
    api::{
        AgentApi, ApiError, ApiEvent, FileTransferPhase, FileTransferStatus, Reply, Request,
    },
    remote::RemoteApi,
};
use serde_json::Value;
use tauri::{
    AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindowBuilder,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

use crate::boot::BootInfo;

const EVENT: &str = "agent-event";
const TRAY_ID: &str = "oink";
/// A main window hidden this long releases its page; the next show reloads it.
const RELEASE_AFTER: Duration = Duration::from_secs(120);
const RELEASE_CHECK: Duration = Duration::from_secs(30);
const RELEASED_PAGE: &str = "about:blank";

struct BackendState {
    api: Option<Arc<dyn AgentApi>>,
    remote: RemoteApi,
    boot: BootInfo,
    ready: AtomicBool,
    starting: AtomicBool,
    tray: Mutex<Option<TrayIcon>>,
    deferred: Mutex<Deferred>,
    page: Mutex<Page>,
    _ui_lock: Option<oink_agent::instance::InstanceLock>,
}

/// What the tray knows about an incoming file selection that is over the
/// direct-paste limit and so waits for the user.
#[derive(Default)]
struct Deferred {
    offer: Option<Offer>,
    /// The offer the user received from the tray; its outcome is announced.
    accepted: Option<String>,
}

#[derive(Clone)]
struct Offer {
    id: String,
    files: usize,
    total: u64,
}

/// The main window's page: loaded, or released while the window is hidden.
enum Page {
    Live { hidden_at: Option<Instant> },
    Released(String),
}

pub fn run() {
    oink_agent::logs::init_ui();
    tracing::info!(pid = std::process::id(), "Linux UI process starting");
    let data_dir = oink_foundation::paths::data_dir();
    let ui_lock = match oink_agent::instance::acquire_ui(&data_dir) {
        Ok(lock) => Some(lock),
        Err(error) => {
            if error
                .downcast_ref::<oink_agent::instance::AlreadyRunning>()
                .is_some()
            {
                let api = RemoteApi::new(data_dir.clone());
                let _ = api.show_window();
            } else {
                tracing::error!(%error, "UI single-instance lock failed");
            }
            return;
        }
    };

    let ready = ensure_backend(&data_dir);
    let remote = RemoteApi::new(data_dir.clone());
    let api: Arc<dyn AgentApi> = Arc::new(remote.clone());
    let boot = BootInfo::new(ready);

    let result = tauri::Builder::default()
        .manage(BackendState {
            api: Some(api),
            remote,
            boot,
            ready: AtomicBool::new(ready),
            starting: AtomicBool::new(false),
            tray: Mutex::new(None),
            deferred: Mutex::new(Deferred::default()),
            page: Mutex::new(Page::Live { hidden_at: None }),
            _ui_lock: ui_lock,
        })
        .invoke_handler(tauri::generate_handler![
            boot_info,
            startup_status,
            startup_retry,
            startup_details,
            startup_open_logs,
            startup_open_services,
            frontend_error,
            frontend_notice,
            api_call,
            shell_open,
            shell_close,
            shell_ready,
            shell_titlebar_center,
            shell_start_title_drag,
            shell_resize_panel,
            shell_show_panel,
            shell_quit,
            shell_open_url,
            read_attribution,
            open_cache_folder,
            open_diagnostics_folder,
            shell_set_status_icon,
            shell_set_log_level,
            shell_set_language,
            shell_alignment_haptic,
            shell_sponsor_list,
            live_views,
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let remote = app.state::<BackendState>().remote.clone();
            if let Some(api) = app.state::<BackendState>().api.clone() {
                api.subscribe(Arc::new(move |event| {
                    // The single-instance path asks the running backend to show
                    // its window; the shell owns that window, not the WebView.
                    if matches!(event, ApiEvent::ShowWindow) {
                        reveal_main(&handle);
                    }
                    if let ApiEvent::FileTransfer(transfer) = &event {
                        file_transfer(&handle, transfer.as_ref());
                    }
                    if let Err(error) = handle.emit(EVENT, event) {
                        tracing::debug!(%error, "could not forward backend event");
                    }
                }));
            }
            // Registering a sink is not enough: the IPC event stream only
            // delivers while one thread follows it. macOS/Windows do this in
            // service.rs; without it the WebView never receives layout,
            // device-card or clipboard pushes and only sees stale API reads.
            let (connected_tx, connected_rx) = std::sync::mpsc::channel();
            let follow_handle = app.handle().clone();
            let follow_remote = remote.clone();
            std::thread::Builder::new()
                .name("oink-events".into())
                .spawn(move || {
                    let data_dir = follow_remote.data_dir().to_path_buf();
                    loop {
                        let handle = follow_handle.clone();
                        let tx = connected_tx.clone();
                        let data_dir = data_dir.clone();
                        let end = follow_remote.follow_events(move |_| {
                            if let Ok(client) = oink_agent::ipc::Client::connect(&data_dir) {
                                let _ = client.ui_ready();
                            }
                            let _ = tx.send(());
                            tracing::info!("backend event stream attached");
                            // A late first connection (or a reload after an
                            // earlier missed window) starts from live state.
                            for window in handle.webview_windows().values() {
                                if let Err(error) = window.eval("window.location.reload()") {
                                    tracing::warn!(%error, label = window.label(), "view reload after subscribe failed");
                                }
                            }
                        });
                        match end {
                            // A lagging subscription is replaced; events in
                            // between were lost, so subscribe and reload again.
                            oink_agent::remote::EventsEnd::Lagged => {
                                std::thread::sleep(Duration::from_millis(250));
                                continue;
                            }
                            // A different build owns the endpoint, or the backend
                            // is intentionally stopping: do not reconnect.
                            oink_agent::remote::EventsEnd::BuildMismatch
                            | oink_agent::remote::EventsEnd::Stopping
                            | oink_agent::remote::EventsEnd::Cancelled => break,
                            // The backend may still be assembling. Retry until it
                            // accepts the subscription (macOS waits via its broker;
                            // the Linux shell starts the backend itself).
                            oink_agent::remote::EventsEnd::Lost(_) => {
                                std::thread::sleep(Duration::from_millis(250));
                            }
                        }
                    }
                })?;
            // Let the subscription attach before the WebView starts its initial
            // reads, so changes during load are already queued as events.
            let _ = connected_rx.recv_timeout(Duration::from_secs(5));
            open_view(&app.handle().clone(), "main")?;
            std::thread::Builder::new()
                .name("oink-page".into())
                .spawn({
                    let handle = app.handle().clone();
                    move || {
                        loop {
                            std::thread::sleep(RELEASE_CHECK);
                            release_hidden_page(&handle);
                        }
                    }
                })?;
            match install_tray(app) {
                Ok(tray) => {
                    *app.state::<BackendState>()
                        .tray
                        .lock()
                        .unwrap_or_else(|error| error.into_inner()) = Some(tray);
                }
                // A missing libayatana-appindicator or a desktop without a
                // StatusNotifier host leaves the app usable without a tray.
                Err(error) => tracing::warn!(%error, "system tray unavailable"),
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let has_tray = window
                    .app_handle()
                    .state::<BackendState>()
                    .tray
                    .lock()
                    .map(|tray| tray.is_some())
                    .unwrap_or(false);
                if has_tray {
                    // Closing the window keeps sharing alive in the tray; the
                    // tray menu is the explicit Quit path.
                    api.prevent_close();
                    hide_main(window.app_handle());
                } else {
                    let remote = window.app_handle().state::<BackendState>().remote.clone();
                    std::thread::spawn(move || {
                        let _ = remote.request_stop();
                    });
                }
            }
        })
        .run(tauri::generate_context!());
    if let Err(error) = result {
        tracing::error!(%error, "Linux UI failed");
        eprintln!("Oink UI failed: {error}");
    }
}

/// Starts `this --backend` when no service is listening, then waits for IPC.
fn ensure_backend(data_dir: &Path) -> bool {
    if oink_agent::instance::is_running(data_dir) == Some(true) && wait_ipc(data_dir, Duration::from_millis(300)) {
        return true;
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let mut command = std::process::Command::new(exe);
    command.arg("--backend");
    if let Some(home) = std::env::var_os("OINK_HOME") {
        command.env("OINK_HOME", home);
    }
    match oink_agent::backend::launch::spawn_detached(&mut command) {
        Ok(child) => {
            tracing::info!(pid = child.id(), "spawned Linux backend");
            reap(child);
        }
        Err(error) => {
            tracing::error!(%error, "could not spawn Linux backend");
            return false;
        }
    }
    wait_ipc(data_dir, Duration::from_secs(10))
}

/// Waits for a child this process spawned and then forgot, so it does not
/// linger as a zombie. Detached helpers keep their own session; they are
/// still ours to reap.
fn reap(mut child: Child) {
    let _ = std::thread::Builder::new()
        .name("oink-reap".into())
        .spawn(move || {
            let _ = child.wait();
        });
}

fn wait_ipc(data_dir: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if oink_agent::ipc::Client::connect(data_dir).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn open_view(app: &AppHandle, view: &str) -> tauri::Result<()> {
    let (label, width, height) = match view {
        "about" => ("about", 760.0, 620.0),
        "panel" => ("panel", 400.0, 640.0),
        _ => ("main", 1100.0, 760.0),
    };
    if let Some(window) = app.get_webview_window(label) {
        if label == "main" {
            reveal_main(app);
        } else {
            let _ = window.show();
            let _ = window.set_focus();
        }
        return Ok(());
    }
    let url = format!("index.html?view={view}");
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App(url.into()))
        .title("Oink")
        .inner_size(width, height)
        .min_inner_size(640.0, 480.0)
        .visible(true);
    builder.build()?;
    if label == "main" {
        // A window built after its predecessor was destroyed loads fresh.
        if let Some(state) = app.try_state::<BackendState>() {
            *state
                .page
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Page::Live { hidden_at: None };
        }
    }
    Ok(())
}

/// Shows the main window, reloading its page first if it was released.
fn reveal_main(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        if let Err(error) = open_view(app, "main") {
            tracing::warn!(%error, "could not open the main window");
        }
        return;
    };
    let released = match app.try_state::<BackendState>() {
        Some(state) => {
            let mut page = state.page.lock().unwrap_or_else(|error| error.into_inner());
            match std::mem::replace(&mut *page, Page::Live { hidden_at: None }) {
                Page::Released(url) => Some(url),
                Page::Live { .. } => None,
            }
        }
        None => None,
    };
    if let Some(url) = released {
        match serde_json::to_string(&url) {
            Ok(literal) => match window.eval(format!("location.replace({literal})")) {
                // Loading continues while the window shows.
                Ok(()) => tracing::info!(%url, "reloading the released main page"),
                Err(error) => tracing::warn!(%error, "could not restore the main page"),
            },
            Err(error) => tracing::warn!(%error, "could not quote the main page address"),
        }
    }
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
}

/// Hides to the tray and starts the page's release timer.
fn hide_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    if let Some(state) = app.try_state::<BackendState>() {
        *state.page.lock().unwrap_or_else(|error| error.into_inner()) =
            Page::Live { hidden_at: Some(Instant::now()) };
    }
}

/// Releases the hidden main window's page after a quiet period. A page that
/// nobody looks at keeps its DOM, scripts and caches resident, which was the
/// largest share of this process while the window sat in the tray.
fn release_hidden_page(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let Some(state) = app.try_state::<BackendState>() else {
        return;
    };
    let lock = || state.page.lock().unwrap_or_else(|error| error.into_inner());
    let started = match &*lock() {
        Page::Live { hidden_at: Some(at) } if at.elapsed() >= RELEASE_AFTER => *at,
        _ => return,
    };
    // Window getters wait for the main thread, which takes this lock when
    // the window is shown: never hold it across a getter or `eval`.
    if window.is_visible().unwrap_or(true) {
        if let Page::Live { hidden_at } = &mut *lock()
            && *hidden_at == Some(started)
        {
            *hidden_at = None;
        }
        return;
    }
    let Ok(url) = window.url() else {
        return;
    };
    if url.as_str() == RELEASED_PAGE {
        return;
    }
    {
        let mut page = lock();
        // A show request may have raced the getters above.
        match &*page {
            Page::Live { hidden_at: Some(at) } if *at == started => {}
            _ => return,
        }
        // Marked released before navigating: a show request that races this
        // thread restores the page, and both navigations run in dispatch order.
        *page = Page::Released(url.to_string());
    }
    // `replace` keeps the old page out of the back-forward cache.
    match window.eval(format!("location.replace({RELEASED_PAGE:?})")) {
        Ok(()) => tracing::info!(%url, "released the hidden main page"),
        Err(error) => {
            tracing::debug!(%error, "could not release the hidden main page");
            let mut page = lock();
            if matches!(&*page, Page::Released(restore) if restore == url.as_str()) {
                *page = Page::Live { hidden_at: None };
            }
        }
    }
}

/// StatusNotifierItem tray through libayatana-appindicator. Left click opens
/// the menu on most Linux hosts; the menu's first item shows the window.
fn install_tray(app: &tauri::App) -> tauri::Result<TrayIcon> {
    let menu = tray_menu(app.handle(), None)?;
    let icon = app
        .default_window_icon()
        .cloned()
        .unwrap_or_else(|| {
            tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))
                .expect("embedded tray icon decodes")
        });
    let tray = TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("Oink")
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => reveal_main(app),
            "receive" => decide(app, Request::FetchClipboardFiles),
            "ignore" => decide(app, Request::CancelClipboardFiles),
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                reveal_main(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(tray)
}

/// Showing the window and quitting are always there; while a selection waits,
/// receiving or ignoring it sits between them.
fn tray_menu<M: Manager<tauri::Wry>>(manager: &M, offer: Option<&Offer>) -> tauri::Result<Menu<tauri::Wry>> {
    let show = MenuItem::with_id(manager, "show", "显示 Oink", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(manager, "quit", "退出 Oink", true, None::<&str>)?;
    match offer {
        Some(offer) => {
            let receive = MenuItem::with_id(
                manager,
                "receive",
                format!("接收文件：{} 个，{}", offer.files, size_label(offer.total)),
                true,
                None::<&str>,
            )?;
            let ignore = MenuItem::with_id(manager, "ignore", "忽略这次文件", true, None::<&str>)?;
            Menu::with_items(manager, &[&show, &receive, &ignore, &quit_item])
        }
        None => Menu::with_items(manager, &[&show, &quit_item]),
    }
}

/// Replaces the tray menu for the current offer. Every menu call blocks on the
/// main thread, so the state lock is released before any of them.
fn set_tray_menu(app: &AppHandle) {
    let state = app.state::<BackendState>();
    let (tray, offer) = {
        let tray = state
            .tray
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let offer = state
            .deferred
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .offer
            .clone();
        (tray, offer)
    };
    let Some(tray) = tray else {
        return;
    };
    match tray_menu(app, offer.as_ref()) {
        Ok(menu) => {
            if let Err(error) = tray.set_menu(Some(menu)) {
                tracing::warn!(%error, "could not update the tray menu");
            }
        }
        Err(error) => tracing::warn!(%error, "could not build the tray menu"),
    }
}

/// Keeps the tray and the desktop informed about the incoming selection. One
/// over the direct-paste limit is not downloaded; it waits in the tray until
/// the user receives or ignores it, or another clipboard content replaces it.
fn file_transfer(app: &AppHandle, transfer: Option<&FileTransferStatus>) {
    let state = app.state::<BackendState>();
    let mut deferred = state
        .deferred
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut notice = None;
    let rebuild;
    match transfer.filter(|status| status.phase == FileTransferPhase::Waiting) {
        Some(status) => {
            let fresh = deferred
                .offer
                .as_ref()
                .is_none_or(|offer| offer.id != status.id);
            deferred.offer = Some(Offer {
                id: status.id.clone(),
                files: status.files,
                total: status.total,
            });
            rebuild = true;
            if fresh {
                tracing::info!(
                    id = %status.id,
                    files = status.files,
                    bytes = status.total,
                    "file selection waits for the user"
                );
                notice = Some((
                    format!("{} 发来 {} 个文件", status.from_name, status.files),
                    format!(
                        "共 {}，超过直接粘贴上限，尚未下载。点托盘图标选“接收文件”，或等新的剪贴板内容替换它。",
                        size_label(status.total)
                    ),
                ));
            }
        }
        None => {
            rebuild = deferred.offer.take().is_some();
            if let Some(status) = transfer {
                if deferred.accepted.as_deref() == Some(status.id.as_str()) {
                    deferred.accepted = None;
                    notice = match status.phase {
                        FileTransferPhase::Ready => Some((
                            "文件已就绪，可以直接粘贴".to_owned(),
                            format!(
                                "来自 {} 的 {} 个文件，{}",
                                status.from_name,
                                status.files,
                                size_label(status.total)
                            ),
                        )),
                        FileTransferPhase::Failed => Some((
                            "文件接收失败".to_owned(),
                            status
                                .message
                                .clone()
                                .filter(|message| !message.is_empty())
                                .unwrap_or_else(|| "原因见诊断日志".to_owned()),
                        )),
                        _ => None,
                    };
                }
            }
        }
    }
    drop(deferred);
    if rebuild {
        let handle = app.clone();
        if let Err(error) = app.run_on_main_thread(move || set_tray_menu(&handle)) {
            tracing::debug!(%error, "could not schedule the tray menu");
        }
    }
    if let Some((summary, body)) = notice {
        notify(summary, body);
    }
}

/// Answers a waiting selection from the tray. The request is a blocking IPC
/// round trip, so it leaves the main thread at once.
fn decide(app: &AppHandle, request: Request) {
    let state = app.state::<BackendState>();
    let Some(api) = state.api.clone() else {
        return;
    };
    if matches!(request, Request::FetchClipboardFiles) {
        if let Ok(mut deferred) = state.deferred.lock() {
            deferred.accepted = deferred.offer.as_ref().map(|offer| offer.id.clone());
        }
    }
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = oink_agent::api::dispatch(api.as_ref(), request) {
            tracing::warn!(%error, "tray file decision failed");
        }
    });
}

/// One desktop notification through the session bus, off the calling thread.
fn notify(summary: String, body: String) {
    tauri::async_runtime::spawn(async move {
        if let Err(error) = notify_dbus(&summary, &body).await {
            tracing::debug!(%error, summary = %summary, "desktop notification unavailable");
        }
    });
}

async fn notify_dbus(summary: &str, body: &str) -> zbus::Result<()> {
    let connection = zbus::Connection::session().await?;
    let notifications = zbus::Proxy::new(
        &connection,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await?;
    let actions: Vec<&str> = Vec::new();
    let hints: std::collections::HashMap<&str, zbus::Variant<'static>> = std::collections::HashMap::new();
    // A fresh notification each time (replaces_id 0), at the desktop's own
    // expiry (timeout −1).
    let _: u32 = notifications
        .call("Notify", &("Oink", 0u32, "Oink", summary, body, actions, hints, -1i32))
        .await?;
    Ok(())
}

fn size_label(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    if bytes >= 1024 * MB {
        format!("{:.1} GB", bytes as f64 / (1024.0 * MB as f64))
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

#[tauri::command]
fn boot_info(state: State<'_, BackendState>) -> BootInfo {
    state.boot.clone()
}

#[tauri::command]
async fn startup_status(state: State<'_, BackendState>) -> Result<String, ()> {
    if state.ready.load(Ordering::Acquire) {
        Ok("ready".into())
    } else {
        Ok("stopped".into())
    }
}

#[tauri::command]
async fn startup_retry(state: State<'_, BackendState>) -> Result<(), ()> {
    if state.starting.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    let data_dir = oink_foundation::paths::data_dir();
    let ready = ensure_backend(&data_dir);
    state.ready.store(ready, Ordering::Release);
    state.starting.store(false, Ordering::Release);
    Ok(())
}

#[tauri::command]
fn startup_details() -> String {
    let data_dir = oink_foundation::paths::data_dir();
    format!(
        "data: {}\nlogs: {}\nbackend: {}",
        data_dir.display(),
        oink_foundation::paths::log_dir().display(),
        match oink_agent::instance::is_running(&data_dir) {
            Some(true) => "running",
            Some(false) => "stopped",
            None => "unknown",
        }
    )
}

#[tauri::command]
async fn startup_open_logs() -> Result<(), String> {
    open_folder(oink_foundation::paths::log_dir())
}

#[tauri::command]
fn startup_open_services() -> Result<(), String> {
    Ok(())
}

#[tauri::command]
fn frontend_error(message: String) {
    tracing::warn!(%message, "frontend script error");
}

#[tauri::command]
fn frontend_notice(code: String) {
    tracing::info!(%code, "frontend notice");
}

#[tauri::command]
async fn api_call(
    _window: tauri::WebviewWindow,
    state: State<'_, BackendState>,
    request: Value,
) -> Result<Reply, ApiError> {
    let request: Request = serde_json::from_value(request).map_err(|error| ApiError::InvalidState {
        message: format!("invalid backend request: {error}"),
    })?;
    if !state.ready.load(Ordering::Acquire) {
        return Err(ApiError::Unavailable {
            message: "后台服务尚未启动".into(),
        });
    }
    let api = state.api.clone().ok_or_else(|| ApiError::Unavailable {
        message: "后台服务不可用".into(),
    })?;
    tauri::async_runtime::spawn_blocking(move || oink_agent::api::dispatch(api.as_ref(), request))
        .await
        .map_err(|error| ApiError::Unavailable {
            message: error.to_string(),
        })?
}

#[tauri::command]
async fn shell_open(app: AppHandle, view: String) -> Result<(), String> {
    if view == "quit" {
        quit(&app);
        return Ok(());
    }
    open_view(&app, &view).map_err(|error| error.to_string())
}

#[tauri::command]
fn shell_close(app: AppHandle, window: tauri::WebviewWindow) {
    if window.label() == "main" {
        let has_tray = app
            .state::<BackendState>()
            .tray
            .lock()
            .map(|tray| tray.is_some())
            .unwrap_or(false);
        if has_tray {
            hide_main(&app);
        } else {
            quit(&app);
        }
    } else {
        let _ = window.close();
    }
}

#[tauri::command]
fn shell_ready() {}

#[tauri::command]
fn shell_titlebar_center() -> Option<f64> {
    None
}

#[tauri::command]
fn shell_start_title_drag(window: tauri::WebviewWindow) -> Result<(), String> {
    window.start_dragging().map_err(|error| error.to_string())
}

#[tauri::command]
fn shell_resize_panel(window: tauri::WebviewWindow, width: f64, height: f64) -> Result<(), String> {
    window
        .set_size(tauri::LogicalSize::new(width, height))
        .map_err(|error| error.to_string())
}

#[tauri::command]
fn shell_show_panel(app: AppHandle) -> Result<(), String> {
    open_view(&app, "panel").map_err(|error| error.to_string())
}

#[tauri::command]
fn shell_quit(app: AppHandle) -> Result<(), String> {
    quit(&app);
    Ok(())
}

fn quit(app: &AppHandle) {
    let remote = app.state::<BackendState>().remote.clone();
    std::thread::spawn(move || {
        let _ = remote.request_stop();
    });
    app.exit(0);
}

#[tauri::command]
fn shell_open_url(url: String) -> Result<(), String> {
    let parsed = tauri::Url::parse(&url).map_err(|_| "invalid URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("invalid URL".into());
    }
    spawn_open(parsed.as_str())
}

#[tauri::command]
fn read_attribution(app: AppHandle, path: String) -> Result<String, String> {
    let allowed = matches!(
        path.as_str(),
        "third-party-licenses.json" | "THIRD_PARTY_LICENSES.md" | "NOTICE" | "LICENSE" | "LICENSE-ADDITIONAL-TERMS.md"
    ) || (path.starts_with("licenses/texts/") && path.ends_with(".txt"));
    if !allowed || Path::new(&path).components().any(|part| !matches!(part, std::path::Component::Normal(_))) {
        return Err("invalid attribution path".into());
    }
    let root = app
        .path()
        .resource_dir()
        .map_err(|error| error.to_string())?;
    std::fs::read_to_string(root.join(path)).map_err(|error| error.to_string())
}

#[tauri::command]
fn open_cache_folder() -> Result<(), String> {
    open_folder(oink_foundation::paths::cache_dir())
}

#[tauri::command]
fn open_diagnostics_folder() -> Result<(), String> {
    open_folder(oink_foundation::paths::log_dir())
}

#[tauri::command]
fn shell_set_status_icon(state: State<'_, BackendState>, visible: bool) -> Result<(), String> {
    if let Some(tray) = state
        .tray
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .as_ref()
    {
        tray.set_visible(visible).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn shell_set_log_level(_level: String) -> Result<(), String> {
    Ok(())
}

#[tauri::command]
fn shell_set_language(_language: String) {}

#[tauri::command]
fn shell_alignment_haptic() {}

#[tauri::command]
fn shell_sponsor_list() -> Option<Vec<Value>> {
    None
}

#[tauri::command]
fn live_views(_window: tauri::WebviewWindow, _views: Value) {}

fn open_folder(path: PathBuf) -> Result<(), String> {
    spawn_open(&path.to_string_lossy())
}

fn spawn_open(target: &str) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(target)
        .spawn()
        .map(|child| reap(child))
        .map_err(|error| error.to_string())
}
