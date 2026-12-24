//! 设置里的播放输出：输出设备、ReplayGain、5 段 EQ、转换目标。
//!
//! EQ 拖动只改本地草稿，松手才发一次 `PreferencesChanged`；键盘每次按一下提交一次。

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Bounds, Context, FocusHandle, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, Pixels, Role, Window, canvas, div, px,
};

use crate::model::{OutputDeviceItem, UiAction, UiModel};
use crate::prefs::UiPreferences;

use super::settings::{
    record_focus_bounds_at, settings_button, settings_chip, settings_section_title, settings_toggle,
};
use super::theme::{CAPTION_SIZE, Palette, SPACE_S, SPACE_XS, color};
use super::{GpuiView, ViewAction};

const EQ_LABELS: [&str; 5] = ["60 Hz", "230 Hz", "910 Hz", "3.6 kHz", "14 kHz"];
const EQ_MIN: f32 = -12.0;
const EQ_MAX: f32 = 12.0;
const CONVERT_FORMATS: [(&str, &str); 4] = [
    ("flac", "FLAC 无损"),
    ("mp3", "MP3"),
    ("opus", "Opus"),
    ("wav", "WAV"),
];

pub(crate) struct AudioSettingsState {
    pub(crate) eq_drafts: [f32; 5],
    drag: Option<usize>,
    slider_bounds: Rc<RefCell<[Option<Bounds<Pixels>>; 5]>>,
    focus_refresh_devices: FocusHandle,
    /// 第 0 个是“系统默认”，其余与 [`device_choices`] 对应。
    focus_devices: Vec<FocusHandle>,
    focus_replaygain: FocusHandle,
    focus_eq_toggle: FocusHandle,
    focus_eq_reset: FocusHandle,
    focus_sliders: [FocusHandle; 5],
    focus_convert: [FocusHandle; 4],
}

impl AudioSettingsState {
    pub(crate) fn new(cx: &mut Context<GpuiView>) -> Self {
        let handle = || cx.focus_handle().tab_stop(true);
        Self {
            eq_drafts: [0.0; 5],
            drag: None,
            slider_bounds: Rc::new(RefCell::new([None; 5])),
            focus_refresh_devices: handle(),
            focus_devices: vec![handle()],
            focus_replaygain: handle(),
            focus_eq_toggle: handle(),
            focus_eq_reset: handle(),
            focus_sliders: std::array::from_fn(|_| handle()),
            focus_convert: std::array::from_fn(|_| handle()),
        }
    }

    pub(crate) fn reset(&mut self, prefs: &UiPreferences) {
        self.eq_drafts = prefs.eq_gains;
        self.drag = None;
    }

    pub(crate) fn drag_active(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn focus_order(&self) -> Vec<FocusHandle> {
        let mut order = vec![self.focus_refresh_devices.clone()];
        order.extend(self.focus_devices.iter().cloned());
        order.extend([
            self.focus_replaygain.clone(),
            self.focus_eq_toggle.clone(),
            self.focus_eq_reset.clone(),
        ]);
        order.extend(self.focus_sliders.iter().cloned());
        order.extend(self.focus_convert.iter().cloned());
        order
    }
}

impl GpuiView {
    pub(crate) fn cancel_eq_drag(&mut self, cx: &mut Context<Self>) {
        if self.settings.audio.drag.take().is_some()
            || self.settings.audio.eq_drafts != self.prefs.eq_gains
        {
            self.settings.audio.eq_drafts = self.prefs.eq_gains;
            cx.notify();
        }
    }

    pub(crate) fn settings_eq_pointer_move(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self.settings.audio.drag else {
            return false;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.cancel_eq_drag(cx);
            return true;
        }
        self.set_eq_from_pointer(index, event.position.x, cx);
        true
    }

    pub(crate) fn settings_eq_pointer_up(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.settings.audio.drag.take() else {
            return false;
        };
        let _ = index;
        if self.settings.audio.eq_drafts == self.prefs.eq_gains {
            self.settings.audio.eq_drafts = self.prefs.eq_gains;
            cx.notify();
            return true;
        }
        self.prefs.eq_gains = self.settings.audio.eq_drafts;
        self.prefs.validate();
        self.settings.audio.eq_drafts = self.prefs.eq_gains;
        self.commit_prefs(cx);
        true
    }

    fn set_eq_from_pointer(&mut self, index: usize, x: Pixels, cx: &mut Context<Self>) {
        let Some(bounds) = self.settings.audio.slider_bounds.borrow()[index] else {
            return;
        };
        let width = bounds.size.width.as_f32().max(1.0);
        let fraction = ((x - bounds.left()).as_f32() / width).clamp(0.0, 1.0);
        let value = ((EQ_MIN + fraction * (EQ_MAX - EQ_MIN)) * 2.0).round() / 2.0;
        if self.settings.audio.eq_drafts[index] != value {
            self.settings.audio.eq_drafts[index] = value;
            cx.notify();
        }
    }

    fn eq_slider_down(
        &mut self,
        index: usize,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.prefs.eq_enabled {
            return;
        }
        let handle = self.settings.audio.focus_sliders[index].clone();
        window.focus(&handle, cx);
        self.settings.audio.drag = Some(index);
        self.set_eq_from_pointer(index, event.position.x, cx);
        cx.notify();
    }

    fn eq_slider_key(
        &mut self,
        index: usize,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 鼠标拖动进行中忽略键盘提交，Esc/失焦仍走取消路径。
        if self.settings.audio.drag.is_some()
            || !self.prefs.eq_enabled
            || event.is_held
            || event.keystroke.modifiers.modified()
        {
            return;
        }
        let delta = match event.keystroke.key.as_str() {
            "left" => -0.5,
            "right" => 0.5,
            _ => return,
        };
        let value = (self.settings.audio.eq_drafts[index] + delta).clamp(EQ_MIN, EQ_MAX);
        if value == self.settings.audio.eq_drafts[index] {
            return;
        }
        self.settings.audio.eq_drafts[index] = value;
        self.prefs.eq_gains = self.settings.audio.eq_drafts;
        self.prefs.validate();
        self.settings.audio.eq_drafts = self.prefs.eq_gains;
        self.commit_prefs(cx);
    }

    fn render_output_devices(&mut self, p: &Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let choices = device_choices(&self.model);
        let focus = &mut self.settings.audio.focus_devices;
        focus.resize_with(choices.len() + 1, || cx.focus_handle().tab_stop(true));
        let selected = self.model.output_device.as_ref().map(|device| &device.id);
        let mut chips = div().flex().flex_wrap().gap(px(SPACE_XS));
        let default = OutputDeviceItem {
            id: String::new(),
            name: "系统默认".into(),
        };
        for (index, device) in std::iter::once(&default).chain(&choices).enumerate() {
            let id = (index > 0).then(|| device.id.clone());
            chips = chips.child(settings_chip(
                ("settings-output", index),
                format!("settings-output-{index}"),
                device.name.clone(),
                selected == id.as_ref(),
                &self.settings.audio.focus_devices[index],
                &self.settings.bounds,
                p,
                cx,
                move |_, cx| cx.emit(ViewAction(UiAction::SetOutputDevice(id.clone()))),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_XS))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child("输出设备"),
                    )
                    .child(settings_button(
                        "settings-output-refresh",
                        "刷新设备",
                        true,
                        &self.settings.audio.focus_refresh_devices,
                        &self.settings.bounds,
                        p,
                        cx,
                        |_, _window, cx| cx.emit(ViewAction(UiAction::RefreshOutputDevices)),
                    )),
            )
            .child(chips)
    }

    #[allow(clippy::needless_range_loop)]
    pub(crate) fn render_audio_settings(
        &mut self,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = *p;
        let replaygain = self.prefs.replaygain;
        let eq_enabled = self.prefs.eq_enabled;
        let convert_format = self.prefs.convert_format.clone();
        let mut body = div().flex().flex_col().gap(px(SPACE_S));
        body = body
            .child(settings_section_title("播放与输出", &p))
            .child(self.render_output_devices(&p, cx))
            .child(settings_toggle(
                "settings-replaygain",
                "应用 ReplayGain（有标签时）",
                replaygain,
                &self.settings.audio.focus_replaygain,
                &self.settings.bounds,
                &p,
                cx,
                |this, cx| {
                    this.prefs.replaygain = !this.prefs.replaygain;
                    this.commit_prefs(cx);
                },
            ))
            .child(settings_toggle(
                "settings-eq-enabled",
                "启用 5 段均衡器",
                eq_enabled,
                &self.settings.audio.focus_eq_toggle,
                &self.settings.bounds,
                &p,
                cx,
                |this, cx| {
                    this.prefs.eq_enabled = !this.prefs.eq_enabled;
                    this.commit_prefs(cx);
                },
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child("调整在松开滑杆后应用。"),
                    )
                    .child(settings_button(
                        "settings-eq-reset",
                        "重置 EQ",
                        self.prefs.eq_gains != [0.0; 5],
                        &self.settings.audio.focus_eq_reset,
                        &self.settings.bounds,
                        &p,
                        cx,
                        |this, _window, cx| {
                            if this.prefs.eq_gains != [0.0; 5] {
                                this.prefs.eq_gains = [0.0; 5];
                                this.settings.audio.eq_drafts = [0.0; 5];
                                this.commit_prefs(cx);
                            }
                        },
                    )),
            );

        for index in 0..5 {
            let slider_bounds = Rc::clone(&self.settings.audio.slider_bounds);
            let focus_bounds = Rc::clone(&self.settings.bounds);
            let value = self.settings.audio.eq_drafts[index];
            let focus = self.settings.audio.focus_sliders[index].clone();
            let focus_for_bounds = focus.clone();
            let fraction = (value - EQ_MIN) / (EQ_MAX - EQ_MIN);
            let value_text = format!("{value:+.1} dB");
            let slider = div()
                .id(("settings-eq", index))
                .debug_selector(move || format!("settings-eq-{index}"))
                .track_focus(&focus)
                .role(Role::Slider)
                .aria_label(format!("{} 增益", EQ_LABELS[index]))
                .aria_value(value_text.clone())
                .aria_numeric_value(value as f64)
                .aria_min_numeric_value(EQ_MIN as f64)
                .aria_max_numeric_value(EQ_MAX as f64)
                .aria_numeric_value_step(0.5)
                .flex_1()
                .h(px(24.))
                .cursor_pointer()
                .focus_visible(|style| style.border_2().border_color(color(p.primary)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event, window, cx| {
                        this.eq_slider_down(index, event, window, cx)
                    }),
                )
                .on_key_down(cx.listener(move |this, event, window, cx| {
                    this.eq_slider_key(index, event, window, cx)
                }))
                .child(
                    canvas(
                        move |bounds, _window, _cx| {
                            slider_bounds.borrow_mut()[index] = Some(bounds);
                            record_focus_bounds_at(&focus_bounds, &focus_for_bounds, bounds);
                            bounds
                        },
                        move |bounds, _, window, _cx| {
                            draw_eq_slider(window, bounds, fraction, eq_enabled, &p);
                        },
                    )
                    .size_full(),
                );
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .child(
                        div()
                            .w(px(54.))
                            .flex_none()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(if eq_enabled {
                                color(p.on_surface_variant)
                            } else {
                                color(p.on_surface_variant).opacity(0.5)
                            })
                            .child(EQ_LABELS[index]),
                    )
                    .child(slider)
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(if eq_enabled {
                                color(p.on_surface_variant)
                            } else {
                                color(p.on_surface_variant).opacity(0.5)
                            })
                            .child(value_text),
                    ),
            );
        }

        body = body
            .child(
                div()
                    .h(px(1.))
                    .w_full()
                    .my(px(SPACE_S))
                    .bg(color(p.outline_variant)),
            )
            .child(settings_section_title("转换", &p))
            .child(
                div().flex().items_center().gap(px(SPACE_XS)).children(
                    CONVERT_FORMATS
                        .into_iter()
                        .enumerate()
                        .map(|(index, (value, label))| {
                            settings_chip(
                                ("settings-convert", index),
                                format!("settings-convert-{index}"),
                                label,
                                convert_format == value,
                                &self.settings.audio.focus_convert[index],
                                &self.settings.bounds,
                                &p,
                                cx,
                                move |this, cx| {
                                    if this.prefs.convert_format != value {
                                        this.prefs.convert_format = value.to_owned();
                                        this.commit_prefs(cx);
                                    }
                                },
                            )
                        }),
                ),
            )
            .child(
                div()
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child("使用系统 ffmpeg，输出到选择的目录；已有同名文件会保留。"),
            );
        body
    }
}

/// 可选设备；已选但当前没接上的也列出来，免得看起来像没有选中任何设备。
fn device_choices(model: &UiModel) -> Vec<OutputDeviceItem> {
    let mut devices = model.output_devices.clone();
    if let Some(chosen) = &model.output_device
        && !devices.iter().any(|device| device.id == chosen.id)
    {
        devices.push(OutputDeviceItem {
            id: chosen.id.clone(),
            name: format!("{}（未连接）", chosen.name),
        });
    }
    devices
}

fn draw_eq_slider(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    fraction: f32,
    enabled: bool,
    p: &Palette,
) {
    let height = bounds.size.height.as_f32();
    let width = bounds.size.width.as_f32();
    let y = bounds.origin.y.as_f32() + height * 0.5 - 2.0;
    let track = Bounds::new(
        gpui::point(bounds.origin.x, px(y)),
        gpui::size(px(width), px(4.)),
    );
    window.paint_quad(gpui::fill(track, color(p.surface_container_highest)).corner_radii(px(2.)));
    let filled = (width * fraction.clamp(0.0, 1.0)).max(0.0);
    if filled > 0.0 {
        let fill = Bounds::new(
            gpui::point(bounds.origin.x, px(y)),
            gpui::size(px(filled), px(4.)),
        );
        window.paint_quad(
            gpui::fill(
                fill,
                if enabled {
                    color(p.primary)
                } else {
                    color(p.outline_variant)
                },
            )
            .corner_radii(px(2.)),
        );
    }
    let knob = Bounds::new(
        gpui::point(
            px(bounds.origin.x.as_f32() + filled - 5.),
            px(bounds.origin.y.as_f32() + height * 0.5 - 5.),
        ),
        gpui::size(px(10.), px(10.)),
    );
    window.paint_quad(
        gpui::fill(
            knob,
            if enabled {
                color(p.primary)
            } else {
                color(p.outline_variant)
            },
        )
        .corner_radii(px(5.)),
    );
}
