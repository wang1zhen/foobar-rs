//! 插件小节：声明式面板、命令、导入器与远程源。
//!
//! 只渲染 [`PluginItem`] DTO 并发出动作；加载、权限与执行都在宿主侧。

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Div, Entity, FocusHandle, Role, SharedString, Subscription, Window, div,
    px,
};

use crate::model::{PluginItem, PluginSourceResultItem, UiAction};

use super::text_input::{Submitted, TextInput};
use super::theme::{
    BODY_SIZE, CAPTION_SIZE, LABEL_SIZE, Palette, RADIUS_L, RADIUS_M, SPACE_L, SPACE_M, SPACE_S,
    SPACE_XS, TITLE_SIZE, color,
};
use super::{GpuiView, section_label};

/// 单个远程源最多展开的结果高度；更多结果在小节内滚动。
const SOURCE_RESULTS_HEIGHT: f32 = 220.0;

#[derive(Default)]
pub(crate) struct PluginsState {
    /// 动态按钮按稳定 selector 缓存焦点句柄。
    focuses: HashMap<String, FocusHandle>,
    /// 每个 (插件, 源) 的搜索词输入框。
    queries: HashMap<(String, String), (Entity<TextInput>, Subscription)>,
}

impl PluginsState {
    pub(crate) fn button_focused(&self, window: &Window) -> bool {
        self.focuses
            .values()
            .any(|handle| handle.is_focused(window))
    }

    pub(crate) fn input_focused(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        self.queries
            .values()
            .any(|(input, _)| input.read(cx).focus_handle().is_focused(window))
    }

    pub(crate) fn composing(&self, window: &Window, cx: &Context<GpuiView>) -> bool {
        self.queries.values().any(|(input, _)| {
            let input = input.read(cx);
            input.is_composing() && input.focus_handle().is_focused(window)
        })
    }

    pub(crate) fn set_palette(&mut self, palette: Palette, cx: &mut Context<GpuiView>) {
        for (input, _) in self.queries.values() {
            input.update(cx, |input, cx| input.set_palette(palette, cx));
        }
    }

    fn query_input(
        &mut self,
        plugin: &str,
        source: &str,
        palette: Palette,
        cx: &mut Context<GpuiView>,
    ) -> Entity<TextInput> {
        self.queries
            .entry((plugin.to_owned(), source.to_owned()))
            .or_insert_with(|| {
                let input = cx.new(|cx| {
                    TextInput::field(
                        "plugin-source-query",
                        "搜索词，可留空",
                        "",
                        "远程源搜索词",
                        palette,
                        cx,
                    )
                });
                let (plugin, source) = (plugin.to_owned(), source.to_owned());
                let sub = cx.subscribe(&input, move |view, _, _: &Submitted, cx| {
                    view.browse_plugin_source(&plugin, &source, cx)
                });
                (input, sub)
            })
            .0
            .clone()
    }
}

impl GpuiView {
    fn browse_plugin_source(&mut self, plugin: &str, source: &str, cx: &mut Context<Self>) {
        // 回车也走这里：禁用/出错的插件不能绕过按钮的禁用态。
        let usable = self.model.plugins.iter().any(|item| {
            item.id == plugin && usable(item) && item.sources.iter().any(|s| s.id == source)
        });
        if !usable {
            return;
        }
        let query = self
            .plugins
            .queries
            .get(&(plugin.to_owned(), source.to_owned()))
            .map(|(input, _)| input.read(cx).text().trim().to_owned())
            .unwrap_or_default();
        self.emit_action(
            cx,
            UiAction::RunPluginSource {
                plugin: plugin.to_owned(),
                source: source.to_owned(),
                query,
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn plugin_button(
        &mut self,
        selector: String,
        label: impl Into<SharedString>,
        aria: String,
        enabled: bool,
        p: &Palette,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let p = *p;
        let focus = self
            .plugins
            .focuses
            .entry(selector.clone())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let debug = selector.clone();
        div()
            .id(SharedString::from(selector))
            .debug_selector(move || debug.clone())
            // 禁用按钮不参与 Tab。
            .when(enabled, |el| el.track_focus(&focus))
            .role(Role::Button)
            .aria_label(SharedString::from(aria))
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
                    .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
            })
            .when(!enabled, |el| {
                el.bg(color(p.surface_container_high))
                    .text_color(color(p.on_surface_variant).opacity(0.6))
            })
            .focus_visible(|style| style.border_2().border_color(color(p.primary)))
            .child(label.into())
            .into_any_element()
    }

    pub(crate) fn render_plugins_section(&mut self, p: &Palette, cx: &mut Context<Self>) -> Div {
        let p = *p;
        let plugins = self.model.plugins.clone();
        let reload = self.plugin_button(
            "plugin-reload".into(),
            "重新加载插件",
            "重新加载插件".into(),
            true,
            &p,
            cx,
            |this, cx| this.emit_action(cx, UiAction::ReloadPlugins),
        );
        let mut section = div().flex().flex_col().gap(px(SPACE_S)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_label("插件", &p))
                .child(reload),
        );
        if plugins.is_empty() {
            return section.child(caption(
                "还没有插件。把插件放到数据目录的 plugins/ 下，再点“重新加载插件”。",
                p.on_surface_variant,
            ));
        }
        for plugin in &plugins {
            section = section.child(self.plugin_card(plugin, &p, cx));
        }
        section
    }

    fn plugin_card(&mut self, plugin: &PluginItem, p: &Palette, cx: &mut Context<Self>) -> Div {
        let id = plugin.id.clone();
        let enabled = plugin.enabled;
        let (status, ready) = if !enabled {
            ("已禁用", false)
        } else if plugin.error.is_some() {
            ("出错", false)
        } else {
            ("就绪", true)
        };
        let toggle = {
            let label = if enabled { "禁用" } else { "启用" };
            let plugin_id = id.clone();
            self.plugin_button(
                format!("plugin-toggle-{id}"),
                label,
                format!("{label} {}", plugin.name),
                true,
                p,
                cx,
                move |this, cx| {
                    this.emit_action(
                        cx,
                        UiAction::SetPluginEnabled {
                            plugin: plugin_id.clone(),
                            enabled: !enabled,
                        },
                    )
                },
            )
        };
        let mut card = div()
            .w_full()
            .p(px(SPACE_L))
            .rounded(px(RADIUS_L))
            .bg(color(p.surface_container))
            .flex()
            .flex_col()
            .gap(px(SPACE_S))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_S))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(TITLE_SIZE))
                                    .child(plugin.name.clone()),
                            )
                            .child(caption(
                                format!("v{}", plugin.version),
                                p.on_surface_variant,
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(SPACE_S))
                            .py(px(2.))
                            .rounded_full()
                            .bg(color(if ready {
                                p.secondary_container
                            } else {
                                p.surface_container_high
                            }))
                            .text_size(px(CAPTION_SIZE))
                            .child(status),
                    )
                    .child(toggle),
            );
        if let Some(error) = &plugin.error {
            card = card.child(caption(format!("错误：{error}"), p.error));
        }

        for panel in &plugin.panels {
            let text = panel.text.as_deref().map(str::trim).unwrap_or_default();
            let mut buttons = div().flex().flex_wrap().gap(px(SPACE_S));
            for command in &panel.command_ids {
                buttons = buttons.child(self.command_button(
                    plugin,
                    command,
                    &format!("{}-", panel.id),
                    p,
                    cx,
                ));
            }
            card = card.child(
                div()
                    .p(px(SPACE_M))
                    .rounded(px(RADIUS_M))
                    .bg(color(p.surface_container_high))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_XS))
                    .child(caption(panel.title.clone(), p.on_surface_variant))
                    .child(if text.is_empty() {
                        caption("（这个面板没有正文）", p.on_surface_variant)
                    } else {
                        div().text_size(px(BODY_SIZE)).child(text.to_owned())
                    })
                    .child(buttons),
            );
        }

        // 没被面板引用的命令单独列出，保证每条命令都能点到。
        let unused: Vec<&str> = plugin
            .commands
            .iter()
            .map(|command| command.id.as_str())
            .filter(|id| {
                !plugin
                    .panels
                    .iter()
                    .any(|panel| panel.command_ids.iter().any(|used| used == id))
            })
            .collect();
        if !unused.is_empty() {
            let mut row = div().flex().flex_wrap().gap(px(SPACE_S));
            for command in unused {
                row = row.child(self.command_button(plugin, command, "", p, cx));
            }
            card = card.child(section_label("命令", p)).child(row);
        }

        if !plugin.importers.is_empty() {
            card = card.child(section_label("导入器", p));
            for importer in &plugin.importers {
                let extensions = importer
                    .extensions
                    .iter()
                    .map(|ext| format!(".{}", ext.trim().trim_start_matches('.')))
                    .collect::<Vec<_>>()
                    .join(" ");
                let (plugin_id, importer_id) = (id.clone(), importer.id.clone());
                let button = self.plugin_button(
                    format!("plugin-import-{id}-{importer_id}"),
                    "导入…",
                    format!("用「{}」导入文件", importer.title),
                    usable(plugin),
                    p,
                    cx,
                    move |this, cx| {
                        this.emit_action(
                            cx,
                            UiAction::RunPluginImport {
                                plugin: plugin_id.clone(),
                                importer: importer_id.clone(),
                            },
                        )
                    },
                );
                card = card.child(two_line_row(&importer.title, &extensions, button, p));
            }
        }

        if !plugin.sources.is_empty() {
            card = card.child(section_label("远程源", p));
            for source in &plugin.sources {
                let input = self.plugins.query_input(&id, &source.id, *p, cx);
                let (plugin_id, source_id) = (id.clone(), source.id.clone());
                let browse = self.plugin_button(
                    format!("plugin-source-{id}-{source_id}"),
                    "浏览",
                    format!("浏览「{}」", source.title),
                    usable(plugin),
                    p,
                    cx,
                    move |this, cx| this.browse_plugin_source(&plugin_id, &source_id, cx),
                );
                card = card.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_S))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(BODY_SIZE))
                                .child(source.title.clone()),
                        )
                        .child(div().w(px(180.)).h(px(34.)).flex_none().child(input))
                        .child(browse),
                );
                let result = self
                    .model
                    .plugin_source_results
                    .iter()
                    .find(|result| result.plugin == id && result.source == source.id)
                    .cloned();
                if let Some(result) = result {
                    card = card.child(self.source_results(&result, usable(plugin), p, cx));
                }
            }
        }
        card
    }

    fn command_button(
        &mut self,
        plugin: &PluginItem,
        command_id: &str,
        scope: &str,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(command) = plugin.commands.iter().find(|item| item.id == command_id) else {
            return caption(format!("未知命令：{command_id}"), p.error).into_any_element();
        };
        let (plugin_id, index) = (plugin.id.clone(), command.index);
        self.plugin_button(
            format!("plugin-command-{plugin_id}-{scope}{command_id}"),
            command.title.clone(),
            command.title.clone(),
            usable(plugin),
            p,
            cx,
            move |this, cx| {
                this.emit_action(
                    cx,
                    UiAction::RunPluginCommand {
                        plugin: plugin_id.clone(),
                        index,
                    },
                )
            },
        )
    }

    fn source_results(
        &mut self,
        result: &PluginSourceResultItem,
        enabled: bool,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(error) = &result.error {
            return caption(format!("错误：{error}"), p.error).into_any_element();
        }
        if result.tracks.is_empty() {
            return caption("没有曲目", p.on_surface_variant).into_any_element();
        }
        let key = format!("{}-{}", result.plugin, result.source);
        let mut list = div()
            .id(SharedString::from(format!("plugin-results-{key}")))
            .max_h(px(SOURCE_RESULTS_HEIGHT))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(SPACE_XS));
        for (index, track) in result.tracks.iter().enumerate() {
            let (plugin, source) = (result.plugin.clone(), result.source.clone());
            let play = self.plugin_button(
                format!("plugin-play-{key}-{index}"),
                "播放",
                format!("播放 {}", track.title),
                enabled,
                p,
                cx,
                move |this, cx| {
                    this.emit_action(
                        cx,
                        UiAction::PlayPluginSourceTrack {
                            plugin: plugin.clone(),
                            source: source.clone(),
                            index,
                        },
                    )
                },
            );
            let detail = format!("{} · {}", track.artist, track.album);
            list = list.child(two_line_row(&track.title, &detail, play, p).flex_none());
        }
        list.into_any_element()
    }
}

fn usable(plugin: &PluginItem) -> bool {
    plugin.enabled && plugin.error.is_none()
}

fn caption(text: impl Into<SharedString>, tint: u32) -> Div {
    div()
        .text_size(px(CAPTION_SIZE))
        .text_color(color(tint))
        .child(text.into())
}

fn two_line_row(title: &str, detail: &str, trailing: AnyElement, p: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(SPACE_S))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_size(px(BODY_SIZE))
                        .child(title.to_owned()),
                )
                .child(caption(detail.to_owned(), p.on_surface_variant).truncate()),
        )
        .child(trailing)
}
