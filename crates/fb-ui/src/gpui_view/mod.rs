//! GPUI 版工作区：本地媒体库 + 播放栏（迁移第一批）。
//!
//! 只读 [`UiModel`]，用户操作以 [`ViewAction`] 发回宿主；偏好改动以
//! [`PreferencesChanged`] 在提交时发出。视图自己保存搜索/筛选/选中这类瞬时状态，
//! 不碰音频、媒体库、网络或磁盘。
//!
//! 本批已迁移：顶栏单行搜索（title/artist/album，带 IME）与持久化播放快捷键。
//! 未迁移：设置对话框、标签编辑、自动列表、电台、插件、远程源、拖拽分栏与
//! 真实封面；相关入口要么不渲染，要么停在只读占位，不伪造行为。

mod glyphs;
mod layout_edit;
mod playlists;
mod radio;
mod settings;
mod settings_audio;
mod settings_columns;
mod settings_shortcuts;
mod text_input;
mod theme;

use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Div, ElementId, Entity, EventEmitter, FocusHandle, IntoElement,
    KeyDownEvent, Keystroke, MouseButton, MouseDownEvent, Pixels, Render, Role, SharedString,
    Subscription, Window, canvas, div, px, uniform_list,
};

use crate::columns::{ColumnField, layout_columns};
use crate::format_time;
use crate::model::{PlaybackStatus, SourceItem, UiAction, UiModel};
use crate::prefs::{LayoutPreset, UiPreferences};
use crate::shortcuts::{Command, KeyCombo};

use self::glyphs::{Glyph, icon};
use self::layout_edit::{LayoutEditState, ResizeEdge};
use self::playlists::PlaylistsState;
use self::radio::RadioState;
use self::settings::SettingsState;
use self::text_input::{TextChanged, TextInput};
use self::theme::{
    BODY_FAMILY, BODY_SIZE, CAPTION_SIZE, DISPLAY_FAMILY, DISPLAY_SIZE, DISPLAY_WEIGHT,
    HEADLINE_SIZE, LABEL_SIZE, NAV_ROW, Palette, RADIUS_FULL, RADIUS_L, RADIUS_M, SPACE_L, SPACE_M,
    SPACE_S, SPACE_XL, SPACE_XS, TITLE_SIZE, TOP_BAR, TRACK_ROW, color,
};

/// 视图发给宿主的用户动作。
#[derive(Clone, Debug, PartialEq)]
pub struct ViewAction(pub UiAction);

/// 偏好改动。只在提交时发（按钮点击）；宿主负责持久化。
#[derive(Clone, Debug, PartialEq)]
pub struct PreferencesChanged(pub UiPreferences);

/// 内容区当前视图。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewKind {
    Albums,
    Tracks,
    Playlists,
    Sources,
}

impl ViewKind {
    const ALL: [Self; 4] = [Self::Albums, Self::Tracks, Self::Playlists, Self::Sources];

    fn nav_label(self) -> &'static str {
        match self {
            Self::Albums => "媒体库",
            Self::Tracks => "本地",
            Self::Playlists => "播放列表",
            Self::Sources => "远程源",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Albums => "媒体库",
            Self::Tracks => "本地曲目",
            Self::Playlists => "播放列表",
            Self::Sources => "来源",
        }
    }

    fn glyph(self) -> Glyph {
        match self {
            Self::Albums => Glyph::Library,
            Self::Tracks => Glyph::Local,
            Self::Playlists => Glyph::Playlist,
            Self::Sources => Glyph::Remote,
        }
    }

    /// 内容区标题胶囊上的短名。
    fn title_short(self) -> &'static str {
        match self {
            Self::Albums => "专辑",
            Self::Tracks => "曲目",
            Self::Playlists => "播放列表",
            Self::Sources => "来源",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FormatFilter {
    All,
    Lossless,
    Lossy,
}

impl FormatFilter {
    const ALL: [Self; 3] = [Self::All, Self::Lossless, Self::Lossy];

    fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Lossless => "无损",
            Self::Lossy => "有损",
        }
    }

    fn matches(self, format: &str) -> bool {
        match self {
            Self::All => true,
            Self::Lossless => {
                format.eq_ignore_ascii_case("flac")
                    || format.eq_ignore_ascii_case("wav")
                    || format.eq_ignore_ascii_case("alac")
            }
            Self::Lossy => {
                format.eq_ignore_ascii_case("mp3")
                    || format.eq_ignore_ascii_case("aac")
                    || format.eq_ignore_ascii_case("ogg")
            }
        }
    }
}

/// 按钮与滑杆的焦点句柄，构造时一次建好，保证跨帧稳定。
struct Focus {
    root: FocusHandle,
    theme: FocusHandle,
    settings: FocusHandle,
    layout_edit: FocusHandle,
    preset: FocusHandle,
    prefs_retry: FocusHandle,
    add_folder: FocusHandle,
    scan: FocusHandle,
    nav: [FocusHandle; 4],
    pills: [FocusHandle; 4],
    filters: [FocusHandle; 3],
    prev: FocusHandle,
    play: FocusHandle,
    next: FocusHandle,
    stop: FocusHandle,
    seek: FocusHandle,
    volume: FocusHandle,
}

impl Focus {
    fn new(cx: &mut Context<GpuiView>) -> Self {
        let handle = || cx.focus_handle().tab_stop(true);
        Self {
            root: handle(),
            theme: handle(),
            settings: handle(),
            layout_edit: handle(),
            preset: handle(),
            prefs_retry: handle(),
            add_folder: handle(),
            scan: handle(),
            nav: std::array::from_fn(|_| handle()),
            pills: std::array::from_fn(|_| handle()),
            filters: std::array::from_fn(|_| handle()),
            prev: handle(),
            play: handle(),
            next: handle(),
            stop: handle(),
            seek: handle(),
            volume: handle(),
        }
    }
}

/// 搜索/筛选后的模型下标缓存。只在查询、筛选或模型确实变化时重建。
/// 列表是否被宿主整体替换的廉价标记。播放进度等动态字段变化不会改变它，
/// 因此每 200ms 的播放帧不会触发搜索索引重建。
///
/// shortcut: 依赖宿主以替换 Vec 的方式更新专辑/曲目（当前 `fb-app` 契约）；
/// 若将来原地改标签，需要同时重建列表或显式刷新缓存。
#[derive(Clone, Copy, PartialEq, Eq)]
struct ListRevision {
    albums: (usize, usize, usize),
    tracks: (usize, usize, usize),
}

fn list_revision(model: &UiModel) -> ListRevision {
    ListRevision {
        albums: (
            model.albums.as_ptr() as usize,
            model.albums.len(),
            model.albums.capacity(),
        ),
        tracks: (
            model.tracks.as_ptr() as usize,
            model.tracks.len(),
            model.tracks.capacity(),
        ),
    }
}

#[derive(Default)]
struct SearchCaches {
    query: String,
    filter: Option<FormatFilter>,
    albums: Vec<usize>,
    tracks: Vec<usize>,
    dirty: bool,
    rebuilds: usize,
}

pub struct GpuiView {
    model: UiModel,
    prefs: UiPreferences,
    view: ViewKind,
    filter: FormatFilter,
    selected_album: Option<String>,
    /// 宿主上报偏好落盘失败时显示的顶栏提示。
    prefs_save_failed: bool,
    search_input: Entity<TextInput>,
    _search_sub: Subscription,
    search_caches: SearchCaches,
    list_revision: ListRevision,
    settings: SettingsState,
    playlists: PlaylistsState,
    radio: RadioState,
    layout: LayoutEditState,
    focus: Focus,
    /// 进度/音量条的窗口矩形，由 canvas 预绘制时写入，点击换算成比例。
    seek_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    volume_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    rendered_tracks: Rc<Cell<usize>>,
    rendered_albums: Rc<Cell<usize>>,
    /// 最近一帧的窗口宽度，用于内容区列数计算。
    window_width: f32,
    took_focus: bool,
    activation_sub: Option<Subscription>,
}

impl EventEmitter<ViewAction> for GpuiView {}
impl EventEmitter<PreferencesChanged> for GpuiView {}

impl GpuiView {
    /// 创建视图。宿主负责在此之后持续推送模型与偏好。
    pub fn new(model: UiModel, prefs: UiPreferences, cx: &mut Context<Self>) -> Self {
        install_fonts(cx);
        let mut prefs = prefs;
        prefs.validate();
        let selected_album = model.albums.first().map(|album| album.key.clone());
        let palette = Palette::of(prefs.is_dark());
        let search_input = cx.new(|cx| TextInput::new("搜索曲目、专辑、艺术家", palette, cx));
        let search_sub = cx.subscribe(&search_input, |_, _, _: &TextChanged, cx| cx.notify());
        let list_revision = list_revision(&model);
        let settings = SettingsState::new(palette, cx);
        let playlists = PlaylistsState::new(palette, cx);
        let radio = RadioState::new(palette, cx);
        let layout = LayoutEditState::new(&prefs, cx);
        Self {
            model,
            prefs,
            view: ViewKind::Albums,
            filter: FormatFilter::All,
            selected_album,
            prefs_save_failed: false,
            search_input,
            _search_sub: search_sub,
            search_caches: SearchCaches {
                dirty: true,
                ..SearchCaches::default()
            },
            list_revision,
            settings,
            playlists,
            radio,
            layout,
            focus: Focus::new(cx),
            seek_bounds: Rc::new(Cell::new(None)),
            volume_bounds: Rc::new(Cell::new(None)),
            rendered_tracks: Rc::new(Cell::new(0)),
            rendered_albums: Rc::new(Cell::new(0)),
            window_width: 1280.0,
            took_focus: false,
            activation_sub: None,
        }
    }

    /// 原位更新模型：不复制曲目/专辑列表。
    ///
    /// 闭包返回 `true` 表示数据确实变了，此时才协调失效的选中项并重绘；
    /// 返回 `false` 时视图保持静止，宿主轮询可以放心每帧调用。
    pub fn update_model(
        &mut self,
        update: impl FnOnce(&mut UiModel) -> bool,
        cx: &mut Context<Self>,
    ) {
        let revision_before = self.list_revision;
        if !update(&mut self.model) {
            return;
        }
        let revision_after = list_revision(&self.model);
        if revision_after != revision_before {
            self.list_revision = revision_after;
            self.search_caches.dirty = true;
            // 只在静态列表变化时清理旧曲目缓存；播放 tick 不触发。
            self.playlists.retain_tracks(&self.model);
        }
        self.playlists.sync(&self.model, &self.focus.root);
        if self.settings.open {
            let palette = self.palette();
            self.settings
                .sync_folders(&self.model.library_folders, palette, cx);
        }
        if self
            .selected_album
            .as_ref()
            .is_none_or(|key| !self.model.albums.iter().any(|album| &album.key == key))
        {
            self.selected_album = self.model.albums.first().map(|album| album.key.clone());
        }
        cx.notify();
    }

    /// 宿主在偏好落盘失败/恢复时调用；只在状态翻转时重绘。
    pub fn set_preferences_save_failed(&mut self, failed: bool, cx: &mut Context<Self>) {
        if self.prefs_save_failed != failed {
            self.prefs_save_failed = failed;
            cx.notify();
        }
    }

    /// 测试用：上一帧实际构造的专辑卡/曲目行数量（验证列表虚拟化）。
    #[doc(hidden)]
    pub fn rendered_counts_for_test(&self) -> (usize, usize) {
        (self.rendered_albums.get(), self.rendered_tracks.get())
    }

    /// 测试用：搜索索引重建次数（播放帧不应增加）。
    #[doc(hidden)]
    pub fn search_rebuilds_for_test(&self) -> usize {
        self.search_caches.rebuilds
    }

    fn palette(&self) -> Palette {
        Palette::of(self.prefs.is_dark())
    }

    fn emit_action(&mut self, cx: &mut Context<Self>, action: UiAction) {
        cx.emit(ViewAction(action));
    }

    fn commit_prefs(&mut self, cx: &mut Context<Self>) {
        self.prefs.validate();
        cx.emit(PreferencesChanged(self.prefs.clone()));
        cx.notify();
    }

    fn set_view(&mut self, view: ViewKind, cx: &mut Context<Self>) {
        if self.view != view {
            self.view = view;
            cx.notify();
        }
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.prefs.theme = if self.prefs.is_dark() {
            crate::prefs::THEME_LIGHT.to_owned()
        } else {
            crate::prefs::THEME_DARK.to_owned()
        };
        let palette = Palette::of(self.prefs.is_dark());
        self.search_input
            .update(cx, |input, cx| input.set_palette(palette, cx));
        self.radio.set_palette(palette, cx);
        self.commit_prefs(cx);
    }

    /// 查询/筛选/模型版本变化时重建可见下标；播放帧不触发。
    fn ensure_search_caches(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).text().to_owned();
        let filter = self.filter;
        if !self.search_caches.dirty
            && self.search_caches.query == query
            && self.search_caches.filter == Some(filter)
        {
            return;
        }

        // 与旧版 `app.rs:1036–1063` 一致：专辑只匹配自身标题/艺术家。
        let albums = self
            .model
            .albums
            .iter()
            .enumerate()
            .filter(|(_, album)| filter.matches(&album.format))
            .filter(|(_, album)| crate::app::matches_query(&query, &[&album.title, &album.artist]))
            .map(|(index, _)| index)
            .collect();
        let tracks = self
            .model
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| filter.matches(&track.format))
            .filter(|(_, track)| {
                crate::app::matches_query(&query, &[&track.title, &track.artist, &track.album])
            })
            .map(|(index, _)| index)
            .collect();

        self.search_caches.query = query;
        self.search_caches.filter = Some(filter);
        self.search_caches.albums = albums;
        self.search_caches.tracks = tracks;
        self.search_caches.dirty = false;
        self.search_caches.rebuilds += 1;
    }

    /// 是否有按钮类控件持有焦点（滑杆不算：Space 仍应播放/暂停）。
    fn button_focused(&self, window: &Window) -> bool {
        let f = &self.focus;
        f.theme.is_focused(window)
            || f.preset.is_focused(window)
            || f.prefs_retry.is_focused(window)
            || f.add_folder.is_focused(window)
            || f.scan.is_focused(window)
            || f.prev.is_focused(window)
            || f.play.is_focused(window)
            || f.next.is_focused(window)
            || f.stop.is_focused(window)
            || f.nav.iter().any(|handle| handle.is_focused(window))
            || f.pills.iter().any(|handle| handle.is_focused(window))
            || f.filters.iter().any(|handle| handle.is_focused(window))
            || self.radio.button_focused(window)
    }

    fn cycle_preset(&mut self, cx: &mut Context<Self>) {
        let all = LayoutPreset::ALL;
        let index = all
            .iter()
            .position(|preset| *preset == self.prefs.preset)
            .unwrap_or(0);
        self.prefs.preset = all[(index + 1) % all.len()];
        self.commit_prefs(cx);
    }

    fn on_root_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.open {
            if self.settings.field_composing(window, cx) {
                return;
            }
            if event.keystroke.key == "tab" {
                self.settings_focus_cycle(window, cx, event.keystroke.modifiers.shift);
            } else if event.keystroke.key == "escape" && !window.default_prevented() {
                if self.settings.audio.drag_active() {
                    self.cancel_eq_drag(cx);
                } else {
                    self.close_settings(window, cx);
                }
            }
            // modal 打开时吞掉全局快捷键，输入/按钮自己的监听照常工作。
            return;
        }
        if self.playlists.dialog_open() {
            if self.playlist_dialog_composing(window, cx) {
                return;
            }
            if event.keystroke.key == "tab" {
                self.playlist_dialog_focus_cycle(window, cx, event.keystroke.modifiers.shift);
            } else if event.keystroke.key == "escape" && !window.default_prevented() {
                self.close_auto_playlist_dialog(window, cx);
            }
            return;
        }
        if self.playlists.menu_open() {
            // 菜单独占交互树；Tab 只在菜单项间循环，Esc 关闭。
            if event.keystroke.key == "escape" && !window.default_prevented() {
                self.close_track_menu(window, cx);
            } else if event.keystroke.key == "tab" {
                self.track_menu_cycle_focus(window, cx, event.keystroke.modifiers.shift);
            }
            return;
        }
        let (search_focused, search_composing) = {
            let input = self.search_input.read(cx);
            (
                input.focus_handle().is_focused(window),
                input.is_composing(),
            )
        };
        // 搜索与电台字段获得焦点时都不触发全局播放/快捷键。
        let radio_focused = self.radio.input_focused(window, cx);
        let input_focused = search_focused || radio_focused;
        let composing = search_composing || self.radio.composing(window, cx);

        // 组合期间所有键（含 Tab）先留给输入法，不主动移焦。
        if input_focused && composing {
            return;
        }
        if !input_focused && search_composing {
            // 失焦后遗留的 marked 状态不永久 suppress 全局快捷键。
            self.search_input
                .update(cx, |input, cx| input.finish_composition(window, cx));
        }
        if self.layout.editing
            && event.keystroke.key == "escape"
            && !window.default_prevented()
            && self.cancel_layout_edit(window, cx)
        {
            return;
        }
        if event.keystroke.key == "tab" {
            if event.keystroke.modifiers.shift {
                window.focus_prev(cx);
            } else {
                window.focus_next(cx);
            }
            return;
        }
        if input_focused {
            return;
        }
        self.handle_shortcuts(event, window, cx);
    }

    /// 只处理已迁移的命令：播放/相邻曲目/聚焦搜索。设置与布局编辑尚未迁移，
    /// 命中也不发假动作。
    fn handle_shortcuts(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let matched = [
            Command::PlayPause,
            Command::Next,
            Command::Previous,
            Command::Search,
            Command::Settings,
            Command::LayoutEdit,
        ]
        .into_iter()
        .find_map(|command| {
            self.prefs
                .shortcuts
                .combo_for(command)
                .filter(|combo| combo_matches(*combo, &event.keystroke))
                .map(|combo| (command, combo))
        });

        match matched {
            Some((Command::PlayPause, combo)) => {
                // 焦点在按钮上时 Space/Enter 归按钮自己激活，避免与全局播放双发。
                if is_plain_activation_key(combo) && self.button_focused(window) {
                    return;
                }
                self.emit_action(cx, UiAction::TogglePlay);
            }
            Some((Command::Next, _)) => self.emit_action(cx, UiAction::Next),
            Some((Command::Previous, _)) => self.emit_action(cx, UiAction::Previous),
            Some((Command::Search, _)) => {
                let handle = self.search_input.read(cx).focus_handle().clone();
                window.focus(&handle, cx);
            }
            Some((Command::Settings, _)) => self.open_settings(window, cx),
            Some((Command::LayoutEdit, _)) => self.toggle_layout_edit(window, cx),
            _ => {}
        }
    }

    fn seek_to(&mut self, fraction: f32, cx: &mut Context<Self>) {
        self.emit_action(cx, UiAction::Seek(fraction.clamp(0.0, 1.0)));
    }

    fn set_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        self.emit_action(cx, UiAction::SetVolume(volume.clamp(0.0, 1.0)));
    }

    fn on_seek_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus.seek, cx);
        let Some(bounds) = self.seek_bounds.get() else {
            return;
        };
        let x = (event.position.x - bounds.origin.x).as_f32();
        let fraction = x / bounds.size.width.as_f32().max(1.0);
        if self.model.playback.duration_secs > 0.0 {
            self.seek_to(fraction, cx);
        }
    }

    fn on_seek_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let step = match event.keystroke.key.as_str() {
            "left" => -0.02,
            "right" => 0.02,
            _ => return,
        };
        let next = (self.model.playback.progress() + step).clamp(0.0, 1.0);
        if self.model.playback.duration_secs > 0.0 {
            self.seek_to(next, cx);
        }
    }

    fn on_volume_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus.volume, cx);
        let Some(bounds) = self.volume_bounds.get() else {
            return;
        };
        let x = (event.position.x - bounds.origin.x).as_f32();
        self.set_volume(x / bounds.size.width.as_f32().max(1.0), cx);
    }

    fn on_volume_key(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let step = match event.keystroke.key.as_str() {
            "left" => -0.02,
            "right" => 0.02,
            _ => return,
        };
        self.set_volume(self.model.playback.volume + step, cx);
    }

    // ---------------------------------------------------------------- 布局

    fn render_app_bar(
        &mut self,
        window: &Window,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let preset_label = self.prefs.preset.label();
        let search_width = (window.viewport_size().width.as_f32() - 360.0).clamp(160.0, 480.0);
        // TextInput 自己画搜索图标/背景/焦点环；外壳只负责尺寸，避免重复图标与双焦点框。
        let search_shell = div()
            .w(px(search_width))
            .h(px(40.))
            .flex_none()
            .child(self.search_input.clone());

        div()
            .id("app-bar")
            .h(px(TOP_BAR))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .px(px(SPACE_L))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .child(div().size(px(10.)).rounded_full().bg(color(p.primary)))
                    .child(
                        div()
                            .font_family(DISPLAY_FAMILY)
                            .font_weight(DISPLAY_WEIGHT)
                            .text_size(px(HEADLINE_SIZE))
                            .child("foobar-rs"),
                    ),
            )
            .child(search_shell)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .child(icon_button(
                        "theme",
                        "theme",
                        Glyph::Theme,
                        "切换明暗主题",
                        40.0,
                        &self.focus.theme,
                        p,
                        cx,
                        |this, _window, cx| this.toggle_theme(cx),
                    ))
                    .child(icon_button(
                        "layout-edit",
                        "layout-edit",
                        Glyph::Layout,
                        "布局编辑",
                        40.0,
                        &self.focus.layout_edit,
                        p,
                        cx,
                        |this, window, cx| this.toggle_layout_edit(window, cx),
                    ))
                    .child(icon_button(
                        "settings",
                        "settings",
                        Glyph::Settings,
                        "设置",
                        40.0,
                        &self.focus.settings,
                        p,
                        cx,
                        |this, window, cx| this.open_settings(window, cx),
                    ))
                    .child(text_button(
                        "preset",
                        "preset",
                        SharedString::from(format!("布局：{preset_label}")),
                        SharedString::from(format!("切换布局预设，当前{preset_label}")),
                        &self.focus.preset,
                        p,
                        cx,
                        |this, cx| this.cycle_preset(cx),
                    )),
            )
    }

    /// 偏好落盘失败时的全局提示：所有布局都可见，重试只重发当前完整偏好。
    fn render_prefs_error(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("prefs-error")
            .debug_selector(|| "prefs-error".into())
            .role(Role::Alert)
            .aria_label("设置保存失败，改动尚未落盘。")
            .h(px(40.))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_M))
            .px(px(SPACE_L))
            .bg(color(p.error_container))
            .text_color(color(p.on_error_container))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(LABEL_SIZE))
                    .child("设置保存失败，改动尚未落盘。"),
            )
            .child(
                div()
                    .id("prefs-retry")
                    .debug_selector(|| "prefs-retry".into())
                    .track_focus(&self.focus.prefs_retry)
                    .role(Role::Button)
                    .aria_label("重试保存设置")
                    .h(px(28.))
                    .px(px(SPACE_M))
                    .flex_none()
                    .flex()
                    .items_center()
                    .rounded_full()
                    .bg(color(p.on_error_container))
                    .text_color(color(p.error_container))
                    .text_size(px(LABEL_SIZE))
                    .cursor_pointer()
                    .focus_visible(|style| style.border_2().border_color(color(p.error)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let prefs = this.prefs.clone();
                        cx.emit(PreferencesChanged(prefs));
                    }))
                    .child("重试"),
            )
    }

    fn render_body(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let preset = self.prefs.preset;
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .when(preset.show_nav(), |el| el.child(self.render_nav(p, cx)))
            .child(self.render_content(p, cx))
            .when(preset.show_inspector(), |el| {
                el.child(self.render_inspector(p, cx))
            })
    }

    fn render_nav(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.nav_width();
        let resize = if self.layout.editing {
            Some(
                self.render_resize_handle(ResizeEdge::Nav, p, cx)
                    .into_any_element(),
            )
        } else {
            None
        };
        let counts: Vec<String> = ViewKind::ALL
            .iter()
            .map(|view| self.nav_badge(*view))
            .collect();
        let mut rows = Vec::with_capacity(4);
        for (index, view) in ViewKind::ALL.into_iter().enumerate() {
            let selected = self.view == view;
            let target = view;
            rows.push(nav_row(
                ("nav-view", index),
                ["nav-albums", "nav-tracks", "nav-playlists", "nav-sources"][index],
                view.glyph(),
                view.nav_label(),
                counts[index].clone(),
                selected,
                &self.focus.nav[index],
                p,
                cx,
                move |this, cx| this.set_view(target, cx),
            ));
        }

        div()
            .id("nav")
            .debug_selector(|| "nav".into())
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .ml(px(SPACE_S))
            .mr(px(SPACE_XS))
            .mb(px(SPACE_S))
            .rounded(px(RADIUS_L))
            .relative()
            .bg(color(p.surface_container_low))
            .flex()
            .flex_col()
            .when_some(resize, |el, handle| el.child(handle))
            .child(
                div()
                    .id("nav-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(SPACE_S))
                    .py(px(SPACE_M))
                    .child(section_label("浏览", p))
                    .children(rows)
                    .child(
                        div()
                            .h(px(1.))
                            .my(px(SPACE_M))
                            .mx(px(SPACE_S))
                            .bg(color(p.outline_variant)),
                    )
                    .child(section_label("播放列表", p))
                    .child(self.render_nav_playlists(p, cx)),
            )
    }

    fn nav_badge(&self, view: ViewKind) -> String {
        match view {
            ViewKind::Albums => format!("{} 张", grouped(self.model.albums.len())),
            ViewKind::Tracks => format!("{} 首", grouped(self.model.tracks.len())),
            ViewKind::Playlists => grouped(self.model.playlists.len()),
            ViewKind::Sources => grouped(self.model.sources.len()),
        }
    }

    fn render_content(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view;
        let body = match view {
            ViewKind::Albums | ViewKind::Tracks => self.render_list_area(view, p, cx),
            ViewKind::Playlists => self.render_playlists_view(p, cx),
            ViewKind::Sources => self.render_sources_view(p, cx),
        };
        div()
            .id("content")
            .debug_selector(|| "content".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .ml(px(SPACE_XS))
            .mr(px(SPACE_XS))
            .mb(px(SPACE_S))
            .rounded(px(RADIUS_L))
            .bg(color(p.surface_container_low))
            .overflow_hidden()
            .flex()
            .flex_col()
            .p(px(SPACE_L))
            .child(self.render_heading(p, cx))
            .child(body)
    }

    fn render_heading(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.view;
        let subtitle = match view {
            ViewKind::Albums => format!("{} 张专辑", grouped(self.model.albums.len())),
            ViewKind::Tracks => format!("{} 首曲目", grouped(self.model.tracks.len())),
            ViewKind::Playlists => format!("{} 个播放列表", grouped(self.model.playlists.len())),
            ViewKind::Sources => format!("{} 个来源", grouped(self.model.sources.len())),
        };
        let pills: Vec<_> = ViewKind::ALL
            .into_iter()
            .enumerate()
            .map(|(index, target)| {
                view_pill(
                    ("view-pill", index),
                    ["view-pill-0", "view-pill-1", "view-pill-2", "view-pill-3"][index],
                    target.title_short(),
                    view == target,
                    &self.focus.pills[index],
                    p,
                    cx,
                    move |this, cx| this.set_view(target, cx),
                )
            })
            .collect();

        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_M))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .font_family(BODY_FAMILY)
                            .font_weight(DISPLAY_WEIGHT)
                            .text_size(px(DISPLAY_SIZE))
                            .child(view.title()),
                    )
                    .child(
                        div()
                            .text_size(px(LABEL_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_XS))
                    .children(pills),
            )
    }

    /// 来源页：当前可用的电台小节在前，来源卡片只读列出；后续 Navidrome/插件接在这里。
    fn render_sources_view(&mut self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let p = *p;
        let sources: Vec<SourceItem> = self.model.sources.clone();
        let mut page = div()
            .id("sources-scroll")
            .debug_selector(|| "sources-scroll".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(SPACE_M))
            .pt(px(SPACE_S))
            .child(self.render_radio_section(&p, cx))
            .child(divider(&p))
            .child(section_label("来源", &p));
        if sources.is_empty() {
            page = page.child(
                div()
                    .debug_selector(|| "sources-empty".into())
                    .text_size(px(LABEL_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child("还没有配置来源；本地库与远程服务器会显示在这里。"),
            );
        } else {
            for source in sources {
                page = page.child(source_card(&source, &p));
            }
        }
        page.into_any_element()
    }

    fn render_list_area(
        &mut self,
        view: ViewKind,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let empty = match view {
            ViewKind::Albums => self.model.albums.is_empty(),
            ViewKind::Tracks => self.model.tracks.is_empty(),
            _ => true,
        };
        if empty {
            return self.empty_library(p, cx).into_any_element();
        }

        let mut area = div().flex_1().min_h_0().flex().flex_col();
        area = area.child(self.render_filter_row(p, cx));
        let matches = match view {
            ViewKind::Albums => self.search_caches.albums.len(),
            ViewKind::Tracks => self.search_caches.tracks.len(),
            _ => 0,
        };
        if matches == 0 {
            return area
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(LABEL_SIZE))
                        .text_color(color(p.on_surface_variant))
                        .child("没有匹配的内容，清空搜索框或切换筛选条件"),
                )
                .into_any_element();
        }
        match view {
            ViewKind::Albums => area.child(self.render_album_grid(p, cx)).into_any_element(),
            ViewKind::Tracks => area.child(self.render_track_list(p, cx)).into_any_element(),
            _ => area.into_any_element(),
        }
    }

    fn render_filter_row(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let summary = match self.view {
            ViewKind::Albums => format!("{} 张专辑匹配", self.search_caches.albums.len()),
            _ => format!("{} 首匹配", self.search_caches.tracks.len()),
        };
        let chips: Vec<_> = FormatFilter::ALL
            .into_iter()
            .enumerate()
            .map(|(index, filter)| {
                let selected = self.filter == filter;
                chip(
                    ("filter", index),
                    ["filter-0", "filter-1", "filter-2"][index],
                    filter.label(),
                    selected,
                    &self.focus.filters[index],
                    p,
                    cx,
                    move |this, cx| {
                        if this.filter != filter {
                            this.filter = filter;
                            cx.notify();
                        }
                    },
                )
            })
            .collect();

        div()
            .flex()
            .items_center()
            .gap(px(SPACE_S))
            .mt(px(SPACE_M))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_XS))
                    .children(chips),
            )
            .child(
                div()
                    .ml_auto()
                    .text_size(px(LABEL_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .truncate()
                    .child(summary),
            )
    }

    // ------------------------------------------------------------ 专辑网格

    fn render_album_grid(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *p;
        let count = self.search_caches.albums.len();
        let available = self.content_width();
        let cols = crate::app::grid_columns(available, 168.0, SPACE_M);
        let card_w = ((available - SPACE_M * (cols as f32 - 1.0)) / cols as f32).max(1.0);
        let card_h = card_w + 58.0;
        let rows = count.div_ceil(cols);
        let rendered = Rc::clone(&self.rendered_albums);
        let current_album = self.playing_album_key();
        let status_playing = self.model.playback.status.is_playing();

        let grid = uniform_list(
            "album-grid",
            rows,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let mut out = Vec::with_capacity(range.len());
                for row in range {
                    out.push(this.album_row(
                        row,
                        cols,
                        card_w,
                        card_h,
                        current_album.as_deref(),
                        status_playing,
                        p,
                        cx,
                        &rendered,
                    ));
                }
                out
            }),
        );

        div()
            .flex_1()
            .min_h_0()
            .mt(px(SPACE_S))
            .child(grid.size_full())
    }

    #[allow(clippy::too_many_arguments)]
    fn album_row(
        &mut self,
        row: usize,
        cols: usize,
        card_w: f32,
        card_h: f32,
        current_album: Option<&str>,
        status_playing: bool,
        p: Palette,
        cx: &mut Context<Self>,
        rendered: &Rc<Cell<usize>>,
    ) -> Div {
        let start = row * cols;
        let total = self.search_caches.albums.len();
        let mut el = div()
            .flex()
            .gap(px(SPACE_M))
            .h(px(card_h))
            .pb(px(SPACE_M))
            .overflow_hidden();
        for slot in 0..cols {
            let position = start + slot;
            if position >= total {
                break;
            }
            let index = self.search_caches.albums[position];
            rendered.set(rendered.get() + 1);
            el = el.child(self.album_card(index, card_w, current_album, status_playing, p, cx));
        }
        el
    }

    fn album_card(
        &mut self,
        index: usize,
        card_w: f32,
        current_album: Option<&str>,
        status_playing: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(album) = self.model.albums.get(index) else {
            return div().into_any_element();
        };
        let title = album.title.clone();
        let subtitle = format!("{} · {}", album.artist, album.year);
        let format = album.format.clone();
        let selected = self.selected_album.as_deref() == Some(album.key.as_str());
        let is_current = current_album == Some(album.key.as_str());
        let playing = is_current && status_playing;
        let (play_glyph, play_label) = if playing {
            (Glyph::Pause, format!("暂停 {title}"))
        } else if is_current {
            (Glyph::Play, format!("继续播放 {title}"))
        } else {
            (Glyph::Play, format!("播放专辑 {title}"))
        };
        let description = format!("{title} — {subtitle}");
        let cover_seed = index as u32;
        let cover_side = (card_w - SPACE_L).max(1.0);

        div()
            .id(("album", index))
            .role(Role::ListItem)
            .aria_label(SharedString::from(description.clone()))
            .aria_selected(selected)
            .debug_selector(move || format!("album-{index}"))
            .w(px(card_w))
            .h(px(card_w + 58.0))
            .flex_none()
            .flex()
            .flex_col()
            .p(px(SPACE_S))
            .rounded(px(RADIUS_L))
            .cursor_pointer()
            .when(selected, |el| {
                el.bg(color(p.surface_container))
                    .border_1()
                    .border_color(color(p.primary))
            })
            .when(!selected, |el| {
                el.hover(|style| style.bg(color(p.surface_container)))
            })
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                let Some(album) = this.model.albums.get(index) else {
                    return;
                };
                let key = album.key.clone();
                this.selected_album = Some(key.clone());
                if event.click_count() >= 2 {
                    this.emit_action(cx, UiAction::PlayAlbum(key));
                }
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(cover_side))
                    .rounded(px(RADIUS_M))
                    .bg(theme::cover_base(&p, cover_seed))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(cover_side * 0.3))
                            .rounded_full()
                            .bg(color(theme::cover_tint(&p, cover_seed)).opacity(0.55)),
                    )
                    .child(
                        div()
                            .absolute()
                            .top(px(SPACE_S))
                            .right(px(SPACE_S))
                            .px(px(SPACE_S))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .rounded(px(4.))
                            .bg(gpui::rgba(0x0000_008C))
                            .text_size(px(CAPTION_SIZE))
                            .child(format),
                    )
                    .child(
                        div()
                            .id(("album-play", index))
                            .debug_selector(move || format!("album-play-{index}"))
                            .occlude()
                            .absolute()
                            .bottom(px(SPACE_S))
                            .right(px(SPACE_S))
                            .size(px(32.))
                            .rounded_full()
                            .bg(color(p.primary))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .focusable()
                            .role(Role::Button)
                            .aria_label(SharedString::from(play_label))
                            .focus_visible(|style| {
                                style.border_2().border_color(color(p.on_primary))
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(album) = this.model.albums.get(index) else {
                                    return;
                                };
                                this.selected_album = Some(album.key.clone());
                                let action = if is_current {
                                    UiAction::TogglePlay
                                } else {
                                    UiAction::PlayAlbum(album.key.clone())
                                };
                                this.emit_action(cx, action);
                            }))
                            .child(icon(play_glyph, 16.0, color(p.on_primary))),
                    ),
            )
            .child(div().h(px(SPACE_S)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(TITLE_SIZE))
                    .when(playing || selected, |el| el.text_color(color(p.primary)))
                    .child(title),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(LABEL_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(subtitle),
            )
            .into_any_element()
    }

    // ------------------------------------------------------------ 曲目列表

    fn render_track_list(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *p;
        let count = self.search_caches.tracks.len();
        let available = (self.content_width() - SPACE_L).max(0.0);
        let columns = layout_columns(
            &self.prefs.columns.columns_for("albums"),
            self.prefs.columns.show_custom,
            available,
        );
        let header = self.track_header(&columns, &p);
        let rendered = Rc::clone(&self.rendered_tracks);
        let columns_for_rows = columns.clone();

        let list = uniform_list(
            "track-list",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let mut out = Vec::with_capacity(range.len());
                for position in range {
                    out.push(this.track_row(position, &columns_for_rows, p, cx, &rendered));
                }
                out
            }),
        );

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .mt(px(SPACE_S))
            .child(header)
            .child(list.flex_1().min_h_0())
    }

    fn track_header(&self, columns: &[crate::columns::PlacedColumn], p: &Palette) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(SPACE_M))
            .h(px(28.))
            .px(px(SPACE_S))
            .text_size(px(CAPTION_SIZE))
            .text_color(color(p.on_surface_variant))
            .children(columns.iter().map(|column| {
                div()
                    .w(px(column.width))
                    .flex_shrink_0()
                    .truncate()
                    .child(column.field.label())
            }))
    }

    fn track_row(
        &mut self,
        position: usize,
        columns: &[crate::columns::PlacedColumn],
        p: Palette,
        cx: &mut Context<Self>,
        rendered: &Rc<Cell<usize>>,
    ) -> AnyElement {
        let index = self.search_caches.tracks[position];
        let Some(track) = self.model.tracks.get(index) else {
            return div().into_any_element();
        };
        rendered.set(rendered.get() + 1);

        let playing = self.model.playback.track_id.as_deref() == Some(track.id.as_str());
        let title = track.title.clone();
        let artist = track.artist.clone();
        let album = track.album.clone();
        let format = track.format.clone();
        let no = track.no;
        let rating = track.rating;
        let duration = format_time(track.duration_secs);
        let description = format!("{title} — {artist}，{album}，{duration}；右键可添加到播放列表");
        let track_id = track.id.clone();
        let row_focus = self.playlists.track_focus_for(&track_id, cx);
        let custom: SharedString = if columns
            .iter()
            .any(|column| column.field == ColumnField::Custom)
        {
            crate::columns::custom_text(
                &crate::columns::RowFields::from_track(track),
                self.prefs.columns.custom_format(),
            )
            .unwrap_or_else(|_| "格式错误".to_owned())
            .into()
        } else {
            SharedString::default()
        };

        let cells = columns.iter().map(|column| {
            let (text, color_value, mono) = match column.field {
                ColumnField::No => (no.to_string(), p.on_surface_variant, true),
                ColumnField::Title => (
                    title.clone(),
                    if playing { p.primary } else { p.on_surface },
                    false,
                ),
                ColumnField::Artist => (artist.clone(), p.on_surface_variant, false),
                ColumnField::Album => (album.clone(), p.on_surface_variant, false),
                ColumnField::Format => (format.clone(), p.on_surface_variant, false),
                ColumnField::Rating => (rating_stars(rating), p.on_surface_variant, false),
                ColumnField::Duration => (duration.clone(), p.on_surface_variant, true),
                ColumnField::Custom => (custom.to_string(), p.on_surface_variant, false),
            };
            let cell = div()
                .w(px(column.width))
                .flex_shrink_0()
                .min_w_0()
                .truncate()
                .when(mono, |el| el.text_size(px(CAPTION_SIZE)))
                .when(column.right_aligned, |el| {
                    el.text_align(gpui::TextAlign::Right)
                })
                .text_color(color(color_value));
            // 星级只在可见的 rating 列里出现；点同颗清空，且不冒泡到整行播放。
            let cell = if column.field == ColumnField::Rating && column.width >= 40.0 {
                let current = rating.min(5);
                let star_width = (column.width / 5.0).clamp(6.0, 16.0);
                let track_id = track_id.clone();
                cell.flex()
                    .items_center()
                    .justify_center()
                    .children((1..=5u8).map(|star| {
                        let filled = star <= current;
                        let track = track_id.clone();
                        div()
                            .id(SharedString::from(format!("rating-{track_id}-{star}")))
                            .debug_selector(move || format!("rating-{index}-{star}"))
                            .role(Role::Button)
                            .aria_label(SharedString::from(format!("评分 {star} 星")))
                            .w(px(star_width))
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(if filled {
                                p.primary
                            } else {
                                p.on_surface_variant
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                // 帧间重排后只对仍在模型里的同一 id 生效。
                                if !this.model.tracks.iter().any(|item| item.id == track) {
                                    return;
                                }
                                let rating = if current == star { 0 } else { star };
                                this.emit_action(
                                    cx,
                                    UiAction::SetRating {
                                        track: track.clone(),
                                        rating,
                                    },
                                );
                            }))
                            .child(if filled { "★" } else { "☆" })
                    }))
            } else {
                cell.child(text)
            };
            cell.when(column.field == ColumnField::Custom, |el| {
                // selector 含实际文本；仅 debug/test-support 构建会构造字符串。
                let track_id = track_id.clone();
                let text = custom.clone();
                el.debug_selector(move || format!("custom-cell-{track_id}-{text}"))
            })
        });

        div()
            .on_children_prepainted(self.playlists.record_track_bounds(&track_id))
            .id(SharedString::from(format!("track-row-{track_id}")))
            .track_focus(&row_focus)
            .role(Role::Button)
            .aria_label(SharedString::from(description))
            .aria_selected(playing)
            .debug_selector(move || format!("track-{index}"))
            .h(px(TRACK_ROW))
            .w_full()
            .flex()
            .items_center()
            .gap(px(SPACE_M))
            .px(px(SPACE_S))
            .rounded(px(RADIUS_M))
            .cursor_pointer()
            .when(playing, |el| el.bg(color(p.surface_container)))
            .when(!playing, |el| {
                el.hover(|style| style.bg(color(p.surface_container_high)))
            })
            .on_click(cx.listener({
                let track_id = track_id.clone();
                move |this, _, _, cx| {
                    if this.model.tracks.iter().any(|item| item.id == track_id) {
                        this.emit_action(cx, UiAction::PlayTrack(track_id.clone()));
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let track_id = track_id.clone();
                    move |this, event: &MouseDownEvent, window, cx| {
                        if this.model.tracks.iter().any(|item| item.id == track_id) {
                            this.open_track_menu(track_id.clone(), event.position, window, cx);
                        }
                    }
                }),
            )
            .on_key_down(cx.listener({
                let track_id = track_id.clone();
                move |this, event: &KeyDownEvent, window, cx| {
                    // 标准右键菜单键：聚焦曲目行时 Shift+F10 打开同一菜单。
                    if event.keystroke.key != "f10" || !event.keystroke.modifiers.shift {
                        return;
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    // 帧间重扫可能已删掉这行；此时把焦点收回根，不对占位行发动作。
                    if !this.model.tracks.iter().any(|item| item.id == track_id) {
                        window.focus(&this.focus.root, cx);
                        return;
                    }
                    let position = this
                        .playlists
                        .track_bounds
                        .borrow()
                        .get(&track_id)
                        .map(|bounds| bounds.center())
                        .unwrap_or_else(|| gpui::point(px(SPACE_L), px(TOP_BAR)));
                    this.open_track_menu(track_id.clone(), position, window, cx);
                }
            }))
            .children(cells)
            .into_any_element()
    }

    // ------------------------------------------------------------ 空库

    fn empty_library(&mut self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let path = self
            .model
            .library_folders
            .iter()
            .map(|folder| folder.path.trim())
            .find(|path| !path.is_empty())
            .map(str::to_owned);
        let folder_count = self.model.library_folders.len();
        let scanning = self.model.scanning;
        let status = if scanning {
            "正在扫描…".to_owned()
        } else {
            self.model.status.clone().unwrap_or_default()
        };

        let message = match (&path, folder_count) {
            (Some(path), 1) => format!("扫描 {path}，更多目录与排除规则下一批接入。"),
            (Some(path), count) => {
                format!("共 {count} 个目录，从 {path} 开始；目录规则下一批接入。")
            }
            _ => "添加一个音乐目录，然后扫描全部。".to_owned(),
        };

        let action = if path.is_some() {
            action_button(
                "scan",
                "empty-cta",
                if scanning {
                    "扫描中…"
                } else {
                    "扫描全部"
                },
                !scanning,
                &self.focus.scan,
                p,
                cx,
                |this, cx| this.emit_action(cx, UiAction::ScanLibrary),
            )
            .into_any_element()
        } else {
            action_button(
                "add-folder",
                "empty-cta",
                "添加音乐目录",
                true,
                &self.focus.add_folder,
                p,
                cx,
                |this, cx| this.emit_action(cx, UiAction::AddLibraryFolder),
            )
            .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(SPACE_XS))
            .child(div().text_size(px(TITLE_SIZE)).child("媒体库还是空的"))
            .child(
                div()
                    .text_size(px(LABEL_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(message),
            )
            .child(div().h(px(SPACE_L)))
            .child(action)
            .when(!status.is_empty(), |el| {
                el.child(
                    div()
                        .mt(px(SPACE_S))
                        .text_size(px(LABEL_SIZE))
                        .text_color(color(p.on_surface_variant))
                        .child(status),
                )
            })
    }

    // ------------------------------------------------------------ 检查器

    fn render_inspector(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.inspector_width();
        let resize = if self.layout.editing {
            Some(
                self.render_resize_handle(ResizeEdge::Inspector, p, cx)
                    .into_any_element(),
            )
        } else {
            None
        };
        let album = self
            .selected_album
            .as_ref()
            .and_then(|key| self.model.albums.iter().find(|album| &album.key == key));
        let library = self.model.library_path.clone();
        let caption = self
            .model
            .playback
            .track_id
            .as_ref()
            .and_then(|id| self.model.tracks.iter().find(|track| &track.id == id))
            .map(|track| format!("当前曲目：{}", track.title))
            .unwrap_or_else(|| "当前曲目：未在播放".to_owned());

        let mut body = div().flex().flex_col().gap(px(SPACE_S));
        if let Some(album) = album {
            let cover_side = (width - SPACE_L * 2.0 - SPACE_S).clamp(1.0, 224.0);
            let index = self
                .model
                .albums
                .iter()
                .position(|candidate| candidate.key == album.key)
                .unwrap_or(0) as u32;
            body = body
                .child(
                    div().w_full().flex().justify_center().child(
                        div()
                            .size(px(cover_side))
                            .rounded(px(RADIUS_M))
                            .bg(theme::cover_base(p, index))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .size(px(cover_side * 0.3))
                                    .rounded_full()
                                    .bg(color(theme::cover_tint(p, index)).opacity(0.55)),
                            ),
                    ),
                )
                .child(
                    div()
                        .mt(px(SPACE_S))
                        .text_size(px(HEADLINE_SIZE))
                        .truncate()
                        .child(album.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(LABEL_SIZE))
                        .text_color(color(p.on_surface_variant))
                        .truncate()
                        .child(format!("{} · {}", album.artist, album.year)),
                )
                .child(divider(p))
                .child(section_label("属性", p))
                .child(property("专辑", &album.title, p))
                .child(property("艺术家", &album.artist, p))
                .child(property("年份", &album.year.to_string(), p))
                .child(property("曲目数", &album.track_count.to_string(), p))
                .child(property("格式", &album.format, p))
                .child(property(
                    "库路径",
                    library.as_deref().unwrap_or("未设置"),
                    p,
                ));
        } else {
            body = body
                .child(div().text_size(px(HEADLINE_SIZE)).child("未选择专辑"))
                .child(
                    div()
                        .text_size(px(LABEL_SIZE))
                        .text_color(color(p.on_surface_variant))
                        .child("扫描音乐文件夹后，这里会显示专辑属性。"),
                );
        }
        if let Some(status) = self
            .model
            .status
            .as_deref()
            .filter(|text| !text.trim().is_empty())
        {
            body = body.child(
                div()
                    .mt(px(SPACE_S))
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(status.to_owned()),
            );
        }
        body = body.child(
            div()
                .mt(px(SPACE_M))
                .text_size(px(CAPTION_SIZE))
                .text_color(color(p.on_surface_variant))
                .child(caption),
        );

        let _ = cx;
        div()
            .id("inspector")
            .debug_selector(|| "inspector".into())
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .ml(px(SPACE_XS))
            .mr(px(SPACE_S))
            .mb(px(SPACE_S))
            .rounded(px(RADIUS_L))
            .relative()
            .bg(color(p.surface_container_low))
            .flex()
            .flex_col()
            .when_some(resize, |el, handle| el.child(handle))
            .child(
                div()
                    .id("inspector-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(SPACE_L))
                    .py(px(SPACE_L))
                    .child(body),
            )
    }

    // ------------------------------------------------------------ 播放栏

    fn render_playbar(
        &mut self,
        p: &Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = *p;
        let height = self.playbar_height();
        let resize = if self.layout.editing {
            Some(
                self.render_resize_handle(ResizeEdge::Playbar, p, cx)
                    .into_any_element(),
            )
        } else {
            None
        };
        let window_w = window.viewport_size().width.as_f32();
        let side = (window_w * 0.24).clamp(210.0, 300.0);
        let playback = &self.model.playback;
        let playing = playback.status.is_playing();
        let progress = playback.progress();
        let duration = playback.duration_secs.max(0.0);
        let position = format_time((duration * progress) as u32);
        let total = format_time(duration as u32);
        let title = if playback.title.is_empty() {
            "未在播放".to_owned()
        } else {
            playback.title.clone()
        };
        let artist = if playback.artist.is_empty() {
            "—".to_owned()
        } else {
            playback.artist.clone()
        };
        let status = match playback.status {
            PlaybackStatus::Playing => "正在播放",
            PlaybackStatus::Paused => "已暂停",
            PlaybackStatus::Stopped => "已停止",
        };
        let volume = playback.volume.clamp(0.0, 1.0);
        let compact = height < 104.0;
        let cover_side = (height - SPACE_S - SPACE_L * 1.5).clamp(40.0, 56.0);
        let pad_y = if compact { 2.0 } else { SPACE_M };
        let stack_gap = if compact { 2.0 } else { SPACE_XS };
        let cover_seed = self
            .model
            .tracks
            .iter()
            .position(|track| Some(&track.id) == playback.track_id.as_ref())
            .unwrap_or(0) as u32;
        let seek_bounds = Rc::clone(&self.seek_bounds);
        let volume_bounds = Rc::clone(&self.volume_bounds);

        let seek = div()
            .id("seek")
            .track_focus(&self.focus.seek)
            .role(Role::Slider)
            .aria_label("播放进度")
            .aria_value(format!("{position} / {total}"))
            .aria_numeric_value(progress as f64)
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(1.0)
            .aria_numeric_value_step(0.02)
            .debug_selector(|| "seek".into())
            .flex_1()
            .h(px(20.))
            .cursor_pointer()
            .focus_visible(|style| style.border_2().border_color(color(p.primary)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_seek_mouse_down))
            .on_key_down(cx.listener(Self::on_seek_key))
            .child(
                canvas(
                    move |bounds, _window, _cx| {
                        seek_bounds.set(Some(bounds));
                        bounds
                    },
                    move |bounds, _, window, _cx| {
                        draw_slider(window, bounds, progress, &palette);
                    },
                )
                .size_full(),
            );

        let volume_bar = div()
            .id("volume")
            .track_focus(&self.focus.volume)
            .role(Role::Slider)
            .aria_label("音量")
            .aria_value(format!("{}%", (volume * 100.0).round() as i32))
            .aria_numeric_value(volume as f64)
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(1.0)
            .aria_numeric_value_step(0.02)
            .debug_selector(|| "volume".into())
            .w(px(96.))
            .h(px(20.))
            .cursor_pointer()
            .focus_visible(|style| style.border_2().border_color(color(p.primary)))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_volume_mouse_down))
            .on_key_down(cx.listener(Self::on_volume_key))
            .child(
                canvas(
                    move |bounds, _window, _cx| {
                        volume_bounds.set(Some(bounds));
                        bounds
                    },
                    move |bounds, _, window, _cx| {
                        draw_slider(window, bounds, volume, &palette);
                    },
                )
                .size_full(),
            );

        div()
            .id("playbar")
            .debug_selector(|| "playbar".into())
            .h(px(height))
            .w_full()
            .flex_none()
            .px(px(SPACE_S))
            .child(
                div()
                    .relative()
                    .h(px(height - SPACE_S))
                    .mb(px(SPACE_S))
                    .w_full()
                    .rounded(px(RADIUS_L))
                    .when_some(resize, |el, handle| el.child(handle))
                    .bg(color(p.surface_container_low))
                    .flex()
                    .items_center()
                    .px(px(SPACE_L))
                    .py(px(pad_y))
                    .gap(px(SPACE_L))
                    .child(
                        div()
                            .w(px(side))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_M))
                            .child(
                                div()
                                    .size(px(cover_side))
                                    .flex_none()
                                    .rounded(px(RADIUS_M))
                                    .bg(theme::cover_base(p, cover_seed))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .size(px(cover_side * 0.3))
                                            .rounded_full()
                                            .bg(color(theme::cover_tint(p, cover_seed))
                                                .opacity(0.55)),
                                    ),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(div().truncate().text_size(px(TITLE_SIZE)).child(title))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(LABEL_SIZE))
                                            .text_color(color(p.on_surface_variant))
                                            .child(artist),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(CAPTION_SIZE))
                                            .text_color(if playing {
                                                color(p.primary)
                                            } else {
                                                color(p.on_surface_variant)
                                            })
                                            .child(status),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(stack_gap))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_S))
                                    .child(icon_button(
                                        "prev",
                                        "prev",
                                        Glyph::Prev,
                                        "上一首",
                                        40.0,
                                        &self.focus.prev,
                                        p,
                                        cx,
                                        |this, _window, cx| {
                                            this.emit_action(cx, UiAction::Previous)
                                        },
                                    ))
                                    .child(transport_button(
                                        "play",
                                        "play",
                                        if playing { Glyph::Pause } else { Glyph::Play },
                                        if playing { "暂停" } else { "播放" },
                                        &self.focus.play,
                                        p,
                                        cx,
                                        |this, cx| this.emit_action(cx, UiAction::TogglePlay),
                                    ))
                                    .child(icon_button(
                                        "next",
                                        "next",
                                        Glyph::Next,
                                        "下一首",
                                        40.0,
                                        &self.focus.next,
                                        p,
                                        cx,
                                        |this, _window, cx| this.emit_action(cx, UiAction::Next),
                                    ))
                                    .child(icon_button(
                                        "stop",
                                        "stop",
                                        Glyph::Stop,
                                        "停止",
                                        40.0,
                                        &self.focus.stop,
                                        p,
                                        cx,
                                        |this, _window, cx| this.emit_action(cx, UiAction::Stop),
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_S))
                                    .w_full()
                                    .child(
                                        div()
                                            .w(px(40.))
                                            .flex_none()
                                            .text_size(px(CAPTION_SIZE))
                                            .text_color(color(p.on_surface_variant))
                                            .child(position),
                                    )
                                    .child(seek)
                                    .child(
                                        div()
                                            .w(px(40.))
                                            .flex_none()
                                            .text_size(px(CAPTION_SIZE))
                                            .text_color(color(p.on_surface_variant))
                                            .child(total),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w(px(side))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(SPACE_S))
                            .child(
                                div()
                                    .text_size(px(CAPTION_SIZE))
                                    .text_color(color(p.on_surface_variant))
                                    .child(format!("{}%", (volume * 100.0).round() as i32)),
                            )
                            .child(volume_bar)
                            .child(icon(Glyph::Volume, 18.0, color(p.on_surface_variant))),
                    ),
            )
    }

    fn playing_album_key(&self) -> Option<String> {
        let id = self.model.playback.track_id.as_ref()?;
        self.model
            .tracks
            .iter()
            .find(|track| &track.id == id)
            .map(|track| track.album_key.clone())
    }

    /// 内容区可用宽度（已扣除导航/检查器、卡片内边距和滚动条）。
    fn content_width(&self) -> f32 {
        // 与根布局一致：左右卡片各 4，内边距 16，滚动条预留 6。
        let nav = if self.prefs.preset.show_nav() {
            self.nav_width() + SPACE_S + SPACE_XS
        } else {
            0.0
        };
        let inspector = if self.prefs.preset.show_inspector() {
            self.inspector_width() + SPACE_XS + SPACE_S
        } else {
            0.0
        };
        (self.window_width - nav - inspector - SPACE_XS * 2.0 - SPACE_L * 2.0 - 6.0).max(120.0)
    }
}

/// 随包字体：视图第一次创建时注册；宿主若已注册则跳过。
struct FontsInstalled;
impl gpui::Global for FontsInstalled {}

fn install_fonts(cx: &mut Context<GpuiView>) {
    if cx.has_global::<FontsInstalled>() {
        return;
    }
    const NOTO_SANS_SC: &[u8] = include_bytes!("../../../../assets/fonts/NotoSansSC-Regular.ttf");
    const SPACE_GROTESK: &[u8] = include_bytes!("../../../../assets/fonts/SpaceGrotesk-Medium.ttf");
    let fonts = vec![Cow::Borrowed(NOTO_SANS_SC), Cow::Borrowed(SPACE_GROTESK)];
    if cx.text_system().add_fonts(fonts).is_ok() {
        cx.set_global(FontsInstalled);
    }
}

impl Render for GpuiView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.took_focus {
            self.took_focus = true;
            window.focus(&self.focus.root, cx);
        }
        if self.activation_sub.is_none() {
            self.activation_sub = Some(cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.cancel_pending_drag(cx);
                    this.cancel_eq_drag(cx);
                }
            }));
        }
        self.playlists
            .restore_root_if_focus_removed(window, &self.focus.root, cx);
        if let Some(handle) = self.playlists.take_restore_focus() {
            window.focus(&handle, cx);
        }
        self.window_width = window.viewport_size().width.as_f32();
        self.rendered_tracks.set(0);
        self.rendered_albums.set(0);
        self.ensure_search_caches(cx);
        let p = self.palette();
        let mut root = div()
            .id("root")
            .role(Role::Application)
            .aria_label("foobar-rs")
            .track_focus(&self.focus.root)
            .on_key_down(cx.listener(Self::on_root_key))
            .on_mouse_move(cx.listener(Self::on_root_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_root_mouse_up))
            .debug_selector(|| "root".into())
            .size_full()
            .flex()
            .flex_col()
            .bg(color(p.surface))
            .text_color(color(p.on_surface))
            .font_family(BODY_FAMILY)
            .text_size(px(BODY_SIZE));

        if self.settings.open {
            // modal 期间不挂载背景交互树：背景不会进入键盘/AccessKit 焦点与动作。
            root = root.child(self.render_settings(window, &p, cx));
        } else if self.playlists.dialog_open() {
            // 同一模态语义：只挂载对话框，Esc/Tab/IME 由根键盘处理。
            root = root.child(self.render_auto_dialog(window, &p, cx));
        } else if self.playlists.menu_open() {
            // 右键菜单同样独占交互树：背景不挂载，Tab/AccessKit 无法逃到曲目行。
            root = root.child(self.render_track_menu(window, &p, cx));
        } else {
            root = root
                .child(self.render_app_bar(window, &p, cx))
                .when(self.prefs_save_failed, |el| {
                    el.child(self.render_prefs_error(&p, cx))
                })
                .when(self.layout.editing, |el| {
                    el.child(self.render_edit_banner(&p, cx))
                })
                .child(self.render_body(&p, cx))
                .child(self.render_playbar(&p, window, cx));
        }
        root
    }
}

// ---------------------------------------------------------------- 小部件

fn section_label(text: &'static str, p: &Palette) -> Div {
    div()
        .px(px(SPACE_M))
        .py(px(SPACE_XS))
        .text_size(px(LABEL_SIZE))
        .text_color(color(p.on_surface_variant))
        .child(text)
}

fn divider(p: &Palette) -> Div {
    div()
        .h(px(1.))
        .w_full()
        .my(px(SPACE_S))
        .bg(color(p.outline_variant))
}

fn property(key: &'static str, value: &str, p: &Palette) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(SPACE_S))
        .child(
            div()
                .w(px(64.))
                .flex_none()
                .text_size(px(LABEL_SIZE))
                .text_color(color(p.on_surface_variant))
                .child(key),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_size(px(BODY_SIZE))
                .child(value.to_owned()),
        )
}

/// 只读来源卡片：不提供连接/搜索入口，避免伪造未迁移的功能。
fn source_card(source: &SourceItem, p: &Palette) -> AnyElement {
    let debug = format!("source-{}", source.id);
    let debug_id = debug.clone();
    let status_bg = if source.ready {
        p.secondary_container
    } else {
        p.surface_container_high
    };
    div()
        .id(debug_id)
        .debug_selector(move || debug.clone())
        .role(Role::Group)
        .aria_label(SharedString::from(format!(
            "{}，{}，{}",
            source.name, source.detail, source.status
        )))
        .w_full()
        .flex()
        .items_center()
        .gap(px(SPACE_M))
        .p(px(SPACE_M))
        .rounded(px(RADIUS_M))
        .bg(color(p.surface_container))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(BODY_SIZE))
                        .child(source.name.clone()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(CAPTION_SIZE))
                        .text_color(color(p.on_surface_variant))
                        .child(source.detail.clone()),
                ),
        )
        .child(
            div()
                .flex_none()
                .px(px(SPACE_S))
                .py(px(2.))
                .rounded_full()
                .bg(color(status_bg))
                .text_size(px(CAPTION_SIZE))
                .text_color(color(p.on_surface_variant))
                .child(source.status.clone()),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn nav_row(
    id: impl Into<ElementId>,
    debug: &'static str,
    glyph: Glyph,
    label: impl Into<SharedString>,
    badge: String,
    selected: bool,
    focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    let label = label.into();
    let fg = if selected {
        p.on_secondary_container
    } else {
        p.on_surface
    };
    div()
        .id(id)
        .debug_selector(move || debug.to_owned())
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(SharedString::from(format!("{label}，{badge}")))
        .aria_selected(selected)
        .h(px(NAV_ROW))
        .w_full()
        .flex()
        .items_center()
        .gap(px(SPACE_M))
        .px(px(SPACE_M))
        .rounded_full()
        .cursor_pointer()
        .text_color(color(fg))
        .when(selected, |el| el.bg(color(p.secondary_container)))
        .when(!selected, |el| {
            el.hover(|style| style.bg(color(p.surface_container_high)))
        })
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .child(icon(
            glyph,
            18.0,
            if selected {
                color(fg)
            } else {
                color(p.on_surface_variant)
            },
        ))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(
            div()
                .text_size(px(LABEL_SIZE))
                .text_color(color(p.on_surface_variant))
                .child(badge),
        )
}

#[allow(clippy::too_many_arguments)]
fn view_pill(
    id: impl Into<ElementId>,
    debug: &'static str,
    label: &'static str,
    selected: bool,
    focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || debug.to_owned())
        .track_focus(focus)
        .role(Role::RadioButton)
        .aria_label(label)
        .aria_selected(selected)
        .h(px(30.))
        .px(px(SPACE_L))
        .flex()
        .items_center()
        .rounded_full()
        .cursor_pointer()
        .text_size(px(BODY_SIZE))
        .when(selected, |el| {
            el.bg(color(p.secondary_container))
                .text_color(color(p.on_secondary_container))
        })
        .when(!selected, |el| {
            el.border_1()
                .border_color(color(p.outline_variant))
                .text_color(color(p.on_surface_variant))
                .hover(|style| style.bg(color(p.surface_container_high)))
        })
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .child(label)
}

#[allow(clippy::too_many_arguments)]
fn chip(
    id: impl Into<ElementId>,
    debug: &'static str,
    label: &'static str,
    selected: bool,
    focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || debug.to_owned())
        .track_focus(focus)
        .role(Role::RadioButton)
        .aria_label(label)
        .aria_selected(selected)
        .h(px(28.))
        .px(px(SPACE_M))
        .flex()
        .items_center()
        .rounded_full()
        .cursor_pointer()
        .text_size(px(LABEL_SIZE))
        .when(selected, |el| {
            el.bg(color(p.secondary_container))
                .text_color(color(p.on_secondary_container))
        })
        .when(!selected, |el| {
            el.border_1()
                .border_color(color(p.outline_variant))
                .text_color(color(p.on_surface_variant))
                .hover(|style| style.bg(color(p.surface_container_high)))
        })
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .child(label)
}

#[allow(clippy::too_many_arguments)]
fn icon_button(
    id: impl Into<ElementId>,
    debug: &'static str,
    glyph: Glyph,
    label: &'static str,
    size: f32,
    focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Window, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || debug.to_owned())
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(label)
        .size(px(size))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .hover(|style| style.bg(color(p.surface_container_high)))
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(icon(glyph, size * 0.45, color(p.on_surface_variant)))
}

#[allow(clippy::too_many_arguments)]
fn transport_button(
    id: impl Into<ElementId>,
    debug: &'static str,
    glyph: Glyph,
    label: &'static str,
    focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(label)
        .debug_selector(move || debug.to_owned())
        .size(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(color(p.primary))
        .text_color(color(p.on_primary))
        .cursor_pointer()
        .hover(|style| style.bg(color(p.primary).opacity(0.88)))
        .focus_visible(|style| style.border_2().border_color(color(p.on_primary)))
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .child(icon(glyph, 20.0, color(p.on_primary)))
}

#[allow(clippy::too_many_arguments)]
fn text_button(
    id: impl Into<ElementId>,
    debug: &'static str,
    label: SharedString,
    aria_label: SharedString,
    focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || debug.to_owned())
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(aria_label)
        .h(px(34.))
        .px(px(SPACE_M))
        .flex()
        .items_center()
        .rounded_full()
        .bg(color(p.surface_container))
        .text_color(color(p.on_surface))
        .text_size(px(LABEL_SIZE))
        .cursor_pointer()
        .hover(|style| style.bg(color(p.surface_container_high)))
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .child(label)
}

#[allow(clippy::too_many_arguments)]
fn action_button(
    id: impl Into<ElementId>,
    debug: &'static str,
    label: &'static str,
    enabled: bool,
    focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(label)
        .debug_selector(move || debug.to_owned())
        .h(px(36.))
        .px(px(SPACE_XL))
        .flex()
        .items_center()
        .rounded_full()
        .when(enabled, |el| {
            el.bg(color(p.primary))
                .text_color(color(p.on_primary))
                .cursor_pointer()
                .hover(|style| style.bg(color(p.primary).opacity(0.88)))
        })
        .when(!enabled, |el| {
            el.bg(color(p.surface_container))
                .text_color(color(p.on_surface_variant).opacity(0.6))
        })
        .focus_visible(|style| style.border_2().border_color(color(p.on_primary)))
        .on_click(cx.listener(move |this, _, _, cx| {
            if enabled {
                on_click(this, cx);
            }
        }))
        .child(label)
}

// ---------------------------------------------------------------- 绘制

fn draw_slider(window: &mut Window, bounds: Bounds<Pixels>, fraction: f32, p: &Palette) {
    let height = bounds.size.height.as_f32();
    let width = bounds.size.width.as_f32();
    let track_h = 4.0;
    let y = bounds.origin.y.as_f32() + (height - track_h) * 0.5;
    let track = Bounds::new(
        gpui::point(bounds.origin.x, px(y)),
        gpui::size(px(width), px(track_h)),
    );
    window.paint_quad(gpui::fill(track, color(p.surface_container_highest)).corner_radii(px(2.)));
    let filled = (width * fraction.clamp(0.0, 1.0)).max(0.0);
    if filled > 0.0 {
        let fill = Bounds::new(
            gpui::point(bounds.origin.x, px(y)),
            gpui::size(px(filled), px(track_h)),
        );
        window.paint_quad(gpui::fill(fill, color(p.primary)).corner_radii(px(2.)));
    }
    let knob_x = bounds.origin.x.as_f32() + filled;
    let knob = Bounds::new(
        gpui::point(
            px(knob_x - 5.5),
            px(bounds.origin.y.as_f32() + height * 0.5 - 5.5),
        ),
        gpui::size(px(11.), px(11.)),
    );
    window.paint_quad(gpui::fill(knob, color(p.primary)).corner_radii(px(RADIUS_FULL)));
}

fn rating_stars(rating: u8) -> String {
    let filled = rating.min(5) as usize;
    let mut text = String::with_capacity(5 * 3);
    for _ in 0..filled {
        text.push('★');
    }
    for _ in filled..5 {
        text.push('☆');
    }
    text
}

/// 用持久化的 `KeyCombo` 匹配 GPUI 按键；macOS 上 Command 与旧逻辑一样视作 Ctrl。
fn combo_matches(combo: KeyCombo, keystroke: &Keystroke) -> bool {
    let ctrl =
        keystroke.modifiers.control || (cfg!(target_os = "macos") && keystroke.modifiers.platform);
    ctrl == combo.ctrl
        && keystroke.modifiers.shift == combo.shift
        && keystroke.modifiers.alt == combo.alt
        && key_name_matches(combo, &keystroke.key)
}

fn key_name_matches(combo: KeyCombo, key: &str) -> bool {
    // Linux 上部分布局会移除数字/符号的 Shift，只留下已转换的 key/key_char；
    // 这里不猜测 Shift+数字/符号 的符号映射，自定义这类绑定可能无法命中。
    // 普通字母/功能键仍按名称 + 修饰键精确匹配。
    let name = combo.key.name();
    name.eq_ignore_ascii_case(key)
        || matches!(
            (name, key),
            ("Comma", ",")
                | ("Period", ".")
                | ("Slash", "/")
                | ("Minus", "-")
                | ("Equals", "=")
                | ("Semicolon", ";")
                | ("Backtick", "`")
                | ("Quote", "'")
                | ("OpenBracket", "[")
                | ("CloseBracket", "]")
                | ("Backslash", "\\")
        )
}

/// 只有无修饰的 Space/Enter 才是按钮的键盘激活键；带修饰的自定义绑定仍归全局。
fn is_plain_activation_key(combo: KeyCombo) -> bool {
    matches!(combo.key.name(), "Space" | "Enter") && !combo.ctrl && !combo.shift && !combo.alt
}

fn grouped(value: usize) -> String {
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
