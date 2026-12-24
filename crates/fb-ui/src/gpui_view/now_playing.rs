//! “正在播放”页：频谱和歌词。

use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Pixels, Role, ScrollHandle, Task, Window, canvas, div, point, px,
    size,
};

use crate::model::UiAction;

use super::theme::{
    HEADLINE_SIZE, LABEL_SIZE, Palette, SPACE_M, SPACE_S, SPACE_XS, TITLE_SIZE, color,
};
use super::{GpuiView, ViewKind};

/// 最近播放的单声道采样和采样率。
pub type ScopeReader = Rc<dyn Fn() -> (Vec<f32>, u32)>;

const BANDS: usize = 48;
const FRAME: Duration = Duration::from_millis(33);
/// 每帧最多回落这么多，柱子不会闪烁。
const FALL: f32 = 0.045;
const SPECTRUM_HEIGHT: f32 = 96.0;
/// 当前行上方保留的行数。
const CONTEXT_LINES: usize = 4;

pub(super) struct NowPlayingState {
    scope: Option<ScopeReader>,
    levels: Rc<Vec<f32>>,
    /// 只在频谱可见且正在播放时运行。
    animation: Option<Task<()>>,
    scroll: ScrollHandle,
    /// 上次滚动到的行；用户自己滚动后，到下一行才会再跟随。
    followed: Option<usize>,
}

impl NowPlayingState {
    pub(super) fn new() -> Self {
        Self {
            scope: None,
            levels: Rc::new(vec![0.0; BANDS]),
            animation: None,
            scroll: ScrollHandle::new(),
            followed: None,
        }
    }
}

/// 新一帧的柱高：立即上升，缓慢回落。
fn settle(previous: &[f32], target: &[f32]) -> Vec<f32> {
    target
        .iter()
        .zip(previous)
        .map(|(target, previous)| target.max(previous - FALL))
        .collect()
}

impl GpuiView {
    /// 宿主提供频谱数据来源；没有音频设备时为 `None`。
    pub fn set_scope(&mut self, scope: Option<ScopeReader>) {
        self.now_playing.scope = scope;
    }

    fn spectrum_running(&self) -> bool {
        self.view == ViewKind::NowPlaying
            && self.now_playing.scope.is_some()
            && self.model.playback.status.is_playing()
            && !self.settings.open
    }

    fn animate_spectrum(&mut self, cx: &mut Context<Self>) {
        if !self.spectrum_running() {
            self.now_playing.animation = None;
            if self.now_playing.levels.iter().any(|level| *level > 0.0) {
                self.now_playing.levels = Rc::new(vec![0.0; BANDS]);
            }
            return;
        }
        if self.now_playing.animation.is_some() {
            return;
        }
        self.now_playing.animation = Some(cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(FRAME).await;
                let running = view.update(cx, |view, cx| {
                    let running = view.spectrum_running();
                    if let Some(scope) = view.now_playing.scope.clone().filter(|_| running) {
                        let (samples, rate) = scope();
                        let target = fb_core::spectrum::spectrum(&samples, rate, BANDS);
                        let levels = settle(&view.now_playing.levels, &target);
                        view.now_playing.levels = Rc::new(levels);
                    }
                    // 停下时也要再画一帧，把柱子清掉。
                    cx.notify();
                    running
                });
                if !matches!(running, Ok(true)) {
                    return;
                }
            }
        }));
    }

    pub(super) fn render_now_playing(
        &mut self,
        window: &mut Window,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.animate_spectrum(cx);
        let playback = &self.model.playback;
        let title = if playback.title.is_empty() {
            "未在播放".to_owned()
        } else {
            playback.title.clone()
        };
        let subtitle = [playback.artist.as_str(), playback.album.as_str()]
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
        div()
            .debug_selector(|| "now-playing".into())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(SPACE_M))
            .mt(px(SPACE_M))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_XS))
                    .child(div().text_size(px(HEADLINE_SIZE)).truncate().child(title))
                    .child(
                        div()
                            .text_size(px(LABEL_SIZE))
                            .text_color(color(p.on_surface_variant))
                            .truncate()
                            .child(subtitle),
                    ),
            )
            .child(self.render_spectrum(p))
            .child(self.render_lyrics(window, p, cx))
            .into_any_element()
    }

    fn render_spectrum(&self, p: &Palette) -> impl IntoElement {
        let levels = Rc::clone(&self.now_playing.levels);
        let (bar, base) = (color(p.primary), color(p.surface_container_high));
        div()
            .debug_selector(|| "spectrum".into())
            .flex_none()
            .h(px(SPECTRUM_HEIGHT))
            .w_full()
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds: Bounds<Pixels>, _, window, _| {
                        let step = bounds.size.width / levels.len() as f32;
                        for (index, level) in levels.iter().enumerate() {
                            // 没有声音时留一条底线，看得出这里是频谱。
                            let height = (bounds.size.height * *level).max(px(2.0));
                            let origin = point(
                                bounds.left() + step * index as f32,
                                bounds.bottom() - height,
                            );
                            let tint = if *level > 0.0 { bar } else { base };
                            window.paint_quad(
                                gpui::fill(Bounds::new(origin, size(step * 0.7, height)), tint)
                                    .corner_radii(px(1.5)),
                            );
                        }
                    },
                )
                .size_full(),
            )
    }

    fn render_lyrics(
        &mut self,
        window: &mut Window,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lines = &self.model.lyrics;
        if lines.is_empty() {
            return div()
                .debug_selector(|| "lyrics-empty".into())
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(LABEL_SIZE))
                .text_color(color(p.on_surface_variant))
                .child("没有歌词。本地曲目读取同名 .lrc 文件或内嵌歌词。")
                .into_any_element();
        }
        let position = Duration::from_secs_f32(self.model.playback.position_secs.max(0.0));
        let duration = self.model.playback.duration_secs;
        let current = fb_core::current_line(lines, position);
        if self.now_playing.scroll.bounds().is_empty() {
            // 还没有布局过；这时滚动，GPUI 会按零位置算出错误的偏移。
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        } else if current != self.now_playing.followed {
            self.now_playing.followed = current;
            let top = current.map_or(0, |line| line.saturating_sub(CONTEXT_LINES));
            self.now_playing.scroll.scroll_to_top_of_item(top);
        }
        let rows: Vec<AnyElement> = lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let active = current == Some(index);
                let seek = line
                    .time
                    .filter(|_| duration > 0.0)
                    .map(|time| (time.as_secs_f32() / duration).clamp(0.0, 1.0));
                let row = div()
                    .id(("lyric", index))
                    .debug_selector(move || {
                        format!("lyric-{index}{}", if active { "-active" } else { "" })
                    })
                    .flex_none()
                    .min_h(px(28.))
                    .py(px(SPACE_XS))
                    .px(px(SPACE_S))
                    .text_size(px(TITLE_SIZE))
                    .text_color(color(if active {
                        p.primary
                    } else {
                        p.on_surface_variant
                    }))
                    .child(line.text.clone());
                match seek {
                    Some(fraction) => row
                        .role(Role::Button)
                        .cursor_pointer()
                        .hover(|style| style.text_color(color(p.on_surface)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.emit_action(cx, UiAction::Seek(fraction));
                        }))
                        .into_any_element(),
                    None => row.into_any_element(),
                }
            })
            .collect();
        div()
            .id("lyrics")
            .debug_selector(|| "lyrics".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.now_playing.scroll)
            .flex()
            .flex_col()
            .children(rows)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bars_rise_at_once_and_fall_slowly() {
        assert_eq!(
            settle(&[0.0, 1.0, 0.02], &[0.8, 0.0, 0.0]),
            [0.8, 1.0 - FALL, 0.0]
        );
    }
}
