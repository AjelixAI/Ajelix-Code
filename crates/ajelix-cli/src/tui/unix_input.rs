#![cfg_attr(not(unix), allow(dead_code))]
//! High-compatibility Unix / SSH terminal input parser.
//!
//! Enables `Shift+Enter`, `Ctrl+Enter`, `Alt+Enter`, and multiline paste across
//! modern and legacy terminal emulators (Windows Terminal, MobaXterm, PuTTY,
//! MinTTY, xterm, tmux, Kitty, WezTerm, Ghostty, Alacritty, iTerm2, VS Code):
//! - Kitty / Fixterms `CSI u`: `\x1b[13;2u`, `\x1b[13;2:1u`, `\x1b[13;5u`
//! - xterm `modifyOtherKeys`: `\x1b[27;2;13~`, `\x1b[27;5;13~`, `\x1b[27;3;13~`
//!   (dropped by `crossterm 0.28.1` because keycode `27` is missing in its CSI `~` table)
//! - rxvt / modified tilde: `\x1b[13;2~`, `\x1b[13;5~`
//! - Bracketed paste: `\x1b[200~ ... \x1b[201~`

use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

#[derive(Default)]
pub struct UnixInputParser {
    buf: Vec<u8>,
    in_paste: bool,
    paste_buf: Vec<u8>,
}

impl UnixInputParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed newly read raw TTY bytes and extract all complete `Event`s.
    /// Pass `flush_pending_esc = true` after an idle poll tick (~35ms) with no
    /// new bytes so a standalone `Esc` (`0x1B`) or incomplete sequence flushes.
    pub fn feed(&mut self, incoming: &[u8], flush_pending_esc: bool) -> Vec<Event> {
        if !incoming.is_empty() {
            self.buf.extend_from_slice(incoming);
        }
        let mut out = Vec::new();

        loop {
            if self.in_paste {
                if let Some(end_pos) = find_subsequence(&self.buf, PASTE_END) {
                    self.paste_buf.extend_from_slice(&self.buf[..end_pos]);
                    self.buf.drain(..end_pos + PASTE_END.len());
                    self.in_paste = false;
                    let pasted = String::from_utf8_lossy(&self.paste_buf).into_owned();
                    self.paste_buf.clear();
                    out.push(Event::Paste(pasted));
                    continue;
                } else {
                    // Keep up to `PASTE_END.len() - 1` trailing bytes in `self.buf`
                    // in case `\x1b[201~` splits across two `read()` calls.
                    let keep = (PASTE_END.len() - 1).min(self.buf.len());
                    let take = self.buf.len() - keep;
                    if take > 0 {
                        self.paste_buf.extend_from_slice(&self.buf[..take]);
                        self.buf.drain(..take);
                    }
                    break;
                }
            }

            if self.buf.is_empty() {
                break;
            }

            if self.buf.starts_with(PASTE_START) {
                self.buf.drain(..PASTE_START.len());
                self.in_paste = true;
                continue;
            }

            // Unbracketed large multiline paste fallback (e.g. legacy SSH client without `?2004h`):
            // if >= 32 bytes arrive in one chunk with no ESC sequences and embedded CR/LF
            // followed by more text, deliver as `Event::Paste` so it doesn't auto-submit mid-paste.
            if !incoming.is_empty()
                && self.buf.len() >= 32
                && !self.buf.contains(&0x1b)
                && has_interior_newline(&self.buf)
            {
                let text = String::from_utf8_lossy(&self.buf).into_owned();
                self.buf.clear();
                out.push(Event::Paste(text));
                break;
            }

            match parse_one(&self.buf, flush_pending_esc) {
                ParseStep::NeedMore => break,
                ParseStep::Skip(n) => {
                    self.buf.drain(..n.min(self.buf.len()));
                }
                ParseStep::Emit(n, ev) => {
                    self.buf.drain(..n.min(self.buf.len()));
                    out.push(ev);
                }
            }
        }

        out
    }
}

enum ParseStep {
    NeedMore,
    Skip(usize),
    Emit(usize, Event),
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn has_interior_newline(buf: &[u8]) -> bool {
    if let Some(pos) = buf.iter().position(|&b| b == b'\r' || b == b'\n') {
        // Must have non-newline text after the first CR/LF
        buf[pos + 1..].iter().any(|&b| b != b'\r' && b != b'\n')
    } else {
        false
    }
}

fn key_ev(code: KeyCode, modifiers: KeyModifiers) -> Event {
    Event::Key(KeyEvent::new_with_kind(code, modifiers, KeyEventKind::Press))
}

fn decode_xterm_modifiers(param: u32) -> KeyModifiers {
    let bits = param.saturating_sub(1);
    let mut m = KeyModifiers::empty();
    if bits & 1 != 0 {
        m |= KeyModifiers::SHIFT;
    }
    if bits & 2 != 0 {
        m |= KeyModifiers::ALT;
    }
    if bits & 4 != 0 {
        m |= KeyModifiers::CONTROL;
    }
    if bits & 8 != 0 {
        m |= KeyModifiers::SUPER;
    }
    m
}

fn parse_one(buf: &[u8], flush_pending_esc: bool) -> ParseStep {
    let b0 = buf[0];
    if b0 == 0x1b {
        if buf.len() == 1 {
            return if flush_pending_esc {
                ParseStep::Emit(1, key_ev(KeyCode::Esc, KeyModifiers::NONE))
            } else {
                ParseStep::NeedMore
            };
        }
        match buf[1] {
            b'[' => return parse_csi(buf, flush_pending_esc),
            b'O' => return parse_ss3(buf, flush_pending_esc),
            b']' | b'P' | b'^' | b'_' => return skip_string_sequence(buf, flush_pending_esc),
            0x1b => {
                // Double ESC (`\x1b\x1b...`): if followed by CSI/SS3, e.g. Alt+Arrow `\x1b\x1b[A`
                if buf.len() >= 3 && (buf[2] == b'[' || buf[2] == b'O') {
                    match parse_one(&buf[1..], flush_pending_esc) {
                        ParseStep::NeedMore => return ParseStep::NeedMore,
                        ParseStep::Skip(n) => return ParseStep::Skip(1 + n),
                        ParseStep::Emit(n, Event::Key(mut k)) => {
                            k.modifiers |= KeyModifiers::ALT;
                            return ParseStep::Emit(1 + n, Event::Key(k));
                        }
                        ParseStep::Emit(n, other) => return ParseStep::Emit(1 + n, other),
                    }
                }
                return ParseStep::Emit(1, key_ev(KeyCode::Esc, KeyModifiers::NONE));
            }
            b'\r' | b'\n' => {
                return ParseStep::Emit(2, key_ev(KeyCode::Enter, KeyModifiers::ALT));
            }
            0x7f | 0x08 => {
                return ParseStep::Emit(2, key_ev(KeyCode::Backspace, KeyModifiers::ALT));
            }
            b'\t' => {
                return ParseStep::Emit(2, key_ev(KeyCode::Tab, KeyModifiers::ALT));
            }
            c @ 0x01..=0x1a => {
                let ch = (c - 1 + b'a') as char;
                return ParseStep::Emit(
                    2,
                    key_ev(KeyCode::Char(ch), KeyModifiers::CONTROL | KeyModifiers::ALT),
                );
            }
            _ => {
                // Alt + UTF-8 character (e.g. `Alt+V`, `Alt+X`)
                return match decode_utf8_prefix(&buf[1..], flush_pending_esc) {
                    Utf8Step::NeedMore => ParseStep::NeedMore,
                    Utf8Step::Invalid(n) => ParseStep::Skip(1 + n),
                    Utf8Step::Char(n, ch) => {
                        let mut mods = KeyModifiers::ALT;
                        if ch.is_uppercase() {
                            mods |= KeyModifiers::SHIFT;
                        }
                        ParseStep::Emit(1 + n, key_ev(KeyCode::Char(ch), mods))
                    }
                };
            }
        }
    }

    match b0 {
        b'\r' => ParseStep::Emit(1, key_ev(KeyCode::Enter, KeyModifiers::NONE)),
        // In raw mode, plain Enter is always CR (`0x0D`). LF (`0x0A`) arrives on
        // `Ctrl+J` or when terminals like MobaXterm/PuTTY send LF for `Ctrl+Enter`/`Shift+Enter`.
        b'\n' => ParseStep::Emit(1, key_ev(KeyCode::Char('j'), KeyModifiers::CONTROL)),
        b'\t' => ParseStep::Emit(1, key_ev(KeyCode::Tab, KeyModifiers::NONE)),
        0x7f | 0x08 => ParseStep::Emit(1, key_ev(KeyCode::Backspace, KeyModifiers::NONE)),
        0x00 => ParseStep::Emit(1, key_ev(KeyCode::Char(' '), KeyModifiers::CONTROL)),
        c @ 0x01..=0x1a => {
            let ch = (c - 1 + b'a') as char;
            ParseStep::Emit(1, key_ev(KeyCode::Char(ch), KeyModifiers::CONTROL))
        }
        0x1c..=0x1f => ParseStep::Skip(1),
        _ => match decode_utf8_prefix(buf, flush_pending_esc) {
            Utf8Step::NeedMore => ParseStep::NeedMore,
            Utf8Step::Invalid(n) => ParseStep::Skip(n),
            Utf8Step::Char(n, ch) => {
                let mods = if ch.is_uppercase() {
                    KeyModifiers::SHIFT
                } else {
                    KeyModifiers::NONE
                };
                ParseStep::Emit(n, key_ev(KeyCode::Char(ch), mods))
            }
        },
    }
}

fn skip_string_sequence(buf: &[u8], flush_pending_esc: bool) -> ParseStep {
    // OSC/DCS/APC ends at BEL (0x07) or ST (`\x1b\\`)
    for i in 2..buf.len() {
        if buf[i] == 0x07 {
            return ParseStep::Skip(i + 1);
        }
        if buf[i] == 0x1b && i + 1 < buf.len() && buf[i + 1] == b'\\' {
            return ParseStep::Skip(i + 2);
        }
    }
    if flush_pending_esc || buf.len() > 4096 {
        ParseStep::Skip(buf.len())
    } else {
        ParseStep::NeedMore
    }
}

fn parse_ss3(buf: &[u8], flush_pending_esc: bool) -> ParseStep {
    if buf.len() < 3 {
        return if flush_pending_esc {
            ParseStep::Skip(buf.len())
        } else {
            ParseStep::NeedMore
        };
    }
    let ev = match buf[2] {
        b'A' => key_ev(KeyCode::Up, KeyModifiers::NONE),
        b'B' => key_ev(KeyCode::Down, KeyModifiers::NONE),
        b'C' => key_ev(KeyCode::Right, KeyModifiers::NONE),
        b'D' => key_ev(KeyCode::Left, KeyModifiers::NONE),
        b'H' => key_ev(KeyCode::Home, KeyModifiers::NONE),
        b'F' => key_ev(KeyCode::End, KeyModifiers::NONE),
        b'M' => key_ev(KeyCode::Enter, KeyModifiers::NONE),
        b'X' => key_ev(KeyCode::Char('='), KeyModifiers::NONE),
        v @ b'P'..=b'S' => key_ev(KeyCode::F(1 + v - b'P'), KeyModifiers::NONE),
        b'a' => key_ev(KeyCode::Up, KeyModifiers::CONTROL),
        b'b' => key_ev(KeyCode::Down, KeyModifiers::CONTROL),
        b'c' => key_ev(KeyCode::Right, KeyModifiers::CONTROL),
        b'd' => key_ev(KeyCode::Left, KeyModifiers::CONTROL),
        _ => return ParseStep::Skip(3),
    };
    ParseStep::Emit(3, ev)
}

fn parse_csi(buf: &[u8], flush_pending_esc: bool) -> ParseStep {
    // Legacy X10 mouse: `\x1b[M` + 3 raw bytes
    if buf.len() >= 3 && buf[2] == b'M' {
        if buf.len() < 6 {
            return if flush_pending_esc {
                ParseStep::Skip(buf.len())
            } else {
                ParseStep::NeedMore
            };
        }
        let cb = buf[3].saturating_sub(32);
        let col = u16::from(buf[4].saturating_sub(33));
        let row = u16::from(buf[5].saturating_sub(33));
        return match cb & 0b0100_0011 {
            64 => ParseStep::Emit(
                6,
                Event::Mouse(MouseEvent {
                    kind: MouseEventKind::ScrollUp,
                    column: col,
                    row,
                    modifiers: KeyModifiers::NONE,
                }),
            ),
            65 => ParseStep::Emit(
                6,
                Event::Mouse(MouseEvent {
                    kind: MouseEventKind::ScrollDown,
                    column: col,
                    row,
                    modifiers: KeyModifiers::NONE,
                }),
            ),
            _ => ParseStep::Skip(6),
        };
    }

    // Linux console `CSI [ A..E` -> F1..F5
    if buf.len() >= 3 && buf[2] == b'[' {
        if buf.len() < 4 {
            return if flush_pending_esc {
                ParseStep::Skip(buf.len())
            } else {
                ParseStep::NeedMore
            };
        }
        if (b'A'..=b'E').contains(&buf[3]) {
            return ParseStep::Emit(4, key_ev(KeyCode::F(1 + buf[3] - b'A'), KeyModifiers::NONE));
        }
        return ParseStep::Skip(4);
    }

    // Standard ECMA-48 CSI: `\x1b[` + parameter/intermediate bytes (`0x20..=0x3F`) + final byte (`0x40..=0x7E`)
    let mut final_idx = None;
    for (i, &b) in buf.iter().enumerate().skip(2) {
        if (0x40..=0x7e).contains(&b) {
            final_idx = Some(i);
            break;
        }
        if !(0x20..=0x3f).contains(&b) {
            // Malformed CSI sequence
            return ParseStep::Skip(i);
        }
    }

    let Some(end) = final_idx else {
        return if flush_pending_esc || buf.len() > 256 {
            ParseStep::Skip(buf.len())
        } else {
            ParseStep::NeedMore
        };
    };

    let total_len = end + 1;
    let final_byte = buf[end];
    let params = match std::str::from_utf8(&buf[2..end]) {
        Ok(s) => s,
        Err(_) => return ParseStep::Skip(total_len),
    };

    // Terminal query/capability responses (`CSI ? ... u`, `CSI ? ... c`, `CSI > ... c`)
    if params.starts_with('?') || params.starts_with('>') {
        return ParseStep::Skip(total_len);
    }

    // SGR Mouse (`CSI < btn ; x ; y M/m`)
    if let Some(sgr) = params.strip_prefix('<') {
        if final_byte == b'M' {
            let mut it = sgr.split(';');
            let btn: u16 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
            let col: u16 = it
                .next()
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(1)
                .saturating_sub(1);
            let row: u16 = it
                .next()
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(1)
                .saturating_sub(1);
            if btn == 64 {
                return ParseStep::Emit(
                    total_len,
                    Event::Mouse(MouseEvent {
                        kind: MouseEventKind::ScrollUp,
                        column: col,
                        row,
                        modifiers: KeyModifiers::NONE,
                    }),
                );
            } else if btn == 65 {
                return ParseStep::Emit(
                    total_len,
                    Event::Mouse(MouseEvent {
                        kind: MouseEventKind::ScrollDown,
                        column: col,
                        row,
                        modifiers: KeyModifiers::NONE,
                    }),
                );
            }
        }
        return ParseStep::Skip(total_len);
    }

    match final_byte {
        b'u' => match decode_csi_u(params) {
            Some(ev) => ParseStep::Emit(total_len, ev),
            None => ParseStep::Skip(total_len),
        },
        b'~' => match decode_csi_tilde(params) {
            Some(ev) => ParseStep::Emit(total_len, ev),
            None => ParseStep::Skip(total_len),
        },
        b'A'..=b'D' | b'F' | b'H' | b'P'..=b'S' | b'Z' | b'a'..=b'd' => {
            match decode_csi_letter(params, final_byte) {
                Some(ev) => ParseStep::Emit(total_len, ev),
                None => ParseStep::Skip(total_len),
            }
        }
        b'$' => {
            // rxvt shifted special keys (`\x1b[5$` PageUp+Shift, `\x1b[6$` PageDown+Shift, etc.)
            let num: u32 = params.parse().unwrap_or(0);
            let code = match num {
                1 | 7 => Some(KeyCode::Home),
                2 => Some(KeyCode::Insert),
                3 => Some(KeyCode::Delete),
                4 | 8 => Some(KeyCode::End),
                5 => Some(KeyCode::PageUp),
                6 => Some(KeyCode::PageDown),
                _ => None,
            };
            match code {
                Some(c) => ParseStep::Emit(total_len, key_ev(c, KeyModifiers::SHIFT)),
                None => ParseStep::Skip(total_len),
            }
        }
        b'^' => {
            // rxvt ctrl special keys (`\x1b[5^`, etc.)
            let num: u32 = params.parse().unwrap_or(0);
            let code = match num {
                1 | 7 => Some(KeyCode::Home),
                2 => Some(KeyCode::Insert),
                3 => Some(KeyCode::Delete),
                4 | 8 => Some(KeyCode::End),
                5 => Some(KeyCode::PageUp),
                6 => Some(KeyCode::PageDown),
                _ => None,
            };
            match code {
                Some(c) => ParseStep::Emit(total_len, key_ev(c, KeyModifiers::CONTROL)),
                None => ParseStep::Skip(total_len),
            }
        }
        _ => ParseStep::Skip(total_len),
    }
}

/// Decodes Kitty / Fixterms `CSI u`:
/// `CSI unicode-key[:shifted[:base]] [; modifiers[:event-type] [; text]] u`
fn decode_csi_u(params: &str) -> Option<Event> {
    let mut parts = params.split(';');
    let key_part = parts.next()?;
    let mut key_sub = key_part.split(':');
    let codepoint: u32 = key_sub.next()?.parse().ok()?;
    let shifted_cp: Option<u32> = key_sub.next().and_then(|s| s.parse().ok());

    let (mut modifiers, event_kind) = parse_mod_and_event_kind(parts.next());
    if event_kind == 3 {
        // Ignore key-release events
        return None;
    }

    // Standalone modifier press (`LeftShift`..`IsoLevel5Shift`)
    if (57441..=57454).contains(&codepoint) {
        return None;
    }

    let code = match codepoint {
        13 | 10 | 57414 => KeyCode::Enter,
        9 => {
            if modifiers.contains(KeyModifiers::SHIFT) {
                KeyCode::BackTab
            } else {
                KeyCode::Tab
            }
        }
        27 => KeyCode::Esc,
        127 | 8 => KeyCode::Backspace,
        57348 | 57425 => KeyCode::Insert,
        57349 | 57426 => KeyCode::Delete,
        57350 | 57417 => KeyCode::Left,
        57351 | 57418 => KeyCode::Right,
        57352 | 57419 => KeyCode::Up,
        57353 | 57420 => KeyCode::Down,
        57354 | 57421 => KeyCode::PageUp,
        57355 | 57422 => KeyCode::PageDown,
        57356 | 57423 => KeyCode::Home,
        57357 | 57424 => KeyCode::End,
        cp @ 57364..=57398 => KeyCode::F((cp - 57363) as u8),
        cp @ 57399..=57408 => KeyCode::Char((b'0' + (cp - 57399) as u8) as char),
        57409 => KeyCode::Char('.'),
        57410 => KeyCode::Char('/'),
        57411 => KeyCode::Char('*'),
        57412 => KeyCode::Char('-'),
        57413 => KeyCode::Char('+'),
        57415 => KeyCode::Char('='),
        57416 => KeyCode::Char(','),
        cp => {
            let mut ch = char::from_u32(cp)?;
            if modifiers.contains(KeyModifiers::SHIFT)
                && !modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                if let Some(sc) = shifted_cp.and_then(char::from_u32) {
                    ch = sc;
                    modifiers.remove(KeyModifiers::SHIFT);
                } else if ch.is_ascii_lowercase() {
                    ch = ch.to_ascii_uppercase();
                }
            }
            KeyCode::Char(ch)
        }
    };

    Some(key_ev(code, modifiers))
}

/// Decodes xterm `modifyOtherKeys` (`CSI 27 ; mod ; keycode ~`), rxvt modified
/// tilde (`CSI 13 ; mod ~`), and standard special keys (`CSI 3 ~`, `CSI 5;2 ~`, etc.).
fn decode_csi_tilde(params: &str) -> Option<Event> {
    let mut parts = params.split(';');
    let first: u32 = parts.next()?.parse().ok()?;

    if first == 27 {
        // xterm `modifyOtherKeys`: `\x1b[27;<mod>;<keycode>~`
        let (mut modifiers, event_kind) = parse_mod_and_event_kind(parts.next());
        if event_kind == 3 {
            return None;
        }
        let keycode: u32 = parts.next()?.split(':').next()?.parse().ok()?;
        let code = match keycode {
            13 | 10 => KeyCode::Enter,
            9 => {
                if modifiers.contains(KeyModifiers::SHIFT) {
                    KeyCode::BackTab
                } else {
                    KeyCode::Tab
                }
            }
            27 => KeyCode::Esc,
            127 | 8 => KeyCode::Backspace,
            cp => {
                let mut ch = char::from_u32(cp)?;
                if modifiers == KeyModifiers::SHIFT && ch.is_ascii_lowercase() {
                    ch = ch.to_ascii_uppercase();
                } else if modifiers == KeyModifiers::SHIFT && !ch.is_control() {
                    modifiers.remove(KeyModifiers::SHIFT);
                }
                KeyCode::Char(ch)
            }
        };
        return Some(key_ev(code, modifiers));
    }

    let (modifiers, event_kind) = parse_mod_and_event_kind(parts.next());
    if event_kind == 3 {
        return None;
    }

    let code = match first {
        1 | 7 => KeyCode::Home,
        2 => KeyCode::Insert,
        3 => KeyCode::Delete,
        4 | 8 => KeyCode::End,
        5 => KeyCode::PageUp,
        6 => KeyCode::PageDown,
        13 | 10 => KeyCode::Enter,
        v @ 11..=15 => KeyCode::F((v - 10) as u8),
        v @ 17..=21 => KeyCode::F((v - 11) as u8),
        v @ 23..=26 => KeyCode::F((v - 12) as u8),
        v @ 28..=29 => KeyCode::F((v - 15) as u8),
        v @ 31..=34 => KeyCode::F((v - 17) as u8),
        _ => return None,
    };

    Some(key_ev(code, modifiers))
}

fn decode_csi_letter(params: &str, final_byte: u8) -> Option<Event> {
    if (b'a'..=b'd').contains(&final_byte) {
        let code = match final_byte {
            b'a' => KeyCode::Up,
            b'b' => KeyCode::Down,
            b'c' => KeyCode::Right,
            _ => KeyCode::Left,
        };
        return Some(key_ev(code, KeyModifiers::SHIFT));
    }
    if final_byte == b'Z' {
        return Some(key_ev(KeyCode::BackTab, KeyModifiers::SHIFT));
    }

    let mut parts = params.split(';');
    let _first = parts.next();
    let (modifiers, event_kind) = parse_mod_and_event_kind(parts.next());
    if event_kind == 3 {
        return None;
    }

    let code = match final_byte {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'F' => KeyCode::End,
        b'H' => KeyCode::Home,
        b'P' => KeyCode::F(1),
        b'Q' => KeyCode::F(2),
        b'R' => {
            // Bare `CSI row ; col R` with no modifier might be a cursor position report;
            // F3 is `CSI R` (empty params) or `CSI 1 ; mod R`.
            if !params.is_empty() && !params.starts_with("1;") {
                return None;
            }
            KeyCode::F(3)
        }
        b'S' => KeyCode::F(4),
        _ => return None,
    };

    Some(key_ev(code, modifiers))
}

fn parse_mod_and_event_kind(raw: Option<&str>) -> (KeyModifiers, u8) {
    let Some(s) = raw.filter(|s| !s.is_empty()) else {
        return (KeyModifiers::NONE, 1);
    };
    let mut sub = s.split(':');
    let mod_num: u32 = sub.next().and_then(|v| v.parse().ok()).unwrap_or(1);
    let kind: u8 = sub.next().and_then(|v| v.parse().ok()).unwrap_or(1);
    (decode_xterm_modifiers(mod_num), kind)
}

enum Utf8Step {
    NeedMore,
    Invalid(usize),
    Char(usize, char),
}

fn decode_utf8_prefix(buf: &[u8], flush_incomplete: bool) -> Utf8Step {
    let b0 = buf[0];
    let needed = if b0 < 0x80 {
        1
    } else if (b0 & 0b1110_0000) == 0b1100_0000 {
        2
    } else if (b0 & 0b1111_0000) == 0b1110_0000 {
        3
    } else if (b0 & 0b1111_1000) == 0b1111_0000 {
        4
    } else {
        return Utf8Step::Invalid(1);
    };

    if buf.len() < needed {
        return if flush_incomplete {
            Utf8Step::Invalid(buf.len())
        } else {
            Utf8Step::NeedMore
        };
    }

    match std::str::from_utf8(&buf[..needed]) {
        Ok(s) => match s.chars().next() {
            Some(ch) => Utf8Step::Char(needed, ch),
            None => Utf8Step::Invalid(1),
        },
        Err(_) => Utf8Step::Invalid(1),
    }
}

/// Spawns the dedicated Unix TTY input reader thread on `STDIN_FILENO` (or `/dev/tty`),
/// checking terminal window resizes automatically and pausing cleanly whenever
/// `input_paused` is raised for `$EDITOR`.
#[cfg(unix)]
pub fn spawn_unix_input_thread(
    term_tx: tokio::sync::mpsc::UnboundedSender<Event>,
    input_stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    input_paused: std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    use std::os::unix::io::AsRawFd;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    std::thread::spawn(move || {
        let dev_tty = if unsafe { libc::isatty(libc::STDIN_FILENO) == 1 } {
            None
        } else {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")
                .ok()
        };
        let fd = dev_tty
            .as_ref()
            .map(|f| f.as_raw_fd())
            .unwrap_or(libc::STDIN_FILENO);

        let mut parser = UnixInputParser::new();
        let mut raw_buf = [0u8; 4096];
        let mut last_size = crossterm::terminal::size().unwrap_or((80, 24));

        while !input_stop.load(Ordering::Relaxed) {
            if input_paused.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(30));
                continue;
            }

            if let Ok(sz) = crossterm::terminal::size() {
                if sz != last_size {
                    last_size = sz;
                    if term_tx.send(Event::Resize(sz.0, sz.1)).is_err() {
                        break;
                    }
                }
            }

            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let poll_rc = unsafe { libc::poll(&mut pfd, 1, 35) };
            if input_paused.load(Ordering::Acquire) {
                continue;
            }

            if poll_rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
                let n = unsafe {
                    libc::read(fd, raw_buf.as_mut_ptr() as *mut libc::c_void, raw_buf.len())
                };
                if n > 0 {
                    for ev in parser.feed(&raw_buf[..n as usize], false) {
                        if term_tx.send(ev).is_err() {
                            return;
                        }
                    }
                }
            } else if poll_rc == 0 {
                // Idle timeout: flush any pending standalone `Esc` (`0x1b`)
                for ev in parser.feed(&[], true) {
                    if term_tx.send(ev).is_err() {
                        return;
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_shift_enter_across_kitty_csiu_modify_other_keys_and_rxvt() {
        let mut p = UnixInputParser::new();

        // 1. Kitty / Fixterms CSI-u: `\x1b[13;2u` and `\x1b[13;2:1u`
        let evs = p.feed(b"\x1b[13;2u", false);
        assert_eq!(evs, vec![key_ev(KeyCode::Enter, KeyModifiers::SHIFT)]);

        let evs = p.feed(b"\x1b[13;2:1u", false);
        assert_eq!(evs, vec![key_ev(KeyCode::Enter, KeyModifiers::SHIFT)]);

        // Ignore Kitty key-release (`:3u`)
        let evs = p.feed(b"\x1b[13;2:3u", false);
        assert!(evs.is_empty());

        // 2. xterm / MobaXterm / MinTTY `modifyOtherKeys`: `\x1b[27;2;13~` (Shift+Enter) & `\x1b[27;5;13~` (Ctrl+Enter)
        let evs = p.feed(b"\x1b[27;2;13~", false);
        assert_eq!(evs, vec![key_ev(KeyCode::Enter, KeyModifiers::SHIFT)]);

        let evs = p.feed(b"\x1b[27;5;13~", false);
        assert_eq!(evs, vec![key_ev(KeyCode::Enter, KeyModifiers::CONTROL)]);

        // 3. rxvt / modified tilde: `\x1b[13;2~`
        let evs = p.feed(b"\x1b[13;2~", false);
        assert_eq!(evs, vec![key_ev(KeyCode::Enter, KeyModifiers::SHIFT)]);

        // 4. Alt+Enter (`\x1b\r` and `\x1b\n`)
        let evs = p.feed(b"\x1b\r", false);
        assert_eq!(evs, vec![key_ev(KeyCode::Enter, KeyModifiers::ALT)]);

        // 5. Raw LF (`0x0A`) from Ctrl+Enter / Ctrl+J vs plain CR (`0x0D`) Enter
        let evs = p.feed(b"\n", false);
        assert_eq!(evs, vec![key_ev(KeyCode::Char('j'), KeyModifiers::CONTROL)]);

        let evs = p.feed(b"\r", false);
        assert_eq!(evs, vec![key_ev(KeyCode::Enter, KeyModifiers::NONE)]);
    }

    #[test]
    fn parses_bracketed_paste_and_ignores_terminal_capability_replies() {
        let mut p = UnixInputParser::new();

        // Kitty flags reply `\x1b[?1u` + DA1 `\x1b[?62;4c` should be silently consumed
        assert!(p.feed(b"\x1b[?1u\x1b[?62;4c", false).is_empty());

        // Bracketed paste split across two `read()` chunks
        assert!(p.feed(b"\x1b[200~line 1\rline ", false).is_empty());
        let evs = p.feed(b"2\r\nline 3\x1b[201~", false);
        assert_eq!(evs, vec![Event::Paste("line 1\rline 2\r\nline 3".to_string())]);
    }

    #[test]
    fn distinguishes_standalone_esc_from_alt_v_and_backtab() {
        let mut p = UnixInputParser::new();

        // Standalone Esc waits for idle flush
        assert!(p.feed(b"\x1b", false).is_empty());
        assert_eq!(p.feed(&[], true), vec![key_ev(KeyCode::Esc, KeyModifiers::NONE)]);

        // Alt+v
        assert_eq!(
            p.feed(b"\x1bv", false),
            vec![key_ev(KeyCode::Char('v'), KeyModifiers::ALT)]
        );

        // Shift+Tab (`\x1b[Z` and `\x1b[27;2;9~`)
        assert_eq!(
            p.feed(b"\x1b[Z", false),
            vec![key_ev(KeyCode::BackTab, KeyModifiers::SHIFT)]
        );
        assert_eq!(
            p.feed(b"\x1b[27;2;9~", false),
            vec![key_ev(KeyCode::BackTab, KeyModifiers::SHIFT)]
        );
    }
}
