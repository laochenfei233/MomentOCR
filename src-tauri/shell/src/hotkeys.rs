use global_hotkey::hotkey::{Code, HotKey, Modifiers, CMD_OR_CTRL};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::collections::HashMap;
use std::str::FromStr;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutRegistration {
    pub action: String,
    pub ok: bool,
    pub error: Option<String>,
}

pub struct Hotkeys {
    manager: GlobalHotKeyManager,
    registered: Vec<HotKey>,
    actions: HashMap<u32, String>,
}

impl Hotkeys {
    pub fn new() -> Result<Self, String> {
        let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
        Ok(Self {
            manager,
            registered: Vec::new(),
            actions: HashMap::new(),
        })
    }

    pub fn register_all(&mut self, shortcuts: &[(String, String)]) -> Vec<ShortcutRegistration> {
        let _ = self.manager.unregister_all(&self.registered);
        self.registered.clear();
        self.actions.clear();

        let mut entries: Vec<(String, String)> = shortcuts
            .iter()
            .filter(|(_, combo)| !combo.trim().is_empty())
            .cloned()
            .collect();
        entries.sort();

        let mut out = Vec::new();
        for (action, combo) in entries {
            match parse_hotkey(&combo) {
                Ok(hotkey) => match self.manager.register(hotkey) {
                    Ok(()) => {
                        self.registered.push(hotkey);
                        self.actions.insert(hotkey.id(), action.clone());
                        out.push(ShortcutRegistration {
                            action,
                            ok: true,
                            error: None,
                        });
                    }
                    Err(e) => out.push(ShortcutRegistration {
                        action,
                        ok: false,
                        error: Some(format!("已被其他软件占用，请换一个组合（{e}）")),
                    }),
                },
                Err(e) => out.push(ShortcutRegistration {
                    action,
                    ok: false,
                    error: Some(format!("组合无法解析：{e}")),
                }),
            }
        }

        let alt_p = "snipaste-pin-through-release".to_string();
        match parse_hotkey("Alt+P") {
            Ok(hotkey) => match self.manager.register(hotkey) {
                Ok(()) => {
                    self.registered.push(hotkey);
                    self.actions.insert(hotkey.id(), alt_p.clone());
                    out.push(ShortcutRegistration {
                        action: alt_p,
                        ok: true,
                        error: None,
                    });
                }
                Err(e) => out.push(ShortcutRegistration {
                    action: alt_p,
                    ok: false,
                    error: Some(format!(
                        "Alt+P 已被其他软件占用，开启鼠标穿透的贴图将无法用快捷键恢复（{e}）"
                    )),
                }),
            },
            Err(e) => out.push(ShortcutRegistration {
                action: alt_p,
                ok: false,
                error: Some(format!("组合无法解析：{e}")),
            }),
        }

        out
    }

    pub fn poll_action(&self) -> Option<String> {
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if event.state() == HotKeyState::Pressed {
                if let Some(action) = self.actions.get(&event.id()) {
                    return Some(action.clone());
                }
            }
        }
        None
    }
}

pub fn parse_hotkey(combo: &str) -> Result<HotKey, String> {
    let mut mods = Modifiers::empty();
    let mut key = None;
    for token in combo.split('+').map(str::trim).filter(|t| !t.is_empty()) {
        match token.to_ascii_lowercase().as_str() {
            "cmdorctrl" | "commandorcontrol" | "cmdorcontrol" => mods |= CMD_OR_CTRL,
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "alt" | "option" => mods |= Modifiers::ALT,
            "shift" => mods |= Modifiers::SHIFT,
            "meta" | "super" | "cmd" | "command" | "win" | "windows" => mods |= Modifiers::SUPER,
            _ => {
                if key.is_some() {
                    return Err(format!("存在多个主键：{token}"));
                }
                key = Some(parse_code(token)?);
            }
        }
    }
    let key = key.ok_or_else(|| "缺少主键".to_string())?;
    let mods = if mods.is_empty() { None } else { Some(mods) };
    Ok(HotKey::new(mods, key))
}

fn parse_code(token: &str) -> Result<Code, String> {
    let t = token.trim();
    if t.is_empty() {
        return Err("主键为空".to_string());
    }
    if t.chars().count() == 1 {
        let ch = t.chars().next().unwrap();
        if ch.is_ascii_alphabetic() {
            return Code::from_str(&format!("Key{}", ch.to_ascii_uppercase()))
                .map_err(|_| format!("无法识别的按键：{token}"));
        }
        if ch.is_ascii_digit() {
            return Code::from_str(&format!("Digit{ch}"))
                .map_err(|_| format!("无法识别的按键：{token}"));
        }
    }
    let alias = match t.to_ascii_lowercase().as_str() {
        "space" | "spacebar" => "Space",
        "enter" | "return" => "Enter",
        "esc" | "escape" => "Escape",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "delete" | "del" => "Delete",
        "insert" | "ins" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" | "pgup" => "PageUp",
        "pagedown" | "pgdn" => "PageDown",
        "up" | "arrowup" => "ArrowUp",
        "down" | "arrowdown" => "ArrowDown",
        "left" | "arrowleft" => "ArrowLeft",
        "right" | "arrowright" => "ArrowRight",
        "-" | "minus" => "Minus",
        "=" | "equal" | "plus" => "Equal",
        "[" | "bracketleft" => "BracketLeft",
        "]" | "bracketright" => "BracketRight",
        "\\" | "backslash" => "Backslash",
        ";" | "semicolon" => "Semicolon",
        "'" | "quote" => "Quote",
        "," | "comma" => "Comma",
        "." | "period" => "Period",
        "/" | "slash" => "Slash",
        "`" | "backquote" => "Backquote",
        _ => t,
    };
    Code::from_str(alias).map_err(|_| format!("无法识别的按键：{token}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_default_shortcuts_and_alt_p() {
        for combo in [
            "CmdOrCtrl+Shift+S",
            "CmdOrCtrl+Shift+C",
            "CmdOrCtrl+Shift+T",
            "Alt+P",
            "Ctrl+Alt+F12",
        ] {
            assert!(parse_hotkey(combo).is_ok(), "should parse {combo}");
        }
        assert!(parse_hotkey("").is_err());
        assert!(parse_hotkey("Ctrl+").is_err());
        assert!(parse_hotkey("Ctrl+A+B").is_err());
    }
}
