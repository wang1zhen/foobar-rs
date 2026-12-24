//! 封面缓存：只解码界面正在显示的封面，按最近使用淘汰，占用有上限。

use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{
        Arc,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
};

use fb_library::Library;
use fb_ui::CoverImage;

/// 最多保留的封面数；每张最大 320×320×4 ≈ 400 KiB，合计约 64 MiB。
const MAX_COVERS: usize = 160;
const COVER_SIZE: u32 = 320;

type Decoded = (String, Option<CoverImage>);

#[derive(Default)]
pub struct Covers {
    /// 值里的数字是最近一次显示的时刻，越大越新。
    images: HashMap<String, (Arc<CoverImage>, u64)>,
    clock: u64,
    /// 远程封面：已向服务器请求、尚未收到。
    requested: HashSet<String>,
    /// 缺失或损坏，不再重试。
    failed: HashSet<String>,
    rx: Option<Receiver<Result<Decoded, String>>>,
    changed: bool,
}

impl Covers {
    /// 图片集合自上次调用以来是否变过。
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    pub fn images(&self) -> HashMap<String, Arc<CoverImage>> {
        self.images
            .iter()
            .map(|(key, (image, _))| (key.clone(), Arc::clone(image)))
            .collect()
    }

    /// 收下一张图；`None` 表示取不到或解不开。
    pub fn insert(&mut self, key: String, image: Option<CoverImage>) {
        self.requested.remove(&key);
        match image {
            Some(image) => {
                self.images.insert(key, (Arc::new(image), self.clock));
                self.changed = true;
            }
            None => {
                self.failed.insert(key);
            }
        }
    }

    /// 换服务器或断开时丢掉不属于本地库的封面。
    pub fn forget(&mut self, keys: impl IntoIterator<Item = String>) {
        for key in keys {
            self.requested.remove(&key);
            self.failed.remove(&key);
            self.changed |= self.images.remove(&key).is_some();
        }
    }

    /// 登记当前可见的封面并淘汰多余的，返回还没有的。
    pub fn show(&mut self, visible: &[String]) -> Vec<String> {
        self.clock += 1;
        let mut missing = Vec::new();
        for key in visible {
            if let Some((_, used)) = self.images.get_mut(key) {
                *used = self.clock;
            } else if !self.failed.contains(key) && !self.requested.contains(key) {
                missing.push(key.clone());
            }
        }
        if self.images.len() > MAX_COVERS {
            let mut by_age: Vec<_> = self
                .images
                .iter()
                .filter(|(_, (_, used))| *used != self.clock)
                .map(|(key, (_, used))| (*used, key.clone()))
                .collect();
            by_age.sort_unstable();
            for (_, key) in by_age.into_iter().take(self.images.len() - MAX_COVERS) {
                self.images.remove(&key);
                self.changed = true;
            }
        }
        missing
    }

    /// 标记为已向服务器请求。
    pub fn mark_requested(&mut self, key: &str) {
        self.requested.insert(key.to_owned());
    }

    /// 在后台线程从媒体库读取并解码；上一批没完成时先等它。
    pub fn load_local(&mut self, db_path: &Path, hashes: Vec<String>) -> Result<(), String> {
        if hashes.is_empty() || self.rx.is_some() {
            return Ok(());
        }
        let db_path = db_path.to_owned();
        let (tx, rx) = mpsc::channel();
        thread::Builder::new()
            .name("fb-covers".into())
            .spawn(move || {
                let result = decode_all(&db_path, hashes, |decoded| tx.send(Ok(decoded)).is_ok());
                if let Err(err) = result {
                    let _ = tx.send(Err(err));
                }
            })
            .map_err(|err| format!("无法启动封面线程：{err}"))?;
        self.rx = Some(rx);
        Ok(())
    }

    /// 收回后台解码结果。
    pub fn poll(&mut self) -> Result<(), String> {
        while let Some(rx) = &self.rx {
            match rx.try_recv() {
                Ok(Ok((key, image))) => self.insert(key, image),
                Ok(Err(err)) => return Err(format!("读取封面失败：{err}")),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => self.rx = None,
            }
        }
        Ok(())
    }
}

/// 用独立连接读取并解码；`emit` 返回 false 时停止。
fn decode_all(
    db_path: &Path,
    hashes: Vec<String>,
    mut emit: impl FnMut(Decoded) -> bool,
) -> Result<(), String> {
    let library = Library::open(db_path).map_err(|err| err.to_string())?;
    for hash in hashes {
        let cover = library.cover(&hash).map_err(|err| err.to_string())?;
        let image = cover.and_then(|cover| decode(&cover.data));
        if !emit((hash, image)) {
            break;
        }
    }
    Ok(())
}

pub fn decode(data: &[u8]) -> Option<CoverImage> {
    let image = image::load_from_memory(data).ok()?;
    let image = if image.width() > COVER_SIZE || image.height() > COVER_SIZE {
        image.thumbnail(COVER_SIZE, COVER_SIZE)
    } else {
        image
    };
    let rgba = image.to_rgba8();
    CoverImage::new(
        [rgba.width() as usize, rgba.height() as usize],
        rgba.into_raw(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel() -> Option<CoverImage> {
        CoverImage::new([1, 1], vec![0; 4])
    }

    #[test]
    fn cache_is_bounded_and_keeps_what_is_visible() {
        let mut covers = Covers::default();
        let keys: Vec<String> = (0..MAX_COVERS + 40).map(|i| i.to_string()).collect();
        for key in &keys {
            assert_eq!(covers.show(std::slice::from_ref(key)).len(), 1);
            covers.insert(key.clone(), pixel());
        }
        // 最早的一张重新可见，淘汰的应是其他旧图。
        assert!(covers.show(&keys[..1]).is_empty() || covers.images.len() <= MAX_COVERS);
        covers.insert(keys[0].clone(), pixel());
        covers.show(&keys[..1]);
        assert_eq!(covers.images.len(), MAX_COVERS);
        assert!(covers.images.contains_key("0"));
        assert!(!covers.images.contains_key("1"));
        assert!(covers.images.contains_key(keys.last().unwrap()));

        // 一屏就超过上限时不能互相挤掉，否则会反复解码。
        for key in &keys {
            covers.insert(key.clone(), pixel());
        }
        assert!(covers.show(&keys).is_empty());
        assert_eq!(covers.images.len(), keys.len());
    }

    #[test]
    fn missing_failed_and_requested_covers_are_not_asked_for_again() {
        let mut covers = Covers::default();
        let keys = ["bad".to_owned(), "remote".to_owned()];
        assert_eq!(covers.show(&keys), keys);
        covers.insert("bad".into(), None);
        covers.mark_requested("remote");
        assert!(covers.show(&keys).is_empty());
        assert!(!covers.take_changed());
        covers.insert("remote".into(), pixel());
        assert!(covers.take_changed() && !covers.take_changed());
        covers.forget(["remote".to_owned()]);
        assert!(covers.take_changed());
        assert_eq!(covers.show(&keys), ["remote"]);
    }

    #[test]
    fn large_covers_become_thumbnails() {
        let mut data = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(1_000, 500)
            .write_to(&mut data, image::ImageFormat::Png)
            .unwrap();
        assert_eq!(decode(data.get_ref()).unwrap().size(), [320, 160]);
        assert!(decode(b"not an image").is_none());
    }
}
