//! GPUI 视图里的矢量图标。
//!
//! 线面都按控件的方形区域比例绘制，不依赖字体或 emoji。

use gpui::{Bounds, PathBuilder, Pixels, Point, Window, canvas, point, prelude::*, px};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Glyph {
    Play,
    Pause,
    Stop,
    Prev,
    Next,
    Volume,
    Search,
    Settings,
    Layout,
    Theme,
    Library,
    Local,
    Playlist,
    Folder,
    Remote,
    Shuffle,
    Repeat,
    RepeatOne,
}

/// 一个按 `size` 缩放的图标元素。
pub(crate) fn icon(glyph: Glyph, size: f32, color: impl Into<gpui::Hsla>) -> impl IntoElement {
    let color = color.into();
    canvas(
        |bounds, _window, _cx| bounds,
        move |bounds, _, window, _cx| paint(glyph, bounds, color, window),
    )
    .w(px(size))
    .h(px(size))
}

fn paint(glyph: Glyph, bounds: Bounds<Pixels>, color: gpui::Hsla, window: &mut Window) {
    let w = bounds.size.width.as_f32();
    let h = bounds.size.height.as_f32();
    let x = bounds.origin.x.as_f32();
    let y = bounds.origin.y.as_f32();
    let p = |fx: f32, fy: f32| point(px(x + w * fx), px(y + h * fy));

    let quad = |window: &mut Window, left: f32, top: f32, right: f32, bottom: f32, radius: f32| {
        window.paint_quad(
            gpui::fill(
                Bounds::new(
                    p(left, top),
                    gpui::size(px(w * (right - left)), px(h * (bottom - top))),
                ),
                color,
            )
            .corner_radii(px(radius)),
        );
    };

    match glyph {
        Glyph::Play => fill_triangle(window, p(0.3, 0.2), p(0.3, 0.8), p(0.82, 0.5), color),
        Glyph::Pause => {
            quad(window, 0.3, 0.22, 0.42, 0.78, 1.0);
            quad(window, 0.58, 0.22, 0.7, 0.78, 1.0);
        }
        Glyph::Stop => quad(window, 0.28, 0.28, 0.72, 0.72, 1.5),
        Glyph::Prev => {
            quad(window, 0.26, 0.24, 0.34, 0.76, 1.0);
            fill_triangle(window, p(0.74, 0.22), p(0.74, 0.78), p(0.36, 0.5), color);
        }
        Glyph::Next => {
            fill_triangle(window, p(0.26, 0.22), p(0.26, 0.78), p(0.64, 0.5), color);
            quad(window, 0.66, 0.24, 0.74, 0.76, 1.0);
        }
        Glyph::Volume => {
            quad(window, 0.14, 0.4, 0.3, 0.6, 1.0);
            fill_triangle(window, p(0.3, 0.4), p(0.3, 0.6), p(0.46, 0.32), color);
            fill_triangle(window, p(0.3, 0.4), p(0.46, 0.68), p(0.46, 0.32), color);
            stroke_arc(
                window,
                p(0.55, 0.36),
                p(0.66, 0.5),
                p(0.55, 0.64),
                color,
                1.4,
            );
            stroke_arc(
                window,
                p(0.62, 0.26),
                p(0.8, 0.5),
                p(0.62, 0.74),
                color,
                1.4,
            );
        }
        Glyph::Search => {
            stroke_circle(window, p(0.44, 0.44), w * 0.24, color, 1.6);
            stroke_line(window, p(0.61, 0.61), p(0.82, 0.82), color, 1.8);
        }
        Glyph::Layout => {
            quad(window, 0.14, 0.22, 0.36, 0.78, 2.0);
            quad(window, 0.42, 0.22, 0.58, 0.78, 2.0);
            quad(window, 0.64, 0.22, 0.86, 0.78, 2.0);
        }
        Glyph::Settings => {
            stroke_circle(window, p(0.5, 0.5), w * 0.16, color, 1.6);
            for step in 0..6 {
                let angle = step as f32 / 6.0 * std::f32::consts::TAU;
                let from = p(0.5 + angle.cos() * 0.26, 0.5 + angle.sin() * 0.26);
                let to = p(0.5 + angle.cos() * 0.36, 0.5 + angle.sin() * 0.36);
                stroke_line(window, from, to, color, 1.4);
            }
        }
        Glyph::Theme => {
            stroke_circle(window, p(0.5, 0.5), w * 0.26, color, 1.6);
            for (dx, dy) in [(0.0, -0.36), (0.0, 0.36), (-0.36, 0.0), (0.36, 0.0)] {
                let from = p(0.5 + dx * 0.72, 0.5 + dy * 0.72);
                let to = p(0.5 + dx, 0.5 + dy);
                stroke_line(window, from, to, color, 1.4);
            }
        }
        Glyph::Library => {
            quad(window, 0.16, 0.26, 0.56, 0.66, 2.0);
            quad(window, 0.36, 0.4, 0.76, 0.8, 2.0);
        }
        Glyph::Local => {
            stroke_circle(window, p(0.36, 0.68), w * 0.14, color, 1.6);
            stroke_line(window, p(0.48, 0.68), p(0.62, 0.22), color, 1.6);
            stroke_line(window, p(0.62, 0.22), p(0.62, 0.5), color, 1.6);
            stroke_line(window, p(0.62, 0.22), p(0.78, 0.28), color, 1.6);
        }
        Glyph::Playlist => {
            for (index, (left, right)) in [(0.2, 0.72), (0.2, 0.82), (0.2, 0.62)]
                .into_iter()
                .enumerate()
            {
                let y0 = 0.3 + index as f32 * 0.18;
                quad(window, left, y0, right, y0 + 0.06, 1.0);
            }
        }
        Glyph::Folder => {
            quad(window, 0.14, 0.24, 0.46, 0.4, 1.0);
            quad(window, 0.14, 0.32, 0.86, 0.78, 1.5);
        }
        Glyph::Shuffle => {
            stroke_line(window, p(0.16, 0.3), p(0.34, 0.3), color, 1.6);
            stroke_line(window, p(0.34, 0.3), p(0.62, 0.7), color, 1.6);
            stroke_line(window, p(0.62, 0.7), p(0.72, 0.7), color, 1.6);
            stroke_line(window, p(0.16, 0.7), p(0.34, 0.7), color, 1.6);
            stroke_line(window, p(0.34, 0.7), p(0.62, 0.3), color, 1.6);
            stroke_line(window, p(0.62, 0.3), p(0.72, 0.3), color, 1.6);
            fill_triangle(window, p(0.7, 0.18), p(0.7, 0.42), p(0.88, 0.3), color);
            fill_triangle(window, p(0.7, 0.58), p(0.7, 0.82), p(0.88, 0.7), color);
        }
        Glyph::Repeat | Glyph::RepeatOne => {
            stroke_line(window, p(0.2, 0.5), p(0.2, 0.3), color, 1.6);
            stroke_line(window, p(0.2, 0.3), p(0.66, 0.3), color, 1.6);
            fill_triangle(window, p(0.64, 0.18), p(0.64, 0.42), p(0.82, 0.3), color);
            stroke_line(window, p(0.8, 0.5), p(0.8, 0.7), color, 1.6);
            stroke_line(window, p(0.8, 0.7), p(0.34, 0.7), color, 1.6);
            fill_triangle(window, p(0.36, 0.58), p(0.36, 0.82), p(0.18, 0.7), color);
            if glyph == Glyph::RepeatOne {
                quad(window, 0.46, 0.4, 0.54, 0.6, 0.0);
            }
        }
        Glyph::Remote => {
            stroke_circle(window, p(0.5, 0.5), w * 0.3, color, 1.5);
            stroke_line(window, p(0.2, 0.5), p(0.8, 0.5), color, 1.2);
            stroke_line(window, p(0.5, 0.2), p(0.5, 0.8), color, 1.2);
        }
    }
}

fn fill_triangle(
    window: &mut Window,
    a: Point<Pixels>,
    b: Point<Pixels>,
    c: Point<Pixels>,
    color: gpui::Hsla,
) {
    let mut path = PathBuilder::fill();
    path.move_to(a);
    path.line_to(b);
    path.line_to(c);
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn stroke_line(
    window: &mut Window,
    a: Point<Pixels>,
    b: Point<Pixels>,
    color: gpui::Hsla,
    width: f32,
) {
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(a);
    path.line_to(b);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn stroke_arc(
    window: &mut Window,
    start: Point<Pixels>,
    ctrl: Point<Pixels>,
    end: Point<Pixels>,
    color: gpui::Hsla,
    width: f32,
) {
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(start);
    path.curve_to(end, ctrl);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn stroke_circle(
    window: &mut Window,
    center: Point<Pixels>,
    radius: f32,
    color: gpui::Hsla,
    width: f32,
) {
    let steps = 24;
    let mut path = PathBuilder::stroke(px(width));
    for step in 0..=steps {
        let angle = step as f32 / steps as f32 * std::f32::consts::TAU;
        let point = point(
            px(center.x.as_f32() + radius * angle.cos()),
            px(center.y.as_f32() + radius * angle.sin()),
        );
        if step == 0 {
            path.move_to(point);
        } else {
            path.line_to(point);
        }
    }
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}
