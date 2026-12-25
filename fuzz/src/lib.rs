//! The bodies of the fuzz targets, so that `cargo test` can run them on the seeds without libFuzzer.

mod cron;
mod pins;
mod platform;
mod redact;
mod skills;

pub use cron::cron_schedule;
pub use pins::pin_context;
pub use platform::platform_shim;
pub use redact::{MARK, TOKEN_PREFIXES, redact_secrets};
pub use skills::skill_pull_detect;

/// Reads numbers and short texts from the front of a fuzz input.
// why: the first bytes choose what a target does, so libFuzzer finds its way into every branch by changing single bytes
pub struct Input<'a> {
    data: &'a [u8],
}

impl<'a> Input<'a> {
    #[must_use]
    pub const fn new(data: &'a [u8]) -> Self {
        Self { data }
    }

    pub fn byte(&mut self) -> u8 {
        let Some((first, rest)) = self.data.split_first() else {
            return 0;
        };
        self.data = rest;
        *first
    }

    pub fn number(&mut self, bytes: usize) -> u64 {
        (0..bytes).fold(0, |sum, _| (sum << 8) | u64::from(self.byte()))
    }

    pub fn take(&mut self, most: usize) -> &'a [u8] {
        let (taken, rest) = self.data.split_at(most.min(self.data.len()));
        self.data = rest;
        taken
    }

    /// A text of up to `most` bytes. Its length is the next byte of the input.
    pub fn text(&mut self, most: usize) -> String {
        let len = usize::from(self.byte()).min(most);
        String::from_utf8_lossy(self.take(len)).into_owned()
    }

    /// The letters of `alphabet` that the next bytes choose.
    pub fn word(&mut self, most: usize, alphabet: &[u8]) -> String {
        let len = usize::from(self.byte()).min(most);
        let letters = self.take(len).iter();
        letters
            .map(|b| char::from(alphabet[usize::from(*b) % alphabet.len()]))
            .collect()
    }

    pub fn pick<T: Copy>(&mut self, choices: &[T]) -> T {
        choices[usize::from(self.byte()) % choices.len()]
    }

    #[must_use]
    pub fn rest(self) -> String {
        String::from_utf8_lossy(self.data).into_owned()
    }
}

/// The largest index up to `at` where `text` can be cut.
#[must_use]
pub fn cut_at(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}
