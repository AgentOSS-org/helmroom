use std::fs;
use std::path::Path;

use proptest::prelude::*;

use super::{ScopedDir, ScopedFsError};

/// A workspace next to a folder it must never reach.
struct Sandbox {
    _tmp: tempfile::TempDir,
    root: std::path::PathBuf,
    outside: std::path::PathBuf,
    dir: ScopedDir,
}

fn sandbox() -> Sandbox {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(root.join("notes")).expect("root");
    fs::create_dir_all(&outside).expect("outside");
    fs::write(root.join("notes/plan.md"), "inside").expect("inside file");
    fs::write(outside.join("secret.md"), "SECRET").expect("outside file");
    let dir = ScopedDir::open(&root).expect("open root");
    Sandbox {
        _tmp: tmp,
        root,
        outside,
        dir,
    }
}

fn read(dir: &ScopedDir, rel: &str) -> Result<String, ScopedFsError> {
    let bytes = dir
        .open_regular(rel)?
        .read_all()
        .map_err(ScopedFsError::Io)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn outside_is_untouched(sb: &Sandbox) {
    let names: Vec<_> = fs::read_dir(&sb.outside)
        .expect("ls outside")
        .map(|e| e.expect("entry").file_name())
        .collect();
    assert_eq!(names, ["secret.md"], "nothing may be created outside");
    assert_eq!(
        fs::read_to_string(sb.outside.join("secret.md")).expect("read secret"),
        "SECRET"
    );
}

#[test]
fn plain_paths_read_write_list_and_remove() {
    let sb = sandbox();
    assert_eq!(read(&sb.dir, "notes/plan.md").expect("read"), "inside");
    sb.dir.write("deep/er/file.txt", b"new").expect("write");
    assert_eq!(read(&sb.dir, "deep/er/file.txt").expect("read new"), "new");
    sb.dir.write("deep/er/file.txt", b"again").expect("rewrite");
    assert_eq!(read(&sb.dir, "deep/er/file.txt").expect("reread"), "again");

    sb.dir.create_dir_all("made/here").expect("mkdir");
    sb.dir.create_dir_all("made/here").expect("mkdir twice");
    let mut names: Vec<_> = sb
        .dir
        .list("")
        .expect("list root")
        .into_iter()
        .map(|e| (e.name, e.is_dir))
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            ("deep".to_string(), true),
            ("made".to_string(), true),
            ("notes".to_string(), true)
        ]
    );
    let files = sb.dir.list("notes").expect("list notes");
    assert_eq!(files.len(), 1);
    assert_eq!((files[0].name.as_str(), files[0].len), ("plan.md", 6));

    assert!(!sb.dir.is_missing("notes/plan.md").expect("exists"));
    assert!(sb.dir.is_missing("notes/gone.md").expect("missing"));
    assert!(sb.dir.is_missing("no/such/folder/x").expect("missing dir"));
    sb.dir.remove_file_strict("notes/plan.md").expect("remove");
    assert!(sb.dir.is_missing("notes/plan.md").expect("removed"));
    assert_eq!(
        sb.dir.real_path("deep/er/file.txt").expect("real path"),
        sb.dir.real_root().join("deep/er/file.txt")
    );
}

#[test]
fn paths_that_are_not_plain_relative_paths_are_refused_everywhere() {
    let sb = sandbox();
    let outside = sb.outside.join("secret.md");
    let absolute = outside.to_str().expect("utf8");
    for rel in [
        "",
        "/etc/passwd",
        absolute,
        "..",
        "../outside/secret.md",
        "notes/../../outside/secret.md",
        "notes/..",
        "notes//plan.md",
        "notes/",
        "C:\\Windows\\win.ini",
        "C:/Windows/win.ini",
        "c:secret.md",
        "a/C:",
        "a/foo:bar",
        "\\\\server\\share\\secret.md",
        "//server/share/secret.md",
        "\\\\?\\C:\\Windows\\win.ini",
        "notes\\plan.md",
        "notes/plan.md\0.png",
        "\0",
    ] {
        assert!(
            matches!(sb.dir.open_regular(rel), Err(ScopedFsError::InvalidPath)),
            "read {rel:?}"
        );
        assert!(
            matches!(
                sb.dir.open_regular_strict(rel),
                Err(ScopedFsError::InvalidPath)
            ),
            "strict read {rel:?}"
        );
        assert!(
            matches!(sb.dir.write(rel, b"x"), Err(ScopedFsError::InvalidPath)),
            "write {rel:?}"
        );
        assert!(
            matches!(
                sb.dir.write_strict(rel, b"x", false, None),
                Err(ScopedFsError::InvalidPath)
            ),
            "strict write {rel:?}"
        );
        assert!(
            matches!(sb.dir.create_dir_all(rel), Err(ScopedFsError::InvalidPath)),
            "mkdir {rel:?}"
        );
        assert!(
            matches!(
                sb.dir.remove_file_strict(rel),
                Err(ScopedFsError::InvalidPath)
            ),
            "remove {rel:?}"
        );
        assert!(
            matches!(sb.dir.real_path(rel), Err(ScopedFsError::InvalidPath)),
            "real path {rel:?}"
        );
        if !rel.is_empty() {
            assert!(
                matches!(sb.dir.list(rel), Err(ScopedFsError::InvalidPath)),
                "list {rel:?}"
            );
        }
    }
    outside_is_untouched(&sb);
}

#[test]
fn folders_and_missing_files_are_not_regular_files() {
    let sb = sandbox();
    assert!(matches!(
        sb.dir.open_regular("notes"),
        Err(ScopedFsError::NotRegular)
    ));
    assert!(matches!(
        sb.dir.open_regular("notes/absent.md"),
        Err(ScopedFsError::NotFound)
    ));
    assert!(matches!(
        sb.dir.open_regular("notes/plan.md/child"),
        Err(ScopedFsError::NotDirectory | ScopedFsError::NotFound)
    ));
    assert!(matches!(
        sb.dir.remove_file_strict("notes"),
        Err(ScopedFsError::NotRegular)
    ));
    assert!(matches!(
        sb.dir.write_strict("notes/plan.md", b"x", true, None),
        Err(ScopedFsError::AlreadyExists)
    ));
    assert_eq!(read(&sb.dir, "notes/plan.md").expect("kept"), "inside");
}

#[test]
fn a_folder_is_told_apart_from_a_file_and_from_nothing() {
    let sb = sandbox();
    assert!(sb.dir.is_dir("notes"));
    assert!(!sb.dir.is_dir("notes/plan.md"), "a file is not a folder");
    assert!(!sb.dir.is_dir("notes/absent"), "nothing is there");
    assert!(
        !sb.dir.is_dir("notes/plan.md/child"),
        "nothing lies below a file"
    );
    for rel in ["", "/", "..", "../outside", "notes/../../outside", "/etc"] {
        assert!(!sb.dir.is_dir(rel), "{rel:?} is not a plain relative path");
    }
    outside_is_untouched(&sb);
}

#[cfg(unix)]
mod links {
    use std::os::unix::fs::symlink;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn a_folder_link_out_of_the_directory_is_refused_for_every_operation() {
        let sb = sandbox();
        symlink(&sb.outside, sb.root.join("abs")).expect("absolute link");
        symlink("../outside", sb.root.join("rel")).expect("relative link");
        symlink("../../outside", sb.root.join("notes/up")).expect("nested link");

        for link in ["abs", "rel", "notes/up"] {
            let file = format!("{link}/secret.md");
            assert!(
                matches!(sb.dir.open_regular(&file), Err(ScopedFsError::Escape)),
                "read through {link}"
            );
            assert!(
                matches!(sb.dir.real_path(&file), Err(ScopedFsError::Escape)),
                "real path through {link}"
            );
            assert!(
                matches!(
                    sb.dir.write(&format!("{link}/new.md"), b"x"),
                    Err(ScopedFsError::Escape)
                ),
                "write through {link}"
            );
            assert!(
                matches!(sb.dir.write(&file, b"x"), Err(ScopedFsError::Escape)),
                "overwrite through {link}"
            );
            assert!(
                matches!(
                    sb.dir.create_dir_all(&format!("{link}/sub")),
                    Err(ScopedFsError::Escape)
                ),
                "mkdir through {link}"
            );
            assert!(
                matches!(sb.dir.create_dir_all(link), Err(ScopedFsError::Escape)),
                "mkdir over {link}"
            );
            assert!(
                matches!(sb.dir.list(link), Err(ScopedFsError::Escape)),
                "list {link}"
            );
            assert!(
                matches!(
                    sb.dir.open_regular_strict(&file),
                    Err(ScopedFsError::Symlink)
                ),
                "strict read through {link}"
            );
            assert!(
                matches!(
                    sb.dir
                        .write_strict(&format!("{link}/new.md"), b"x", false, None),
                    Err(ScopedFsError::Symlink)
                ),
                "strict write through {link}"
            );
            assert!(
                matches!(
                    sb.dir.remove_file_strict(&file),
                    Err(ScopedFsError::Symlink)
                ),
                "strict remove through {link}"
            );
            assert!(
                matches!(sb.dir.list_strict(link, false), Err(ScopedFsError::Symlink)),
                "strict list {link}"
            );
            assert!(
                matches!(
                    sb.dir.remove_dir_all_strict(link),
                    Err(ScopedFsError::Symlink)
                ),
                "strict remove folder {link}"
            );
            assert!(matches!(
                sb.dir.link_stays_inside(link),
                Err(ScopedFsError::Escape)
            ));
            // why: saying "a folder" here would tell what a link out of the directory leads to
            assert!(!sb.dir.is_dir(link), "is_dir {link}");
            assert!(
                !sb.dir.is_dir(&format!("{link}/sub")),
                "is_dir through {link}"
            );
        }
        outside_is_untouched(&sb);
    }

    #[test]
    fn a_file_link_out_of_the_directory_is_never_read_or_written() {
        let sb = sandbox();
        symlink(sb.outside.join("secret.md"), sb.root.join("abs.md")).expect("absolute");
        symlink("../outside/secret.md", sb.root.join("rel.md")).expect("relative");
        symlink(sb.outside.join("new.md"), sb.root.join("dangling-abs.md")).expect("dangling");
        symlink("../outside/new.md", sb.root.join("dangling-rel.md")).expect("dangling");

        for link in ["abs.md", "rel.md", "dangling-abs.md", "dangling-rel.md"] {
            assert!(
                matches!(sb.dir.open_regular(link), Err(ScopedFsError::Symlink)),
                "read {link}"
            );
            assert!(
                matches!(
                    sb.dir.open_regular_strict(link),
                    Err(ScopedFsError::Symlink)
                ),
                "strict read {link}"
            );
            assert!(
                matches!(sb.dir.write(link, b"x"), Err(ScopedFsError::Escape)),
                "write {link}"
            );
            assert!(
                matches!(
                    sb.dir.write_strict(link, b"x", false, None),
                    Err(ScopedFsError::Symlink)
                ),
                "strict write {link}"
            );
            assert!(
                matches!(
                    sb.dir.write_strict(link, b"x", true, None),
                    Err(ScopedFsError::Symlink | ScopedFsError::AlreadyExists)
                ),
                "exclusive write {link}"
            );
            assert!(
                matches!(sb.dir.remove_file_strict(link), Err(ScopedFsError::Symlink)),
                "strict remove {link}"
            );
            assert!(!sb.dir.is_missing(link).expect("a link exists"));
        }
        assert!(sb.dir.list("").expect("list").iter().all(|e| e.is_dir));
        outside_is_untouched(&sb);
    }

    #[test]
    fn links_that_stay_inside_keep_working_for_the_lenient_operations() {
        let sb = sandbox();
        symlink("notes", sb.root.join("rel")).expect("relative link");
        symlink(sb.root.join("notes"), sb.root.join("abs")).expect("absolute link");
        symlink(sb.root.join("abs"), sb.root.join("abs2")).expect("absolute chain");
        symlink(sb.root.join("abs2/nested"), sb.root.join("to-nested")).expect("abs to missing");

        for link in ["rel", "abs", "abs2"] {
            let file = format!("{link}/plan.md");
            assert_eq!(read(&sb.dir, &file).expect("read"), "inside", "{link}");
            assert_eq!(
                sb.dir.real_path(&file).expect("real path"),
                sb.dir.real_root().join("notes/plan.md"),
                "{link}"
            );
            sb.dir
                .write(&format!("{link}/from-{link}.md"), b"ok")
                .expect("write through an inside link");
            assert!(sb.root.join(format!("notes/from-{link}.md")).is_file());
            sb.dir
                .create_dir_all(&format!("{link}/sub-{link}"))
                .expect("mkdir through an inside link");
            assert!(sb.root.join(format!("notes/sub-{link}")).is_dir());
            sb.dir.create_dir_all(link).expect("the link is a folder");
            assert!(!sb.dir.list(link).expect("list").is_empty());
            assert!(sb.dir.link_stays_inside(link).expect("inside"));
            assert!(sb.dir.is_dir(link), "{link} leads to a folder inside");
            // why: the strict operations take no link at all, wherever it leads
            assert!(matches!(
                sb.dir.open_regular_strict(&file),
                Err(ScopedFsError::Symlink)
            ));
        }
        sb.dir
            .write("to-nested/deep.md", b"ok")
            .expect("an absolute link to a folder that does not exist yet");
        assert!(sb.root.join("notes/nested/deep.md").is_file());
        outside_is_untouched(&sb);
    }

    #[test]
    fn absolute_links_using_a_symlinked_root_alias_stay_usable() {
        // why: simulates macOS `/var` -> `/private/var`, where the caller's root path is a symlink alias of `canonicalize(root)`
        let tmp = tempfile::tempdir().expect("tempdir");
        let real_parent = tmp.path().join("private");
        let real_root = real_parent.join("workspace");
        let alias_parent = tmp.path().join("alias");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(real_root.join("notes")).expect("notes");
        fs::create_dir_all(&outside).expect("outside");
        fs::write(real_root.join("notes/plan.md"), "inside").expect("plan");
        fs::write(outside.join("secret.md"), "secret").expect("secret");
        symlink(&real_parent, &alias_parent).expect("alias parent");

        let aliased_root = alias_parent.join("workspace");
        symlink(aliased_root.join("notes"), real_root.join("via-alias")).expect("alias link");
        symlink(&outside, real_root.join("escape")).expect("escape link");

        let dir = ScopedDir::open(&aliased_root).expect("open via alias");
        assert_eq!(read(&dir, "via-alias/plan.md").expect("read"), "inside");
        dir.write("via-alias/out.md", b"ok").expect("write");
        assert_eq!(
            fs::read_to_string(real_root.join("notes/out.md")).expect("written"),
            "ok"
        );
        assert!(matches!(
            read(&dir, "escape/secret.md"),
            Err(ScopedFsError::Escape)
        ));
    }

    #[test]
    fn absolute_links_cannot_be_chained_or_dotted_out_of_the_directory() {
        let sb = sandbox();
        let dotted = sb.dir.real_root().join("notes/../../outside");
        symlink(&dotted, sb.root.join("dotted")).expect("dotted link");
        symlink(sb.root.join("loop-b"), sb.root.join("loop-a")).expect("loop");
        symlink(sb.root.join("loop-a"), sb.root.join("loop-b")).expect("loop");
        symlink(sb.root.join("hop"), sb.root.join("first")).expect("first");
        symlink(&sb.outside, sb.root.join("hop")).expect("hop out");

        for link in ["dotted", "loop-a", "first"] {
            assert!(
                read(&sb.dir, &format!("{link}/secret.md")).is_err(),
                "read through {link}"
            );
            assert!(
                sb.dir.write(&format!("{link}/new.md"), b"x").is_err(),
                "write through {link}"
            );
            assert!(
                sb.dir.create_dir_all(&format!("{link}/sub")).is_err(),
                "mkdir through {link}"
            );
        }
        outside_is_untouched(&sb);
    }

    #[test]
    fn a_named_pipe_is_refused_without_waiting_for_a_writer() {
        let sb = sandbox();
        let fifo = sb.root.join("pipe");
        let status = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !status.is_ok_and(|s| s.success()) {
            return;
        }
        assert!(matches!(
            sb.dir.open_regular("pipe"),
            Err(ScopedFsError::NotRegular)
        ));
        assert!(matches!(
            sb.dir.open_regular_strict("pipe"),
            Err(ScopedFsError::NotRegular)
        ));
    }

    #[test]
    fn strict_writes_set_the_mode_and_create_folders_without_following_links() {
        use std::os::unix::fs::PermissionsExt;
        let sb = sandbox();
        sb.dir
            .write_strict("tools/run.sh", b"#!/bin/sh\n", false, Some(0o755))
            .expect("write");
        let mode = fs::metadata(sb.root.join("tools/run.sh"))
            .expect("meta")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
        assert!(
            sb.dir
                .open_regular_strict("tools/run.sh")
                .expect("open")
                .executable
        );

        fs::remove_dir(sb.root.join("notes").join("..").join("tools")).ok();
        symlink(&sb.outside, sb.root.join("linked")).expect("link");
        assert!(matches!(
            sb.dir
                .write_strict("linked/deep/file.md", b"x", false, None),
            Err(ScopedFsError::Symlink)
        ));
        outside_is_untouched(&sb);
    }

    #[test]
    fn removing_a_folder_never_follows_a_link_out_of_the_directory() {
        let sb = sandbox();
        fs::create_dir_all(sb.root.join("skill/scripts")).expect("skill");
        fs::write(sb.root.join("skill/scripts/run.sh"), "x").expect("script");
        symlink(&sb.outside, sb.root.join("skill/escape")).expect("link inside the folder");
        sb.dir.remove_dir_all_strict("skill").expect("remove");
        assert!(!sb.root.join("skill").exists());
        outside_is_untouched(&sb);
    }

    /// Swaps a folder for a link to the outside while files below it are opened.
    // why: the path-based check this replaces read the outside file in most runs of this race
    #[test]
    fn swapping_a_folder_for_a_link_mid_open_never_reaches_outside() {
        let sb = sandbox();
        fs::create_dir_all(sb.root.join("real")).expect("real");
        fs::write(sb.root.join("real/secret.md"), "inside").expect("inside twin");
        symlink(&sb.outside, sb.root.join("evil")).expect("evil link");
        fs::rename(sb.root.join("real"), sb.root.join("swap")).expect("start as the real folder");

        let stop = Arc::new(AtomicBool::new(false));
        let swapper = {
            let stop = Arc::clone(&stop);
            let root = sb.root.clone();
            std::thread::spawn(move || {
                let mut swaps = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let _ = fs::rename(root.join("swap"), root.join("real"));
                    let _ = fs::rename(root.join("evil"), root.join("swap"));
                    let _ = fs::rename(root.join("swap"), root.join("evil"));
                    let _ = fs::rename(root.join("real"), root.join("swap"));
                    swaps += 1;
                }
                swaps
            })
        };

        let mut inside_reads = 0u32;
        let mut refused = 0u32;
        for _ in 0..4_000 {
            match read(&sb.dir, "swap/secret.md") {
                Ok(text) => {
                    assert_eq!(text, "inside", "the open followed the swapped-in link");
                    inside_reads += 1;
                }
                Err(_) => refused += 1,
            }
            let _ = sb.dir.write("swap/written.md", b"probe");
            assert!(
                !sb.outside.join("written.md").exists(),
                "a write followed the swapped-in link"
            );
        }
        stop.store(true, Ordering::Relaxed);
        let swaps = swapper.join().expect("swapper");
        assert!(swaps > 0 && inside_reads + refused == 4_000);
        // why: the swapper may have stopped with the link in place
        let _ = fs::remove_file(sb.root.join("swap"));
        outside_is_untouched(&sb);
    }
}

fn rel_path_strategy() -> impl Strategy<Value = String> {
    let part = prop_oneof![
        4 => "[a-z]{1,6}",
        2 => Just("..".to_string()),
        1 => Just(".".to_string()),
        1 => Just(String::new()),
        2 => Just("out".to_string()),
        2 => Just("back".to_string()),
        1 => Just("notes".to_string()),
        1 => Just("secret.md".to_string()),
        1 => "[A-Z]:",
        1 => "\\\\{1,2}[a-z]{1,4}",
        1 => "[a-z]{0,3}\0[a-z]{0,3}",
    ];
    (
        prop_oneof![3 => Just(""), 1 => Just("/"), 1 => Just("//"), 1 => Just("\\\\")],
        prop::collection::vec(part, 1..6),
    )
        .prop_map(|(prefix, parts)| format!("{prefix}{}", parts.join("/")))
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 192,
        failure_persistence: Some(Box::new(proptest::test_runner::FileFailurePersistence::WithSource("regressions"))),
        ..ProptestConfig::default()
    })]

    /// Whatever the path, nothing outside the directory is read, created or changed.
    #[test]
    fn no_path_reads_or_writes_outside_the_directory(rel in rel_path_strategy(), marker in "[a-z]{8}") {
        let sb = sandbox();
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(&sb.outside, sb.root.join("out"));
            let _ = std::os::unix::fs::symlink("../outside", sb.root.join("notes/out"));
            let _ = std::os::unix::fs::symlink(sb.root.join("notes"), sb.root.join("back"));
        }
        let _ = sb.dir.write(&rel, marker.as_bytes());
        let _ = sb.dir.write_strict(&rel, marker.as_bytes(), false, None);
        let _ = sb.dir.create_dir_all(&rel);
        let _ = sb.dir.remove_file_strict(&rel);
        let _ = sb.dir.list(&rel);
        for text in [read(&sb.dir, &rel), sb.dir.open_regular_strict(&rel).and_then(|f| {
            f.read_all().map(|b| String::from_utf8_lossy(&b).into_owned()).map_err(ScopedFsError::Io)
        })].into_iter().flatten() {
            prop_assert_ne!(text, "SECRET");
        }
        if let Ok(real) = sb.dir.real_path(&rel) {
            prop_assert!(real.starts_with(sb.dir.real_root()), "{} left the root", real.display());
        }
        prop_assert_eq!(fs::read_to_string(sb.outside.join("secret.md")).expect("secret"), "SECRET");
        prop_assert_eq!(fs::read_dir(&sb.outside).expect("ls").count(), 1);
        prop_assert!(!contains_marker_outside(sb._tmp.path(), &sb.root, &marker));
    }
}

/// Looks for the marker in any file of the temp folder that is not below the workspace.
fn contains_marker_outside(tmp: &Path, root: &Path, marker: &str) -> bool {
    let mut stack = vec![tmp.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path == root {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() && fs::read_to_string(&path).is_ok_and(|t| t.contains(marker))
            {
                return true;
            }
        }
    }
    false
}
