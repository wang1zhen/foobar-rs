//! GPUI 首批视图的 headless 验收：真实点击发出动作、四预设布局、10k 列表虚拟化。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use fb_ui::gpui_view::{GpuiView, PreferencesChanged, ViewAction};
use fb_ui::model::{
    AlbumItem, CoverImage, LibraryFolder, PlaybackStatus, PluginCommandItem, PluginImporterItem,
    PluginItem, PluginPanelItem, PluginSourceItem, PluginSourceResultItem, PluginSourceTrackItem,
    RemoteAlbumItem, RemoteCacheView, RemoteTrackItem, RemoteView, ScrobbleState, TagEditItem,
    TrackItem, UiAction, UiModel,
};
use fb_ui::prefs::{LayoutPreset, UiPreferences};
use fb_ui::{Command, KeyCombo, OutputDeviceItem};
use gpui::{
    AppContext as _, ClipboardItem, Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers,
    MouseButton, PlatformInput, ScrollDelta, ScrollEvent, ScrollSource, Subscription,
    TestAppContext, TouchPhase, VisualTestContext, point, px, size,
};

struct Recorder {
    _subs: Vec<Subscription>,
}

type Log<T> = Rc<RefCell<Vec<T>>>;
type Observed = (Entity<Recorder>, Log<UiAction>, Log<UiPreferences>);

fn open(
    cx: &mut TestAppContext,
    model: UiModel,
    prefs: UiPreferences,
    width: f32,
    height: f32,
) -> (Entity<GpuiView>, &mut VisualTestContext) {
    let (view, cx) = cx.add_window_view(|_, cx| GpuiView::new(model, prefs, cx));
    cx.simulate_resize(size(px(width), px(height)));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    (view, cx)
}

/// 订阅视图事件，返回记录器（必须保活）和两个日志。
fn observe(view: &Entity<GpuiView>, cx: &mut VisualTestContext) -> Observed {
    let actions = Rc::new(RefCell::new(Vec::new()));
    let prefs = Rc::new(RefCell::new(Vec::new()));
    let recorded_actions = Rc::clone(&actions);
    let recorded_prefs = Rc::clone(&prefs);
    let view = view.clone();

    let recorder = cx.update(|_, cx| {
        cx.new(move |cx| {
            let actions = cx.subscribe(&view, move |_: &mut Recorder, _, event: &ViewAction, _| {
                recorded_actions.borrow_mut().push(event.0.clone());
            });
            let prefs = cx.subscribe(
                &view,
                move |_: &mut Recorder, _, event: &PreferencesChanged, _| {
                    recorded_prefs.borrow_mut().push(event.0.clone());
                },
            );
            Recorder {
                _subs: vec![actions, prefs],
            }
        })
    });
    (recorder, actions, prefs)
}

fn bounds(cx: &mut VisualTestContext, selector: &'static str) -> gpui::Bounds<gpui::Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("缺少 debug selector {selector} 的布局"))
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = bounds(cx, selector);
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

/// `debug_bounds` 只接受 `&'static str`；测试里把动态 selector 泄漏成静态。
fn leaked(selector: String) -> &'static str {
    Box::leak(selector.into_boxed_str())
}

/// 让焦点变化后的新输入处理器先注册一帧。
fn refresh(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

fn demo() -> UiModel {
    UiModel::demo()
}

fn prefs_with(preset: LayoutPreset) -> UiPreferences {
    UiPreferences {
        preset,
        ..UiPreferences::default()
    }
}

/// 一万张专辑/一万首曲目的模型，用于验证只排可见行。
fn huge_model() -> UiModel {
    let mut model = UiModel::demo();
    model.albums = (0..10_000)
        .map(|index| AlbumItem {
            key: format!("album-{index}"),
            title: format!("专辑 {index}"),
            artist: "艺术家".to_owned(),
            year: 2020,
            track_count: 10,
            format: if index % 2 == 0 { "FLAC" } else { "MP3" }.to_owned(),
            cover_key: None,
        })
        .collect();
    model.tracks = (0..10_000)
        .map(|index| TrackItem {
            id: format!("track-{index}"),
            no: index as u32 + 1,
            title: format!("曲目 {index}"),
            artist: "艺术家".to_owned(),
            album: "专辑".to_owned(),
            duration_secs: 180,
            format: if index % 2 == 0 { "FLAC" } else { "MP3" }.to_owned(),
            album_key: "album-0".to_owned(),
            rating: 0,
            album_artist: None,
            disc_no: None,
            year: None,
            folder: String::new(),
        })
        .collect();
    model
}

#[gpui::test]
fn presets_show_expected_panels_at_min_window(cx: &mut TestAppContext) {
    for preset in LayoutPreset::ALL {
        let (view, cx) = open(cx, demo(), prefs_with(preset), 1040.0, 640.0);
        let _recorder = observe(&view, cx);

        let nav = cx.debug_bounds("nav");
        let inspector = cx.debug_bounds("inspector");
        assert_eq!(nav.is_some(), preset.show_nav(), "{preset:?} 导航显隐");
        assert_eq!(
            inspector.is_some(),
            preset.show_inspector(),
            "{preset:?} 检查器显隐"
        );

        let content = bounds(cx, "content");
        assert!(
            content.size.width.as_f32() > 0.0 && content.size.height.as_f32() > 0.0,
            "{preset:?} 内容区应有尺寸：{content:?}"
        );
        let playbar = bounds(cx, "playbar");
        assert!(
            (playbar.size.height.as_f32() - UiPreferences::default().playbar_height).abs() < 1.0,
            "{preset:?} 播放栏高度应等于偏好：{playbar:?}"
        );
        if let Some(nav) = nav {
            assert!(
                nav.right().as_f32() <= content.left().as_f32() + 0.5,
                "{preset:?} 导航应在内容左侧：nav={nav:?} content={content:?}"
            );
        }
        if let Some(inspector) = inspector {
            assert!(
                inspector.left().as_f32() >= content.right().as_f32() - 0.5,
                "{preset:?} 检查器应在内容右侧：inspector={inspector:?} content={content:?}"
            );
        }
    }
}

#[gpui::test]
fn track_row_stays_inside_content_at_min_window(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1040.0, 640.0);
    let _recorder = observe(&view, cx);
    click(cx, "nav-tracks");

    let content = bounds(cx, "content");
    let row = bounds(cx, "track-0");
    assert!(
        row.top().as_f32() >= content.top().as_f32() - 0.5
            && row.bottom().as_f32() <= content.bottom().as_f32() + 0.5
            && row.left().as_f32() >= content.left().as_f32() - 0.5
            && row.right().as_f32() <= content.right().as_f32() + 0.5,
        "曲目行不该越过内容区：row={row:?} content={content:?}"
    );
}

#[gpui::test]
fn playbar_buttons_and_seek_emit_actions(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);

    click(cx, "play");
    assert!(
        actions.borrow().contains(&UiAction::TogglePlay),
        "播放键应发 TogglePlay：{:?}",
        actions.borrow()
    );
    click(cx, "next");
    click(cx, "prev");
    click(cx, "stop");
    let recorded = actions.borrow().clone();
    assert!(recorded.contains(&UiAction::Next), "{recorded:?}");
    assert!(recorded.contains(&UiAction::Previous), "{recorded:?}");
    assert!(recorded.contains(&UiAction::Stop), "{recorded:?}");

    actions.borrow_mut().clear();
    let seek = bounds(cx, "seek");
    let x = seek.left().as_f32() + seek.size.width.as_f32() * 0.75;
    cx.simulate_click(point(px(x), seek.center().y), Modifiers::default());
    cx.run_until_parked();
    let recorded = actions.borrow().clone();
    assert!(
        recorded
            .iter()
            .any(|action| matches!(action, UiAction::Seek(f) if (*f - 0.75).abs() < 0.06)),
        "点击进度 75% 应发 Seek(0.75)：{recorded:?}"
    );

    actions.borrow_mut().clear();
    let volume = bounds(cx, "volume");
    let x = volume.left().as_f32() + volume.size.width.as_f32() * 0.25;
    cx.simulate_click(point(px(x), volume.center().y), Modifiers::default());
    cx.run_until_parked();
    let recorded = actions.borrow().clone();
    assert!(
        recorded
            .iter()
            .any(|action| matches!(action, UiAction::SetVolume(v) if (*v - 0.25).abs() < 0.06)),
        "点击音量 25% 应发 SetVolume(0.25)：{recorded:?}"
    );
}

#[gpui::test]
fn album_play_track_click_and_empty_state_emit_actions(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 800.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);

    // 示例数据停在专辑 0 的曲目上：当前专辑的按钮是“继续播放”，只发一次 TogglePlay。
    click(cx, "album-play-0");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::TogglePlay],
        "当前专辑的播放键应只发一次 TogglePlay：{:?}",
        actions.borrow()
    );

    // 非当前专辑：只发一次 PlayAlbum，不被卡片的冒泡点击追加动作。
    actions.borrow_mut().clear();
    click(cx, "album-play-1");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::PlayAlbum("album-1".to_owned())],
        "非当前专辑的播放键应只发一次 PlayAlbum：{:?}",
        actions.borrow()
    );

    // 当前专辑正在播放：按钮显示暂停语义，也只发一次 TogglePlay。
    let mut playing_model = demo();
    playing_model.playback.status = PlaybackStatus::Playing;
    let (view, cx) = open(cx, playing_model, UiPreferences::default(), 1280.0, 800.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "album-play-0");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::TogglePlay],
        "正在播放的当前专辑应只发一次 TogglePlay：{:?}",
        actions.borrow()
    );

    click(cx, "nav-tracks");
    actions.borrow_mut().clear();
    click(cx, "track-0");
    assert!(
        actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::PlayTrack(id) if id == "track-0")),
        "点击曲目行应发 PlayTrack：{:?}",
        actions.borrow()
    );

    // 空库 + 无目录 → 添加目录。
    let (view, cx) = open(
        cx,
        UiModel::default(),
        UiPreferences::default(),
        1040.0,
        640.0,
    );
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "empty-cta");
    assert_eq!(*actions.borrow(), vec![UiAction::AddLibraryFolder]);

    // 空库 + 有目录 → 扫描全部。
    let model = UiModel {
        library_folders: vec![LibraryFolder {
            path: "~/Music".to_owned(),
            ..LibraryFolder::default()
        }],
        ..UiModel::default()
    };
    let (view, cx) = open(cx, model, UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "empty-cta");
    assert_eq!(*actions.borrow(), vec![UiAction::ScanLibrary]);
}

#[gpui::test]
fn preset_and_theme_buttons_commit_preferences(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, _actions, prefs) = observe(&view, cx);
    assert!(prefs.borrow().is_empty(), "没有交互时不应写偏好");

    click(cx, "preset");
    assert_eq!(
        prefs.borrow().last().map(|prefs| prefs.preset),
        Some(LayoutPreset::Compact),
        "经典之后应切到紧凑：{:?}",
        prefs.borrow()
    );
    click(cx, "theme");
    let last = prefs.borrow().last().cloned().expect("应有偏好提交");
    assert!(!last.is_dark(), "深色应切到浅色");
}

#[gpui::test]
fn update_model_in_place_reconciles_and_redraws(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1040.0, 640.0);
    let _recorder = observe(&view, cx);
    click(cx, "nav-tracks");

    // 清空曲目：界面切到空态，不 panic。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.tracks.clear();
                    true
                },
                cx,
            );
        });
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("empty-cta").is_some(),
        "清空曲目后应显示空库引导"
    );

    // 换掉整张专辑表：选中专辑失效后回退到第一张。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.albums.clear();
                    model.albums.push(AlbumItem {
                        key: "fresh".to_owned(),
                        title: "新专辑".to_owned(),
                        artist: "新艺术家".to_owned(),
                        year: 2024,
                        track_count: 1,
                        format: "FLAC".to_owned(),
                        cover_key: None,
                    });
                    true
                },
                cx,
            );
        });
    });
    cx.run_until_parked();
    click(cx, "nav-albums");
    assert!(
        cx.debug_bounds("album-0").is_some(),
        "更新后应画出回退选中的专辑"
    );
}

#[gpui::test]
fn ten_thousand_items_render_only_visible_rows(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, huge_model(), UiPreferences::default(), 1280.0, 800.0);
    let _recorder = observe(&view, cx);

    let (albums, _tracks) = cx.update(|_, app| view.read(app).rendered_counts_for_test());
    assert!(
        albums > 0 && albums < 200,
        "一万张专辑应只构造可见卡片，实际 {albums}"
    );

    click(cx, "filter-1");
    let (filtered_albums, _) = cx.update(|_, app| view.read(app).rendered_counts_for_test());
    assert!(
        filtered_albums > 0 && filtered_albums < 200,
        "非默认筛选下也只构造可见卡片，实际 {filtered_albums}"
    );

    click(cx, "nav-tracks");
    let (_, tracks) = cx.update(|_, app| view.read(app).rendered_counts_for_test());
    assert!(
        tracks > 0 && tracks < 200,
        "一万首曲目应只构造可见行，实际 {tracks}"
    );
    assert!(cx.debug_bounds("track-0").is_some(), "首个可见行应存在");
}

#[gpui::test]
fn preferences_save_failure_banner_is_global_and_retries_same_prefs(cx: &mut TestAppContext) {
    let prefs = prefs_with(LayoutPreset::Minimal);
    let (view, cx) = open(cx, demo(), prefs.clone(), 1040.0, 640.0);
    let (_recorder, _actions, submitted) = observe(&view, cx);

    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.set_preferences_save_failed(true, cx);
        });
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("nav").is_none(), "Minimal 应隐藏导航");
    assert!(
        cx.debug_bounds("prefs-error").is_some(),
        "Minimal 非空库也应显示保存失败提示"
    );
    assert!(cx.debug_bounds("prefs-retry").is_some(), "应有重试按钮");

    click(cx, "prefs-retry");
    let recorded = submitted.borrow().clone();
    assert_eq!(recorded.len(), 1, "重试应只提交一次：{recorded:?}");
    assert_eq!(recorded[0], prefs, "重试应发送当前完整同值偏好");

    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.set_preferences_save_failed(false, cx);
        });
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("prefs-error").is_none(),
        "保存恢复后提示应消失"
    );
}

#[gpui::test]
fn search_filters_tracks_and_albums_with_old_semantics(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 800.0);
    let _recorder = observe(&view, cx);
    click(cx, "nav-tracks");

    // Ctrl+F 从按钮焦点切到搜索框，再输入中文。
    cx.simulate_keystrokes("ctrl-f");
    refresh(cx);
    cx.simulate_input("水星");
    refresh(cx);
    assert!(cx.debug_bounds("track-1").is_some(), "中文标题应命中");
    assert!(cx.debug_bounds("track-0").is_none(), "未命中的曲目应隐藏");

    // 清空后按艺术家搜索。
    cx.simulate_keystrokes("ctrl-a backspace");
    cx.simulate_input("Daft");
    refresh(cx);
    assert!(cx.debug_bounds("track-2").is_some(), "艺术家应命中");
    assert!(cx.debug_bounds("track-3").is_some(), "艺术家应命中相邻曲目");
    assert!(cx.debug_bounds("track-0").is_none(), "艺术家不匹配应隐藏");

    // 清空恢复全部。
    cx.simulate_keystrokes("ctrl-a backspace");
    refresh(cx);
    assert!(
        cx.debug_bounds("track-0").is_some(),
        "清空搜索应恢复全部曲目"
    );

    // 专辑只匹配自身标题/艺术家，不因所含曲目命中而出现。
    click(cx, "nav-albums");
    click(cx, "search-input");
    refresh(cx);
    cx.simulate_input("水星记");
    refresh(cx);
    assert!(cx.debug_bounds("album-0").is_none(), "曲目标题不应带出专辑");

    cx.simulate_keystrokes("ctrl-a backspace");
    cx.simulate_input("夜航西飞");
    refresh(cx);
    assert!(cx.debug_bounds("album-0").is_some(), "专辑标题应命中");

    cx.simulate_keystrokes("ctrl-a backspace");
    cx.simulate_input("李宗盛");
    refresh(cx);
    assert!(cx.debug_bounds("album-2").is_some(), "专辑艺术家应命中");
}

#[gpui::test]
fn space_is_gated_by_search_focus_and_works_after_leaving(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 800.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);

    click(cx, "search-input");
    refresh(cx);
    cx.simulate_input("ab");
    actions.borrow_mut().clear();

    cx.simulate_keystrokes("space");
    assert!(
        !actions.borrow().contains(&UiAction::TogglePlay),
        "输入框聚焦时 Space 不应触发播放：{:?}",
        actions.borrow()
    );

    // 点内容区空白/文字让焦点回到根节点，再按 Space。
    let content = bounds(cx, "content");
    cx.simulate_click(
        point(content.left() + px(4.), content.top() + px(4.)),
        Modifiers::default(),
    );
    refresh(cx);
    cx.simulate_keystrokes("space");
    assert!(
        actions.borrow().contains(&UiAction::TogglePlay),
        "离开输入框后 Space 应生效：{:?}",
        actions.borrow()
    );
}

#[gpui::test]
fn playback_shortcut_follows_persisted_binding(cx: &mut TestAppContext) {
    let mut prefs = UiPreferences::default();
    prefs
        .shortcuts
        .set(Command::PlayPause, KeyCombo::parse("K").unwrap());
    prefs
        .shortcuts
        .set(Command::Next, KeyCombo::parse("J").unwrap());

    let (view, cx) = open(cx, demo(), prefs, 1280.0, 800.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);

    cx.simulate_keystrokes("k");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::TogglePlay],
        "自定义 K 应触发播放"
    );

    actions.borrow_mut().clear();
    cx.simulate_keystrokes("space");
    assert!(
        actions.borrow().is_empty(),
        "PlayPause 改绑后 Space 不应再触发：{:?}",
        actions.borrow()
    );

    actions.borrow_mut().clear();
    cx.simulate_keystrokes("ctrl-right");
    assert!(
        actions.borrow().is_empty(),
        "Next 改绑后 Ctrl+Right 不应再触发：{:?}",
        actions.borrow()
    );

    cx.simulate_keystrokes("j");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::Next],
        "自定义 J 应触发下一首"
    );

    actions.borrow_mut().clear();
    cx.simulate_keystrokes("ctrl-left");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::Previous],
        "未改绑的 Previous 仍用默认 Ctrl+Left"
    );
}

#[gpui::test]
fn modified_play_shortcut_works_while_button_focused(cx: &mut TestAppContext) {
    let mut prefs = UiPreferences::default();
    prefs
        .shortcuts
        .set(Command::PlayPause, KeyCombo::parse("Ctrl+Space").unwrap());

    let (view, cx) = open(cx, demo(), prefs, 1280.0, 800.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);

    // 聚焦按钮：无修饰 Space 归按钮；带修饰的 PlayPause 仍应触发全局动作。
    click(cx, "theme");
    cx.simulate_keystrokes("ctrl-space");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::TogglePlay],
        "按钮聚焦时 Ctrl+Space 应触发 TogglePlay"
    );
}

#[gpui::test]
fn clipboard_copy_and_paste_flow_through_search(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 800.0);
    let _recorder = observe(&view, cx);
    click(cx, "nav-tracks");
    click(cx, "search-input");
    refresh(cx);

    cx.simulate_input("Daft");
    refresh(cx);
    assert!(cx.debug_bounds("track-2").is_some(), "先输入并筛选");

    cx.simulate_keystrokes("ctrl-a ctrl-c backspace");
    refresh(cx);
    assert!(cx.debug_bounds("track-0").is_some(), "清空后应恢复全部曲目");

    cx.simulate_keystrokes("ctrl-v");
    refresh(cx);
    assert!(
        cx.debug_bounds("track-2").is_some() && cx.debug_bounds("track-0").is_none(),
        "粘贴后应恢复同一查询结果"
    );
}

#[gpui::test]
fn search_rebuilds_only_on_query_or_model_change_and_virtualizes(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, huge_model(), UiPreferences::default(), 1280.0, 800.0);
    let _recorder = observe(&view, cx);

    let rebuilds = cx.update(|_, app| view.read(app).search_rebuilds_for_test());
    assert!(rebuilds >= 1, "首帧应建立一次索引");

    // 只有播放进度变化：不得重建索引，也不得重新筛选。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.playback.position_secs += 1.0;
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert_eq!(
        cx.update(|_, app| view.read(app).search_rebuilds_for_test()),
        rebuilds,
        "播放帧不应重建搜索索引"
    );

    click(cx, "nav-tracks");
    click(cx, "search-input");
    refresh(cx);
    cx.simulate_input("9999");
    refresh(cx);

    assert!(
        cx.update(|_, app| view.read(app).search_rebuilds_for_test()) > rebuilds,
        "查询变化后应重建索引"
    );
    let (_, rendered) = cx.update(|_, app| view.read(app).rendered_counts_for_test());
    assert!(
        rendered > 0 && rendered < 200,
        "一万条里只应构造可见行，实际 {rendered}"
    );
    assert!(cx.debug_bounds("track-9999").is_some(), "命中的行应可见");
    assert!(cx.debug_bounds("track-0").is_none(), "未命中的行应隐藏");
}

fn folder(path: &str, recursive: bool, excludes: &[&str]) -> LibraryFolder {
    LibraryFolder {
        path: path.to_owned(),
        recursive,
        excludes: excludes.iter().map(|item| (*item).to_owned()).collect(),
    }
}

fn model_with_folders() -> UiModel {
    UiModel {
        library_folders: vec![
            folder("/music/a", true, &[]),
            folder("/music/b", false, &["@eaDir"]),
        ],
        library_path: Some("/music/a".to_owned()),
        ..UiModel::default()
    }
}

fn open_settings_panel(cx: &mut VisualTestContext) {
    click(cx, "settings");
    assert!(cx.debug_bounds("settings-modal").is_some(), "设置应打开");
}

#[gpui::test]
fn settings_modal_closes_with_esc_button_and_background_without_leaking(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 800.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);

    open_settings_panel(cx);
    assert!(cx.debug_bounds("settings-scroll").is_some());
    assert!(
        cx.debug_bounds("nav-tracks").is_none() && cx.debug_bounds("search-input").is_none(),
        "modal 打开时背景交互树应卸载（不进入焦点/AccessKit）"
    );

    // modal 打开时全局 Space 不应播放。
    cx.simulate_keystrokes("space");
    assert!(
        !actions.borrow().contains(&UiAction::TogglePlay),
        "modal 打开时 Space 不应触发播放：{:?}",
        actions.borrow()
    );

    // 点击对话框内部（标题空白）不应关闭。
    let modal = bounds(cx, "settings-modal");
    cx.simulate_click(
        point(modal.left() + px(60.), modal.top() + px(20.)),
        Modifiers::default(),
    );
    refresh(cx);
    assert!(
        cx.debug_bounds("settings-modal").is_some(),
        "点击 dialog 内部不应关闭设置"
    );

    // 点击遮罩只关闭 modal；背景树重新挂载，但不激活导航。
    cx.simulate_click(point(px(20.), px(20.)), Modifiers::default());
    refresh(cx);
    assert!(
        cx.debug_bounds("settings-modal").is_none(),
        "点击遮罩应关闭设置"
    );
    assert!(cx.debug_bounds("nav-tracks").is_some(), "关闭后背景应恢复");
    assert!(
        cx.debug_bounds("track-0").is_none(),
        "点击不应穿透到背景导航"
    );

    // Ctrl+, 打开，关闭按钮关闭。
    cx.simulate_keystrokes("ctrl-,");
    refresh(cx);
    assert!(
        cx.debug_bounds("settings-modal").is_some(),
        "Ctrl+, 应打开设置"
    );
    click(cx, "settings-close");
    assert!(
        cx.debug_bounds("settings-modal").is_none(),
        "关闭按钮应关闭设置"
    );
}

#[gpui::test]
fn settings_fields_commit_once_and_esc_only_cancels(cx: &mut TestAppContext) {
    let (view, cx) = open(
        cx,
        model_with_folders(),
        UiPreferences::default(),
        1280.0,
        800.0,
    );
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);

    // Enter 提交路径；输入期间不发动作。
    click(cx, "settings-path-1");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("/music/new");
    assert!(
        actions.borrow().is_empty(),
        "每键输入不应发动作：{:?}",
        actions.borrow()
    );
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::SetLibraryFolderPath {
            index: 1,
            path: "/music/new".to_owned(),
        }],
        "Enter 应只提交一次路径"
    );

    // Esc 只取消草稿，不关闭 modal、不发动作。
    actions.borrow_mut().clear();
    click(cx, "settings-path-1");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("cancelled");
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(
        cx.debug_bounds("settings-modal").is_some(),
        "字段 Esc 不应关闭设置"
    );
    assert!(
        actions.borrow().is_empty(),
        "Esc 不应发目录动作：{:?}",
        actions.borrow()
    );

    // excludes 的 Enter 只提交一次。
    click(cx, "settings-excludes-1");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("@eaDir, *.tmp");
    assert!(actions.borrow().is_empty());
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::SetLibraryFolderExcludes {
            index: 1,
            excludes: "@eaDir, *.tmp".to_owned(),
        }]
    );
}

#[gpui::test]
fn settings_row_actions_and_indices_survive_add_remove(cx: &mut TestAppContext) {
    let (view, cx) = open(
        cx,
        model_with_folders(),
        UiPreferences::default(),
        1280.0,
        800.0,
    );
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);

    click(cx, "settings-add-folder");
    assert_eq!(*actions.borrow(), vec![UiAction::AddLibraryFolder]);

    actions.borrow_mut().clear();
    click(cx, "settings-browse-0");
    assert_eq!(*actions.borrow(), vec![UiAction::BrowseLibraryFolder(0)]);

    actions.borrow_mut().clear();
    click(cx, "settings-recursive-1");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::SetLibraryFolderRecursive {
            index: 1,
            recursive: true,
        }]
    );

    actions.borrow_mut().clear();
    click(cx, "settings-remove-0");
    assert_eq!(*actions.borrow(), vec![UiAction::RemoveLibraryFolder(0)]);

    actions.borrow_mut().clear();
    click(cx, "settings-scan");
    assert_eq!(*actions.borrow(), vec![UiAction::ScanLibrary]);

    // 追加目录后，第二行仍是原来的 B，提交索引保持 1。
    actions.borrow_mut().clear();
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.library_folders.push(folder("/music/c", true, &[]));
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    click(cx, "settings-excludes-1");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("after-add");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::SetLibraryFolderExcludes {
            index: 1,
            excludes: "after-add".to_owned(),
        }],
        "追加目录后不应写错行"
    );

    // 删除第一行后，B 变为 index 0，草稿仍跟着 B。
    actions.borrow_mut().clear();
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.library_folders.remove(0);
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    click(cx, "settings-excludes-0");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("after-remove");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::SetLibraryFolderExcludes {
            index: 0,
            excludes: "after-remove".to_owned(),
        }],
        "删除目录后应按新索引提交原行"
    );
}

#[gpui::test]
fn settings_presets_and_layout_drag_commit_once(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1400.0);
    let (_recorder, _actions, prefs) = observe(&view, cx);
    open_settings_panel(cx);

    for (index, preset) in LayoutPreset::ALL.into_iter().enumerate() {
        prefs.borrow_mut().clear();
        click(
            cx,
            [
                "settings-preset-0",
                "settings-preset-1",
                "settings-preset-2",
                "settings-preset-3",
            ][index],
        );
        let recorded = prefs.borrow().clone();
        assert_eq!(
            recorded.len(),
            1,
            "预设 {preset:?} 应只提交一次：{recorded:?}"
        );
        assert_eq!(recorded[0].preset, preset);
    }
    // 回到经典布局，三条把手都存在。
    prefs.borrow_mut().clear();
    click(cx, "settings-preset-0");
    click(cx, "settings-close");

    // 进入布局编辑：可见三条把手。
    click(cx, "layout-edit");
    assert!(cx.debug_bounds("edit-banner").is_some());
    assert!(cx.debug_bounds("resize-nav").is_some());
    assert!(cx.debug_bounds("resize-inspector").is_some());
    assert!(cx.debug_bounds("resize-playbar").is_some());

    prefs.borrow_mut().clear();
    let handle = bounds(cx, "resize-nav");
    let start = handle.center();
    cx.simulate_mouse_move(start, None, Modifiers::default());
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let nav_before = bounds(cx, "nav").size.width.as_f32();
    cx.simulate_mouse_move(
        point(start.x + px(600.), start.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "拖动中不应提交偏好");
    assert!(
        bounds(cx, "nav").size.width.as_f32() > nav_before,
        "拖动应实时预览导航宽度"
    );
    cx.simulate_mouse_up(
        point(start.x + px(600.), start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    let recorded = prefs.borrow().clone();
    assert_eq!(recorded.len(), 1, "松手应恰提交一次：{recorded:?}");
    assert_eq!(recorded[0].nav_width, 320.0, "导航宽度应 clamp 到上限");

    // 播放栏向下拖，clamp 到最小高度；期间 0 提交。
    prefs.borrow_mut().clear();
    let handle = bounds(cx, "resize-playbar");
    let start = handle.center();
    cx.simulate_mouse_move(start, None, Modifiers::default());
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(start.x, start.y + px(80.)),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty());
    cx.simulate_mouse_up(
        point(start.x, start.y + px(80.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    let recorded = prefs.borrow().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].playbar_height, 80.0,
        "播放栏高度应 clamp 到下限"
    );

    // 拖动中 Esc 取消未提交尺寸，不发偏好。
    prefs.borrow_mut().clear();
    let handle = bounds(cx, "resize-inspector");
    let start = handle.center();
    cx.simulate_mouse_move(start, None, Modifiers::default());
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(start.x - px(200.), start.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(prefs.borrow().is_empty(), "Esc 取消不应提交偏好");
    assert!(
        cx.debug_bounds("edit-banner").is_some(),
        "Esc 取消拖动仍在编辑态"
    );

    // 再按 Esc 退出编辑，把手消失。
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(cx.debug_bounds("edit-banner").is_none());
    assert!(cx.debug_bounds("resize-nav").is_none());
    assert!(cx.debug_bounds("resize-inspector").is_none());
}

#[gpui::test]
fn settings_tab_trap_keeps_focus_inside_modal(cx: &mut TestAppContext) {
    let (view, cx) = open(
        cx,
        model_with_folders(),
        UiPreferences::default(),
        1280.0,
        800.0,
    );
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);

    // 打开时焦点在“关闭”；两次 Tab 后应落在第一行路径输入，而不是背景搜索/导航。
    cx.simulate_keystrokes("tab tab");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("/tabbed");
    assert!(actions.borrow().is_empty(), "输入期间不应发动作");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::SetLibraryFolderPath {
            index: 0,
            path: "/tabbed".to_owned(),
        }],
        "Tab 焦点应留在 modal 的目录字段内"
    );
}

#[gpui::test]
fn layout_edit_shortcut_uses_persisted_binding(cx: &mut TestAppContext) {
    let mut prefs = UiPreferences::default();
    prefs
        .shortcuts
        .set(Command::LayoutEdit, KeyCombo::parse("F3").unwrap());
    let (view, cx) = open(cx, demo(), prefs, 1280.0, 800.0);
    let _recorder = observe(&view, cx);

    cx.simulate_keystrokes("f2");
    refresh(cx);
    assert!(
        cx.debug_bounds("edit-banner").is_none(),
        "改绑后 F2 不应进入布局编辑"
    );
    cx.simulate_keystrokes("f3");
    refresh(cx);
    assert!(
        cx.debug_bounds("edit-banner").is_some(),
        "F3 应进入布局编辑"
    );
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(
        cx.debug_bounds("edit-banner").is_none(),
        "Esc 应退出布局编辑"
    );
}

#[gpui::test]
fn settings_scanning_state_fits_min_window_and_disables_actions(cx: &mut TestAppContext) {
    let mut model = model_with_folders();
    model.scanning = true;
    model.status = Some("正在扫描…".to_owned());
    let (view, cx) = open(cx, model, UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);

    let modal = bounds(cx, "settings-modal");
    assert!(modal.left().as_f32() >= 0.0 && modal.right().as_f32() <= 1040.0);
    assert!(modal.top().as_f32() >= 0.0 && modal.bottom().as_f32() <= 640.0);
    assert!(cx.debug_bounds("settings-scroll").is_some());
    assert!(
        cx.debug_bounds("settings-status").is_some(),
        "扫描状态应可见"
    );

    click(cx, "settings-scan");
    click(cx, "settings-remove-0");
    assert!(
        actions.borrow().is_empty(),
        "扫描期间扫描/移除应禁用：{:?}",
        actions.borrow()
    );
}

#[gpui::test]
fn settings_keeps_prefs_failure_banner_and_retry(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 800.0);
    let (_recorder, _actions, prefs) = observe(&view, cx);
    open_settings_panel(cx);

    cx.update(|_, app| {
        view.update(app, |view, cx| view.set_preferences_save_failed(true, cx));
    });
    refresh(cx);
    assert!(
        cx.debug_bounds("prefs-retry").is_some(),
        "设置 modal 内应保留保存失败重试"
    );

    click(cx, "prefs-retry");
    assert_eq!(prefs.borrow().len(), 1, "重试应只提交一次完整偏好");

    cx.update(|_, app| {
        view.update(app, |view, cx| view.set_preferences_save_failed(false, cx));
    });
    refresh(cx);
    assert!(
        cx.debug_bounds("prefs-retry").is_none(),
        "恢复后重试提示应消失"
    );
    assert!(cx.debug_bounds("settings-modal").is_some());
}

#[gpui::test]
fn settings_colliding_paths_keep_drafts_on_their_rows(cx: &mut TestAppContext) {
    let (view, cx) = open(
        cx,
        model_with_folders(),
        UiPreferences::default(),
        1280.0,
        800.0,
    );
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);

    // 第二行 excludes 未提交草稿。
    click(cx, "settings-excludes-1");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("draftB");
    assert!(actions.borrow().is_empty());

    // Browse 第一行到与第二行相同的路径：[A,B] -> [B,B]，长度不变按 index 保留。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.library_folders[0].path = "/music/b".to_owned();
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);

    // 第二行仍是 draftB，提交到 index 1。
    click(cx, "settings-excludes-1");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::SetLibraryFolderExcludes {
            index: 1,
            excludes: "draftB".to_owned(),
        }],
        "重复路径时草稿必须留在原行"
    );

    // 第一行没有拿到 draftB；未改变字段 Enter 不写。
    actions.borrow_mut().clear();
    click(cx, "settings-excludes-0");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert!(
        actions.borrow().is_empty(),
        "另一行不应收到 draftB 或发出空提交：{:?}",
        actions.borrow()
    );
}

#[gpui::test]
fn settings_removing_duplicate_path_drops_stale_draft(cx: &mut TestAppContext) {
    let model = UiModel {
        library_folders: vec![
            folder("/music/b", true, &[]),
            folder("/music/b", false, &["x"]),
        ],
        library_path: Some("/music/b".to_owned()),
        ..UiModel::default()
    };
    let (view, cx) = open(cx, model, UiPreferences::default(), 1280.0, 800.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);

    click(cx, "settings-excludes-1");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("draftB");
    actions.borrow_mut().clear();

    // 删除重复路径的第一行：长度变化保守重建，不能把 draftB 递给剩下的行。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.library_folders.remove(0);
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    click(cx, "settings-apply-excludes-0");
    assert!(
        actions.borrow().is_empty(),
        "删除重复目录后不应把旧草稿写到新行：{:?}",
        actions.borrow()
    );
}

#[gpui::test]
fn settings_noop_and_repeated_enter_are_deduped(cx: &mut TestAppContext) {
    let (view, cx) = open(
        cx,
        model_with_folders(),
        UiPreferences::default(),
        1280.0,
        800.0,
    );
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);

    // 未改变字段 Enter / Apply：零动作。
    click(cx, "settings-path-0");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert!(actions.borrow().is_empty(), "未改变路径 Enter 不应提交");
    click(cx, "settings-apply-path-0");
    click(cx, "settings-apply-excludes-0");
    assert!(actions.borrow().is_empty(), "未改变字段 Apply 不应提交");

    // 改为新值：held Enter 不发，正常 Enter 发一次，再 Enter 不重复。
    click(cx, "settings-path-0");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("/new-path");
    cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
        is_held: true,
        prefer_character_input: false,
    });
    cx.run_until_parked();
    assert!(actions.borrow().is_empty(), "按住重复的 Enter 不应提交");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::SetLibraryFolderPath {
            index: 0,
            path: "/new-path".to_owned(),
        }]
    );
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(actions.borrow().len(), 1, "宿主回填前重复 Enter 不应连续写");
    click(cx, "settings-apply-path-0");
    click(cx, "settings-apply-excludes-0");
    assert_eq!(actions.borrow().len(), 1, "提交后 Apply 不应重复写");
}

#[gpui::test]
fn layout_drag_ignores_noop_and_lost_release(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 800.0);
    let (_recorder, _actions, prefs) = observe(&view, cx);
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    click(cx, "layout-edit");
    prefs.borrow_mut().clear();

    // 仅点击把手（无移动）零写入。
    let handle = bounds(cx, "resize-nav");
    let start = handle.center();
    cx.simulate_mouse_move(start, None, Modifiers::default());
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "无移动的点击不应写偏好");
    let nav_before = bounds(cx, "nav").size.width.as_f32();

    // 拖动后移动事件显示左键已丢：回退预览，后续 release 不提交。
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(start.x + px(100.), start.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(bounds(cx, "nav").size.width.as_f32() > nav_before);
    cx.simulate_mouse_move(
        point(start.x + px(120.), start.y),
        None,
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty());
    assert_eq!(bounds(cx, "nav").size.width.as_f32(), nav_before);
    cx.simulate_mouse_up(
        point(start.x + px(120.), start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "丢失松手后的 release 不应提交");

    // 窗口失活取消 pending 拖动。
    let handle = bounds(cx, "resize-nav");
    let start = handle.center();
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(start.x + px(100.), start.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    cx.deactivate_window();
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty());
    assert_eq!(bounds(cx, "nav").size.width.as_f32(), nav_before);
    cx.simulate_mouse_up(
        point(start.x + px(100.), start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "失活后的 release 不应提交");
}

#[gpui::test]
fn settings_path_and_excludes_have_separate_commit_buttons(cx: &mut TestAppContext) {
    let (view, cx) = open(
        cx,
        model_with_folders(),
        UiPreferences::default(),
        1040.0,
        640.0,
    );
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);
    let modal = bounds(cx, "settings-modal");
    assert!(modal.right().as_f32() <= 1040.0 && modal.bottom().as_f32() <= 640.0);

    // 两个字段都先变成脏草稿。
    click(cx, "settings-path-0");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("/both-dirty");
    click(cx, "settings-excludes-0");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("both-ex");
    assert!(actions.borrow().is_empty(), "输入草稿不应发动作");

    // 只点“应用路径”：只发路径，不消费排除草稿。
    click(cx, "settings-apply-path-0");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::SetLibraryFolderPath {
            index: 0,
            path: "/both-dirty".to_owned(),
        }],
        "应用路径只能提交路径"
    );

    // 排除草稿仍在，再点“应用排除”：只发排除。
    actions.borrow_mut().clear();
    click(cx, "settings-apply-excludes-0");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::SetLibraryFolderExcludes {
            index: 0,
            excludes: "both-ex".to_owned(),
        }],
        "应用排除只能提交排除"
    );
}

#[gpui::test]
fn settings_audio_toggles_convert_and_eq_commit_once(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 2200.0);
    let (_recorder, _actions, prefs) = observe(&view, cx);
    open_settings_panel(cx);

    click(cx, "settings-replaygain");
    assert_eq!(prefs.borrow().len(), 1);
    assert!(!prefs.borrow().last().unwrap().replaygain);

    prefs.borrow_mut().clear();
    click(cx, "settings-eq-enabled");
    click(cx, "settings-eq-enabled");
    let recorded = prefs.borrow().clone();
    assert_eq!(recorded.len(), 2, "EQ 开关每次点击只提交一次");
    assert!(recorded.last().unwrap().eq_enabled);

    prefs.borrow_mut().clear();
    click(cx, "settings-convert-1");
    let recorded = prefs.borrow().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].convert_format, "mp3");

    // EQ 拖动：期间 0 提交，松手一次；x=75% => +6.0 dB。
    prefs.borrow_mut().clear();
    let slider = bounds(cx, "settings-eq-2");
    let start = slider.center();
    let end = point(slider.left() + slider.size.width * 0.75, start.y);
    cx.simulate_mouse_move(start, None, Modifiers::default());
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "EQ 拖动中不应写偏好");
    cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    let recorded = prefs.borrow().clone();
    assert_eq!(recorded.len(), 1, "EQ 松手应恰提交一次");
    assert!((recorded[0].eq_gains[2] - 6.0).abs() < 0.51);

    // 键盘调节：点击当前值处聚焦（无变化不写），右键一次提交 +0.5。
    prefs.borrow_mut().clear();
    let current = recorded[0].eq_gains[2];
    let fraction = (current + 12.0) / 24.0;
    let at = point(
        slider.left() + slider.size.width * fraction,
        slider.center().y,
    );
    cx.simulate_click(at, Modifiers::default());
    assert!(prefs.borrow().is_empty(), "点击当前值不应写偏好");
    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    let recorded = prefs.borrow().clone();
    assert_eq!(recorded.len(), 1, "键盘调节应单次提交");
    assert!((recorded[0].eq_gains[2] - (current + 0.5)).abs() < 0.01);

    // 重置：一次提交全 0。
    prefs.borrow_mut().clear();
    click(cx, "settings-eq-reset");
    let recorded = prefs.borrow().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].eq_gains, [0.0; 5]);

    // 拖动中 Esc：取消预览，不提交，modal 不关闭。
    prefs.borrow_mut().clear();
    let start = slider.center();
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(slider.left() + slider.size.width * 0.25, start.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(prefs.borrow().is_empty(), "Esc 取消 EQ 拖动不应写偏好");
    assert!(cx.debug_bounds("settings-modal").is_some());
    cx.simulate_mouse_up(
        point(slider.left() + slider.size.width * 0.25, start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "取消后的 release 不应提交");

    // 移动事件显示左键已丢：取消预览，后续 release 不提交。
    prefs.borrow_mut().clear();
    let start = slider.center();
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(slider.left() + slider.size.width * 0.25, start.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty());
    cx.simulate_mouse_move(
        point(slider.left() + slider.size.width * 0.3, start.y),
        None,
        Modifiers::default(),
    );
    cx.run_until_parked();
    cx.simulate_mouse_up(
        point(slider.left() + slider.size.width * 0.3, start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "丢松手后的 release 不应提交");

    // 窗口失活也取消 pending EQ 拖动。
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(slider.left() + slider.size.width * 0.7, start.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    cx.deactivate_window();
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "失活后、release 前不应提交");
    cx.simulate_mouse_up(
        point(slider.left() + slider.size.width * 0.7, start.y),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "失活后的 release 不应提交");
}

#[gpui::test]
fn settings_columns_visibility_order_width_and_custom_format(cx: &mut TestAppContext) {
    let mut prefs = UiPreferences::default();
    let mut columns = prefs.columns.columns_for("albums");
    for column in &mut columns {
        if column.field == "artist" {
            column.width = Some(123.0);
        }
    }
    prefs.columns.set_columns("albums", columns);

    let (view, cx) = open(cx, demo(), prefs, 1280.0, 2200.0);
    let (_recorder, _actions, submitted) = observe(&view, cx);
    open_settings_panel(cx);

    // 标题列不能隐藏。
    click(cx, "settings-col-visible-title");
    assert!(submitted.borrow().is_empty());

    click(cx, "settings-col-visible-artist");
    let recorded = submitted.borrow().clone();
    assert_eq!(recorded.len(), 1);
    assert!(
        !recorded[0]
            .columns
            .columns_for("albums")
            .iter()
            .find(|column| column.field == "artist")
            .unwrap()
            .visible
    );

    submitted.borrow_mut().clear();
    click(cx, "settings-col-up-duration");
    let recorded = submitted.borrow().clone();
    assert_eq!(recorded.len(), 1);
    let columns = recorded[0].columns.columns_for("albums");
    let order: Vec<&str> = columns.iter().map(|column| column.field.as_str()).collect();
    assert!(
        order.iter().position(|field| *field == "duration")
            < order.iter().position(|field| *field == "rating"),
        "上移后顺序应改变：{order:?}"
    );
    assert_eq!(
        columns
            .iter()
            .find(|column| column.field == "artist")
            .and_then(|column| column.width),
        Some(123.0),
        "列宽语义应保留"
    );

    submitted.borrow_mut().clear();
    click(cx, "settings-custom-visible");
    assert_eq!(submitted.borrow().len(), 1);
    assert!(submitted.borrow()[0].columns.show_custom);

    // 非法格式显示错误，不提交、不改旧值。
    submitted.borrow_mut().clear();
    click(cx, "settings-custom-format");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("%title");
    assert!(submitted.borrow().is_empty(), "未确认草稿不应写偏好");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert!(submitted.borrow().is_empty(), "非法格式不应提交");
    assert!(cx.debug_bounds("settings-custom-error").is_some());

    // Esc 取消草稿后，合法格式可一次提交。
    cx.simulate_keystrokes("escape");
    click(cx, "settings-custom-format");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("%title% (%artist%)");
    click(cx, "settings-custom-apply");
    let recorded = submitted.borrow().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].columns.custom_format, "%title% (%artist%)");
}

#[gpui::test]
fn settings_shortcuts_apply_conflicts_and_validation(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 2200.0);
    let (_recorder, _actions, submitted) = observe(&view, cx);
    open_settings_panel(cx);

    // 有效新绑定：Enter 提交一次。
    click(cx, "settings-shortcut-play_pause");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("K");
    assert!(submitted.borrow().is_empty(), "未确认快捷键不应写偏好");
    cx.simulate_keystrokes("enter");
    let recorded = submitted.borrow().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].shortcuts.combo_for(Command::PlayPause),
        KeyCombo::parse("K")
    );

    // 冲突：Next 改成 K 应报错且不提交。
    submitted.borrow_mut().clear();
    click(cx, "settings-shortcut-next");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("K");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert!(submitted.borrow().is_empty(), "冲突不应提交");
    assert!(cx.debug_bounds("settings-shortcut-error-next").is_some());

    // 改用 J，并用按钮提交一次。
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("J");
    click(cx, "settings-shortcut-apply-next");
    let recorded = submitted.borrow().clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].shortcuts.combo_for(Command::Next),
        KeyCombo::parse("J")
    );

    // 无法识别的值不提交，旧绑定保留。
    let before_invalid = submitted.borrow().len();
    click(cx, "settings-shortcut-search");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("bogus");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(submitted.borrow().len(), before_invalid);
    assert!(cx.debug_bounds("settings-shortcut-error-search").is_some());
    assert_eq!(
        submitted
            .borrow()
            .last()
            .and_then(|prefs| prefs.shortcuts.combo_for(Command::Search)),
        KeyCombo::parse("Ctrl+F"),
        "失败后旧绑定应保留"
    );
}

#[gpui::test]
fn settings_scrolls_to_lower_sections_at_min_window(cx: &mut TestAppContext) {
    let (view, cx) = open(
        cx,
        model_with_folders(),
        UiPreferences::default(),
        1040.0,
        640.0,
    );
    let (_recorder, _actions, prefs) = observe(&view, cx);
    open_settings_panel(cx);

    let scroll = bounds(cx, "settings-scroll");
    let before = bounds(cx, "settings-shortcut-play_pause");
    cx.simulate_event(ScrollEvent {
        position: scroll.center(),
        delta: ScrollDelta::Pixels(point(px(0.), scroll.top() - before.top() + px(20.))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    refresh(cx);
    let after = bounds(cx, "settings-shortcut-play_pause");
    assert!(
        after.top() < before.top(),
        "滚动后快捷键区应向上移动：before={before:?} after={after:?}"
    );
    assert!(cx.debug_bounds("settings-modal").is_some());

    // 滚动后的小窗控件仍可操作。
    click(cx, "settings-shortcut-play_pause");
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("K");
    cx.simulate_keystrokes("enter");
    let recorded = prefs.borrow().clone();
    assert_eq!(recorded.len(), 1, "快捷键应只提交一次偏好");
    assert_eq!(
        recorded[0].shortcuts.combo_for(Command::PlayPause),
        KeyCombo::parse("K")
    );
}

#[gpui::test]
fn settings_focus_order_reaches_audio_controls(cx: &mut TestAppContext) {
    let (view, cx) = open(
        cx,
        UiModel::default(),
        UiPreferences::default(),
        1040.0,
        640.0,
    );
    let (_recorder, _actions, prefs) = observe(&view, cx);
    open_settings_panel(cx);

    // 空目录时顺序：关闭、添加、扫描、刷新设备、系统默认、ReplayGain、EQ 开关、
    // 重置、第 1 段滑杆。
    cx.simulate_keystrokes("tab tab tab tab tab tab tab tab");
    cx.simulate_keystrokes("right");
    refresh(cx);
    let recorded = prefs.borrow().clone();
    assert_eq!(recorded.len(), 1, "焦点应到达 EQ 滑杆并可键盘提交");
    assert_eq!(recorded[0].eq_gains[0], 0.5);
    assert!(cx.debug_bounds("settings-modal").is_some());
}

#[gpui::test]
fn settings_choose_an_output_device(cx: &mut TestAppContext) {
    let device = |id: &str| OutputDeviceItem {
        id: id.into(),
        name: format!("设备 {id}"),
    };
    // 选定的设备已拔掉，仍要列出来。
    let model = UiModel {
        output_devices: vec![device("a"), device("b")],
        output_device: Some(device("gone")),
        ..UiModel::default()
    };
    let (view, cx) = open(cx, model, UiPreferences::default(), 1280.0, 2200.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);
    assert!(cx.debug_bounds("settings-output-3").is_some());
    click(cx, "settings-output-2");
    click(cx, "settings-output-0");
    click(cx, "settings-output-refresh");
    assert_eq!(
        *actions.borrow(),
        [
            UiAction::SetOutputDevice(Some("b".into())),
            UiAction::SetOutputDevice(None),
            UiAction::RefreshOutputDevices,
        ]
    );
}

#[gpui::test]
fn custom_column_renders_actual_formatted_track_text(cx: &mut TestAppContext) {
    let mut prefs = UiPreferences::default();
    prefs.columns.show_custom = true;
    prefs.columns.custom_format = "%artist% - %title%".to_owned();
    let mut columns = prefs.columns.columns_for("albums");
    for column in &mut columns {
        if column.field != "title" {
            column.visible = false;
        }
    }
    prefs.columns.set_columns("albums", columns);

    let (view, cx) = open(cx, demo(), prefs, 1280.0, 800.0);
    let _recorder = observe(&view, cx);
    click(cx, "nav-tracks");
    assert!(
        cx.debug_bounds(leaked(
            "custom-cell-track-2-Daft Punk - Get Lucky".to_owned()
        ))
        .is_some(),
        "可见曲目应渲染实际格式化文本"
    );

    // 非法模板沿用旧渲染的“格式错误”回退。
    let mut bad = UiPreferences::default();
    bad.columns.show_custom = true;
    bad.columns.custom_format = "%title".to_owned();
    let mut columns = bad.columns.columns_for("albums");
    for column in &mut columns {
        if column.field != "title" {
            column.visible = false;
        }
    }
    bad.columns.set_columns("albums", columns);
    let (view, cx) = open(cx, demo(), bad, 1280.0, 800.0);
    let _recorder = observe(&view, cx);
    click(cx, "nav-tracks");
    assert!(
        cx.debug_bounds(leaked("custom-cell-track-2-格式错误".to_owned()))
            .is_some(),
        "非法模板应回退为格式错误"
    );
}

#[gpui::test]
fn settings_eq_keyboard_ignored_during_drag_and_disabled_reset(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 2200.0);
    let (_recorder, _actions, prefs) = observe(&view, cx);
    open_settings_panel(cx);

    let slider = bounds(cx, "settings-eq-0");
    let start = slider.center();
    let drag_to = point(slider.left() + slider.size.width * 0.7, start.y);

    // 拖动进行中按方向键：不提交；Esc 仍取消，生效值不变。
    prefs.borrow_mut().clear();
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(drag_to, Some(MouseButton::Left), Modifiers::default());
    cx.run_until_parked();
    cx.simulate_keystrokes("right");
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "拖动中键盘调节不应提交");
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(prefs.borrow().is_empty(), "Esc 取消后不应提交");
    assert!(cx.debug_bounds("settings-modal").is_some());
    cx.simulate_mouse_up(drag_to, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "取消后的 release 不应提交");

    // 遮罩上 release：取消 pending，不写偏好。
    prefs.borrow_mut().clear();
    cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(
        point(slider.left() + slider.size.width * 0.8, start.y),
        Some(MouseButton::Left),
        Modifiers::default(),
    );
    cx.run_until_parked();
    cx.simulate_mouse_up(
        point(px(20.), px(20.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(prefs.borrow().is_empty(), "遮罩 release 不应提交 EQ");
    assert!(cx.debug_bounds("settings-modal").is_some());

    // release 落在遮罩上必须清掉拖动残留：鼠标不动，Right 应立即按拖动前的生效值 +0.5 提交一次。
    cx.simulate_keystrokes("right");
    refresh(cx);
    let recorded = prefs.borrow().clone();
    assert_eq!(recorded.len(), 1, "遮罩 release 后键盘调节应只提交一次");
    assert_eq!(
        recorded[0].eq_gains,
        [0.5, 0.0, 0.0, 0.0, 0.0],
        "应从拖动前的生效值 +0.5，不能用拖动草稿"
    );

    // EQ 关闭但增益非零：重置仍可用，且只提交一次。
    let prefs_disabled = UiPreferences {
        eq_enabled: false,
        eq_gains: [3.0, 0.0, 0.0, 0.0, 0.0],
        ..UiPreferences::default()
    };
    let (view, cx) = open(cx, demo(), prefs_disabled, 1280.0, 2200.0);
    let (_recorder, _actions, submitted) = observe(&view, cx);
    open_settings_panel(cx);
    click(cx, "settings-eq-reset");
    let recorded = submitted.borrow().clone();
    assert_eq!(recorded.len(), 1, "disabled EQ reset 应只提交一次");
    assert!(!recorded[0].eq_enabled);
    assert_eq!(recorded[0].eq_gains, [0.0; 5]);
}

fn assert_inside_viewport(cx: &mut VisualTestContext, selector: &'static str, what: &str) {
    let scroll = bounds(cx, "settings-scroll");
    let target = bounds(cx, selector);
    assert!(
        target.top() >= scroll.top() && target.bottom() <= scroll.bottom(),
        "{what} 应滚入可视区：scroll={scroll:?} target={target:?}"
    );
}

#[gpui::test]
fn settings_keyboard_focus_scrolls_controls_into_view(cx: &mut TestAppContext) {
    let (view, cx) = open(
        cx,
        UiModel::default(),
        UiPreferences::default(),
        1040.0,
        640.0,
    );
    let (_recorder, _actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);

    // 正向：45 次 Tab 到自定义格式输入，再多 3 次到第一条快捷键输入。
    for _ in 0..45 {
        cx.simulate_keystrokes("tab");
        refresh(cx);
    }
    assert_inside_viewport(cx, "settings-custom-format", "自定义格式输入");
    for _ in 0..3 {
        cx.simulate_keystrokes("tab");
        refresh(cx);
    }
    assert_inside_viewport(cx, "settings-shortcut-play_pause", "首条快捷键输入");
    // 再 13 + 5 + 1 次到令牌输入，它起初在可视区下方。
    for _ in 0..18 {
        cx.simulate_keystrokes("tab");
        refresh(cx);
    }
    assert_inside_viewport(cx, "settings-listenbrainz-token", "ListenBrainz 令牌输入");

    // 反向：Shift+Tab 从关闭按钮回绕到最后一个按钮，再往前逐个经过服务设置。
    let (view, cx) = open(
        cx,
        UiModel::default(),
        UiPreferences::default(),
        1040.0,
        640.0,
    );
    let (_recorder, _actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);
    cx.simulate_keystrokes("shift-tab");
    refresh(cx);
    assert_inside_viewport(cx, "settings-lastfm-authorize", "最后一个按钮");
    for _ in 0..4 {
        cx.simulate_keystrokes("shift-tab");
        refresh(cx);
    }
    assert_inside_viewport(cx, "settings-listenbrainz-token", "ListenBrainz 令牌输入");
    for _ in 0..7 {
        cx.simulate_keystrokes("shift-tab");
        refresh(cx);
    }
    assert_inside_viewport(
        cx,
        "settings-shortcut-apply-layout_edit",
        "最后一条快捷键应用按钮",
    );
    for _ in 0..13 {
        cx.simulate_keystrokes("shift-tab");
        refresh(cx);
    }
    assert_inside_viewport(cx, "settings-custom-apply", "自定义格式应用按钮");
}

/// 在指定位置右键，用于打开曲目右键菜单。
fn right_click_at(cx: &mut VisualTestContext, position: gpui::Point<gpui::Pixels>) {
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
    refresh(cx);
    cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
    refresh(cx);
}

/// 真实完整的按键：同时派发 keydown 与 keyup（GPUI 的按钮激活在 keyup 上）。
fn press_key(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = Keystroke::parse(key).unwrap();
    cx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(PlatformInput::KeyUp(KeyUpEvent { keystroke }), cx);
    });
    cx.run_until_parked();
}

/// 右键在指定 selectors 的中心按下，用于打开曲目右键菜单。
fn right_click(cx: &mut VisualTestContext, selector: &'static str) {
    let target = bounds(cx, selector);
    right_click_at(cx, target.center());
}

#[gpui::test]
fn playlists_reachable_in_four_presets_and_select_once(cx: &mut TestAppContext) {
    for preset in LayoutPreset::ALL {
        let prefs = UiPreferences {
            preset,
            ..UiPreferences::default()
        };
        let (view, cx) = open(cx, demo(), prefs, 1280.0, 900.0);
        let (_recorder, actions, _submitted) = observe(&view, cx);

        if preset.show_nav() {
            click(cx, "nav-playlists");
        } else {
            assert!(cx.debug_bounds("nav").is_none(), "{preset:?} 不应渲染侧栏");
            click(cx, "view-pill-2");
        }
        assert!(
            cx.debug_bounds("playlist-row-1").is_some(),
            "{preset:?} 应能进入播放列表页"
        );

        actions.borrow_mut().clear();
        click(cx, "playlist-row-1");
        assert_eq!(
            actions.borrow().as_slice(),
            &[UiAction::SelectPlaylist(1)],
            "{preset:?} 行点击应只载入不播放"
        );

        if preset.show_nav() {
            actions.borrow_mut().clear();
            click(cx, "nav-playlist-2");
            assert_eq!(
                actions.borrow().as_slice(),
                &[UiAction::SelectPlaylist(2)],
                "{preset:?} 侧栏应能选择播放列表"
            );
            assert!(cx.debug_bounds("playlist-selected-2").is_some());
        }
    }
}

#[gpui::test]
fn playlists_import_export_and_empty_create(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 900.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-playlists");
    assert!(
        cx.debug_bounds("playlist-row-1").is_some(),
        "宿主已有 Default 时列表非空"
    );
    assert!(
        cx.debug_bounds("playlist-create").is_some(),
        "新建按钮应在工具栏常驻"
    );

    // 非空列表也必须能直接新建，且只发一次。
    actions.borrow_mut().clear();
    click(cx, "playlist-create");
    assert_eq!(actions.borrow().as_slice(), &[UiAction::CreatePlaylist]);

    actions.borrow_mut().clear();
    click(cx, "playlist-import");
    assert_eq!(actions.borrow().as_slice(), &[UiAction::ImportPlaylist]);

    actions.borrow_mut().clear();
    click(cx, "playlist-export-1");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::ExportPlaylist(1)],
        "导出点击不应同时选中行"
    );

    let mut empty = demo();
    empty.playlists.clear();
    empty.auto_playlists.clear();
    let (view, cx) = open(cx, empty, UiPreferences::default(), 1280.0, 900.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-playlists");
    assert!(
        cx.debug_bounds("playlist-create").is_some(),
        "空态应有新建入口"
    );
    assert!(
        cx.debug_bounds("auto-new").is_some(),
        "自动列表新建入口应始终可见"
    );
    actions.borrow_mut().clear();
    click(cx, "playlist-create");
    assert_eq!(actions.borrow().as_slice(), &[UiAction::CreatePlaylist]);
}

#[gpui::test]
fn auto_playlist_dialog_validates_trims_and_cancels_without_action(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-playlists");

    actions.borrow_mut().clear();
    click(cx, "auto-new");
    assert!(cx.debug_bounds("auto-dialog").is_some());
    assert!(
        cx.debug_bounds("nav-playlists").is_none() && cx.debug_bounds("playlist-row-1").is_none(),
        "对话框应独占前台交互树"
    );
    assert!(actions.borrow().is_empty(), "打开对话框不应发动作");

    // 空值/只填名称：禁用创建，点了也不发动作。
    click(cx, "auto-submit");
    assert!(actions.borrow().is_empty() && cx.debug_bounds("auto-dialog").is_some());
    click(cx, "auto-name");
    cx.simulate_input(" 高评分 ");
    click(cx, "auto-submit");
    assert!(actions.borrow().is_empty(), "查询为空不应提交");
    assert!(cx.debug_bounds("auto-dialog").is_some());

    // 两个字段都填且带空白：提交时 trim，事件恰好一次。
    click(cx, "auto-query");
    cx.simulate_input(" rating:>=4 ");
    click(cx, "auto-submit");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::CreateAutoPlaylist {
            name: "高评分".to_owned(),
            query: "rating:>=4".to_owned(),
        }]
    );
    assert!(cx.debug_bounds("auto-dialog").is_none(), "提交后应关闭");
    assert!(
        cx.debug_bounds("playlist-row-1").is_some(),
        "关闭后应恢复背景"
    );

    // Esc 只关闭：不提交。
    actions.borrow_mut().clear();
    click(cx, "auto-new");
    cx.simulate_input("临时");
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(cx.debug_bounds("auto-dialog").is_none());
    assert!(actions.borrow().is_empty(), "Esc 取消不应发动作");

    // 取消按钮同理。
    click(cx, "auto-new");
    cx.simulate_input("临时");
    click(cx, "auto-cancel");
    assert!(cx.debug_bounds("auto-dialog").is_none());
    assert!(actions.borrow().is_empty(), "取消按钮不应发动作");

    // 焦点在按钮上时 Esc 同样只关闭。
    click(cx, "auto-new");
    cx.simulate_keystrokes("tab");
    refresh(cx);
    cx.simulate_keystrokes("tab");
    refresh(cx);
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(cx.debug_bounds("auto-dialog").is_none());
    assert!(actions.borrow().is_empty(), "按钮焦点 Esc 不应发动作");

    // 遮罩点击（对话框外的角落）只关闭。
    click(cx, "auto-new");
    let scrim = bounds(cx, "auto-scrim");
    cx.simulate_click(
        point(scrim.left() + px(20.), scrim.top() + px(20.)),
        Modifiers::default(),
    );
    refresh(cx);
    assert!(cx.debug_bounds("auto-dialog").is_none());
    assert!(actions.borrow().is_empty(), "遮罩点击不应发动作");

    // Tab 从名称到查询，Enter 提交；查询语法不在 UI 侧校验。
    click(cx, "auto-new");
    cx.simulate_input("宽松");
    cx.simulate_keystrokes("tab");
    refresh(cx);
    cx.simulate_input("???");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::CreateAutoPlaylist {
            name: "宽松".to_owned(),
            query: "???".to_owned(),
        }],
        "Tab 应移到查询字段，Enter 只提交一次"
    );
    assert!(cx.debug_bounds("auto-dialog").is_none());

    // 宿主回写状态后自动列表区立即可见。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.status = Some("已创建自动播放列表「宽松」".to_owned());
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(
        cx.debug_bounds(leaked(
            "playlist-status-已创建自动播放列表「宽松」".to_owned()
        ))
        .is_some(),
        "状态更新应显示在自动列表区"
    );
}

#[gpui::test]
fn auto_playlist_select_delete_and_stale_selection_cleared(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-playlists");

    actions.borrow_mut().clear();
    click(cx, "auto-row-1");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::SelectAutoPlaylist(1)]
    );
    assert!(cx.debug_bounds("auto-selected-1").is_some());

    actions.borrow_mut().clear();
    click(cx, "auto-delete-1");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::DeleteAutoPlaylist(1)],
        "删除点击不应同时选中行"
    );

    // 重载移除选中项后再以同一 id 出现：旧选中不应复活。
    click(cx, "auto-row-1");
    assert!(cx.debug_bounds("auto-selected-1").is_some());
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.auto_playlists.clear();
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.auto_playlists.push(fb_ui::model::AutoPlaylistItem {
                        id: 1,
                        name: "重新载入".to_owned(),
                        query: "rating:>=2".to_owned(),
                        count: 2,
                    });
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(
        cx.debug_bounds("auto-row-1").is_some() && cx.debug_bounds("auto-selected-1").is_none(),
        "重载后失效选中项应已清理"
    );

    // 普通列表同样清理：
    click(cx, "playlist-row-1");
    assert!(cx.debug_bounds("playlist-selected-1").is_some());
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.playlists.clear();
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.playlists.push(fb_ui::model::PlaylistItem {
                        id: 1,
                        name: "重新载入".to_owned(),
                        count: 3,
                    });
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(
        cx.debug_bounds("playlist-row-1").is_some()
            && cx.debug_bounds("playlist-selected-1").is_none(),
        "普通列表重载后失效选中项也应清理"
    );
}

#[gpui::test]
fn track_context_menu_adds_to_playlist_without_playing(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-tracks");

    actions.borrow_mut().clear();
    right_click(cx, "track-1");
    assert!(cx.debug_bounds("track-menu").is_some(), "右键应打开菜单");
    assert!(
        cx.debug_bounds("nav-tracks").is_none()
            && cx.debug_bounds("track-1").is_none()
            && cx.debug_bounds("search-input").is_none(),
        "菜单打开时背景交互树应卸载"
    );
    assert!(actions.borrow().is_empty(), "右键不应触发行播放");

    click(cx, "track-menu-item-1");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::AddTracksToPlaylist {
            playlist: 1,
            tracks: vec!["track-1".to_owned()],
        }],
        "菜单项只加入播放列表"
    );
    assert!(
        !actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::PlayTrack(_)))
    );
    assert!(cx.debug_bounds("track-menu").is_none(), "点击后菜单应关闭");

    // 键盘：菜单打开后首项获焦，Enter 激活一次。
    actions.borrow_mut().clear();
    right_click(cx, "track-1");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::AddTracksToPlaylist {
            playlist: 1,
            tracks: vec!["track-1".to_owned()],
        }],
        "菜单项应可键盘激活"
    );
    assert!(cx.debug_bounds("track-menu").is_none());

    // 点菜单外只关闭，不播放。
    actions.borrow_mut().clear();
    right_click(cx, "track-1");
    cx.simulate_click(point(px(5.), px(5.)), Modifiers::default());
    refresh(cx);
    assert!(cx.debug_bounds("track-menu").is_none());
    assert!(actions.borrow().is_empty(), "菜单外点击不应发动作");

    // Esc 只关闭。
    right_click(cx, "track-1");
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(cx.debug_bounds("track-menu").is_none());
    assert!(actions.borrow().is_empty(), "Esc 关闭菜单不应发动作");
}

#[gpui::test]
fn track_rating_click_sets_and_clears_without_play(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 900.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-tracks");

    actions.borrow_mut().clear();
    click(cx, "rating-0-3");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::SetRating {
            track: "track-0".to_owned(),
            rating: 3,
        }],
        "点第 3 颗星应只发评分，不冒泡播放"
    );

    // 宿主应用新评分后，再点同一颗星清除。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.tracks[0].rating = 3;
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    actions.borrow_mut().clear();
    click(cx, "rating-0-3");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::SetRating {
            track: "track-0".to_owned(),
            rating: 0,
        }],
        "再点同一颗星应清除评分"
    );
    assert!(
        !actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::PlayTrack(_)))
    );

    // 隐藏 rating 列后不再暴露星级控件。
    let mut prefs = UiPreferences::default();
    let mut columns = prefs.columns.columns_for("albums");
    for column in &mut columns {
        if column.field == "rating" {
            column.visible = false;
        }
    }
    prefs.columns.set_columns("albums", columns);
    let (view, cx) = open(cx, demo(), prefs, 1280.0, 900.0);
    let _recorder = observe(&view, cx);
    click(cx, "nav-tracks");
    assert!(
        cx.debug_bounds("rating-0-3").is_none(),
        "隐藏列不应另露星级"
    );
}

#[gpui::test]
fn playlist_create_toolbar_reachable_with_default_in_four_presets_at_min_window(
    cx: &mut TestAppContext,
) {
    let mut model = demo();
    model.playlists = vec![fb_ui::model::PlaylistItem {
        id: 1,
        name: "Default".to_owned(),
        count: 2,
    }];
    for preset in LayoutPreset::ALL {
        let prefs = UiPreferences {
            preset,
            ..UiPreferences::default()
        };
        let (view, cx) = open(cx, model.clone(), prefs, 1040.0, 640.0);
        let (_recorder, actions, _submitted) = observe(&view, cx);
        if preset.show_nav() {
            click(cx, "nav-playlists");
        } else {
            click(cx, "view-pill-2");
        }
        assert!(
            cx.debug_bounds("playlist-row-1").is_some(),
            "{preset:?} 应有 Default 列表"
        );
        assert!(
            cx.debug_bounds("playlist-create").is_some(),
            "{preset:?} 1040×640 下新建按钮应可见"
        );
        actions.borrow_mut().clear();
        click(cx, "playlist-create");
        assert_eq!(
            actions.borrow().as_slice(),
            &[UiAction::CreatePlaylist],
            "{preset:?} 新建应恰发一次"
        );
    }
}

#[gpui::test]
fn track_menu_is_modal_and_wraps_keyboard_focus(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-tracks");

    // 首项保持焦点：Shift+Tab 先回绕到底部的“编辑标签”，再到最后一个列表。
    actions.borrow_mut().clear();
    right_click(cx, "track-1");
    cx.simulate_keystrokes("shift-tab");
    refresh(cx);
    cx.simulate_keystrokes("shift-tab");
    refresh(cx);
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::AddTracksToPlaylist {
            playlist: 5,
            tracks: vec!["track-1".to_owned()],
        }],
        "Shift+Tab 应从首项回绕到末项"
    );
    assert!(
        !actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::PlayTrack(_)))
    );
    assert!(cx.debug_bounds("track-menu").is_none());

    // 正向 Tab 6 次（5 个列表 + 编辑标签）回到首项。
    actions.borrow_mut().clear();
    right_click(cx, "track-1");
    for _ in 0..6 {
        cx.simulate_keystrokes("tab");
        refresh(cx);
    }
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::AddTracksToPlaylist {
            playlist: 1,
            tracks: vec!["track-1".to_owned()],
        }],
        "Tab 应循环回首项"
    );

    // 菜单期间背景始终不挂载。
    actions.borrow_mut().clear();
    right_click(cx, "track-1");
    assert!(
        cx.debug_bounds("nav-tracks").is_none() && cx.debug_bounds("track-1").is_none(),
        "菜单独占交互树"
    );
    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(cx.debug_bounds("track-menu").is_none());
    assert!(actions.borrow().is_empty());
}

#[gpui::test]
fn track_menu_opens_from_focused_row_with_shift_f10(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-tracks");

    // 只按下不松开：行获得焦点，但不构成点击播放。
    let row = bounds(cx, "track-1");
    cx.simulate_mouse_down(row.center(), MouseButton::Left, Modifiers::default());
    refresh(cx);
    cx.simulate_keystrokes("shift-f10");
    refresh(cx);
    assert!(
        cx.debug_bounds("track-menu").is_some(),
        "Shift+F10 应打开菜单"
    );
    assert!(actions.borrow().is_empty(), "打开菜单不应发动作");

    // 菜单已遮挡，松手只落到 backdrop，不会补发 PlayTrack。
    cx.simulate_mouse_up(row.center(), MouseButton::Left, Modifiers::default());
    refresh(cx);
    assert!(cx.debug_bounds("track-menu").is_some());
    assert!(
        !actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::PlayTrack(_))),
        "松手不应误播放"
    );

    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::AddTracksToPlaylist {
            playlist: 1,
            tracks: vec!["track-1".to_owned()],
        }]
    );
}

#[gpui::test]
fn track_menu_stale_targets_do_not_emit(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-tracks");

    // 曲目被移除：菜单关闭，且不发动作。
    actions.borrow_mut().clear();
    right_click(cx, "track-1");
    assert!(cx.debug_bounds("track-menu").is_some());
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.tracks.retain(|track| track.id != "track-1");
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(
        cx.debug_bounds("track-menu").is_none(),
        "目标曲目消失后菜单应关闭"
    );
    assert!(actions.borrow().is_empty(), "失效曲目不应发动作");

    // 播放列表被移除：原位置不再发旧 ID，只可能命中当前模型里的列表。
    actions.borrow_mut().clear();
    right_click(cx, "track-2");
    let old_first = bounds(cx, "track-menu-item-1");
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.playlists.retain(|item| item.id != 1);
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(
        cx.debug_bounds("track-menu").is_some(),
        "曲目还在时菜单保留"
    );
    cx.simulate_click(old_first.center(), Modifiers::default());
    refresh(cx);
    for action in actions.borrow().iter() {
        if let UiAction::AddTracksToPlaylist { playlist, .. } = action {
            assert_ne!(*playlist, 1, "不得向已删除的播放列表发动作");
        }
    }
}

#[gpui::test]
fn track_menu_scrolls_long_list_inside_viewport_at_min_window(cx: &mut TestAppContext) {
    let mut model = demo();
    model.playlists = (1..=30)
        .map(|id| fb_ui::model::PlaylistItem {
            id: id as i64,
            name: format!("列表 {id}"),
            count: id,
        })
        .collect();
    let (view, cx) = open(cx, model, UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-tracks");

    // 在靠下的可见行右下角触发，菜单会被视口下边缘夹住。
    let row = bounds(cx, "track-5");
    right_click_at(cx, point(row.right() - px(24.), row.bottom() - px(6.)));
    let menu = bounds(cx, "track-menu");
    assert!(
        menu.left() >= px(0.)
            && menu.top() >= px(0.)
            && menu.right() <= px(1040.)
            && menu.bottom() <= px(640.),
        "菜单不应越出窗口：{menu:?}"
    );
    assert!(cx.debug_bounds("track-menu-scroll").is_some());

    // 29 次 Tab 到最后一项；每一步滚入视野。
    for _ in 0..29 {
        cx.simulate_keystrokes("tab");
        refresh(cx);
    }
    let last = bounds(cx, "track-menu-item-30");
    let menu = bounds(cx, "track-menu");
    assert!(
        last.top() >= menu.top() && last.bottom() <= menu.bottom(),
        "最后一项应滚入菜单可视区：menu={menu:?} last={last:?}"
    );
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::AddTracksToPlaylist {
            playlist: 30,
            tracks: vec!["track-5".to_owned()],
        }],
        "键盘应能正确加入最后一项"
    );
}

#[gpui::test]
fn removed_focused_track_does_not_retarget_to_new_index_owner(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-tracks");

    // 焦点放在 track-0（A）上，只按下不松开，避免播放。
    let row = bounds(cx, "track-0");
    cx.simulate_mouse_down(row.center(), MouseButton::Left, Modifiers::default());
    refresh(cx);
    cx.simulate_keystrokes("shift-f10");
    refresh(cx);
    assert!(cx.debug_bounds("track-menu").is_some(), "先证明入口可用");
    cx.simulate_keystrokes("escape");
    refresh(cx);
    cx.simulate_mouse_up(row.center(), MouseButton::Left, Modifiers::default());
    refresh(cx);

    // 重扫删掉 A，track-1 顶到 index 0：旧句柄不得套到新占用者身上。
    actions.borrow_mut().clear();
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.tracks.retain(|track| track.id != "track-0");
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    cx.simulate_keystrokes("shift-f10");
    refresh(cx);
    assert!(
        cx.debug_bounds("track-menu").is_none(),
        "焦点曲目已删除时 Shift+F10 不应作用于顶替的曲目"
    );
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert!(
        actions.borrow().is_empty(),
        "不应向顶替 index 0 的曲目发动作"
    );

    // 键盘焦点已回根：空格仍能触发全局播放快捷键。
    cx.simulate_keystrokes("space");
    refresh(cx);
    assert!(
        actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::TogglePlay)),
        "删除焦点行后键盘应恢复到根而不是失效"
    );
    assert!(
        !actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::PlayTrack(_)))
    );
}

#[gpui::test]
fn kept_focused_track_follows_id_after_reorder(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-tracks");

    // 焦点放在 track-2（A）。
    let row = bounds(cx, "track-2");
    cx.simulate_mouse_down(row.center(), MouseButton::Left, Modifiers::default());
    refresh(cx);

    // 删掉前面两首，A 从 index 2 移到 index 0；焦点应继续跟随 A 的 id。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model
                        .tracks
                        .retain(|track| track.id != "track-0" && track.id != "track-1");
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    actions.borrow_mut().clear();
    cx.simulate_keystrokes("shift-f10");
    refresh(cx);
    assert!(cx.debug_bounds("track-menu").is_some());
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::AddTracksToPlaylist {
            playlist: 1,
            tracks: vec!["track-2".to_owned()],
        }],
        "移位后焦点/动作应仍指向原 track id"
    );
    assert!(
        !actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::PlayTrack(_)))
    );
}

fn open_sources(cx: &mut VisualTestContext, preset: LayoutPreset) {
    if preset.show_nav() {
        click(cx, "nav-sources");
    } else {
        click(cx, "view-pill-3");
    }
}

fn radio_station(name: &str, url: &str) -> fb_ui::model::RadioStationItem {
    fb_ui::model::RadioStationItem {
        name: name.to_owned(),
        url: url.to_owned(),
    }
}

#[gpui::test]
fn sources_radio_add_trims_and_gives_feedback_without_global_play(cx: &mut TestAppContext) {
    let mut model = demo();
    model.radio_stations.clear();
    let (view, cx) = open(cx, model, UiPreferences::default(), 1280.0, 900.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");

    assert!(
        cx.debug_bounds("radio-empty").is_some(),
        "空态应说明支持范围"
    );
    assert!(cx.debug_bounds("radio-name").is_some());
    assert!(cx.debug_bounds("radio-url").is_some());
    assert!(cx.debug_bounds("radio-add").is_some());

    // 名称/URL 带空白：trim 后提交一次，字段清空。
    click(cx, "radio-name");
    cx.simulate_input(" 深夜 ");
    click(cx, "radio-url");
    cx.simulate_input(" https://example.com/live.mp3 ");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::AddRadioStation {
            name: "深夜".to_owned(),
            url: "https://example.com/live.mp3".to_owned(),
        }]
    );
    assert!(
        cx.debug_bounds("radio-empty").is_some(),
        "提交后仍为空态（等宿主回写）"
    );

    // 清空后点添加：不发动作，给出名称/URL 反馈。
    actions.borrow_mut().clear();
    click(cx, "radio-add");
    refresh(cx);
    assert!(actions.borrow().is_empty());
    assert!(cx.debug_bounds("radio-error-name").is_some());
    assert!(cx.debug_bounds("radio-error-url").is_some());

    // 非法 scheme：不发动作，显示 URL 反馈。
    click(cx, "radio-name");
    cx.simulate_input("坏地址");
    click(cx, "radio-url");
    cx.simulate_input("ftp://example.com/stream");
    click(cx, "radio-add");
    refresh(cx);
    assert!(actions.borrow().is_empty());
    assert!(cx.debug_bounds("radio-url-error").is_some());

    // 电台字段聚焦时空格/Tab 只编辑或移焦，不触发全局播放。
    click(cx, "radio-name");
    actions.borrow_mut().clear();
    cx.simulate_keystrokes("space");
    refresh(cx);
    cx.simulate_keystrokes("tab");
    refresh(cx);
    assert!(
        !actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::TogglePlay | UiAction::PlayTrack(_))),
        "输入焦点下不触发全局播放"
    );
}

#[gpui::test]
fn sources_radio_play_remove_follow_station_identity(cx: &mut TestAppContext) {
    let mut model = demo();
    model.radio_stations = vec![
        radio_station("A 电台", "https://a.example/stream"),
        radio_station("B 电台", "https://b.example/stream"),
    ];
    let (view, cx) = open(cx, model, UiPreferences::default(), 1280.0, 900.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");

    actions.borrow_mut().clear();
    click(cx, "radio-play-https://b.example/stream");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::PlayRadioStation(1)]
    );
    actions.borrow_mut().clear();
    click(cx, "radio-remove-https://b.example/stream");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::RemoveRadioStation(1)]
    );

    // 模型移除 A 后 B 移到 index 0：按钮捕获身份，重新定位到当前 index。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model
                        .radio_stations
                        .retain(|station| station.name != "A 电台");
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    actions.borrow_mut().clear();
    click(cx, "radio-play-https://b.example/stream");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::PlayRadioStation(0)],
        "重排后应按身份定位当前 index"
    );

    // 帧间移除 A（不重绘）：旧的按钮闭包不得把 B 当成旧 index 1。
    actions.borrow_mut().clear();
    let play = bounds(cx, "radio-play-https://b.example/stream");
    cx.simulate_mouse_down(play.center(), MouseButton::Left, Modifiers::default());
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.radio_stations.clear();
                    model.radio_stations.extend([
                        radio_station("B 电台", "https://b.example/stream"),
                        radio_station("C 电台", "https://c.example/stream"),
                    ]);
                    true
                },
                cx,
            );
        });
    });
    cx.simulate_mouse_up(play.center(), MouseButton::Left, Modifiers::default());
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::PlayRadioStation(0)],
        "stale frame 点击应按身份重新定位"
    );

    // 目标电台被移除：点击不再发动作。
    actions.borrow_mut().clear();
    let play = bounds(cx, "radio-play-https://c.example/stream");
    cx.simulate_mouse_down(play.center(), MouseButton::Left, Modifiers::default());
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model
                        .radio_stations
                        .retain(|station| station.name != "C 电台");
                    true
                },
                cx,
            );
        });
    });
    cx.simulate_mouse_up(play.center(), MouseButton::Left, Modifiers::default());
    refresh(cx);
    assert!(actions.borrow().is_empty(), "被删电台不应发动作");
    assert!(
        !actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::PlayTrack(_) | UiAction::TogglePlay)),
        "电台操作不应误触播放"
    );
}

#[gpui::test]
fn sources_radio_reachable_and_operable_in_four_presets_at_min_window(cx: &mut TestAppContext) {
    let mut model = demo();
    model.radio_stations = vec![radio_station("窄窗电台", "https://mini.example/stream")];
    for preset in LayoutPreset::ALL {
        let prefs = UiPreferences {
            preset,
            ..UiPreferences::default()
        };
        let (view, cx) = open(cx, model.clone(), prefs, 1040.0, 640.0);
        let (_recorder, actions, _submitted) = observe(&view, cx);
        open_sources(cx, preset);
        assert!(
            cx.debug_bounds("radio-name").is_some()
                && cx.debug_bounds("radio-url").is_some()
                && cx.debug_bounds("radio-add").is_some(),
            "{preset:?} 1040×640 下电台表单应可操作"
        );
        assert!(
            cx.debug_bounds("radio-row-https://mini.example/stream")
                .is_some(),
            "{preset:?} 应列出已有电台"
        );

        actions.borrow_mut().clear();
        click(cx, "radio-add");
        refresh(cx);
        assert!(actions.borrow().is_empty(), "{preset:?} 空输入不应提交");
        assert!(cx.debug_bounds("radio-error-name").is_some());
    }
}

#[gpui::test]
fn sources_radio_shows_host_status_and_empty_state(cx: &mut TestAppContext) {
    let mut model = demo();
    model.radio_stations.clear();
    let (view, cx) = open(cx, model, UiPreferences::default(), 1280.0, 900.0);
    let _recorder = observe(&view, cx);
    click(cx, "nav-sources");
    assert!(cx.debug_bounds("radio-empty").is_some());

    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.status = Some("该电台 URL 已存在".to_owned());
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(
        cx.debug_bounds(leaked("radio-status-该电台 URL 已存在".to_owned()))
            .is_some(),
        "宿主 status 应在同一路径可见"
    );
}

#[gpui::test]
fn radio_buttons_activate_on_plain_space_without_global_play(cx: &mut TestAppContext) {
    let mut model = demo();
    model.radio_stations = vec![radio_station("Space 电台", "https://space.example/stream")];
    let (view, cx) = open(cx, model, UiPreferences::default(), 1280.0, 900.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");

    // 空输入点添加：零动作，同时把焦点放到添加按钮。
    actions.borrow_mut().clear();
    click(cx, "radio-add");
    refresh(cx);
    assert!(actions.borrow().is_empty());

    // 完整 Space 激活播放按钮：只发电台动作，不触发全局播放。
    cx.simulate_keystrokes("tab");
    refresh(cx);
    press_key(cx, "space");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::PlayRadioStation(0)],
        "Space 应激活播放按钮一次"
    );

    // 完整 Space 激活移除按钮。
    actions.borrow_mut().clear();
    cx.simulate_keystrokes("tab");
    refresh(cx);
    press_key(cx, "space");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::RemoveRadioStation(0)],
        "Space 应激活移除按钮一次"
    );

    // 无效输入下 Space 激活添加：零动作。
    actions.borrow_mut().clear();
    click(cx, "radio-name");
    cx.simulate_keystrokes("ctrl-a backspace");
    click(cx, "radio-add");
    refresh(cx);
    actions.borrow_mut().clear();
    press_key(cx, "space");
    refresh(cx);
    assert!(actions.borrow().is_empty(), "无效输入 Space 添加不应发动作");

    // 有效输入后从 URL 字段 Tab 到添加按钮，Space 恰发一次。
    click(cx, "radio-name");
    cx.simulate_input("空格电台");
    click(cx, "radio-url");
    cx.simulate_input("https://keyboard.example/stream");
    cx.simulate_keystrokes("tab");
    refresh(cx);
    actions.borrow_mut().clear();
    press_key(cx, "space");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::AddRadioStation {
            name: "空格电台".to_owned(),
            url: "https://keyboard.example/stream".to_owned(),
        }]
    );

    assert!(
        !actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::TogglePlay | UiAction::PlayTrack(_))),
        "电台按钮聚焦时不应触发全局播放"
    );
}

#[gpui::test]
fn radio_long_mixed_names_keep_buttons_inside_sources_viewport(cx: &mut TestAppContext) {
    let long_name = format!(
        "{}{}",
        "超长电台名称没有空格也必须截断不能把按钮挤出".repeat(6),
        "VeryLongUnspacedStationName".repeat(4)
    );
    let url = "https://long.example/stream";
    let mut model = demo();
    model.radio_stations = vec![radio_station(&long_name, url)];
    let (view, cx) = open(cx, model, UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");

    let scroll = bounds(cx, "sources-scroll");
    let play = bounds(cx, "radio-play-https://long.example/stream");
    let remove = bounds(cx, "radio-remove-https://long.example/stream");
    for (name, target) in [("播放", play), ("移除", remove)] {
        assert!(
            target.left() >= scroll.left()
                && target.right() <= scroll.right()
                && target.top() >= scroll.top()
                && target.bottom() <= scroll.bottom(),
            "{name}按钮应留在来源视口内：scroll={scroll:?} target={target:?}"
        );
        assert!(
            target.right() <= px(1040.) && target.bottom() <= px(640.),
            "{name}按钮不应越出窗口"
        );
    }
    assert!(play.right() <= remove.left(), "两个按钮不应重叠");

    actions.borrow_mut().clear();
    click(cx, "radio-play-https://long.example/stream");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::PlayRadioStation(0)]
    );
    actions.borrow_mut().clear();
    click(cx, "radio-remove-https://long.example/stream");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::RemoveRadioStation(0)]
    );
}

fn scroll_sources_to_remote(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        let scroll = bounds(cx, "sources-scroll");
        let Some(url) = cx.debug_bounds("remote-url") else {
            return;
        };
        if url.top() >= scroll.top() && url.bottom() <= scroll.bottom() {
            return;
        }
        let delta = scroll.top() + px(40.) - url.top();
        cx.simulate_event(ScrollEvent {
            position: scroll.center(),
            delta: ScrollDelta::Pixels(point(px(0.), delta)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        refresh(cx);
    }
}

fn remote_album(id: &str, name: &str) -> RemoteAlbumItem {
    RemoteAlbumItem {
        id: id.to_owned(),
        name: name.to_owned(),
        artist: "艺术家".to_owned(),
        year: Some(2024),
        song_count: 2,
        cover_art: None,
    }
}

fn remote_track(id: &str, title: &str, no: u32) -> RemoteTrackItem {
    RemoteTrackItem {
        id: id.to_owned(),
        title: title.to_owned(),
        artist: "艺术家".to_owned(),
        album: "专辑".to_owned(),
        duration_secs: 180,
        track_no: no,
        suffix: "flac".to_owned(),
    }
}

#[gpui::test]
fn remote_connect_submits_fake_credentials_verbatim(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");
    scroll_sources_to_remote(cx);

    click(cx, "remote-url");
    cx.simulate_input(" https://music.example.com/team/navidrome ");
    click(cx, "remote-user");
    cx.simulate_input(" alice ");
    click(cx, "remote-password");
    let fake_password = "  fake pass  ";
    cx.simulate_input(fake_password);
    click(cx, "remote-connect");

    let recorded = actions.borrow();
    assert!(recorded.len() == 1, "连接应只发一次");
    match &recorded[0] {
        UiAction::ConnectRemote {
            url,
            username,
            password,
            api_key,
            remember,
        } => {
            assert!(!remember, "默认不保存凭据");
            assert!(url == "https://music.example.com/team/navidrome");
            assert!(username == "alice");
            assert!(password == fake_password, "密码必须原样提交，不得 trim");
            assert!(api_key.is_empty());
        }
        other => panic!(
            "期望 ConnectRemote，得到 {}",
            std::any::type_name_of_val(other)
        ),
    }
    assert!(
        !recorded
            .iter()
            .any(|action| matches!(action, UiAction::TogglePlay | UiAction::PlayTrack(_)))
    );
}

#[gpui::test]
fn remote_api_key_path_trims_key_and_keeps_password_empty(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");
    scroll_sources_to_remote(cx);

    click(cx, "remote-url");
    cx.simulate_input("https://music.example.com");
    click(cx, "remote-api-key");
    cx.simulate_input("  key-123  ");
    click(cx, "remote-connect");

    let recorded = actions.borrow();
    assert!(recorded.len() == 1);
    match &recorded[0] {
        UiAction::ConnectRemote {
            username,
            password,
            api_key,
            ..
        } => {
            assert!(username.is_empty());
            assert!(password.is_empty());
            assert!(api_key == "key-123", "API Key 按旧逻辑 trim");
        }
        _ => panic!("期望 ConnectRemote"),
    }
}

#[gpui::test]
fn remote_url_paste_guard_rejects_sensitive_text_without_echo(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");
    scroll_sources_to_remote(cx);

    click(cx, "remote-user");
    cx.simulate_input("alice");
    click(cx, "remote-password");
    cx.simulate_input(" fake ");
    click(cx, "remote-url");
    cx.update(|_, app| {
        app.write_to_clipboard(ClipboardItem::new_string(
            "https://user:secret@music.example.com/navidrome?token=abc".to_owned(),
        ))
    });
    cx.simulate_keystrokes("ctrl-v");
    refresh(cx);
    assert!(
        cx.debug_bounds("remote-url-guard").is_some(),
        "敏感粘贴应给固定提示"
    );

    actions.borrow_mut().clear();
    click(cx, "remote-connect");
    refresh(cx);
    assert!(
        actions.borrow().is_empty(),
        "被拒的 URL 不应进入表单或发出连接"
    );

    // 正常部署子路径允许，并能原样进入连接动作。
    click(cx, "remote-url");
    cx.update(|_, app| {
        app.write_to_clipboard(ClipboardItem::new_string(
            "https://music.example.com/team/navidrome".to_owned(),
        ))
    });
    cx.simulate_keystrokes("ctrl-v");
    refresh(cx);
    assert!(
        cx.debug_bounds("remote-url-guard").is_none(),
        "正常粘贴后提示应消失"
    );
    click(cx, "remote-connect");
    let recorded = actions.borrow();
    assert!(recorded.len() == 1);
    match &recorded[0] {
        UiAction::ConnectRemote { url, .. } => {
            assert!(url == "https://music.example.com/team/navidrome")
        }
        _ => panic!("期望 ConnectRemote"),
    }
}

#[gpui::test]
fn remote_connected_flow_search_album_track_more_and_disconnect(cx: &mut TestAppContext) {
    let mut model = demo();
    model.remote = RemoteView {
        connected: true,
        server: Some("https://music.example.com".to_owned()),
        albums: vec![remote_album("a1", "专辑一"), remote_album("a2", "专辑二")],
        has_more: true,
        ..RemoteView::default()
    };
    let (view, cx) = open(cx, model, UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");
    scroll_sources_to_remote(cx);

    assert!(cx.debug_bounds("remote-disconnect").is_some());
    assert!(cx.debug_bounds("remote-search").is_some());
    assert!(cx.debug_bounds("remote-album-a1").is_some());

    // 宿主的错误走既有 remote.error 路径显示。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.remote.error = Some("认证失败".to_owned());
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(cx.debug_bounds("remote-error").is_some());
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.remote.error = None;
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);

    actions.borrow_mut().clear();
    click(cx, "remote-album-a1");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::OpenRemoteAlbum("a1".to_owned())]
    );

    // 宿主回填详情。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.remote.selected_album = Some("a1".to_owned());
                    model.remote.tracks = vec![
                        remote_track("t1", "第一首", 1),
                        remote_track("t2", "第二首", 2),
                    ];
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(cx.debug_bounds("remote-back").is_some());
    assert!(cx.debug_bounds("remote-track-t1").is_some());

    actions.borrow_mut().clear();
    click(cx, "remote-cache");
    assert_eq!(actions.borrow().as_slice(), &[UiAction::CacheRemoteTracks]);

    actions.borrow_mut().clear();
    click(cx, "remote-track-t1");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::PlayRemoteTrack("t1".to_owned())]
    );

    // 失效 ID 不错投：帧间移除后点击不发动作。
    actions.borrow_mut().clear();
    let row = bounds(cx, "remote-track-t2");
    cx.simulate_mouse_down(row.center(), MouseButton::Left, Modifiers::default());
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.remote.tracks.retain(|track| track.id != "t2");
                    true
                },
                cx,
            );
        });
    });
    cx.simulate_mouse_up(row.center(), MouseButton::Left, Modifiers::default());
    refresh(cx);
    assert!(actions.borrow().is_empty(), "失效远程曲目不应发动作");

    // 返回专辑列表（只改本地视图）。
    actions.borrow_mut().clear();
    click(cx, "remote-back");
    assert!(cx.debug_bounds("remote-album-a1").is_some());
    assert!(actions.borrow().is_empty());

    // 搜索：Enter 与按钮各发一次，均 trim。
    click(cx, "remote-search");
    cx.simulate_input("  radio  ");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::RemoteSearch("radio".to_owned())]
    );
    actions.borrow_mut().clear();
    cx.simulate_keystrokes("tab");
    refresh(cx);
    press_key(cx, "space");
    refresh(cx);
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::RemoteSearch("radio".to_owned())],
        "搜索按钮 Space 应只发一次"
    );
    assert!(
        !actions
            .borrow()
            .iter()
            .any(|action| matches!(action, UiAction::TogglePlay))
    );

    // 服务端回显 search（未在编辑时同步进字段）。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.remote.query = "echo".to_owned();
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    click(cx, "remote-search");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        actions.borrow().last(),
        Some(&UiAction::RemoteSearch("echo".to_owned()))
    );

    // 失效专辑 id 不错投：帧间移除后点击不发动作。
    actions.borrow_mut().clear();
    let album = bounds(cx, "remote-album-a2");
    cx.simulate_mouse_down(album.center(), MouseButton::Left, Modifiers::default());
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.remote.albums.retain(|album| album.id != "a2");
                    true
                },
                cx,
            );
        });
    });
    cx.simulate_mouse_up(album.center(), MouseButton::Left, Modifiers::default());
    refresh(cx);
    assert!(actions.borrow().is_empty(), "失效远程专辑不应发动作");

    // 加载更多与断开。
    actions.borrow_mut().clear();
    click(cx, "remote-more");
    assert_eq!(
        actions.borrow().as_slice(),
        &[UiAction::LoadMoreRemoteAlbums]
    );
    actions.borrow_mut().clear();
    click(cx, "remote-disconnect");
    assert_eq!(actions.borrow().as_slice(), &[UiAction::DisconnectRemote]);
}

#[gpui::test]
fn remote_form_operable_in_four_presets_at_min_window(cx: &mut TestAppContext) {
    for preset in LayoutPreset::ALL {
        let prefs = UiPreferences {
            preset,
            ..UiPreferences::default()
        };
        let (view, cx) = open(cx, demo(), prefs, 1040.0, 640.0);
        let (_recorder, _actions, _submitted) = observe(&view, cx);
        open_sources(cx, preset);
        scroll_sources_to_remote(cx);

        let scroll = bounds(cx, "sources-scroll");
        for selector in [
            "remote-url",
            "remote-user",
            "remote-password",
            "remote-api-key",
            "remote-connect",
        ] {
            let target = bounds(cx, selector);
            assert!(
                target.left() >= scroll.left()
                    && target.right() <= scroll.right()
                    && target.top() >= scroll.top()
                    && target.bottom() <= scroll.bottom(),
                "{preset:?} 下 {selector} 应可操作：scroll={scroll:?} target={target:?}"
            );
        }
    }
}

#[gpui::test]
fn remote_buttons_and_inputs_obey_space_guard(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");
    scroll_sources_to_remote(cx);

    // 输入焦点下空格只编辑，不触发全局播放。
    click(cx, "remote-url");
    actions.borrow_mut().clear();
    press_key(cx, "space");
    refresh(cx);
    assert!(
        actions.borrow().is_empty(),
        "服务器地址输入时空格不应触发全局播放"
    );

    // 连接按钮：完整 Space keydown+up 只发一次 ConnectRemote。
    click(cx, "remote-url");
    cx.simulate_input("https://music.example.com");
    click(cx, "remote-user");
    cx.simulate_input("alice");
    click(cx, "remote-password");
    cx.simulate_input(" fake ");
    click(cx, "remote-api-key");
    // API Key → 记住凭据 → 连接。
    for _ in 0..2 {
        cx.simulate_keystrokes("tab");
        refresh(cx);
    }
    actions.borrow_mut().clear();
    press_key(cx, "space");
    refresh(cx);
    let recorded = actions.borrow();
    assert!(recorded.len() == 1, "Space 应只发一次连接");
    assert!(matches!(recorded[0], UiAction::ConnectRemote { .. }));
    assert!(
        !recorded
            .iter()
            .any(|action| matches!(action, UiAction::TogglePlay))
    );
}

#[gpui::test]
fn remote_segmented_url_paste_is_rejected_before_display(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");
    scroll_sources_to_remote(cx);

    // 已有合法 scheme，再分段粘贴 userinfo 片段。
    click(cx, "remote-url");
    cx.simulate_input("https://");
    cx.update(|_, app| {
        app.write_to_clipboard(ClipboardItem::new_string("u:dummy@host".to_owned()))
    });
    cx.simulate_keystrokes("ctrl-v");
    refresh(cx);
    assert!(
        cx.debug_bounds("remote-url-guard").is_some(),
        "分段粘贴 userinfo 应被拒绝并提示"
    );

    // 填齐认证后连接：URL 仍只有 scheme，片段没有进入表单。
    click(cx, "remote-user");
    cx.simulate_input("alice");
    click(cx, "remote-password");
    cx.simulate_input("fake");
    click(cx, "remote-connect");
    let recorded = actions.borrow();
    assert!(recorded.len() == 1);
    match &recorded[0] {
        UiAction::ConnectRemote { url, .. } => {
            assert!(url == "https://", "被拒的分段内容不得进入连接动作")
        }
        _ => panic!("期望 ConnectRemote"),
    }
}

#[gpui::test]
fn remote_secret_control_paste_keeps_previous_password(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _submitted) = observe(&view, cx);
    click(cx, "nav-sources");
    scroll_sources_to_remote(cx);

    click(cx, "remote-url");
    cx.simulate_input("https://music.example.com");
    click(cx, "remote-user");
    cx.simulate_input("alice");
    click(cx, "remote-password");
    cx.simulate_input("abc");

    // 密码里粘贴换行：整次拒绝，保留原密码与固定提示。
    cx.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string("x\ny".to_owned())));
    click(cx, "remote-password");
    cx.simulate_keystrokes("ctrl-v");
    refresh(cx);
    assert!(
        cx.debug_bounds("remote-secret-hint").is_some(),
        "密码含控制字符应给固定提示"
    );

    actions.borrow_mut().clear();
    click(cx, "remote-connect");
    let recorded = actions.borrow();
    assert!(recorded.len() == 1);
    match &recorded[0] {
        UiAction::ConnectRemote { password, .. } => {
            assert!(password == "abc", "被拒的控制字符不得改写密码")
        }
        _ => panic!("期望 ConnectRemote"),
    }
}

#[gpui::test]
fn album_cover_prepares_bgra_and_follows_hash_change_and_removal(cx: &mut TestAppContext) {
    let mut model = demo();
    model.albums[0].cover_key = Some("cover-h1".to_owned());
    model.covers.insert(
        "cover-h1".to_owned(),
        Arc::new(CoverImage::new([2, 1], vec![1, 2, 3, 4, 9, 8, 7, 0]).expect("valid cover")),
    );
    // 未被任何专辑引用的 hash 不应准备呈现缓存。
    model.covers.insert(
        "unused".to_owned(),
        Arc::new(CoverImage::new([1, 1], vec![0, 0, 0, 255]).expect("valid cover")),
    );
    let (view, cx) = open(cx, model, UiPreferences::default(), 1280.0, 800.0);
    let _recorder = observe(&view, cx);

    assert!(
        cx.debug_bounds(leaked("cover-image-cover-h1".to_owned()))
            .is_some(),
        "可见专辑应使用真实封面"
    );
    assert_eq!(
        cx.update(|_, app| view.read(app).prepared_cover_keys_for_test()),
        vec!["cover-h1".to_owned()]
    );

    // 换 hash：旧图释放，新图按需准备。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.albums[0].cover_key = Some("cover-h2".to_owned());
                    // 旧 hash 仍在 covers 里，但不再被专辑引用，也应释放。
                    model.covers.insert(
                        "cover-h2".to_owned(),
                        Arc::new(CoverImage::new([1, 1], vec![5, 6, 7, 8]).expect("valid cover")),
                    );
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(
        cx.debug_bounds(leaked("cover-image-cover-h1".to_owned()))
            .is_none(),
        "换 hash 后旧封面不应继续呈现"
    );
    assert!(
        cx.debug_bounds(leaked("cover-image-cover-h2".to_owned()))
            .is_some()
    );
    assert_eq!(
        cx.update(|_, app| view.read(app).prepared_cover_keys_for_test()),
        vec!["cover-h2".to_owned()]
    );

    // 删除：旧缓存释放，槽位回退占位。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.albums[0].cover_key = None;
                    model.covers.clear();
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(
        cx.debug_bounds(leaked("cover-image-cover-h2".to_owned()))
            .is_none(),
        "删除封面后不应继续呈现"
    );
    assert!(
        cx.update(|_, app| view.read(app).prepared_cover_keys_for_test())
            .is_empty()
    );

    // 坏/零尺寸：回退占位，不缓存。
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.albums[0].cover_key = Some("cover-zero".to_owned());
                    model.covers.insert(
                        "cover-zero".to_owned(),
                        Arc::new(CoverImage::new([0, 0], Vec::new()).expect("shape only")),
                    );
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(
        cx.debug_bounds(leaked("cover-image-cover-zero".to_owned()))
            .is_none(),
        "零尺寸封面应回退占位"
    );
    assert!(
        cx.update(|_, app| view.read(app).prepared_cover_keys_for_test())
            .is_empty()
    );
}

#[gpui::test]
fn playbar_cover_maps_track_to_album_hash(cx: &mut TestAppContext) {
    let mut model = demo();
    model.albums[0].cover_key = Some("playbar-h".to_owned());
    model.covers.insert(
        "playbar-h".to_owned(),
        Arc::new(CoverImage::new([1, 1], vec![30, 20, 10, 255]).expect("valid cover")),
    );
    let album_key = model.albums[0].key.clone();
    let track_id = model
        .tracks
        .iter()
        .find(|track| track.album_key == album_key)
        .map(|track| track.id.clone())
        .expect("album has a track");
    model.playback.track_id = Some(track_id);

    let prefs = UiPreferences {
        preset: LayoutPreset::Minimal,
        ..UiPreferences::default()
    };
    let (view, cx) = open(cx, model, prefs, 1280.0, 800.0);
    let _recorder = observe(&view, cx);
    // Tracks 视图 + Minimal：专辑网格与检查器都不挂载，只剩播放栏封面槽。
    click(cx, "view-pill-1");

    assert!(
        cx.debug_bounds(leaked("cover-image-playbar-h".to_owned()))
            .is_some(),
        "播放栏应经曲目→专辑映射使用真实封面"
    );
    assert_eq!(
        cx.update(|_, app| view.read(app).prepared_cover_keys_for_test()),
        vec!["playbar-h".to_owned()]
    );
}

// ---------------------------------------------------------------- 标签编辑

fn open_tag_dialog(cx: &mut VisualTestContext, row: &'static str) {
    click(cx, "nav-tracks");
    right_click(cx, row);
    click(cx, "track-menu-edit");
    refresh(cx);
    assert!(cx.debug_bounds("tag-dialog").is_some(), "应打开标签对话框");
}

#[gpui::test]
fn tag_editor_prefills_edits_and_saves(cx: &mut TestAppContext) {
    let mut model = demo();
    model.tracks[1].album_artist = Some("群星".to_owned());
    model.tracks[1].year = Some(2016);
    let source = model.tracks[1].clone();
    let (view, cx) = open(cx, model, UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_tag_dialog(cx, "track-1");
    actions.borrow_mut().clear();

    // 标题已聚焦：全选后替换；其余字段原样带回。
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("新标题");
    refresh(cx);
    click(cx, "tag-save");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::UpdateTags {
            tracks: vec![source.id.clone()],
            edit: TagEditItem {
                title: Some("新标题".to_owned()),
                artist: Some(source.artist.clone()),
                album: Some(source.album.clone()),
                album_artist: Some("群星".to_owned()),
                track_no: Some(source.no),
                disc_no: None,
                year: Some(2016),
            },
        }]
    );
    refresh(cx);
    assert!(cx.debug_bounds("tag-dialog").is_none(), "保存后关闭");
}

#[gpui::test]
fn tag_editor_rejects_bad_numbers_and_escape_discards(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_tag_dialog(cx, "track-1");
    actions.borrow_mut().clear();

    for _ in 0..6 {
        cx.simulate_keystrokes("tab");
        refresh(cx);
    }
    cx.simulate_input("二零一六");
    refresh(cx);
    assert!(cx.debug_bounds("tag-number-error").is_some());
    click(cx, "tag-save");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert!(actions.borrow().is_empty(), "非法数字不能保存");
    assert!(cx.debug_bounds("tag-dialog").is_some());

    cx.simulate_keystrokes("escape");
    refresh(cx);
    assert!(cx.debug_bounds("tag-dialog").is_none());
    assert!(actions.borrow().is_empty());
}

#[gpui::test]
fn tag_restore_needs_confirmation_and_fits_min_window(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_tag_dialog(cx, "track-1");
    actions.borrow_mut().clear();

    click(cx, "tag-restore");
    refresh(cx);
    assert!(actions.borrow().is_empty(), "第一次点击只请求确认");
    let dialog = bounds(cx, "tag-dialog");
    assert!(dialog.top() >= px(0.) && dialog.bottom() <= px(640.));
    click(cx, "tag-restore-keep");
    refresh(cx);
    assert!(cx.debug_bounds("tag-restore-confirm").is_none());
    click(cx, "tag-restore");
    refresh(cx);
    click(cx, "tag-restore-confirm");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::RestoreTags("track-1".to_owned())]
    );
}

// ---------------------------------------------------------------- 检查器与播放模式

#[gpui::test]
fn inspector_converts_album_edits_playing_track_and_lists_queue(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 1400.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    assert!(cx.debug_bounds("up-next-2").is_some(), "真实队列应列出三首");
    click(cx, "convert-album");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::ConvertAlbum("album-0".to_owned())]
    );
    click(cx, "edit-tags");
    refresh(cx);
    assert!(cx.debug_bounds("tag-dialog").is_some());

    // 空模型：两个按钮都不可用。
    let (view, cx) = open(
        cx,
        UiModel::default(),
        UiPreferences::default(),
        1280.0,
        1400.0,
    );
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "convert-album");
    click(cx, "edit-tags");
    refresh(cx);
    assert!(actions.borrow().is_empty());
    assert!(cx.debug_bounds("tag-dialog").is_none());
}

#[gpui::test]
fn shuffle_and_repeat_buttons_emit_once(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "shuffle");
    click(cx, "repeat");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::ToggleShuffle, UiAction::CycleRepeat]
    );
}

// ---------------------------------------------------------------- 键盘列表导航

#[gpui::test]
fn track_list_arrow_keys_move_focus_and_virtual_scroll(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, huge_model(), UiPreferences::default(), 1280.0, 800.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "nav-tracks");
    click(cx, "track-0");
    refresh(cx);
    actions.borrow_mut().clear();

    press_key(cx, "down");
    press_key(cx, "down");
    press_key(cx, "up");
    press_key(cx, "enter");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::PlayTrack("track-1".to_owned())],
        "方向键只移焦点，Enter 播放当前行"
    );

    actions.borrow_mut().clear();
    press_key(cx, "end");
    refresh(cx);
    let content = bounds(cx, "content");
    let last = bounds(cx, "track-9999");
    assert!(last.bottom() <= content.bottom(), "End 应滚到末行");
    press_key(cx, "enter");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::PlayTrack("track-9999".to_owned())]
    );
}

#[gpui::test]
fn album_grid_arrow_keys_move_selection(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, huge_model(), UiPreferences::default(), 1280.0, 800.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "album-0");
    press_key(cx, "right");
    press_key(cx, "end");
    refresh(cx);
    assert!(cx.debug_bounds("album-9999").is_some(), "End 应滚到末张");
    click(cx, "convert-album");
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::ConvertAlbum("album-9999".to_owned())],
        "焦点移动同时更新选中专辑"
    );
}

#[gpui::test]
fn high_contrast_toggle_commits_preference(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 2400.0);
    let (_recorder, _actions, prefs) = observe(&view, cx);
    open_settings_panel(cx);
    click(cx, "settings-high-contrast");
    assert_eq!(
        prefs.borrow().last().map(|prefs| prefs.high_contrast),
        Some(true)
    );
}

// ---------------------------------------------------------------- 插件

fn plugin(id: &str) -> PluginItem {
    PluginItem {
        id: id.to_owned(),
        name: format!("插件 {id}"),
        version: "1.0.0".to_owned(),
        panels: vec![PluginPanelItem {
            id: "main".to_owned(),
            title: "面板".to_owned(),
            text: Some("第一行\n第二行".to_owned()),
            command_ids: vec!["hello".to_owned(), "missing".to_owned()],
        }],
        commands: vec![
            PluginCommandItem {
                id: "hello".to_owned(),
                title: "Hello".to_owned(),
                index: 0,
            },
            PluginCommandItem {
                id: "extra".to_owned(),
                title: "Extra".to_owned(),
                index: 1,
            },
        ],
        importers: vec![PluginImporterItem {
            id: "csv".to_owned(),
            title: "CSV".to_owned(),
            extensions: vec!["csv".to_owned()],
        }],
        sources: vec![PluginSourceItem {
            id: "web".to_owned(),
            title: "在线".to_owned(),
        }],
        ..PluginItem::default()
    }
}

fn plugin_model(plugins: Vec<PluginItem>) -> UiModel {
    UiModel {
        plugins,
        plugin_source_results: vec![PluginSourceResultItem {
            plugin: "p".to_owned(),
            source: "web".to_owned(),
            tracks: vec![PluginSourceTrackItem {
                title: "远程曲目".to_owned(),
                artist: "艺术家".to_owned(),
                album: "专辑".to_owned(),
                url: "https://example.com/a.mp3".to_owned(),
            }],
            error: None,
        }],
        ..UiModel::default()
    }
}

const PLUGIN_BUTTONS: [&str; 5] = [
    "plugin-command-p-main-hello",
    "plugin-command-p-extra",
    "plugin-import-p-csv",
    "plugin-source-p-web",
    "plugin-play-p-web-0",
];

#[gpui::test]
fn plugin_buttons_emit_matching_actions(cx: &mut TestAppContext) {
    let model = plugin_model(vec![plugin("p")]);
    let (view, cx) = open(cx, model, UiPreferences::default(), 1040.0, 2400.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "nav-sources");
    for button in PLUGIN_BUTTONS {
        click(cx, button);
    }
    click(cx, "plugin-toggle-p");
    click(cx, "plugin-reload");
    let (plugin, source) = ("p".to_owned(), "web".to_owned());
    assert_eq!(
        *actions.borrow(),
        vec![
            UiAction::RunPluginCommand {
                plugin: plugin.clone(),
                index: 0
            },
            UiAction::RunPluginCommand {
                plugin: plugin.clone(),
                index: 1
            },
            UiAction::RunPluginImport {
                plugin: plugin.clone(),
                importer: "csv".to_owned()
            },
            UiAction::RunPluginSource {
                plugin: plugin.clone(),
                source: source.clone(),
                query: String::new()
            },
            UiAction::PlayPluginSourceTrack {
                plugin: plugin.clone(),
                source,
                index: 0
            },
            UiAction::SetPluginEnabled {
                plugin,
                enabled: false
            },
            UiAction::ReloadPlugins,
        ]
    );
}

#[gpui::test]
fn plugin_source_query_is_submitted_without_global_shortcuts(cx: &mut TestAppContext) {
    let model = plugin_model(vec![plugin("p")]);
    let (view, cx) = open(cx, model, UiPreferences::default(), 1040.0, 2400.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "nav-sources");
    let browse = bounds(cx, "plugin-source-p-web");
    cx.simulate_click(
        point(browse.left() - px(60.), browse.center().y),
        Modifiers::default(),
    );
    refresh(cx);
    cx.simulate_input("jazz");
    cx.simulate_keystrokes("space");
    cx.simulate_keystrokes("enter");
    refresh(cx);
    assert_eq!(
        *actions.borrow(),
        vec![UiAction::RunPluginSource {
            plugin: "p".to_owned(),
            source: "web".to_owned(),
            query: "jazz".to_owned()
        }]
    );
}

#[gpui::test]
fn disabled_or_broken_plugins_are_inert(cx: &mut TestAppContext) {
    let disabled = PluginItem {
        enabled: false,
        ..plugin("p")
    };
    let broken = PluginItem {
        error: Some("坏模块".to_owned()),
        ..plugin("p")
    };
    for item in [disabled, broken] {
        let model = plugin_model(vec![item]);
        let (view, cx) = open(cx, model, UiPreferences::default(), 1040.0, 2400.0);
        let (_recorder, actions, _prefs) = observe(&view, cx);
        click(cx, "nav-sources");
        for button in PLUGIN_BUTTONS {
            click(cx, button);
        }
        assert!(actions.borrow().is_empty(), "{:?}", actions.borrow());
        assert!(cx.debug_bounds("plugin-toggle-p").is_some());
    }
}

#[gpui::test]
fn remember_and_global_hotkeys_are_opt_in(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, demo(), UiPreferences::default(), 1280.0, 2600.0);
    let (_recorder, actions, prefs) = observe(&view, cx);
    click(cx, "nav-sources");
    click(cx, "remote-url");
    cx.simulate_input("https://music.example.com");
    click(cx, "remote-api-key");
    cx.simulate_input("fake");
    click(cx, "remote-remember");
    click(cx, "remote-connect");
    assert!(matches!(
        actions.borrow().last(),
        Some(UiAction::ConnectRemote { remember: true, .. })
    ));

    open_settings_panel(cx);
    click(cx, "settings-global-hotkeys");
    assert_eq!(
        prefs.borrow().last().map(|prefs| prefs.global_hotkeys),
        Some(true)
    );
}

/// 三首曲目分在两个文件夹里的模型。
fn folder_model() -> UiModel {
    let mut model = demo();
    model.library_roots = vec!["/music".to_owned()];
    model.tracks.truncate(3);
    let details = [
        ("/music/B", "丙", "Zed", 30),
        ("/music/A", "甲", "amy", 20),
        ("/music/A/live", "乙", "Bob", 10),
    ];
    for (track, (folder, title, artist, duration)) in model.tracks.iter_mut().zip(details) {
        track.folder = folder.to_owned();
        track.title = title.to_owned();
        track.artist = artist.to_owned();
        track.duration_secs = duration;
        track.format = "FLAC".to_owned();
    }
    model
}

fn play(tracks: &[&str], start: usize) -> UiAction {
    UiAction::PlayTracks {
        tracks: tracks.iter().map(|id| (*id).to_owned()).collect(),
        start,
    }
}

#[gpui::test]
fn column_header_cycles_sort_and_playback_follows_it(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, folder_model(), UiPreferences::default(), 1280.0, 900.0);
    let (_recorder, actions, prefs) = observe(&view, cx);
    click(cx, "nav-tracks");
    let top = |cx: &mut VisualTestContext, selector| bounds(cx, selector).top();

    click(cx, "track-sort-artist");
    assert!(top(cx, "track-1") < top(cx, "track-2") && top(cx, "track-2") < top(cx, "track-0"));
    let saved = prefs.borrow().last().unwrap().columns.sort.clone().unwrap();
    assert_eq!((saved.field.as_str(), saved.descending), ("artist", false));
    actions.borrow_mut().clear();
    click(cx, "track-2");
    assert_eq!(
        *actions.borrow(),
        [play(&["track-1", "track-2", "track-0"], 1)]
    );

    click(cx, "track-sort-artist");
    assert!(top(cx, "track-0") < top(cx, "track-2") && top(cx, "track-2") < top(cx, "track-1"));

    click(cx, "track-sort-artist");
    assert!(prefs.borrow().last().unwrap().columns.sort.is_none());
    actions.borrow_mut().clear();
    click(cx, "track-2");
    assert_eq!(
        *actions.borrow(),
        [UiAction::PlayTrack("track-2".to_owned())]
    );
}

#[gpui::test]
fn folders_can_be_entered_played_and_left(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, folder_model(), UiPreferences::default(), 1280.0, 900.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "nav-folders");
    // 音乐目录 → /music → A
    click(cx, "folder-0");
    assert!(cx.debug_bounds("folder-1").is_some(), "应列出 A 和 B");
    click(cx, "folder-0");
    assert!(cx.debug_bounds("track-1").is_some(), "A 里直接放着的曲目");
    assert!(
        cx.debug_bounds("track-2").is_none(),
        "下级目录的曲目不混进来"
    );
    actions.borrow_mut().clear();
    click(cx, "track-1");
    click(cx, "folder-play");
    assert_eq!(
        *actions.borrow(),
        [
            play(&["track-1"], 0),
            play(&["track-1", "track-2"], 0), // 含下级目录
        ]
    );
    click(cx, "folder-up");
    click(cx, "folder-up");
    assert!(cx.debug_bounds("folder-0").is_some() && cx.debug_bounds("folder-1").is_none());
}

#[gpui::test]
fn selection_drives_batch_playlist_and_tag_actions(cx: &mut TestAppContext) {
    let (view, cx) = open(cx, folder_model(), UiPreferences::default(), 1280.0, 1000.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "nav-tracks");
    actions.borrow_mut().clear();

    let modified_click = |cx: &mut VisualTestContext, selector, modifiers| {
        let target = bounds(cx, selector).center();
        cx.simulate_click(target, modifiers);
        refresh(cx);
    };
    let secondary = cx.update(|_, app| Modifiers::secondary_key(app));
    modified_click(cx, "track-0", secondary);
    modified_click(cx, "track-2", Modifiers::shift());
    assert!(actions.borrow().is_empty(), "选择不应触发播放");
    modified_click(cx, "track-1", secondary);

    right_click(cx, "track-2");
    click(cx, "track-menu-item-1");
    assert_eq!(
        *actions.borrow(),
        [UiAction::AddTracksToPlaylist {
            playlist: 1,
            tracks: vec!["track-0".to_owned(), "track-2".to_owned()],
        }]
    );

    // 点在选择之外只作用于那一首。
    actions.borrow_mut().clear();
    right_click(cx, "track-1");
    click(cx, "track-menu-item-1");
    assert_eq!(
        *actions.borrow(),
        [UiAction::AddTracksToPlaylist {
            playlist: 1,
            tracks: vec!["track-1".to_owned()],
        }]
    );

    // 批量编辑只带改动过的字段；什么都没改就不写。
    actions.borrow_mut().clear();
    right_click(cx, "track-0");
    click(cx, "track-menu-edit");
    assert!(cx.debug_bounds("tag-restore").is_none());
    click(cx, "tag-save");
    assert!(actions.borrow().is_empty());
    right_click(cx, "track-0");
    click(cx, "track-menu-edit");
    click(cx, "tag-year");
    cx.simulate_input("1999");
    click(cx, "tag-save");
    assert_eq!(
        *actions.borrow(),
        [UiAction::UpdateTags {
            tracks: vec!["track-0".to_owned(), "track-2".to_owned()],
            edit: TagEditItem {
                year: Some(1999),
                ..TagEditItem::default()
            },
        }]
    );
}

#[gpui::test]
fn now_playing_shows_lyrics_and_seeks_from_a_line(cx: &mut TestAppContext) {
    let mut model = demo();
    model.lyrics = fb_core::parse_lyrics("[00:00]第一句\n[00:50]第二句\n[01:30]第三句");
    model.playback.duration_secs = 100.0;
    model.playback.position_secs = 60.0;
    let (view, cx) = open(cx, model, UiPreferences::default(), 1040.0, 640.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    click(cx, "nav-now-playing");
    assert!(cx.debug_bounds("spectrum").is_some());
    assert!(
        cx.debug_bounds("lyric-1-active").is_some(),
        "60 秒时唱到第二句"
    );
    click(cx, "lyric-2");
    assert_eq!(*actions.borrow(), [UiAction::Seek(0.9)]);

    // 播放栏封面来回切换，没有侧栏时也能进出。
    click(cx, "playbar-cover");
    assert!(cx.debug_bounds("now-playing").is_none());
    click(cx, "playbar-cover");
    assert!(cx.debug_bounds("now-playing").is_some());

    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.lyrics.clear();
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    assert!(cx.debug_bounds("lyrics-empty").is_some());
}

#[gpui::test]
fn cache_and_scrobbling_settings_emit_actions(cx: &mut TestAppContext) {
    let model = UiModel {
        remote_cache: RemoteCacheView {
            used_bytes: 1 << 30,
            files: 3,
            limit_bytes: 2 << 30,
        },
        ..UiModel::default()
    };
    let (view, cx) = open(cx, model, UiPreferences::default(), 1280.0, 2800.0);
    let (_recorder, actions, _prefs) = observe(&view, cx);
    open_settings_panel(cx);
    click(cx, "settings-cache-limit-2");
    click(cx, "settings-cache-clear");
    click(cx, "settings-listenbrainz-connect");
    click(cx, "settings-listenbrainz-token");
    cx.simulate_input(" tok ");
    cx.simulate_keystrokes("enter");
    click(cx, "settings-lastfm-key");
    cx.simulate_input("key");
    click(cx, "settings-lastfm-authorize");
    click(cx, "settings-lastfm-secret");
    cx.simulate_input("shh");
    click(cx, "settings-lastfm-authorize");
    assert_eq!(
        *actions.borrow(),
        [
            UiAction::SetRemoteCacheLimit(5 << 30),
            UiAction::ClearRemoteCache,
            UiAction::ConnectListenBrainz {
                token: "tok".into()
            },
            UiAction::AuthorizeLastFm {
                key: "key".into(),
                secret: "shh".into()
            },
        ],
        "空令牌和不完整的 Last.fm 凭据不提交"
    );

    actions.borrow_mut().clear();
    cx.update(|_, app| {
        view.update(app, |view, cx| {
            view.update_model(
                |model| {
                    model.scrobble.listenbrainz = ScrobbleState::Connected { user: "ann".into() };
                    model.scrobble.lastfm = ScrobbleState::AwaitingApproval;
                    true
                },
                cx,
            );
        });
    });
    refresh(cx);
    click(cx, "settings-listenbrainz-disconnect");
    click(cx, "settings-lastfm-finish");
    click(cx, "settings-lastfm-cancel");
    assert_eq!(
        *actions.borrow(),
        [
            UiAction::DisconnectListenBrainz,
            UiAction::FinishLastFm,
            UiAction::DisconnectLastFm,
        ]
    );
}

/// 没有动画帧可以依赖时（暂停、停止），歌词也要滚到当前行。
#[gpui::test]
fn lyrics_scroll_to_the_current_line_while_not_playing(cx: &mut TestAppContext) {
    let lyrics = |name: &str| {
        let text: String = (0..60)
            .map(|line| format!("[00:{line:02}]{name}{line}\n"))
            .collect();
        fb_core::parse_lyrics(&text)
    };
    let mut model = demo();
    model.lyrics = lyrics("a");
    model.playback.status = PlaybackStatus::Paused;
    model.playback.duration_secs = 60.0;
    model.playback.position_secs = 0.0;
    let (view, cx) = open(cx, model, UiPreferences::default(), 1040.0, 640.0);
    let visible = |cx: &mut VisualTestContext, line: &'static str| {
        let (area, line) = (bounds(cx, "lyrics"), bounds(cx, line));
        line.top() >= area.top() - px(1.0) && line.bottom() <= area.bottom() + px(1.0)
    };
    click(cx, "nav-now-playing");
    assert!(visible(cx, "lyric-0-active"), "进入页面时");

    let set = |cx: &mut VisualTestContext, position: f32, name: &'static str| {
        let lines = lyrics(name);
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.update_model(
                    |model| {
                        model.playback.position_secs = position;
                        model.lyrics = lines;
                        true
                    },
                    cx,
                );
            });
        });
        cx.run_until_parked();
    };
    set(cx, 59.0, "a");
    assert!(visible(cx, "lyric-59-active"), "跳到末尾");
    set(cx, 0.0, "a");
    assert!(visible(cx, "lyric-0-active"), "停止后回到开头");
    set(cx, 30.0, "b");
    assert!(visible(cx, "lyric-30-active"), "跳转后");
}
