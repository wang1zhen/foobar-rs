//! 设置里的远程缓存和播放记录（ListenBrainz / Last.fm）。

use gpui::prelude::*;
use gpui::{Context, Div, Entity, FocusHandle, SharedString, Window, div, px};

use crate::model::{ScrobbleState, UiAction};

use super::settings::{
    record_children_bounds, settings_button, settings_chip, settings_section_title,
};
use super::text_input::{Submitted, TextInput};
use super::theme::{CAPTION_SIZE, LABEL_SIZE, Palette, SPACE_S, SPACE_XS, color};
use super::{GpuiView, ViewAction};

const GIB: u64 = 1 << 30;
const LIMITS: [u64; 5] = [GIB, 2 * GIB, 5 * GIB, 10 * GIB, 50 * GIB];

pub(crate) struct ServiceSettingsState {
    focus_limits: [FocusHandle; LIMITS.len()],
    focus_clear: FocusHandle,
    token: Entity<TextInput>,
    focus_listenbrainz: FocusHandle,
    lastfm_key: Entity<TextInput>,
    lastfm_secret: Entity<TextInput>,
    focus_lastfm: FocusHandle,
    focus_lastfm_cancel: FocusHandle,
    _subs: [gpui::Subscription; 3],
}

impl ServiceSettingsState {
    pub(crate) fn new(palette: Palette, cx: &mut Context<GpuiView>) -> Self {
        let token = cx.new(|cx| {
            TextInput::field_secret(
                "settings-listenbrainz-token",
                "用户令牌（listenbrainz.org/settings）",
                "ListenBrainz 用户令牌",
                palette,
                cx,
            )
        });
        let lastfm_key = cx.new(|cx| {
            TextInput::field(
                "settings-lastfm-key",
                "API key",
                "",
                "Last.fm API key",
                palette,
                cx,
            )
        });
        let lastfm_secret = cx.new(|cx| {
            TextInput::field_secret(
                "settings-lastfm-secret",
                "Shared secret",
                "Last.fm shared secret",
                palette,
                cx,
            )
        });
        let subs = [
            cx.subscribe(&token, |view, _, _: &Submitted, cx| {
                view.connect_listenbrainz(cx);
            }),
            cx.subscribe(&lastfm_key, |view, _, _: &Submitted, cx| {
                view.authorize_lastfm(cx);
            }),
            cx.subscribe(&lastfm_secret, |view, _, _: &Submitted, cx| {
                view.authorize_lastfm(cx);
            }),
        ];
        let handle = || cx.focus_handle().tab_stop(true);
        Self {
            focus_limits: std::array::from_fn(|_| handle()),
            focus_clear: handle(),
            focus_listenbrainz: handle(),
            focus_lastfm: handle(),
            focus_lastfm_cancel: handle(),
            token,
            lastfm_key,
            lastfm_secret,
            _subs: subs,
        }
    }

    fn inputs(&self) -> [&Entity<TextInput>; 3] {
        [&self.token, &self.lastfm_key, &self.lastfm_secret]
    }

    pub(crate) fn set_palette(&mut self, palette: Palette, cx: &mut Context<GpuiView>) {
        for input in self.inputs() {
            input.update(cx, |input, cx| input.set_palette(palette, cx));
        }
    }

    pub(crate) fn field_composing(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        self.inputs().into_iter().any(|input| {
            let input = input.read(cx);
            input.is_composing() && input.focus_handle().is_focused(window)
        })
    }

    /// 与渲染条件一致：已连接时没有输入框。
    pub(crate) fn focus_order(
        &self,
        listenbrainz: &ScrobbleState,
        lastfm: &ScrobbleState,
        cx: &Context<GpuiView>,
    ) -> Vec<FocusHandle> {
        let input = |input: &Entity<TextInput>| input.read(cx).focus_handle().clone();
        let mut order = self.focus_limits.to_vec();
        order.push(self.focus_clear.clone());
        if *listenbrainz == ScrobbleState::Off {
            order.push(input(&self.token));
        }
        order.push(self.focus_listenbrainz.clone());
        if *lastfm == ScrobbleState::Off {
            order.push(input(&self.lastfm_key));
            order.push(input(&self.lastfm_secret));
        }
        order.push(self.focus_lastfm.clone());
        if *lastfm == ScrobbleState::AwaitingApproval {
            order.push(self.focus_lastfm_cancel.clone());
        }
        order
    }
}

/// 占用量的显示文字。
fn size_text(bytes: u64) -> String {
    const MIB: u64 = 1 << 20;
    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else {
        format!("{} MiB", bytes.div_ceil(MIB))
    }
}

impl GpuiView {
    /// 取出输入框内容并清空，凭据不留在界面里。
    fn take_text(input: &Entity<TextInput>, cx: &mut Context<Self>) -> String {
        input.update(cx, |input, cx| {
            let text = input.text().trim().to_owned();
            input.set_text("", cx);
            text
        })
    }

    fn connect_listenbrainz(&mut self, cx: &mut Context<Self>) {
        let input = self.settings.services.token.clone();
        let token = Self::take_text(&input, cx);
        if !token.is_empty() {
            self.emit_action(cx, UiAction::ConnectListenBrainz { token });
        }
    }

    fn authorize_lastfm(&mut self, cx: &mut Context<Self>) {
        let services = &self.settings.services;
        let (key, secret) = (services.lastfm_key.clone(), services.lastfm_secret.clone());
        if key.read(cx).text().trim().is_empty() || secret.read(cx).text().trim().is_empty() {
            return;
        }
        let key = Self::take_text(&key, cx);
        let secret = Self::take_text(&secret, cx);
        self.emit_action(cx, UiAction::AuthorizeLastFm { key, secret });
    }

    pub(crate) fn render_cache_settings(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let cache = &self.model.remote_cache;
        let services = &self.settings.services;
        let bounds = &self.settings.bounds;
        let usage = format!(
            "已用 {}，{} 个文件。超过上限时先删除最久没有播放的。",
            size_text(cache.used_bytes),
            cache.files
        );
        let chips = LIMITS.into_iter().enumerate().map(|(index, limit)| {
            settings_chip(
                ("settings-cache-limit", index),
                format!("settings-cache-limit-{index}"),
                format!("{} GiB", limit / GIB),
                cache.limit_bytes == limit,
                &services.focus_limits[index],
                bounds,
                p,
                cx,
                move |_, cx| cx.emit(ViewAction(UiAction::SetRemoteCacheLimit(limit))),
            )
        });
        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_S))
            .child(settings_section_title("远程缓存", p))
            .child(note(usage, p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().flex().flex_wrap().gap(px(SPACE_XS)).children(chips))
                    .child(settings_button(
                        "settings-cache-clear",
                        "清空缓存",
                        cache.files > 0,
                        &services.focus_clear,
                        bounds,
                        p,
                        cx,
                        |_, _, cx| cx.emit(ViewAction(UiAction::ClearRemoteCache)),
                    )),
            )
    }

    pub(crate) fn render_scrobble_settings(&self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let view = &self.model.scrobble;
        let services = &self.settings.services;
        let bounds = &self.settings.bounds;
        let field = |input: &Entity<TextInput>, cx: &Context<Self>| {
            let focus = input.read(cx).focus_handle();
            div()
                .on_children_prepainted(record_children_bounds(bounds, focus))
                .flex_1()
                .min_w_0()
                .h(px(34.))
                .child(input.clone())
        };
        let row = || div().flex().items_center().gap(px(SPACE_S));

        let listenbrainz = match &view.listenbrainz {
            ScrobbleState::Off | ScrobbleState::AwaitingApproval => row()
                .child(field(&services.token, cx))
                .child(settings_button(
                    "settings-listenbrainz-connect",
                    "连接",
                    true,
                    &services.focus_listenbrainz,
                    bounds,
                    p,
                    cx,
                    |this, _, cx| this.connect_listenbrainz(cx),
                )),
            ScrobbleState::Connected { user } => {
                row().child(account(user, p)).child(settings_button(
                    "settings-listenbrainz-disconnect",
                    "断开",
                    true,
                    &services.focus_listenbrainz,
                    bounds,
                    p,
                    cx,
                    |_, _, cx| cx.emit(ViewAction(UiAction::DisconnectListenBrainz)),
                ))
            }
        };
        let lastfm = match &view.lastfm {
            ScrobbleState::Off => row()
                .child(field(&services.lastfm_key, cx))
                .child(field(&services.lastfm_secret, cx))
                .child(settings_button(
                    "settings-lastfm-authorize",
                    "授权",
                    true,
                    &services.focus_lastfm,
                    bounds,
                    p,
                    cx,
                    |this, _, cx| this.authorize_lastfm(cx),
                )),
            ScrobbleState::AwaitingApproval => row()
                .child(
                    note("在浏览器里允许访问后，点“完成授权”。", p)
                        .flex_1()
                        .min_w_0(),
                )
                .child(settings_button(
                    "settings-lastfm-finish",
                    "完成授权",
                    true,
                    &services.focus_lastfm,
                    bounds,
                    p,
                    cx,
                    |_, _, cx| cx.emit(ViewAction(UiAction::FinishLastFm)),
                ))
                .child(settings_button(
                    "settings-lastfm-cancel",
                    "取消",
                    true,
                    &services.focus_lastfm_cancel,
                    bounds,
                    p,
                    cx,
                    |_, _, cx| cx.emit(ViewAction(UiAction::DisconnectLastFm)),
                )),
            ScrobbleState::Connected { user } => {
                row().child(account(user, p)).child(settings_button(
                    "settings-lastfm-disconnect",
                    "断开",
                    true,
                    &services.focus_lastfm,
                    bounds,
                    p,
                    cx,
                    |_, _, cx| cx.emit(ViewAction(UiAction::DisconnectLastFm)),
                ))
            }
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_S))
            .child(settings_section_title("播放记录", p))
            .child(note(
                "本地曲目听到一半或满 4 分钟后上报。Navidrome 曲目由服务器自己上报。凭据存入系统钥匙串。",
                p,
            ))
            .child(service_title("ListenBrainz", p))
            .child(listenbrainz)
            .child(service_title("Last.fm（先在 last.fm/api/account/create 申请 API 账号）", p))
            .child(lastfm);
        if view.pending > 0 {
            body = body.child(note(format!("{} 条记录等待发送", view.pending), p));
        }
        if let Some(message) = &view.message {
            body = body.child(
                note(message.clone(), p)
                    .debug_selector(|| "settings-scrobble-message".into())
                    .text_color(color(p.error)),
            );
        }
        body
    }
}

fn account(user: &str, p: &Palette) -> Div {
    let text = if user.is_empty() {
        "已连接，等待确认账号".to_owned()
    } else {
        format!("已连接：{user}")
    };
    note(text, p).flex_1().min_w_0().truncate()
}

fn service_title(text: &'static str, p: &Palette) -> Div {
    div()
        .text_size(px(LABEL_SIZE))
        .text_color(color(p.on_surface))
        .child(text)
}

fn note(text: impl Into<SharedString>, p: &Palette) -> Div {
    div()
        .text_size(px(CAPTION_SIZE))
        .text_color(color(p.on_surface_variant))
        .child(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_readable() {
        assert_eq!(size_text(0), "0 MiB");
        assert_eq!(size_text(1), "1 MiB");
        assert_eq!(size_text(3 * GIB / 2), "1.5 GiB");
    }
}
