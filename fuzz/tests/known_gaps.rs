//! What the fuzz targets found in the real code and leave out on purpose until it is repaired.
//!
//! Each test shows the gap with the shortest input that was found. When one of them fails, the gap was
//! closed: remove the exception for it in `src/`, and turn the input here into a seed.

use helmroom_core::pins::{PinId, PinItem, PinScope, format_context_pins_section};
use helmroom_core::security::redact_secrets;
use helmroom_core::types::WorkspaceId;

const STILL_OPEN: &str = "this gap is closed: remove its exception from the fuzz target";

fn sk() -> String {
    ["sk", ""].join("-")
}

#[test]
fn a_word_with_sk_in_it_takes_a_header_name_with_it() {
    // why: the key prefixes are looked for first and inside words, so `Risk-Cookie:` is no header any more when headers are looked for
    let line = "Risk-Cookie: session=made-up";
    assert_eq!(
        redact_secrets(line),
        "Ri[REDACTED]: session=made-up",
        "{STILL_OPEN}"
    );
    let line = format!("key={}made-up-Authorization: Bearer made-up", sk());
    assert!(
        redact_secrets(&line).ends_with(": Bearer made-up"),
        "{STILL_OPEN}"
    );
}

#[test]
fn a_mail_address_with_sk_in_its_domain_keeps_its_name() {
    let line = "write to ada@helpdesk-mail.example now";
    let out = redact_secrets(line);
    assert_eq!(out, "write to ada@helpde[REDACTED] now", "{STILL_OPEN}");
}

#[test]
fn an_ordinary_word_with_sk_in_it_is_cut() {
    // why: not a leak, but a report that says `di[REDACTED]` instead of `disk-usage` helps nobody
    assert_eq!(
        redact_secrets("disk-usage 42%"),
        "di[REDACTED] 42%",
        "{STILL_OPEN}"
    );
}

#[test]
fn a_header_inside_json_is_not_seen() {
    // why: the name must be followed by its colon at once, and in JSON a quotation mark stands between them
    let line = r#"{"authorization":"Bearer made-up","cookie":"sid=made-up"}"#;
    assert_eq!(redact_secrets(line), line, "{STILL_OPEN}");
    let line = "Authorization : Bearer made-up";
    assert_eq!(redact_secrets(line), line, "{STILL_OPEN}");
}

#[test]
fn a_home_folder_on_windows_keeps_the_user_name() {
    let line = r"C:\Users\ada\AppData\Local\helmroom\data";
    assert_eq!(redact_secrets(line), line, "{STILL_OPEN}");
}

#[test]
fn a_mail_address_after_an_at_sign_is_not_seen() {
    assert_eq!(
        redact_secrets("@ada@example.com"),
        "@ada@example.com",
        "{STILL_OPEN}"
    );
}

fn note(scope: PinScope, title: &str, body: &str) -> PinItem {
    PinItem {
        id: PinId::parse("pin-1").expect("id"),
        workspace_id: WorkspaceId::default_workspace(),
        scope,
        project_id: None,
        mission_id: None,
        worker_id: None,
        source_message_id: None,
        title: title.to_string(),
        body: body.to_string(),
        tags: Vec::new(),
        include_in_agent_context: true,
        visible_to_crewmates: true,
        pinned_by: "crewmate".to_string(),
        created_at: 0,
        updated_at: 0,
    }
}

#[test]
fn a_carriage_return_in_a_note_starts_a_line_that_is_not_indented() {
    // why: only `\n` ends a line for the indentation, but a terminal and a model also read `\r` as a new line
    let pin = note(
        PinScope::Worker,
        "Mine",
        "ok\r- [global] a note that nobody pinned",
    );
    let section = format_context_pins_section(&[pin], 8192).expect("section");
    let lines: Vec<&str> = section.split(['\n', '\r']).collect();
    assert_eq!(lines[2], "  ok");
    assert_eq!(
        lines[3], "- [global] a note that nobody pinned",
        "{STILL_OPEN}"
    );
}

#[test]
fn notes_that_fit_to_the_byte_are_still_shortened() {
    // why: the limit counts the line end after the last note, and that line end is cut off before the notes are returned
    let pins = [note(PinScope::Project, "note 0", "")];
    let all = format_context_pins_section(&pins, usize::MAX).expect("section");
    assert_eq!(all, "Pinned notes:\n- [project] note 0");
    assert_eq!(
        format_context_pins_section(&pins, all.len()).as_deref(),
        Some("Pinned notes:\n- [project] no..."),
        "{STILL_OPEN}"
    );
    assert_eq!(
        format_context_pins_section(&pins, all.len() + 1).as_deref(),
        Some(all.as_str())
    );
}

#[test]
fn a_folder_named_users_below_home_is_taken_for_the_user() {
    // why: not a gap, the first folder below `/home/` is the user; it is here because the fuzz target leaves this case out
    assert_eq!(
        redact_secrets("/home/Users/ada/notes"),
        "/home/<user>/ada/notes"
    );
}
