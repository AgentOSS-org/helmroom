#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::path::PathBuf;

fn ensure_frontend_dist() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let dist_dir = manifest_dir.join("../../web/dist");
    let index_html = dist_dir.join("index.html");
    if env::var("PROFILE").as_deref() == Ok("release") {
        assert!(
            index_html.is_file(),
            "Release builds of helmroom-desktop require compiled frontend assets at {} (run `cd web && npm run build` first).",
            index_html.display()
        );
        return;
    }
    if !dist_dir.exists() {
        // why: tauri::generate_context! embeds frontendDist when devUrl is absent; create an empty ignored directory so debug cargo check/test passes on fresh checkouts without web/dist
        let _ = fs::create_dir_all(&dist_dir);
    }
}

fn ensure_dev_sidecar_stubs() {
    if env::var("PROFILE").as_deref() == Ok("release") {
        return;
    }
    let Ok(target) = env::var("TARGET") else {
        return;
    };
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let bin_dir = manifest_dir.join("binaries");
    let _ = fs::create_dir_all(&bin_dir);
    let ext = if target.contains("windows") {
        ".exe"
    } else {
        ""
    };
    for name in ["helmroomd", "helmroom"] {
        let dest = bin_dir.join(format!("{name}-{target}{ext}"));
        if !dest.exists() {
            // why: tauri_build validates externalBin resource paths during dev cargo check/test even before sidecar staging
            let _ = fs::write(&dest, b"");
        }
    }
}

fn main() {
    ensure_frontend_dist();
    ensure_dev_sidecar_stubs();
    tauri_build::build();
}
