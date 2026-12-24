//! 独占媒体库写连接的线程。
//!
//! 界面线程只提交任务、在轮询时收结果。任务按提交顺序执行，改动之后的
//! snapshot 也由这里读取，所以不会有较旧的 snapshot 覆盖较新的。

use std::{
    sync::mpsc::{self, Receiver, Sender},
    thread::{self, JoinHandle},
};

use fb_library::{Library, LibrarySnapshot, TrackRecord};

type Job = Box<dyn FnOnce(&mut Library) -> JobResult + Send>;

/// 一项任务做完后告诉界面的内容。
#[derive(Default)]
pub struct JobResult {
    pub status: Option<String>,
    /// 媒体库变了，需要新的 snapshot。
    pub changed: bool,
    /// 载入播放队列的曲目。
    pub queue: Option<Vec<TrackRecord>>,
}

impl JobResult {
    pub fn changed(status: impl Into<String>) -> Self {
        Self {
            changed: true,
            ..Self::note(status)
        }
    }

    pub fn note(status: impl Into<String>) -> Self {
        Self {
            status: Some(status.into()),
            ..Self::default()
        }
    }
}

pub struct Reply {
    pub result: JobResult,
    pub snapshot: Option<Result<LibrarySnapshot, String>>,
}

pub struct LibraryWorker {
    tx: Option<Sender<Job>>,
    rx: Receiver<Reply>,
    thread: Option<JoinHandle<()>>,
}

impl LibraryWorker {
    pub fn spawn(mut library: Library) -> std::io::Result<Self> {
        let (tx, jobs) = mpsc::channel::<Job>();
        let (replies, rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("fb-library".into())
            .spawn(move || {
                for job in jobs {
                    let result = job(&mut library);
                    let snapshot = result
                        .changed
                        .then(|| library.snapshot().map_err(|err| err.to_string()));
                    // 界面已退出也要做完排队的写入。
                    let _ = replies.send(Reply { result, snapshot });
                }
            })?;
        Ok(Self {
            tx: Some(tx),
            rx,
            thread: Some(thread),
        })
    }

    /// 返回 false 表示线程已经不在了。
    pub fn run(&self, job: impl FnOnce(&mut Library) -> JobResult + Send + 'static) -> bool {
        self.tx
            .as_ref()
            .is_some_and(|tx| tx.send(Box::new(job)).is_ok())
    }

    pub fn try_recv(&self) -> Option<Reply> {
        self.rx.try_recv().ok()
    }

    /// 等排队的任务做完再退出，避免标签写到一半时进程结束。
    pub fn finish(&mut self) {
        self.tx = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for LibraryWorker {
    fn drop(&mut self) {
        self.finish();
    }
}
