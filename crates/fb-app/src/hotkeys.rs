//! 可选的系统全局热键：界面快捷键的主键加 Ctrl+Alt。
//!
//! Windows、macOS 和 X11 可用；Wayland 没有供普通窗口使用的全局热键协议。
//! 管理器必须在主线程创建，并活到应用退出。

use fb_ui::{Command, KeyCombo, UiAction, UiPreferences};
use global_hotkey::{
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
    hotkey::{Code, HotKey, Modifiers},
};

const COMMANDS: [(Command, UiAction); 3] = [
    (Command::PlayPause, UiAction::TogglePlay),
    (Command::Next, UiAction::Next),
    (Command::Previous, UiAction::Previous),
];

pub struct Hotkeys {
    manager: GlobalHotKeyManager,
    bindings: Vec<(HotKey, UiAction)>,
}

impl Hotkeys {
    /// 注册全部热键；任何一个被别的程序占用都算失败，已注册的随返回值释放。
    pub fn register(prefs: &UiPreferences) -> Result<Self, String> {
        if cfg!(target_os = "linux") && std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return Err("Wayland 不支持全局热键，请使用媒体键".into());
        }
        let manager = GlobalHotKeyManager::new().map_err(|err| err.to_string())?;
        let mut hotkeys = Self {
            manager,
            bindings: Vec::new(),
        };
        for (hotkey, action) in bindings(prefs) {
            hotkeys
                .manager
                .register(hotkey)
                .map_err(|err| format!("{hotkey}：{err}"))?;
            hotkeys.bindings.push((hotkey, action));
        }
        Ok(hotkeys)
    }

    /// 自上次调用以来按下的热键。
    pub fn drain(&self) -> Vec<UiAction> {
        GlobalHotKeyEvent::receiver()
            .try_iter()
            .filter(|event| event.state == HotKeyState::Pressed)
            .filter_map(|event| {
                self.bindings
                    .iter()
                    .find(|(hotkey, _)| hotkey.id() == event.id)
                    .map(|(_, action)| action.clone())
            })
            .collect()
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        for (hotkey, _) in &self.bindings {
            let _ = self.manager.unregister(*hotkey);
        }
    }
}

/// 加前缀后重复的组合只保留第一个，未绑定的命令跳过。
fn bindings(prefs: &UiPreferences) -> Vec<(HotKey, UiAction)> {
    let mut bindings: Vec<(HotKey, UiAction)> = Vec::new();
    for (command, action) in COMMANDS {
        if let Some(hotkey) = prefs.shortcuts.combo_for(command).and_then(global)
            && bindings.iter().all(|(other, _)| other.id() != hotkey.id())
        {
            bindings.push((hotkey, action));
        }
    }
    bindings
}

fn global(combo: KeyCombo) -> Option<HotKey> {
    let mut modifiers = Modifiers::CONTROL | Modifiers::ALT;
    if combo.shift {
        modifiers |= Modifiers::SHIFT;
    }
    let name = combo.key.name();
    // `Code` 用 W3C 键码名，和界面键名只差前缀。
    let code = match name {
        "Up" | "Down" | "Left" | "Right" => format!("Arrow{name}"),
        "Equals" => "Equal".to_owned(),
        "OpenBracket" => "BracketLeft".to_owned(),
        "CloseBracket" => "BracketRight".to_owned(),
        "Backtick" => "Backquote".to_owned(),
        _ if name.len() == 1 && name.as_bytes()[0].is_ascii_digit() => format!("Digit{name}"),
        _ if name.len() == 1 => format!("Key{name}"),
        _ => name.to_owned(),
    };
    Some(HotKey::new(Some(modifiers), code.parse::<Code>().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bindings_gain_a_ctrl_alt_prefix() {
        let keys: Vec<_> = bindings(&UiPreferences::default())
            .into_iter()
            .map(|(hotkey, _)| (hotkey.mods, hotkey.key))
            .collect();
        let mods = Modifiers::CONTROL | Modifiers::ALT;
        assert_eq!(
            keys,
            [
                (mods, Code::Space),
                (mods, Code::ArrowRight),
                (mods, Code::ArrowLeft)
            ]
        );
    }

    #[test]
    fn every_key_kind_maps_and_collisions_are_dropped() {
        for text in [
            "K", "5", "F9", "[", "]", "`", "=", ",", "'", "Enter", "PageUp",
        ] {
            let combo = KeyCombo::parse(text).unwrap();
            assert!(global(combo).is_some(), "{text}");
        }
        let mut prefs = UiPreferences::default();
        prefs
            .shortcuts
            .set(Command::PlayPause, KeyCombo::parse("Right").unwrap());
        assert_eq!(
            bindings(&prefs).len(),
            2,
            "Right 与 Ctrl+Right 加前缀后相同"
        );
    }
}
