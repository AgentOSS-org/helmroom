#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

fn main() {
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none()
        && let Ok(exe) = std::env::current_exe()
    {
        use std::os::unix::process::CommandExt;
        // why: WebKitGTK aborts with EGL_NOT_INITIALIZED on NVIDIA and GBM-restricted Linux setups unless DMABUF is disabled before GTK initializes
        let _ = std::process::Command::new(exe)
            .args(std::env::args_os().skip(1))
            .env("WEBKIT_DISABLE_DMABUF_RENDERER", "1")
            .exec();
    }

    helmroom_desktop_lib::run();
}
