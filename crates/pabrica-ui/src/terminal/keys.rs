//! Turns GPUI keystrokes and pasted text into the bytes an xterm-compatible program expects.

use gpui::Keystroke;

/// What a keystroke means to the terminal view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Send these bytes to the program.
    Send(Vec<u8>),
    Copy,
    Paste,
    /// Give focus back to the app.
    Release,
    /// Ctrl+\: the first half of Ctrl+\ Ctrl+N, which gives focus back (Neovim's terminal keys).
    ReleasePrefix,
    ScrollPageUp,
    ScrollPageDown,
    /// Not for the terminal; let the app handle it.
    Ignore,
}

/// Maps a keystroke to an action. `app_cursor` is DECCKM (application cursor keys).
pub fn key_action(k: &Keystroke, app_cursor: bool) -> KeyAction {
    let m = &k.modifiers;
    let key = k.key.as_str();
    if m.control && m.shift && !m.alt {
        match key {
            "c" => return KeyAction::Copy,
            "v" => return KeyAction::Paste,
            "escape" => return KeyAction::Release,
            _ => {}
        }
    }
    // The app's own tabs, as in Windows Terminal; programs would only see a plain Tab.
    if m.control && !m.alt && key == "tab" {
        return KeyAction::Ignore;
    }
    if m.control && !m.shift && !m.alt && key == "\\" {
        return KeyAction::ReleasePrefix;
    }
    if m.shift && !m.control && !m.alt {
        match key {
            "insert" => return KeyAction::Paste,
            "pageup" => return KeyAction::ScrollPageUp,
            "pagedown" => return KeyAction::ScrollPageDown,
            _ => {}
        }
    }
    match encode_key(k, app_cursor) {
        Some(bytes) => KeyAction::Send(bytes),
        None => KeyAction::Ignore,
    }
}

/// xterm encoding of one keystroke, or `None` for keys the terminal does not take.
pub fn encode_key(k: &Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let m = &k.modifiers;
    if m.platform {
        return None;
    }
    // xterm's modifier parameter: 1 + shift + 2*alt + 4*ctrl.
    let modp = 1 + u8::from(m.shift) + 2 * u8::from(m.alt) + 4 * u8::from(m.control);
    let csi = |final_byte: char| -> Vec<u8> {
        if modp > 1 {
            format!("\x1b[1;{modp}{final_byte}").into_bytes()
        } else if app_cursor {
            format!("\x1bO{final_byte}").into_bytes()
        } else {
            format!("\x1b[{final_byte}").into_bytes()
        }
    };
    let ss3 = |final_byte: char| -> Vec<u8> {
        if modp > 1 {
            format!("\x1b[1;{modp}{final_byte}").into_bytes()
        } else {
            format!("\x1bO{final_byte}").into_bytes()
        }
    };
    let tilde = |n: u8| -> Vec<u8> {
        if modp > 1 {
            format!("\x1b[{n};{modp}~").into_bytes()
        } else {
            format!("\x1b[{n}~").into_bytes()
        }
    };
    let alt_prefix = |mut b: Vec<u8>| -> Vec<u8> {
        if m.alt {
            b.insert(0, 0x1b);
        }
        b
    };

    let named = match k.key.as_str() {
        "up" => Some(csi('A')),
        "down" => Some(csi('B')),
        "right" => Some(csi('C')),
        "left" => Some(csi('D')),
        "home" => Some(csi('H')),
        "end" => Some(csi('F')),
        "insert" => Some(tilde(2)),
        "delete" => Some(tilde(3)),
        "pageup" => Some(tilde(5)),
        "pagedown" => Some(tilde(6)),
        "f1" => Some(ss3('P')),
        "f2" => Some(ss3('Q')),
        "f3" => Some(ss3('R')),
        "f4" => Some(ss3('S')),
        "f5" => Some(tilde(15)),
        "f6" => Some(tilde(17)),
        "f7" => Some(tilde(18)),
        "f8" => Some(tilde(19)),
        "f9" => Some(tilde(20)),
        "f10" => Some(tilde(21)),
        "f11" => Some(tilde(23)),
        "f12" => Some(tilde(24)),
        // Shift+Enter is a newline in Claude Code's prompt, which reads it as Alt+Enter.
        "enter" if m.shift => Some(b"\x1b\r".to_vec()),
        "enter" => Some(alt_prefix(b"\r".to_vec())),
        "tab" if m.shift => Some(b"\x1b[Z".to_vec()),
        "tab" => Some(alt_prefix(b"\t".to_vec())),
        "escape" => Some(b"\x1b".to_vec()),
        "backspace" if m.control => Some(alt_prefix(vec![0x08])),
        "backspace" => Some(alt_prefix(vec![0x7f])),
        "space" if m.control => Some(alt_prefix(vec![0])),
        _ => None,
    };
    if named.is_some() {
        return named;
    }

    // AltGr on Windows arrives as Ctrl+Alt with the composed character.
    let altgr = m.control && m.alt && k.key_char.is_some();
    if m.control && !altgr {
        return ctrl_byte(&k.key).map(|b| alt_prefix(vec![b]));
    }
    let text = match &k.key_char {
        Some(c) => c.clone(),
        None if k.key == "space" => " ".into(),
        None if k.key.chars().count() == 1 => k.key.clone(),
        None => return None,
    };
    if m.alt && !altgr {
        return Some(alt_prefix(text.into_bytes()));
    }
    Some(text.into_bytes())
}

/// The C0 byte for Ctrl plus `key`, e.g. Ctrl+C is 0x03.
fn ctrl_byte(key: &str) -> Option<u8> {
    let mut chars = key.chars();
    let c = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match c {
        'a'..='z' => Some(c as u8 - b'a' + 1),
        '@' | '2' | ' ' => Some(0),
        '[' | '3' => Some(0x1b),
        '\\' | '4' => Some(0x1c),
        ']' | '5' => Some(0x1d),
        '^' | '6' => Some(0x1e),
        '_' | '-' | '7' => Some(0x1f),
        '?' | '8' => Some(0x7f),
        _ => None,
    }
}

/// Pasted text as bytes. Bracketed paste wraps it so the program can tell it from typing.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        // Strip the end marker so pasted text cannot end the paste early.
        let text = text.replace("\x1b[201~", "");
        format!("\x1b[200~{text}\x1b[201~").into_bytes()
    } else {
        text.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn ks(spec: &'static str, key_char: Option<&str>) -> Keystroke {
        let mut k = Keystroke::parse(spec).unwrap();
        k.key_char = key_char.map(str::to_string);
        k
    }

    fn enc(spec: &'static str, key_char: Option<&str>) -> Option<Vec<u8>> {
        encode_key(&ks(spec, key_char), false)
    }

    #[test]
    fn encoding_table() {
        let cases: &[(&'static str, Option<&str>, &[u8])] = &[
            ("a", Some("a"), b"a"),
            ("shift-a", Some("A"), b"A"),
            ("space", Some(" "), b" "),
            ("enter", None, b"\r"),
            ("shift-enter", None, b"\x1b\r"),
            ("alt-enter", None, b"\x1b\r"),
            ("backspace", None, b"\x7f"),
            ("ctrl-backspace", None, b"\x08"),
            ("alt-backspace", None, b"\x1b\x7f"),
            ("tab", None, b"\t"),
            ("shift-tab", None, b"\x1b[Z"),
            ("escape", None, b"\x1b"),
            ("up", None, b"\x1b[A"),
            ("down", None, b"\x1b[B"),
            ("right", None, b"\x1b[C"),
            ("left", None, b"\x1b[D"),
            ("ctrl-left", None, b"\x1b[1;5D"),
            ("shift-up", None, b"\x1b[1;2A"),
            ("home", None, b"\x1b[H"),
            ("end", None, b"\x1b[F"),
            ("delete", None, b"\x1b[3~"),
            ("pageup", None, b"\x1b[5~"),
            ("f1", None, b"\x1bOP"),
            ("f5", None, b"\x1b[15~"),
            ("f12", None, b"\x1b[24~"),
            ("ctrl-c", None, b"\x03"),
            ("ctrl-d", None, b"\x04"),
            ("ctrl-z", None, b"\x1a"),
            ("ctrl-l", None, b"\x0c"),
            ("ctrl-[", None, b"\x1b"),
            ("ctrl-space", None, b"\x00"),
            ("ctrl-alt-c", None, b"\x1b\x03"),
            ("alt-b", Some("b"), b"\x1bb"),
            ("ctrl-alt-q", Some("@"), b"@"),
        ];
        for (spec, key_char, want) in cases {
            assert_eq!(
                enc(spec, *key_char).as_deref(),
                Some(*want),
                "{spec} with key_char {key_char:?}"
            );
        }
    }

    #[test]
    fn application_cursor_mode_uses_ss3() {
        assert_eq!(encode_key(&ks("up", None), true).unwrap(), b"\x1bOA");
        assert_eq!(
            encode_key(&ks("ctrl-up", None), true).unwrap(),
            b"\x1b[1;5A"
        );
    }

    #[test]
    fn platform_key_is_not_for_the_terminal() {
        let mut k = ks("a", Some("a"));
        k.modifiers = Modifiers {
            platform: true,
            ..Default::default()
        };
        assert_eq!(encode_key(&k, false), None);
    }

    #[test]
    fn reserved_chords() {
        assert_eq!(
            key_action(&ks("ctrl-shift-c", None), false),
            KeyAction::Copy
        );
        assert_eq!(
            key_action(&ks("ctrl-shift-v", None), false),
            KeyAction::Paste
        );
        assert_eq!(
            key_action(&ks("shift-insert", None), false),
            KeyAction::Paste
        );
        assert_eq!(
            key_action(&ks("ctrl-shift-escape", None), false),
            KeyAction::Release
        );
        assert_eq!(
            key_action(&ks("ctrl-\\", None), false),
            KeyAction::ReleasePrefix
        );
        assert_eq!(
            key_action(&ks("shift-pageup", None), false),
            KeyAction::ScrollPageUp
        );
        assert_eq!(
            key_action(&ks("ctrl-c", None), false),
            KeyAction::Send(vec![3])
        );
    }

    #[test]
    fn paste_normalises_newlines_and_brackets() {
        assert_eq!(encode_paste("a\r\nb\nc", false), b"a\rb\rc");
        assert_eq!(
            encode_paste("x\x1b[201~y", true),
            b"\x1b[200~xy\x1b[201~".to_vec()
        );
    }
}
