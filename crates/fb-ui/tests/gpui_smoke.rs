//! 无显示环境下用 `TestAppContext` 验证 GPUI 测试窗口能打开并画出首帧。

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Context, Render, TestAppContext, Window, div, prelude::*, px, size};

struct Smoke {
    frames: Rc<Cell<u32>>,
}

impl Render for Smoke {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.frames.set(self.frames.get() + 1);
        div().size_full().child("gpui smoke")
    }
}

#[gpui::test]
fn opens_test_window_and_draws_first_frame(cx: &mut TestAppContext) {
    let frames = Rc::new(Cell::new(0));
    let handle = {
        let frames = frames.clone();
        cx.open_window(size(px(320.0), px(200.0)), move |_, _| Smoke { frames })
    };

    assert_eq!(cx.windows().len(), 1, "应打开一个测试窗口");
    assert_eq!(frames.get(), 1, "打开窗口时应画出首帧");

    let bounds = handle
        .update(cx, |_, window, _| window.bounds())
        .expect("窗口应仍可更新");
    assert_eq!(bounds.size.width, px(320.0));
    assert_eq!(bounds.size.height, px(200.0));
}
