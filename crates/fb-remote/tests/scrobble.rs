//! ListenBrainz and Last.fm reporting against a mocked server.

use std::path::Path;
use std::time::Duration;

use fb_remote::{
    LastFmApp, Listen, ScrobbleCommand, ScrobbleEndpoints, ScrobbleEvent, ScrobbleHandle, Service,
};
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn spawn(server: &MockServer, dir: &Path) -> ScrobbleHandle {
    let endpoints = ScrobbleEndpoints {
        listenbrainz: server.uri(),
        lastfm: format!("{}/2.0/", server.uri()),
    };
    ScrobbleHandle::spawn(dir.join("queue.json"), endpoints).unwrap()
}

async fn wait_for(
    handle: &ScrobbleHandle,
    wanted: impl Fn(&ScrobbleEvent) -> bool,
) -> ScrobbleEvent {
    let mut seen = Vec::new();
    for _ in 0..500 {
        while let Some(event) = handle.try_recv() {
            if wanted(&event) {
                return event;
            }
            seen.push(event);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("event did not arrive, got {seen:?}");
}

fn listen(title: &str) -> Listen {
    Listen {
        title: title.into(),
        artist: "Björk".into(),
        album: Some("A & B".into()),
        album_artist: None,
        track_no: Some(3),
        duration_secs: Some(200),
        started_at: 1_700_000_000,
    }
}

async fn mount_token(server: &MockServer) {
    Mock::given(path("/1/validate-token"))
        .and(header("authorization", "Token good"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"valid": true, "user_name": "ann"})),
        )
        .mount(server)
        .await;
    Mock::given(path("/1/validate-token"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"valid": false, "message": "Token invalid."})),
        )
        .with_priority(9)
        .mount(server)
        .await;
}

#[tokio::test]
async fn unsent_listens_survive_a_restart() {
    let server = MockServer::start().await;
    mount_token(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let connect = || ScrobbleCommand::ConnectListenBrainz {
        token: "good".into(),
    };
    let connected = |event: &ScrobbleEvent| {
        *event
            == ScrobbleEvent::Connected {
                service: Service::ListenBrainz,
                user: "ann".into(),
            }
    };

    Mock::given(path("/1/submit-listens"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let mut handle = spawn(&server, dir.path());
    handle.send(connect());
    wait_for(&handle, connected).await;
    handle.send(ScrobbleCommand::Submit(listen("one")));
    handle.send(ScrobbleCommand::Submit(listen("two")));
    wait_for(&handle, |event| *event == ScrobbleEvent::Queued(2)).await;
    handle.shutdown();
    server.reset().await;
    mount_token(&server).await;

    Mock::given(method("POST"))
        .and(path("/1/submit-listens"))
        .and(header("authorization", "Token good"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"status": "ok"})))
        .mount(&server)
        .await;
    let mut handle = spawn(&server, dir.path());
    handle.send(connect());
    wait_for(&handle, connected).await;
    wait_for(&handle, |event| *event == ScrobbleEvent::Queued(0)).await;
    handle.shutdown();
    assert!(!dir.path().join("queue.json").exists());

    let bodies: Vec<Value> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path() == "/1/submit-listens")
        .map(|request| request.body_json().unwrap())
        .collect();
    let last = &bodies[bodies.len() - 2..];
    assert_eq!(last[0]["listen_type"], "single");
    assert_eq!(last[0]["payload"][0]["listened_at"], 1_700_000_000);
    let track = &last[0]["payload"][0]["track_metadata"];
    assert_eq!(track["track_name"], "one");
    assert_eq!(track["artist_name"], "Björk");
    assert_eq!(track["release_name"], "A & B");
    assert_eq!(last[1]["payload"][0]["track_metadata"]["track_name"], "two");
}

#[tokio::test]
async fn a_bad_token_is_rejected_without_echoing_it() {
    let server = MockServer::start().await;
    mount_token(&server).await;
    let dir = tempfile::tempdir().unwrap();
    let mut handle = spawn(&server, dir.path());
    for token in ["wrong-secret", "line\nbreak"] {
        handle.send(ScrobbleCommand::ConnectListenBrainz {
            token: token.into(),
        });
        let event = wait_for(&handle, |event| {
            matches!(event, ScrobbleEvent::Rejected { .. })
        })
        .await;
        assert!(!format!("{event:?}").contains(token));
    }
    // Nothing is connected, so nothing is queued.
    handle.send(ScrobbleCommand::Submit(listen("one")));
    handle.shutdown();
    assert!(!dir.path().join("queue.json").exists());
}

#[tokio::test]
async fn lastfm_login_and_scrobble_are_signed() {
    let server = MockServer::start().await;
    let answer = |marker: &'static str, body: Value| {
        Mock::given(method("POST"))
            .and(path("/2.0/"))
            .and(body_string_contains(marker))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
    };
    answer("auth.getToken", json!({"token": "tok"}))
        .mount(&server)
        .await;
    answer(
        "auth.getSession",
        json!({"session": {"name": "bob", "key": "sess"}}),
    )
    .mount(&server)
    .await;
    answer("track.scrobble", json!({"scrobbles": {}}))
        .mount(&server)
        .await;

    let dir = tempfile::tempdir().unwrap();
    let mut handle = spawn(&server, dir.path());
    let app = LastFmApp {
        key: "key".into(),
        secret: "shh".into(),
    };
    handle.send(ScrobbleCommand::AuthorizeLastFm { app: app.clone() });
    let event = wait_for(&handle, |event| {
        matches!(event, ScrobbleEvent::LastFmApproval { .. })
    })
    .await;
    assert_eq!(
        event,
        ScrobbleEvent::LastFmApproval {
            url: "https://www.last.fm/api/auth/?api_key=key&token=tok".into(),
            token: "tok".into(),
        }
    );
    handle.send(ScrobbleCommand::FinishLastFm {
        app,
        token: "tok".into(),
    });
    wait_for(&handle, |event| {
        *event
            == ScrobbleEvent::LastFmSession {
                user: "bob".into(),
                session: "sess".into(),
            }
    })
    .await;
    handle.send(ScrobbleCommand::Submit(listen("one")));
    handle.shutdown();

    let requests = server.received_requests().await.unwrap();
    let body = String::from_utf8(requests.last().unwrap().body.clone()).unwrap();
    assert!(body.contains("artist=Bj%C3%B6rk") && body.contains("album=A+%26+B"));
    assert!(body.contains("timestamp=1700000000") && body.contains("sk=sess"));
    assert!(body.contains("api_sig=") && body.contains("format=json"));
    assert!(!body.contains("shh"), "the secret is never sent");
}

#[tokio::test]
async fn a_revoked_session_keeps_the_plays() {
    let server = MockServer::start().await;
    Mock::given(path("/2.0/"))
        .respond_with(
            ResponseTemplate::new(403)
                .set_body_json(json!({"error": 9, "message": "Invalid session key"})),
        )
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut handle = spawn(&server, dir.path());
    handle.send(ScrobbleCommand::ConnectLastFm {
        app: LastFmApp {
            key: "key".into(),
            secret: "shh".into(),
        },
        user: "bob".into(),
        session: "old".into(),
    });
    handle.send(ScrobbleCommand::Submit(listen("one")));
    let event = wait_for(&handle, |event| {
        matches!(event, ScrobbleEvent::Rejected { .. })
    })
    .await;
    assert!(format!("{event:?}").contains("Invalid session key"));
    handle.shutdown();
    assert!(dir.path().join("queue.json").exists());
}
