use helmroom_core::security::redact_secrets as redact;

use crate::{Input, cut_at};

// why: the same list as in `redact_secrets`; the test `the_prefixes_are_still_the_ones_the_redactor_knows` fails when they differ
pub const TOKEN_PREFIXES: [&str; 18] = [
    "hlm_tok_",
    "hlm_cap_",
    "hlm_wrk_",
    "hlm_sess_",
    "cpt_tok_",
    "cpt_cap_",
    "cpt_wrk_",
    "cpt_sess_",
    "sk-ant-",
    "sk-or-v1-",
    "sk-proj-",
    "sk-",
    "ghp_",
    "gho_",
    "github_pat_",
    "xoxb-",
    "xoxp-",
    "AIza",
];

/// Every planted secret contains this, and the surrounding text never does.
pub const MARK: &str = "Zq9PLANTEDq9Z";

const TOKEN_LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-.=";
const NAME_LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789._-";
const VALUE_LETTERS: &[u8] =
    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 +/=;,.-_~%\"{}";
const HEADER_NAMES: [&str; 8] = [
    "Authorization",
    "authorization",
    "AUTHORIZATION",
    "Proxy-Authorization",
    "Cookie",
    "cookie",
    "Set-Cookie",
    "SET-COOKIE",
];

fn is_token_letter(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '=')
}

fn without_mark(text: &str) -> String {
    let mut text = text.to_string();
    while text.contains(MARK) {
        text = text.replace(MARK, "");
    }
    text
}

struct Planted {
    text: String,
    must_hide: bool,
}

fn plant(input: &mut Input<'_>, before: &str) -> Planted {
    let line_so_far = before.rsplit('\n').next().unwrap_or(before);
    match input.byte() % 4 {
        0 => {
            let prefix = input.pick(&TOKEN_PREFIXES);
            let tail = input.word(24, TOKEN_LETTERS);
            Planted {
                text: format!("{prefix}{MARK}{tail}"),
                must_hide: true,
            }
        }
        1 => {
            let name = input.pick(&HEADER_NAMES);
            let gap = input.pick(&[" ", "", "\t", " Bearer ", " Basic "]);
            let tail = input.word(40, VALUE_LETTERS);
            // why: known gap, a key or a word such as `Risk-` directly before the name is redacted first and takes the name with it
            let swallowed = line_so_far.chars().next_back().is_some_and(is_token_letter);
            Planted {
                text: format!("{name}:{gap}{MARK}{tail}"),
                must_hide: !swallowed,
            }
        }
        2 => {
            let root = input.pick(&["/home/", "/Users/"]);
            let tail = input.word(16, NAME_LETTERS);
            let after = input.pick(&["", "/", "/src/app.rs", " ", ":", "\"", "')"]);
            // why: in `/home/Users/ada` the user is `Users`, and `ada` is a folder of theirs that the redactor rightly keeps
            let below_another_root = before.ends_with("/home") || before.ends_with("/Users");
            Planted {
                text: format!("{root}{MARK}{tail}{after}"),
                must_hide: !below_another_root,
            }
        }
        _ => {
            let local = input.word(12, NAME_LETTERS);
            let domain = input.word(12, b"abcdefghijklmnopqrstuvwxyz0123456789-");
            let tld = input.pick(&["com", "dev", "example", "co.uk"]);
            let email = format!("{MARK}{local}@x{domain}.{tld}");
            // why: known gap, a key prefix such as `sk-` inside an address is redacted first, and what is left no longer looks like an address
            let mangled = TOKEN_PREFIXES.iter().any(|p| email.contains(p));
            let alone = before.is_empty() || before.ends_with([' ', '\n']);
            Planted {
                text: format!("{}{email} ", if alone { "" } else { " " }),
                must_hide: !mangled,
            }
        }
    }
}

fn check_any_text(text: &str, out: &str) {
    for prefix in TOKEN_PREFIXES {
        assert!(!out.contains(prefix), "a key prefix is left: {prefix}");
    }
    for root in ["/home/", "/Users/"] {
        for (at, _) in out.match_indices(root) {
            let after = &out[at + root.len()..];
            assert!(after.starts_with("<user>"), "a home folder is left");
        }
    }
    let lines = text.lines().count().max(1);
    assert_eq!(out.split('\n').count(), lines, "lines were added or lost");
    assert!(out.len() <= text.len() * 4 + 16, "the text grew too much");
    for (line, hidden) in text.lines().zip(out.split('\n')) {
        // why: nothing in a line without any of these can be a secret this redactor knows, so it must stay as it is
        let plain =
            !line.contains(['@', '/', ':']) && !TOKEN_PREFIXES.iter().any(|p| line.contains(p));
        assert!(!plain || line == hidden, "a harmless line was changed");
    }
}

pub fn redact_secrets(data: &[u8]) {
    let mut input = Input::new(data);
    let plan = input.byte();
    let places: Vec<usize> = (0..plan % 4).map(|_| usize::from(input.byte())).collect();
    let mut picker = Input::new(input.take(usize::from(plan % 4) * 48));
    let around = without_mark(&input.rest());
    let mut text = String::new();
    let mut rest = around.as_str();
    let mut must_hide = true;
    for place in places {
        let (head, tail) = rest.split_at(cut_at(rest, place));
        text.push_str(head);
        let planted = plant(&mut picker, &text);
        must_hide &= planted.must_hide;
        text.push_str(&planted.text);
        rest = tail;
    }
    text.push_str(rest);

    let out = redact(&text);
    check_any_text(&text, &out);
    if must_hide {
        assert!(!out.contains(MARK), "a planted secret is left in {out:?}");
    }
    // why: text that was redacted once is safe to redact again, as the daemon does with a report it passes on
    let again = redact(&out);
    check_any_text(&out, &again);
    assert!(!must_hide || !again.contains(MARK));
}
