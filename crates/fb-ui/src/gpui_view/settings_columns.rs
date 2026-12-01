//! 设置里的曲目列：可见性、顺序、自定义列格式。列宽沿用偏好里的既有值，暂不可改。

use std::collections::BTreeMap;

use gpui::prelude::*;
use gpui::{
    Context, Entity, FocusHandle, IntoElement, Role, SharedString, Subscription, Toggled, Window,
    div, px,
};

use crate::columns::ColumnField;
use crate::prefs::{ColumnPref, ColumnsPrefs, DEFAULT_CUSTOM_FORMAT, UiPreferences};

use super::GpuiView;
use super::settings::{
    FocusBounds, record_children_bounds, settings_button, settings_section_title, settings_toggle,
};
use super::text_input::{Cancelled, Submitted, TextInput};
use super::theme::{CAPTION_SIZE, LABEL_SIZE, Palette, RADIUS_M, SPACE_S, SPACE_XS, color};

const PANEL_ID: &str = "albums";

pub(crate) struct ColumnSettingsState {
    focus_fields: BTreeMap<String, ColumnFocus>,
    custom_input: Entity<TextInput>,
    custom_committed: String,
    custom_error: Option<String>,
    focus_custom_toggle: FocusHandle,
    focus_custom_apply: FocusHandle,
    _subs: [Subscription; 2],
}

pub(crate) struct ColumnFocus {
    toggle: FocusHandle,
    up: FocusHandle,
    down: FocusHandle,
}

impl ColumnSettingsState {
    pub(crate) fn new(palette: Palette, cx: &mut Context<GpuiView>) -> Self {
        let focus_fields = {
            let handle = || cx.focus_handle().tab_stop(true);
            let mut focus_fields = BTreeMap::new();
            for field in ColumnField::BUILTIN
                .into_iter()
                .chain([ColumnField::Custom])
            {
                focus_fields.insert(
                    field.as_str().to_owned(),
                    ColumnFocus {
                        toggle: handle(),
                        up: handle(),
                        down: handle(),
                    },
                );
            }
            focus_fields
        };
        let custom_input = cx.new(|cx| {
            TextInput::field(
                "settings-custom-format",
                DEFAULT_CUSTOM_FORMAT,
                "",
                "自定义列格式",
                palette,
                cx,
            )
        });
        let submit = cx.subscribe(&custom_input, |view, _, _: &Submitted, cx| {
            view.settings_submit_custom_format(cx)
        });
        let cancel = cx.subscribe(&custom_input, |view, _, _: &Cancelled, cx| {
            view.settings_cancel_custom_format(cx)
        });
        Self {
            focus_fields,
            custom_input,
            custom_committed: DEFAULT_CUSTOM_FORMAT.to_owned(),
            custom_error: None,
            focus_custom_toggle: cx.focus_handle().tab_stop(true),
            focus_custom_apply: cx.focus_handle().tab_stop(true),
            _subs: [submit, cancel],
        }
    }

    pub(crate) fn set_palette(&mut self, palette: Palette, cx: &mut Context<GpuiView>) {
        self.custom_input
            .update(cx, |input, cx| input.set_palette(palette, cx));
    }

    pub(crate) fn reset(&mut self, prefs: &UiPreferences, cx: &mut Context<GpuiView>) {
        let format = prefs.columns.custom_format().to_owned();
        self.custom_input
            .update(cx, |input, cx| input.set_text(format.clone(), cx));
        self.custom_committed = format;
        self.custom_error = None;
    }

    pub(crate) fn field_composing(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        let input = self.custom_input.read(cx);
        input.focus_handle().is_focused(window) && input.is_composing()
    }

    pub(crate) fn focus_order(
        &self,
        columns: &ColumnsPrefs,
        cx: &Context<GpuiView>,
    ) -> Vec<FocusHandle> {
        let mut order = Vec::new();
        for column in columns.columns_for(PANEL_ID) {
            let Some(focus) = self.focus_fields.get(&column.field) else {
                continue;
            };
            order.push(focus.toggle.clone());
            order.push(focus.up.clone());
            order.push(focus.down.clone());
        }
        order.push(self.focus_custom_toggle.clone());
        order.push(self.custom_input.read(cx).focus_handle().clone());
        order.push(self.focus_custom_apply.clone());
        order
    }
}

impl GpuiView {
    fn settings_toggle_column(&mut self, field: &str, cx: &mut Context<Self>) {
        let mut columns = self.prefs.columns.columns_for(PANEL_ID);
        let Some(column) = columns.iter_mut().find(|column| column.field == field) else {
            return;
        };
        if field == ColumnField::Title.as_str() {
            return;
        }
        column.visible = !column.visible;
        self.prefs.columns.set_columns(PANEL_ID, columns);
        self.prefs.columns.validate();
        self.commit_prefs(cx);
    }

    fn settings_move_column(&mut self, field: &str, delta: isize, cx: &mut Context<Self>) {
        let mut columns = self.prefs.columns.columns_for(PANEL_ID);
        let Some(index) = columns.iter().position(|column| column.field == field) else {
            return;
        };
        let target = index as isize + delta;
        if target < 0 || target as usize >= columns.len() {
            return;
        }
        columns.swap(index, target as usize);
        self.prefs.columns.set_columns(PANEL_ID, columns);
        self.prefs.columns.validate();
        self.commit_prefs(cx);
    }

    fn settings_toggle_custom(&mut self, cx: &mut Context<Self>) {
        self.prefs.columns.show_custom = !self.prefs.columns.show_custom;
        self.commit_prefs(cx);
    }

    fn settings_submit_custom_format(&mut self, cx: &mut Context<Self>) {
        let text = self
            .settings
            .columns
            .custom_input
            .read(cx)
            .text()
            .to_owned();
        if let Err(error) = fb_core::title_format::validate(&text) {
            self.settings.columns.custom_error = Some(format!("格式错误：{}", error.message));
            cx.notify();
            return;
        }
        if text == self.settings.columns.custom_committed {
            self.settings.columns.custom_error = None;
            cx.notify();
            return;
        }
        self.prefs.columns.custom_format = text;
        self.prefs.columns.validate();
        let normalized = self.prefs.columns.custom_format().to_owned();
        self.settings
            .columns
            .custom_input
            .update(cx, |input, cx| input.set_text(normalized.clone(), cx));
        self.settings.columns.custom_committed = normalized;
        self.settings.columns.custom_error = None;
        self.commit_prefs(cx);
    }

    fn settings_cancel_custom_format(&mut self, cx: &mut Context<Self>) {
        let committed = self.settings.columns.custom_committed.clone();
        self.settings
            .columns
            .custom_input
            .update(cx, |input, cx| input.set_text(committed, cx));
        self.settings.columns.custom_error = None;
        cx.notify();
    }

    pub(crate) fn render_columns_settings(
        &mut self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = *p;
        let columns: Vec<ColumnPref> = self.prefs.columns.columns_for(PANEL_ID);
        let show_custom = self.prefs.columns.show_custom;
        let error = self.settings.columns.custom_error.clone();
        let custom_focus = self
            .settings
            .columns
            .custom_input
            .read(cx)
            .focus_handle()
            .clone();
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_XS))
            .child(settings_section_title("列", &p))
            .child(
                div()
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child("面板：本地曲目；这里调整显示、顺序与自定义列。"),
            );

        for (index, column) in columns.iter().enumerate() {
            let Some(field) = ColumnField::parse(&column.field) else {
                continue;
            };
            let Some(focus) = self.settings.columns.focus_fields.get(field.as_str()) else {
                continue;
            };
            let locked = field == ColumnField::Title;
            let visible = column.visible || locked;
            let field_name = field.as_str();
            let field_owned = field_name.to_owned();
            let action_label = if locked {
                "固定"
            } else if visible {
                "隐藏"
            } else {
                "显示"
            };
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .h(px(28.))
                    .child(
                        div()
                            .w(px(84.))
                            .flex_none()
                            .truncate()
                            .text_size(px(LABEL_SIZE))
                            .child(field.label()),
                    )
                    .child(column_button(
                        ("settings-col-visible", index),
                        format!("settings-col-visible-{field_name}"),
                        action_label,
                        if locked {
                            format!("{}列固定显示", field.label())
                        } else {
                            format!("{}{}列", action_label, field.label())
                        },
                        !locked,
                        true,
                        visible,
                        &focus.toggle,
                        &self.settings.bounds,
                        &p,
                        cx,
                        {
                            let field = field_owned.clone();
                            move |this, cx| this.settings_toggle_column(&field, cx)
                        },
                    ))
                    .child(column_button(
                        ("settings-col-up", index),
                        format!("settings-col-up-{field_name}"),
                        "↑",
                        format!("上移{}列", field.label()),
                        index > 0,
                        false,
                        false,
                        &focus.up,
                        &self.settings.bounds,
                        &p,
                        cx,
                        {
                            let field = field_owned.clone();
                            move |this, cx| this.settings_move_column(&field, -1, cx)
                        },
                    ))
                    .child(column_button(
                        ("settings-col-down", index),
                        format!("settings-col-down-{field_name}"),
                        "↓",
                        format!("下移{}列", field.label()),
                        index + 1 < columns.len(),
                        false,
                        false,
                        &focus.down,
                        &self.settings.bounds,
                        &p,
                        cx,
                        move |this, cx| this.settings_move_column(&field_owned, 1, cx),
                    )),
            );
        }

        body = body
            .child(settings_toggle(
                "settings-custom-visible",
                "自定义列",
                show_custom,
                &self.settings.columns.focus_custom_toggle,
                &self.settings.bounds,
                &p,
                cx,
                |this, cx| this.settings_toggle_custom(cx),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(30.))
                            .on_children_prepainted(record_children_bounds(
                                &self.settings.bounds,
                                &custom_focus,
                            ))
                            .child(self.settings.columns.custom_input.clone()),
                    )
                    .child(settings_button(
                        "settings-custom-apply",
                        "应用格式",
                        true,
                        &self.settings.columns.focus_custom_apply,
                        &self.settings.bounds,
                        &p,
                        cx,
                        |this, _window, cx| this.settings_submit_custom_format(cx),
                    )),
            );
        if let Some(error) = error {
            body = body.child(
                div()
                    .id("settings-custom-error")
                    .debug_selector(|| "settings-custom-error".into())
                    .role(Role::Alert)
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.error))
                    .child(error),
            );
        }
        body.child(
            div()
                .text_size(px(CAPTION_SIZE))
                .text_color(color(p.on_surface_variant))
                .child("标题列不能隐藏；格式示例：%artist% - %title%"),
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn column_button(
    id: impl Into<gpui::ElementId>,
    debug: impl Into<SharedString>,
    label: &'static str,
    aria_label: String,
    enabled: bool,
    is_toggle: bool,
    selected: bool,
    focus: &FocusHandle,
    bounds: &FocusBounds,
    p: &Palette,
    cx: &Context<GpuiView>,
    on_click: impl Fn(&mut GpuiView, &mut Context<GpuiView>) + 'static,
) -> impl IntoElement {
    let debug = debug.into();
    div()
        .on_children_prepainted(record_children_bounds(bounds, focus))
        .id(id)
        .debug_selector(move || debug.to_string())
        .track_focus(focus)
        .role(if is_toggle {
            Role::CheckBox
        } else {
            Role::Button
        })
        .aria_label(aria_label)
        .when(is_toggle, |el| {
            el.aria_toggled(if selected {
                Toggled::True
            } else {
                Toggled::False
            })
        })
        .h(px(26.))
        .px(px(SPACE_S))
        .flex_none()
        .flex()
        .items_center()
        .rounded(px(RADIUS_M))
        .text_size(px(CAPTION_SIZE))
        .when(enabled, |el| {
            el.bg(color(p.surface_container))
                .text_color(color(p.on_surface))
                .cursor_pointer()
                .hover(|style| style.bg(color(p.surface_container_high)))
        })
        .when(!enabled, |el| {
            el.text_color(color(p.on_surface_variant).opacity(0.5))
        })
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, _, cx| {
            if enabled {
                on_click(this, cx);
            }
        }))
        .child(label)
}
