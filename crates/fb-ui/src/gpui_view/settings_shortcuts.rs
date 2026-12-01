//! 设置里的快捷键：沿用旧 KeyCombo 文本格式、冲突检查和当前生效绑定。

use gpui::prelude::*;
use gpui::{
    Context, Entity, FocusHandle, IntoElement, Role, SharedString, Subscription, Window, div, px,
};

use crate::prefs::UiPreferences;
use crate::shortcuts::{Command, KeyCombo};

use super::GpuiView;
use super::settings::{FocusBounds, record_children_bounds, settings_section_title};
use super::text_input::{Cancelled, Submitted, TextInput};
use super::theme::{CAPTION_SIZE, LABEL_SIZE, Palette, RADIUS_M, SPACE_S, SPACE_XS, color};

pub(crate) struct ShortcutSettingsState {
    rows: Vec<ShortcutRow>,
}

struct ShortcutRow {
    command: Command,
    input: Entity<TextInput>,
    committed: String,
    error: Option<String>,
    focus_apply: FocusHandle,
    _subs: [Subscription; 2],
}

impl ShortcutSettingsState {
    pub(crate) fn new(palette: Palette, cx: &mut Context<GpuiView>) -> Self {
        let rows = Command::ALL
            .into_iter()
            .map(|command| {
                let input = cx.new(|cx| {
                    TextInput::field(
                        format!("settings-shortcut-{}", command.id()),
                        "例如 Ctrl+F",
                        "",
                        format!("快捷键：{}", command.label()),
                        palette,
                        cx,
                    )
                });
                let submit = cx.subscribe(&input, move |view, _, _: &Submitted, cx| {
                    view.settings_submit_shortcut(command, cx)
                });
                let cancel = cx.subscribe(&input, move |view, _, _: &Cancelled, cx| {
                    view.settings_cancel_shortcut(command, cx)
                });
                ShortcutRow {
                    command,
                    input,
                    committed: String::new(),
                    error: None,
                    focus_apply: cx.focus_handle().tab_stop(true),
                    _subs: [submit, cancel],
                }
            })
            .collect();
        Self { rows }
    }

    pub(crate) fn set_palette(&mut self, palette: Palette, cx: &mut Context<GpuiView>) {
        for row in &self.rows {
            row.input
                .update(cx, |input, cx| input.set_palette(palette, cx));
        }
    }

    pub(crate) fn reset(&mut self, prefs: &UiPreferences, cx: &mut Context<GpuiView>) {
        for row in &mut self.rows {
            let text = prefs
                .shortcuts
                .combo_for(row.command)
                .map(KeyCombo::display)
                .unwrap_or_default();
            row.input
                .update(cx, |input, cx| input.set_text(text.clone(), cx));
            row.committed = text;
            row.error = None;
        }
    }

    pub(crate) fn field_composing(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        self.rows.iter().any(|row| {
            let input = row.input.read(cx);
            input.focus_handle().is_focused(window) && input.is_composing()
        })
    }

    pub(crate) fn focus_order(&self, cx: &Context<GpuiView>) -> Vec<FocusHandle> {
        let mut order = Vec::new();
        for row in &self.rows {
            order.push(row.input.read(cx).focus_handle().clone());
            order.push(row.focus_apply.clone());
        }
        order
    }
}

impl GpuiView {
    fn settings_submit_shortcut(&mut self, command: Command, cx: &mut Context<Self>) {
        let Some(index) = self
            .settings
            .shortcuts
            .rows
            .iter()
            .position(|row| row.command == command)
        else {
            return;
        };
        let text = self.settings.shortcuts.rows[index]
            .input
            .read(cx)
            .text()
            .to_owned();
        let Some(combo) = KeyCombo::parse(&text) else {
            self.settings.shortcuts.rows[index].error = Some("无法识别".to_owned());
            cx.notify();
            return;
        };
        if self.prefs.shortcuts.combo_for(command) == Some(combo) {
            let normalized = combo.display();
            self.settings.shortcuts.rows[index]
                .input
                .update(cx, |input, cx| input.set_text(normalized.clone(), cx));
            self.settings.shortcuts.rows[index].committed = normalized;
            self.settings.shortcuts.rows[index].error = None;
            cx.notify();
            return;
        }
        let conflict = Command::ALL.iter().any(|other| {
            *other != command && self.prefs.shortcuts.combo_for(*other) == Some(combo)
        });
        if conflict {
            self.settings.shortcuts.rows[index].error = Some("与其它命令冲突".to_owned());
            cx.notify();
            return;
        }

        self.prefs.shortcuts.set(command, combo);
        self.prefs.validate();
        let normalized = self
            .prefs
            .shortcuts
            .combo_for(command)
            .map(KeyCombo::display);
        self.settings.shortcuts.rows[index]
            .input
            .update(cx, |input, cx| {
                input.set_text(normalized.clone().unwrap_or_default(), cx)
            });
        self.settings.shortcuts.rows[index].committed = normalized.unwrap_or_default();
        self.settings.shortcuts.rows[index].error = None;
        self.commit_prefs(cx);
    }

    fn settings_cancel_shortcut(&mut self, command: Command, cx: &mut Context<Self>) {
        let Some(index) = self
            .settings
            .shortcuts
            .rows
            .iter()
            .position(|row| row.command == command)
        else {
            return;
        };
        let committed = self.settings.shortcuts.rows[index].committed.clone();
        self.settings.shortcuts.rows[index]
            .input
            .update(cx, |input, cx| input.set_text(committed, cx));
        self.settings.shortcuts.rows[index].error = None;
        cx.notify();
    }

    pub(crate) fn render_shortcuts_settings(
        &mut self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = *p;
        let rows: Vec<(Command, Entity<TextInput>, Option<String>, FocusHandle)> = self
            .settings
            .shortcuts
            .rows
            .iter()
            .map(|row| {
                (
                    row.command,
                    row.input.clone(),
                    row.error.clone(),
                    row.focus_apply.clone(),
                )
            })
            .collect();
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_XS))
            .child(settings_section_title("快捷键", &p));
        for (command, input, error, focus_apply) in rows {
            let error_id = format!("settings-shortcut-error-{}", command.id());
            let input_focus = input.read(cx).focus_handle().clone();
            body = body
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_S))
                        .child(
                            div()
                                .w(px(96.))
                                .flex_none()
                                .truncate()
                                .text_size(px(LABEL_SIZE))
                                .text_color(color(p.on_surface_variant))
                                .child(command.label()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h(px(30.))
                                .on_children_prepainted(record_children_bounds(
                                    &self.settings.bounds,
                                    &input_focus,
                                ))
                                .child(input),
                        )
                        .child(shortcut_apply(
                            command,
                            &focus_apply,
                            &self.settings.bounds,
                            &p,
                            cx,
                        )),
                )
                .when_some(error, |el, error| {
                    el.child(
                        div()
                            .id(error_id.clone())
                            .debug_selector(move || error_id.clone())
                            .role(Role::Alert)
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(p.error))
                            .child(error),
                    )
                });
        }
        body.child(
            div()
                .text_size(px(CAPTION_SIZE))
                .text_color(color(p.on_surface_variant))
                .child("示例：Space、Ctrl+Right、Ctrl+Shift+F；修饰键大小写不敏感。"),
        )
    }
}

fn shortcut_apply(
    command: Command,
    focus: &FocusHandle,
    bounds: &FocusBounds,
    p: &Palette,
    cx: &Context<GpuiView>,
) -> impl IntoElement {
    let debug = SharedString::from(format!("settings-shortcut-apply-{}", command.id()));
    let debug_id = debug.clone();
    let aria = format!("应用快捷键：{}", command.label());
    div()
        .on_children_prepainted(record_children_bounds(bounds, focus))
        .id(debug.clone())
        .debug_selector(move || debug_id.to_string())
        .track_focus(focus)
        .role(Role::Button)
        .aria_label(aria)
        .h(px(26.))
        .px(px(SPACE_S))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(RADIUS_M))
        .bg(color(p.surface_container))
        .text_color(color(p.on_surface))
        .text_size(px(CAPTION_SIZE))
        .cursor_pointer()
        .hover(|style| style.bg(color(p.surface_container_high)))
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, _, cx| this.settings_submit_shortcut(command, cx)))
        .child("应用")
}
