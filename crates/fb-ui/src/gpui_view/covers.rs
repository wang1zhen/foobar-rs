//! 真实封面的一次性 GPUI 转换与按内容 hash 的呈现缓存。
//!
//! `UiModel.covers` 给的是行优先 RGBA8；这里在首次显示时转成 GPUI 需要的
//! BGRA `RenderImage`（经 PAM 交给 GPUI 解码），按 hash 缓存。界面只报告正在显示
//! 哪些封面，由宿主决定 `UiModel.covers` 里保留多少；宿主拿走之后由 `retain`
//! 释放对应的渲染图和显存纹理。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Image, ImageFormat, ObjectFit, RenderImage, SvgRenderer, Window, div, img, px,
};

use crate::model::CoverImage;

use super::theme::{Palette, RADIUS_M, color, cover_tint};

pub(crate) struct CoverCache {
    images: HashMap<String, Arc<RenderImage>>,
    /// 坏图/零尺寸按 hash 做否定缓存，避免每帧重复解码。
    failed: HashSet<String>,
    /// 最近一帧用到的 key，包括还没有图片的。
    visible: HashSet<String>,
    /// 已移出缓存、等下一帧从显存纹理集中删除的图片。
    released: Vec<Arc<RenderImage>>,
}

impl CoverCache {
    pub(crate) fn new() -> Self {
        Self {
            images: HashMap::new(),
            failed: HashSet::new(),
            visible: HashSet::new(),
            released: Vec::new(),
        }
    }

    /// 只保留仍被专辑引用且模型里仍存在的 hash；换图或删除都释放旧图。
    pub(crate) fn retain(&mut self, keep: &HashSet<&str>) {
        let removed = self
            .images
            .extract_if(|key, _| !keep.contains(key.as_str()))
            .map(|(_, image)| image);
        self.released.extend(removed);
        self.failed.retain(|key| keep.contains(key.as_str()));
    }

    /// 每帧渲染前调用：重新统计可见封面，释放不再使用的纹理。
    pub(crate) fn begin_frame(&mut self, window: &mut Window, cx: &mut App) {
        self.visible.clear();
        for image in self.released.drain(..) {
            cx.drop_image(image, Some(window));
        }
    }

    pub(crate) fn visible(&self) -> Vec<String> {
        self.visible.iter().cloned().collect()
    }

    /// 仅在槽位真正要显示时准备；同 hash 直接复用同一 `Arc<RenderImage>`。
    pub(crate) fn get(
        &mut self,
        key: Option<&str>,
        covers: &HashMap<String, Arc<CoverImage>>,
    ) -> Option<Arc<RenderImage>> {
        let key = key?;
        if !self.visible.contains(key) {
            self.visible.insert(key.to_owned());
        }
        if let Some(image) = self.images.get(key) {
            return Some(Arc::clone(image));
        }
        if self.failed.contains(key) {
            return None;
        }
        let source = covers.get(key)?;
        let Some(image) = render_image(source) else {
            self.failed.insert(key.to_owned());
            return None;
        };
        self.images.insert(key.to_owned(), Arc::clone(&image));
        Some(image)
    }

    /// 封面槽内容：有真实图则铺满裁切，否则沿用生成式占位圆点。
    pub(crate) fn element(
        &mut self,
        covers: &HashMap<String, Arc<CoverImage>>,
        key: Option<&str>,
        seed: u32,
        side: f32,
        p: &Palette,
    ) -> AnyElement {
        if let Some(image) = self.get(key, covers) {
            let debug_key = key.unwrap_or_default().to_owned();
            return div()
                .absolute()
                .inset_0()
                .debug_selector(move || format!("cover-image-{debug_key}"))
                .child(
                    img(image)
                        .size_full()
                        .rounded(px(RADIUS_M))
                        .object_fit(ObjectFit::Cover),
                )
                .into_any_element();
        }
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .size(px(side * 0.3))
                    .rounded_full()
                    .bg(color(cover_tint(p, seed)).opacity(0.55)),
            )
            .into_any_element()
    }

    #[doc(hidden)]
    pub(crate) fn keys_for_test(&self) -> Vec<String> {
        self.images.keys().cloned().collect()
    }

    #[cfg(test)]
    pub(crate) fn failed_for_test(&self) -> Vec<String> {
        self.failed.iter().cloned().collect()
    }
}

/// RGBA8 → PAM（RGB_ALPHA）→ GPUI 解码为 BGRA `RenderImage`。
///
/// 只在首次显示某个 hash 时执行一次；坏尺寸或解码失败返回 `None` 并保留占位。
fn render_image(cover: &CoverImage) -> Option<Arc<RenderImage>> {
    let [width, height] = cover.size();
    if width == 0 || height == 0 {
        return None;
    }
    let mut bytes = format!(
        "P7\nWIDTH {width}\nHEIGHT {height}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n"
    )
    .into_bytes();
    bytes.extend_from_slice(cover.pixels());
    let image = Image::from_bytes(ImageFormat::Pnm, bytes);
    image.to_image_data(SvgRenderer::new(Arc::new(()))).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::DevicePixels;

    fn cover(size: [usize; 2], pixels: Vec<u8>) -> Arc<CoverImage> {
        Arc::new(CoverImage::new(size, pixels).expect("valid cover"))
    }

    #[test]
    fn converts_rgba_to_bgra_and_preserves_alpha() {
        let source = cover([2, 1], vec![1, 2, 3, 4, 9, 8, 7, 0]);
        let image = render_image(&source).expect("render image");
        assert_eq!(
            (image.size(0).width, image.size(0).height),
            (DevicePixels(2), DevicePixels(1))
        );
        let bytes = image.as_bytes(0).expect("frame");
        assert_eq!(&bytes[0..4], &[3, 2, 1, 4], "RGBA→BGRA，alpha 保留");
        assert_eq!(&bytes[4..8], &[7, 8, 9, 0], "零 alpha 不应被改成 255");
    }

    #[test]
    fn zero_size_and_missing_hashes_fall_back_without_caching() {
        let mut cache = CoverCache::new();
        let mut covers = HashMap::new();
        covers.insert("zero".to_owned(), cover([0, 0], Vec::new()));
        assert!(cache.get(Some("zero"), &covers).is_none());
        assert!(cache.get(Some("zero"), &covers).is_none());
        assert!(cache.get(Some("missing"), &covers).is_none());
        assert!(cache.get(None, &covers).is_none());
        assert!(cache.keys_for_test().is_empty());
        assert_eq!(cache.failed_for_test(), vec!["zero".to_owned()]);
    }

    #[test]
    fn reuses_one_image_per_hash_and_releases_replaced_or_removed_keys() {
        let mut cache = CoverCache::new();
        let mut covers = HashMap::new();
        covers.insert("h1".to_owned(), cover([1, 1], vec![10, 20, 30, 40]));

        let first = cache.get(Some("h1"), &covers).expect("h1");
        let again = cache.get(Some("h1"), &covers).expect("h1 again");
        assert!(Arc::ptr_eq(&first, &again), "同 hash 应复用同一渲染图");
        assert_eq!(cache.keys_for_test(), vec!["h1".to_owned()]);
        let weak = Arc::downgrade(&first);
        let first_ptr = Arc::as_ptr(&first);
        drop(first);
        drop(again);

        // 换 hash：h1 仍在 covers 里但不再被引用，也应释放；h2 按需准备。
        covers.insert("h2".to_owned(), cover([1, 1], vec![50, 60, 70, 80]));
        let keep = HashSet::from(["h2"]);
        cache.retain(&keep);
        assert!(cache.keys_for_test().is_empty());
        assert_eq!(cache.released.len(), 1);
        cache.released.clear();
        assert!(weak.upgrade().is_none(), "旧 hash 的渲染图应释放");
        let second = cache.get(Some("h2"), &covers).expect("h2");
        assert!(!std::ptr::eq(first_ptr, Arc::as_ptr(&second)));

        // 删除：缓存不应继续持有旧图。
        cache.retain(&HashSet::new());
        assert!(cache.keys_for_test().is_empty());
    }
}
