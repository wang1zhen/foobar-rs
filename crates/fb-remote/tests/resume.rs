//! Continuing interrupted downloads against a small HTTP server.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use fb_core::Transfer;
use fb_remote::{part_path, Auth, NavidromeClient, NavidromeConfig, StreamOptions};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn audio() -> Vec<u8> {
    (0..200_000u32).map(|n| (n * 7 % 251) as u8).collect()
}

#[derive(Clone)]
struct Behaviour {
    etag: Option<&'static str>,
    ranges: bool,
    /// Close the connection after this many body bytes, or stall if `stall`.
    limit: usize,
    stall: bool,
}

struct Server {
    client: NavidromeClient,
    behaviour: Arc<Mutex<Behaviour>>,
    /// First byte sent by each request.
    starts: Arc<Mutex<Vec<usize>>>,
}

async fn serve(behaviour: Behaviour) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let behaviour = Arc::new(Mutex::new(behaviour));
    let starts = Arc::new(Mutex::new(Vec::new()));
    let (shared, log) = (Arc::clone(&behaviour), Arc::clone(&starts));
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let behaviour = shared.lock().unwrap().clone();
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let mut request = vec![0; 8192];
                let read = socket.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..read]).to_lowercase();
                let header = |name: &str| {
                    request
                        .lines()
                        .find_map(|line| line.strip_prefix(name))
                        .map(|value| value.trim_start_matches(':').trim().to_owned())
                };
                let body = audio();
                let same = header("if-range").as_deref() == behaviour.etag;
                let start = header("range")
                    .filter(|_| behaviour.ranges && same)
                    .and_then(|range| {
                        range
                            .trim_start_matches("bytes=")
                            .trim_end_matches('-')
                            .parse::<usize>()
                            .ok()
                    });
                let from = start.unwrap_or(0);
                log.lock().unwrap().push(from);
                let mut head = format!(
                    "HTTP/1.1 {}\r\nContent-Type: audio/flac\r\nContent-Length: {}\r\n",
                    if start.is_some() {
                        "206 Partial Content"
                    } else {
                        "200 OK"
                    },
                    body.len() - from
                );
                if start.is_some() {
                    head += &format!(
                        "Content-Range: bytes {from}-{}/{}\r\n",
                        body.len() - 1,
                        body.len()
                    );
                }
                if let Some(etag) = behaviour.etag {
                    head += &format!("ETag: {etag}\r\n");
                }
                head += "\r\n";
                let end = body.len().min(from.saturating_add(behaviour.limit));
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body[from..end]).await;
                if behaviour.stall && end < body.len() {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                }
            });
        }
    });
    let config = NavidromeConfig::new(&url, Auth::api_key("key")).unwrap();
    Server {
        client: NavidromeClient::new(config).unwrap(),
        behaviour,
        starts,
    }
}

impl Server {
    fn starts(&self) -> Vec<usize> {
        self.starts.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn a_dropped_connection_is_continued() {
    let server = serve(Behaviour {
        etag: Some("\"v1\""),
        ranges: true,
        limit: 90_000,
        stall: false,
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("a.flac");
    let progress = Transfer::default();
    let size = server
        .client
        .download("s", &StreamOptions::default(), &dest, &progress)
        .await
        .unwrap();
    assert_eq!(size, 200_000);
    assert_eq!(std::fs::read(&dest).unwrap(), audio());
    assert_eq!(server.starts(), [0, 90_000, 180_000]);
    assert!(progress.is_complete());
    assert_eq!(progress.written(), 200_000);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

/// Without range support the same file is read again and the known part skipped.
#[tokio::test]
async fn a_server_without_ranges_sends_the_file_again() {
    let server = serve(Behaviour {
        etag: Some("\"v1\""),
        ranges: false,
        limit: 90_000,
        stall: false,
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("a.flac");
    let progress = Transfer::default();
    let behaviour = Arc::clone(&server.behaviour);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        behaviour.lock().unwrap().limit = usize::MAX;
    });
    server
        .client
        .download("s", &StreamOptions::default(), &dest, &progress)
        .await
        .unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), audio());
    assert_eq!(progress.written(), 200_000);
    assert_eq!(server.starts(), [0, 0]);
}

/// Cancels a stalled download after 50,000 bytes.
async fn cancel_halfway(server: &Server, dest: &std::path::Path) {
    let progress = Transfer::default();
    let options = StreamOptions::default();
    let download = server.client.download("s", &options, dest, &progress);
    let halfway = async {
        while progress.written() < 50_000 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        result = download => panic!("should stall, got {result:?}"),
        () = halfway => {}
    }
    assert!(progress.is_failed());
}

#[tokio::test]
async fn a_cancelled_download_continues_later_unless_the_file_changed() {
    for (etag, second_start) in [("\"v1\"", 50_000), ("\"v2\"", 0)] {
        let server = serve(Behaviour {
            etag: Some("\"v1\""),
            ranges: true,
            limit: 50_000,
            stall: true,
        })
        .await;
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("a.flac");
        cancel_halfway(&server, &dest).await;
        assert!(part_path(&dest).exists());

        *server.behaviour.lock().unwrap() = Behaviour {
            etag: Some(etag),
            ranges: true,
            limit: usize::MAX,
            stall: false,
        };
        let progress = Transfer::default();
        server
            .client
            .download("s", &StreamOptions::default(), &dest, &progress)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), audio());
        assert_eq!(progress.written(), 200_000);
        assert_eq!(server.starts(), [0, second_start]);
    }
}

#[tokio::test]
async fn an_unidentified_file_is_not_kept() {
    let server = serve(Behaviour {
        etag: None,
        ranges: true,
        limit: 50_000,
        stall: true,
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    cancel_halfway(&server, &dir.path().join("a.flac")).await;
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
