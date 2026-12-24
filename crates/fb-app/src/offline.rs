//! 远程缓存管理：占用统计、容量上限、清空，以及把整个列表下载到本地。

use std::{
    collections::VecDeque,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::SystemTime,
};

use fb_core::Transfer;
use fb_remote::RemoteCommand;
use fb_ui::{RemoteCacheView, RemoteTrackItem};

use crate::{App, cache_files_to_evict, collect_cache_entries, remote_cache_path};

/// 小于这个值的上限没有意义，也防止手改设置时写错单位。
const MIN_LIMIT: u64 = 256 << 20;

#[derive(Default)]
pub struct Offline {
    usage: RemoteCacheView,
    /// 等待下载的曲目；播放用的下载优先，期间暂停。
    queue: VecDeque<RemoteTrackItem>,
    active: Option<ActiveDownload>,
}

struct ActiveDownload {
    request: u64,
    item: RemoteTrackItem,
    part: PathBuf,
}

/// 播放缓存文件时更新修改时间，淘汰时才能先删最久没播放的。
pub fn touch(path: &Path) {
    let _ = fs::OpenOptions::new()
        .append(true)
        .open(path)
        .and_then(|file| file.set_modified(SystemTime::now()));
}

impl App {
    pub fn cache_view(&self) -> RemoteCacheView {
        RemoteCacheView {
            limit_bytes: self.settings.remote_cache_limit,
            ..self.offline.usage
        }
    }

    pub fn set_cache_limit(&mut self, limit: u64) {
        self.settings.remote_cache_limit = limit.max(MIN_LIMIT);
        self.save_settings();
        self.trim_remote_cache();
    }

    /// 正在播放或下载的文件不能删。
    fn files_in_use(&self) -> Vec<PathBuf> {
        let playing = self
            .current_track_id()
            .and_then(|id| self.remote_cache.get(id))
            .cloned();
        let queued = self
            .queued
            .as_ref()
            .and_then(|queued| self.remote_cache.get(&queued.id))
            .cloned();
        let stream = self
            .remote_stream
            .as_ref()
            .map(|stream| stream.part.clone());
        let active = self
            .offline
            .active
            .as_ref()
            .map(|active| active.part.clone());
        [playing, queued, stream, active]
            .into_iter()
            .flatten()
            .collect()
    }

    pub fn trim_remote_cache(&mut self) {
        // 旧版文件在 cache/remote 根目录，新文件在 server 子目录；统一按总量淘汰。
        let entries = collect_cache_entries(&self.remote_cache_dir);
        let limit = self.settings.remote_cache_limit.max(MIN_LIMIT);
        let evict = cache_files_to_evict(&entries, limit, &self.files_in_use());
        self.delete_cached(&evict);
    }

    pub fn clear_remote_cache(&mut self) {
        self.cancel_offline();
        let keep = self.files_in_use();
        let files: Vec<PathBuf> = collect_cache_entries(&self.remote_cache_dir)
            .into_iter()
            .map(|(path, ..)| path)
            .filter(|path| !keep.contains(path))
            .collect();
        self.delete_cached(&files);
        self.status = Some(
            if self.offline.usage.files > 0 {
                "已清空远程缓存（保留当前曲目）"
            } else {
                "已清空远程缓存"
            }
            .into(),
        );
    }

    fn delete_cached(&mut self, files: &[PathBuf]) {
        for path in files {
            if fs::remove_file(path).is_ok() {
                self.remote_cache.retain(|_, cached| cached != path);
            }
        }
        self.refresh_cache_view();
    }

    /// 重新统计占用，并标出当前列表里已缓存的曲目。
    pub fn refresh_cache_view(&mut self) {
        let entries = collect_cache_entries(&self.remote_cache_dir);
        self.offline.usage = RemoteCacheView {
            used_bytes: entries.iter().map(|(_, size, _)| *size).sum(),
            files: entries.len(),
            limit_bytes: 0,
        };
        self.remote_view.cached = self
            .remote_view
            .tracks
            .iter()
            .filter(|item| self.cached_file(item).is_some())
            .map(|item| item.id.clone())
            .collect();
    }

    fn cached_file(&self, item: &RemoteTrackItem) -> Option<PathBuf> {
        let server = self.remote_server_key.as_ref()?;
        let path = remote_cache_path(&self.remote_cache_dir, server, &item.id, &item.suffix);
        path.is_file().then_some(path)
    }

    // ---- 批量下载 ----

    /// 下载当前列出的全部曲目；已经在下载时改为取消。
    pub fn toggle_offline(&mut self) {
        if self.offline.active.is_some() || !self.offline.queue.is_empty() {
            self.cancel_offline();
            self.status = Some("已取消缓存".into());
            return;
        }
        let missing: Vec<RemoteTrackItem> = self
            .remote_view
            .tracks
            .iter()
            .filter(|item| self.cached_file(item).is_none())
            .cloned()
            .collect();
        self.offline.queue.extend(missing);
        self.continue_offline();
    }

    /// 一次只下载一首，并且不和播放争带宽。
    pub fn continue_offline(&mut self) {
        while self.offline.active.is_none()
            && self.remote_downloading.is_none()
            && let Some(item) = self.offline.queue.pop_front()
        {
            let Some(server) = self.remote_server_key.clone() else {
                self.offline.queue.clear();
                break;
            };
            let dest = remote_cache_path(&self.remote_cache_dir, &server, &item.id, &item.suffix);
            if dest.is_file() {
                continue;
            }
            self.download_seq = self.download_seq.wrapping_add(1);
            let request = self.download_seq;
            self.send_remote(RemoteCommand::Download {
                session: self.remote_session,
                request,
                id: item.id.clone(),
                dest: dest.clone(),
                format: None,
                progress: Arc::new(Transfer::default()),
            });
            self.offline.active = Some(ActiveDownload {
                request,
                item,
                part: fb_remote::part_path(&dest),
            });
        }
        self.remote_view.caching =
            self.offline.queue.len() + usize::from(self.offline.active.is_some());
    }

    /// 让位给播放用的下载；已收到的部分保留，之后接着下。
    pub fn pause_offline(&mut self) {
        if let Some(active) = self.offline.active.take() {
            self.offline.queue.push_front(active.item);
            self.send_remote(RemoteCommand::CancelDownloads);
        }
    }

    pub fn cancel_offline(&mut self) {
        self.pause_offline();
        self.offline.queue.clear();
        self.remote_view.caching = 0;
    }

    /// 批量下载中的一首有了结果；不是批量下载的返回 false。
    pub fn finish_offline(&mut self, request: u64, error: Option<&str>) -> bool {
        if self
            .offline
            .active
            .as_ref()
            .is_none_or(|active| active.request != request)
        {
            return false;
        }
        self.offline.active = None;
        if let Some(error) = error {
            // 多半是断网或服务器故障，继续下去每首都会失败。
            self.offline.queue.clear();
            self.status = Some(format!("缓存已停止：{error}"));
        } else if self.offline.queue.is_empty() {
            self.status = Some("已全部缓存".into());
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::test_app;
    use fb_remote::{RemoteEvent, RemoteOperation};

    fn item(id: &str) -> RemoteTrackItem {
        RemoteTrackItem {
            id: id.into(),
            title: id.into(),
            artist: String::new(),
            album: String::new(),
            track_no: 1,
            duration_secs: 100,
            suffix: "flac".into(),
        }
    }

    fn app_with_album() -> (tempfile::TempDir, App) {
        let (temp, mut app) = test_app();
        app.remote_server_key = Some("https://music.example/".into());
        app.remote_view.tracks = vec![item("s1"), item("s2"), item("s3")];
        (temp, app)
    }

    /// 像下载线程那样写好文件并报告完成。
    fn finish_active(app: &mut App) {
        let active = app.offline.active.as_ref().unwrap();
        let (request, id) = (active.request, active.item.id.clone());
        let server = app.remote_server_key.clone().unwrap();
        let path = remote_cache_path(&app.remote_cache_dir, &server, &id, "flac");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"audio").unwrap();
        app.handle_remote_event(RemoteEvent::Downloaded {
            session: app.remote_session,
            request,
            id,
            path,
            bytes: 5,
        });
    }

    #[test]
    fn an_album_is_downloaded_one_by_one_and_can_be_cleared() {
        let (_temp, mut app) = app_with_album();
        app.toggle_offline();
        assert_eq!(app.remote_view.caching, 3);
        for left in [2, 1, 0] {
            finish_active(&mut app);
            app.continue_offline();
            assert_eq!(app.remote_view.caching, left);
        }
        assert_eq!(app.remote_view.cached.len(), 3);
        assert_eq!(app.cache_view().files, 3);
        assert_eq!(app.cache_view().used_bytes, 15);
        assert!(app.current_track_id().is_none(), "缓存不影响播放");

        app.clear_remote_cache();
        assert_eq!(app.cache_view().files, 0);
        assert!(app.remote_view.cached.is_empty() && app.remote_cache.is_empty());
    }

    #[test]
    fn playback_goes_first_and_errors_stop_the_rest() {
        let (_temp, mut app) = app_with_album();
        app.toggle_offline();
        app.remote_downloading = Some("other".into());
        app.pause_offline();
        app.continue_offline();
        assert!(app.offline.active.is_none(), "播放下载期间不抢带宽");
        assert_eq!(app.remote_view.caching, 3, "被打断的一首仍在队列里");
        app.remote_downloading = None;
        app.continue_offline();
        let active = app.offline.active.as_ref().unwrap();
        assert_eq!(active.item.id, "s1");
        let operation = RemoteOperation::Download {
            request: active.request,
            id: "s1".into(),
        };
        app.handle_remote_event(RemoteEvent::Error {
            session: app.remote_session,
            operation,
            message: "offline".into(),
        });
        app.continue_offline();
        assert_eq!(app.remote_view.caching, 0);
        assert!(app.status.as_ref().unwrap().contains("offline"));

        app.toggle_offline();
        app.toggle_offline();
        assert_eq!(app.remote_view.caching, 0, "再点一次是取消");
    }
}
