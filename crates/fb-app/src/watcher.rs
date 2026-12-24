//! 监视音乐目录，文件变动平静下来后提示重新扫描。

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// 最后一次变动后等这么久才扫描，复制专辑时不会反复扫。
const QUIET: Duration = Duration::from_secs(2);
/// 变动一直不停时，最多等这么久。
const MAX_WAIT: Duration = Duration::from_secs(30);

/// 第一次和最近一次变动的时间。
type Pending = Arc<Mutex<Option<(Instant, Instant)>>>;

#[derive(Default)]
pub struct FolderWatcher {
    roots: Vec<(PathBuf, bool)>,
    pending: Pending,
    /// 建立监视要遍历整棵目录树，放在后台线程做。
    starting: Option<Receiver<Started>>,
    active: Option<RecommendedWatcher>,
}

struct Started {
    watcher: Option<RecommendedWatcher>,
    errors: Vec<String>,
}

impl FolderWatcher {
    /// 目录列表（及是否含子目录）变化时重建监视。
    pub fn watch(&mut self, roots: Vec<(PathBuf, bool)>) {
        if self.roots == roots {
            return;
        }
        self.roots.clone_from(&roots);
        self.active = None;
        self.starting = None;
        *lock(&self.pending) = None;
        if roots.is_empty() {
            return;
        }
        let pending = Arc::clone(&self.pending);
        let (tx, rx) = mpsc::channel();
        let spawned = thread::Builder::new()
            .name("fb-watch-setup".into())
            .spawn(move || {
                let _ = tx.send(start(&roots, pending));
            });
        if spawned.is_ok() {
            self.starting = Some(rx);
        }
    }

    /// 监视建立失败时返回一条提示，只返回一次。
    pub fn poll_error(&mut self) -> Option<String> {
        let started = self.starting.as_ref()?.try_recv().ok()?;
        self.starting = None;
        self.active = started.watcher;
        let first = started.errors.first()?;
        Some(format!("部分音乐目录无法自动更新，请手动扫描：{first}"))
    }

    /// 有变动且已平静下来时返回 true，并清除记录。
    pub fn take_due(&self) -> bool {
        let mut pending = lock(&self.pending);
        let due = pending
            .is_some_and(|(first, last)| last.elapsed() >= QUIET || first.elapsed() >= MAX_WAIT);
        if due {
            *pending = None;
        }
        due
    }
}

fn start(roots: &[(PathBuf, bool)], pending: Pending) -> Started {
    let handler = move |event: notify::Result<notify::Event>| {
        // 读取文件也会产生事件；扫描本身会读文件，必须忽略，否则循环触发。
        // 出错（例如事件队列溢出）时内容可能已变，按有变动处理。
        if event.is_ok_and(|event| matches!(event.kind, EventKind::Access(_))) {
            return;
        }
        let now = Instant::now();
        let mut pending = lock(&pending);
        let first = pending.map_or(now, |(first, _)| first);
        *pending = Some((first, now));
    };
    let mut watcher = match notify::recommended_watcher(handler) {
        Ok(watcher) => watcher,
        Err(err) => {
            return Started {
                watcher: None,
                errors: vec![err.to_string()],
            };
        }
    };
    let mut errors = Vec::new();
    for (root, recursive) in roots {
        let mode = if *recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        if let Err(err) = watcher.watch(root, mode) {
            errors.push(format!("{}：{err}", root.display()));
        }
    }
    Started {
        watcher: Some(watcher),
        errors,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(mut done: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if done() {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn reports_changes_once_after_they_settle() {
        let temp = tempfile::tempdir().unwrap();
        // macOS 的临时目录是符号链接，事件里是真实路径。
        let root = temp.path().canonicalize().unwrap();
        let mut watcher = FolderWatcher::default();
        watcher.watch(vec![(root.clone(), true)]);
        assert!(wait(|| {
            assert_eq!(watcher.poll_error(), None);
            watcher.active.is_some()
        }));

        let changed = Instant::now();
        std::fs::create_dir(root.join("album")).unwrap();
        std::fs::write(root.join("album/a.flac"), b"x").unwrap();
        assert!(wait(|| watcher.take_due()), "变动后应提示扫描");
        assert!(changed.elapsed() >= QUIET, "应等变动平静下来");
        assert!(!watcher.take_due(), "同一批变动只提示一次");
    }

    #[test]
    fn missing_folder_is_reported_not_fatal() {
        let mut watcher = FolderWatcher::default();
        watcher.watch(vec![(PathBuf::from("/nonexistent/foobar-rs"), true)]);
        let mut error = None;
        assert!(wait(|| {
            error = watcher.poll_error();
            error.is_some()
        }));
        assert!(error.unwrap().contains("nonexistent"));
        assert_eq!(watcher.poll_error(), None);
    }
}
