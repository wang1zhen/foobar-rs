//! 当前曲目的歌词：本地文件在后台线程读取，Navidrome 曲目向服务器请求。

use std::{
    sync::mpsc::{self, Receiver},
    thread,
};

use fb_core::{LyricLine, MediaLocation, parse_lyrics};
use fb_library::read_lyrics;
use fb_remote::RemoteCommand;

use crate::{App, is_navidrome_location};

#[derive(Default)]
pub struct Lyrics {
    /// `lines` 属于哪首曲目；还没读到时也已设置，避免重复读取。
    track: Option<String>,
    pub lines: Vec<LyricLine>,
    loading: Option<Receiver<Vec<LyricLine>>>,
}

impl App {
    /// 换曲后读取新的歌词；每个 tick 调用。
    pub fn sync_lyrics(&mut self) {
        let current = self.playback.queue().current_track();
        if self.lyrics.track.as_deref() != current.map(|track| track.id.as_str()) {
            let track = current.cloned();
            self.lyrics = Lyrics {
                track: track.as_ref().map(|track| track.id.as_str().to_owned()),
                ..Lyrics::default()
            };
            match track.map(|track| (track.id, track.location)) {
                // CUE 分轨共用一个音频文件，旁边的歌词不属于其中某一轨。
                Some((
                    _,
                    MediaLocation::Local {
                        path,
                        segment: None,
                    },
                )) => {
                    let (tx, rx) = mpsc::channel();
                    let spawned =
                        thread::Builder::new()
                            .name("fb-lyrics".into())
                            .spawn(move || {
                                let text = read_lyrics(&path).unwrap_or_default();
                                let _ = tx.send(parse_lyrics(&text));
                            });
                    self.lyrics.loading = spawned.is_ok().then_some(rx);
                }
                Some((id, location)) if is_navidrome_location(&location) => {
                    self.send_remote(RemoteCommand::Lyrics {
                        session: self.remote_session,
                        id: id.as_str().to_owned(),
                    });
                }
                _ => {}
            }
        }
        if let Some(lines) = self
            .lyrics
            .loading
            .as_ref()
            .and_then(|loading| loading.try_recv().ok())
        {
            self.lyrics.lines = lines;
            self.lyrics.loading = None;
        }
    }

    pub fn remote_lyrics(&mut self, id: &str, lines: Vec<LyricLine>) {
        if self.lyrics.track.as_deref() == Some(id) {
            self.lyrics.lines = lines;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::test_app;
    use fb_core::{Track, TrackId};
    use std::time::{Duration, Instant};

    #[test]
    fn lyrics_follow_the_current_track() {
        let (temp, mut app) = test_app();
        app.audio = None;
        let track = |name: &str| Track {
            id: TrackId::new(name),
            location: MediaLocation::Local {
                path: temp.path().join(name),
                segment: None,
            },
            title: name.into(),
            artist: None,
            album: None,
            duration: None,
        };
        std::fs::write(temp.path().join("a.lrc"), "[00:01]hello").unwrap();
        app.playback
            .set_tracks(vec![track("a.flac"), track("b.flac")]);
        app.playback.play_index(0);
        let start = Instant::now();
        while app.lyrics.lines.is_empty() {
            assert!(start.elapsed() < Duration::from_secs(10));
            app.sync_lyrics();
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(app.lyrics.lines[0].text, "hello");

        app.playback.play_index(1);
        app.sync_lyrics();
        assert!(app.lyrics.lines.is_empty(), "上一首的歌词立即撤下");
        app.remote_lyrics("a.flac", parse_lyrics("late"));
        assert!(app.lyrics.lines.is_empty(), "迟到的结果不属于当前曲目");
    }
}
