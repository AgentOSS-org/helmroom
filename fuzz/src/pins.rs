use helmroom_core::pins::{
    AGENT_CONTEXT_PINS_MAX_BYTES, PIN_BODY_MAX_BYTES, PIN_MAX_TAGS, PIN_TAG_MAX_LEN,
    PIN_TITLE_MAX_CHARS, PinId, PinItem, PinScope, format_context_pins_section, normalize_pin_tags,
    truncate_utf8_bytes, validate_pin_body, validate_pin_title,
};
use helmroom_core::types::WorkspaceId;

use crate::Input;

const SCOPES: [PinScope; 4] = [
    PinScope::Global,
    PinScope::Project,
    PinScope::Mission,
    PinScope::Worker,
];

fn check_cut(raw: &str, max_bytes: usize) {
    let cut = truncate_utf8_bytes(raw, max_bytes);
    assert!(
        cut.len() <= max_bytes,
        "{} bytes, more than {max_bytes}",
        cut.len()
    );
    assert!(
        raw.starts_with(&cut),
        "the cut text is no beginning of the text"
    );
    // why: a letter takes at most four bytes, so a cut that loses more has thrown away a whole letter
    assert!(cut.len() + 4 > max_bytes.min(raw.len()) || raw.len() <= max_bytes);
    assert!(raw.len() > max_bytes || cut == raw);
}

fn check_validators(title: &str, body: &str, tags: &[String]) {
    if let Ok(title) = validate_pin_title(title) {
        assert!(!title.is_empty() && title.chars().count() <= PIN_TITLE_MAX_CHARS);
        assert!(!title.chars().any(char::is_control), "a title of two lines");
    }
    if let Ok(body) = validate_pin_body(body) {
        assert!(!body.is_empty() && body.len() <= PIN_BODY_MAX_BYTES);
        assert!(!body.contains(['\0', '\u{202e}', '\u{2066}']));
    }
    if let Ok(tags) = normalize_pin_tags(tags) {
        assert!(tags.len() <= PIN_MAX_TAGS);
        for (n, tag) in tags.iter().enumerate() {
            assert!(!tag.is_empty() && tag.len() <= PIN_TAG_MAX_LEN);
            assert!(
                !tag.bytes()
                    .any(|b| b.is_ascii_uppercase() || b.is_ascii_whitespace())
            );
            assert!(!tags[..n].contains(tag), "the tag {tag} twice");
        }
    }
}

fn pin(n: usize, scope: PinScope, title: String, body: String, tags: Vec<String>) -> PinItem {
    PinItem {
        id: PinId::parse(&format!("pin-{n}")).unwrap_or_else(|e| panic!("{e:?}")),
        workspace_id: WorkspaceId::default_workspace(),
        scope,
        project_id: None,
        mission_id: None,
        worker_id: None,
        source_message_id: None,
        title,
        body,
        tags,
        include_in_agent_context: true,
        visible_to_crewmates: true,
        pinned_by: "operator".to_string(),
        created_at: 0,
        updated_at: 0,
    }
}

/// What the notes take before the blank end is cut off: the heading, then a line per note and per line of its text.
fn counted_bytes(pins: &[PinItem]) -> usize {
    let note = |pin: &PinItem| {
        let tags = if pin.tags.is_empty() {
            0
        } else {
            " ()".len() + pin.tags.join(", ").len()
        };
        let text: usize = pin.body.lines().map(|line| "  \n".len() + line.len()).sum();
        "- [] \n".len() + pin.scope.as_str().len() + pin.title.len() + tags + text
    };
    "Pinned notes:\n".len() + pins.iter().map(note).sum::<usize>()
}

fn check_section(pins: &[PinItem], max_bytes: usize, titles_are_valid: bool) {
    let section = format_context_pins_section(pins, max_bytes);
    let Some(section) = section else {
        assert!(
            pins.is_empty() || max_bytes < 32,
            "no notes although some fit"
        );
        return;
    };
    assert!(!pins.is_empty() && max_bytes >= 32);
    assert!(
        section.len() <= max_bytes,
        "{} bytes, more than {max_bytes}",
        section.len()
    );
    assert!(section.starts_with("Pinned notes:\n- ["), "{section:?}");
    assert_eq!(section, section.trim_end());
    if !titles_are_valid {
        return;
    }
    // why: the text of a note is indented, so that it can never pass for another note or for the heading
    let mut notes = 0;
    for line in section.split('\n').skip(1) {
        assert!(
            line.starts_with("- [") || line.starts_with("  "),
            "{line:?}"
        );
        notes += usize::from(line.starts_with("- ["));
    }
    assert!(notes <= pins.len(), "{notes} notes from {}", pins.len());
    let all = format_context_pins_section(pins, usize::MAX).unwrap_or_default();
    // why: known gap, the limit also counts the line end and the blank lines after the last note, which are cut off afterwards
    if counted_bytes(pins) <= max_bytes {
        assert_eq!(
            section, all,
            "notes were shortened although all of them fit"
        );
    } else {
        assert!(
            section.ends_with("...") || all.starts_with(&section),
            "{section:?}"
        );
    }
}

pub fn pin_context(data: &[u8]) {
    let mut input = Input::new(data);
    let plan = input.byte();
    let max_bytes = match plan % 4 {
        0 => AGENT_CONTEXT_PINS_MAX_BYTES,
        1 => usize::try_from(input.number(1)).unwrap_or(0),
        2 => usize::try_from(input.number(2)).unwrap_or(0),
        _ => usize::MAX - usize::from(input.byte()),
    };
    let titles_are_valid = plan & 4 == 0;
    let mut pins = Vec::new();
    for n in 0..usize::from(plan / 8) % 6 {
        let scope = input.pick(&SCOPES);
        let raw_title = input.text(48);
        let tags: Vec<String> = (0..input.byte() % 4).map(|_| input.text(12)).collect();
        let body = input.text(200);
        check_validators(&raw_title, &body, &tags);
        check_cut(&body, max_bytes);
        check_cut(&raw_title, usize::from(input.byte()));
        let title = match validate_pin_title(&raw_title) {
            Ok(title) => title,
            Err(_) if titles_are_valid => format!("note {n}"),
            Err(_) => raw_title,
        };
        let tags = if titles_are_valid {
            normalize_pin_tags(&tags).unwrap_or_default()
        } else {
            tags
        };
        pins.push(pin(n, scope, title, body, tags));
    }
    check_section(&pins, max_bytes, titles_are_valid);
}
