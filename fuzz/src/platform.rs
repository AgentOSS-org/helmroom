use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use helmroom_core::platform::{
    LaunchTarget, executable_names, expand_home_from, find_executable_at, find_executable_in_dir,
    home_dir_from, resolve_launch_target,
};

use crate::Input;

const SHIM_NAMES: [&str; 6] = [
    "tool.cmd", "tool.CMD", "tool.bat", "tool.Bat", "tool.sh", "tool",
];

/// Folders like the ones npm and pnpm fill on Windows: one with a `node.exe` beside the shims, one without.
struct Sandbox {
    with_node: PathBuf,
    without_node: PathBuf,
}

fn sandbox() -> &'static Sandbox {
    static SANDBOX: OnceLock<Sandbox> = OnceLock::new();
    SANDBOX.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("helmroom-fuzz-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let folders = ["with-node", "without-node"].map(|name| root.join(name));
        for folder in &folders {
            let bin = folder.join("node_modules").join("pkg").join("bin");
            fs::create_dir_all(&bin).unwrap_or_else(|e| panic!("{}: {e}", bin.display()));
            let files = [
                folder.join("native.exe"),
                bin.join("cli.js"),
                bin.join("cli.mjs"),
                bin.join("cli.cjs"),
                bin.join("notes.txt"),
            ];
            for file in files {
                fs::write(&file, "made up").unwrap_or_else(|e| panic!("{}: {e}", file.display()));
            }
        }
        let node = folders[0].join("node.exe");
        fs::write(&node, "made up").unwrap_or_else(|e| panic!("{}: {e}", node.display()));
        let [with_node, without_node] = folders;
        Sandbox {
            with_node,
            without_node,
        }
    })
}

fn extension(path: &Path) -> String {
    let extension = path.extension().and_then(|e| e.to_str());
    extension.unwrap_or_default().to_ascii_lowercase()
}

fn check_names(binary: &str) {
    assert_eq!(executable_names(binary, false), [binary]);
    let on_windows = executable_names(binary, true);
    let lower = binary.to_ascii_lowercase();
    if [".exe", ".cmd", ".bat", ".com"]
        .iter()
        .any(|e| lower.ends_with(e))
    {
        assert_eq!(on_windows, [binary]);
    } else {
        // why: the name without an extension is npm's sh script, which Windows cannot start
        let expected = [".exe", ".cmd", ".bat"].map(|e| format!("{binary}{e}"));
        assert_eq!(on_windows, expected);
    }
}

fn check_home(raw: &str, home: &str) {
    assert_eq!(expand_home_from(raw, None), PathBuf::from(raw.trim()));
    let home = Path::new(home);
    let expanded = expand_home_from(raw, Some(home));
    let trimmed = raw.trim();
    let expected = match trimmed.strip_prefix("~/") {
        _ if trimmed == "~" => home.to_path_buf(),
        Some(rest) => home.join(rest),
        None => PathBuf::from(trimmed),
    };
    if cfg!(not(windows)) {
        assert_eq!(expanded, expected);
    }
    let both = home_dir_from(
        Some(OsString::from(raw)),
        Some(OsString::from("C:\\Users\\dev")),
    );
    let only_profile = home_dir_from(None, Some(OsString::from(raw)));
    assert!(both.is_some());
    assert_eq!(only_profile.is_some(), !raw.is_empty());
    assert_eq!(home_dir_from(Some(OsString::new()), None), None);
}

fn check_lookup(folder: &Path, binary: &str) {
    // why: a name with a zero byte or a path in it must end in "not found", never in a panic
    if let Some(found) = find_executable_in_dir(folder, binary) {
        assert!(found.is_file(), "{} is no file", found.display());
    }
    if let Some(found) = find_executable_at(&folder.join(binary)) {
        assert!(found.is_file(), "{} is no file", found.display());
    }
}

fn check_shim(folder: &Path, has_node: bool, name: &str, script: &[u8], path_has_node: bool) {
    let shim = folder.join(name);
    fs::write(&shim, script).unwrap_or_else(|e| panic!("{}: {e}", shim.display()));
    let node_on_path = folder.join("somewhere").join("node.exe");
    let found = resolve_launch_target(&shim, || path_has_node.then(|| node_on_path.clone()));
    let unchanged = LaunchTarget {
        program: shim.clone(),
        prefix_args: Vec::new(),
    };
    if found == unchanged {
        return;
    }
    assert!(
        matches!(extension(&shim).as_str(), "cmd" | "bat"),
        "{name} is no shim"
    );
    assert!(
        script.len() <= 16 * 1024,
        "a script of {} bytes was read",
        script.len()
    );
    assert!(
        std::str::from_utf8(script).is_ok(),
        "a script that is no text was read"
    );
    let Some((target, flags)) = found.prefix_args.split_last() else {
        assert_eq!(extension(&found.program), "exe");
        assert!(
            found.program.is_file(),
            "{} is no file",
            found.program.display()
        );
        return;
    };
    let target = Path::new(target);
    assert!(target.is_file(), "{} is no file", target.display());
    assert!(matches!(extension(target).as_str(), "js" | "cjs" | "mjs"));
    for flag in flags {
        let flag = flag.to_str().unwrap_or_default();
        assert!(flag.starts_with("--"), "{flag} is no option of node");
    }
    if has_node {
        assert_eq!(found.program, folder.join("node.exe"));
    } else {
        assert!(path_has_node, "node was started and there is none");
        assert_eq!(found.program, node_on_path);
    }
}

pub fn platform_shim(data: &[u8]) {
    let mut input = Input::new(data);
    let plan = input.byte();
    let binary = input.text(40);
    let home = input.text(24);
    check_names(&binary);
    check_home(&binary, &home);

    let sandbox = sandbox();
    let has_node = plan & 1 == 0;
    let folder = if has_node {
        &sandbox.with_node
    } else {
        &sandbox.without_node
    };
    check_lookup(folder, &binary);
    let name = SHIM_NAMES[usize::from(plan / 4) % SHIM_NAMES.len()];
    check_shim(
        folder,
        has_node,
        name,
        input.take(usize::MAX),
        plan & 2 == 0,
    );
}
