//! Incremental framing for detached runs. Only a line spanning reads needs a copy.

#[derive(Default)]
pub(crate) struct StdoutLines {
    partial: Vec<u8>,
}

impl StdoutLines {
    const RETAIN: usize = 64 * 1024;

    pub(crate) fn push(&mut self, mut bytes: &[u8], mut emit: impl FnMut(&str)) {
        while let Some(end) = bytes.iter().position(|&byte| byte == b'\n') {
            let line = &bytes[..end];
            if self.partial.is_empty() {
                Self::emit(line, &mut emit);
            } else {
                self.partial.extend_from_slice(line);
                self.finish(&mut emit);
            }
            bytes = &bytes[end + 1..];
        }
        self.partial.extend_from_slice(bytes);
    }

    pub(crate) fn finish(&mut self, mut emit: impl FnMut(&str)) {
        if !self.partial.is_empty() {
            Self::emit(&self.partial, &mut emit);
            if self.partial.capacity() > Self::RETAIN {
                self.partial = Vec::new();
            } else {
                self.partial.clear();
            }
        }
    }

    fn emit(bytes: &[u8], emit: &mut impl FnMut(&str)) {
        // Convert after assembly so a split code point is never replaced.
        emit(String::from_utf8_lossy(bytes).trim_end_matches('\r'));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_borrows_complete_lines_and_releases_peak_storage() {
        let mut lines = StdoutLines::default();
        let burst = "line\r\n".repeat(10_000);
        let mut count = 0;
        lines.push(burst.as_bytes(), |line| {
            assert_eq!(line, "line");
            assert!(burst.as_bytes().as_ptr_range().contains(&line.as_ptr()));
            count += 1;
        });
        assert_eq!(count, 10_000);
        assert_eq!(lines.partial.capacity(), 0);

        let giant = "🚀".repeat(1024 * 1024);
        for chunk in giant.as_bytes().chunks(8191) {
            lines.push(chunk, |_| panic!("unterminated"));
        }
        let mut seen = false;
        lines.push(b"\r\n", |line| {
            assert_eq!(line, giant);
            seen = true;
        });
        assert!(seen);
        assert_eq!(lines.partial.capacity(), 0);
    }

    #[test]
    fn split_utf8_crlf_empty_invalid_and_unterminated() {
        let mut lines = StdoutLines::default();
        let mut out = Vec::new();
        let mut emit = |line: &str| out.push(line.to_owned());
        for byte in b"\n\xc3\xa9\r\r\n\xff\nend\r" {
            lines.push(&[*byte], &mut emit);
        }
        lines.finish(&mut emit);
        lines.finish(emit);
        assert_eq!(out, ["", "é", "�", "end"]);
    }
}
