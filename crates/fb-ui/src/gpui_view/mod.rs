//! GPUI 工作区：媒体库、播放列表、来源、设置与播放栏。
//!
//! 只读 [`UiModel`]，用户操作以 [`ViewAction`] 发回宿主；偏好改动以
//! [`PreferencesChanged`] 在提交时发出。视图自己保存搜索/筛选/选中这类瞬时状态，
//! 不碰音频、媒体库、网络或磁盘。
//!

mod browse;
mod covers;
mod glyphs;
mod layout_edit;
mod now_playing;
mod playlists;
mod plugins;
mod radio;
mod remote;
mod settings;
mod settings_audio;
mod settings_columns;
mod settings_services;
mod settings_shortcuts;
mod tags;
mod text_input;
pub(crate) mod theme;

use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Div, ElementId, Entity, EventEmitter, FocusHandle, IntoElement,
    KeyDownEvent, Keystroke, MouseButton, MouseDownEvent, Pixels, Render, Role, ScrollStrategy,
    SharedString, Subscription, UniformListScrollHandle, Window, canvas, div, px, uniform_list,
};

use crate::columns::{ColumnField, layout_columns};
use crate::model::{PlaybackStatus, RepeatView, SourceItem, UiAction, UiModel};
use crate::prefs::{LayoutPreset, UiPreferences};
use crate::shortcuts::{Command, KeyCombo};
use crate::{format_time, grouped};

use self::browse::BrowseState;
use self::covers::CoverCache;
use self::glyphs::{Glyph, icon};
use self::layout_edit::{LayoutEditState, ResizeEdge};
use self::now_playing::NowPlayingState;
pub use self::now_playing::ScopeReader;
use self::playlists::PlaylistsState;
use self::plugins::PluginsState;
use self::radio::RadioState;
use self::remote::RemoteState;
use self::settings::SettingsState;
use self::tags::TagsState;
use self::text_input::{TextChanged, TextInput};
use self::theme::{
    BODY_SIZE, CAPTION_SIZE, DISPLAY_SIZE, HEADLINE_SIZE, LABEL_SIZE, NAV_ROW, Palette,
    RADIUS_FULL, RADIUS_L, RADIUS_M, SPACE_L, SPACE_M, SPACE_S, SPACE_XL, SPACE_XS, TITLE_SIZE,
    TOP_BAR, TRACK_ROW, color, ui_font,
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
    Folders,
    Playlists,
    Sources,
    NowPlaying,
}

impl ViewKind {
    const ALL: [Self; 6] = [
        Self::Albums,
        Self::Tracks,
        Self::Folders,
        Self::Playlists,
        Self::Sources,
        Self::NowPlaying,
    ];
    /// 标题胶囊放不下全部；“正在播放”从侧栏或播放栏封面进入。
    const PILLS: usize = 5;

    /// 导航行与标题胶囊的测试 selector。
    fn selectors(self) -> (&'static str, &'static str) {
        match self {
            Self::Albums => ("nav-albums", "view-pill-0"),
            Self::Tracks => ("nav-tracks", "view-pill-1"),
            Self::Folders => ("nav-folders", "view-pill-4"),
            Self::Playlists => ("nav-playlists", "view-pill-2"),
            Self::Sources => ("nav-sources", "view-pill-3"),
            Self::NowPlaying => ("nav-now-playing", ""),
        }
    }

    fn nav_label(self) -> &'static str {
        match self {
            Self::Albums => "媒体库",
            Self::Tracks => "本地",
            Self::Folders => "文件夹",
            Self::Playlists => "播放列表",
            Self::Sources => "远程源",
            Self::NowPlaying => "正在播放",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Albums => "媒体库",
            Self::Tracks => "本地曲目",
            Self::Folders => "文件夹",
            Self::Playlists => "播放列表",
            Self::Sources => "来源",
            Self::NowPlaying => "正在播放",
        }
    }

    fn glyph(self) -> Glyph {
        match self {
            Self::Albums => Glyph::Library,
            Self::Tracks => Glyph::Local,
            Self::Folders => Glyph::Folder,
            Self::Playlists => Glyph::Playlist,
            Self::Sources => Glyph::Remote,
            Self::NowPlaying => Glyph::Play,
        }
    }

    /// 内容区标题胶囊上的短名。
    fn title_short(self) -> &'static str {
        match self {
            Self::Albums => "专辑",
            Self::Tracks => "曲目",
            Self::Folders => "文件夹",
            Self::Playlists => "播放列表",
            Self::Sources => "来源",
            Self::NowPlaying => "正在播放",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FormatFilter {
    All,
    Lossless,
    Lossy,
}

const LOSSLESS: [&str; 6] = ["flac", "wav", "alac", "wavpack", "ape", "aiff"];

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
            Self::Lossless => LOSSLESS
                .iter()
                .any(|name| format.eq_ignore_ascii_case(name)),
            // M4A 里可能是 AAC 也可能是 ALAC，扫描时不区分，按常见情况归为有损。
            Self::Lossy => !Self::Lossless.matches(format),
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
    nav: [FocusHandle; 6],
    pills: [FocusHandle; 5],
    filters: [FocusHandle; 3],
    prev: FocusHandle,
    play: FocusHandle,
    next: FocusHandle,
    stop: FocusHandle,
    shuffle: FocusHandle,
    repeat: FocusHandle,
    edit_tags: FocusHandle,
    convert: FocusHandle,
    now_playing: FocusHandle,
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
            shuffle: handle(),
            repeat: handle(),
            edit_tags: handle(),
            convert: handle(),
            now_playing: handle(),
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
    /// 以下两项只在文件夹视图里有内容。
    folders: Vec<browse::FolderEntry>,
    /// 当前文件夹及其下级目录里通过筛选的曲目。
    in_folder: Vec<usize>,
    view: Option<ViewKind>,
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
    now_playing: NowPlayingState,
    playlists: PlaylistsState,
    browse: BrowseState,
    radio: RadioState,
    remote: RemoteState,
    plugins: PluginsState,
    tags: TagsState,
    track_scroll: UniformListScrollHandle,
    album_scroll: UniformListScrollHandle,
    /// 上一帧专辑网格的列数，方向键上下移动用。
    album_cols: usize,
    covers: CoverCache,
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
        let palette = Palette::of(prefs.is_dark(), prefs.high_contrast);
        let search_input = cx.new(|cx| TextInput::new("搜索曲目、专辑、艺术家", palette, cx));
        let search_sub = cx.subscribe(&search_input, |_, _, _: &TextChanged, cx| cx.notify());
        let list_revision = list_revision(&model);
        let settings = SettingsState::new(palette, cx);
        let playlists = PlaylistsState::new(palette, cx);
        let browse = BrowseState::new(cx);
        let radio = RadioState::new(palette, cx);
        let remote = RemoteState::new(palette, &model.remote, cx);
        let tags = TagsState::new(palette, cx);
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
            now_playing: NowPlayingState::new(),
            playlists,
            browse,
            radio,
            remote,
            plugins: PluginsState::default(),
            tags,
            track_scroll: UniformListScrollHandle::new(),
            album_scroll: UniformListScrollHandle::new(),
            album_cols: 1,
            covers: CoverCache::new(),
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
            self.browse.retain(&self.model);
        }
        let keep_covers: std::collections::HashSet<&str> = self
            .model
            .albums
            .iter()
            .filter_map(|album| album.cover_key.as_deref())
            .chain(
                self.model
                    .remote
                    .albums
                    .iter()
                    .filter_map(|album| album.cover_art.as_deref()),
            )
            .filter(|key| self.model.covers.contains_key(*key))
            .collect();
        self.covers.retain(&keep_covers);
        self.playlists.sync(&self.model, &self.focus.root);
        self.remote.sync(&self.model.remote, cx);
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

    /// 最近一帧要显示的封面 key；宿主据此准备 [`UiModel::covers`]。
    pub fn visible_covers(&self) -> Vec<String> {
        self.covers.visible()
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

    /// 测试用：已准备的封面 hash；用于验证 hash 复用与换/删后的释放。
    #[doc(hidden)]
    pub fn prepared_cover_keys_for_test(&self) -> Vec<String> {
        self.covers.keys_for_test()
    }

    fn palette(&self) -> Palette {
        Palette::of(self.prefs.is_dark(), self.prefs.high_contrast)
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
        self.apply_palette(cx);
        self.commit_prefs(cx);
    }

    pub(crate) fn toggle_high_contrast(&mut self, cx: &mut Context<Self>) {
        self.prefs.high_contrast = !self.prefs.high_contrast;
        self.apply_palette(cx);
        self.commit_prefs(cx);
    }

    /// 输入框实体自己缓存配色；模态里的输入框在打开时另行同步。
    fn apply_palette(&mut self, cx: &mut Context<Self>) {
        let palette = self.palette();
        self.search_input
            .update(cx, |input, cx| input.set_palette(palette, cx));
        self.radio.set_palette(palette, cx);
        self.remote.set_palette(palette, cx);
        self.plugins.set_palette(palette, cx);
        self.settings.set_palette(palette, cx);
    }

    /// 查询/筛选/模型版本变化时重建可见下标；播放帧不触发。
    fn ensure_search_caches(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).text().trim().to_lowercase();
        let filter = self.filter;
        if !self.search_caches.dirty
            && self.search_caches.query == query
            && self.search_caches.filter == Some(filter)
            && self.search_caches.view == Some(self.view)
        {
            return;
        }

        // 专辑只匹配自身标题/艺术家。
        let albums = self
            .model
            .albums
            .iter()
            .enumerate()
            .filter(|(_, album)| filter.matches(&album.format))
            .filter(|(_, album)| crate::matches_query(&query, &[&album.title, &album.artist]))
            .map(|(index, _)| index)
            .collect();
        let mut tracks: Vec<usize> = self
            .model
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| filter.matches(&track.format))
            .filter(|(_, track)| {
                crate::matches_query(&query, &[&track.title, &track.artist, &track.album])
            })
            .map(|(index, _)| index)
            .collect();

        if let Some(sort) = &self.prefs.columns.sort {
            browse::sort_tracks(&mut tracks, &self.model.tracks, sort);
        }
        let mut folders = Vec::new();
        let mut in_folder = Vec::new();
        if self.view == ViewKind::Folders {
            in_folder = tracks.clone();
            if let Some(folder) = self.browse.folder.as_deref() {
                in_folder.retain(|&index| browse::is_inside(&self.model.tracks[index], folder));
            }
            if query.is_empty() {
                (folders, tracks) =
                    browse::folder_contents(&self.model, self.browse.folder.as_deref(), &in_folder);
            } else {
                // 搜索时直接列出下级目录里的全部匹配。
                tracks.clone_from(&in_folder);
            }
        }

        self.search_caches.folders = folders;
        self.search_caches.in_folder = in_folder;
        self.search_caches.view = Some(self.view);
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
            || f.shuffle.is_focused(window)
            || f.repeat.is_focused(window)
            || f.edit_tags.is_focused(window)
            || f.convert.is_focused(window)
            || f.now_playing.is_focused(window)
            || f.nav.iter().any(|handle| handle.is_focused(window))
            || f.pills.iter().any(|handle| handle.is_focused(window))
            || f.filters.iter().any(|handle| handle.is_focused(window))
            || self.browse.button_focused(window)
            || self.radio.button_focused(window)
            || self.remote.button_focused(window)
            || self.plugins.button_focused(window)
            || self.playlists.row_focused(window)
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
        if self.tags.open() {
            if self.tags.composing(window, cx) {
                return;
            }
            if event.keystroke.key == "tab" {
                self.tag_focus_cycle(window, cx, event.keystroke.modifiers.shift);
            } else if event.keystroke.key == "escape" && !window.default_prevented() {
                self.close_tag_edit(cx);
            }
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
        let remote_focused = self.remote.input_focused(window, cx);
        let input_focused = search_focused
            || radio_focused
            || remote_focused
            || self.plugins.input_focused(window, cx);
        let composing = search_composing
            || self.radio.composing(window, cx)
            || self.remote.composing(window, cx)
            || self.plugins.composing(window, cx);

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
        if self.selection_key(event, window, cx) {
            return;
        }
        self.handle_shortcuts(event, window, cx);
    }

    /// 全局快捷键；输入框持有焦点或模态打开时不会走到这里。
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
                    .child(div().text_size(px(HEADLINE_SIZE)).child("foobar-rs")),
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

    fn render_body(
        &mut self,
        window: &mut Window,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let preset = self.prefs.preset;
        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .when(preset.show_nav(), |el| el.child(self.render_nav(p, cx)))
            .child(self.render_content(window, p, cx))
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
        let mut rows = Vec::with_capacity(ViewKind::ALL.len());
        for (index, view) in ViewKind::ALL.into_iter().enumerate() {
            let selected = self.view == view;
            let target = view;
            rows.push(nav_row(
                ("nav-view", index),
                view.selectors().0,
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
            ViewKind::Folders => grouped(self.model.library_roots.len()),
            ViewKind::Playlists => grouped(self.model.playlists.len()),
            ViewKind::Sources => grouped(self.model.sources.len()),
            ViewKind::NowPlaying => String::new(),
        }
    }

    fn render_content(
        &mut self,
        window: &mut Window,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let view = self.view;
        let body = match view {
            ViewKind::Albums | ViewKind::Tracks | ViewKind::Folders => {
                self.render_list_area(view, p, cx)
            }
            ViewKind::Playlists => self.render_playlists_view(p, cx),
            ViewKind::Sources => self.render_sources_view(p, cx),
            ViewKind::NowPlaying => self.render_now_playing(window, p, cx),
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
            ViewKind::Folders => format!("{} 个音乐目录", grouped(self.model.library_roots.len())),
            ViewKind::Playlists => format!("{} 个播放列表", grouped(self.model.playlists.len())),
            ViewKind::Sources => format!("{} 个来源", grouped(self.model.sources.len())),
            ViewKind::NowPlaying => "频谱与歌词".to_owned(),
        };
        let pills: Vec<_> = ViewKind::ALL
            .into_iter()
            .take(ViewKind::PILLS)
            .enumerate()
            .map(|(index, target)| {
                view_pill(
                    ("view-pill", index),
                    target.selectors().1,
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
                    .child(div().text_size(px(DISPLAY_SIZE)).child(view.title()))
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

    /// 来源页：电台、Navidrome、插件，最后是来源状态卡片。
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
            .child(self.render_remote_section(&p, cx))
            .child(divider(&p))
            .child(self.render_plugins_section(&p, cx))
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
            ViewKind::Tracks | ViewKind::Folders => self.model.tracks.is_empty(),
            _ => true,
        };
        if empty {
            return self.empty_library(p, cx).into_any_element();
        }

        let mut area = div().flex_1().min_h_0().flex().flex_col();
        area = area.child(self.render_filter_row(p, cx));
        if view == ViewKind::Folders {
            area = area.child(self.render_folder_bar(p, cx));
        }
        let matches = match view {
            ViewKind::Albums => self.search_caches.albums.len(),
            ViewKind::Tracks | ViewKind::Folders => {
                self.search_caches.folders.len() + self.search_caches.tracks.len()
            }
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
            ViewKind::Tracks | ViewKind::Folders => {
                area.child(self.render_track_list(p, cx)).into_any_element()
            }
            _ => area.into_any_element(),
        }
    }

    fn render_filter_row(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let summary = match self.view {
            ViewKind::Albums => format!("{} 张专辑匹配", self.search_caches.albums.len()),
            _ if !self.browse.selected.is_empty() => {
                format!("已选 {} 首，右键批量操作", self.browse.selected.len())
            }
            ViewKind::Folders => format!("{} 首匹配", self.search_caches.in_folder.len()),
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
        let cols = crate::grid_columns(available, 168.0, SPACE_M);
        let card_w = ((available - SPACE_M * (cols as f32 - 1.0)) / cols as f32).max(1.0);
        let card_h = card_w + 58.0;
        let rows = count.div_ceil(cols);
        self.album_cols = cols;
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
            .child(grid.size_full().track_scroll(&self.album_scroll))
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
            el = el.child(self.album_card(
                position,
                index,
                card_w,
                current_album,
                status_playing,
                p,
                cx,
            ));
        }
        el
    }

    #[allow(clippy::too_many_arguments)]
    fn album_card(
        &mut self,
        position: usize,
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
        let subtitle = album_subtitle(album);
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
        let cover_key = album.cover_key.clone();
        let card_focus = self.playlists.album_focus_for(&album.key.clone(), cx);

        div()
            .id(("album", index))
            .track_focus(&card_focus)
            .focus_visible(|style| style.border_2().border_color(color(p.primary)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                this.on_album_key(position, event, window, cx);
            }))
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
                    .overflow_hidden()
                    .bg(theme::cover_base(&p, cover_seed))
                    .child(self.covers.element(
                        &self.model.covers,
                        cover_key.as_deref(),
                        cover_seed,
                        cover_side,
                        &p,
                    ))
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
        let folders = self.search_caches.folders.len();
        let count = folders + self.search_caches.tracks.len();
        let scroll = if self.view == ViewKind::Folders {
            self.browse.folder_scroll.clone()
        } else {
            self.track_scroll.clone()
        };
        let available = (self.content_width() - SPACE_L).max(0.0);
        let columns = layout_columns(
            &self.prefs.columns.columns_for("albums"),
            self.prefs.columns.show_custom,
            available,
        );
        let header = self.track_header(&columns, &p, Some(cx));
        let rendered = Rc::clone(&self.rendered_tracks);
        let columns_for_rows = columns.clone();

        let list = uniform_list(
            "track-list",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let mut out = Vec::with_capacity(range.len());
                for position in range {
                    out.push(if position < this.search_caches.folders.len() {
                        this.folder_row(position, p, cx)
                    } else {
                        this.track_row(position, &columns_for_rows, p, cx, &rendered)
                    });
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
            .child(list.flex_1().min_h_0().track_scroll(&scroll))
    }

    fn track_header(
        &self,
        columns: &[crate::columns::PlacedColumn],
        p: &Palette,
        // 有值时列头可点击排序；远程专辑保持服务器给的顺序。
        mut sortable: Option<&mut Context<Self>>,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .gap(px(SPACE_M))
            .h(px(28.))
            .px(px(SPACE_S))
            .text_size(px(CAPTION_SIZE))
            .text_color(color(p.on_surface_variant))
            .children(
                columns
                    .iter()
                    .map(|column| self.header_cell(column, p, sortable.as_deref_mut()))
                    .collect::<Vec<_>>(),
            )
    }

    fn track_row(
        &mut self,
        position: usize,
        columns: &[crate::columns::PlacedColumn],
        p: Palette,
        cx: &mut Context<Self>,
        rendered: &Rc<Cell<usize>>,
    ) -> AnyElement {
        let index = self.search_caches.tracks[position - self.search_caches.folders.len()];
        let Some(track) = self.model.tracks.get(index) else {
            return div().into_any_element();
        };
        rendered.set(rendered.get() + 1);

        let playing = self.model.playback.track_id.as_deref() == Some(track.id.as_str());
        let selected = self.browse.selected.contains(&track.id);
        let title = track.title.clone();
        let artist = track.artist.clone();
        let album = track.album.clone();
        let format = track.format.clone();
        let no = track.no;
        let rating = track.rating;
        let duration = format_time(track.duration_secs);
        let description =
            format!("{title} — {artist}，{album}，{duration}；右键可添加到播放列表或编辑标签");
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
            .aria_selected(playing || selected)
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
            .when(selected, |el| el.bg(color(p.surface_container_highest)))
            .when(!playing && !selected, |el| {
                el.hover(|style| style.bg(color(p.surface_container_high)))
            })
            .on_click(cx.listener({
                let track_id = track_id.clone();
                move |this, event: &gpui::ClickEvent, _, cx| {
                    this.click_track(&track_id, event.modifiers(), cx);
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
                    if this.move_track_focus(position, event, window, cx) {
                        return;
                    }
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
            (Some(path), 1) => format!("扫描 {path}；更多目录与排除规则在设置里。"),
            (Some(path), count) => {
                format!("共 {count} 个目录，从 {path} 开始。")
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

        let edit_target = self.playing_track().map(|track| track.id.clone());
        let convert_target = album.map(|album| album.key.clone());
        let up_next = &self.model.playback.up_next;

        let mut body = div().flex().flex_col().gap(px(SPACE_S));
        if let Some(album) = album {
            let cover_side = (width - SPACE_L * 2.0 - SPACE_S).clamp(1.0, 224.0);
            let index = self
                .model
                .albums
                .iter()
                .position(|candidate| candidate.key == album.key)
                .unwrap_or(0) as u32;
            let cover_key = album.cover_key.clone();
            body = body
                .child(
                    div().w_full().flex().justify_center().child(
                        div()
                            .relative()
                            .size(px(cover_side))
                            .rounded(px(RADIUS_M))
                            .overflow_hidden()
                            .bg(theme::cover_base(p, index))
                            .child(self.covers.element(
                                &self.model.covers,
                                cover_key.as_deref(),
                                index,
                                cover_side,
                                p,
                            )),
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
                        .child(album_subtitle(album)),
                )
                .child(divider(p))
                .child(section_label("属性", p))
                .child(property("专辑", &album.title, p))
                .child(property("艺术家", &album.artist, p))
                .child(property(
                    "年份",
                    &known_year(album).unwrap_or_else(|| "—".to_owned()),
                    p,
                ))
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
        let button =
            |id,
             label,
             target: Option<String>,
             focus,
             action: fn(&mut Self, &str, &mut Window, &mut Context<Self>)| {
                playlists::action_button(
                    id,
                    label,
                    target.is_some(),
                    focus,
                    p,
                    cx,
                    move |this, window, cx| {
                        if let Some(target) = &target {
                            action(this, target, window, cx);
                        }
                    },
                )
            };
        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(SPACE_S))
                .child(button(
                    "convert-album",
                    "转换专辑…",
                    convert_target,
                    &self.focus.convert,
                    |this, key, _, cx| this.emit_action(cx, UiAction::ConvertAlbum(key.to_owned())),
                ))
                .child(button(
                    "edit-tags",
                    "编辑当前曲目标签",
                    edit_target,
                    &self.focus.edit_tags,
                    |this, id, window, cx| this.open_tag_edit(&[id.to_owned()], window, cx),
                )),
        );
        if !up_next.is_empty() {
            body = body
                .child(divider(p))
                .child(section_label("接下来播放", p))
                .children(up_next.iter().enumerate().map(|(index, item)| {
                    div()
                        .debug_selector(move || format!("up-next-{index}"))
                        .child(div().truncate().child(item.title.clone()))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(CAPTION_SIZE))
                                .text_color(color(p.on_surface_variant))
                                .child(item.artist.clone()),
                        )
                }));
        }
        if let Some(status) = self
            .model
            .status
            .as_deref()
            .filter(|text| !text.trim().is_empty())
        {
            body = body.child(
                div()
                    .id("inspector-status")
                    // 读屏的 live region：操作结果变化时主动播报。
                    .role(Role::Status)
                    .aria_label(SharedString::from(status.to_owned()))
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
        let shuffle = playback.shuffle;
        let (repeat_glyph, repeat_label) = match playback.repeat {
            RepeatView::Off => (Glyph::Repeat, "循环：关"),
            RepeatView::All => (Glyph::Repeat, "循环：全部"),
            RepeatView::One => (Glyph::RepeatOne, "循环：单曲"),
        };
        let repeating = playback.repeat != RepeatView::Off;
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
        // 经 曲目→专辑 取真实封面。
        let cover_key = playback
            .track_id
            .as_ref()
            .and_then(|id| self.model.tracks.iter().find(|track| &track.id == id))
            .and_then(|track| {
                self.model
                    .albums
                    .iter()
                    .find(|album| album.key == track.album_key)
            })
            .and_then(|album| album.cover_key.clone());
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
                                    .id("playbar-cover")
                                    .debug_selector(|| "playbar-cover".into())
                                    .track_focus(&self.focus.now_playing)
                                    .role(Role::Button)
                                    .aria_label("频谱与歌词")
                                    .cursor_pointer()
                                    .focus_visible(|style| {
                                        style.border_2().border_color(color(palette.primary))
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        // 再点一次回到曲目列表；没有侧栏的布局也能离开。
                                        let target = if this.view == ViewKind::NowPlaying {
                                            ViewKind::Tracks
                                        } else {
                                            ViewKind::NowPlaying
                                        };
                                        this.set_view(target, cx);
                                    }))
                                    .relative()
                                    .size(px(cover_side))
                                    .flex_none()
                                    .rounded(px(RADIUS_M))
                                    .overflow_hidden()
                                    .bg(theme::cover_base(p, cover_seed))
                                    .child(self.covers.element(
                                        &self.model.covers,
                                        cover_key.as_deref(),
                                        cover_seed,
                                        cover_side,
                                        p,
                                    )),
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
                                    .child(mode_button(
                                        "shuffle",
                                        Glyph::Shuffle,
                                        if shuffle {
                                            "随机播放：开"
                                        } else {
                                            "随机播放：关"
                                        },
                                        shuffle,
                                        &self.focus.shuffle,
                                        p,
                                        cx,
                                        UiAction::ToggleShuffle,
                                    ))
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
                                    ))
                                    .child(mode_button(
                                        "repeat",
                                        repeat_glyph,
                                        repeat_label,
                                        repeating,
                                        &self.focus.repeat,
                                        p,
                                        cx,
                                        UiAction::CycleRepeat,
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
    const NOTO_SANS: &[u8] = include_bytes!("../../../../assets/fonts/NotoSans-Regular.ttf");
    const NOTO_SANS_CJK_SC: &[u8] =
        include_bytes!("../../../../assets/fonts/NotoSansCJKsc-Regular.otf");
    let fonts = vec![Cow::Borrowed(NOTO_SANS), Cow::Borrowed(NOTO_SANS_CJK_SC)];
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
        self.covers.begin_frame(window, cx);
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
            .font(ui_font())
            .text_size(px(BODY_SIZE));

        if self.settings.open {
            // modal 期间不挂载背景交互树：背景不会进入键盘/AccessKit 焦点与动作。
            root = root.child(self.render_settings(window, &p, cx));
        } else if self.tags.open() {
            root = root.child(self.render_tag_dialog(window, &p, cx));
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
                .child(self.render_body(window, &p, cx))
                .child(self.render_playbar(&p, window, cx));
        }
        root
    }
}

// ---------------------------------------------------------------- 键盘导航

/// 一次可视翻页大约跨过的行数；列表高度随窗口变化，取固定值即可。
const PAGE_ROWS: usize = 10;

/// 方向键对应的目标下标；不是导航键返回 `None`。
fn navigation_target(key: &str, position: usize, count: usize, columns: usize) -> Option<usize> {
    let last = count.checked_sub(1)?;
    Some(match key {
        "up" => position.checked_sub(columns).unwrap_or(position),
        "down" if position + columns <= last => position + columns,
        "down" => position,
        "left" if columns > 1 => position.saturating_sub(1),
        "right" if columns > 1 => (position + 1).min(last),
        "home" => 0,
        "end" => last,
        "pageup" => position.saturating_sub(PAGE_ROWS * columns),
        "pagedown" => (position + PAGE_ROWS * columns).min(last),
        _ => return None,
    })
}

/// 模态内 Tab 循环；焦点不在列表里时从头（或尾）开始。
pub(crate) fn cycle_focus(
    order: &[FocusHandle],
    window: &mut Window,
    cx: &mut Context<GpuiView>,
    backward: bool,
) {
    let current = window
        .focused(cx)
        .and_then(|handle| order.iter().position(|item| *item == handle));
    let len = order.len();
    let next = match (current, backward) {
        (Some(index), true) => (index + len - 1) % len,
        (Some(index), false) => (index + 1) % len,
        (None, true) => len - 1,
        (None, false) => 0,
    };
    window.focus(&order[next], cx);
    cx.notify();
}

impl GpuiView {
    /// 曲目行的上下/Home/End/翻页；处理了就返回 true。
    fn move_track_focus(
        &mut self,
        position: usize,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if event.keystroke.modifiers.modified() {
            return false;
        }
        let folders = self.search_caches.folders.len();
        let count = folders + self.search_caches.tracks.len();
        let Some(target) = navigation_target(&event.keystroke.key, position, count, 1) else {
            return false;
        };
        let id = match self.search_caches.folders.get(target) {
            Some(folder) => format!("{}{}", browse::FOLDER_FOCUS, folder.path),
            None => {
                let index = self.search_caches.tracks[target - folders];
                let Some(track) = self.model.tracks.get(index) else {
                    return false;
                };
                track.id.clone()
            }
        };
        let handle = self.playlists.track_focus_for(&id, cx);
        let scroll = if self.view == ViewKind::Folders {
            &self.browse.folder_scroll
        } else {
            &self.track_scroll
        };
        scroll.scroll_to_item(target, ScrollStrategy::Nearest);
        window.focus(&handle, cx);
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
        true
    }

    fn on_album_key(
        &mut self,
        position: usize,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() {
            return;
        }
        let (count, cols) = (self.search_caches.albums.len(), self.album_cols);
        let Some(target) = navigation_target(&event.keystroke.key, position, count, cols) else {
            return;
        };
        let index = self.search_caches.albums[target];
        let Some(key) = self.model.albums.get(index).map(|album| album.key.clone()) else {
            return;
        };
        let handle = self.playlists.album_focus_for(&key, cx);
        self.selected_album = Some(key);
        self.album_scroll
            .scroll_to_item(target / cols, ScrollStrategy::Nearest);
        window.focus(&handle, cx);
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }
}

// ---------------------------------------------------------------- 小部件

/// 随机/循环这类带开关状态的播放栏按钮。
#[allow(clippy::too_many_arguments)]
fn mode_button(
    id: &'static str,
    glyph: Glyph,
    label: &'static str,
    active: bool,
    focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
    action: UiAction,
) -> impl IntoElement {
    let tint = if active {
        p.primary
    } else {
        p.on_surface_variant
    };
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(label)
        .aria_selected(active)
        .size(px(36.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .when(active, |el| el.bg(color(p.surface_container_high)))
        .hover(|style| style.bg(color(p.surface_container_high)))
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, _, cx| this.emit_action(cx, action.clone())))
        .child(icon(glyph, 18.0, color(tint)))
}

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

/// 只读来源状态卡片。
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

/// 模型用 0 表示没有年份标签。
fn known_year(album: &crate::AlbumItem) -> Option<String> {
    (album.year != 0).then(|| album.year.to_string())
}

fn album_subtitle(album: &crate::AlbumItem) -> String {
    match known_year(album) {
        Some(year) => format!("{} · {year}", album.artist),
        None => album.artist.clone(),
    }
}
