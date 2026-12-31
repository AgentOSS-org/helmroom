//! A live cursor can continue through a split escape. A fresh emulator needs a
//! safe cut. Scan the evicted prefix once, keeping only constant parser state.
use std::collections::VecDeque;

const CAPACITY: usize = 1_048_576;

#[derive(Default, PartialEq)]
enum Vt {
    #[default]
    Ground,
    Escape,
    Intermediate,
    Csi,
    String {
        osc: bool,
        escape: bool,
    },
}

#[derive(Default)]
struct Scanner {
    vt: Vt,
    continuation: u8,
}

impl Scanner {
    fn safe(&self) -> bool {
        self.continuation == 0 && self.vt == Vt::Ground
    }

    fn feed(&mut self, b: u8) {
        if self.continuation != 0 && (0x80..=0xbf).contains(&b) {
            self.continuation -= 1;
            return;
        }
        self.continuation = match b {
            0xc2..=0xdf => 1,
            0xe0..=0xef => 2,
            0xf0..=0xf4 => 3,
            _ => 0,
        };
        use Vt::*;
        self.vt = match (&self.vt, b) {
            (_, 0x18 | 0x1a | 0x9c) => Ground,
            (String { osc: true, .. }, 7) | (String { escape: true, .. }, b'\\') => Ground,
            (String { osc, .. }, _) => String {
                osc: *osc,
                escape: b == 0x1b,
            },
            (_, 0x1b) => Escape,
            (Escape, b'[') | (_, 0x9b) => Csi,
            (Escape, b']') | (_, 0x9d) => String {
                osc: true,
                escape: false,
            },
            (Escape, b'P' | b'X' | b'^' | b'_') | (_, 0x90 | 0x98 | 0x9e | 0x9f) => String {
                osc: false,
                escape: false,
            },
            (Escape | Intermediate, 0x20..=0x2f) => Intermediate,
            (Escape | Intermediate, 0x30..=0x7e) | (Csi, 0x40..=0x7e) => Ground,
            _ => return,
        };
    }
}

#[derive(Default)]
pub(super) struct Ring {
    bytes: VecDeque<u8>,
    pub next: u64,
    // The first safe reset point, or next if we're still inside a string.
    pub first: u64,
    scanner: Scanner,
}

impl Ring {
    pub fn retained(&self) -> u64 {
        self.next - self.bytes.len() as u64
    }

    pub fn reset_ready(&self) -> bool {
        self.scanner.safe()
    }

    pub fn append(&mut self, input: &[u8]) {
        if self.bytes.capacity() == 0 {
            self.bytes.reserve_exact(CAPACITY);
        }
        for part in input.chunks(CAPACITY) {
            let remove = (self.bytes.len() + part.len()).saturating_sub(CAPACITY);
            let old = self.retained();
            if remove > 0 {
                for b in self
                    .bytes
                    .drain(..remove)
                    .skip(usize::try_from(self.first - old).unwrap_or_default())
                {
                    self.scanner.feed(b);
                }
                self.first = self.first.max(old + remove as u64);
            }
            self.bytes.extend(part);
            self.next += part.len() as u64;
            if !self.scanner.safe() {
                let skip = usize::try_from(self.first - self.retained()).unwrap_or_default();
                for &b in self.bytes.iter().skip(skip) {
                    self.scanner.feed(b);
                    self.first += 1;
                    if self.scanner.safe() {
                        break;
                    }
                }
            }
        }
    }

    pub fn frame(&self, offset: u64, limit: usize) -> Option<Vec<u8>> {
        let skip = usize::try_from(offset.checked_sub(self.retained())?).ok()?;
        let count = self.bytes.len().checked_sub(skip)?.min(limit);
        if count == 0 {
            return None;
        }
        let mut buf = Vec::with_capacity(8 + count);
        buf.extend_from_slice(&offset.to_be_bytes());
        buf.extend(self.bytes.range(skip..skip + count));
        Some(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_and_live_are_contiguous() {
        let mut ring = Ring::default();
        ring.append(&vec![1; CAPACITY]);
        let cursor = ring.next - 1;
        ring.append(b"abc");
        assert_eq!(ring.retained(), 3);
        assert_eq!(ring.first, 3);
        assert!(ring.frame(2, 1).is_none());
        assert_eq!(
            ring.frame(cursor, 3).as_deref().map(|f| &f[8..]),
            Some(&b"\x01ab"[..])
        );
        assert_eq!(
            ring.frame(cursor + 3, 3).as_deref().map(|f| &f[8..]),
            Some(&b"c"[..])
        );
    }

    #[test]
    fn every_interior_cut_resets_at_ground() {
        for seq in [
            "🌏",
            "\x1b[31;1m",
            "\x1b]0;ok\x07",
            "\x1bP中文\x1b\\",
            "\x1b]52;x\x1b\\",
            "\x1b(B",
        ] {
            let mut ring = Ring::default();
            for b in seq.as_bytes() {
                ring.append(&[*b]);
            }
            ring.append(&vec![b'x'; CAPACITY - seq.len()]);
            for _ in 1..seq.len() {
                ring.append(b"x");
                assert_eq!(ring.first, seq.len() as u64);
                assert!(ring.reset_ready());
            }
        }
    }

    #[test]
    fn no_reset_inside_unbounded_string() {
        let mut ring = Ring::default();
        ring.append(b"\x1b]52;");
        ring.append(&vec![b'a'; 2 * CAPACITY]);
        assert_eq!(ring.first, ring.next);
        assert!(!ring.reset_ready());
        assert_eq!(ring.bytes.len(), CAPACITY);
        ring.append(b"\x1b");
        ring.append(b"\\abc");
        assert!(ring.reset_ready());
        assert_eq!(ring.first, ring.next - 3);
    }
}
