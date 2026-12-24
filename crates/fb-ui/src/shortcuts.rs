//! 快捷键：命令、组合键解析与匹配。

/// 界面内建命令（与 [`crate::prefs::ShortcutPrefs`] 的键名一一对应）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    PlayPause,
    Next,
    Previous,
    Search,
    Settings,
    LayoutEdit,
}

impl Command {
    pub const ALL: [Self; 6] = [
        Self::PlayPause,
        Self::Next,
        Self::Previous,
        Self::Search,
        Self::Settings,
        Self::LayoutEdit,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::PlayPause => "play_pause",
            Self::Next => "next",
            Self::Previous => "previous",
            Self::Search => "search",
            Self::Settings => "settings",
            Self::LayoutEdit => "layout_edit",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::PlayPause => "播放 / 暂停",
            Self::Next => "下一首",
            Self::Previous => "上一首",
            Self::Search => "搜索",
            Self::Settings => "设置",
            Self::LayoutEdit => "布局编辑",
        }
    }

    pub fn default_binding(self) -> &'static str {
        match self {
            Self::PlayPause => "Space",
            Self::Next => "Ctrl+Right",
            Self::Previous => "Ctrl+Left",
            Self::Search => "Ctrl+F",
            Self::Settings => "Ctrl+,",
            Self::LayoutEdit => "F2",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|command| command.id() == id)
    }
}

/// 一个组合键：Ctrl/Shift/Alt + 单键。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyCombo {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

impl KeyCombo {
    /// 解析 `Ctrl+Shift+Right`、`space`、`Ctrl+,` 这类文本；不合法返回 `None`。
    pub fn parse(text: &str) -> Option<Self> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut key = None;
        for part in text
            .split('+')
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "shift" => shift = true,
                "alt" | "option" => alt = true,
                _ => {
                    if key.is_some() {
                        return None;
                    }
                    key = Some(Key::from_name(part)?);
                }
            }
        }
        Some(Self {
            ctrl,
            shift,
            alt,
            key: key?,
        })
    }

    /// 规范写法，写回偏好时用它。
    pub fn display(self) -> String {
        let mut text = String::new();
        if self.ctrl {
            text.push_str("Ctrl+");
        }
        if self.shift {
            text.push_str("Shift+");
        }
        if self.alt {
            text.push_str("Alt+");
        }
        text.push_str(match self.key.name() {
            "Comma" => ",",
            "Period" => ".",
            name => name,
        });
        text
    }
}

/// 快捷键主键，用规范英文名标识；名称就是设置文件里的持久化格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key(&'static str);

/// 规范名在前，其余是可接受的别名（全部大小写不敏感）。
const KEYS: &[&[&str]] = &[
    &["Down", "ArrowDown"],
    &["Left", "ArrowLeft"],
    &["Right", "ArrowRight"],
    &["Up", "ArrowUp"],
    &["Escape", "Esc"],
    &["Tab"],
    &["Backspace"],
    &["Enter", "Return"],
    &["Insert"],
    &["Delete"],
    &["Home"],
    &["End"],
    &["PageUp"],
    &["PageDown"],
    &["Space"],
    &["Comma", ","],
    &["Minus", "-"],
    &["Period", "."],
    &["Equals", "=", "Equal"],
    &["Semicolon", ";"],
    &["Backslash", "\\"],
    &["Slash", "/"],
    &["OpenBracket", "[", "BracketLeft"],
    &["CloseBracket", "]", "BracketRight"],
    &["Backtick", "`", "Backquote", "Grave"],
    &["Quote", "'"],
    &["0"],
    &["1"],
    &["2"],
    &["3"],
    &["4"],
    &["5"],
    &["6"],
    &["7"],
    &["8"],
    &["9"],
    &["A"],
    &["B"],
    &["C"],
    &["D"],
    &["E"],
    &["F"],
    &["G"],
    &["H"],
    &["I"],
    &["J"],
    &["K"],
    &["L"],
    &["M"],
    &["N"],
    &["O"],
    &["P"],
    &["Q"],
    &["R"],
    &["S"],
    &["T"],
    &["U"],
    &["V"],
    &["W"],
    &["X"],
    &["Y"],
    &["Z"],
    &["F1"],
    &["F2"],
    &["F3"],
    &["F4"],
    &["F5"],
    &["F6"],
    &["F7"],
    &["F8"],
    &["F9"],
    &["F10"],
    &["F11"],
    &["F12"],
    &["F13"],
    &["F14"],
    &["F15"],
    &["F16"],
    &["F17"],
    &["F18"],
    &["F19"],
    &["F20"],
    &["F21"],
    &["F22"],
    &["F23"],
    &["F24"],
];

impl Key {
    pub fn name(self) -> &'static str {
        self.0
    }

    pub fn from_name(name: &str) -> Option<Self> {
        KEYS.iter()
            .find(|names| names.iter().any(|item| item.eq_ignore_ascii_case(name)))
            .map(|names| Self(names[0]))
    }
}
