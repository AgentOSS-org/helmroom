use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut items: Vec<_> = entries.filter_map(Result::ok).collect();
    items.sort_by_key(std::fs::DirEntry::file_name);
    for entry in items {
        let p = entry.path();
        if p.is_dir() {
            collect_files(root, &p, out);
        } else if p.is_file()
            && let Ok(rel) = p.strip_prefix(root)
        {
            let key = rel.to_string_lossy().replace('\\', "/");
            out.push((key, p));
        }
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let dist_dir = manifest_dir.join("../../web/dist");
    println!("cargo:rerun-if-changed={}", dist_dir.display());
    println!(
        "cargo:rerun-if-changed={}",
        dist_dir.join("index.html").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        dist_dir.join("assets").display()
    );

    let mut files = Vec::new();
    if dist_dir.is_dir() {
        collect_files(&dist_dir, &dist_dir, &mut files);
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let mut code = String::from("pub static EMBEDDED_WEB_ASSETS: &[(&str, &[u8])] = &[\n");
    for (rel, full) in &files {
        println!("cargo:rerun-if-changed={}", full.display());
        let abs = full.canonicalize().unwrap_or_else(|_| full.clone());
        code.push_str(&format!(
            "    ({rel:?}, include_bytes!({:?})),\n",
            abs.display().to_string()
        ));
    }
    code.push_str("];\n");
    let _ = fs::write(out_dir.join("embedded_web.rs"), code);
}
