//! Shared workspace, attachment and skill file calls must never read, write, list or delete outside their folder.

use std::fs;
use std::path::PathBuf;

use helmroom_core::auth::Principal;
use helmroom_core::error::ErrorCode;
use helmroom_core::provider::ProviderPlan;
use helmroom_core::skills::CreateSkillRequest;
use helmroom_core::types::{Mission, WorkspaceId};
use helmroom_store::CaptainStore;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "top-secret outside the workspace";

/// Paths that are not plain relative paths. They are refused the same way on every operating system.
const NOT_PLAIN_PATHS: [&str; 12] = [
    "../outside/secret.md",
    "docs/../../outside/secret.md",
    "/etc/passwd",
    "C:\\Windows\\win.ini",
    "C:/Windows/win.ini",
    "c:secret.md",
    "\\\\server\\share\\secret.md",
    "//server/share/secret.md",
    "\\\\?\\C:\\secret.md",
    "docs\\secret.md",
    "docs/secret\0.md",
    "docs//secret.md",
];

struct Fixture {
    _tmp: tempfile::TempDir,
    store: CaptainStore,
    op: Principal,
    mission: Mission,
    shared: PathBuf,
    outside: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let tmp = tempfile::tempdir()?;
        let store = CaptainStore::open(tmp.path().join("data").join("helmroom.db"))?;
        let op = Principal::operator(WorkspaceId::default_workspace(), "operator");
        let mission =
            store.create_mission(&op, "Nova", "Ship", "", "main", ProviderPlan::Claude)?;
        let shared = store.shared_workspace_dir(&mission.id);
        fs::create_dir_all(shared.join("docs"))?;
        fs::write(shared.join("docs/plan.md"), "the plan")?;
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside)?;
        fs::write(outside.join("secret.md"), SECRET)?;
        Ok(Self {
            _tmp: tmp,
            store,
            op,
            mission,
            shared,
            outside,
        })
    }

    /// Fails when anything outside the workspace was created, changed or removed.
    fn outside_is_untouched(&self) -> TestResult {
        assert_eq!(fs::read_to_string(self.outside.join("secret.md"))?, SECRET);
        let names: Vec<String> = fs::read_dir(&self.outside)?
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        assert_eq!(
            names,
            vec!["secret.md".to_string()],
            "outside folder gained or lost files"
        );
        Ok(())
    }

    /// Runs every shared-file read against one path and fails if any of them returns the outside file.
    fn no_read_leaks(&self, path: &str) {
        let (store, op, mid) = (&self.store, &self.op, &self.mission.id);
        if let Ok(file) = store.read_shared_file(op, mid, path) {
            assert!(
                !file.content.contains(SECRET),
                "read_shared_file leaked through {path:?}"
            );
        }
        if let Ok((bytes, _)) = store.read_shared_file_bytes(op, mid, path) {
            assert!(
                !String::from_utf8_lossy(&bytes).contains(SECRET),
                "read_shared_file_bytes leaked through {path:?}"
            );
        }
        if let Ok(chunk) = store.read_shared_file_range(op, mid, path, None) {
            assert!(
                !String::from_utf8_lossy(&chunk.bytes).contains(SECRET),
                "read_shared_file_range leaked through {path:?}"
            );
        }
    }

    /// Runs every shared-file write against one path. All of them must be refused.
    fn no_write_lands(&self, path: &str) {
        let (store, op, mid) = (&self.store, &self.op, &self.mission.id);
        assert!(
            store
                .write_shared_file(op, mid, path, "overwritten")
                .is_err(),
            "write_shared_file accepted {path:?}"
        );
        assert!(
            store.create_shared_folder(op, mid, path).is_err(),
            "create_shared_folder accepted {path:?}"
        );
    }
}

#[test]
fn paths_that_are_not_plain_relative_paths_are_refused_by_every_file_call() -> TestResult {
    let fx = Fixture::new()?;
    for path in NOT_PLAIN_PATHS {
        let (store, op, mid) = (&fx.store, &fx.op, &fx.mission.id);
        assert!(
            store.read_shared_file(op, mid, path).is_err(),
            "read accepted {path:?}"
        );
        assert!(
            store.read_shared_file_bytes(op, mid, path).is_err(),
            "raw read accepted {path:?}"
        );
        assert!(
            store.read_shared_file_range(op, mid, path, None).is_err(),
            "range read accepted {path:?}"
        );
        // why: folder browsing treats a leading slash as the workspace root, so that one path names a folder inside it
        if let Ok((files, folders)) = store.list_shared_dir_entries(op, mid, path) {
            assert!(
                files.is_empty() && folders.is_empty(),
                "list showed entries for {path:?}"
            );
        }
        fx.no_write_lands(path);
        assert!(
            store
                .send_chat_message_with_attachments(
                    op,
                    mid,
                    None,
                    None,
                    None,
                    "see file",
                    &[path.to_string()]
                )
                .is_err(),
            "attachment accepted {path:?}"
        );
    }
    fx.outside_is_untouched()?;
    assert_eq!(
        fs::read_to_string(fx.shared.join("docs/plan.md"))?,
        "the plan"
    );
    Ok(())
}

#[test]
fn reading_a_folder_says_it_is_a_folder_and_only_a_missing_path_says_not_found() -> TestResult {
    let fx = Fixture::new()?;
    fs::create_dir_all(fx.shared.join("docs/empty"))?;
    let (store, op, mid) = (&fx.store, &fx.op, &fx.mission.id);

    for (asked, folder) in [
        ("docs", "docs"),
        ("docs/empty", "docs/empty"),
        ("./docs", "docs"),
    ] {
        let expected = (
            ErrorCode::InvalidInput,
            format!("'{folder}' is a folder in the shared workspace, not a file."),
        );
        let err = store
            .read_shared_file(op, mid, asked)
            .expect_err("a folder has no content");
        assert_eq!((err.code, err.message), expected, "read of {asked:?}");
        assert!(!err.hint.is_empty());
        let err = store
            .read_shared_file_bytes(op, mid, asked)
            .expect_err("a folder has no bytes");
        assert_eq!((err.code, err.message), expected, "raw read of {asked:?}");
        let err = store
            .read_shared_file_range(op, mid, asked, None)
            .expect_err("a folder has no byte range");
        assert_eq!((err.code, err.message), expected, "range read of {asked:?}");
    }

    for missing in ["absent", "docs/absent.md", "docs/plan.md/child"] {
        let expected = (
            ErrorCode::NotFound,
            format!("Shared file '{missing}' not found."),
        );
        let err = store
            .read_shared_file(op, mid, missing)
            .expect_err("nothing is there");
        assert_eq!((err.code, err.message), expected, "read of {missing:?}");
        let err = store
            .read_shared_file_bytes(op, mid, missing)
            .expect_err("nothing is there");
        assert_eq!((err.code, err.message), expected, "raw read of {missing:?}");
    }

    assert_eq!(
        store.read_shared_file(op, mid, "docs/plan.md")?.content,
        "the plan"
    );
    // why: the console reveals a clicked folder by finding it among its parent's folders
    let (files, folders) = store.list_shared_dir_entries(op, mid, "docs")?;
    assert_eq!(folders, ["docs/empty"]);
    assert_eq!(
        files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        ["docs/plan.md"]
    );
    fx.outside_is_untouched()
}

#[test]
fn skill_files_refuse_paths_that_are_not_plain_relative_paths() -> TestResult {
    let fx = Fixture::new()?;
    let skill = fx.store.create_skill(
        &fx.op,
        &CreateSkillRequest {
            slug: Some("deploy".to_string()),
            name: Some("Deploy".to_string()),
            description: Some("Deploys".to_string()),
            skill_md: Some("# Deploy\n".to_string()),
            default_global: false,
            files: Vec::new(),
        },
    )?;
    for path in NOT_PLAIN_PATHS {
        assert!(
            fx.store.read_skill_file(&fx.op, &skill.slug, path).is_err(),
            "read accepted {path:?}"
        );
        assert!(
            fx.store
                .write_skill_file(&fx.op, &skill.slug, path, "x", None)
                .is_err(),
            "write accepted {path:?}"
        );
        assert!(
            fx.store
                .delete_skill_file(&fx.op, &skill.slug, path)
                .is_err(),
            "delete accepted {path:?}"
        );
    }
    fx.outside_is_untouched()?;
    assert!(
        fx.store
            .read_skill_file(&fx.op, &skill.slug, "SKILL.md")
            .is_ok()
    );
    Ok(())
}

#[cfg(unix)]
mod links {
    use std::os::unix::fs::symlink;
    use std::path::Path;

    use super::*;

    fn link(target: &Path, at: &Path) -> std::io::Result<()> {
        if let Some(parent) = at.parent() {
            fs::create_dir_all(parent)?;
        }
        symlink(target, at)
    }

    #[test]
    fn a_folder_link_out_of_the_workspace_is_never_followed() -> TestResult {
        let fx = Fixture::new()?;
        link(&fx.outside, &fx.shared.join("escape"))?;
        link(
            Path::new("../../../outside"),
            &fx.shared.join("docs/relative-escape"),
        )?;
        let (store, op, mid) = (&fx.store, &fx.op, &fx.mission.id);

        for dir in ["escape", "docs/relative-escape"] {
            let inside = format!("{dir}/secret.md");
            fx.no_read_leaks(&inside);
            assert!(store.read_shared_file_bytes(op, mid, &inside).is_err());
            fx.no_write_lands(&inside);
            fx.no_write_lands(&format!("{dir}/new.md"));
            fx.no_write_lands(&format!("{dir}/sub/new.md"));
            assert!(
                store.list_shared_dir_entries(op, mid, dir).is_err(),
                "listing {dir:?} followed the link"
            );
            // why: calling it a folder would say what a link out of the workspace leads to
            for err in [
                store.read_shared_file(op, mid, dir).err(),
                store.read_shared_file_bytes(op, mid, dir).map(|_| ()).err(),
            ] {
                assert_eq!(
                    err.map(|e| e.code),
                    Some(ErrorCode::NotFound),
                    "a read of {dir:?} described the link's target"
                );
            }
            assert!(
                store
                    .send_chat_message_with_attachments(
                        op,
                        mid,
                        None,
                        None,
                        None,
                        "see file",
                        &[inside]
                    )
                    .is_err(),
                "an attachment was read through {dir:?}"
            );
        }
        let (files, folders) = store.list_shared_workspace(op, mid)?;
        assert!(
            files.iter().all(|f| !f.path.contains("secret")),
            "the scan followed a link: {files:?}"
        );
        assert!(
            !folders.iter().any(|f| f.contains("escape")),
            "the scan listed a link: {folders:?}"
        );
        fx.outside_is_untouched()
    }

    #[test]
    fn a_file_link_out_of_the_workspace_is_never_followed() -> TestResult {
        let fx = Fixture::new()?;
        link(&fx.outside.join("secret.md"), &fx.shared.join("leak.md"))?;
        link(
            Path::new("../../../outside/secret.md"),
            &fx.shared.join("docs/leak.md"),
        )?;
        link(
            &fx.outside.join("not-there-yet.md"),
            &fx.shared.join("dangling.md"),
        )?;
        let (store, op, mid) = (&fx.store, &fx.op, &fx.mission.id);

        for path in ["leak.md", "docs/leak.md", "dangling.md"] {
            fx.no_read_leaks(path);
            assert!(
                store.read_shared_file_bytes(op, mid, path).is_err(),
                "{path:?} was read"
            );
            assert!(
                store
                    .write_shared_file(op, mid, path, "overwritten")
                    .is_err(),
                "{path:?} was written through"
            );
            assert!(
                store
                    .send_chat_message_with_attachments(
                        op,
                        mid,
                        None,
                        None,
                        None,
                        "see file",
                        &[path.to_string()]
                    )
                    .is_err(),
                "{path:?} was attached"
            );
        }
        fx.outside_is_untouched()
    }

    #[test]
    fn uploads_never_land_outside_when_the_attachments_folder_is_a_link() -> TestResult {
        let fx = Fixture::new()?;
        link(&fx.outside, &fx.shared.join("attachments"))?;
        let upload = fx.store.upload_shared_attachment(
            &fx.op,
            &fx.mission.id,
            "photo.png",
            Some("image/png"),
            b"png-bytes",
        );
        assert!(upload.is_err(), "an upload followed the attachments link");
        fx.outside_is_untouched()
    }

    #[test]
    fn skill_files_never_follow_a_link_out_of_the_skill_folder() -> TestResult {
        let fx = Fixture::new()?;
        let skill = fx.store.create_skill(
            &fx.op,
            &CreateSkillRequest {
                slug: Some("deploy".to_string()),
                name: Some("Deploy".to_string()),
                description: Some("Deploys".to_string()),
                skill_md: Some("# Deploy\n".to_string()),
                default_global: false,
                files: Vec::new(),
            },
        )?;
        let skill_dir = fx.store.skill_folder_path(&skill.slug)?;
        link(&fx.outside, &skill_dir.join("scripts"))?;
        link(&fx.outside.join("secret.md"), &skill_dir.join("leak.md"))?;

        for path in ["scripts/secret.md", "leak.md"] {
            if let Ok(file) = fx.store.read_skill_file(&fx.op, &skill.slug, path) {
                assert!(
                    !file.content.contains(SECRET),
                    "skill read leaked through {path:?}"
                );
            }
            assert!(
                fx.store
                    .write_skill_file(&fx.op, &skill.slug, path, "overwritten", None)
                    .is_err(),
                "skill write followed {path:?}"
            );
            assert!(
                fx.store
                    .delete_skill_file(&fx.op, &skill.slug, path)
                    .is_err(),
                "skill delete followed {path:?}"
            );
        }
        assert!(
            fx.store
                .write_skill_file(&fx.op, &skill.slug, "scripts/new.sh", "echo hi", Some(true))
                .is_err(),
            "a new skill file was created through a folder link"
        );
        fx.outside_is_untouched()
    }
}
