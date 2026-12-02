// 发布构建在 Windows 上不弹控制台窗口。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    oink_agent::telemetry::fatal_boundary(run)
}

fn run() -> std::process::ExitCode {
    if let Err(error) = oink_foundation::process::initialize_priority() {
        eprintln!("Oink process priority initialization failed: {error}");
        return std::process::ExitCode::FAILURE;
    }
    #[cfg(windows)]
    if let Some(code) = oink_agent::dispatch_raw_clip_guard() {
        return code;
    }
    #[cfg(windows)]
    if let Some(code) = oink_agent::paste_file::dispatch_shell_args() {
        return code;
    }
    // Backend/maintenance roles finish before any interactive shell is created.
    if let Some(code) = oink_ui::service::dispatch_args() {
        return code;
    }
    #[cfg(windows)]
    if let Err(error) = oink_ui::service::require_normal_user_ui() {
        eprintln!("{error}");
        return std::process::ExitCode::FAILURE;
    }
    #[cfg(windows)]
    if let Some(code) = oink_ui::installer_finish::dispatch_args() {
        return code;
    }
    if let Some(code) = oink_autostart::handle_autostart_arg() {
        return code;
    }
    // Linux has no launch agent: the UI re-executes itself as the headless
    // backend instead of shipping a second entry point in the AppImage.
    #[cfg(not(any(target_os = "macos", windows)))]
    if std::env::args().any(|arg| arg == "--backend") {
        oink_agent::logs::init_service();
        return std::process::ExitCode::from(oink_agent::backend::run(oink_agent::backend::Launch::User));
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        oink_ui::run();
        std::process::ExitCode::SUCCESS
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        oink_ui::run();
        std::process::ExitCode::SUCCESS
    }
}
