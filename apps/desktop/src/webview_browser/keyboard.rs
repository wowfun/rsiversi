//! Match physical shortcuts locally. Ordinary guest keys never cross IPC.
use super::Tab;
use tao::keyboard::{KeyCode, ModifiersState as Mods};

struct Binding {
    name: String,
    modifiers: Mods,
    first: u32,
    second: Option<u32>,
}

fn scan(code: &str) -> Option<u32> {
    let key = match code {
        "Equal" => KeyCode::Equal,
        "Minus" => KeyCode::Minus,
        "Backquote" => KeyCode::Backquote,
        "BracketLeft" => KeyCode::BracketLeft,
        "BracketRight" => KeyCode::BracketRight,
        "Backslash" => KeyCode::Backslash,
        "Semicolon" => KeyCode::Semicolon,
        "Quote" => KeyCode::Quote,
        "Comma" => KeyCode::Comma,
        "Period" => KeyCode::Period,
        "Slash" => KeyCode::Slash,
        code => code
            .strip_prefix("Key")
            .or_else(|| code.strip_prefix("Digit"))
            .unwrap_or(code)
            .parse()
            .ok()?,
    };
    key.to_scancode()
}

impl Binding {
    fn parse(name: String) -> Option<Self> {
        let mut modifiers = Mods::empty();
        let mut parts = name.split('+');
        let first = loop {
            match parts.next()? {
                "Mod" | "Control" | "Ctrl" => modifiers.insert(Mods::CONTROL),
                "Alt" => modifiers.insert(Mods::ALT),
                "Shift" => modifiers.insert(Mods::SHIFT),
                "Meta" => modifiers.insert(Mods::SUPER),
                code => break scan(code)?,
            }
        };
        let second = match parts.next() {
            Some(code) => Some(scan(code)?),
            None => None,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            name,
            modifiers,
            first,
            second,
        })
    }
}

#[derive(Default)]
pub(super) struct Keyboard {
    bindings: Vec<Binding>,
    held: Option<(u32, Mods)>,
    consumed: Option<u32>,
}

impl Keyboard {
    pub(super) fn new(bindings: Vec<String>, recording: bool) -> Self {
        if recording {
            return Self::default();
        }
        Self {
            bindings: bindings.into_iter().filter_map(Binding::parse).collect(),
            ..Self::default()
        }
    }

    pub(super) fn reset(&mut self) {
        self.held = None;
        self.consumed = None;
    }

    pub(super) fn release(&mut self, code: u32) -> bool {
        self.held = None;
        if self.consumed != Some(code) {
            return false;
        }
        self.consumed = None;
        true
    }

    fn press(&mut self, code: u32, modifiers: Mods) -> Option<&str> {
        let held = self.held.take();
        let mut single = None;
        for binding in &self.bindings {
            if binding.modifiers != modifiers {
                continue;
            }
            if let Some(second) = binding.second {
                let other = if code == binding.first {
                    second
                } else if code == second {
                    binding.first
                } else {
                    continue;
                };
                if held == Some((other, modifiers)) {
                    self.held = None;
                    self.consumed = Some(code);
                    return Some(&binding.name);
                }
                self.held = Some((code, modifiers));
            } else if code == binding.first {
                single = Some(binding.name.as_str());
            }
        }
        if single.is_some() {
            self.held = None;
            self.consumed = Some(code);
        }
        single
    }
}

impl Tab {
    pub(super) fn key_down(&self, code: u32, modifiers: Mods) -> bool {
        let mut keys = self.keys.borrow_mut();
        if keys.consumed == Some(code) {
            return true;
        }
        let Some(name) = keys.press(code, modifiers) else {
            return false;
        };
        let detail = serde_json::json!({"tab":self.id,"binding":name});
        drop(keys);
        // The guest is a sibling native view. Focusing an element in the main
        // document alone cannot move keyboard focus out of that sibling.
        let _ = self.main.set_focus();
        let _ = self.main.eval(format!(
            "window.dispatchEvent(new CustomEvent('rsi-browser-shortcut', {{detail:{detail}}}))"
        ));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_punctuation_is_distinct_and_recording_does_not_consume_keys() {
        let keys = [
            "Equal",
            "Minus",
            "Backquote",
            "BracketLeft",
            "BracketRight",
            "Backslash",
            "Semicolon",
            "Quote",
            "Comma",
            "Period",
            "Slash",
        ];
        let codes = keys.map(|code| scan(code).expect("punctuation scan code"));
        assert_eq!(
            codes
                .into_iter()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            keys.len()
        );
        let mut recording = Keyboard::new(vec!["Mod+Slash".into()], true);
        assert_eq!(recording.press(scan("Slash").unwrap(), Mods::CONTROL), None);
    }

    #[test]
    fn match_only_registered_physical_keys_and_drop_partial_chords_on_blur() {
        let ctrl = Mods::CONTROL;
        let mut keys = Keyboard::new(vec!["Mod+Comma".into(), "Mod+Digit3+KeyK".into()], false);
        let comma = KeyCode::Comma.to_scancode().unwrap();
        let k = KeyCode::KeyK.to_scancode().unwrap();
        let three = KeyCode::Digit3.to_scancode().unwrap();
        assert_eq!(keys.press(comma, Mods::empty()), None);
        assert_eq!(keys.press(comma, ctrl), Some("Mod+Comma"));
        assert!(keys.release(comma));
        assert_eq!(keys.press(three, ctrl), None);
        keys.reset();
        assert_eq!(keys.press(k, ctrl), None);
        assert_eq!(keys.press(three, ctrl), Some("Mod+Digit3+KeyK"));
        assert!(keys.release(three));
        assert!(!keys.release(k));
        assert_eq!(keys.press(three, ctrl), None);
        assert_eq!(keys.press(k, ctrl | Mods::SHIFT), None);
    }
}
