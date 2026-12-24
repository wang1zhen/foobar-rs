//! 播放列表页：普通列表 + 查询驱动的自动列表。
//!
//! 只发 [`UiAction`]：M3U 文件选择、查询解析、创建/删除落盘都由宿主完成；
//! 这里不伪造曲目明细，也不在窗口里记录查询内容。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, FocusHandle, IntoElement, KeyDownEvent,
    MouseButton, Pixels, Point, Role, ScrollHandle, SharedString, Subscription, Window, div, px,
};

use crate::model::{AutoPlaylistItem, PlaylistItem, UiAction, UiModel};

use super::glyphs::{Glyph, icon};
use super::text_input::{Cancelled, Submitted, TextInput};
use super::theme::{
    BODY_SIZE, CAPTION_SIZE, LABEL_SIZE, Palette, RADIUS_L, RADIUS_M, SPACE_M, SPACE_S, SPACE_XL,
    SPACE_XS, color,
};
use super::{GpuiView, ViewKind, divider, grouped, section_label};

const MENU_WIDTH: f32 = 224.0;
const MENU_ITEM_HEIGHT: f32 = 32.0;
const MENU_HEADER_HEIGHT: f32 = 28.0;
/// 标题 + 分隔线 + 固定在底部的“编辑标签…”。
const MENU_FIXED_HEIGHT: f32 = MENU_HEADER_HEIGHT + 9.0 + MENU_ITEM_HEIGHT;

/// 动态行/按钮的焦点槽位；与模型 id 一起作为键。
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Slot {
    Nav,
    Row,
    Export,
    Auto,
    AutoDelete,
    Menu,
    MenuEdit,
}

pub(crate) struct PlaylistsState {
    pub(crate) selected: Option<i64>,
    pub(crate) selected_auto: Option<i64>,
    dialog: AutoDialog,
    menu: Option<TrackMenu>,
    focuses: HashMap<(Slot, i64), FocusHandle>,
    /// 曲目行按稳定 track.id 缓存，列表重排/重扫后不会把焦点交给占位的新曲目。
    track_focus: HashMap<String, FocusHandle>,
    /// 专辑卡同理，按 album.key 缓存。
    album_focus: HashMap<String, FocusHandle>,
    /// 仅记录实际渲染过的曲目行（虚拟列表下数量有限），用于 Shift+F10 的锚点。
    pub(crate) track_bounds: Rc<RefCell<HashMap<String, Bounds<Pixels>>>>,
    /// 静态列表变化时被移除的句柄；下一帧若仍持有焦点则回根。
    removed_track_focus: Vec<FocusHandle>,
    menu_scroll: ScrollHandle,
    focus_import: FocusHandle,
    focus_create: FocusHandle,
    focus_auto_new: FocusHandle,
    restore_focus: Option<FocusHandle>,
}

struct AutoDialog {
    open: bool,
    name: Entity<TextInput>,
    query: Entity<TextInput>,
    focus_cancel: FocusHandle,
    focus_submit: FocusHandle,
    return_focus: Option<FocusHandle>,
    _subs: [Subscription; 4],
}

struct TrackMenu {
    track: String,
    /// 菜单作用的曲目；没有多选时只有 `track`。
    targets: Vec<String>,
    position: Point<Pixels>,
    return_focus: Option<FocusHandle>,
    /// 打开前若焦点在曲目行上，记下它的稳定 id，关闭时据此校验。
    return_track: Option<String>,
    /// 打开当帧由渲染阶段聚焦首项；mousedown 里设焦点会被根的 track_focus 抢走。
    focus_pending: bool,
    /// 键盘循环时的目标行（按当前模型顺序）。
    highlighted: usize,
}

impl PlaylistsState {
    pub(crate) fn new(palette: Palette, cx: &mut Context<GpuiView>) -> Self {
        let name = cx.new(|cx| {
            TextInput::field(
                "auto-name",
                "例如 高评分收藏",
                "",
                "自动播放列表名称",
                palette,
                cx,
            )
        });
        let query = cx.new(|cx| {
            TextInput::field(
                "auto-query",
                "例如 artist:Radiohead rating:>=4",
                "",
                "自动播放列表查询",
                palette,
                cx,
            )
        });
        let name_submit = cx.subscribe(&name, |view, _, _: &Submitted, cx| {
            view.playlist_dialog_submitted(cx)
        });
        let name_cancel = cx.subscribe(&name, |view, _, _: &Cancelled, cx| {
            view.playlist_dialog_cancelled(cx)
        });
        let query_submit = cx.subscribe(&query, |view, _, _: &Submitted, cx| {
            view.playlist_dialog_submitted(cx)
        });
        let query_cancel = cx.subscribe(&query, |view, _, _: &Cancelled, cx| {
            view.playlist_dialog_cancelled(cx)
        });
        Self {
            selected: None,
            selected_auto: None,
            dialog: AutoDialog {
                open: false,
                name,
                query,
                focus_cancel: cx.focus_handle().tab_stop(true),
                focus_submit: cx.focus_handle().tab_stop(true),
                return_focus: None,
                _subs: [name_submit, name_cancel, query_submit, query_cancel],
            },
            menu: None,
            focuses: HashMap::new(),
            track_focus: HashMap::new(),
            album_focus: HashMap::new(),
            track_bounds: Rc::new(RefCell::new(HashMap::new())),
            removed_track_focus: Vec::new(),
            menu_scroll: ScrollHandle::new(),
            focus_import: cx.focus_handle().tab_stop(true),
            focus_create: cx.focus_handle().tab_stop(true),
            focus_auto_new: cx.focus_handle().tab_stop(true),
            restore_focus: None,
        }
    }

    /// 模型重载后清掉失效的选中项；曲目消失时一并收起右键菜单。
    pub(crate) fn sync(&mut self, model: &UiModel, root: &FocusHandle) {
        if self
            .selected
            .is_some_and(|id| !model.playlists.iter().any(|item| item.id == id))
        {
            self.selected = None;
        }
        if self
            .selected_auto
            .is_some_and(|id| !model.auto_playlists.iter().any(|item| item.id == id))
        {
            self.selected_auto = None;
        }
        if self
            .menu
            .as_ref()
            .is_some_and(|menu| !model.tracks.iter().any(|track| track.id == menu.track))
        {
            // 目标曲目已消失：菜单关闭，焦点回根而不是已卸载的行。
            self.menu = None;
            self.restore_focus = Some(root.clone());
        }
    }

    pub(crate) fn dialog_open(&self) -> bool {
        self.dialog.open
    }

    pub(crate) fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    pub(crate) fn set_restore_focus(&mut self, handle: FocusHandle) {
        self.restore_focus = Some(handle);
    }

    /// 曲目行/专辑卡持有焦点时，无修饰 Space/Enter 归它们自己激活。
    pub(crate) fn row_focused(&self, window: &Window) -> bool {
        self.track_focus
            .values()
            .chain(self.album_focus.values())
            .any(|handle| handle.is_focused(window))
    }

    pub(crate) fn take_restore_focus(&mut self) -> Option<FocusHandle> {
        self.restore_focus.take()
    }

    pub(crate) fn set_palette(&mut self, palette: Palette, cx: &mut Context<GpuiView>) {
        self.dialog
            .name
            .update(cx, |input, cx| input.set_palette(palette, cx));
        self.dialog
            .query
            .update(cx, |input, cx| input.set_palette(palette, cx));
    }

    fn focus_for(&mut self, slot: Slot, id: i64, cx: &mut Context<GpuiView>) -> FocusHandle {
        self.focuses
            .entry((slot, id))
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// 虚拟列表只对可见行建句柄，按稳定 track.id 缓存，避免 10k 条一次性构造。
    pub(crate) fn track_focus_for(
        &mut self,
        track_id: &str,
        cx: &mut Context<GpuiView>,
    ) -> FocusHandle {
        self.track_focus
            .entry(track_id.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(crate) fn album_focus_for(&mut self, key: &str, cx: &mut Context<GpuiView>) -> FocusHandle {
        self.album_focus
            .entry(key.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    /// 记录可见曲目行的边界，供 Shift+F10 的菜单锚点使用。
    pub(crate) fn record_track_bounds(
        &self,
        track_id: &str,
    ) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
        let store = Rc::clone(&self.track_bounds);
        let track_id = track_id.to_owned();
        move |children, _, _| {
            let mut iter = children.into_iter();
            let Some(mut union) = iter.next() else {
                return;
            };
            for child in iter {
                union = union.union(&child);
            }
            store.borrow_mut().insert(track_id.clone(), union);
        }
    }

    /// 静态列表变化后清掉已删除曲目的缓存；按 id 保留仍存在的行。
    pub(crate) fn retain_tracks(&mut self, model: &UiModel) {
        let alive: HashSet<&str> = model.tracks.iter().map(|track| track.id.as_str()).collect();
        self.track_focus.retain(|id, handle| {
            let keep = id.starts_with(super::browse::FOLDER_FOCUS) || alive.contains(id.as_str());
            if !keep {
                self.removed_track_focus.push(handle.clone());
            }
            keep
        });
        let albums: HashSet<&str> = model.albums.iter().map(|a| a.key.as_str()).collect();
        self.album_focus.retain(|key, handle| {
            let keep = albums.contains(key.as_str());
            if !keep {
                self.removed_track_focus.push(handle.clone());
            }
            keep
        });
        self.track_bounds
            .borrow_mut()
            .retain(|id, _| alive.contains(id.as_str()));
    }

    /// 被移除的曲目若握着焦点，下一帧回到根，避免键盘事件落在已卸载的节点。
    pub(crate) fn restore_root_if_focus_removed(
        &mut self,
        window: &mut Window,
        root: &FocusHandle,
        cx: &mut Context<GpuiView>,
    ) {
        if self.removed_track_focus.is_empty() {
            return;
        }
        if let Some(focused) = window.focused(cx)
            && self.removed_track_focus.contains(&focused)
        {
            window.focus(root, cx);
        }
        self.removed_track_focus.clear();
    }

    fn dialog_order(&self, cx: &Context<GpuiView>) -> Vec<FocusHandle> {
        vec![
            self.dialog.name.read(cx).focus_handle().clone(),
            self.dialog.query.read(cx).focus_handle().clone(),
            self.dialog.focus_cancel.clone(),
            self.dialog.focus_submit.clone(),
        ]
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<GpuiView>) {
        if !self.dialog.open {
            return;
        }
        self.dialog.open = false;
        if let Some(handle) = self.dialog.return_focus.take() {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// 订阅路径没有 `Window`：把恢复焦点留给下一帧渲染。
    fn close_dialog_pending(&mut self, cx: &mut Context<GpuiView>) {
        if !self.dialog.open {
            return;
        }
        self.dialog.open = false;
        self.restore_focus = self.dialog.return_focus.take();
        cx.notify();
    }
}

impl GpuiView {
    /// 侧栏播放列表：按模型顺序列出，点击切换视图并载入队列（不自动播放）。
    pub(crate) fn render_nav_playlists(&mut self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let playlists: Vec<PlaylistItem> = self.model.playlists.clone();
        let mut list = div().flex().flex_col();
        if playlists.is_empty() {
            return list.child(
                div()
                    .px(px(SPACE_M))
                    .py(px(SPACE_XS))
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child("还没有播放列表"),
            );
        }
        for playlist in playlists {
            let id = playlist.id;
            let focus = self.playlists.focus_for(Slot::Nav, id, cx);
            let selected = self.playlists.selected == Some(id);
            let fg = if selected {
                p.on_secondary_container
            } else {
                p.on_surface
            };
            list = list.child(
                div()
                    .id(("nav-playlist", id as u64))
                    .debug_selector(move || format!("nav-playlist-{id}"))
                    .track_focus(&focus)
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!(
                        "{}，{} 首",
                        playlist.name,
                        grouped(playlist.count)
                    )))
                    .aria_selected(selected)
                    .h(px(36.))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .px(px(SPACE_M))
                    .rounded_full()
                    .cursor_pointer()
                    .text_color(color(fg))
                    .when(selected, |el| el.bg(color(p.secondary_container)))
                    .when(!selected, |el| {
                        el.hover(|style| style.bg(color(p.surface_container_high)))
                    })
                    .focus_visible(|style| style.border_2().border_color(color(p.primary)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.select_playlist(id, cx);
                    }))
                    .child(icon(
                        Glyph::Playlist,
                        16.0,
                        if selected {
                            color(fg)
                        } else {
                            color(p.on_surface_variant)
                        },
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(playlist.name))
                    .child(
                        div()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child(grouped(playlist.count)),
                    ),
            );
        }
        list
    }

    /// 内容区播放列表页：导入入口 + 普通列表 + 自动列表。
    pub(crate) fn render_playlists_view(
        &mut self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *p;
        let playlists: Vec<PlaylistItem> = self.model.playlists.clone();
        let autos: Vec<AutoPlaylistItem> = self.model.auto_playlists.clone();
        let status = self
            .model
            .status
            .clone()
            .filter(|text| !text.trim().is_empty());
        let import_focus = self.playlists.focus_import.clone();
        let create_focus = self.playlists.focus_create.clone();
        let auto_new_focus = self.playlists.focus_auto_new.clone();

        // 新建入口始终在工具栏（宿主总会有 Default 等现成列表），与导入并排。
        let toolbar = div()
            .flex()
            .justify_end()
            .gap(px(SPACE_S))
            .child(action_button(
                "playlist-create",
                "新建播放列表",
                true,
                &create_focus,
                &p,
                cx,
                |this, _window, cx| this.emit_action(cx, UiAction::CreatePlaylist),
            ))
            .child(action_button(
                "playlist-import",
                "导入 M3U",
                true,
                &import_focus,
                &p,
                cx,
                |this, _window, cx| this.emit_action(cx, UiAction::ImportPlaylist),
            ));

        let mut list = div()
            .id("playlist-scroll")
            .debug_selector(|| "playlist-scroll".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(SPACE_XS))
            .pt(px(SPACE_S));

        if playlists.is_empty() {
            list = list
                .child(
                    div()
                        .text_size(px(16.))
                        .text_color(color(p.on_surface))
                        .child("还没有普通播放列表"),
                )
                .child(
                    div()
                        .text_size(px(LABEL_SIZE))
                        .text_color(color(p.on_surface_variant))
                        .child("用上方「新建播放列表」创建，再从曲目表右键添加曲目。"),
                );
        } else {
            for playlist in &playlists {
                list = list.child(self.playlist_row(playlist, &p, cx));
            }
        }

        list = list.child(divider(&p)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_label("自动播放列表", &p))
                .child(action_button(
                    "auto-new",
                    "新建自动播放列表",
                    true,
                    &auto_new_focus,
                    &p,
                    cx,
                    |this, window, cx| this.open_auto_playlist_dialog(window, cx),
                )),
        );
        if let Some(status) = status {
            let text = SharedString::from(status.clone());
            list = list.child(
                div()
                    .debug_selector(move || format!("playlist-status-{text}"))
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(status),
            );
        }
        if autos.is_empty() {
            list = list.child(
                div()
                    .debug_selector(|| "playlist-auto-empty".into())
                    .text_size(px(LABEL_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child("用查询动态生成列表，例如 artist:Radiohead rating:>=4"),
            );
        } else {
            for item in &autos {
                list = list.child(self.auto_row(item, &p, cx));
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(list)
            .into_any_element()
    }

    fn playlist_row(
        &mut self,
        playlist: &PlaylistItem,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = playlist.id;
        let name = playlist.name.clone();
        let count = playlist.count;
        let selected = self.playlists.selected == Some(id);
        let focus = self.playlists.focus_for(Slot::Row, id, cx);
        let export_focus = self.playlists.focus_for(Slot::Export, id, cx);
        let mut name_label = div().flex_1().min_w_0().truncate().text_size(px(BODY_SIZE));
        if selected {
            name_label = name_label.debug_selector(move || format!("playlist-selected-{id}"));
        }
        div()
            .id(("playlist-row", id as u64))
            .debug_selector(move || format!("playlist-row-{id}"))
            .track_focus(&focus)
            .role(Role::Button)
            .aria_label(SharedString::from(format!("{name}，{} 首", grouped(count))))
            .aria_selected(selected)
            .h(px(56.))
            .w_full()
            .flex()
            .items_center()
            .gap(px(SPACE_M))
            .px(px(SPACE_S))
            .rounded(px(RADIUS_M))
            .cursor_pointer()
            .when(selected, |el| el.bg(color(p.surface_container)))
            .when(!selected, |el| {
                el.hover(|style| style.bg(color(p.surface_container_high)))
            })
            .focus_visible(|style| style.border_2().border_color(color(p.primary)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_playlist(id, cx);
            }))
            .child(
                div()
                    .size(px(40.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(SPACE_S))
                    .bg(color(p.secondary_container))
                    .child(icon(Glyph::Playlist, 18.0, color(p.on_secondary_container))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(name_label.child(name))
                    .child(
                        div()
                            .text_size(px(LABEL_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child(format!("{} 首", grouped(count))),
                    ),
            )
            .child(row_text_button(
                format!("playlist-export-{id}"),
                "导出 M3U",
                p.secondary,
                &export_focus,
                p,
                cx,
                move |this, _window, cx| {
                    cx.stop_propagation();
                    this.emit_action(cx, UiAction::ExportPlaylist(id));
                },
            ))
            .into_any_element()
    }

    fn auto_row(
        &mut self,
        item: &AutoPlaylistItem,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = item.id;
        let name = item.name.clone();
        let query = item.query.clone();
        let count = item.count;
        let selected = self.playlists.selected_auto == Some(id);
        let focus = self.playlists.focus_for(Slot::Auto, id, cx);
        let delete_focus = self.playlists.focus_for(Slot::AutoDelete, id, cx);
        let mut name_label = div().min_w_0().truncate().text_size(px(BODY_SIZE));
        if selected {
            name_label = name_label.debug_selector(move || format!("auto-selected-{id}"));
        }
        div()
            .id(("auto-row", id as u64))
            .debug_selector(move || format!("auto-row-{id}"))
            .track_focus(&focus)
            .role(Role::Button)
            .aria_label(SharedString::from(format!(
                "{name}，查询 {query}，{count} 首"
            )))
            .aria_selected(selected)
            .min_h(px(56.))
            .w_full()
            .flex()
            .items_center()
            .gap(px(SPACE_M))
            .px(px(SPACE_S))
            .py(px(SPACE_XS))
            .rounded(px(RADIUS_M))
            .cursor_pointer()
            .when(selected, |el| el.bg(color(p.surface_container)))
            .when(!selected, |el| {
                el.hover(|style| style.bg(color(p.surface_container_high)))
            })
            .focus_visible(|style| style.border_2().border_color(color(p.primary)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_auto_playlist(id, cx);
            }))
            .child(
                div()
                    .size(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(SPACE_S))
                    .bg(color(p.primary_container))
                    .child(icon(Glyph::Search, 16.0, color(p.on_primary_container))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(name_label.child(name))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child(query),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(LABEL_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(format!("{} 首", grouped(count))),
            )
            .child(row_text_button(
                format!("auto-delete-{id}"),
                "删除",
                p.error,
                &delete_focus,
                p,
                cx,
                move |this, _window, cx| {
                    cx.stop_propagation();
                    this.emit_action(cx, UiAction::DeleteAutoPlaylist(id));
                },
            ))
            .into_any_element()
    }

    fn select_playlist(&mut self, id: i64, cx: &mut Context<Self>) {
        self.playlists.selected = Some(id);
        self.set_view(ViewKind::Playlists, cx);
        self.emit_action(cx, UiAction::SelectPlaylist(id));
        cx.notify();
    }

    fn select_auto_playlist(&mut self, id: i64, cx: &mut Context<Self>) {
        self.playlists.selected_auto = Some(id);
        self.set_view(ViewKind::Playlists, cx);
        self.emit_action(cx, UiAction::SelectAutoPlaylist(id));
        cx.notify();
    }

    fn playlist_dialog_text(&self, cx: &Context<Self>) -> (String, String) {
        (
            self.playlists.dialog.name.read(cx).text().to_owned(),
            self.playlists.dialog.query.read(cx).text().to_owned(),
        )
    }

    pub(crate) fn playlist_dialog_composing(&self, window: &Window, cx: &Context<Self>) -> bool {
        let name = self.playlists.dialog.name.read(cx);
        let query = self.playlists.dialog.query.read(cx);
        (name.is_composing() && name.focus_handle().is_focused(window))
            || (query.is_composing() && query.focus_handle().is_focused(window))
    }

    pub(crate) fn playlist_dialog_focus_cycle(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        backward: bool,
    ) {
        let order = self.playlists.dialog_order(cx);
        let current = window.focused(cx);
        let index = current.and_then(|handle| order.iter().position(|item| *item == handle));
        let next = match (index, backward) {
            (Some(0), true) | (None, true) => order.len() - 1,
            (Some(index), true) => index - 1,
            (Some(index), false) => (index + 1) % order.len(),
            (None, false) => 0,
        };
        window.focus(&order[next], cx);
        cx.notify();
    }

    pub(crate) fn open_auto_playlist_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.playlists.dialog.open {
            return;
        }
        let palette = self.palette();
        self.playlists.set_palette(palette, cx);
        self.playlists
            .dialog
            .name
            .update(cx, |input, cx| input.set_text("", cx));
        self.playlists
            .dialog
            .query
            .update(cx, |input, cx| input.set_text("", cx));
        self.playlists.dialog.return_focus = window.focused(cx);
        self.playlists.dialog.open = true;
        let handle = self.playlists.dialog.name.read(cx).focus_handle().clone();
        window.focus(&handle, cx);
        cx.notify();
    }

    pub(crate) fn close_auto_playlist_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.playlists.close_dialog(window, cx);
    }

    pub(crate) fn playlist_dialog_submitted(&mut self, cx: &mut Context<Self>) {
        if !self.playlists.dialog.open {
            return;
        }
        let (name, query) = self.playlist_dialog_text(cx);
        let (name, query) = (name.trim().to_owned(), query.trim().to_owned());
        if name.is_empty() || query.is_empty() {
            return;
        }
        self.emit_action(cx, UiAction::CreateAutoPlaylist { name, query });
        self.playlists.close_dialog_pending(cx);
    }

    pub(crate) fn playlist_dialog_cancelled(&mut self, cx: &mut Context<Self>) {
        if self.playlists.dialog.open {
            self.playlists.close_dialog_pending(cx);
        }
    }

    pub(crate) fn playlist_dialog_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (name, query) = self.playlist_dialog_text(cx);
        let (name, query) = (name.trim().to_owned(), query.trim().to_owned());
        if name.is_empty() || query.is_empty() {
            return;
        }
        self.emit_action(cx, UiAction::CreateAutoPlaylist { name, query });
        self.playlists.close_dialog(window, cx);
    }

    /// 新建自动播放列表模态：独占前台交互树，Esc/取消/遮罩只关闭不提交。
    pub(crate) fn render_auto_dialog(
        &mut self,
        window: &Window,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *p;
        let width = (window.viewport_size().width.as_f32() - 96.0).clamp(320.0, 480.0);
        let (name, query) = self.playlist_dialog_text(cx);
        let can_create = !name.trim().is_empty() && !query.trim().is_empty();
        let name_input = self.playlists.dialog.name.clone();
        let query_input = self.playlists.dialog.query.clone();
        let focus_cancel = self.playlists.dialog.focus_cancel.clone();
        let focus_submit = self.playlists.dialog.focus_submit.clone();

        let scrim = div()
            .id("auto-scrim")
            .debug_selector(|| "auto-scrim".into())
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x0000_0096))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_auto_playlist_dialog(window, cx);
                }),
            );

        div()
            .id("auto-dialog-overlay")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .child(scrim)
            .child(
                div()
                    .id("auto-dialog")
                    .debug_selector(|| "auto-dialog".into())
                    .role(Role::Dialog)
                    .aria_label("新建自动播放列表")
                    .w(px(width))
                    .rounded(px(RADIUS_L))
                    .bg(color(p.surface_container_high))
                    .border_1()
                    .border_color(color(p.outline_variant))
                    .p(px(SPACE_XL))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_S))
                    .occlude()
                    .child(
                        div()
                            .text_size(px(19.))
                            .text_color(color(p.on_surface))
                            .child("新建自动播放列表"),
                    )
                    .child(
                        div()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child("按查询条件动态生成，查询语法由宿主解析。"),
                    )
                    .child(field_label("名称", &p))
                    .child(div().h(px(34.)).w_full().child(name_input))
                    .child(field_label("查询", &p))
                    .child(div().h(px(34.)).w_full().child(query_input))
                    .child(
                        div()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child("名称和查询都填写后才能创建。"),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(SPACE_S))
                            .pt(px(SPACE_XS))
                            .child(action_button(
                                "auto-cancel",
                                "取消",
                                true,
                                &focus_cancel,
                                &p,
                                cx,
                                |this, window, cx| this.close_auto_playlist_dialog(window, cx),
                            ))
                            .child(action_button(
                                "auto-submit",
                                "创建",
                                can_create,
                                &focus_submit,
                                &p,
                                cx,
                                |this, window, cx| this.playlist_dialog_submit(window, cx),
                            )),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn open_track_menu(
        &mut self,
        track: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.model.tracks.iter().any(|item| item.id == track) {
            return;
        }
        let return_focus = window.focused(cx);
        let return_track = return_focus.as_ref().and_then(|focused| {
            self.playlists
                .track_focus
                .iter()
                .find(|(_, handle)| *handle == focused)
                .map(|(id, _)| id.clone())
        });
        self.playlists.menu_scroll.scroll_to_item(0);
        let targets = self.menu_targets(&track);
        self.playlists.menu = Some(TrackMenu {
            track,
            targets,
            position,
            return_focus,
            return_track,
            focus_pending: true,
            highlighted: 0,
        });
        cx.notify();
    }

    pub(crate) fn close_track_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.playlists.menu.take() else {
            return;
        };
        // 触发项/原焦点曲目还在就还给它；任一被移除后回根，避免交给占位的新曲目。
        let return_track_alive = menu
            .return_track
            .as_ref()
            .is_none_or(|id| self.model.tracks.iter().any(|item| item.id.as_str() == id));
        let restore =
            if self.model.tracks.iter().any(|item| item.id == menu.track) && return_track_alive {
                menu.return_focus.unwrap_or_else(|| self.focus.root.clone())
            } else {
                self.focus.root.clone()
            };
        window.focus(&restore, cx);
        cx.notify();
    }

    /// 菜单内 Tab/Shift+Tab：按当前模型顺序循环，并把目标行滚进视野。
    pub(crate) fn track_menu_cycle_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        backward: bool,
    ) {
        let Some(current) = self.playlists.menu.as_ref().map(|menu| menu.highlighted) else {
            return;
        };
        // 最后一格固定是“编辑标签…”。
        let len = self.model.playlists.len() + 1;
        let next = if backward {
            (current + len - 1) % len
        } else {
            (current + 1) % len
        };
        let handle = match self.model.playlists.get(next).map(|item| item.id) {
            Some(id) => self.playlists.focus_for(Slot::Menu, id, cx),
            None => self.playlists.focus_for(Slot::MenuEdit, 0, cx),
        };
        window.focus(&handle, cx);
        if let Some(menu) = self.playlists.menu.as_mut() {
            menu.highlighted = next;
        }
        self.playlists.menu_scroll.scroll_to_item(next);
        cx.notify();
    }

    fn add_tracks_to_playlist(
        &mut self,
        playlist: i64,
        mut tracks: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 过时菜单项不误发：playlist 与 track 都必须仍在当前模型里。
        let alive: HashSet<&str> = self.model.tracks.iter().map(|t| t.id.as_str()).collect();
        tracks.retain(|id| alive.contains(id.as_str()));
        if !tracks.is_empty() && self.model.playlists.iter().any(|item| item.id == playlist) {
            self.emit_action(cx, UiAction::AddTracksToPlaylist { playlist, tracks });
        }
        self.close_track_menu(window, cx);
    }

    /// 先关菜单（焦点还给曲目行），再开模态，这样关闭模态也回到同一行。
    fn edit_menu_tracks(&mut self, tracks: &[String], window: &mut Window, cx: &mut Context<Self>) {
        self.close_track_menu(window, cx);
        self.open_tag_edit(tracks, window, cx);
    }

    /// 曲目右键菜单：独占前台交互树（背景不挂载），面板高度按视口收敛，行可滚动。
    pub(crate) fn render_track_menu(
        &mut self,
        window: &mut Window,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *p;
        let Some(menu) = self.playlists.menu.as_ref().map(|menu| TrackMenu {
            track: menu.track.clone(),
            targets: menu.targets.clone(),
            position: menu.position,
            return_focus: menu.return_focus.clone(),
            return_track: menu.return_track.clone(),
            focus_pending: menu.focus_pending,
            highlighted: menu.highlighted,
        }) else {
            return div().into_any_element();
        };
        let playlists: Vec<PlaylistItem> = self.model.playlists.clone();
        if let Some(menu) = self.playlists.menu.as_mut()
            && menu.highlighted > playlists.len()
        {
            menu.highlighted = 0;
        }
        if menu.focus_pending {
            let handle = match playlists.first() {
                Some(playlist) => self.playlists.focus_for(Slot::Menu, playlist.id, cx),
                None => self.playlists.focus_for(Slot::MenuEdit, 0, cx),
            };
            window.focus(&handle, cx);
            if let Some(menu) = self.playlists.menu.as_mut() {
                menu.focus_pending = false;
            }
        }

        let viewport = window.viewport_size();
        let content_height =
            MENU_FIXED_HEIGHT + playlists.len().max(1) as f32 * MENU_ITEM_HEIGHT + 2.0 * SPACE_XS;
        let max_height = (viewport.height.as_f32() - 16.0)
            .max(MENU_FIXED_HEIGHT + MENU_ITEM_HEIGHT + 2.0 * SPACE_XS);
        let panel_height = content_height.min(max_height);
        let x = menu
            .position
            .x
            .min(viewport.width - px(MENU_WIDTH + 8.0))
            .max(px(8.0));
        let y = menu
            .position
            .y
            .min(viewport.height - px(panel_height + 8.0))
            .max(px(8.0));
        let menu_scroll = self.playlists.menu_scroll.clone();

        let mut rows = div()
            .id("track-menu-scroll")
            .debug_selector(|| "track-menu-scroll".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&menu_scroll)
            .flex()
            .flex_col();
        if playlists.is_empty() {
            rows = rows.child(
                div()
                    .h(px(MENU_ITEM_HEIGHT))
                    .flex_none()
                    .px(px(SPACE_S))
                    .flex()
                    .items_center()
                    .text_size(px(LABEL_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child("还没有播放列表"),
            );
        } else {
            for playlist in playlists {
                let id = playlist.id;
                let focus = self.playlists.focus_for(Slot::Menu, id, cx);
                let click_track = menu.targets.clone();
                let key_track = menu.targets.clone();
                rows = rows.child(
                    div()
                        .id(("track-menu-item", id as u64))
                        .debug_selector(move || format!("track-menu-item-{id}"))
                        .track_focus(&focus)
                        .role(Role::MenuItem)
                        .aria_label(playlist.name.clone())
                        .h(px(MENU_ITEM_HEIGHT))
                        .w_full()
                        .flex_none()
                        .flex()
                        .items_center()
                        .px(px(SPACE_S))
                        .rounded(px(SPACE_XS))
                        .cursor_pointer()
                        .text_size(px(BODY_SIZE))
                        .hover(|style| style.bg(color(p.surface_container_highest)))
                        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.add_tracks_to_playlist(id, click_track.clone(), window, cx);
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                                window.prevent_default();
                                cx.stop_propagation();
                                this.add_tracks_to_playlist(id, key_track.clone(), window, cx);
                            }
                        }))
                        .child(playlist.name),
                );
            }
        }

        let edit_focus = self.playlists.focus_for(Slot::MenuEdit, 0, cx);
        let (click_track, key_track) = (menu.targets.clone(), menu.targets.clone());
        let edit_item = div()
            .id("track-menu-edit")
            .debug_selector(|| "track-menu-edit".into())
            .track_focus(&edit_focus)
            .role(Role::MenuItem)
            .aria_label("编辑标签")
            .h(px(MENU_ITEM_HEIGHT))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .px(px(SPACE_S))
            .rounded(px(SPACE_XS))
            .cursor_pointer()
            .text_size(px(BODY_SIZE))
            .hover(|style| style.bg(color(p.surface_container_highest)))
            .focus_visible(|style| style.border_2().border_color(color(p.primary)))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.edit_menu_tracks(&click_track, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" || event.keystroke.key == "space" {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.edit_menu_tracks(&key_track, window, cx);
                }
            }))
            .child("编辑标签…");

        let panel = div()
            .id("track-menu")
            .debug_selector(|| "track-menu".into())
            .role(Role::Menu)
            .aria_label("曲目操作")
            .absolute()
            .left(x)
            .top(y)
            .w(px(MENU_WIDTH))
            .h(px(panel_height))
            .rounded(px(RADIUS_M))
            .border_1()
            .border_color(color(p.outline_variant))
            .bg(color(p.surface_container_high))
            .p(px(SPACE_XS))
            .flex()
            .flex_col()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .h(px(MENU_HEADER_HEIGHT))
                    .flex_none()
                    .px(px(SPACE_S))
                    .flex()
                    .items_center()
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(if menu.targets.len() > 1 {
                        format!("添加 {} 首到播放列表", menu.targets.len())
                    } else {
                        "添加到播放列表".to_owned()
                    }),
            )
            .child(rows)
            .child(
                div()
                    .flex_none()
                    .h(px(1.))
                    .my(px(SPACE_XS))
                    .bg(color(p.outline_variant)),
            )
            .child(edit_item);

        div()
            .id("track-menu-overlay")
            .absolute()
            .inset_0()
            .occlude()
            .bg(gpui::rgba(0x0000_0040))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_track_menu(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| this.close_track_menu(window, cx)),
            )
            .child(panel)
            .into_any_element()
    }
}

pub(super) fn field_label(text: &'static str, p: &Palette) -> Div {
    div()
        .text_size(px(CAPTION_SIZE))
        .text_color(color(p.on_surface_variant))
        .child(text)
}

/// 列表/对话框的主按钮（Tonal）。
#[allow(clippy::too_many_arguments)]
pub(super) fn action_button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Window, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(label)
        .h(px(30.))
        .px(px(SPACE_M))
        .flex_none()
        .flex()
        .items_center()
        .rounded_full()
        .text_size(px(LABEL_SIZE))
        .when(enabled, |el| {
            el.bg(color(p.secondary_container))
                .text_color(color(p.on_secondary_container))
                .cursor_pointer()
                .hover(|style| style.bg(color(p.surface_container_highest)))
        })
        .when(!enabled, |el| {
            el.bg(color(p.surface_container))
                .text_color(color(p.on_surface_variant).opacity(0.6))
        })
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, window, cx| {
            if enabled {
                on_click(this, window, cx);
            }
        }))
        .child(label)
}

/// 行内的文字按钮（导出/删除）；自己吞掉点击，避免触发行选择。
#[allow(clippy::too_many_arguments)]
fn row_text_button(
    debug: String,
    label: &'static str,
    tint: u32,
    focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Window, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    let debug_id = debug.clone();
    div()
        .id(SharedString::from(debug))
        .debug_selector(move || debug_id.clone())
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(label)
        .h(px(26.))
        .px(px(SPACE_S))
        .flex_none()
        .flex()
        .items_center()
        .rounded_full()
        .cursor_pointer()
        .text_size(px(CAPTION_SIZE))
        .text_color(color(tint))
        .hover(|style| style.bg(color(p.surface_container_highest)))
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(label)
}
