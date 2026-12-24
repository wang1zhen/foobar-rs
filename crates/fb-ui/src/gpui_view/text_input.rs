//! 单行文本输入：搜索框的第一块地基，后续设置/远程/标签表单复用。
//!
//! 只实现单行：选择、退格/删除、方向/Home/End、系统剪贴板、IME 预编辑与
//! UTF-16 选择范围。字符输入交给 GPUI 的平台 `InputHandler`；这里不绑定全局
//! 快捷键，也不处理密码/多行。
//!
//! shortcut: 左右/退格按 Unicode 标量边界移动，emoji 组合簇可能被拆成多个
//! 标量；等真正需要字素簇时再补，不引第三方库。

use std::ops::Range;

use gpui::{
    AccessibleAction, App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, Element,
    ElementId, ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle,
    GlobalElementId, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, Render, Role, ShapedLine, SharedString,
    Style, TextRun, UTF16Selection, UnderlineStyle, Window, div, fill, point, prelude::*, px,
    relative, size,
};

use super::glyphs::{Glyph, icon};
use super::theme::{BODY_SIZE, Palette, RADIUS_FULL, SPACE_S, color};

/// 内容变化（键入、删除、IME 提交、预编辑更新）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TextChanged;

/// Enter 提交（设置字段用；搜索框没有订阅者）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Submitted;

/// Esc 取消编辑（设置字段用）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cancelled;

/// 服务器地址写入被拒（含 userinfo / query / fragment / 控制字符）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PasteRejected;

/// 密码/API Key 写入被拒（含 CR/LF/Tab 等待支持的控制字符）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SecretRejected;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InputStyle {
    Search,
    Field,
}

pub(crate) struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    /// 文本视口内的水平滚动量；按活动光标在绘制时调整。
    scroll_x: f32,
    is_selecting: bool,
    palette: Palette,
    style: InputStyle,
    element_id: SharedString,
    aria_label: SharedString,
    /// 密码类字段：字形/选区/AX 全部遮罩，复制剪切与平台读取不导出明文。
    secret: bool,
    /// 服务器地址字段：拒绝含 userinfo/query/fragment 的粘贴再写入内容。
    url_paste_guard: bool,
}

impl EventEmitter<TextChanged> for TextInput {}
impl EventEmitter<Submitted> for TextInput {}
impl EventEmitter<Cancelled> for TextInput {}
impl EventEmitter<PasteRejected> for TextInput {}
impl EventEmitter<SecretRejected> for TextInput {}

/// 密码/API Key 的遮罩字符；每个 Unicode 标量对应一个。
const MASK_CHAR: char = '•';

impl TextInput {
    pub(crate) fn new(
        placeholder: impl Into<SharedString>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_x: 0.0,
            is_selecting: false,
            palette,
            style: InputStyle::Search,
            element_id: "search-input".into(),
            aria_label: "搜索曲目、专辑、艺术家".into(),
            secret: false,
            url_paste_guard: false,
        }
    }

    /// 设置/表单字段：带初始值与独立 id/标签，不绘制搜索图标。
    pub(crate) fn field(
        id: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        initial: impl Into<SharedString>,
        aria_label: impl Into<SharedString>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Self {
        let content = initial.into();
        let caret = content.len();
        Self {
            focus_handle: cx.focus_handle().tab_stop(true),
            content,
            placeholder: placeholder.into(),
            selected_range: caret..caret,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_x: 0.0,
            is_selecting: false,
            palette,
            style: InputStyle::Field,
            element_id: id.into(),
            aria_label: aria_label.into(),
            secret: false,
            url_paste_guard: false,
        }
    }

    /// 密码/API Key 字段：真实 UTF-8 内容，显示与 AX 只给遮罩字形。
    pub(crate) fn field_secret(
        id: impl Into<SharedString>,
        placeholder: impl Into<SharedString>,
        aria_label: impl Into<SharedString>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = Self::field(id, placeholder, "", aria_label, palette, cx);
        input.secret = true;
        input
    }

    /// 服务器地址字段：所有写入口先做敏感信息检查，拒绝的内容不进入内容/选区/布局。
    pub(crate) fn with_url_paste_guard(mut self) -> Self {
        self.url_paste_guard = true;
        self
    }

    /// 外部把草稿重置为已提交值（Esc 取消/模型刷新）；不触发提交事件。
    pub(crate) fn set_placeholder(&mut self, placeholder: impl Into<SharedString>) {
        self.placeholder = placeholder.into();
    }

    pub(crate) fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        let content = text.into();
        if self.reject_control_chars(&content, cx)
            || (self.url_paste_guard
                && !content.is_empty()
                && self.reject_url_candidate(&content, cx))
        {
            return;
        }
        self.content = content;
        self.selected_range = self.content.len()..self.content.len();
        self.selection_reversed = false;
        self.marked_range = None;
        cx.notify();
    }

    pub(crate) fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    pub(crate) fn text(&self) -> &str {
        &self.content
    }

    /// 密码字段原子拒绝整次写入：保留原值/选区/预编辑，只发固定提示事件。
    fn reject_control_chars(&self, text: &str, cx: &mut Context<Self>) -> bool {
        if !self.secret || !text.chars().any(char::is_control) {
            return false;
        }
        cx.emit(SecretRejected);
        cx.notify();
        true
    }

    fn reject_url_candidate(&self, candidate: &str, cx: &mut Context<Self>) -> bool {
        if !sensitive_url_value(candidate) {
            return false;
        }
        cx.emit(PasteRejected);
        cx.notify();
        true
    }

    /// 实际绘制/AX 使用的文本；密码字段每个字符一个遮罩字形。
    fn display_text(&self) -> SharedString {
        if self.secret && !self.content.is_empty() {
            SharedString::from(MASK_CHAR.to_string().repeat(self.content.chars().count()))
        } else {
            self.content.clone()
        }
    }

    /// 内容 UTF-8 偏移 → 显示文本 UTF-8 偏移（遮罩时按字符数换算）。
    fn display_offset(&self, content_offset: usize) -> usize {
        if self.secret {
            let offset = content_offset.min(self.content.len());
            self.content[..offset].chars().count() * MASK_CHAR.len_utf8()
        } else {
            content_offset
        }
    }

    /// 显示文本 UTF-8 偏移 → 内容 UTF-8 偏移；落点按字符边界收敛。
    fn content_offset_from_display(&self, display: &str, display_offset: usize) -> usize {
        if !self.secret {
            return display_offset;
        }
        let offset = display_offset.min(display.len());
        let chars = display[..offset].chars().count();
        self.content
            .char_indices()
            .nth(chars)
            .map(|(index, _)| index)
            .unwrap_or(self.content.len())
    }

    pub(crate) fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    /// 失焦或不再组合时结束 marked 状态：预编辑文本按已输入内容保留。
    pub(crate) fn finish_composition(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.marked_range.take().is_some() {
            window.notify_text_input_changed(&self.focus_handle);
            cx.notify();
        }
    }

    pub(crate) fn set_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        if self.palette != palette {
            self.palette = palette;
            cx.notify();
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = &event.keystroke.modifiers;
        let command = modifiers.platform || modifiers.control;

        // 设置字段的显式提交/取消；IME 组合与按住重复 Enter/Esc 不重复提交。
        if !self.is_composing() && !modifiers.modified() {
            match event.keystroke.key.as_str() {
                "enter" if !event.is_held => {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.emit(Submitted);
                    return;
                }
                "escape" if !event.is_held => {
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.emit(Cancelled);
                    return;
                }
                _ => {}
            }
        }

        if command {
            match event.keystroke.key.as_str() {
                "a" => self.select_all(window, cx),
                "c" => self.copy(cx),
                "x" => self.cut(window, cx),
                "v" => self.paste(window, cx),
                _ => {}
            }
            return;
        }

        // 普通字符由平台 InputHandler 插入，避免和 key_char 重复。
        if event.keystroke.key_char.is_some() {
            return;
        }

        match event.keystroke.key.as_str() {
            "backspace" => self.backspace(window, cx),
            "delete" => self.delete(window, cx),
            "left" if modifiers.shift => self.select_to(
                previous_boundary(&self.content, self.cursor_offset()),
                window,
                cx,
            ),
            "left" => self.move_left(window, cx),
            "right" if modifiers.shift => self.select_to(
                next_boundary(&self.content, self.cursor_offset()),
                window,
                cx,
            ),
            "right" => self.move_right(window, cx),
            "home" => self.move_to(0, window, cx),
            "end" => self.move_to(self.content.len(), window, cx),
            _ => {}
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        self.is_selecting = true;
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    /// 无修饰左右键：有选区时只折叠到对应端点，不再额外移动一步。
    fn move_left(&mut self, window: &Window, cx: &mut Context<Self>) {
        let offset = if self.selected_range.is_empty() {
            previous_boundary(&self.content, self.cursor_offset())
        } else {
            self.selected_range.start
        };
        self.move_to(offset, window, cx);
    }

    fn move_right(&mut self, window: &Window, cx: &mut Context<Self>) {
        let offset = if self.selected_range.is_empty() {
            next_boundary(&self.content, self.cursor_offset())
        } else {
            self.selected_range.end
        };
        self.move_to(offset, window, cx);
    }

    fn select_all(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn backspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() || !self.selected_range.is_empty() {
            self.apply_text_replacement(None, "", window, cx);
            return;
        }
        let cursor = self.cursor_offset();
        let previous = previous_boundary(&self.content, cursor);
        if previous == cursor {
            window.play_system_bell();
            return;
        }
        let range = utf16_range_from_utf8(&self.content, &(previous..cursor));
        self.apply_text_replacement(Some(range), "", window, cx);
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() || !self.selected_range.is_empty() {
            self.apply_text_replacement(None, "", window, cx);
            return;
        }
        let cursor = self.cursor_offset();
        let next = next_boundary(&self.content, cursor);
        if next == cursor {
            window.play_system_bell();
            return;
        }
        let range = utf16_range_from_utf8(&self.content, &(cursor..next));
        self.apply_text_replacement(Some(range), "", window, cx);
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        // 密码保留原始粘贴内容做控制字符检查；URL 与普通字段维持换行转空格。
        if self.secret {
            self.replace_text_in_range(None, &text, window, cx);
        } else {
            self.replace_text_in_range(None, &text.replace('\n', " "), window, cx);
        }
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        // 密码字段绝不把明文写入剪贴板。
        if self.secret || self.selected_range.is_empty() {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.content[self.selected_range.clone()].to_owned(),
        ));
    }

    fn cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            return;
        }
        // 先删后复制：删除被候选守卫拒绝时，剪贴板保持不变。
        let selected = (!self.secret).then(|| self.content[self.selected_range.clone()].to_owned());
        if !self.apply_text_replacement(None, "", window, cx) {
            return;
        }
        if let Some(text) = selected {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    /// 接口边界是 UTF-16；内部 cursor 是 UTF-8 字节偏移。
    fn cursor_utf16(&self) -> usize {
        utf16_offset(&self.content, self.cursor_offset().min(self.content.len()))
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        let display = self.display_text();
        if line.text != display {
            return self.cursor_offset();
        }
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        let local_x = (position.x - bounds.left()).as_f32() + self.scroll_x;
        let line_width = line.x_for_index(display.len()).as_f32();
        let local_x = local_x.clamp(0.0, line_width);
        let display_offset = line.closest_index_for_x(px(local_x));
        self.content_offset_from_display(&display, display_offset)
    }

    /// 候选窗/选择服务在布局缺失时用的框内锚点。
    fn candidate_anchor(&self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        Bounds::new(
            point(bounds.left() + px(1.), bounds.top()),
            size(px(1.).min(bounds.size.width), bounds.size.height),
        )
    }

    /// AccessKit `SetValue`：整段替换也走同一条替换路径。
    fn set_value(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let range = 0..self.content.encode_utf16().count();
        self.replace_text_in_range(Some(range), value, window, cx);
    }

    /// AccessKit `ReplaceSelectedText`：复用当前选择/预编辑替换路径。
    fn replace_selected_text(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, value, window, cx);
    }

    fn emit_changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(TextChanged);
    }
}

impl TextInput {
    /// 统一候选/提交入口：守卫拒绝时返回 false，内容、选区、preedit、剪贴板调用方都不变。
    fn apply_text_replacement(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.reject_control_chars(new_text, cx) {
            return false;
        }
        let (content, selection) = replace_range(
            &self.content,
            range_utf16.as_ref(),
            self.marked_range.as_ref(),
            &self.selected_range,
            new_text,
        );
        // 空 replacement 也要校验候选：删除分隔符可能把 path 里的 @ 变成 userinfo。
        if self.url_paste_guard && self.reject_url_candidate(&content, cx) {
            return false;
        }
        self.content = content.into();
        self.selected_range = selection;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.emit_changed(cx);
        cx.notify();
        true
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        // 密码字段不向平台导出周围明文；输入法只拿到选择/长度范围。
        if self.secret {
            return None;
        }
        let range = utf8_range_from_utf16(&self.content, &range_utf16);
        actual_range.replace(utf16_range_from_utf8(&self.content, &range));
        Some(self.content[range].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: utf16_range_from_utf8(&self.content, &self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = utf8_range_from_utf16(&self.content, &range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| utf16_range_from_utf8(&self.content, range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_text_replacement(range_utf16, new_text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reject_control_chars(new_text, cx) {
            return;
        }
        let (content, selection, marked) = replace_and_mark_range(
            &self.content,
            range_utf16.as_ref(),
            self.marked_range.as_ref(),
            &self.selected_range,
            new_text,
            new_selected_range_utf16.as_ref(),
        );
        // 空 replacement（IME 删除）同样要校验候选。
        if self.url_paste_guard && self.reject_url_candidate(&content, cx) {
            return;
        }
        self.content = content.into();
        self.selected_range = selection;
        self.selection_reversed = false;
        self.marked_range = marked;
        window.notify_text_input_changed(&self.focus_handle);
        self.emit_changed(cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // 空文本、或 X11/Wayland 在预编辑后、重绘前立刻询问位置：返回框内锚点。
        let anchor = self.candidate_anchor(bounds);
        if self.content.is_empty() {
            return Some(anchor);
        }
        let Some(last_layout) = self.last_layout.as_ref() else {
            return Some(anchor);
        };
        let display = self.display_text();
        if last_layout.text != display {
            return Some(anchor);
        }

        let range = utf8_range_from_utf16(&self.content, &range_utf16);
        let start_display = self.display_offset(range.start);
        let end_display = self.display_offset(range.end);
        let width = bounds.size.width.as_f32().max(1.0);
        let start =
            (last_layout.x_for_index(start_display).as_f32() - self.scroll_x).clamp(0.0, width);
        let end = (last_layout.x_for_index(end_display).as_f32() - self.scroll_x).clamp(0.0, width);
        let (left, right) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        Some(Bounds::from_corners(
            point(bounds.left() + px(left), bounds.top()),
            point(bounds.left() + px(right), bounds.bottom()),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        position: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        // placeholder 不是真实字符：空内容永远落在 0。
        if self.content.is_empty() {
            return Some(0);
        }
        let Some(bounds) = self.last_bounds else {
            return Some(self.cursor_utf16());
        };
        let Some(last_layout) = self.last_layout.as_ref() else {
            return Some(self.cursor_utf16());
        };
        let display = self.display_text();
        if last_layout.text != display {
            return Some(self.cursor_utf16());
        }
        let width = last_layout.x_for_index(display.len()).as_f32();
        let local_x = ((position.x - bounds.left()).as_f32() + self.scroll_x).clamp(0.0, width);
        let display_index = last_layout.closest_index_for_x(px(local_x));
        let utf8_index = self.content_offset_from_display(&display, display_index);
        Some(utf16_offset(&self.content, utf8_index))
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let accent = color(p.primary);
        let set_value_view = cx.entity().downgrade();
        let replace_view = cx.entity().downgrade();
        let is_search = self.style == InputStyle::Search;
        let element_id = self.element_id.clone();
        let debug_id = element_id.clone();
        let content_height = if is_search { 22.0 } else { 20.0 };
        let display = self.display_text();
        let role = if self.secret {
            Role::PasswordInput
        } else if is_search {
            Role::SearchInput
        } else {
            Role::TextInput
        };
        div()
            .id(element_id)
            .debug_selector(move || debug_id.to_string())
            .track_focus(&self.focus_handle)
            .role(role)
            .aria_label(self.aria_label.clone())
            .aria_value(display)
            .aria_placeholder(self.placeholder.clone())
            .w_full()
            .h_full()
            .rounded(px(if is_search { RADIUS_FULL } else { 8.0 }))
            .bg(color(if is_search {
                p.surface_container
            } else {
                p.surface_container_high
            }))
            .when(!is_search, |el| {
                el.border_1().border_color(color(p.outline_variant))
            })
            .flex()
            .items_center()
            .gap(px(if is_search { SPACE_S } else { 0.0 }))
            .px(px(if is_search { 14.0 } else { 10.0 }))
            .text_size(px(BODY_SIZE))
            .line_height(px(20.))
            .text_color(color(p.on_surface))
            .cursor(CursorStyle::IBeam)
            .focus(|style| style.border_2().border_color(accent))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_a11y_action(AccessibleAction::SetValue, move |data, window, cx| {
                if let Some(gpui::accesskit::ActionData::Value(value)) = data {
                    set_value_view
                        .update(cx, |this, cx| this.set_value(value, window, cx))
                        .ok();
                }
            })
            .on_a11y_action(
                AccessibleAction::ReplaceSelectedText,
                move |data, window, cx| {
                    if let Some(gpui::accesskit::ActionData::Value(value)) = data {
                        replace_view
                            .update(cx, |this, cx| this.replace_selected_text(value, window, cx))
                            .ok();
                    }
                },
            )
            .when(is_search, |el| {
                el.child(icon(Glyph::Search, 16.0, color(p.on_surface_variant)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h(px(content_height))
                    .child(TextElement { input: cx.entity() }),
            )
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    scroll: f32,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // 失焦后结束 marked 状态；预编辑文本按已有内容保留。
        if self.input.read(cx).is_composing()
            && !self.input.read(cx).focus_handle.is_focused(window)
        {
            self.input
                .update(cx, |input, cx| input.finish_composition(window, cx));
        }
        let input = self.input.read(cx);
        let content = input.content.clone();
        let display = input.display_text();
        let selected_range = input.selected_range.clone();
        let selected_display =
            input.display_offset(selected_range.start)..input.display_offset(selected_range.end);
        let cursor = input.display_offset(input.cursor_offset().min(input.content.len()));
        let style = window.text_style();

        let (display_text, text_color) = if content.is_empty() {
            (
                input.placeholder.clone(),
                color(input.palette.on_surface_variant),
            )
        } else {
            (display, color(input.palette.on_surface))
        };

        let run = TextRun {
            len: display_text.len(),
            font: style.font(),
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let marked_display = input
            .marked_range
            .as_ref()
            .map(|range| input.display_offset(range.start)..input.display_offset(range.end));
        let runs = if let Some(marked_range) = marked_display.as_ref() {
            vec![
                TextRun {
                    len: marked_range.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: display_text.len() - marked_range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        };

        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);

        let viewport_width = bounds.size.width.as_f32().max(1.0);
        let line_width = line.x_for_index(line.text.len()).as_f32();
        let cursor_pos = line.x_for_index(cursor).as_f32();
        // 预留完整 caret 宽度；窄视口下 caret 自身也收窄，cap 不会把它压到右边界外。
        let caret_width = 2.0_f32.min(viewport_width);
        let mut scroll = input.scroll_x;
        if cursor_pos - scroll > viewport_width - caret_width {
            scroll = cursor_pos - viewport_width + caret_width;
        } else if cursor_pos < scroll {
            scroll = cursor_pos;
        }
        let max_scroll = (line_width - viewport_width + caret_width).max(0.0);
        scroll = scroll.clamp(0.0, max_scroll);
        let scroll_px = px(scroll);

        let accent = color(input.palette.primary);
        let (selection, cursor) = if selected_display.is_empty() || input.content.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(bounds.left() + px(cursor_pos) - scroll_px, bounds.top()),
                        size(px(caret_width), bounds.bottom() - bounds.top()),
                    ),
                    accent,
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(
                            bounds.left() + line.x_for_index(selected_display.start) - scroll_px,
                            bounds.top(),
                        ),
                        point(
                            bounds.left() + line.x_for_index(selected_display.end) - scroll_px,
                            bounds.bottom(),
                        ),
                    ),
                    accent.opacity(0.28),
                )),
                None,
            )
        };
        PrepaintState {
            line: Some(line),
            cursor,
            selection,
            scroll,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let scroll = prepaint.scroll;
        let mask = ContentMask { bounds };
        let line = prepaint.line.take().expect("prepaint must shape a line");
        window.with_content_mask(Some(mask), |window| {
            if let Some(selection) = prepaint.selection.take() {
                window.paint_quad(selection);
            }
            line.paint(
                point(bounds.left() - px(scroll), bounds.top()),
                window.line_height(),
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            )
            .ok();
            if focus_handle.is_focused(window)
                && let Some(cursor) = prepaint.cursor.take()
            {
                window.paint_quad(cursor);
            }
        });
        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
            input.scroll_x = scroll;
        });
    }
}

/// 服务器地址候选值的安全检查：userinfo、query、fragment 都不允许进入输入框。
///
/// 只检查这些明显位置，不声称能识别路径里的秘密；正常端口、IPv6 与部署子路径保留。
pub(crate) fn sensitive_url_value(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains('?') || trimmed.contains('#') {
        return true;
    }
    // 兼容 scheme 后带任意数量正/反斜杠的写法；无 scheme 的 userinfo 也按整体前缀检查。
    let mut rest = trimmed;
    if let Some((scheme, after)) = trimmed.split_once(':')
        && is_url_scheme(scheme)
        && after.starts_with(['/', '\\'])
    {
        rest = after.trim_start_matches(['/', '\\']);
    } else if rest.starts_with("//") || rest.starts_with("\\\\") {
        rest = rest.trim_start_matches(['/', '\\']);
    }
    let authority = rest.split(['/', '\\']).next().unwrap_or_default();
    authority.contains('@') || non_numeric_port_like(authority)
}

/// 拒绝 authority 里像 `user:pass` 的部分输入；正常端口与方括号 IPv6 保留。
///
/// 数字端口与 `user:123456` 无法区分，这里接受歧义（正常端口不应被误拒）。
fn non_numeric_port_like(authority: &str) -> bool {
    if authority.starts_with('[') {
        // 未闭合的 IPv6 仍在输入中；含 @ 的候选已在前面被拒绝。
        let Some(end) = authority.find(']') else {
            return false;
        };
        let suffix = &authority[end + 1..];
        return !(suffix.is_empty()
            || suffix
                .strip_prefix(':')
                .is_some_and(|port| port.chars().all(|ch| ch.is_ascii_digit())));
    }
    match authority.split_once(':') {
        None => false,
        Some((_, port)) => !(port.is_empty() || port.chars().all(|ch| ch.is_ascii_digit())),
    }
}

fn is_url_scheme(scheme: &str) -> bool {
    let mut chars = scheme.chars();
    chars.next().is_some_and(|ch| ch.is_ascii_alphabetic())
        && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
}

// ------------------------------------------------------------ UTF-16 与边界

fn utf16_offset(text: &str, offset: usize) -> usize {
    text[..offset].encode_utf16().count()
}

fn utf16_range_from_utf8(text: &str, range: &Range<usize>) -> Range<usize> {
    utf16_offset(text, range.start)..utf16_offset(text, range.end)
}

fn utf8_offset(text: &str, offset_utf16: usize) -> usize {
    let mut utf16_count = 0;
    for (index, ch) in text.char_indices() {
        if utf16_count >= offset_utf16 {
            return index;
        }
        utf16_count += ch.len_utf16();
    }
    text.len()
}

fn utf8_range_from_utf16(text: &str, range: &Range<usize>) -> Range<usize> {
    utf8_offset(text, range.start)..utf8_offset(text, range.end)
}

fn previous_boundary(text: &str, offset: usize) -> usize {
    text[..offset]
        .char_indices()
        .next_back()
        .map_or(0, |(index, _)| index)
}

fn next_boundary(text: &str, offset: usize) -> usize {
    text[offset..]
        .char_indices()
        .nth(1)
        .map_or(text.len(), |(index, _)| offset + index)
}

/// 替换 UTF-16 范围（或 IME 预编辑范围/当前选择）；返回新文本与光标。
fn replace_range(
    content: &str,
    range_utf16: Option<&Range<usize>>,
    marked: Option<&Range<usize>>,
    selection: &Range<usize>,
    new_text: &str,
) -> (String, Range<usize>) {
    let new_text = sanitize_single_line(new_text);
    let range = range_utf16
        .map(|range| utf8_range_from_utf16(content, range))
        .or_else(|| marked.cloned())
        .unwrap_or_else(|| selection.clone());
    let mut result = String::with_capacity(content.len() + new_text.len());
    result.push_str(&content[..range.start]);
    result.push_str(&new_text);
    result.push_str(&content[range.end..]);
    let caret = range.start + new_text.len();
    (result, caret..caret)
}

/// 单行输入：换行/制表符不进入内容（粘贴的换行已在调用方转成空格）。
fn sanitize_single_line(text: &str) -> String {
    text.chars()
        .filter(|ch| !matches!(ch, '\n' | '\r' | '\t'))
        .collect()
}

/// IME 预编辑：写入文本并记录 marked 范围，保留组合内选择。
fn replace_and_mark_range(
    content: &str,
    range_utf16: Option<&Range<usize>>,
    marked: Option<&Range<usize>>,
    selection: &Range<usize>,
    new_text: &str,
    new_selected_utf16: Option<&Range<usize>>,
) -> (String, Range<usize>, Option<Range<usize>>) {
    let new_text = sanitize_single_line(new_text);
    let range = range_utf16
        .map(|range| utf8_range_from_utf16(content, range))
        .or_else(|| marked.cloned())
        .unwrap_or_else(|| selection.clone());
    let mut result = String::with_capacity(content.len() + new_text.len());
    result.push_str(&content[..range.start]);
    result.push_str(&new_text);
    result.push_str(&content[range.end..]);

    let marked_range = if new_text.is_empty() {
        None
    } else {
        Some(range.start..range.start + new_text.len())
    };
    let selection = new_selected_utf16
        .map(|selected| {
            let start_utf16 = utf16_offset(&result, range.start);
            let inserted_len = new_text.encode_utf16().count();
            let start = utf8_offset(&result, start_utf16 + selected.start.min(inserted_len));
            let end = utf8_offset(&result, start_utf16 + selected.end.min(inserted_len));
            start..end
        })
        .unwrap_or_else(|| {
            let caret = range.start + new_text.len();
            caret..caret
        });
    (result, selection, marked_range)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_offsets_roundtrip_with_surrogate_pairs() {
        let text = "a水😀b";
        assert_eq!(utf16_offset(text, 0), 0);
        assert_eq!(utf16_offset(text, 1), 1);
        assert_eq!(utf16_offset(text, 4), 2);
        assert_eq!(utf16_offset(text, 8), 4);
        assert_eq!(utf16_offset(text, text.len()), 5);
        for offset in [0, 1, 4, 8, text.len()] {
            let utf16 = utf16_offset(text, offset);
            assert_eq!(utf8_offset(text, utf16), offset);
        }
        // 落在代理对中间的偏移收到字符边界，不会切坏 UTF-8。
        assert_eq!(utf8_offset(text, 3), 8);
    }

    #[test]
    fn replace_selected_surrogate_pair_uses_utf16_range() {
        let text = "a😀b";
        let (result, caret) = replace_range(text, Some(&(1..3)), None, &(0..0), "星");
        assert_eq!(result, "a星b");
        assert_eq!(caret, 4..4);
        assert_eq!(&result[caret.end..], "b");
    }

    #[test]
    fn composition_commit_replaces_marked_range() {
        let text = "周";
        let marked = 0..3;
        let (result, caret) = replace_range(text, None, Some(&marked), &(3..3), "杰伦");
        assert_eq!(result, "杰伦");
        assert_eq!(caret, 6..6);
    }

    #[test]
    fn marking_keeps_selection_inside_composition() {
        let (result, selection, marked) =
            replace_and_mark_range("ab", None, None, &(1..1), "zh", Some(&(1..2)));
        assert_eq!(result, "azhb");
        assert_eq!(marked, Some(1..3));
        assert_eq!(&result[selection.clone()], "h");

        let (result, selection, marked) = replace_and_mark_range(
            &result,
            None,
            marked.as_ref(),
            &selection,
            "周",
            Some(&(0..1)),
        );
        assert_eq!(result, "a周b");
        assert_eq!(marked, Some(1..4));
        assert_eq!(&result[selection], "周");
    }

    #[test]
    fn boundaries_move_by_unicode_scalar() {
        let text = "a水😀";
        assert_eq!(previous_boundary(text, 0), 0);
        assert_eq!(next_boundary(text, 0), 1);
        assert_eq!(next_boundary(text, 1), 4);
        assert_eq!(next_boundary(text, 4), 8);
        assert_eq!(previous_boundary(text, 4), 1);
        assert_eq!(previous_boundary(text, 8), 4);
        assert_eq!(next_boundary(text, 8), 8);
    }

    #[test]
    fn newlines_and_tabs_are_stripped_from_single_line_input() {
        let (result, caret) = replace_range("ab", None, None, &(1..1), "x\ny\tz");
        assert_eq!(result, "axyzb");
        assert_eq!(caret, 4..4);

        let (result, _, marked) = replace_and_mark_range("", None, None, &(0..0), "周\n杰", None);
        assert_eq!(result, "周杰");
        assert_eq!(marked, Some(0..6));
    }

    #[test]
    fn clearing_selection_restores_empty_state() {
        let text = "周杰伦";
        let (result, caret) = replace_range(text, None, None, &(0..9), "");
        assert_eq!(result, "");
        assert_eq!(caret, 0..0);
    }
}

#[cfg(test)]
mod gpui_view_tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::{TestAppContext, VisualTestContext, px};

    use super::*;

    struct Harness {
        input: Entity<TextInput>,
        focus: FocusHandle,
    }

    impl Render for Harness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size(px(160.))
                .track_focus(&self.focus)
                .child(self.input.clone())
        }
    }

    fn open(
        cx: &mut TestAppContext,
    ) -> (Entity<Harness>, Entity<TextInput>, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            let input = cx.new(|cx| TextInput::new("搜索", Palette::DARK, cx));
            let handle = input.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
            Harness { input, focus }
        });
        let input = cx.update(|_, app| view.read(app).input.clone());
        (view, input, cx)
    }

    fn contains(bounds: Bounds<Pixels>, rect: Bounds<Pixels>) -> bool {
        rect.left().as_f32() >= bounds.left().as_f32() - 0.5
            && rect.right().as_f32() <= bounds.right().as_f32() + 0.5
            && rect.top().as_f32() >= bounds.top().as_f32() - 0.5
            && rect.bottom().as_f32() <= bounds.bottom().as_f32() + 0.5
    }

    fn open_secret(
        cx: &mut TestAppContext,
    ) -> (Entity<Harness>, Entity<TextInput>, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            let input = cx.new(|cx| {
                TextInput::field_secret("secret-field", "密码", "密码", Palette::DARK, cx)
            });
            let handle = input.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
            Harness { input, focus }
        });
        let input = cx.update(|_, app| view.read(app).input.clone());
        (view, input, cx)
    }

    fn open_url_guard(
        cx: &mut TestAppContext,
    ) -> (Entity<Harness>, Entity<TextInput>, &mut VisualTestContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus = cx.focus_handle();
            let input = cx.new(|cx| {
                TextInput::field("url-field", "服务器", "", "服务器", Palette::DARK, cx)
                    .with_url_paste_guard()
            });
            let handle = input.read(cx).focus_handle().clone();
            window.focus(&handle, cx);
            Harness { input, focus }
        });
        let input = cx.update(|_, app| view.read(app).input.clone());
        (view, input, cx)
    }

    #[gpui::test]
    fn secret_field_masks_display_and_platform_reads(cx: &mut TestAppContext) {
        let (_view, input, cx) = open_secret(cx);
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(None, "a水😀b", window, cx);
            });
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        let (text, display, layout_text) = cx.update(|_, app| {
            let input = input.read(app);
            (
                input.text().to_owned(),
                input.display_text().to_string(),
                input
                    .last_layout
                    .as_ref()
                    .map(|layout| layout.text.to_string()),
            )
        });
        assert!(text == "a水😀b", "内部仍是真实 UTF-8");
        assert!(display == "••••", "显示应为四个遮罩字形");
        assert!(layout_text.is_some_and(|layout| layout == "••••"));
        assert!(!display.contains('水') && !display.contains('😀'));

        // 平台周围文本读取不返回明文。
        let read = cx.update(|window, app| {
            input.update(app, |input, cx| {
                let mut actual = None;
                let text = input.text_for_range(0..5, &mut actual, window, cx);
                (text, actual)
            })
        });
        assert!(read.0.is_none(), "密码字段不得向平台导出明文");

        // UTF-16 选择范围仍可用；显示偏移按遮罩字形换算。
        let (utf16, start_display, end_display) = cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_selected_text_range(1..4, window, cx);
                let utf16 = input.selected_text_range(false, window, cx).unwrap().range;
                (
                    utf16,
                    input.display_offset(input.selected_range.start),
                    input.display_offset(input.selected_range.end),
                )
            })
        });
        assert_eq!(utf16, 1..4);
        assert_eq!((start_display, end_display), (3, 9));

        // 显示偏移能安全回到内容边界（ASCII/CJK/emoji）。
        for (content_offset, display_offset) in [(0, 0), (1, 3), (4, 6), (8, 9), (9, 12)] {
            let mapped = cx.update(|_, app| {
                let input = input.read(app);
                let display = input.display_text();
                (
                    input.display_offset(content_offset),
                    input.content_offset_from_display(&display, display_offset),
                )
            });
            assert_eq!(mapped, (display_offset, content_offset));
        }
    }

    #[gpui::test]
    fn secret_field_never_copies_or_cuts_to_clipboard(cx: &mut TestAppContext) {
        let (_view, input, cx) = open_secret(cx);
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(None, "p 水😀", window, cx);
                input.set_selected_text_range(0..5, window, cx);
            });
        });
        cx.update(|_, app| {
            app.write_to_clipboard(ClipboardItem::new_string("sentinel".to_owned()))
        });
        cx.update(|_, app| {
            input.update(app, |input, cx| input.copy(cx));
        });
        let clipboard = cx.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()));
        assert!(
            clipboard.as_deref() == Some("sentinel"),
            "密码 copy 不得写入剪贴板"
        );

        cx.update(|window, app| {
            input.update(app, |input, cx| input.cut(window, cx));
        });
        let clipboard = cx.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()));
        let text = cx.update(|_, app| input.read(app).text().to_owned());
        assert!(
            clipboard.as_deref() == Some("sentinel"),
            "密码 cut 不得写入剪贴板"
        );
        assert!(text.is_empty(), "cut 仍应删除选中的密码字符");
    }

    #[gpui::test]
    fn secret_field_masks_ime_marked_range(cx: &mut TestAppContext) {
        let (_view, input, cx) = open_secret(cx);
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_and_mark_text_in_range(None, "周", Some(1..1), window, cx);
            });
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let (display, marked) = cx.update(|_, app| {
            let input = input.read(app);
            let display = input.display_text().to_string();
            let marked = input
                .marked_range
                .as_ref()
                .map(|range| input.display_offset(range.start)..input.display_offset(range.end));
            (display, marked)
        });
        assert!(display == "•");
        assert!(marked == Some(0..3), "marked 范围按遮罩字形映射");
    }

    #[gpui::test]
    fn url_paste_guard_rejects_sensitive_text_before_display(cx: &mut TestAppContext) {
        let (_view, input, cx) = open_url_guard(cx);
        let rejected = Rc::new(Cell::new(0));
        let counter = rejected.clone();
        let _sub = cx.update(|_, app| {
            input.update(app, |_, cx| {
                cx.subscribe_self(move |_, _: &PasteRejected, _| {
                    counter.set(counter.get() + 1);
                })
            })
        });

        for sensitive in [
            "https://user:secret@music.example.com/library",
            "https://music.example.com/library?token=abc",
            "https://music.example.com/library#frag",
        ] {
            cx.update(|_, app| {
                app.write_to_clipboard(ClipboardItem::new_string(sensitive.to_owned()))
            });
            cx.update(|window, app| {
                input.update(app, |input, cx| input.paste(window, cx));
            });
            let text = cx.update(|_, app| input.read(app).text().to_owned());
            assert!(text.is_empty(), "敏感粘贴不得进入输入内容");
        }
        assert_eq!(rejected.get(), 3, "每次拒绝都应通知界面");

        cx.update(|_, app| {
            app.write_to_clipboard(ClipboardItem::new_string(
                "https://music.example.com/team/navidrome".to_owned(),
            ))
        });
        cx.update(|window, app| {
            input.update(app, |input, cx| input.paste(window, cx));
        });
        let text = cx.update(|_, app| input.read(app).text().to_owned());
        assert_eq!(text, "https://music.example.com/team/navidrome");
        assert_eq!(rejected.get(), 3, "正常部署子路径应允许");
    }

    #[test]
    fn sensitive_url_detection_covers_userinfo_query_fragment_and_partials() {
        for bad in [
            "https://user:pass@music.example.com/navidrome",
            "https://music.example.com/?token=1",
            "https://music.example.com/#token",
            "u:dummy@host",
            r"https:\\u:dummy@host",
            "//u:dummy@host",
            "https://user:dummy",
            "user:dummy",
            "https://host:abc",
        ] {
            assert!(sensitive_url_value(bad), "应拒绝敏感候选地址");
        }
        for good in [
            "https://music.example.com/team/navidrome",
            "http://10.0.0.2:4533",
            "https://[::1]:4533/team",
            "https://music.example.com/team@navidrome",
            "/team@navidrome",
            "https://host:4533",
            "https://host:",
            "https://host:45",
            "https://[",
            "https://[::1",
            "",
        ] {
            assert!(!sensitive_url_value(good), "不应误拒正常地址");
        }
    }

    #[gpui::test]
    fn url_guard_checks_full_candidate_for_every_write_path(cx: &mut TestAppContext) {
        let (_view, input, cx) = open_url_guard(cx);
        let rejected = Rc::new(Cell::new(0));
        let counter = rejected.clone();
        let _sub = cx.update(|_, app| {
            input.update(app, |_, cx| {
                cx.subscribe_self(move |_, _: &PasteRejected, _| {
                    counter.set(counter.get() + 1);
                })
            })
        });

        // 先合法写入 scheme，再分段粘贴 userinfo 片段。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(None, "https://", window, cx);
            });
        });
        cx.update(|_, app| {
            app.write_to_clipboard(ClipboardItem::new_string("u:dummy@host".to_owned()))
        });
        cx.update(|window, app| {
            input.update(app, |input, cx| input.paste(window, cx));
        });
        let (text, selection) = cx.update(|_, app| {
            let input = input.read(app);
            (input.text().to_owned(), input.selected_range.clone())
        });
        assert!(text == "https://", "分段粘贴不得进入内容");
        assert!(selection == (8..8), "拒绝后应保留原选区");
        assert_eq!(rejected.get(), 1);

        // 更细的分段：先粘 `u:dummy`（无 @ 也拒绝），再粘 `@host`。
        for fragment in ["u:dummy", "@host"] {
            cx.update(|_, app| {
                app.write_to_clipboard(ClipboardItem::new_string(fragment.to_owned()))
            });
            cx.update(|window, app| {
                input.update(app, |input, cx| input.paste(window, cx));
            });
        }
        let (text, selection) = cx.update(|_, app| {
            let input = input.read(app);
            (input.text().to_owned(), input.selected_range.clone())
        });
        assert!(text == "https://", "分段 userinfo 不得进入内容");
        assert!(selection == (8..8));
        assert_eq!(rejected.get(), 3);

        // IME 预编辑 / commit。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_and_mark_text_in_range(None, "u:dummy@host", Some(0..1), window, cx);
            });
        });
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(Some(8..8), "u:dummy@host", window, cx);
            });
        });
        let (text, marked) = cx.update(|_, app| {
            let input = input.read(app);
            (input.text().to_owned(), input.marked_range.clone())
        });
        assert!(text == "https://", "IME 写入不得进入内容");
        assert!(marked.is_none(), "拒绝后不应留下预编辑");
        assert_eq!(rejected.get(), 5);

        // AX SetValue / ReplaceSelectedText。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_value("https://u:dummy@host", window, cx);
                input.set_selected_text_range(0..8, window, cx);
                input.replace_selected_text("https://u:dummy@host", window, cx);
            });
        });
        let text = cx.update(|_, app| input.read(app).text().to_owned());
        assert!(text == "https://", "AX 覆盖不得进入内容");
        assert_eq!(rejected.get(), 7);

        // 正常部署子路径与端口/IPv6 仍可写入。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(
                    Some(8..8),
                    "music.example.com:4533/team/navidrome",
                    window,
                    cx,
                );
            });
        });
        let text = cx.update(|_, app| input.read(app).text().to_owned());
        assert_eq!(text, "https://music.example.com:4533/team/navidrome");
        assert_eq!(rejected.get(), 7);
    }

    #[gpui::test]
    fn url_guard_checks_empty_replacement_and_keeps_selection(cx: &mut TestAppContext) {
        let (_view, input, cx) = open_url_guard(cx);
        let rejected = Rc::new(Cell::new(0));
        let counter = rejected.clone();
        let _sub = cx.update(|_, app| {
            input.update(app, |_, cx| {
                cx.subscribe_self(move |_, _: &PasteRejected, _| {
                    counter.set(counter.get() + 1);
                })
            })
        });

        let original = "https://music.example/stream-token@other.example";
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(None, original, window, cx);
            });
        });
        let slash = original.find("/stream").expect("path separator");
        let slash_utf16 = utf16_offset(original, slash);
        let len_utf16 = original.encode_utf16().count();

        // 普通 Delete：光标在分隔符前，删除后会把路径里的 @ 变成 userinfo。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_selected_text_range(slash_utf16..slash_utf16, window, cx);
                input.delete(window, cx);
            });
        });
        let (text, selection) = cx.update(|_, app| {
            let input = input.read(app);
            (input.text().to_owned(), input.selected_range.clone())
        });
        assert!(text == original, "拒绝后应保留原值");
        assert_eq!(selection, slash..slash, "拒绝后应保留原光标");
        assert_eq!(rejected.get(), 1);

        // 普通 Backspace：光标在分隔符后，同样整次拒绝。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_selected_text_range(slash_utf16 + 1..slash_utf16 + 1, window, cx);
                input.backspace(window, cx);
            });
        });
        let (text, selection) = cx.update(|_, app| {
            let input = input.read(app);
            (input.text().to_owned(), input.selected_range.clone())
        });
        assert!(text == original);
        assert_eq!(selection, slash + 1..slash + 1);
        assert_eq!(rejected.get(), 2);

        // 选区删除（空 replacement）同样校验候选。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_selected_text_range(slash_utf16..slash_utf16 + 1, window, cx);
                input.replace_text_in_range(None, "", window, cx);
            });
        });
        let (text, selection) = cx.update(|_, app| {
            let input = input.read(app);
            (input.text().to_owned(), input.selected_range.clone())
        });
        assert!(text == original);
        assert_eq!(selection, slash..slash + 1);
        assert_eq!(rejected.get(), 3);

        // IME 删除（marked 路径＋空 replacement）。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_and_mark_text_in_range(
                    Some(slash_utf16..slash_utf16 + 1),
                    "",
                    None,
                    window,
                    cx,
                );
            });
        });
        let (text, selection, marked) = cx.update(|_, app| {
            let input = input.read(app);
            (
                input.text().to_owned(),
                input.selected_range.clone(),
                input.marked_range.clone(),
            )
        });
        assert!(text == original);
        assert_eq!(selection, slash..slash + 1);
        assert!(marked.is_none());
        assert_eq!(rejected.get(), 4);

        // Cut：删除先被拒绝时不得改动剪贴板。
        cx.update(|_, app| {
            app.write_to_clipboard(ClipboardItem::new_string("sentinel".to_owned()))
        });
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_selected_text_range(slash_utf16..slash_utf16 + 1, window, cx);
                input.cut(window, cx);
            });
        });
        let (text, selection) = cx.update(|_, app| {
            let input = input.read(app);
            (input.text().to_owned(), input.selected_range.clone())
        });
        let clipboard = cx.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()));
        assert!(text == original, "被拒的 Cut 不得删除内容");
        assert_eq!(selection, slash..slash + 1);
        assert!(
            clipboard.as_deref() == Some("sentinel"),
            "被拒的 Cut 不得复制"
        );
        assert_eq!(rejected.get(), 5);

        // 普通删除仍可用：删掉末尾字符不会形成 userinfo。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_selected_text_range(len_utf16 - 1..len_utf16, window, cx);
                input.replace_text_in_range(None, "", window, cx);
            });
        });
        let text = cx.update(|_, app| input.read(app).text().to_owned());
        assert!(
            text.as_str() == &original[..original.len() - 1],
            "安全删除应继续成功"
        );

        // 整字段清空仍可用。
        let len_utf16 = text.encode_utf16().count();
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_selected_text_range(0..len_utf16, window, cx);
                input.replace_text_in_range(None, "", window, cx);
            });
        });
        let (text, selection) = cx.update(|_, app| {
            let input = input.read(app);
            (input.text().to_owned(), input.selected_range.clone())
        });
        assert!(text.is_empty(), "整字段清空应成功");
        assert_eq!(selection, 0..0);

        // 成功 Cut 仍先删除再复制。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(None, "abc", window, cx);
                input.set_selected_text_range(0..1, window, cx);
                input.cut(window, cx);
            });
        });
        let text = cx.update(|_, app| input.read(app).text().to_owned());
        let clipboard = cx.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(text, "bc");
        assert!(clipboard.as_deref() == Some("a"));
    }

    #[gpui::test]
    fn secret_field_rejects_control_chars_atomically(cx: &mut TestAppContext) {
        let (_view, input, cx) = open_secret(cx);
        let rejected = Rc::new(Cell::new(0));
        let counter = rejected.clone();
        let _sub = cx.update(|_, app| {
            input.update(app, |_, cx| {
                cx.subscribe_self(move |_, _: &SecretRejected, _| {
                    counter.set(counter.get() + 1);
                })
            })
        });

        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(None, "abc", window, cx);
                input.set_selected_text_range(1..2, window, cx);
            });
        });

        // 粘贴换行：整次拒绝，保留原值与选区。
        cx.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string("x\ny".to_owned())));
        cx.update(|window, app| {
            input.update(app, |input, cx| input.paste(window, cx));
        });
        // IME 预编辑 Tab。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_and_mark_text_in_range(None, "\t", Some(0..1), window, cx);
            });
        });
        // AX SetValue / ReplaceSelectedText。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_value("a\nb", window, cx);
                input.replace_selected_text("a\tb", window, cx);
            });
        });
        // 其它控制字符（BEL）同样整次拒绝。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(Some(3..3), "a\u{7}b", window, cx);
            });
        });
        let (text, selection, marked) = cx.update(|_, app| {
            let input = input.read(app);
            (
                input.text().to_owned(),
                input.selected_range.clone(),
                input.marked_range.clone(),
            )
        });
        assert!(text == "abc", "非法控制字符不得改写密码");
        assert!(selection == (1..2), "拒绝后应保留原选区");
        assert!(marked.is_none());
        assert_eq!(rejected.get(), 5);

        // 正常空格/CJK/emoji 仍允许。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(Some(3..3), " 水😀 ", window, cx);
            });
        });
        let text = cx.update(|_, app| input.read(app).text().to_owned());
        assert!(text == "abc 水😀 ");
        assert_eq!(rejected.get(), 5);
    }

    #[gpui::test]
    fn long_text_scrolls_and_keeps_caret_inside(cx: &mut TestAppContext) {
        let (_view, input, cx) = open(cx);
        let long = "很长的搜索词".repeat(40);
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(None, &long, window, cx);
            });
        });
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        let (scroll, bounds, caret_x) = cx.update(|_, app| {
            let input = input.read(app);
            let layout = input.last_layout.as_ref().expect("应已排版");
            let caret_x = layout.x_for_index(input.content.len()).as_f32();
            (
                input.scroll_x,
                input.last_bounds.expect("应有视口"),
                caret_x,
            )
        });
        let width = bounds.size.width.as_f32();
        let caret_width = 2.0_f32.min(width);
        assert!(scroll > 0.0, "长文本应产生水平滚动");
        let caret_in_view = caret_x - scroll;
        assert!(
            caret_in_view < width - 1.0,
            "EOF caret 不应压在右边界上：caret={caret_in_view} width={width}"
        );
        assert!(
            caret_in_view + caret_width <= width + 0.01,
            "完整 caret 应位于视口内：caret={caret_in_view} width={width}"
        );
        assert!(
            caret_in_view >= 0.0,
            "caret 不应被滚到视口左侧：caret={caret_in_view} scroll={scroll}"
        );

        // 鼠标 hit-test 使用同一水平偏移：滚到末尾后，左边缘不再是文本开头。
        let index = cx.update(|_, app| {
            let input = input.read(app);
            input.index_for_mouse_position(point(bounds.left() + px(2.), bounds.center().y))
        });
        assert!(index > 0, "滚动后左边缘命中应落在文本中段：{index}");
    }

    #[gpui::test]
    fn empty_and_stale_layout_return_inside_anchor(cx: &mut TestAppContext) {
        let (_view, input, cx) = open(cx);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();

        let bounds = cx.update(|_, app| input.read(app).last_bounds.expect("应有视口"));
        let empty = cx
            .update(|window, app| {
                input.update(app, |input, cx| {
                    input.bounds_for_range(0..0, bounds, window, cx)
                })
            })
            .expect("空文本也应返回候选锚点");
        assert!(contains(bounds, empty), "空文本锚点应在框内：{empty:?}");

        // 预编辑刚写入、尚未重绘时立即询问位置（X11/Wayland 常见）。
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_and_mark_text_in_range(None, "zh", Some(1..2), window, cx);
            });
        });
        let stale = cx
            .update(|window, app| {
                input.update(app, |input, cx| {
                    input.bounds_for_range(0..1, bounds, window, cx)
                })
            })
            .expect("stale layout 也应返回候选锚点");
        assert!(contains(bounds, stale), "stale 锚点应在框内：{stale:?}");
    }

    #[gpui::test]
    fn left_right_collapse_selection_to_endpoints(cx: &mut TestAppContext) {
        let (_view, input, cx) = open(cx);
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(None, "abc", window, cx);
                input.set_selected_text_range(1..2, window, cx);
            });
        });

        cx.update(|window, app| {
            input.update(app, |input, cx| input.move_left(window, cx));
        });
        assert_eq!(
            cx.update(|_, app| input.read(app).selected_range.clone()),
            1..1,
            "左键应折叠到选区起点"
        );

        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_selected_text_range(1..2, window, cx);
                input.move_right(window, cx);
            });
        });
        assert_eq!(
            cx.update(|_, app| input.read(app).selected_range.clone()),
            2..2,
            "右键应折叠到选区终点"
        );
    }

    #[gpui::test]
    fn character_index_fallback_returns_utf16_for_stale_or_missing_layout(cx: &mut TestAppContext) {
        let (_view, input, cx) = open(cx);
        let stale_layout = cx.update(|_, app| input.read(app).last_layout.clone());

        // 写入“周”后立刻把 layout 回退成旧文本，在同一帧内查询，走 stale fallback。
        let index = cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(None, "周", window, cx);
                input.last_layout = stale_layout;
                input.character_index_for_point(gpui::point(px(0.), px(0.)), window, cx)
            })
        });
        assert_eq!(index, Some(1), "“周”应返回 1 个 UTF-16 单元，而不是 3 字节");

        // 代理对：UTF-8 4 字节，UTF-16 2 单元；缺 layout 路径。
        let index = cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_text_in_range(Some(0..1), "😀", window, cx);
                input.last_layout = None;
                input.character_index_for_point(gpui::point(px(0.), px(0.)), window, cx)
            })
        });
        assert_eq!(index, Some(2), "surrogate pair 应返回 2 个 UTF-16 单元");

        // 完全没有 shaped layout / bounds 时也走同一 UTF-16 转换。
        let index = cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.last_layout = None;
                input.last_bounds = None;
                input.character_index_for_point(gpui::point(px(0.), px(0.)), window, cx)
            })
        });
        assert_eq!(index, Some(2), "缺少 layout 时也应返回 UTF-16 偏移");
    }

    #[gpui::test]
    fn a11y_set_value_and_replace_selected_text_apply_events(cx: &mut TestAppContext) {
        let (_view, input, cx) = open(cx);
        let changes = Rc::new(Cell::new(0));
        let counter = changes.clone();
        let _sub = cx.update(|_, app| {
            input.update(app, |_, cx| {
                cx.subscribe_self(move |_, _: &TextChanged, _| {
                    counter.set(counter.get() + 1);
                })
            })
        });

        cx.update(|window, app| {
            input.update(app, |input, cx| input.set_value("周杰伦", window, cx));
        });
        let (text, selection) = cx.update(|_, app| {
            let input = input.read(app);
            (input.text().to_owned(), input.selected_range.clone())
        });
        assert_eq!(text, "周杰伦");
        assert_eq!(selection, 9..9, "SetValue 后光标在末尾");
        assert_eq!(changes.get(), 1, "SetValue 应发一次搜索变化");

        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.set_selected_text_range(0..2, window, cx);
                input.replace_selected_text("星", window, cx);
            });
        });
        let (text, selection) = cx.update(|_, app| {
            let input = input.read(app);
            (input.text().to_owned(), input.selected_range.clone())
        });
        assert_eq!(text, "星伦");
        assert_eq!(selection, 3..3);
        assert_eq!(changes.get(), 2, "ReplaceSelectedText 应再发一次变化");
    }

    #[gpui::test]
    fn focus_loss_ends_composition_without_losing_text(cx: &mut TestAppContext) {
        let (view, input, cx) = open(cx);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.update(|window, app| {
            input.update(app, |input, cx| {
                input.replace_and_mark_text_in_range(None, "zh", Some(1..2), window, cx);
            });
        });
        assert!(cx.update(|_, app| input.read(app).is_composing()));

        let other = cx.update(|_, app| view.read(app).focus.clone());
        cx.update(|window, app| {
            app.activate(true);
            window.focus(&other, app);
            let _ = window.draw(app);
        });
        cx.run_until_parked();

        assert!(
            !cx.update(|_, app| input.read(app).is_composing()),
            "失焦后不应遗留 marked 状态"
        );
        assert_eq!(
            cx.update(|_, app| input.read(app).text().to_owned()),
            "zh",
            "已输入的组合文本按内容保留"
        );
    }
}
