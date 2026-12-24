//! 把本地曲目的播放记录上报到 ListenBrainz 和 Last.fm。
//!
//! Navidrome 曲目由服务器上报，这里不重复提交。凭据只进系统钥匙串；设置里只记
//! 哪些服务保存过凭据。

use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use fb_audio::worker::PlaybackToken;
use fb_core::{MediaLocation, PlaybackStatus};
use fb_remote::{
    LastFmApp, Listen, ScrobbleCommand, ScrobbleEndpoints, ScrobbleEvent, ScrobbleHandle, Service,
};
use fb_ui::{ScrobbleState, ScrobbleView};
use serde::{Deserialize, Serialize};

use crate::{App, credentials::CredentialRequest, scrobble_due};

/// 两个服务都不接受更短的曲目。
const MIN_DURATION: Duration = Duration::from_secs(30);

pub struct Scrobbling {
    handle: Option<ScrobbleHandle>,
    pub view: ScrobbleView,
    /// 用户刚输入、还没确认有效的 ListenBrainz 令牌。
    new_token: Option<String>,
    /// 正在授权的 Last.fm 应用和请求令牌。
    lastfm_app: Option<LastFmApp>,
    lastfm_token: Option<String>,
    listening: Option<Listening>,
    /// 等窗口壳用浏览器打开的网址。
    pub open_url: Option<String>,
}

struct Listening {
    token: PlaybackToken,
    /// `None`：缺少艺术家或太短，不上报。
    listen: Option<Listen>,
}

/// 钥匙串里的 Last.fm 登录；不实现 `Debug`。
#[derive(Serialize, Deserialize)]
struct LastFmSecret {
    key: String,
    secret: String,
    user: String,
    session: String,
}

/// 钥匙串条目名；和服务器地址用同一套读写流程。
fn credential_key(service: Service) -> &'static str {
    match service {
        Service::ListenBrainz => "scrobble/listenbrainz",
        Service::LastFm => "scrobble/lastfm",
    }
}

fn service_of(credential: &str) -> Option<Service> {
    [Service::ListenBrainz, Service::LastFm]
        .into_iter()
        .find(|service| credential_key(*service) == credential)
}

impl Scrobbling {
    pub fn new(data_dir: &Path) -> Self {
        let queue = data_dir.join("scrobbles.json");
        Self::with_endpoints(&queue, ScrobbleEndpoints::default())
    }

    fn with_endpoints(queue: &Path, endpoints: ScrobbleEndpoints) -> Self {
        let handle = ScrobbleHandle::spawn(queue.to_owned(), endpoints);
        Self {
            view: ScrobbleView {
                message: handle.as_ref().err().map(ToString::to_string),
                ..ScrobbleView::default()
            },
            handle: handle.ok(),
            new_token: None,
            lastfm_app: None,
            lastfm_token: None,
            listening: None,
            open_url: None,
        }
    }

    fn send(&self, command: ScrobbleCommand) {
        if let Some(handle) = &self.handle {
            handle.send(command);
        }
    }

    fn state(&mut self, service: Service) -> &mut ScrobbleState {
        match service {
            Service::ListenBrainz => &mut self.view.listenbrainz,
            Service::LastFm => &mut self.view.lastfm,
        }
    }

    fn active(&self) -> bool {
        [&self.view.listenbrainz, &self.view.lastfm]
            .into_iter()
            .any(|state| matches!(state, ScrobbleState::Connected { .. }))
    }
}

impl App {
    /// 启动时读取保存过的凭据。
    pub fn load_scrobble_credentials(&mut self) {
        for service in self.settings.scrobble_services.clone() {
            self.credential_requests.push(CredentialRequest::Load {
                server: credential_key(service).into(),
            });
        }
    }

    pub fn connect_listenbrainz(&mut self, token: String) {
        self.scrobbling.view.message = None;
        self.scrobbling.new_token = Some(token.clone());
        self.scrobbling
            .send(ScrobbleCommand::ConnectListenBrainz { token });
    }

    pub fn authorize_lastfm(&mut self, key: String, secret: String) {
        let app = LastFmApp { key, secret };
        self.scrobbling.view.message = None;
        self.scrobbling.lastfm_app = Some(app.clone());
        self.scrobbling
            .send(ScrobbleCommand::AuthorizeLastFm { app });
    }

    pub fn finish_lastfm(&mut self) {
        self.scrobbling.view.message = None;
        if let (Some(app), Some(token)) = (
            self.scrobbling.lastfm_app.clone(),
            self.scrobbling.lastfm_token.clone(),
        ) {
            self.scrobbling
                .send(ScrobbleCommand::FinishLastFm { app, token });
        }
    }

    pub fn disconnect_scrobbling(&mut self, service: Service) {
        self.scrobbling.send(ScrobbleCommand::Disconnect(service));
        *self.scrobbling.state(service) = ScrobbleState::Off;
        self.scrobbling.view.message = None;
        match service {
            Service::ListenBrainz => self.scrobbling.new_token = None,
            Service::LastFm => {
                self.scrobbling.lastfm_app = None;
                self.scrobbling.lastfm_token = None;
            }
        }
        let saved = &mut self.settings.scrobble_services;
        if saved.contains(&service) {
            saved.retain(|item| *item != service);
            self.save_settings();
            self.credential_requests.push(CredentialRequest::Forget {
                server: credential_key(service).into(),
            });
        }
    }

    /// 处理属于播放记录的钥匙串结果；不是的返回 false。
    pub fn scrobble_credentials_loaded(
        &mut self,
        credential: &str,
        result: &Result<Option<Vec<u8>>, String>,
    ) -> bool {
        let Some(service) = service_of(credential) else {
            return false;
        };
        let secret = match result {
            Ok(Some(secret)) => secret,
            Ok(None) => {
                self.scrobbling.view.message =
                    Some(format!("钥匙串里没有 {service} 的凭据，请重新连接"));
                return true;
            }
            Err(err) => {
                self.scrobbling.view.message = Some(format!("无法读取系统钥匙串：{err}"));
                return true;
            }
        };
        match service {
            Service::ListenBrainz => {
                if let Ok(token) = String::from_utf8(secret.clone()) {
                    // 确认之前先算已连接，离线启动时的播放也要记下来。
                    self.scrobbling.view.listenbrainz = ScrobbleState::Connected {
                        user: String::new(),
                    };
                    self.scrobbling
                        .send(ScrobbleCommand::ConnectListenBrainz { token });
                }
            }
            Service::LastFm => {
                if let Ok(saved) = serde_json::from_slice::<LastFmSecret>(secret) {
                    self.scrobbling.send(ScrobbleCommand::ConnectLastFm {
                        app: LastFmApp {
                            key: saved.key,
                            secret: saved.secret,
                        },
                        user: saved.user,
                        session: saved.session,
                    });
                }
            }
        }
        true
    }

    pub fn scrobble_credentials_saved(
        &mut self,
        credential: &str,
        result: &Result<(), String>,
    ) -> bool {
        let Some(service) = service_of(credential) else {
            return false;
        };
        match result {
            Ok(()) => {
                if !self.settings.scrobble_services.contains(&service) {
                    self.settings.scrobble_services.push(service);
                    self.save_settings();
                }
            }
            Err(err) => {
                self.scrobbling.view.message = Some(format!(
                    "{service} 只在本次运行中有效，系统钥匙串不可用：{err}"
                ));
            }
        }
        true
    }

    fn save_scrobble_secret(&mut self, service: Service, account: &str, secret: Vec<u8>) {
        self.credential_requests.push(CredentialRequest::Save {
            server: credential_key(service).into(),
            account: account.into(),
            secret,
        });
    }

    pub fn poll_scrobbling(&mut self) {
        while let Some(event) = self
            .scrobbling
            .handle
            .as_ref()
            .and_then(ScrobbleHandle::try_recv)
        {
            self.handle_scrobble_event(event);
        }
        self.track_listening();
    }

    fn handle_scrobble_event(&mut self, event: ScrobbleEvent) {
        match event {
            ScrobbleEvent::Connected { service, user } => {
                if service == Service::ListenBrainz
                    && let Some(token) = self.scrobbling.new_token.take()
                {
                    self.save_scrobble_secret(service, &user, token.into_bytes());
                }
                self.scrobbling.view.message = None;
                *self.scrobbling.state(service) = ScrobbleState::Connected { user };
            }
            ScrobbleEvent::LastFmApproval { url, token } => {
                self.scrobbling.lastfm_token = Some(token);
                self.scrobbling.view.lastfm = ScrobbleState::AwaitingApproval;
                self.scrobbling.open_url = Some(url);
            }
            ScrobbleEvent::LastFmSession { user, session } => {
                self.scrobbling.lastfm_token = None;
                if let Some(app) = self.scrobbling.lastfm_app.take() {
                    let secret = LastFmSecret {
                        key: app.key,
                        secret: app.secret,
                        user: user.clone(),
                        session,
                    };
                    let secret = serde_json::to_vec(&secret).unwrap_or_default();
                    self.save_scrobble_secret(Service::LastFm, &user, secret);
                }
            }
            ScrobbleEvent::Rejected { service, message } => {
                // 还没在浏览器里点允许时也会走到这里，保留“完成授权”按钮。
                let state = self.scrobbling.state(service);
                if *state != ScrobbleState::AwaitingApproval {
                    *state = ScrobbleState::Off;
                }
                if service == Service::ListenBrainz {
                    self.scrobbling.new_token = None;
                }
                self.scrobbling.view.message = Some(format!("{service} 拒绝了请求：{message}"));
            }
            ScrobbleEvent::Queued(pending) => self.scrobbling.view.pending = pending,
            ScrobbleEvent::Failed { service, message } => {
                if service == Service::ListenBrainz
                    && let Some(token) = self.scrobbling.new_token.take()
                {
                    // 暂时连不上，令牌留到能连上时再验证。
                    self.save_scrobble_secret(service, "user", token.into_bytes());
                    self.scrobbling.view.listenbrainz = ScrobbleState::Connected {
                        user: String::new(),
                    };
                }
                self.scrobbling.view.message =
                    Some(format!("{service} 暂时无法连接，稍后重试：{message}"));
            }
        }
    }

    /// 跟踪当前这一次播放：开始时报告“正在听”，听够后提交一次。
    fn track_listening(&mut self) {
        if !self.scrobbling.active() || self.playback.status() != PlaybackStatus::Playing {
            return;
        }
        // 每次播放都有自己的 token，循环播放同一首也会分别计数。
        let Some(token) = self
            .expected_audio
            .filter(|_| self.audio_position().is_some())
        else {
            return;
        };
        if self
            .scrobbling
            .listening
            .as_ref()
            .is_none_or(|listening| listening.token != token)
        {
            let listen = self.current_listen();
            if let Some(listen) = listen.clone() {
                self.scrobbling.send(ScrobbleCommand::NowPlaying(listen));
            }
            self.scrobbling.listening = Some(Listening { token, listen });
        }
        if scrobble_due(self.playback.duration(), self.playback.position())
            && let Some(listening) = &mut self.scrobbling.listening
            && let Some(listen) = listening.listen.take()
        {
            self.scrobbling.send(ScrobbleCommand::Submit(listen));
        }
    }

    fn current_listen(&self) -> Option<Listen> {
        let track = self.playback.queue().current_track()?;
        if !matches!(track.location, MediaLocation::Local { .. }) {
            return None;
        }
        let record = self
            .snapshot
            .tracks
            .iter()
            .find(|record| record.id == track.id)?;
        if record.duration.is_some_and(|length| length < MIN_DURATION) {
            return None;
        }
        Some(Listen {
            title: record.title.clone(),
            artist: record.artist.clone()?,
            album: record.album.clone(),
            album_artist: record.album_artist.clone(),
            track_no: record.track_no,
            duration_secs: record
                .duration
                .and_then(|length| u32::try_from(length.as_secs()).ok()),
            started_at: SystemTime::now()
                .checked_sub(self.playback.position())?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_secs(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::test_app;

    #[test]
    fn listenbrainz_token_is_saved_only_once_accepted() {
        let (_temp, mut app) = test_app();
        app.scrobbling.handle = None;
        app.connect_listenbrainz("tok-123".into());
        assert!(app.credential_requests.is_empty());
        app.handle_scrobble_event(ScrobbleEvent::Connected {
            service: Service::ListenBrainz,
            user: "ann".into(),
        });
        let Some(CredentialRequest::Save {
            server,
            account,
            secret,
        }) = app.credential_requests.pop()
        else {
            panic!("应请求保存");
        };
        assert_eq!(
            (account.as_str(), secret.as_slice()),
            ("ann", &b"tok-123"[..])
        );
        app.credentials_saved(server.clone(), Ok(()));
        let saved = std::fs::read_to_string(&app.settings_path).unwrap();
        assert!(saved.contains("listenbrainz") && !saved.contains("tok-123"));
        assert_eq!(app.settings.remote_server, None, "不能当成音乐服务器");

        app.disconnect_scrobbling(Service::ListenBrainz);
        assert!(app.settings.scrobble_services.is_empty());
        assert!(matches!(
            app.credential_requests.pop(),
            Some(CredentialRequest::Forget { server: forgotten }) if forgotten == server
        ));
    }

    #[test]
    fn lastfm_needs_browser_approval_before_it_connects() {
        let (_temp, mut app) = test_app();
        app.scrobbling.handle = None;
        app.authorize_lastfm("key".into(), "shh".into());
        app.handle_scrobble_event(ScrobbleEvent::LastFmApproval {
            url: "https://www.last.fm/api/auth/".into(),
            token: "t".into(),
        });
        assert!(app.scrobbling.open_url.is_some());
        app.handle_scrobble_event(ScrobbleEvent::Rejected {
            service: Service::LastFm,
            message: "Unauthorized Token".into(),
        });
        assert_eq!(app.scrobbling.view.lastfm, ScrobbleState::AwaitingApproval);
        app.handle_scrobble_event(ScrobbleEvent::LastFmSession {
            user: "bob".into(),
            session: "sess".into(),
        });
        let Some(CredentialRequest::Save { secret, .. }) = app.credential_requests.pop() else {
            panic!("应请求保存");
        };
        let saved: LastFmSecret = serde_json::from_slice(&secret).unwrap();
        assert_eq!(
            (saved.key.as_str(), saved.session.as_str()),
            ("key", "sess")
        );
    }
}
