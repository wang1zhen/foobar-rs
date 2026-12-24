//! Navidrome / OpenSubsonic：连接、专辑/曲目浏览、搜索与断开。
//!
//! 只发既有 [`UiAction`]：凭据随 `ConnectRemote` 交给宿主，只有勾选“记住凭据”才由
//! 宿主写入系统钥匙串；不进入设置文件、 AX/剪贴板/平台周围文本；网络与最终校验都在宿主 worker。

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{
    Context, Div, Entity, FocusHandle, IntoElement, Role, SharedString, Subscription, Window, div,
    px,
};

use crate::columns::{ColumnField, RowFields, layout_columns};
use crate::model::{RemoteAlbumItem, RemoteTrackItem, RemoteView, UiAction};

use super::text_input::{
    Cancelled, PasteRejected, SecretRejected, Submitted, TextChanged, TextInput,
    sensitive_url_value,
};
use super::theme::{
    BODY_SIZE, CAPTION_SIZE, LABEL_SIZE, Palette, RADIUS_M, SPACE_L, SPACE_M, SPACE_S, SPACE_XS,
    color,
};
use super::{GpuiView, section_label};

const PANEL_ID: &str = "albums";

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Slot {
    Album,
    Track,
}

pub(crate) struct RemoteState {
    url: Entity<TextInput>,
    user: Entity<TextInput>,
    password: Entity<TextInput>,
    api_key: Entity<TextInput>,
    search: Entity<TextInput>,
    focus_remember: FocusHandle,
    remember: bool,
    focus_connect: FocusHandle,
    focus_disconnect: FocusHandle,
    focus_search: FocusHandle,
    focus_back: FocusHandle,
    focus_cache: FocusHandle,
    focus_more: FocusHandle,
    focuses: HashMap<(Slot, String), FocusHandle>,
    back_to_albums: bool,
    last_selected_album: Option<String>,
    query_dirty: bool,
    url_guard_hit: bool,
    secret_guard_hit: bool,
    _subs: Vec<Subscription>,
}

impl RemoteState {
    pub(crate) fn new(palette: Palette, remote: &RemoteView, cx: &mut Context<GpuiView>) -> Self {
        let url = cx.new(|cx| {
            TextInput::field(
                "remote-url",
                "https://music.example.com",
                "",
                "Navidrome 服务器地址",
                palette,
                cx,
            )
            .with_url_paste_guard()
        });
        let user = cx.new(|cx| {
            TextInput::field("remote-user", "用户名", "", "Navidrome 用户名", palette, cx)
        });
        let password = cx.new(|cx| {
            TextInput::field_secret("remote-password", "密码", "Navidrome 密码", palette, cx)
        });
        let api_key = cx.new(|cx| {
            TextInput::field_secret(
                "remote-api-key",
                "可选：使用 API Key 代替用户名与密码",
                "Navidrome API Key",
                palette,
                cx,
            )
        });
        let search = cx.new(|cx| {
            TextInput::field(
                "remote-search",
                "搜索远程专辑",
                "",
                "搜索远程专辑",
                palette,
                cx,
            )
        });
        search.update(cx, |input, cx| input.set_text(remote.query.clone(), cx));

        let search_submit = cx.subscribe(&search, |view, _, _: &Submitted, cx| {
            view.remote_search_submit(cx)
        });
        let search_changed = cx.subscribe(&search, |view, _, _: &TextChanged, _| {
            view.remote.query_dirty = true;
        });
        let search_cancel = cx.subscribe(&search, |_, _, _: &Cancelled, _| {});
        let url_changed = cx.subscribe(&url, |view, _, _: &TextChanged, _| {
            view.remote.url_guard_hit = false;
        });
        let url_rejected = cx.subscribe(&url, |view, _, _: &PasteRejected, cx| {
            view.remote.url_guard_hit = true;
            cx.notify();
        });
        let password_rejected = cx.subscribe(&password, |view, _, _: &SecretRejected, cx| {
            view.remote.secret_guard_hit = true;
            cx.notify();
        });
        let api_key_rejected = cx.subscribe(&api_key, |view, _, _: &SecretRejected, cx| {
            view.remote.secret_guard_hit = true;
            cx.notify();
        });
        let password_changed = cx.subscribe(&password, |view, _, _: &TextChanged, _| {
            view.remote.secret_guard_hit = false;
        });
        let api_key_changed = cx.subscribe(&api_key, |view, _, _: &TextChanged, _| {
            view.remote.secret_guard_hit = false;
        });

        Self {
            url,
            user,
            password,
            api_key,
            search,
            focus_remember: cx.focus_handle().tab_stop(true),
            remember: false,
            focus_connect: cx.focus_handle().tab_stop(true),
            focus_disconnect: cx.focus_handle().tab_stop(true),
            focus_search: cx.focus_handle().tab_stop(true),
            focus_back: cx.focus_handle().tab_stop(true),
            focus_cache: cx.focus_handle().tab_stop(true),
            focus_more: cx.focus_handle().tab_stop(true),
            focuses: HashMap::new(),
            back_to_albums: false,
            last_selected_album: remote.selected_album.clone(),
            query_dirty: false,
            url_guard_hit: false,
            secret_guard_hit: false,
            _subs: vec![
                search_submit,
                search_changed,
                search_cancel,
                url_changed,
                url_rejected,
                password_rejected,
                api_key_rejected,
                password_changed,
                api_key_changed,
            ],
        }
    }

    pub(crate) fn set_palette(&mut self, palette: Palette, cx: &mut Context<GpuiView>) {
        for input in [
            &self.url,
            &self.user,
            &self.password,
            &self.api_key,
            &self.search,
        ] {
            input.update(cx, |input, cx| input.set_palette(palette, cx));
        }
    }

    pub(crate) fn input_focused(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        [
            &self.url,
            &self.user,
            &self.password,
            &self.api_key,
            &self.search,
        ]
        .into_iter()
        .any(|input| input.read(cx).focus_handle().is_focused(window))
    }

    pub(crate) fn composing(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        [
            &self.url,
            &self.user,
            &self.password,
            &self.api_key,
            &self.search,
        ]
        .into_iter()
        .any(|input| {
            let input = input.read(cx);
            input.is_composing() && input.focus_handle().is_focused(window)
        })
    }

    pub(crate) fn button_focused(&self, window: &Window) -> bool {
        self.focus_connect.is_focused(window)
            || self.focus_remember.is_focused(window)
            || self.focus_disconnect.is_focused(window)
            || self.focus_search.is_focused(window)
            || self.focus_back.is_focused(window)
            || self.focus_cache.is_focused(window)
            || self.focus_more.is_focused(window)
            || self
                .focuses
                .values()
                .any(|handle| handle.is_focused(window))
    }

    /// 模型回写后同步“返回专辑”和回显搜索词（用户正在编辑时不覆盖）。
    pub(crate) fn sync(&mut self, remote: &RemoteView, cx: &mut Context<GpuiView>) {
        if remote.selected_album != self.last_selected_album {
            self.back_to_albums = false;
            self.last_selected_album = remote.selected_album.clone();
        }
        if !remote.connected {
            self.back_to_albums = false;
        }
        if !self.query_dirty && self.search.read(cx).text() != remote.query.as_str() {
            self.search
                .update(cx, |input, cx| input.set_text(remote.query.clone(), cx));
        }
    }

    fn focus_for(&mut self, slot: Slot, id: &str, cx: &mut Context<GpuiView>) -> FocusHandle {
        self.focuses
            .entry((slot, id.to_owned()))
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    fn reset_back(&mut self) {
        self.back_to_albums = false;
    }
}

impl GpuiView {
    fn remote_connect(&mut self, cx: &mut Context<Self>) {
        if self.model.remote.loading {
            return;
        }
        let url = self.remote.url.read(cx).text().trim().to_owned();
        let user = self.remote.user.read(cx).text().trim().to_owned();
        // 密码原样提交：不 trim、不改写。
        let password = self.remote.password.read(cx).text().to_owned();
        let api_key = self.remote.api_key.read(cx).text().trim().to_owned();
        if url.is_empty() {
            return;
        }
        if url.chars().any(char::is_control) || sensitive_url_value(&url) {
            self.remote.url_guard_hit = true;
            cx.notify();
            return;
        }
        let has_auth = !api_key.is_empty() || (!user.is_empty() && !password.is_empty());
        if !has_auth {
            return;
        }
        self.emit_action(
            cx,
            UiAction::ConnectRemote {
                url,
                username: user,
                password,
                api_key,
                remember: self.remote.remember,
            },
        );
    }

    fn remote_disconnect(&mut self, cx: &mut Context<Self>) {
        if self.model.remote.connected && !self.model.remote.loading {
            self.emit_action(cx, UiAction::DisconnectRemote);
        }
    }

    fn remote_search_submit(&mut self, cx: &mut Context<Self>) {
        let query = self.remote.search.read(cx).text().trim().to_owned();
        self.remote.query_dirty = false;
        self.emit_action(cx, UiAction::RemoteSearch(query));
    }

    fn remote_open_album(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.model.remote.albums.iter().any(|album| album.id == id) {
            return;
        }
        self.remote.reset_back();
        self.emit_action(cx, UiAction::OpenRemoteAlbum(id));
    }

    fn remote_play_track(&mut self, id: String, cx: &mut Context<Self>) {
        if !self.model.remote.tracks.iter().any(|track| track.id == id) {
            return;
        }
        self.emit_action(cx, UiAction::PlayRemoteTrack(id));
    }

    fn remote_load_more(&mut self, cx: &mut Context<Self>) {
        if self.model.remote.has_more && !self.model.remote.loading {
            self.emit_action(cx, UiAction::LoadMoreRemoteAlbums);
        }
    }

    /// 来源页的 Navidrome 小节：未连接显示表单，已连接显示服务器/搜索/专辑或详情。
    pub(crate) fn render_remote_section(&mut self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let p = *p;
        let connected = self.model.remote.connected;
        let loading = self.model.remote.loading;
        let server = self.model.remote.server.clone();
        let error = self.model.remote.error.clone();
        let has_more = self.model.remote.has_more;
        let selected = self.model.remote.selected_album.clone();
        let album_count = self.model.remote.albums.len();
        let query = self.model.remote.query.clone();

        let (state_text, state_ready) = if connected {
            ("已连接", true)
        } else if loading {
            ("连接中", false)
        } else {
            ("未连接", false)
        };
        let mut body = div().flex().flex_col().gap(px(SPACE_XS)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_label("Navidrome", &p))
                .child(status_chip(state_text, state_ready, &p)),
        );
        if let Some(error) = error {
            body = body.child(
                div()
                    .id("remote-error")
                    .debug_selector(|| "remote-error".into())
                    .role(Role::Alert)
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.error))
                    .child(format!("错误：{error}")),
            );
        }

        if !connected {
            return body.child(self.render_remote_form(&p, cx));
        }

        let detail = selected.as_deref().filter(|_| !self.remote.back_to_albums);
        body = body
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_M))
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
                                    .text_size(px(16.))
                                    .text_color(color(p.on_surface))
                                    .child(server.unwrap_or_else(|| "Navidrome 服务器".to_owned())),
                            )
                            .child(
                                div()
                                    .text_size(px(CAPTION_SIZE))
                                    .text_color(color(p.on_surface_variant))
                                    .child(if loading {
                                        "正在加载…".to_owned()
                                    } else {
                                        format!("{} 张专辑", grouped(album_count))
                                    }),
                            ),
                    )
                    .child(remote_button(
                        "remote-disconnect",
                        "断开连接",
                        ButtonTone::Outlined,
                        !loading,
                        &self.remote.focus_disconnect,
                        &p,
                        cx,
                        |this, _window, cx| this.remote_disconnect(cx),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(34.))
                            .child(self.remote.search.clone()),
                    )
                    .child(remote_button(
                        "remote-search-button",
                        "搜索",
                        ButtonTone::Tonal,
                        !loading,
                        &self.remote.focus_search,
                        &p,
                        cx,
                        |this, _window, cx| this.remote_search_submit(cx),
                    )),
            );

        match detail {
            Some(id) => body.child(self.render_remote_detail(id, &p, cx)),
            None => body.child(self.render_remote_albums(&query, has_more, loading, &p, cx)),
        }
    }

    fn render_remote_form(&mut self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let loading = self.model.remote.loading;
        let has_auth = !self.remote.api_key.read(cx).text().trim().is_empty()
            || (!self.remote.user.read(cx).text().trim().is_empty()
                && !self.remote.password.read(cx).text().is_empty());
        let can_connect =
            !loading && !self.remote.url.read(cx).text().trim().is_empty() && has_auth;
        let guard_hit = self.remote.url_guard_hit;
        let secret_guard_hit = self.remote.secret_guard_hit;

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_XS))
            .child(
                div()
                    .text_size(px(LABEL_SIZE))
                    .text_color(color(p.on_surface_variant))
                    .child(
                        "连接 Navidrome / OpenSubsonic 服务器。用户名+密码或 API Key 二选一；凭据默认只在本会话使用；开启“记住凭据”会存入系统钥匙串，下次启动自动连接，断开连接即删除。",
                    ),
            )
            .child(field_label("服务器", p))
            .child(div().h(px(34.)).w_full().child(self.remote.url.clone()));
        if guard_hit {
            body = body.child(
                div()
                    .id("remote-url-guard")
                    .debug_selector(|| "remote-url-guard".into())
                    .role(Role::Alert)
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.error))
                    .child("服务器地址不能包含账号信息、查询参数或片段。"),
            );
        }
        body = body
            .child(
                div()
                    .flex()
                    .gap(px(SPACE_M))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_XS))
                            .child(field_label("用户名", p))
                            .child(div().h(px(34.)).w_full().child(self.remote.user.clone())),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_XS))
                            .child(field_label("密码", p))
                            .child(
                                div()
                                    .h(px(34.))
                                    .w_full()
                                    .child(self.remote.password.clone()),
                            ),
                    ),
            )
            .child(field_label("API Key", p))
            .child(div().h(px(34.)).w_full().child(self.remote.api_key.clone()));
        if secret_guard_hit {
            body = body.child(
                div()
                    .id("remote-secret-hint")
                    .debug_selector(|| "remote-secret-hint".into())
                    .role(Role::Alert)
                    .text_size(px(CAPTION_SIZE))
                    .text_color(color(p.error))
                    .child("密码/API Key 不支持换行、制表符等控制字符。"),
            );
        }
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(SPACE_S))
                .pt(px(SPACE_XS))
                .child(remote_button(
                    "remote-remember",
                    if self.remote.remember {
                        "记住凭据：开"
                    } else {
                        "记住凭据：关"
                    },
                    if self.remote.remember {
                        ButtonTone::Tonal
                    } else {
                        ButtonTone::Outlined
                    },
                    !loading,
                    &self.remote.focus_remember,
                    p,
                    cx,
                    |this, _window, cx| {
                        this.remote.remember = !this.remote.remember;
                        cx.notify();
                    },
                ))
                .child(remote_button(
                    "remote-connect",
                    if loading { "正在连接…" } else { "连接" },
                    ButtonTone::Filled,
                    can_connect,
                    &self.remote.focus_connect,
                    p,
                    cx,
                    |this, _window, cx| this.remote_connect(cx),
                ))
                .when(loading, |el| {
                    el.child(
                        div()
                            .text_size(px(LABEL_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child("正在连接…"),
                    )
                }),
        );
        body
    }

    fn render_remote_albums(
        &mut self,
        query: &str,
        has_more: bool,
        loading: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let albums: Vec<RemoteAlbumItem> = self.model.remote.albums.clone();
        if albums.is_empty() {
            let text = if loading {
                "正在加载远程专辑…"
            } else if !query.trim().is_empty() {
                "没有匹配的远程专辑，换个关键词或清空搜索"
            } else {
                "服务器上还没有专辑；确认服务器音乐库已扫描完成"
            };
            return hint(text, p);
        }
        let available = (self.content_width() - SPACE_L).max(0.0);
        let cols = crate::grid_columns(available, 168.0, SPACE_M);
        let card_w = ((available - SPACE_M * (cols as f32 - 1.0)) / cols as f32).max(1.0);
        let selected = self.model.remote.selected_album.clone();
        let mut grid = div().flex().flex_wrap().gap(px(SPACE_M)).mt(px(SPACE_XS));
        for album in albums {
            let id = album.id.clone();
            let focus = self.remote.focus_for(Slot::Album, &id, cx);
            let subtitle = remote_album_subtitle(&album);
            let selected = selected.as_deref() == Some(id.as_str());
            let click_id = id.clone();
            let cover_seed = id.bytes().fold(0, |seed: u32, byte| {
                seed.wrapping_mul(31).wrapping_add(byte.into())
            });
            let cover_side = (card_w - SPACE_S * 2.0).max(1.0);
            let cover = self.covers.element(
                &self.model.covers,
                album.cover_art.as_deref(),
                cover_seed,
                cover_side,
                p,
            );
            grid = grid.child(
                div()
                    .id(SharedString::from(format!("remote-album-{id}")))
                    .debug_selector(move || format!("remote-album-{id}"))
                    .track_focus(&focus)
                    .role(Role::Button)
                    .aria_label(SharedString::from(format!(
                        "远程专辑 {}，{}",
                        album.name, subtitle
                    )))
                    .aria_selected(selected)
                    .w(px(card_w))
                    .min_h(px(96.))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_XS))
                    .p(px(SPACE_S))
                    .rounded(px(RADIUS_M))
                    .cursor_pointer()
                    .when(selected, |el| {
                        el.bg(color(p.surface_container))
                            .border_1()
                            .border_color(color(p.primary))
                    })
                    .when(!selected, |el| {
                        el.hover(|style| style.bg(color(p.surface_container_high)))
                    })
                    .focus_visible(|style| style.border_2().border_color(color(p.primary)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remote_open_album(click_id.clone(), cx);
                    }))
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(cover_side))
                            .rounded(px(RADIUS_M))
                            .overflow_hidden()
                            .bg(super::theme::cover_base(p, cover_seed))
                            .child(cover),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(BODY_SIZE))
                            .text_color(color(p.on_surface))
                            .child(album.name),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child(subtitle),
                    ),
            );
        }
        let mut body = div().flex().flex_col().gap(px(SPACE_S)).child(grid);
        if has_more {
            body = body.child(remote_button(
                "remote-more",
                if loading {
                    "正在加载…"
                } else {
                    "加载更多"
                },
                ButtonTone::Tonal,
                !loading,
                &self.remote.focus_more,
                p,
                cx,
                |this, _window, cx| this.remote_load_more(cx),
            ));
        }
        body
    }

    fn render_remote_detail(&mut self, album_id: &str, p: &Palette, cx: &mut Context<Self>) -> Div {
        let album = self
            .model
            .remote
            .albums
            .iter()
            .find(|album| album.id == album_id);
        let album_name = album
            .map(|album| album.name.clone())
            .unwrap_or_else(|| "远程专辑".to_owned());
        let album_artist = album.map(|album| album.artist.clone()).unwrap_or_default();
        let tracks: Vec<RemoteTrackItem> = self.model.remote.tracks.clone();
        let loading = self.model.remote.loading;
        let playing_id = self.model.playback.track_id.clone();
        let playing = self.model.playback.status.is_playing();
        let count = tracks.len();
        let cached = &self.model.remote.cached;
        let all_cached = tracks.iter().all(|track| cached.contains(&track.id));
        let back_focus = self.remote.focus_back.clone();

        let header = div()
            .flex()
            .items_center()
            .gap(px(SPACE_M))
            .child(remote_button(
                "remote-back",
                "返回专辑",
                ButtonTone::Text,
                true,
                &back_focus,
                p,
                cx,
                |this, _window, cx| {
                    this.remote.back_to_albums = true;
                    cx.notify();
                },
            ))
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
                            .text_size(px(16.))
                            .text_color(color(p.on_surface))
                            .child(album_name),
                    )
                    .child(
                        div()
                            .text_size(px(CAPTION_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .child(if album_artist.is_empty() {
                                format!("{count} 首")
                            } else {
                                format!("{album_artist} · {count} 首")
                            }),
                    ),
            )
            .child(remote_button(
                "remote-cache",
                match self.model.remote.caching {
                    0 if all_cached => "已全部缓存",
                    0 => "全部缓存",
                    _ => "取消缓存",
                },
                ButtonTone::Tonal,
                self.model.remote.caching > 0 || (!tracks.is_empty() && !all_cached),
                &self.remote.focus_cache,
                p,
                cx,
                |this, _window, cx| this.emit_action(cx, UiAction::CacheRemoteTracks),
            ));

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(SPACE_XS))
            .mt(px(SPACE_XS))
            .child(header);
        if tracks.is_empty() {
            return body.child(hint(
                if loading {
                    "正在加载远程曲目…"
                } else {
                    "这张专辑还没有曲目；重新打开专辑可以再请求一次"
                },
                p,
            ));
        }

        let columns = layout_columns(
            &self.prefs.columns.columns_for(PANEL_ID),
            self.prefs.columns.show_custom,
            (self.content_width() - SPACE_L).max(0.0),
        );
        let custom_format = self.prefs.columns.custom_format().to_owned();
        body = body.child(self.track_header(&columns, p, None));
        for track in tracks {
            let id = track.id.clone();
            let focus = self.remote.focus_for(Slot::Track, &id, cx);
            let is_playing = playing && playing_id.as_deref() == Some(id.as_str());
            let is_cached = self.model.remote.cached.contains(&id);
            let fields = RowFields::from_remote(&track);
            let custom = crate::columns::custom_text(&fields, &custom_format)
                .unwrap_or_else(|_| "格式错误".to_owned());
            let click_id = id.clone();
            let mut row = div()
                .id(SharedString::from(format!("remote-track-{id}")))
                .debug_selector(move || format!("remote-track-{id}"))
                .track_focus(&focus)
                .role(Role::Button)
                .aria_label(SharedString::from(format!(
                    "{} — {}，{}",
                    track.title, track.artist, track.album
                )))
                .aria_selected(is_playing)
                .h(px(40.))
                .w_full()
                .flex()
                .items_center()
                .gap(px(SPACE_M))
                .px(px(SPACE_S))
                .rounded(px(RADIUS_M))
                .cursor_pointer()
                .when(is_playing, |el| el.bg(color(p.surface_container)))
                .when(!is_playing, |el| {
                    el.hover(|style| style.bg(color(p.surface_container_high)))
                })
                .focus_visible(|style| style.border_2().border_color(color(p.primary)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.remote_play_track(click_id.clone(), cx);
                }));
            for column in &columns {
                let (text, tint, mono) = match column.field {
                    ColumnField::No => (fields.track_no.to_string(), p.on_surface_variant, true),
                    ColumnField::Title => (
                        if is_cached {
                            format!("↓ {}", track.title)
                        } else {
                            track.title.clone()
                        },
                        if is_playing { p.primary } else { p.on_surface },
                        false,
                    ),
                    ColumnField::Artist => (track.artist.clone(), p.on_surface_variant, false),
                    ColumnField::Album => (track.album.clone(), p.on_surface_variant, false),
                    ColumnField::Format => (track.suffix.clone(), p.on_surface_variant, false),
                    ColumnField::Rating => (String::new(), p.on_surface_variant, false),
                    ColumnField::Duration => (
                        crate::format_time(track.duration_secs),
                        p.on_surface_variant,
                        true,
                    ),
                    ColumnField::Custom => (custom.clone(), p.on_surface_variant, false),
                };
                row = row.child(
                    div()
                        .w(px(column.width))
                        .flex_shrink_0()
                        .min_w_0()
                        .truncate()
                        .when(mono, |el| el.text_size(px(CAPTION_SIZE)))
                        .when(column.right_aligned, |el| {
                            el.text_align(gpui::TextAlign::Right)
                        })
                        .text_color(color(tint))
                        .child(text),
                );
            }
            body = body.child(row);
        }
        body
    }
}

fn grouped(value: usize) -> String {
    crate::grouped(value)
}

fn remote_album_subtitle(album: &RemoteAlbumItem) -> String {
    match album.year {
        Some(year) => format!("{} · {year} · {} 首", album.artist, album.song_count),
        None => format!("{} · {} 首", album.artist, album.song_count),
    }
}

fn hint(text: &'static str, p: &Palette) -> Div {
    div()
        .mt(px(SPACE_S))
        .text_size(px(LABEL_SIZE))
        .text_color(color(p.on_surface_variant))
        .child(text)
}

fn field_label(text: &'static str, p: &Palette) -> Div {
    div()
        .text_size(px(CAPTION_SIZE))
        .text_color(color(p.on_surface_variant))
        .child(text)
}

fn status_chip(text: &'static str, ready: bool, p: &Palette) -> Div {
    div()
        .px(px(SPACE_S))
        .py(px(2.))
        .rounded_full()
        .bg(color(if ready {
            p.secondary_container
        } else {
            p.surface_container_high
        }))
        .text_size(px(CAPTION_SIZE))
        .text_color(color(p.on_surface_variant))
        .child(text)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonTone {
    Filled,
    Tonal,
    Outlined,
    Text,
}

#[allow(clippy::too_many_arguments)]
fn remote_button(
    id: &'static str,
    label: &'static str,
    tone: ButtonTone,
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
        .when(enabled, |el| match tone {
            ButtonTone::Filled | ButtonTone::Tonal => el
                .bg(color(p.secondary_container))
                .text_color(color(p.on_secondary_container))
                .cursor_pointer()
                .hover(|style| style.bg(color(p.surface_container_highest))),
            ButtonTone::Outlined => el
                .border_1()
                .border_color(color(p.outline_variant))
                .text_color(color(p.on_surface))
                .cursor_pointer()
                .hover(|style| style.bg(color(p.surface_container_high))),
            ButtonTone::Text => el
                .text_color(color(p.primary))
                .cursor_pointer()
                .hover(|style| style.bg(color(p.surface_container_high))),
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
