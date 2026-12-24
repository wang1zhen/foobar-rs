//! 设置面板：媒体库目录与布局预设（本批迁移范围）。
//!
//! 目录草稿用独立 `TextInput`；只有 Enter/应用按钮才发 `SetLibraryFolder*`，
//! 每键输入只改本地草稿。宿主仍是唯一写盘/扫描方。

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, Div, Edges, Entity, FocusHandle, IntoElement, MouseButton,
    Pixels, Role, ScrollHandle, SharedString, Subscription, Toggled, Window, div, point, px,
};

use crate::model::{LibraryFolder, UiAction};
use crate::prefs::{LayoutPreset, UiPreferences};

use super::GpuiView;
use super::settings_audio::AudioSettingsState;
use super::settings_columns::ColumnSettingsState;
use super::settings_services::ServiceSettingsState;
use super::settings_shortcuts::ShortcutSettingsState;
use super::text_input::{Cancelled, Submitted, TextInput};
use super::theme::{
    BODY_SIZE, CAPTION_SIZE, HEADLINE_SIZE, LABEL_SIZE, Palette, RADIUS_L, RADIUS_M, SPACE_L,
    SPACE_M, SPACE_S, SPACE_XL, SPACE_XS, TITLE_SIZE, color,
};

/// 当前帧各焦点控件的边界，Tab 后据此把焦点滚进可视区。
pub(crate) type FocusBounds = Rc<RefCell<Vec<(FocusHandle, Bounds<Pixels>)>>>;

pub(crate) fn record_focus_bounds_at(
    store: &FocusBounds,
    focus: &FocusHandle,
    bounds: Bounds<Pixels>,
) {
    let mut store = store.borrow_mut();
    match store.iter_mut().find(|(handle, _)| handle == focus) {
        Some(entry) => entry.1 = bounds,
        None => store.push((focus.clone(), bounds)),
    }
}

pub(crate) fn record_children_bounds(
    store: &FocusBounds,
    focus: &FocusHandle,
) -> impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static {
    let store = store.clone();
    let focus = focus.clone();
    move |children, _, _| {
        let mut iter = children.into_iter();
        let Some(mut union) = iter.next() else {
            return;
        };
        for child in iter {
            union = union.union(&child);
        }
        // 子元素比控件本体小（内边距、多行文本），向外补足以覆盖整个控件。
        let union = union.extend(Edges::all(px(SPACE_M)));
        record_focus_bounds_at(&store, &focus, union);
    }
}

pub(crate) struct SettingsState {
    pub(crate) open: bool,
    rows: Vec<FolderRow>,
    next_key: u64,
    last_folders: Vec<LibraryFolder>,
    focus_close: FocusHandle,
    focus_add: FocusHandle,
    focus_scan: FocusHandle,
    focus_edit_layout: FocusHandle,
    focus_presets: [FocusHandle; 4],
    focus_contrast: FocusHandle,
    focus_hotkeys: FocusHandle,
    pub(crate) audio: AudioSettingsState,
    pub(crate) columns: ColumnSettingsState,
    pub(crate) shortcuts: ShortcutSettingsState,
    pub(crate) services: ServiceSettingsState,
    pub(crate) scroll: ScrollHandle,
    pub(crate) bounds: FocusBounds,
    return_focus: Option<FocusHandle>,
}

struct FolderRow {
    key: u64,
    committed_path: String,
    committed_excludes: String,
    path: Entity<TextInput>,
    excludes: Entity<TextInput>,
    focus_browse: FocusHandle,
    focus_recursive: FocusHandle,
    focus_remove: FocusHandle,
    focus_apply_path: FocusHandle,
    focus_apply_excludes: FocusHandle,
    _subs: [Subscription; 4],
}

impl SettingsState {
    pub(crate) fn new(palette: Palette, cx: &mut Context<GpuiView>) -> Self {
        let handle = || cx.focus_handle().tab_stop(true);
        Self {
            open: false,
            rows: Vec::new(),
            next_key: 0,
            last_folders: Vec::new(),
            focus_close: handle(),
            focus_add: handle(),
            focus_scan: handle(),
            focus_edit_layout: handle(),
            focus_presets: std::array::from_fn(|_| handle()),
            focus_contrast: handle(),
            focus_hotkeys: handle(),
            audio: AudioSettingsState::new(cx),
            columns: ColumnSettingsState::new(palette, cx),
            shortcuts: ShortcutSettingsState::new(palette, cx),
            services: ServiceSettingsState::new(palette, cx),
            scroll: ScrollHandle::new(),
            bounds: Rc::new(RefCell::new(Vec::new())),
            return_focus: None,
        }
    }

    fn rebuild(&mut self, folders: &[LibraryFolder], palette: Palette, cx: &mut Context<GpuiView>) {
        self.rows.clear();
        self.next_key = 0;
        self.last_folders = folders.to_vec();
        for (index, folder) in folders.iter().enumerate() {
            let row = self.new_row(index, folder, palette, cx);
            self.rows.push(row);
        }
    }

    fn new_row(
        &mut self,
        index: usize,
        folder: &LibraryFolder,
        palette: Palette,
        cx: &mut Context<GpuiView>,
    ) -> FolderRow {
        let key = self.next_key;
        self.next_key += 1;
        let path = cx.new(|cx| {
            TextInput::field(
                format!("settings-path-{index}"),
                "音乐目录，例如 ~/Music",
                folder.path.clone(),
                "音乐目录",
                palette,
                cx,
            )
        });
        let excludes = cx.new(|cx| {
            TextInput::field(
                format!("settings-excludes-{index}"),
                "例如 @eaDir, */Live/*",
                folder.excludes.join(", "),
                "目录排除规则",
                palette,
                cx,
            )
        });
        let path_submit = cx.subscribe(&path, move |view, _, _: &Submitted, cx| {
            view.settings_submit_path(key, cx)
        });
        let path_cancel = cx.subscribe(&path, move |view, _, _: &Cancelled, cx| {
            view.settings_cancel_path(key, cx)
        });
        let excludes_submit = cx.subscribe(&excludes, move |view, _, _: &Submitted, cx| {
            view.settings_submit_excludes(key, cx)
        });
        let excludes_cancel = cx.subscribe(&excludes, move |view, _, _: &Cancelled, cx| {
            view.settings_cancel_excludes(key, cx)
        });
        FolderRow {
            key,
            committed_path: folder.path.clone(),
            committed_excludes: folder.excludes.join(", "),
            path,
            excludes,
            focus_browse: cx.focus_handle().tab_stop(true),
            focus_recursive: cx.focus_handle().tab_stop(true),
            focus_remove: cx.focus_handle().tab_stop(true),
            focus_apply_path: cx.focus_handle().tab_stop(true),
            focus_apply_excludes: cx.focus_handle().tab_stop(true),
            _subs: [path_submit, path_cancel, excludes_submit, excludes_cancel],
        }
    }

    /// 目录增删时保守重建全部行（丢弃草稿，绝不跨行）；长度不变才按 index
    /// 原位更新，长度不变时宿主只可能是编辑现存行，身份可证明。
    pub(crate) fn sync_folders(
        &mut self,
        folders: &[LibraryFolder],
        palette: Palette,
        cx: &mut Context<GpuiView>,
    ) {
        if self.last_folders == folders {
            return;
        }
        if folders.len() != self.rows.len() {
            self.rebuild(folders, palette, cx);
            return;
        }

        for (row, folder) in self.rows.iter_mut().zip(folders.iter()) {
            let old_path = row.committed_path.clone();
            let old_excludes = row.committed_excludes.clone();
            row.committed_path = folder.path.clone();
            row.committed_excludes = folder.excludes.join(", ");
            // 只有草稿仍等于上一次确认值才回填；用户后续输入不被覆盖。
            if row.path.read(cx).text() == old_path && row.committed_path != old_path {
                let new_path = row.committed_path.clone();
                row.path
                    .update(cx, |input, cx| input.set_text(new_path, cx));
            }
            if row.excludes.read(cx).text() == old_excludes
                && row.committed_excludes != old_excludes
            {
                let new_excludes = row.committed_excludes.clone();
                row.excludes
                    .update(cx, |input, cx| input.set_text(new_excludes, cx));
            }
        }
        self.last_folders = folders.to_vec();
    }

    pub(crate) fn set_palette(&mut self, palette: Palette, cx: &mut Context<GpuiView>) {
        for row in &self.rows {
            for input in [&row.path, &row.excludes] {
                input.update(cx, |input, cx| input.set_palette(palette, cx));
            }
        }
        self.columns.set_palette(palette, cx);
        self.shortcuts.set_palette(palette, cx);
        self.services.set_palette(palette, cx);
    }

    /// 设置里的单行输入是否正在 IME 组合；组合期间 Tab/Esc 都让给输入法。
    pub(crate) fn field_composing(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        self.rows.iter().any(|row| {
            let path = row.path.read(cx);
            let excludes = row.excludes.read(cx);
            (path.focus_handle().is_focused(window) && path.is_composing())
                || (excludes.focus_handle().is_focused(window) && excludes.is_composing())
        }) || self.columns.field_composing(window, cx)
            || self.shortcuts.field_composing(window, cx)
            || self.services.field_composing(window, cx)
    }

    fn focus_order(&self, prefs: &UiPreferences, cx: &Context<GpuiView>) -> Vec<FocusHandle> {
        let mut order = vec![self.focus_close.clone(), self.focus_add.clone()];
        for row in &self.rows {
            order.push(row.path.read(cx).focus_handle().clone());
            order.push(row.focus_browse.clone());
            order.push(row.focus_recursive.clone());
            order.push(row.focus_remove.clone());
            order.push(row.focus_apply_path.clone());
            order.push(row.excludes.read(cx).focus_handle().clone());
            order.push(row.focus_apply_excludes.clone());
        }
        order.push(self.focus_scan.clone());
        order.extend(self.audio.focus_order());
        order.extend(self.focus_presets.iter().cloned());
        order.push(self.focus_edit_layout.clone());
        order.push(self.focus_contrast.clone());
        order.extend(self.columns.focus_order(&prefs.columns, cx));
        order.push(self.focus_hotkeys.clone());
        order.extend(self.shortcuts.focus_order(cx));
        order
    }
}

impl GpuiView {
    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.open {
            return;
        }
        // 打开 modal 时丢弃任何未松手的布局拖动，避免关闭后误提交。
        self.cancel_pending_drag(cx);
        self.cancel_eq_drag(cx);
        self.settings.open = true;
        let palette = self.palette();
        self.settings.audio.reset(&self.prefs);
        self.settings.columns.set_palette(palette, cx);
        self.settings.shortcuts.set_palette(palette, cx);
        self.settings.services.set_palette(palette, cx);
        self.settings.columns.reset(&self.prefs, cx);
        self.settings.shortcuts.reset(&self.prefs, cx);
        self.settings.return_focus = window.focused(cx);
        self.settings
            .rebuild(&self.model.library_folders, palette, cx);
        window.focus(&self.settings.focus_close, cx);
        cx.notify();
    }

    pub(crate) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.settings.open {
            return;
        }
        self.cancel_eq_drag(cx);
        self.settings.audio.reset(&self.prefs);
        self.settings.open = false;
        let target = self
            .settings
            .return_focus
            .take()
            .unwrap_or_else(|| self.focus.root.clone());
        window.focus(&target, cx);
        cx.notify();
    }

    pub(crate) fn settings_focus_cycle(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        backward: bool,
    ) {
        let mut order = self.settings.focus_order(&self.prefs, cx);
        order.extend(self.settings.services.focus_order(
            &self.model.scrobble.listenbrainz,
            &self.model.scrobble.lastfm,
            cx,
        ));
        if self.prefs_save_failed {
            order.push(self.focus.prefs_retry.clone());
        }
        if order.is_empty() {
            return;
        }
        let current = window.focused(cx);
        let index = current.and_then(|handle| order.iter().position(|item| *item == handle));
        let next = match (index, backward) {
            (Some(0), true) | (None, true) => order.len() - 1,
            (Some(index), true) => index - 1,
            (Some(index), false) => (index + 1) % order.len(),
            (None, false) => 0,
        };
        let handle = &order[next];
        window.focus(handle, cx);
        self.scroll_focus_into_view(handle);
        cx.notify();
    }

    /// 键盘焦点移动后，用上一帧记录的控件边界把焦点滚进滚动区。
    fn scroll_focus_into_view(&self, focus: &FocusHandle) {
        const MARGIN: f32 = 8.0;
        let Some(bounds) = self
            .settings
            .bounds
            .borrow()
            .iter()
            .find(|(handle, _)| handle == focus)
            .map(|(_, bounds)| *bounds)
        else {
            return;
        };
        let viewport = self.settings.scroll.bounds();
        if viewport.size.height <= px(0.) {
            return;
        }
        let offset = self.settings.scroll.offset();
        let margin = px(MARGIN);
        let mut y = offset.y;
        if bounds.top() < viewport.top() + margin {
            y += viewport.top() + margin - bounds.top();
        } else if bounds.bottom() > viewport.bottom() - margin {
            y -= bounds.bottom() - (viewport.bottom() - margin);
        }
        if y != offset.y {
            self.settings.scroll.set_offset(point(offset.x, y));
        }
    }

    fn settings_row_position(&self, key: u64) -> Option<usize> {
        self.settings.rows.iter().position(|row| row.key == key)
    }

    fn settings_submit_path(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(index) = self.settings_row_position(key) else {
            return;
        };
        if index >= self.model.library_folders.len() {
            return;
        }
        let row = &self.settings.rows[index];
        let path = row.path.read(cx).text().to_owned();
        if path == row.committed_path {
            return;
        }
        self.settings.rows[index].committed_path = path.clone();
        self.emit_action(cx, UiAction::SetLibraryFolderPath { index, path });
    }

    fn settings_cancel_path(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(index) = self.settings_row_position(key) else {
            return;
        };
        let committed = self.settings.rows[index].committed_path.clone();
        self.settings.rows[index]
            .path
            .update(cx, |input, cx| input.set_text(committed, cx));
    }

    fn settings_submit_excludes(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(index) = self.settings_row_position(key) else {
            return;
        };
        if index >= self.model.library_folders.len() {
            return;
        }
        let excludes = self.settings.rows[index]
            .excludes
            .read(cx)
            .text()
            .to_owned();
        if excludes == self.settings.rows[index].committed_excludes {
            return;
        }
        self.settings.rows[index].committed_excludes = excludes.clone();
        self.emit_action(cx, UiAction::SetLibraryFolderExcludes { index, excludes });
    }

    fn settings_cancel_excludes(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(index) = self.settings_row_position(key) else {
            return;
        };
        let committed = self.settings.rows[index].committed_excludes.clone();
        self.settings.rows[index]
            .excludes
            .update(cx, |input, cx| input.set_text(committed, cx));
    }

    fn settings_browse(&mut self, key: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.settings_row_position(key) {
            self.emit_action(cx, UiAction::BrowseLibraryFolder(index));
        }
    }

    fn settings_remove(&mut self, key: u64, cx: &mut Context<Self>) {
        if self.model.scanning {
            return;
        }
        if let Some(index) = self.settings_row_position(key) {
            self.emit_action(cx, UiAction::RemoveLibraryFolder(index));
        }
    }

    fn settings_toggle_recursive(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(index) = self.settings_row_position(key) else {
            return;
        };
        let Some(folder) = self.model.library_folders.get(index) else {
            return;
        };
        self.emit_action(
            cx,
            UiAction::SetLibraryFolderRecursive {
                index,
                recursive: !folder.recursive,
            },
        );
    }

    /// 设置 modal 的渲染入口：遮罩拦截背景点击，dialog 自己 occlude。
    pub(crate) fn render_settings(
        &mut self,
        window: &Window,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.settings.bounds.borrow_mut().clear();
        let window_size = window.viewport_size();
        let width = (window_size.width.as_f32() - 48.0).clamp(360.0, 560.0);
        let height = (window_size.height.as_f32() - 48.0).max(360.0);

        let scrim = div()
            .id("settings-scrim")
            .absolute()
            .inset_0()
            .bg(gpui::rgba(0x0000_0096))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_settings(window, cx)),
            )
            // 松手落在遮罩上时 overlay 的 on_mouse_up 被 BlockMouse 挡掉，这里自己丢弃 EQ 拖动。
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.cancel_eq_drag(cx)),
            )
            .occlude();

        div()
            .id("settings-overlay")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .on_mouse_move(cx.listener(|this, event, _, cx| {
                this.settings_eq_pointer_move(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.settings_eq_pointer_up(cx);
                }),
            )
            .child(scrim)
            .child(self.render_settings_dialog(width, height, p, cx))
            .into_any_element()
    }

    fn render_settings_dialog(
        &mut self,
        width: f32,
        height: f32,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows: Vec<RowView> = self
            .settings
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| RowView {
                index,
                key: row.key,
                path: row.path.clone(),
                excludes: row.excludes.clone(),
                focus_browse: row.focus_browse.clone(),
                focus_recursive: row.focus_recursive.clone(),
                focus_remove: row.focus_remove.clone(),
                focus_apply_path: row.focus_apply_path.clone(),
                focus_apply_excludes: row.focus_apply_excludes.clone(),
                recursive: self
                    .model
                    .library_folders
                    .get(index)
                    .is_some_and(|folder| folder.recursive),
            })
            .collect();
        let scanning = self.model.scanning;
        let status = if scanning {
            "正在扫描…".to_owned()
        } else {
            self.model
                .status
                .clone()
                .unwrap_or_else(|| "尚未扫描".to_owned())
        };
        let can_scan = !scanning
            && self
                .model
                .library_folders
                .iter()
                .any(|f| !f.path.trim().is_empty());
        let selected_preset = self.prefs.preset;

        let mut library = div().flex().flex_col().gap(px(SPACE_S)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(settings_section_title("媒体库", p))
                .child(settings_button(
                    "settings-add-folder",
                    "添加目录",
                    true,
                    &self.settings.focus_add,
                    &self.settings.bounds,
                    p,
                    cx,
                    |this, _window, cx| this.emit_action(cx, UiAction::AddLibraryFolder),
                )),
        );
        if rows.is_empty() {
            library = library.child(hint(
                "添加一个或多个音乐目录；可分别设置递归与排除规则。",
                p,
            ));
        }
        for row in rows {
            library = library.child(self.render_folder_row(row, p, cx));
        }
        library = library.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .id("settings-status")
                        .debug_selector(|| "settings-status".into())
                        .min_w_0()
                        .truncate()
                        .text_size(px(LABEL_SIZE))
                        .text_color(color(p.on_surface_variant))
                        .child(status),
                )
                .child(settings_button(
                    "settings-scan",
                    if scanning {
                        "正在扫描…"
                    } else {
                        "扫描全部"
                    },
                    can_scan,
                    &self.settings.focus_scan,
                    &self.settings.bounds,
                    p,
                    cx,
                    |this, _window, cx| this.emit_action(cx, UiAction::ScanLibrary),
                )),
        );

        let audio = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_S))
            .child(divider(p))
            .child(self.render_audio_settings(p, cx));
        let layout = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_S))
            .child(divider(p))
            .child(settings_section_title("布局", p))
            .children(
                LayoutPreset::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(index, preset)| {
                        settings_choice(
                            ("settings-preset", index),
                            format!("settings-preset-{index}"),
                            preset.label(),
                            preset.description(),
                            selected_preset == preset,
                            &self.settings.focus_presets[index],
                            &self.settings.bounds,
                            p,
                            cx,
                            move |this, _window, cx| {
                                this.prefs.preset = preset;
                                this.commit_prefs(cx);
                            },
                        )
                    }),
            )
            .child(settings_button(
                "settings-edit-layout",
                "编辑面板尺寸",
                true,
                &self.settings.focus_edit_layout,
                &self.settings.bounds,
                p,
                cx,
                |this, window, cx| {
                    this.close_settings(window, cx);
                    this.enter_layout_edit(window, cx);
                },
            ))
            .child(settings_toggle(
                "settings-high-contrast",
                "高对比配色",
                self.prefs.high_contrast,
                &self.settings.focus_contrast,
                &self.settings.bounds,
                p,
                cx,
                |this, cx| this.toggle_high_contrast(cx),
            ));
        let columns = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_S))
            .child(divider(p))
            .child(self.render_columns_settings(p, cx));
        let shortcuts = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_S))
            .child(divider(p))
            .child(settings_toggle(
                "settings-global-hotkeys",
                "全局热键（Ctrl+Alt+播放、上一首、下一首的主键）",
                self.prefs.global_hotkeys,
                &self.settings.focus_hotkeys,
                &self.settings.bounds,
                p,
                cx,
                |this, cx| {
                    this.prefs.global_hotkeys = !this.prefs.global_hotkeys;
                    this.commit_prefs(cx);
                },
            ))
            .child(self.render_shortcuts_settings(p, cx));
        let services = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_S))
            .child(divider(p))
            .child(self.render_cache_settings(p, cx))
            .child(divider(p))
            .child(self.render_scrobble_settings(p, cx));
        let sections = vec![
            library.into_any_element(),
            audio.into_any_element(),
            layout.into_any_element(),
            columns.into_any_element(),
            shortcuts.into_any_element(),
            services.into_any_element(),
        ];

        div()
            .id("settings-modal")
            .debug_selector(|| "settings-modal".into())
            .role(Role::Dialog)
            .aria_label("设置")
            .w(px(width))
            .h(px(height))
            .rounded(px(RADIUS_L))
            .bg(color(p.surface_container_high))
            .flex()
            .flex_col()
            .occlude()
            .on_mouse_move(cx.listener(|this, event, _, cx| {
                this.settings_eq_pointer_move(event, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.settings_eq_pointer_up(cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(SPACE_XL))
                    .py(px(SPACE_L))
                    .child(div().text_size(px(HEADLINE_SIZE)).child("设置"))
                    .child(settings_button(
                        "settings-close",
                        "关闭",
                        true,
                        &self.settings.focus_close,
                        &self.settings.bounds,
                        p,
                        cx,
                        |this, window, cx| this.close_settings(window, cx),
                    )),
            )
            .when(self.prefs_save_failed, |el| {
                el.child(self.render_prefs_error(p, cx))
            })
            .child(
                div()
                    .id("settings-scroll")
                    .debug_selector(|| "settings-scroll".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.settings.scroll)
                    .px(px(SPACE_XL))
                    .pb(px(SPACE_XL))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_M))
                    .children(sections),
            )
            .into_any_element()
    }

    fn render_folder_row(
        &mut self,
        row: RowView,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let index = row.index;
        let scanning = self.model.scanning;
        let path_focus = row.path.read(cx).focus_handle().clone();
        let excludes_focus = row.excludes.read(cx).focus_handle().clone();
        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_XS))
            .p(px(SPACE_M))
            .rounded(px(RADIUS_M))
            .bg(color(p.surface_container))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
                            .on_children_prepainted(record_children_bounds(
                                &self.settings.bounds,
                                &path_focus,
                            ))
                            .child(row.path.clone()),
                    )
                    .child(settings_button(
                        format!("settings-browse-{index}"),
                        "浏览",
                        true,
                        &row.focus_browse,
                        &self.settings.bounds,
                        p,
                        cx,
                        move |this, _window, cx| this.settings_browse(row.key, cx),
                    ))
                    .child(settings_button(
                        format!("settings-recursive-{index}"),
                        if row.recursive {
                            "递归：开"
                        } else {
                            "递归：关"
                        },
                        true,
                        &row.focus_recursive,
                        &self.settings.bounds,
                        p,
                        cx,
                        move |this, _window, cx| this.settings_toggle_recursive(row.key, cx),
                    ))
                    .child(settings_button(
                        format!("settings-remove-{index}"),
                        "移除",
                        !scanning,
                        &row.focus_remove,
                        &self.settings.bounds,
                        p,
                        cx,
                        move |this, _window, cx| this.settings_remove(row.key, cx),
                    ))
                    .child(settings_button(
                        format!("settings-apply-path-{index}"),
                        "应用路径",
                        true,
                        &row.focus_apply_path,
                        &self.settings.bounds,
                        p,
                        cx,
                        move |this, _window, cx| this.settings_submit_path(row.key, cx),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .child(
                        div()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child("排除"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(30.))
                            .on_children_prepainted(record_children_bounds(
                                &self.settings.bounds,
                                &excludes_focus,
                            ))
                            .child(row.excludes.clone()),
                    )
                    .child(settings_button(
                        format!("settings-apply-excludes-{index}"),
                        "应用排除",
                        true,
                        &row.focus_apply_excludes,
                        &self.settings.bounds,
                        p,
                        cx,
                        move |this, _window, cx| this.settings_submit_excludes(row.key, cx),
                    )),
            )
            .into_any_element()
    }
}

struct RowView {
    index: usize,
    key: u64,
    path: Entity<TextInput>,
    excludes: Entity<TextInput>,
    focus_browse: FocusHandle,
    focus_recursive: FocusHandle,
    focus_remove: FocusHandle,
    focus_apply_path: FocusHandle,
    focus_apply_excludes: FocusHandle,
    recursive: bool,
}

pub(crate) fn settings_section_title(text: &'static str, p: &Palette) -> Div {
    div()
        .text_size(px(TITLE_SIZE))
        .text_color(color(p.on_surface))
        .child(text)
}

fn hint(text: &'static str, p: &Palette) -> Div {
    div()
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

#[allow(clippy::too_many_arguments)]
pub(crate) fn settings_button(
    debug: impl Into<SharedString>,
    label: &'static str,
    enabled: bool,
    focus: &FocusHandle,
    bounds: &FocusBounds,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Window, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    let debug = debug.into();
    let debug_id = debug.clone();
    div()
        .on_children_prepainted(record_children_bounds(bounds, focus))
        .id(debug.clone())
        .debug_selector(move || debug_id.to_string())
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

/// 四预设逐项选择；与按钮不同，读屏按 RadioButton 播报选中态。
#[allow(clippy::too_many_arguments)]
fn settings_choice(
    id: impl Into<gpui::ElementId>,
    debug: impl Into<SharedString>,
    label: &'static str,
    description: &'static str,
    selected: bool,
    focus: &FocusHandle,
    bounds: &FocusBounds,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Window, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    let debug = debug.into();
    div()
        .on_children_prepainted(record_children_bounds(bounds, focus))
        .id(id)
        .debug_selector(move || debug.to_string())
        .track_focus(focus)
        .role(Role::RadioButton)
        .aria_label(label)
        .aria_selected(selected)
        .w_full()
        .p(px(SPACE_M))
        .flex()
        .flex_col()
        .gap(px(2.))
        .rounded(px(RADIUS_M))
        .cursor_pointer()
        .when(selected, |el| {
            el.bg(color(p.primary_container))
                .border_1()
                .border_color(color(p.primary))
                .text_color(color(p.on_primary_container))
        })
        .when(!selected, |el| {
            el.bg(color(p.surface_container))
                .hover(|style| style.bg(color(p.surface_container_high)))
        })
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(div().text_size(px(BODY_SIZE)).child(label))
        .child(
            div()
                .text_size(px(CAPTION_SIZE))
                .text_color(color(if selected {
                    p.on_primary_container
                } else {
                    p.on_surface_variant
                }))
                .child(description),
        )
}

/// 明暗/开关一行：读屏用 Switch 角色，文本同时显示开/关。
#[allow(clippy::too_many_arguments)]
pub(crate) fn settings_toggle(
    debug: &'static str,
    label: &'static str,
    on: bool,
    focus: &FocusHandle,
    bounds: &FocusBounds,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    div()
        .on_children_prepainted(record_children_bounds(bounds, focus))
        .id(debug)
        .debug_selector(move || debug.to_owned())
        .track_focus(focus)
        .role(Role::Switch)
        .aria_label(label)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .h(px(32.))
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(SPACE_M))
        .px(px(SPACE_S))
        .rounded(px(RADIUS_M))
        .cursor_pointer()
        .hover(|style| style.bg(color(p.surface_container)))
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(LABEL_SIZE))
                .child(label),
        )
        .child(
            div()
                .flex_none()
                .px(px(SPACE_S))
                .h(px(20.))
                .flex()
                .items_center()
                .rounded_full()
                .bg(color(if on {
                    p.secondary_container
                } else {
                    p.surface_container_high
                }))
                .text_color(color(if on {
                    p.on_secondary_container
                } else {
                    p.on_surface_variant
                }))
                .text_size(px(CAPTION_SIZE))
                .child(if on { "开" } else { "关" }),
        )
}

/// 紧凑单选胶囊，用于转换格式。
#[allow(clippy::too_many_arguments)]
pub(crate) fn settings_chip(
    id: impl Into<gpui::ElementId>,
    debug: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
    focus: &FocusHandle,
    bounds: &FocusBounds,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    let debug = debug.into();
    let label: SharedString = label.into();
    div()
        .on_children_prepainted(record_children_bounds(bounds, focus))
        .id(id)
        .debug_selector(move || debug.to_string())
        .track_focus(focus)
        .role(Role::RadioButton)
        .aria_label(label.clone())
        .aria_selected(selected)
        .h(px(30.))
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
