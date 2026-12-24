//! Reports plays to ListenBrainz and Last.fm from a background thread.
//!
//! Plays are written to a queue file before they are sent and removed once the
//! service has accepted them, so nothing is lost while offline. Credentials are
//! only kept in memory; the caller stores them. The
//! only one that appears in an event is a new Last.fm session.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use md5::{Digest, Md5};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::mpsc::{self as tokio_mpsc, UnboundedReceiver, UnboundedSender};

use crate::error::{Error, Result};

/// Oldest plays are dropped beyond this many.
const MAX_QUEUED: usize = 10_000;
const RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    ListenBrainz,
    LastFm,
}

impl fmt::Display for Service {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ListenBrainz => "ListenBrainz",
            Self::LastFm => "Last.fm",
        })
    }
}

/// One track being played or already played.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listen {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_no: Option<u32>,
    pub duration_secs: Option<u32>,
    /// Unix seconds when playback started.
    pub started_at: u64,
}

/// The API account every Last.fm client needs. `Debug` hides it.
#[derive(Clone, PartialEq, Eq)]
pub struct LastFmApp {
    pub key: String,
    pub secret: String,
}

impl fmt::Debug for LastFmApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LastFmApp(..)")
    }
}

pub enum ScrobbleCommand {
    /// Checks the token and reports plays with it from now on.
    ConnectListenBrainz {
        token: String,
    },
    /// First step of the Last.fm login: answers with
    /// [`ScrobbleEvent::LastFmApproval`].
    AuthorizeLastFm {
        app: LastFmApp,
    },
    /// Second step, after the user allowed access in the browser.
    FinishLastFm {
        app: LastFmApp,
        token: String,
    },
    /// Uses a session from an earlier login.
    ConnectLastFm {
        app: LastFmApp,
        user: String,
        session: String,
    },
    /// Forgets the credentials and the plays still queued for this service.
    Disconnect(Service),
    NowPlaying(Listen),
    Submit(Listen),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrobbleEvent {
    Connected {
        service: Service,
        user: String,
    },
    /// Open `url` in a browser, then send [`ScrobbleCommand::FinishLastFm`].
    LastFmApproval {
        url: String,
        token: String,
    },
    /// The user approved; `session` stays valid until revoked.
    LastFmSession {
        user: String,
        session: String,
    },
    /// The service refuses the credentials; its plays stay queued.
    Rejected {
        service: Service,
        message: String,
    },
    /// Plays waiting to be sent, after every change.
    Queued(usize),
    /// Something else failed. Sending plays is retried by itself.
    Failed {
        service: Service,
        message: String,
    },
}

/// API roots; replaced in tests.
#[derive(Debug, Clone)]
pub struct ScrobbleEndpoints {
    pub listenbrainz: String,
    pub lastfm: String,
}

impl Default for ScrobbleEndpoints {
    fn default() -> Self {
        Self {
            listenbrainz: "https://api.listenbrainz.org".into(),
            lastfm: "https://ws.audioscrobbler.com/2.0/".into(),
        }
    }
}

pub struct ScrobbleHandle {
    commands: Option<UnboundedSender<ScrobbleCommand>>,
    events: Receiver<ScrobbleEvent>,
    thread: Option<JoinHandle<()>>,
}

impl ScrobbleHandle {
    /// `queue_file` keeps unsent plays between runs.
    pub fn spawn(queue_file: PathBuf, endpoints: ScrobbleEndpoints) -> Result<Self> {
        let worker_error = |error: std::io::Error| Error::Worker(error.to_string());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(worker_error)?;
        let http = Client::builder()
            .user_agent(concat!("foobar-rs/", env!("CARGO_PKG_VERSION")))
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        let (commands, command_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, events) = mpsc::channel();
        let worker = Worker {
            http,
            endpoints,
            events: event_tx,
            queue: load_queue(&queue_file),
            queue_file,
            listenbrainz: None,
            lastfm: None,
        };
        let thread = thread::Builder::new()
            .name("fb-scrobble".into())
            .spawn(move || runtime.block_on(worker.run(command_rx)))
            .map_err(worker_error)?;
        Ok(Self {
            commands: Some(commands),
            events,
            thread: Some(thread),
        })
    }

    pub fn send(&self, command: ScrobbleCommand) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(command);
        }
    }

    pub fn try_recv(&self) -> Option<ScrobbleEvent> {
        self.events.try_recv().ok()
    }

    /// Waits until everything sent so far was handled; used by tests.
    pub fn shutdown(&mut self) {
        self.commands = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Queued {
    service: Service,
    listen: Listen,
}

fn load_queue(path: &Path) -> Vec<Queued> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

struct LastFmLogin {
    app: LastFmApp,
    session: String,
}

/// Why a request did not work.
#[derive(Debug)]
enum Failure {
    /// Network trouble or an overloaded service: try again later.
    Temporary(String),
    /// Token, key or session are not accepted.
    Credentials(String),
    /// This request will never be accepted.
    Permanent(String),
}

impl Failure {
    fn into_message(self) -> String {
        match self {
            Self::Temporary(message) | Self::Credentials(message) | Self::Permanent(message) => {
                message
            }
        }
    }
}

impl From<reqwest::Error> for Failure {
    fn from(error: reqwest::Error) -> Self {
        Self::Temporary(error.without_url().to_string())
    }
}

struct Worker {
    http: Client,
    endpoints: ScrobbleEndpoints,
    events: Sender<ScrobbleEvent>,
    queue: Vec<Queued>,
    queue_file: PathBuf,
    listenbrainz: Option<String>,
    lastfm: Option<LastFmLogin>,
}

impl Worker {
    async fn run(mut self, mut commands: UnboundedReceiver<ScrobbleCommand>) {
        self.report_queue();
        loop {
            match tokio::time::timeout(RETRY_INTERVAL, commands.recv()).await {
                Ok(Some(command)) => self.handle(command).await,
                Ok(None) => return,
                Err(_) => self.flush().await,
            }
        }
    }

    fn emit(&self, event: ScrobbleEvent) {
        let _ = self.events.send(event);
    }

    async fn handle(&mut self, command: ScrobbleCommand) {
        match command {
            ScrobbleCommand::ConnectListenBrainz { token } => {
                match self.validate_token(&token).await {
                    Ok(user) => {
                        self.listenbrainz = Some(token);
                        self.connected(Service::ListenBrainz, user).await;
                    }
                    // Offline at startup: keep the token and try it with a play.
                    Err(Failure::Temporary(message)) => {
                        self.listenbrainz = Some(token);
                        self.emit(ScrobbleEvent::Failed {
                            service: Service::ListenBrainz,
                            message,
                        });
                    }
                    Err(failure) => self.emit(ScrobbleEvent::Rejected {
                        service: Service::ListenBrainz,
                        message: failure.into_message(),
                    }),
                }
            }
            ScrobbleCommand::AuthorizeLastFm { app } => {
                let answer = self.lastfm_call(&app, "auth.getToken", &[]).await;
                match answer.and_then(|value| text(&value, "/token")) {
                    Ok(token) => {
                        let mut url = url::Url::parse("https://www.last.fm/api/auth/")
                            .expect("constant URL is valid");
                        url.query_pairs_mut()
                            .append_pair("api_key", &app.key)
                            .append_pair("token", &token);
                        self.emit(ScrobbleEvent::LastFmApproval {
                            url: url.into(),
                            token,
                        });
                    }
                    Err(failure) => self.lastfm_login_failed(failure),
                }
            }
            ScrobbleCommand::FinishLastFm { app, token } => {
                let answer = self
                    .lastfm_call(&app, "auth.getSession", &[("token", token)])
                    .await;
                let login = answer.and_then(|value| {
                    Ok((
                        text(&value, "/session/name")?,
                        text(&value, "/session/key")?,
                    ))
                });
                match login {
                    Ok((user, session)) => {
                        self.emit(ScrobbleEvent::LastFmSession {
                            user: user.clone(),
                            session: session.clone(),
                        });
                        self.lastfm = Some(LastFmLogin { app, session });
                        self.connected(Service::LastFm, user).await;
                    }
                    Err(failure) => self.lastfm_login_failed(failure),
                }
            }
            ScrobbleCommand::ConnectLastFm { app, user, session } => {
                self.lastfm = Some(LastFmLogin { app, session });
                self.connected(Service::LastFm, user).await;
            }
            ScrobbleCommand::Disconnect(service) => {
                match service {
                    Service::ListenBrainz => self.listenbrainz = None,
                    Service::LastFm => self.lastfm = None,
                }
                self.queue.retain(|entry| entry.service != service);
                self.save_queue();
            }
            ScrobbleCommand::NowPlaying(listen) => {
                for service in self.services() {
                    // Only informative, so a failure is not worth a message.
                    let _ = self.report(service, &listen, false).await;
                }
            }
            ScrobbleCommand::Submit(listen) => {
                let entries = self.services().into_iter().map(|service| Queued {
                    service,
                    listen: listen.clone(),
                });
                self.queue.extend(entries);
                let excess = self.queue.len().saturating_sub(MAX_QUEUED);
                self.queue.drain(..excess);
                self.save_queue();
                self.flush().await;
            }
        }
    }

    fn services(&self) -> Vec<Service> {
        let listenbrainz = self.listenbrainz.as_ref().map(|_| Service::ListenBrainz);
        let lastfm = self.lastfm.as_ref().map(|_| Service::LastFm);
        listenbrainz.into_iter().chain(lastfm).collect()
    }

    async fn connected(&mut self, service: Service, user: String) {
        self.emit(ScrobbleEvent::Connected { service, user });
        self.flush().await;
    }

    fn lastfm_login_failed(&self, failure: Failure) {
        self.emit(ScrobbleEvent::Rejected {
            service: Service::LastFm,
            message: failure.into_message(),
        });
    }

    /// Sends queued plays, oldest first, until a service stops accepting them.
    async fn flush(&mut self) {
        for service in self.services() {
            while let Some(index) = self.queue.iter().position(|item| item.service == service) {
                let listen = self.queue[index].listen.clone();
                let failure = match self.report(service, &listen, true).await {
                    Ok(()) => None,
                    Err(Failure::Permanent(message)) => {
                        self.emit(ScrobbleEvent::Failed { service, message });
                        None
                    }
                    Err(failure) => Some(failure),
                };
                match failure {
                    None => {
                        self.queue.remove(index);
                        self.save_queue();
                    }
                    Some(Failure::Credentials(message)) => {
                        match service {
                            Service::ListenBrainz => self.listenbrainz = None,
                            Service::LastFm => self.lastfm = None,
                        }
                        self.emit(ScrobbleEvent::Rejected { service, message });
                        break;
                    }
                    Some(failure) => {
                        let message = failure.into_message();
                        self.emit(ScrobbleEvent::Failed { service, message });
                        break;
                    }
                }
            }
        }
    }

    fn report_queue(&self) {
        self.emit(ScrobbleEvent::Queued(self.queue.len()));
    }

    fn save_queue(&self) {
        let result = if self.queue.is_empty() {
            match std::fs::remove_file(&self.queue_file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        } else {
            let temporary = self.queue_file.with_extension("tmp");
            serde_json::to_vec(&self.queue)
                .map_err(std::io::Error::other)
                .and_then(|bytes| std::fs::write(&temporary, bytes))
                .and_then(|()| std::fs::rename(&temporary, &self.queue_file))
        };
        if let (Err(error), Some(entry)) = (result, self.queue.last()) {
            self.emit(ScrobbleEvent::Failed {
                service: entry.service,
                message: Error::Io(error.to_string()).to_string(),
            });
        }
        self.report_queue();
    }

    async fn report(
        &self,
        service: Service,
        listen: &Listen,
        finished: bool,
    ) -> std::result::Result<(), Failure> {
        match (service, &self.listenbrainz, &self.lastfm) {
            (Service::ListenBrainz, Some(token), _) => {
                self.submit_listen(token, listen, finished).await
            }
            (Service::LastFm, _, Some(login)) => {
                let method = if finished {
                    "track.scrobble"
                } else {
                    "track.updateNowPlaying"
                };
                let mut parameters = lastfm_parameters(listen);
                if finished {
                    parameters.push(("timestamp", listen.started_at.to_string()));
                }
                parameters.push(("sk", login.session.clone()));
                self.lastfm_call(&login.app, method, &parameters).await?;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    // ---- ListenBrainz ----

    async fn validate_token(&self, token: &str) -> std::result::Result<String, Failure> {
        let url = format!("{}/1/validate-token", self.endpoints.listenbrainz);
        let request = self.http.get(url);
        let answer = listenbrainz_answer(authorized(request, token)?).await?;
        if answer.get("valid") == Some(&Value::Bool(true)) {
            text(&answer, "/user_name")
        } else {
            Err(Failure::Credentials(message(&answer)))
        }
    }

    async fn submit_listen(
        &self,
        token: &str,
        listen: &Listen,
        finished: bool,
    ) -> std::result::Result<(), Failure> {
        let mut info = json!({
            "media_player": "foobar-rs",
            "submission_client": "foobar-rs",
            "submission_client_version": env!("CARGO_PKG_VERSION"),
        });
        if let Some(duration) = listen.duration_secs {
            info["duration"] = duration.into();
        }
        if let Some(number) = listen.track_no {
            info["tracknumber"] = number.into();
        }
        let mut track = json!({
            "artist_name": listen.artist,
            "track_name": listen.title,
            "additional_info": info,
        });
        if let Some(album) = &listen.album {
            track["release_name"] = album.as_str().into();
        }
        let mut entry = json!({ "track_metadata": track });
        if finished {
            entry["listened_at"] = listen.started_at.into();
        }
        let body = json!({
            "listen_type": if finished { "single" } else { "playing_now" },
            "payload": [entry],
        });
        let request = self
            .http
            .post(format!("{}/1/submit-listens", self.endpoints.listenbrainz))
            .header("content-type", "application/json")
            .body(body.to_string());
        listenbrainz_answer(authorized(request, token)?).await?;
        Ok(())
    }

    // ---- Last.fm ----

    async fn lastfm_call(
        &self,
        app: &LastFmApp,
        method: &str,
        parameters: &[(&str, String)],
    ) -> std::result::Result<Value, Failure> {
        let mut all: BTreeMap<&str, &str> = parameters
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        all.insert("method", method);
        all.insert("api_key", &app.key);
        let signature = lastfm_signature(&all, &app.secret);
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&all)
            .append_pair("api_sig", &signature)
            .append_pair("format", "json")
            .finish();
        let response = self
            .http
            .post(&self.endpoints.lastfm)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(body)
            .send()
            .await?;
        let status = response.status();
        let answer: Value = serde_json::from_slice(&response.bytes().await?).unwrap_or_default();
        let Some(code) = answer.get("error").and_then(Value::as_u64) else {
            return if status.is_success() && answer.is_object() {
                Ok(answer)
            } else {
                Err(Failure::Temporary(format!("HTTP {}", status.as_u16())))
            };
        };
        let message = message(&answer);
        Err(match code {
            // Authentication failed, bad session, bad key, bad signature,
            // token not approved or expired, suspended key.
            4 | 9 | 10 | 13 | 14 | 15 | 26 => Failure::Credentials(message),
            // Operation failed, offline, temporarily unavailable, rate limit.
            8 | 11 | 16 | 29 => Failure::Temporary(message),
            _ => Failure::Permanent(message),
        })
    }
}

fn authorized(
    request: reqwest::RequestBuilder,
    token: &str,
) -> std::result::Result<reqwest::RequestBuilder, Failure> {
    let mut value = reqwest::header::HeaderValue::from_str(&format!("Token {token}"))
        .map_err(|_| Failure::Credentials("the token contains invalid characters".into()))?;
    value.set_sensitive(true);
    Ok(request.header("authorization", value))
}

async fn listenbrainz_answer(
    request: reqwest::RequestBuilder,
) -> std::result::Result<Value, Failure> {
    let response = request.send().await?;
    let status = response.status();
    let answer: Value = serde_json::from_slice(&response.bytes().await?).unwrap_or_default();
    match status.as_u16() {
        200..=299 => Ok(answer),
        401 | 403 => Err(Failure::Credentials(message(&answer))),
        429 | 500.. => Err(Failure::Temporary(format!("HTTP {}", status.as_u16()))),
        code => Err(Failure::Permanent(format!(
            "HTTP {code}: {}",
            message(&answer)
        ))),
    }
}

/// Explanation from the service, shortened for the status line.
fn message(answer: &Value) -> String {
    ["message", "error"]
        .iter()
        .find_map(|key| answer.get(key).and_then(Value::as_str))
        .unwrap_or("no explanation given")
        .chars()
        .take(200)
        .collect()
}

fn text(answer: &Value, pointer: &str) -> std::result::Result<String, Failure> {
    answer
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| Failure::Temporary("unexpected answer".into()))
}

fn lastfm_parameters(listen: &Listen) -> Vec<(&'static str, String)> {
    let mut parameters = vec![
        ("artist", listen.artist.clone()),
        ("track", listen.title.clone()),
    ];
    parameters.extend(listen.album.clone().map(|album| ("album", album)));
    parameters.extend(
        listen
            .album_artist
            .clone()
            .map(|artist| ("albumArtist", artist)),
    );
    parameters.extend(listen.track_no.map(|no| ("trackNumber", no.to_string())));
    parameters.extend(
        listen
            .duration_secs
            .map(|secs| ("duration", secs.to_string())),
    );
    parameters
}

/// MD5 over all names and values in alphabetical order, then the secret.
fn lastfm_signature(parameters: &BTreeMap<&str, &str>, secret: &str) -> String {
    use std::fmt::Write as _;
    let mut hash = Md5::new();
    for (name, value) in parameters {
        hash.update(name);
        hash.update(value);
    }
    hash.update(secret);
    hash.finalize()
        .iter()
        .fold(String::with_capacity(32), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_covers_sorted_parameters_and_secret() {
        let parameters = BTreeMap::from([("token", "t"), ("api_key", "k"), ("method", "m")]);
        // md5("api_keykmethodmtokentsecret")
        assert_eq!(
            lastfm_signature(&parameters, "secret"),
            format!("{:x}", Md5::digest("api_keykmethodmtokentsecret"))
        );
    }
}
