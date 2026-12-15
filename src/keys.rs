
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Ctrl,
    Shift,
    Alt,
    Meta,
    Enter,
    Tab,
    Escape,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    Space,
    PrintScreen,
    Pause,
    CapsLock,
    ContextMenu,
    F(u8),
    Char(char),
}

impl Key {
    pub fn is_modifier(self) -> bool {
        matches!(self, Key::Ctrl | Key::Shift | Key::Alt | Key::Meta)
    }

    pub fn label(self) -> String {
        match self {
            Key::Ctrl => "ctrl".into(),
            Key::Shift => "shift".into(),
            Key::Alt => "alt".into(),
            Key::Meta => "win".into(),
            Key::Enter => "enter".into(),
            Key::Tab => "tab".into(),
            Key::Escape => "esc".into(),
            Key::Backspace => "backspace".into(),
            Key::Delete => "delete".into(),
            Key::Insert => "insert".into(),
            Key::Home => "home".into(),
            Key::End => "end".into(),
            Key::PageUp => "pageup".into(),
            Key::PageDown => "pagedown".into(),
            Key::Up => "up".into(),
            Key::Down => "down".into(),
            Key::Left => "left".into(),
            Key::Right => "right".into(),
            Key::Space => "space".into(),
            Key::PrintScreen => "printscreen".into(),
            Key::Pause => "pause".into(),
            Key::CapsLock => "capslock".into(),
            Key::ContextMenu => "menu".into(),
            Key::F(n) => format!("f{n}"),
            Key::Char('+') => "plus".into(),
            Key::Char(c) => c.to_string(),
        }
    }
}

fn parse_one(token: &str) -> Result<Key, String> {
    let t = token.trim().to_ascii_lowercase();
    let k = match t.as_str() {
        "ctrl" | "control" | "ctl" => Key::Ctrl,
        "shift" => Key::Shift,
        "alt" | "option" => Key::Alt,
        "win" | "windows" | "meta" | "super" | "cmd" | "command" => Key::Meta,
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "backspace" | "bksp" => Key::Backspace,
        "delete" | "del" => Key::Delete,
        "insert" | "ins" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "pgup" => Key::PageUp,
        "pagedown" | "pgdn" => Key::PageDown,
        "up" | "arrowup" => Key::Up,
        "down" | "arrowdown" => Key::Down,
        "left" | "arrowleft" => Key::Left,
        "right" | "arrowright" => Key::Right,
        "space" | "spacebar" => Key::Space,
        "printscreen" | "prtsc" => Key::PrintScreen,
        "pause" | "break" => Key::Pause,
        "capslock" => Key::CapsLock,
        "menu" | "apps" | "contextmenu" => Key::ContextMenu,
        "plus" => Key::Char('+'),
        _ => {
            if let Some(n) = t.strip_prefix('f').and_then(|r| r.parse::<u8>().ok()) {
                if (1..=24).contains(&n) {
                    return Ok(Key::F(n));
                }
                return Err(format!("function key out of range: {token}"));
            }
            let mut chars = t.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_graphic() => Key::Char(c),
                _ => return Err(format!("unknown key name: {token:?}")),
            }
        }
    };
    Ok(k)
}

pub fn parse_combo(s: &str) -> Result<Vec<Key>, String> {
    let s = s.trim();
    if s.is_empty() {
        return Err("empty key combo".into());
    }
    let tokens: Vec<&str> = s.split('+').collect();
    if tokens.iter().any(|t| t.trim().is_empty()) {
        return Err(format!("malformed combo {s:?} (use \"plus\" for the + key)"));
    }
    let keys = tokens.into_iter().map(parse_one).collect::<Result<Vec<_>, _>>()?;
    let non_mod: Vec<usize> = keys
        .iter()
        .enumerate()
        .filter(|(_, k)| !k.is_modifier())
        .map(|(i, _)| i)
        .collect();
    if non_mod.len() > 1 {
        return Err(format!("combo {s:?} has more than one non-modifier key"));
    }
    if let Some(&i) = non_mod.first() {
        if i != keys.len() - 1 {
            return Err(format!("in {s:?} the non-modifier key must come last"));
        }
    }
    for (i, k) in keys.iter().enumerate() {
        if keys[..i].contains(k) {
            return Err(format!("combo {s:?} repeats {}", k.label()));
        }
    }
    Ok(keys)
}

pub fn combo_label(keys: &[Key]) -> String {
    keys.iter().map(|k| k.label()).collect::<Vec<_>>().join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_combos() {
        assert_eq!(parse_combo("ctrl+c").unwrap(), vec![Key::Ctrl, Key::Char('c')]);
        assert_eq!(
            parse_combo("Ctrl + Shift + Esc").unwrap(),
            vec![Key::Ctrl, Key::Shift, Key::Escape]
        );
        assert_eq!(parse_combo("alt+F4").unwrap(), vec![Key::Alt, Key::F(4)]);
        assert_eq!(parse_combo("win").unwrap(), vec![Key::Meta]);
        assert_eq!(parse_combo("ctrl+plus").unwrap(), vec![Key::Ctrl, Key::Char('+')]);
        assert_eq!(combo_label(&parse_combo("CONTROL+a").unwrap()), "ctrl+a");
    }

    #[test]
    fn rejects_bad_combos() {
        assert!(parse_combo("").is_err());
        assert!(parse_combo("ctrl+").is_err());
        assert!(parse_combo("a+b").is_err());
        assert!(parse_combo("c+ctrl").is_err());
        assert!(parse_combo("ctrl+ctrl+c").is_err());
        assert!(parse_combo("f25").is_err());
        assert!(parse_combo("hyper+x").is_err());
    }
}
