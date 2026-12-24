//! 网络电台：添加表单 + 站点列表。
//!
//! 只发 [`UiAction::AddRadioStation`] / `PlayRadioStation` / `RemoveRadioStation`；
//! URL 的最终校验、去重、播放与落盘都由宿主完成。电台按 URL（+名称）确认身份后
//! 再换算当前 index，避免列表重排后按钮操作到另一台。

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, Entity, FocusHandle, IntoElement, Role, SharedString, Subscription,
    Window, div, px,
};

use crate::model::{RadioStationItem, UiAction};

use super::glyphs::{Glyph, icon};
use super::text_input::{Submitted, TextInput};
use super::theme::{
    BODY_SIZE, CAPTION_SIZE, LABEL_SIZE, Palette, RADIUS_M, SPACE_M, SPACE_S, SPACE_XS, color,
};
use super::{GpuiView, section_label};

pub(crate) struct RadioState {
    pub(crate) name: Entity<TextInput>,
    pub(crate) url: Entity<TextInput>,
    focus_add: FocusHandle,
    /// 行内按钮按稳定 (name, url) 缓存焦点句柄。
    focuses: HashMap<(String, String), RowFocus>,
    /// 用户点过添加/按过 Enter 但输入不完整；用于显示本地反馈。
    attempted: bool,
    _subs: [Subscription; 2],
}

struct RowFocus {
    play: FocusHandle,
    remove: FocusHandle,
}

impl RadioState {
    pub(crate) fn new(palette: Palette, cx: &mut Context<GpuiView>) -> Self {
        let name = cx
            .new(|cx| TextInput::field("radio-name", "例如 深夜电台", "", "电台名称", palette, cx));
        let url = cx.new(|cx| {
            TextInput::field(
                "radio-url",
                "https://example.com/stream.mp3",
                "",
                "电台 HTTP(S) 流地址",
                palette,
                cx,
            )
        });
        let name_submit = cx.subscribe(&name, |view, _, _: &Submitted, cx| view.radio_submit(cx));
        let url_submit = cx.subscribe(&url, |view, _, _: &Submitted, cx| view.radio_submit(cx));
        Self {
            name,
            url,
            focus_add: cx.focus_handle().tab_stop(true),
            focuses: HashMap::new(),
            attempted: false,
            _subs: [name_submit, url_submit],
        }
    }

    pub(crate) fn set_palette(&mut self, palette: Palette, cx: &mut Context<GpuiView>) {
        self.name
            .update(cx, |input, cx| input.set_palette(palette, cx));
        self.url
            .update(cx, |input, cx| input.set_palette(palette, cx));
    }

    pub(crate) fn input_focused(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        self.name.read(cx).focus_handle().is_focused(window)
            || self.url.read(cx).focus_handle().is_focused(window)
    }

    pub(crate) fn composing(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        let name = self.name.read(cx);
        let url = self.url.read(cx);
        (name.is_composing() && name.focus_handle().is_focused(window))
            || (url.is_composing() && url.focus_handle().is_focused(window))
    }

    /// 电台按钮获得焦点时，无修饰 Space/Enter 归按钮自身激活。
    pub(crate) fn button_focused(&self, window: &Window) -> bool {
        self.focus_add.is_focused(window)
            || self
                .focuses
                .values()
                .any(|row| row.play.is_focused(window) || row.remove.is_focused(window))
    }

    fn focus_for(
        &mut self,
        name: &str,
        url: &str,
        cx: &mut Context<GpuiView>,
    ) -> (FocusHandle, FocusHandle) {
        let entry = self
            .focuses
            .entry((name.to_owned(), url.to_owned()))
            .or_insert_with(|| RowFocus {
                play: cx.focus_handle().tab_stop(true),
                remove: cx.focus_handle().tab_stop(true),
            });
        (entry.play.clone(), entry.remove.clone())
    }
}

impl GpuiView {
    /// 添加按钮与 Enter 共用：本地只 trim + 校验 http(s)，重复/落盘交给宿主。
    pub(crate) fn radio_submit(&mut self, cx: &mut Context<Self>) {
        let name = self.radio.name.read(cx).text().trim().to_owned();
        let url = self.radio.url.read(cx).text().trim().to_owned();
        if name.is_empty() || !is_http_url(&url) {
            self.radio.attempted = true;
            cx.notify();
            return;
        }
        self.radio.attempted = false;
        self.emit_action(cx, UiAction::AddRadioStation { name, url });
        self.radio
            .name
            .update(cx, |input, cx| input.set_text("", cx));
        self.radio
            .url
            .update(cx, |input, cx| input.set_text("", cx));
        cx.notify();
    }

    fn radio_play(&mut self, name: String, url: String, cx: &mut Context<Self>) {
        let Some(index) = self
            .model
            .radio_stations
            .iter()
            .position(|station| station.name == name && station.url == url)
        else {
            return;
        };
        self.emit_action(cx, UiAction::PlayRadioStation(index));
    }

    fn radio_remove(&mut self, name: String, url: String, cx: &mut Context<Self>) {
        let Some(index) = self
            .model
            .radio_stations
            .iter()
            .position(|station| station.name == name && station.url == url)
        else {
            return;
        };
        self.emit_action(cx, UiAction::RemoveRadioStation(index));
    }

    /// 来源页里的网络电台小节：表单 + 真实 status/error + 站点列表。
    pub(crate) fn render_radio_section(&mut self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let p = *p;
        let raw_name = self.radio.name.read(cx).text().to_owned();
        let raw_url = self.radio.url.read(cx).text().to_owned();
        let name = raw_name.trim().to_owned();
        let url = raw_url.trim().to_owned();
        let url_ok = is_http_url(&url);
        let attempted = self.radio.attempted;
        let stations: Vec<RadioStationItem> = self.model.radio_stations.clone();
        let playing = self.model.playback.status.is_playing();
        let status = self
            .model
            .status
            .clone()
            .filter(|text| !text.trim().is_empty());
        let name_input = self.radio.name.clone();
        let url_input = self.radio.url.clone();
        let add_focus = self.radio.focus_add.clone();

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_XS))
            .child(section_label("网络电台", &p));
        if stations.is_empty() {
            body = body.child(
                div()
                    .debug_selector(|| "radio-empty".into())
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(
                        "添加 HTTP(S) 音频流地址；支持 MP3/AAC/OGG/FLAC 等单流及 PLS/M3U 列表，不支持 HLS 与 seek。",
                    ),
            );
        }
        body = body
            .child(field_label("名称", &p))
            .child(div().h(px(34.)).w_full().child(name_input))
            .child(field_label("URL", &p))
            .child(div().h(px(34.)).w_full().child(url_input));

        if !url.is_empty() && !url_ok {
            body = body.child(
                div()
                    .id("radio-url-error")
                    .debug_selector(|| "radio-url-error".into())
                    .role(Role::Alert)
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.error))
                    .child("URL 需以 http:// 或 https:// 开头。"),
            );
        }
        if attempted && name.is_empty() {
            body = body.child(
                div()
                    .id("radio-error-name")
                    .debug_selector(|| "radio-error-name".into())
                    .role(Role::Alert)
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.error))
                    .child("请填写电台名称。"),
            );
        }
        if attempted && url.is_empty() {
            body = body.child(
                div()
                    .id("radio-error-url")
                    .debug_selector(|| "radio-error-url".into())
                    .role(Role::Alert)
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.error))
                    .child("请填写 HTTP(S) 流地址。"),
            );
        }

        body = body.child(
            div()
                .flex()
                .justify_end()
                .pt(px(SPACE_XS))
                .child(action_button(
                    "radio-add",
                    "添加",
                    true,
                    &add_focus,
                    &p,
                    cx,
                    |this, _window, cx| this.radio_submit(cx),
                )),
        );

        if let Some(status) = status {
            let text = SharedString::from(status.clone());
            body = body.child(
                div()
                    .debug_selector(move || format!("radio-status-{text}"))
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(status),
            );
        }

        if !stations.is_empty() {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_XS))
                    .mt(px(SPACE_XS))
                    .children(stations.iter().map(|station| {
                        let name = station.name.clone();
                        let url = station.url.clone();
                        let is_playing = playing && self.model.playback.title == name;
                        let (play_focus, remove_focus) = self.radio.focus_for(&name, &url, cx);
                        radio_row(&name, &url, is_playing, &play_focus, &remove_focus, &p, cx)
                    })),
            );
        }

        body
    }
}

fn radio_row(
    name: &str,
    url: &str,
    playing: bool,
    play_focus: &FocusHandle,
    remove_focus: &FocusHandle,
    p: &Palette,
    cx: &Context<GpuiView>,
) -> AnyElement {
    let debug_row = format!("radio-row-{url}");
    let debug_row_id = debug_row.clone();
    // 可见文本固定，完整名称放 aria；长名称由主列截断，按钮始终留在行内。
    let play_aria = if playing {
        format!("正在播放电台：{name}")
    } else {
        format!("播放电台：{name}")
    };
    let remove_aria = format!("移除电台：{name}");
    let play_debug = format!("radio-play-{url}");
    let remove_debug = format!("radio-remove-{url}");
    let click_name = name.to_owned();
    let click_url = url.to_owned();
    let remove_name = name.to_owned();
    let remove_url = url.to_owned();
    div()
        .id(debug_row_id)
        .debug_selector(move || debug_row.clone())
        .role(Role::Group)
        .aria_label(SharedString::from(format!("{name}，{url}")))
        .min_h(px(56.))
        .w_full()
        .flex()
        .items_center()
        .gap(px(SPACE_M))
        .px(px(SPACE_S))
        .py(px(SPACE_XS))
        .rounded(px(RADIUS_M))
        .when(playing, |el| el.bg(color(p.surface_container)))
        .child(
            div()
                .size(px(32.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(SPACE_XS))
                .bg(color(if playing {
                    p.primary_container
                } else {
                    p.surface_container_high
                }))
                .child(icon(
                    Glyph::Remote,
                    16.0,
                    color(if playing {
                        p.on_primary_container
                    } else {
                        p.on_surface_variant
                    }),
                )),
        )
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
                        .text_color(color(if playing { p.primary } else { p.on_surface }))
                        .child(name.to_owned()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(CAPTION_SIZE))
                        .text_color(color(p.on_surface_variant))
                        .child(url.to_owned()),
                ),
        )
        .child(row_button(
            play_debug,
            "播放",
            play_aria,
            true,
            play_focus,
            p,
            cx,
            move |this, _window, cx| {
                this.radio_play(click_name.clone(), click_url.clone(), cx);
            },
        ))
        .child(row_button(
            remove_debug,
            "移除",
            remove_aria,
            false,
            remove_focus,
            p,
            cx,
            move |this, _window, cx| {
                this.radio_remove(remove_name.clone(), remove_url.clone(), cx);
            },
        ))
        .into_any_element()
}

fn is_http_url(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn field_label(text: &'static str, p: &Palette) -> Div {
    div()
        .text_size(px(CAPTION_SIZE))
        .text_color(color(p.on_surface_variant))
        .child(text)
}

#[allow(clippy::too_many_arguments)]
fn action_button(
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

#[allow(clippy::too_many_arguments)]
fn row_button(
    debug: String,
    label: &'static str,
    aria: String,
    tonal: bool,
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
        .aria_label(SharedString::from(aria))
        .h(px(26.))
        .px(px(SPACE_S))
        .flex_none()
        .flex()
        .items_center()
        .rounded_full()
        .cursor_pointer()
        .text_size(px(CAPTION_SIZE))
        .when(tonal, |el| {
            el.bg(color(p.secondary_container))
                .text_color(color(p.on_secondary_container))
                .hover(|style| style.bg(color(p.surface_container_highest)))
        })
        .when(!tonal, |el| {
            el.text_color(color(p.error))
                .hover(|style| style.bg(color(p.surface_container_highest)))
        })
        .focus_visible(|style| style.border_2().border_color(color(p.primary)))
        .on_click(cx.listener(move |this, _, window, cx| on_click(this, window, cx)))
        .child(label)
}
