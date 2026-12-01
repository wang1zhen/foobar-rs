//! 原生开窗冒烟：打开一个有可识别标题的窗口，并保持到用户或窗口管理器关闭。
//!
//! Linux 无显示环境可在独立 Xvfb 中用 ImageMagick 按 X11 window id 截图验证。

use std::rc::Rc;

use gpui::{
    App, Application, Bounds, Context, Platform, Render, TitlebarOptions, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size,
};

struct Smoke;

impl Render for Smoke {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0x101010))
            .text_color(rgb(0xffffff))
            .child("gpui smoke")
    }
}

fn platform() -> Rc<dyn Platform> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        gpui_linux::current_platform(false)
    }
    #[cfg(target_os = "macos")]
    {
        Rc::new(gpui_macos::MacPlatform::new(false))
    }
    #[cfg(target_os = "windows")]
    {
        Rc::new(gpui_windows::WindowsPlatform::new(false).expect("初始化 Windows 平台失败"))
    }
}

fn main() {
    Application::with_platform(platform()).run(|cx: &mut App| {
        let bounds = Bounds::centered(None, size(px(320.0), px(200.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("gpui-smoke".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |_, cx| cx.new(|_| Smoke),
        )
        .expect("打开窗口");
        eprintln!("gpui smoke: window opened");
    });
}
