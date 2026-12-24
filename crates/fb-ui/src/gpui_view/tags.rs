//! 标签编辑模态：七个字段 + 保存 / 恢复备份（二次确认）。
//!
//! 只发 [`UiAction::UpdateTags`] / [`UiAction::RestoreTags`]；写文件、备份与重扫由宿主完成。

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, Entity, FocusHandle, IntoElement, MouseButton, Role, Subscription,
    Window, div, px,
};

use crate::model::{TagEditItem, TrackItem, UiAction};

use super::GpuiView;
use super::playlists::{action_button, field_label};
use super::text_input::{Cancelled, Submitted, TextChanged, TextInput};
use super::theme::{
    CAPTION_SIZE, HEADLINE_SIZE, Palette, RADIUS_L, SPACE_M, SPACE_S, SPACE_XL, SPACE_XS, color,
};

/// 字段顺序同时是 Tab 顺序：前四个是文本，后三个是数字。
const FIELDS: [(&str, &str); 7] = [
    ("tag-title", "标题"),
    ("tag-artist", "艺术家"),
    ("tag-album", "专辑"),
    ("tag-album-artist", "专辑艺术家"),
    ("tag-track-no", "音轨号"),
    ("tag-disc-no", "碟号"),
    ("tag-year", "年份"),
];

pub(crate) struct TagsState {
    /// 正在编辑的曲目 id；空表示对话框关闭。
    tracks: Vec<String>,
    fields: [Entity<TextInput>; 7],
    /// 打开时各字段的内容；批量编辑只写改动过的字段。
    initial: [String; 7],
    confirm_restore: bool,
    focus_restore: FocusHandle,
    focus_confirm: FocusHandle,
    focus_keep: FocusHandle,
    focus_cancel: FocusHandle,
    focus_save: FocusHandle,
    return_focus: Option<FocusHandle>,
    _subs: Vec<Subscription>,
}

impl TagsState {
    pub(crate) fn new(palette: Palette, cx: &mut Context<GpuiView>) -> Self {
        let fields =
            FIELDS.map(|(id, label)| cx.new(|cx| TextInput::field(id, "", "", label, palette, cx)));
        let mut subs = Vec::with_capacity(fields.len() * 3);
        for field in &fields {
            subs.push(cx.subscribe(field, |view, _, _: &Submitted, cx| view.tag_save(cx)));
            subs.push(cx.subscribe(field, |view, _, _: &Cancelled, cx| view.close_tag_edit(cx)));
            subs.push(cx.subscribe(field, |_, _, _: &TextChanged, cx| cx.notify()));
        }
        let handle = || cx.focus_handle().tab_stop(true);
        Self {
            tracks: Vec::new(),
            fields,
            initial: Default::default(),
            confirm_restore: false,
            focus_restore: handle(),
            focus_confirm: handle(),
            focus_keep: handle(),
            focus_cancel: handle(),
            focus_save: handle(),
            return_focus: None,
            _subs: subs,
        }
    }

    pub(crate) fn open(&self) -> bool {
        !self.tracks.is_empty()
    }

    pub(crate) fn composing(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        self.fields.iter().any(|field| {
            let field = field.read(cx);
            field.is_composing() && field.focus_handle().is_focused(window)
        })
    }

    fn text(&self, index: usize, cx: &Context<GpuiView>) -> String {
        self.fields[index].read(cx).text().trim().to_owned()
    }

    fn batch(&self) -> bool {
        self.tracks.len() > 1
    }

    /// 数字字段不合法时返回 `None`。`Some("")` 清除文本字段，`None` 不改动。
    fn edit(&self, cx: &Context<GpuiView>) -> Option<TagEditItem> {
        let text = |index: usize| {
            let text = self.text(index, cx);
            (!self.batch() || text != self.initial[index]).then_some(text)
        };
        let number = |index: usize| match text(index) {
            Some(text) => parse_optional_u32(&text),
            None => Ok(None),
        };
        Some(TagEditItem {
            title: text(0),
            artist: text(1),
            album: text(2),
            album_artist: text(3),
            track_no: number(4).ok()?,
            disc_no: number(5).ok()?,
            year: number(6).ok()?,
        })
    }

    fn focus_order(&self, cx: &Context<GpuiView>) -> Vec<FocusHandle> {
        let mut order: Vec<FocusHandle> = self
            .fields
            .iter()
            .map(|field| field.read(cx).focus_handle().clone())
            .collect();
        if self.batch() {
            // 批量编辑没有“恢复备份”。
        } else if self.confirm_restore {
            order.extend([self.focus_confirm.clone(), self.focus_keep.clone()]);
        } else {
            order.push(self.focus_restore.clone());
        }
        order.extend([self.focus_cancel.clone(), self.focus_save.clone()]);
        order
    }
}

/// 与 [`FIELDS`] 同序的当前值。
fn field_values(track: &TrackItem) -> [String; 7] {
    let number = |value: Option<u32>| value.map(|v| v.to_string()).unwrap_or_default();
    [
        track.title.clone(),
        track.artist.clone(),
        track.album.clone(),
        track.album_artist.clone().unwrap_or_default(),
        number((track.no != 0).then_some(track.no)),
        number(track.disc_no),
        number(track.year),
    ]
}

/// 空输入 = 未设置；非空必须是整数。
fn parse_optional_u32(text: &str) -> Result<Option<u32>, std::num::ParseIntError> {
    if text.is_empty() {
        Ok(None)
    } else {
        text.parse().map(Some)
    }
}

impl GpuiView {
    pub(crate) fn playing_track(&self) -> Option<&TrackItem> {
        let id = self.model.playback.track_id.as_deref()?;
        self.model.tracks.iter().find(|track| track.id == id)
    }

    /// 曲目可能正好在扫描中消失：一首都找不到就不打开。
    pub(crate) fn open_tag_edit(
        &mut self,
        track_ids: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let wanted: HashSet<&str> = track_ids.iter().map(String::as_str).collect();
        let tracks: Vec<&TrackItem> = self
            .model
            .tracks
            .iter()
            .filter(|track| wanted.contains(track.id.as_str()))
            .collect();
        let Some((first, rest)) = tracks.split_first() else {
            return;
        };
        let mut values = field_values(first).map(Some);
        for track in rest {
            for (value, other) in values.iter_mut().zip(field_values(track)) {
                if value.as_ref() != Some(&other) {
                    *value = None;
                }
            }
        }
        let ids = tracks.iter().map(|track| track.id.clone()).collect();
        let palette = self.palette();
        for (index, value) in values.into_iter().enumerate() {
            let hint = if value.is_none() {
                "（多个值）"
            } else {
                ""
            };
            let value = value.unwrap_or_default();
            self.tags.initial[index] = value.trim().to_owned();
            self.tags.fields[index].update(cx, |input, cx| {
                input.set_palette(palette, cx);
                input.set_placeholder(hint);
                input.set_text(value, cx);
            });
        }
        self.tags.tracks = ids;
        self.tags.confirm_restore = false;
        self.tags.return_focus = window.focused(cx);
        let first = self.tags.fields[0].read(cx).focus_handle().clone();
        window.focus(&first, cx);
        cx.notify();
    }

    /// 订阅路径没有 `Window`，统一把恢复焦点留给下一帧渲染。
    pub(crate) fn close_tag_edit(&mut self, cx: &mut Context<Self>) {
        if !self.tags.open() {
            return;
        }
        self.tags.tracks.clear();
        self.tags.confirm_restore = false;
        let restore = self.tags.return_focus.take();
        self.playlists
            .set_restore_focus(restore.unwrap_or_else(|| self.focus.root.clone()));
        cx.notify();
    }

    fn tag_save(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.tags.edit(cx) else {
            return;
        };
        let tracks = self.tags.tracks.clone();
        // 批量编辑时一个字段都没改，就没有要写的。
        if !tracks.is_empty() && edit != TagEditItem::default() {
            self.emit_action(cx, UiAction::UpdateTags { tracks, edit });
        }
        self.close_tag_edit(cx);
    }

    fn tag_restore(&mut self, cx: &mut Context<Self>) {
        let Some(track) = self.tags.tracks.first().cloned() else {
            return;
        };
        self.emit_action(cx, UiAction::RestoreTags(track));
        self.close_tag_edit(cx);
    }

    fn set_restore_confirm(&mut self, confirm: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.tags.confirm_restore = confirm;
        // 触发按钮会换掉；默认落在“不恢复”，避免连按 Enter 直接覆盖标签。
        let target = if confirm {
            &self.tags.focus_keep
        } else {
            &self.tags.focus_restore
        };
        window.focus(target, cx);
        cx.notify();
    }

    pub(crate) fn tag_focus_cycle(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        backward: bool,
    ) {
        let order = self.tags.focus_order(cx);
        super::cycle_focus(&order, window, cx, backward);
    }

    pub(crate) fn render_tag_dialog(
        &mut self,
        window: &Window,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *p;
        let viewport = window.viewport_size();
        let width = (viewport.width.as_f32() - 96.0).clamp(320.0, 480.0);
        let max_height = (viewport.height.as_f32() - 48.0).max(240.0);
        let valid = self.tags.edit(cx).is_some();
        let state = &self.tags;
        let title = if state.batch() {
            format!("编辑 {} 首的标签", state.tracks.len())
        } else {
            "编辑标签".to_owned()
        };
        let labelled = |index: usize| -> Div {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(SPACE_XS))
                .child(field_label(FIELDS[index].1, &p))
                .child(div().h(px(34.)).w_full().child(state.fields[index].clone()))
        };
        let note = |text: &'static str, tint: u32| {
            div()
                .text_size(px(CAPTION_SIZE))
                .text_color(color(tint))
                .child(text)
        };

        let mut panel = div()
            .id("tag-dialog")
            .debug_selector(|| "tag-dialog".into())
            .role(Role::Dialog)
            .aria_label("编辑标签")
            .w(px(width))
            .max_h(px(max_height))
            .overflow_y_scroll()
            .rounded(px(RADIUS_L))
            .bg(color(p.surface_container_high))
            .border_1()
            .border_color(color(p.outline_variant))
            .p(px(SPACE_XL))
            .flex()
            .flex_col()
            .gap(px(SPACE_S))
            .occlude()
            .child(div().text_size(px(HEADLINE_SIZE)).child(title))
            .child(note(
                if state.batch() {
                    "只写入改动过的字段，其余保持各曲目原样。首次写入前自动备份每个文件。"
                } else {
                    "保存会写回音频文件；首次写入前自动备份，可随时恢复。数字留空表示不改动。"
                },
                p.on_surface_variant,
            ))
            .children((0..4).map(labelled))
            .child(div().flex().gap(px(SPACE_M)).children((4..7).map(labelled)));
        if !valid {
            panel = panel.child(
                note("音轨号、碟号和年份必须是整数，或留空。", p.error)
                    .debug_selector(|| "tag-number-error".into()),
            );
        }
        if state.confirm_restore {
            panel = panel
                .child(note("恢复备份会覆盖当前标签，确定继续？", p.error))
                .child(
                    div()
                        .flex()
                        .gap(px(SPACE_S))
                        .child(action_button(
                            "tag-restore-confirm",
                            "确认恢复",
                            true,
                            &state.focus_confirm,
                            &p,
                            cx,
                            |this, _, cx| this.tag_restore(cx),
                        ))
                        .child(action_button(
                            "tag-restore-keep",
                            "暂不恢复",
                            true,
                            &state.focus_keep,
                            &p,
                            cx,
                            |this, window, cx| this.set_restore_confirm(false, window, cx),
                        )),
                );
        }
        let mut footer = div().flex().gap(px(SPACE_S)).pt(px(SPACE_XS));
        if !state.batch() && !state.confirm_restore {
            footer = footer.child(action_button(
                "tag-restore",
                "恢复备份",
                true,
                &state.focus_restore,
                &p,
                cx,
                |this, window, cx| this.set_restore_confirm(true, window, cx),
            ));
        }
        footer = footer
            .child(div().flex_1())
            .child(action_button(
                "tag-cancel",
                "取消",
                true,
                &state.focus_cancel,
                &p,
                cx,
                |this, _, cx| this.close_tag_edit(cx),
            ))
            .child(action_button(
                "tag-save",
                "保存",
                valid,
                &state.focus_save,
                &p,
                cx,
                |this, _, cx| this.tag_save(cx),
            ));

        div()
            .id("tag-dialog-overlay")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .child(
                div()
                    .id("tag-scrim")
                    .absolute()
                    .inset_0()
                    .bg(gpui::rgba(0x0000_0096))
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.close_tag_edit(cx)),
                    ),
            )
            .child(panel.child(footer))
            .into_any_element()
    }
}
