//! foobar-rs 的界面层：GPUI 视图、数据模型、偏好和动作层。
//!
//! 界面只读 [`UiModel`]、只发 [`UiAction`]；音频、媒体库、网络、配置都在宿主侧。
//! 桌面启动与装配在 `fb-app` 里完成。

pub mod columns;
pub mod demo;
pub mod gpui_view;
pub mod model;
pub mod prefs;
pub mod shortcuts;
pub mod tokens;

pub use columns::{ColumnField, PlacedColumn};
pub use gpui_view::{GpuiView, PreferencesChanged, ScopeReader, ViewAction};
pub use model::{
    AlbumItem, AutoPlaylistItem, CoverImage, LibraryFolder, OutputDeviceItem, PlaybackStatus,
    PlaybackView, PlaylistItem, PluginCommandItem, PluginImporterItem, PluginItem, PluginPanelItem,
    PluginSourceItem, PluginSourceResultItem, PluginSourceTrackItem, RadioStationItem,
    RemoteAlbumItem, RemoteCacheView, RemoteTrackItem, RemoteView, RepeatView, ScrobbleState,
    ScrobbleView, SourceItem, SourceKind, TagEditItem, TrackItem, UiAction, UiModel, UpNextItem,
};
pub use prefs::{ColumnPref, ColumnsPrefs, LayoutPreset, ShortcutPrefs, UiPreferences};
pub use shortcuts::{Command, KeyCombo};

/// 秒数转 `分:秒`，用于时间码显示。
pub fn format_time(seconds: u32) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// 网格列数：按可用宽度和最小卡片宽度计算，保证不溢出。
pub(crate) fn grid_columns(available: f32, min_width: f32, gap: f32) -> usize {
    if !available.is_finite() || available < min_width {
        return 1;
    }
    (((available + gap) / (min_width + gap)).floor() as usize).max(1)
}

/// 搜索匹配：空查询视为匹配；否则在给定字段里做不区分大小写的包含匹配。
/// `query` 必须已经 trim 并转小写，避免 10k 行里逐行重复转换。
pub(crate) fn matches_query(query: &str, fields: &[&str]) -> bool {
    query.is_empty()
        || fields
            .iter()
            .any(|field| field.to_lowercase().contains(query))
}

/// 给计数加千位分隔，例如 12480 → "12,480"。
pub(crate) fn grouped(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_time_as_minutes_and_seconds() {
        assert_eq!(format_time(0), "0:00");
        assert_eq!(format_time(9), "0:09");
        assert_eq!(format_time(272), "4:32");
        assert_eq!(format_time(3600), "60:00");
    }

    #[test]
    fn groups_thousands() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1204), "1,204");
        assert_eq!(grouped(12480), "12,480");
    }

    #[test]
    fn grid_columns_never_overflows() {
        assert_eq!(grid_columns(1000.0, 168.0, 12.0), 5);
        assert_eq!(grid_columns(100.0, 168.0, 12.0), 1);
        assert_eq!(grid_columns(0.0, 168.0, 12.0), 1);
        assert_eq!(grid_columns(f32::NAN, 168.0, 12.0), 1);
    }

    #[test]
    fn search_matches_title_artist_and_album() {
        assert!(matches_query("", &["夜航西飞"]));
        assert!(matches_query("rain", &["In Rainbows"]));
        assert!(matches_query("郭顶", &["夜航西飞", "郭顶"]));
        assert!(!matches_query("zzz", &["夜航西飞", "郭顶"]));
    }

    #[test]
    fn library_folder_serde_roundtrip() {
        let folder = LibraryFolder {
            path: "~/Music".to_owned(),
            recursive: false,
            excludes: vec!["@eaDir".to_owned(), "*/Live/*".to_owned()],
        };
        let json = serde_json::to_string(&folder).expect("目录应能序列化");
        let back: LibraryFolder = serde_json::from_str(&json).expect("目录应能反序列化");
        assert_eq!(back, folder);

        let default = LibraryFolder::default();
        assert!(default.path.is_empty());
        assert!(default.recursive, "默认递归");
        assert!(default.excludes.is_empty());
    }

    #[test]
    fn preferences_roundtrip_keeps_preset_and_sizes() {
        let mut prefs = UiPreferences {
            preset: LayoutPreset::Focus,
            nav_width: 260.0,
            inspector_width: 320.0,
            playbar_height: 128.0,
            replaygain: false,
            convert_format: "opus".to_owned(),
            eq_enabled: false,
            eq_gains: [1.0, -2.5, 3.0, 0.0, 5.5],
            ..UiPreferences::default()
        };
        prefs.theme = prefs::THEME_LIGHT.to_owned();
        let json = serde_json::to_string(&prefs).expect("偏好应能序列化");
        let back: UiPreferences = serde_json::from_str(&json).expect("偏好应能反序列化");
        assert_eq!(back, prefs);
    }

    #[test]
    fn old_preferences_load_as_classic() {
        // 旧版本存过 layout 布局树；现在应直接忽略，其余字段照常读。
        let json = r#"{
            "theme": "light",
            "nav_width": 250.0,
            "inspector_width": 300.0,
            "layout": {
                "version": 1,
                "root": {
                    "type": "split",
                    "axis": "horizontal",
                    "ratio": 0.3,
                    "first": {"type": "panel", "id": "a", "kind": "album_list"},
                    "second": {"type": "panel", "id": "b", "kind": "track_list"}
                }
            }
        }"#;
        let mut prefs: UiPreferences = serde_json::from_str(json).expect("旧配置要能解析");
        prefs.validate();
        assert_eq!(prefs.preset, LayoutPreset::Classic, "缺 preset 用经典布局");
        assert_eq!(prefs.playbar_height, tokens::size::PLAY_BAR, "缺高度用默认");
        assert!(prefs.replaygain, "缺 ReplayGain 开关默认开启");
        assert_eq!(prefs.convert_format, "flac", "缺转换格式默认 FLAC");
        assert!(prefs.eq_enabled, "缺均衡器开关默认开启");
        assert_eq!(prefs.eq_gains, [0.0; 5], "缺均衡器增益默认平直");
        assert_eq!(prefs.nav_width, 250.0);
        assert_eq!(prefs.inspector_width, 300.0);
    }

    #[test]
    fn bad_preferences_are_repaired() {
        let json = r#"{
            "theme": "neon",
            "nav_width": 10.0,
            "inspector_width": 5000.0,
            "preset": "neon",
            "playbar_height": 9000.0,
            "eq_gains": [999.0, -999.0, 3.0, 0.0, 0.0],
            "convert_format": "aac",
            "unknown_field": 1
        }"#;
        let mut prefs: UiPreferences = serde_json::from_str(json).expect("坏值也要能解析出来");
        prefs.validate();
        assert_eq!(prefs.theme, "dark", "未知主题回退深色");
        assert_eq!(prefs.nav_width, tokens::size::NAV_MIN);
        assert_eq!(prefs.inspector_width, tokens::size::INSPECTOR_MAX);
        assert_eq!(prefs.preset, LayoutPreset::Classic, "未知预设回退经典");
        assert_eq!(prefs.playbar_height, tokens::size::PLAY_BAR_MAX);
        assert_eq!(
            prefs.eq_gains,
            [12.0, -12.0, 3.0, 0.0, 0.0],
            "增益越界会被夹回 -12..=12"
        );
        assert_eq!(prefs.convert_format, "flac", "未知转换格式回退 FLAC");

        prefs.eq_gains = [f32::NAN, f32::INFINITY, -1.0e9, 0.0, 4.0];
        prefs.validate();
        assert_eq!(
            prefs.eq_gains,
            [0.0, 0.0, -12.0, 0.0, 4.0],
            "非有限值归零，其余越界仍夹回"
        );
    }

    #[test]
    fn default_preferences_are_classic() {
        let prefs = UiPreferences::default();
        assert_eq!(prefs.preset, LayoutPreset::Classic);
        assert_eq!(prefs.playbar_height, tokens::size::PLAY_BAR);
        assert_eq!(prefs.nav_width, tokens::size::NAV_DEFAULT);
        assert_eq!(prefs.inspector_width, tokens::size::INSPECTOR_DEFAULT);
        assert!(prefs.replaygain);
        assert_eq!(prefs.convert_format, "flac");
        assert!(prefs.eq_enabled);
        assert_eq!(prefs.eq_gains, [0.0; 5]);
    }

    #[test]
    fn cover_image_checks_size_and_exposes_rgba() {
        let image = CoverImage::new([1, 1], vec![1, 2, 3, 4]).expect("1x1 RGBA");
        assert_eq!(image.size(), [1, 1]);
        assert_eq!(image.pixels(), &[1, 2, 3, 4]);
        assert!(
            CoverImage::new([2, 2], vec![0; 4]).is_none(),
            "长度不符应拒绝"
        );
        assert!(
            CoverImage::new([usize::MAX, 2], Vec::new()).is_none(),
            "尺寸溢出应拒绝"
        );
    }

    #[test]
    fn columns_default_and_validation() {
        let mut prefs = UiPreferences::default();
        let defaults = prefs.columns.columns_for("panel-1");
        let fields: Vec<&str> = defaults
            .iter()
            .map(|column| column.field.as_str())
            .collect();
        assert_eq!(fields, prefs::DEFAULT_COLUMN_FIELDS);
        assert!(defaults.iter().all(|column| column.visible));

        prefs.columns.set_columns(
            "panel-1",
            vec![
                ColumnPref {
                    field: "title".to_owned(),
                    visible: false,
                    width: Some(9999.0),
                },
                ColumnPref {
                    field: "title".to_owned(),
                    visible: true,
                    width: None,
                },
                ColumnPref {
                    field: "bogus".to_owned(),
                    visible: true,
                    width: None,
                },
                ColumnPref {
                    field: "custom".to_owned(),
                    visible: true,
                    width: None,
                },
                ColumnPref {
                    field: "artist".to_owned(),
                    visible: true,
                    width: None,
                },
            ],
        );
        prefs.columns.validate();

        let columns = prefs.columns.columns_for("panel-1");
        let fields: Vec<&str> = columns.iter().map(|column| column.field.as_str()).collect();
        assert_eq!(fields, ["title", "artist"], "去重并丢掉未知字段");
        assert!(columns[0].visible, "标题列必须可见");
        assert_eq!(columns[0].width, Some(480.0), "过宽会被 clamp");
    }

    #[test]
    fn shortcut_bindings_parse_and_fall_back() {
        let prefs = ShortcutPrefs::default();
        assert_eq!(
            prefs.combo_for(Command::PlayPause),
            Some(KeyCombo::parse("Space").unwrap())
        );
        assert_eq!(
            prefs.combo_for(Command::Next),
            Some(KeyCombo::parse("Ctrl+Right").unwrap())
        );
        assert_eq!(
            prefs.combo_for(Command::Settings),
            Some(KeyCombo::parse("Ctrl+,").unwrap())
        );
        // 大小写不敏感 + display 可回读。
        assert_eq!(KeyCombo::parse("ctrl+right"), KeyCombo::parse("Ctrl+Right"));
        for text in [
            "Space",
            "Ctrl+Right",
            "Ctrl+Shift+F",
            "Alt+Left",
            "F2",
            "Ctrl+,",
        ] {
            let combo = KeyCombo::parse(text).unwrap_or_else(|| panic!("{text} 应该能解析"));
            assert_eq!(KeyCombo::parse(&combo.display()), Some(combo), "{text}");
        }
        assert!(KeyCombo::parse("Hyper+Q").is_none());
        assert!(
            KeyCombo::parse("Ctrl+Shift").is_none(),
            "没有主键不算组合键"
        );

        let mut broken = ShortcutPrefs {
            bindings: std::collections::BTreeMap::new(),
        };
        broken
            .bindings
            .insert("next".to_owned(), "nonsense".to_owned());
        broken
            .bindings
            .insert("unknown_command".to_owned(), "Space".to_owned());
        broken.validate();
        assert_eq!(
            broken.combo_for(Command::Next),
            Some(KeyCombo::parse("Ctrl+Right").unwrap()),
            "非法值回退默认"
        );
        assert!(!broken.bindings.contains_key("unknown_command"));
        assert_eq!(broken.bindings.len(), Command::ALL.len());
    }

    #[test]
    fn duplicate_shortcuts_fall_back_to_defaults() {
        let mut prefs = ShortcutPrefs::default();
        prefs.bindings.insert("next".to_owned(), "Space".to_owned());
        prefs.validate();
        assert_eq!(
            prefs.combo_for(Command::PlayPause),
            Some(KeyCombo::parse("Space").unwrap()),
            "先出现的命令保留组合键"
        );
        assert_eq!(
            prefs.combo_for(Command::Next),
            Some(KeyCombo::parse("Ctrl+Right").unwrap()),
            "冲突项回退默认"
        );
    }

    #[test]
    fn custom_binding_blocks_default_reuse() {
        let mut prefs = ShortcutPrefs::default();
        // play_pause 改成 next 的默认键：next 的默认键被占，只能保持未绑定。
        prefs
            .bindings
            .insert("play_pause".to_owned(), "Ctrl+Right".to_owned());
        prefs.validate();

        assert_eq!(
            prefs.combo_for(Command::PlayPause),
            Some(KeyCombo::parse("Ctrl+Right").unwrap())
        );
        assert_eq!(
            prefs.combo_for(Command::Next),
            None,
            "默认键被占用时不绑定，避免一次按键两个动作"
        );
        let combos: Vec<KeyCombo> = Command::ALL
            .iter()
            .filter_map(|command| prefs.combo_for(*command))
            .collect();
        assert_eq!(combos.len(), Command::ALL.len() - 1, "其余命令照常绑定");
        for (index, combo) in combos.iter().enumerate() {
            assert!(
                !combos[index + 1..].contains(combo),
                "最终绑定必须唯一：{combo:?}"
            );
        }
    }

    #[test]
    fn missing_binding_stays_unbound() {
        let prefs = ShortcutPrefs {
            bindings: std::collections::BTreeMap::new(),
        };
        assert_eq!(
            prefs.combo_for(Command::PlayPause),
            None,
            "combo_for 不该自行回退默认键"
        );
    }
}
