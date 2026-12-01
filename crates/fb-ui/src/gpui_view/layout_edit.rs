//! 布局编辑：四预设下的面板边拖动、实时预览与单次提交。
//!
//! 编辑期间只改本地草稿；鼠标释放时才写回 `UiPreferences` 并发出一次
//! `PreferencesChanged`。Esc 取消未提交尺寸，不改宿主已保存值。

use gpui::prelude::*;
use gpui::{
    Context, FocusHandle, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, Point, Role, Window, div, px,
};

use crate::prefs::UiPreferences;
use crate::tokens::size;

use super::GpuiView;
use super::theme::{LABEL_SIZE, RADIUS_M, SPACE_L, SPACE_M, SPACE_S, SPACE_XL, color};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResizeEdge {
    Nav,
    Inspector,
    Playbar,
}

#[derive(Clone, Copy)]
struct DragState {
    edge: ResizeEdge,
    start: Point<Pixels>,
    start_size: f32,
}

pub(crate) struct LayoutEditState {
    pub(crate) editing: bool,
    nav_width: f32,
    inspector_width: f32,
    playbar_height: f32,
    drag: Option<DragState>,
    focus_nav: FocusHandle,
    focus_inspector: FocusHandle,
    focus_playbar: FocusHandle,
    focus_done: FocusHandle,
    focus_cancel: FocusHandle,
}

impl LayoutEditState {
    pub(crate) fn new(prefs: &UiPreferences, cx: &mut Context<GpuiView>) -> Self {
        let handle = || cx.focus_handle().tab_stop(true);
        Self {
            editing: false,
            nav_width: prefs.nav_width,
            inspector_width: prefs.inspector_width,
            playbar_height: prefs.playbar_height,
            drag: None,
            focus_nav: handle(),
            focus_inspector: handle(),
            focus_playbar: handle(),
            focus_done: handle(),
            focus_cancel: handle(),
        }
    }

    fn reset(&mut self, prefs: &UiPreferences) {
        self.nav_width = prefs.nav_width;
        self.inspector_width = prefs.inspector_width;
        self.playbar_height = prefs.playbar_height;
    }

    fn value_mut(&mut self, edge: ResizeEdge) -> &mut f32 {
        match edge {
            ResizeEdge::Nav => &mut self.nav_width,
            ResizeEdge::Inspector => &mut self.inspector_width,
            ResizeEdge::Playbar => &mut self.playbar_height,
        }
    }

    fn focus_handle(&self, edge: ResizeEdge) -> &FocusHandle {
        match edge {
            ResizeEdge::Nav => &self.focus_nav,
            ResizeEdge::Inspector => &self.focus_inspector,
            ResizeEdge::Playbar => &self.focus_playbar,
        }
    }
}

impl GpuiView {
    pub(crate) fn nav_width(&self) -> f32 {
        if self.layout.editing {
            self.layout.nav_width
        } else {
            self.prefs.nav_width
        }
    }

    pub(crate) fn inspector_width(&self) -> f32 {
        if self.layout.editing {
            self.layout.inspector_width
        } else {
            self.prefs.inspector_width
        }
    }

    pub(crate) fn playbar_height(&self) -> f32 {
        if self.layout.editing {
            self.layout.playbar_height
        } else {
            self.prefs.playbar_height
        }
    }

    pub(crate) fn enter_layout_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.layout.editing = true;
        self.layout.drag = None;
        self.layout.reset(&self.prefs);
        window.focus(&self.focus.root, cx);
        cx.notify();
    }

    pub(crate) fn exit_layout_edit(
        &mut self,
        commit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.layout.editing {
            return;
        }
        self.layout.drag = None;
        if commit {
            let changed = self.layout.nav_width != self.prefs.nav_width
                || self.layout.inspector_width != self.prefs.inspector_width
                || self.layout.playbar_height != self.prefs.playbar_height;
            if changed {
                self.prefs.nav_width = self.layout.nav_width;
                self.prefs.inspector_width = self.layout.inspector_width;
                self.prefs.playbar_height = self.layout.playbar_height;
                self.commit_prefs(cx);
            }
        }
        self.layout.reset(&self.prefs);
        self.layout.editing = false;
        window.focus(&self.focus.root, cx);
        cx.notify();
    }

    pub(crate) fn toggle_layout_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.layout.editing {
            self.exit_layout_edit(false, window, cx);
        } else {
            self.enter_layout_edit(window, cx);
        }
    }

    fn begin_resize(
        &mut self,
        edge: ResizeEdge,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.layout.editing {
            return;
        }
        let handle = self.layout.focus_handle(edge).clone();
        window.focus(&handle, cx);
        let start_size = match edge {
            ResizeEdge::Nav => self.layout.nav_width,
            ResizeEdge::Inspector => self.layout.inspector_width,
            ResizeEdge::Playbar => self.layout.playbar_height,
        };
        self.layout.drag = Some(DragState {
            edge,
            start: event.position,
            start_size,
        });
        cx.notify();
    }

    pub(crate) fn on_root_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.open && self.settings_eq_pointer_move(event, cx) {
            return;
        }
        let Some(drag) = self.layout.drag else {
            return;
        };
        // 松手丢失（窗口失焦/指针离开）后移动事件没有左键：取消预览，不提交。
        if event.pressed_button != Some(MouseButton::Left) {
            self.cancel_pending_drag(cx);
            return;
        }
        let delta = match drag.edge {
            ResizeEdge::Nav => event.position.x - drag.start.x,
            ResizeEdge::Inspector => drag.start.x - event.position.x,
            ResizeEdge::Playbar => drag.start.y - event.position.y,
        };
        let (min, max) = match drag.edge {
            ResizeEdge::Nav => (size::NAV_MIN, size::NAV_MAX),
            ResizeEdge::Inspector => (size::INSPECTOR_MIN, size::INSPECTOR_MAX),
            ResizeEdge::Playbar => (size::PLAY_BAR_MIN, size::PLAY_BAR_MAX),
        };
        let value = (drag.start_size + delta.as_f32()).clamp(min, max);
        *self.layout.value_mut(drag.edge) = value;
        cx.notify();
    }

    pub(crate) fn on_root_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.open && self.settings_eq_pointer_up(cx) {
            return;
        }
        let Some(_drag) = self.layout.drag.take() else {
            return;
        };
        let changed = self.layout.nav_width != self.prefs.nav_width
            || self.layout.inspector_width != self.prefs.inspector_width
            || self.layout.playbar_height != self.prefs.playbar_height;
        if !changed {
            // 仅点击/无净变化：零写入。
            self.layout.reset(&self.prefs);
            cx.notify();
            return;
        }
        // 一次有效手势只提交一次；期间预览不写偏好。
        self.prefs.nav_width = self.layout.nav_width;
        self.prefs.inspector_width = self.layout.inspector_width;
        self.prefs.playbar_height = self.layout.playbar_height;
        self.prefs.validate();
        self.layout.reset(&self.prefs);
        self.commit_prefs(cx);
    }

    /// 取消尚未松手/已失去指针的拖动，只还原预览，不写偏好。
    pub(crate) fn cancel_pending_drag(&mut self, cx: &mut Context<Self>) {
        if self.layout.drag.take().is_some() {
            self.layout.reset(&self.prefs);
            cx.notify();
        }
    }

    /// Esc：拖动中先取消草稿；再次 Esc 退出编辑。返回是否消费该键。
    pub(crate) fn cancel_layout_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.layout.editing {
            return false;
        }
        if self.layout.drag.take().is_some() {
            self.layout.reset(&self.prefs);
            cx.notify();
            return true;
        }
        self.exit_layout_edit(false, window, cx);
        true
    }

    pub(crate) fn render_edit_banner(
        &mut self,
        p: &super::theme::Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("edit-banner")
            .debug_selector(|| "edit-banner".into())
            .h(px(44.))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_M))
            .px(px(SPACE_L))
            .bg(color(p.primary_container))
            .text_color(color(p.on_primary_container))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(LABEL_SIZE))
                    .child("布局编辑：拖动面板边缘调整尺寸；Esc 取消，完成后保存。"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .child(banner_button(
                        "edit-cancel",
                        "取消",
                        false,
                        &self.layout.focus_cancel,
                        p,
                        cx,
                        |this, window, cx| this.exit_layout_edit(false, window, cx),
                    ))
                    .child(banner_button(
                        "edit-done",
                        "完成",
                        true,
                        &self.layout.focus_done,
                        p,
                        cx,
                        |this, window, cx| this.exit_layout_edit(true, window, cx),
                    )),
            )
    }

    pub(crate) fn render_resize_handle(
        &mut self,
        edge: ResizeEdge,
        p: &super::theme::Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (debug, label, cursor) = match edge {
            ResizeEdge::Nav => (
                "resize-nav",
                "调整导航宽度",
                gpui::CursorStyle::ResizeLeftRight,
            ),
            ResizeEdge::Inspector => (
                "resize-inspector",
                "调整检查器宽度",
                gpui::CursorStyle::ResizeLeftRight,
            ),
            ResizeEdge::Playbar => (
                "resize-playbar",
                "调整播放栏高度",
                gpui::CursorStyle::ResizeUpDown,
            ),
        };
        let handle = self.layout.focus_handle(edge).clone();
        let mut el = div()
            .id(debug)
            .debug_selector(move || debug.to_owned())
            .track_focus(&handle)
            .role(Role::Splitter)
            .aria_label(label)
            .absolute()
            .cursor(cursor)
            .flex()
            .items_center()
            .justify_center()
            .hover(|style| style.bg(color(p.primary).opacity(0.18)))
            .focus_visible(|style| style.border_2().border_color(color(p.primary)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, window, cx| {
                    this.begin_resize(edge, event, window, cx)
                }),
            );
        match edge {
            ResizeEdge::Nav => {
                el = el
                    .top(px(SPACE_XL))
                    .bottom(px(SPACE_XL))
                    .right(px(0.))
                    .w(px(8.))
                    .child(
                        div()
                            .w(px(2.))
                            .h_full()
                            .rounded(px(1.))
                            .bg(color(p.primary)),
                    );
            }
            ResizeEdge::Inspector => {
                el = el
                    .top(px(SPACE_XL))
                    .bottom(px(SPACE_XL))
                    .left(px(0.))
                    .w(px(8.))
                    .child(
                        div()
                            .w(px(2.))
                            .h_full()
                            .rounded(px(1.))
                            .bg(color(p.primary)),
                    );
            }
            ResizeEdge::Playbar => {
                el = el
                    .top(px(0.))
                    .left(px(SPACE_XL))
                    .right(px(SPACE_XL))
                    .h(px(8.))
                    .child(
                        div()
                            .h(px(2.))
                            .w_full()
                            .rounded(px(1.))
                            .bg(color(p.primary)),
                    );
            }
        }
        el
    }
}

fn banner_button(
    debug: &'static str,
    label: &'static str,
    filled: bool,
    focus: &FocusHandle,
    p: &super::theme::Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Window, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    div()
        .id(debug)
        .debug_selector(move || debug.to_owned())
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(label)
        .h(px(28.))
        .px(px(SPACE_M))
        .flex()
        .items_center()
        .rounded(px(RADIUS_M))
        .text_size(px(LABEL_SIZE))
        .cursor_pointer()
        .when(filled, |el| {
            el.bg(color(p.primary))
                .text_color(color(p.on_primary))
                .hover(|style| style.bg(color(p.primary).opacity(0.88)))
        })
        .when(!filled, |el| {
            el.border_1()
                .border_color(color(p.on_primary_container))
                .text_color(color(p.on_primary_container))
                .hover(|style| style.bg(color(p.surface_container_high)))
        })
        .focus_visible(|style| style.border_2().border_color(color(p.on_primary)))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(label)
}
