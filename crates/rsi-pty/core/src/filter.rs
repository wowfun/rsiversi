//! Terminal control sequences are withheld until complete and capped before parsing.
const CAP: usize = 8192;
// vt100 treats U+FFFD as an unhandled character and would lose a cell on reattach.
const SUBSTITUTE: &str = "◊";
#[derive(Debug, Clone, Copy, Default)]
enum State {
    #[default]
    Ground,
    Escape,
    Csi,
    String {
        osc: bool,
        escape: bool,
    },
}
#[derive(Debug, Default)]
pub struct Filter {
    state: State,
    pending: String,
    oversized: bool,
    utf8: [u8; 4],
    buffered: usize,
    pub(super) appearance: Option<rsi_pty_protocol::Appearance>,
    pub(super) changed: bool,
}
// Each sentinel is ASCII or the leading byte of a C1 scalar, so it starts a character.
fn ordinary(raw: &[u8]) -> usize {
    raw.iter()
        .position(|&b| matches!(b, 0x18 | 0x1a | 0x1b | 0xc2))
        .unwrap_or(raw.len())
}
impl Filter {
    pub fn feed<'a>(&mut self, mut bytes: &'a [u8]) -> std::borrow::Cow<'a, str> {
        use std::borrow::Cow;
        rsi_counters::observe!(Encoding);
        self.changed = false;
        if self.buffered == 0
            && matches!(self.state, State::Ground)
            && let Ok(text) = std::str::from_utf8(bytes)
        {
            let n = ordinary(bytes);
            if n == bytes.len() {
                return Cow::Borrowed(text);
            }
            let mut out = String::with_capacity(bytes.len());
            out.push_str(&text[..n]);
            self.text(&text[n..], &mut out);
            return Cow::Owned(out);
        }
        let mut out = String::new();
        if !matches!(self.state, State::String { .. }) {
            out.reserve(self.buffered + bytes.len());
        }
        // Only the incomplete scalar crosses reads. A byte that cannot
        // continue it may start a new character or control sequence.
        while self.buffered > 0
            && let Some((&next, rest)) = bytes.split_first()
        {
            self.utf8[self.buffered] = next;
            let scalar = self.utf8;
            match std::str::from_utf8(&scalar[..=self.buffered]) {
                Ok(text) => {
                    self.buffered = 0;
                    self.text(text, &mut out);
                }
                Err(error) if error.error_len().is_none() => self.buffered += 1,
                Err(_) => {
                    self.buffered = 0;
                    self.invalid(&mut out);
                    break;
                }
            }
            bytes = rest;
        }
        let mut chunks = bytes.utf8_chunks().peekable();
        while let Some(chunk) = chunks.next() {
            self.text(chunk.valid(), &mut out);
            let invalid = chunk.invalid();
            if invalid.is_empty() {
                continue;
            }
            if chunks.peek().is_none()
                && std::str::from_utf8(invalid).is_err_and(|error| error.error_len().is_none())
            {
                self.utf8[..invalid.len()].copy_from_slice(invalid);
                self.buffered = invalid.len();
            } else {
                self.invalid(&mut out);
            }
        }
        Cow::Owned(out)
    }
    pub(super) fn finish_input(&mut self) -> &'static str {
        let truncated = self.buffered != 0 && matches!(self.state, State::Ground);
        self.buffered = 0;
        self.pending = String::new();
        if truncated { SUBSTITUTE } else { "" }
    }
    fn invalid(&mut self, out: &mut String) {
        if matches!(self.state, State::String { .. }) {
            self.oversized = true;
            self.pending.clear();
        } else {
            self.text(SUBSTITUTE, out);
        }
    }
    fn text(&mut self, mut text: &str, out: &mut String) {
        while !text.is_empty() {
            if matches!(self.state, State::Ground) {
                let end = ordinary(text.as_bytes());
                out.push_str(&text[..end]);
                text = &text[end..];
                if text.is_empty() {
                    break;
                }
            }
            let character = text.chars().next().expect("non-empty UTF-8 slice");
            text = &text[character.len_utf8()..];
            // Normalize C1 controls so the Rust and browser parsers see the same grammar.
            let replacement = match character {
                '\u{90}' => Some('P'),
                '\u{98}' => Some('X'),
                '\u{9b}' => Some('['),
                '\u{9c}' => Some('\\'),
                '\u{9d}' => Some(']'),
                '\u{9e}' => Some('^'),
                '\u{9f}' => Some('_'),
                _ => None,
            };
            if let Some(next) = replacement {
                self.control('\x1b', out);
                self.control(next, out);
            } else if !('\u{80}'..='\u{9f}').contains(&character) {
                self.control(character, out);
            } else if matches!(self.state, State::String { .. }) {
                self.oversized = true;
                self.pending.clear();
            }
        }
    }
    fn keep(&mut self, byte: char) {
        if self.oversized {
            return;
        }
        if self.pending.len() + byte.len_utf8() > CAP {
            self.pending.clear();
            self.oversized = true;
        } else {
            self.pending.push(byte);
        }
    }
    fn finish(&mut self, out: &mut String) {
        if !self.oversized {
            match self.state {
                State::String { osc: true, .. } => {
                    let mut initial = rsi_pty_protocol::Appearance::default();
                    if super::osc::apply(
                        self.appearance.as_mut().unwrap_or(&mut initial),
                        &self.pending,
                    ) == Some(true)
                    {
                        self.appearance.get_or_insert(initial);
                        self.changed = true;
                    }
                }
                State::String { .. } => {}
                _ => out.push_str(&self.pending),
            }
        }
        self.pending.clear();
        self.oversized = false;
        self.state = State::Ground;
    }
    fn control(&mut self, byte: char, out: &mut String) {
        if matches!(byte, '\x18' | '\x1a') {
            self.pending.clear();
            self.oversized = false;
            self.state = State::Ground;
            return;
        }
        match self.state {
            State::Ground => {
                if byte == '\x1b' {
                    self.keep(byte);
                    self.state = State::Escape;
                } else {
                    out.push(byte);
                }
            }
            State::Escape => {
                if byte == '\x1b' {
                    self.pending.clear();
                    self.oversized = false;
                    self.keep(byte);
                    return;
                }
                self.keep(byte);
                match byte {
                    '[' => self.state = State::Csi,
                    ']' | 'P' | 'X' | '^' | '_' => {
                        self.pending.clear();
                        self.state = State::String {
                            osc: byte == ']',
                            escape: false,
                        }
                    }
                    '0'..='~' => self.finish(out),
                    _ => {}
                }
            }
            State::Csi => {
                if byte == '\x1b' {
                    self.pending.clear();
                    self.oversized = false;
                    self.keep(byte);
                    self.state = State::Escape;
                    return;
                }
                self.keep(byte);
                if ('@'..='~').contains(&byte) {
                    self.finish(out);
                }
            }
            State::String { osc, escape } => {
                if escape && byte == '\\' {
                    self.finish(out);
                } else if osc && byte == '\x07' {
                    self.oversized |= escape;
                    self.finish(out);
                } else {
                    if osc && !self.oversized {
                        if escape
                            || (byte != '\x1b'
                                && (byte.is_control()
                                    || (self.pending.is_empty()
                                        && !matches!(byte, '0' | '1' | '2' | '4'))))
                        {
                            self.pending.clear();
                            self.oversized = true;
                        } else if byte != '\x1b' {
                            self.keep(byte);
                        }
                    }
                    self.state = State::String {
                        osc,
                        escape: byte == '\x1b',
                    };
                }
            }
        }
    }
    #[cfg(test)]
    pub fn retained(&self) -> usize {
        self.pending.len() + self.buffered
    }
}

#[cfg(test)]
mod tests {
    use super::Filter;
    #[test]
    fn plain_output_borrows_input_and_partial_scalars_are_decoded_once() {
        let mut filter = Filter::default();
        let plain = "abc 界🚀";
        assert_eq!(filter.feed(plain.as_bytes()).as_ptr(), plain.as_ptr());
        assert_eq!(filter.feed(b"ab\xe2\x82"), "ab");
        assert_eq!(filter.retained(), 2);
        assert_eq!(filter.feed(b"\xac\xfe\xfeX"), "€◊◊X");
        assert_eq!(filter.feed("�".as_bytes()), "�");
        assert!(filter.feed(b"\x1b]long payload").is_empty());
        assert_eq!(filter.retained(), 0);
        assert_eq!(filter.feed(b"\x18Z"), "Z");
    }
    #[test]
    fn invalid_continuations_leave_the_next_control_or_character_intact() {
        let bytes = b"\xf0\x9f\x1b]2;bad\xed\xa0\x80\x07ok\xf4\x90\x80\x80\xc2\x9d2;title\xc2\x9c!";
        for size in 1..=bytes.len() {
            let mut filter = Filter::default();
            let mut displayed = String::new();
            for chunk in bytes.chunks(size) {
                displayed.push_str(&filter.feed(chunk));
            }
            assert_eq!(displayed, "◊ok◊◊◊◊!", "chunk size {size}");
            assert_eq!(filter.appearance.unwrap().title.as_deref(), Some("title"));
        }
    }

    #[test]
    fn huge_unterminated_controls_are_bounded_before_both_consumers() {
        for introducer in ["\x1b]0;", "\x1bP", "\u{9d}0;"] {
            let mut filter = Filter::default();
            let mut parser = vt100::Parser::new(24, 80, 1000);
            assert!(filter.feed(introducer.as_bytes()).is_empty());
            for _ in 0..8192 {
                let bytes = filter.feed(&[b'x'; 1024]);
                assert!(bytes.is_empty());
                parser.process(bytes.as_bytes());
                assert!(filter.retained() <= 8195);
            }
            let output = filter.feed(b"\x1b\\OK");
            parser.process(output.as_bytes());
            assert_eq!(output, "OK");
            assert_eq!(parser.screen().contents(), "OK");
        }
    }
    #[test]
    fn utf8_width_combining_alt_screen_resize_and_visible_snapshot() {
        let mut filter = Filter::default();
        let mut parser = vt100::Parser::new(24, 80, 1000);
        let script = "\x1b[31m界e\u{301}\x1b[0m\r\nsecond\x1b[?1049hALT\x1b[?1049l\x1b[3;4Hcursor";
        for byte in script.bytes() {
            parser.process(filter.feed(&[byte]).as_bytes());
        }
        parser.screen_mut().set_size(40, 120);
        assert!(parser.screen().contents().contains("界e\u{301}"));
        assert!(!parser.screen().contents().contains("ALT"));
        let snapshot = parser.screen().state_formatted();
        let mut restored = vt100::Parser::new(40, 120, 1000);
        restored.process(&snapshot);
        assert_eq!(restored.screen().contents(), parser.screen().contents());
        assert_eq!(
            restored.screen().cursor_position(),
            parser.screen().cursor_position()
        );
    }
    #[test]
    fn exact_limit_and_split_terminators() {
        let mut filter = Filter::default();
        let mut sequence = b"\x1b[".to_vec();
        sequence.resize(8191, b'0');
        sequence.push(b'm');
        assert_eq!(filter.feed(&sequence).as_bytes(), sequence);
        let mut oversized = b"\x1b[".to_vec();
        oversized.resize(8192, b'0');
        assert!(filter.feed(&oversized).is_empty());
        assert_eq!(filter.feed(b"mtext"), "text");
    }
    #[test]
    fn application_strings_never_reach_either_parser_at_any_partition() {
        for sequence in [
            "\x1b]52;c;YXR0YWNr\x07",
            "\x1b]8;;https://evil.test\x1b\\",
            "\x1b]4;1;rgb:ff/00/00\x07",
            "\x1b]10;red\x07",
            "\x1b]11;red\x07",
            "\x1b]0;title\x07",
            "\x1bPdata\x1b\\",
            "\x1b_data\x1b\\",
            "\x1b^data\x1b\\",
            "\x1bXdata\x1b\\",
            "\u{9d}8;;https://evil.test\u{9c}",
        ] {
            for split in 0..=sequence.len() {
                let mut filter = Filter::default();
                let mut output = filter.feed(&sequence.as_bytes()[..split]).into_owned();
                output.push_str(&filter.feed(&sequence.as_bytes()[split..]));
                output.push_str(&filter.feed(b"visible"));
                assert_eq!(output, "visible", "sequence {sequence:?}, split {split}");
            }
        }
    }

    #[test]
    fn eight_kib_chunk_boundaries_preserve_utf8_cjk_width_csi_and_osc_screen_equivalence() {
        // Build a >20 KiB payload placing 3-byte CJK, 4-byte emoji, CJK right-margin wrap,
        // CSI SGR + cursor positioning, and OSC title discard right across 8192-byte boundaries.
        let mut payload = Vec::new();
        payload.extend_from_slice(&vec![b'A'; 8190]);
        // 3-byte CJK char ("中") straddling 8192 boundary (2 bytes before, 1 byte after).
        payload.extend_from_slice("中文宽字符边界😀🚀".as_bytes());
        // Pad to place a CSI sequence across the next 8192 boundary.
        while payload.len() < 16381 {
            payload.push(b'b');
        }
        payload.extend_from_slice(b"\x1b[38;5;196;1mRED\x1b[0m");
        // Place an OSC string across the 24576 boundary.
        while payload.len() < 24573 {
            payload.push(b'c');
        }
        payload.extend_from_slice(b"\x1b]0;hidden-title-across-8k\x07\r\n");
        // Exercise CJK double-width wrap on a narrow 10-column screen ("123456789" + "界" wraps cleanly).
        payload.extend_from_slice("123456789界尾🚀\r\n\x1b[2;1Hrow2-ok".as_bytes());

        let run = |chunk_size: usize| -> (String, (u16, u16)) {
            let mut filter = Filter::default();
            let mut parser = vt100::Parser::new(24, 10, 1000);
            for chunk in payload.chunks(chunk_size) {
                let cleaned = filter.feed(chunk);
                parser.process(cleaned.as_bytes());
            }
            (
                parser.screen().contents(),
                parser.screen().cursor_position(),
            )
        };

        let whole = run(payload.len());
        assert!(!whole.0.contains("hidden-title-across-8k"));
        assert!(whole.0.contains("界尾🚀"));
        assert!(whole.0.contains("row2-ok"));
        for chunk_size in [1, 7, 1024, 8191, 8192, 8193] {
            assert_eq!(
                run(chunk_size),
                whole,
                "screen diverged at chunk_size={chunk_size}"
            );
        }
    }
}
