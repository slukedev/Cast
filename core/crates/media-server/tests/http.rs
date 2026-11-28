//! Black-box tests over a real loopback socket.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::net::Ipv4Addr;

use bytes::Bytes;
use media_server::{AllowList, MediaServer, ServerConfig, StoredSegment};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

async fn get(port: u16, path: &str, extra: &str) -> (u16, String) {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    s.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: x\r\n{extra}Connection: close\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out).into_owned();
    let code = text.split_whitespace().nth(1).unwrap().parse().unwrap();
    (code, text)
}

fn config(allow: AllowList) -> ServerConfig {
    ServerConfig {
        allow,
        ..ServerConfig::for_device(Ipv4Addr::LOCALHOST, Ipv4Addr::LOCALHOST)
    }
}

fn path_of(server: &MediaServer, name: &str) -> String {
    let url = server.url(Ipv4Addr::LOCALHOST, name);
    let rest = url.strip_prefix("http://").unwrap();
    rest[rest.find('/').unwrap()..].to_owned()
}

#[tokio::test]
async fn serves_playlist_init_and_segments_under_the_token() {
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    server.live().set_init(Bytes::from_static(b"INIT"));
    server.live().push(StoredSegment {
        sequence: 1,
        duration_us: 1_000_000,
        data: Bytes::from_static(b"SEG1"),
    });
    let (code, body) = get(server.port(), &path_of(&server, "index.m3u8"), "").await;
    assert_eq!(code, 200);
    assert!(body.contains("seg-1.m4s") && body.contains("access-control-allow-origin: *"));
    assert!(
        get(server.port(), &path_of(&server, "init.mp4"), "")
            .await
            .1
            .ends_with("INIT")
    );
    assert!(
        get(server.port(), &path_of(&server, "seg-1.m4s"), "")
            .await
            .1
            .ends_with("SEG1")
    );
}

#[tokio::test]
async fn wrong_token_and_missing_segments_are_404() {
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    assert_eq!(get(server.port(), "/deadbeef/index.m3u8", "").await.0, 404);
    assert_eq!(
        get(server.port(), &path_of(&server, "seg-9.m4s"), "")
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn peers_outside_the_allow_list_get_404() {
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::new(192, 0, 2, 7))))
        .await
        .unwrap();
    server.live().set_init(Bytes::from_static(b"INIT"));
    assert_eq!(
        get(server.port(), &path_of(&server, "init.mp4"), "")
            .await
            .0,
        404
    );
}

#[tokio::test]
async fn files_support_ranges_and_only_registered_aliases() {
    let dir = std::env::temp_dir().join(format!("cast-media-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("clip.mp4");
    std::fs::write(&file, b"0123456789").unwrap();
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    let alias = server.files().register(file, "video/mp4").unwrap();
    let (code, body) = get(
        server.port(),
        &path_of(&server, &alias),
        "Range: bytes=2-4\r\n",
    )
    .await;
    assert_eq!(code, 206);
    assert!(body.contains("content-range: bytes 2-4/10") && body.ends_with("234"));
    assert_eq!(
        get(
            server.port(),
            &path_of(&server, &alias),
            "Range: bytes=50-\r\n"
        )
        .await
        .0,
        416
    );
    assert_eq!(
        get(server.port(), &path_of(&server, "../etc/passwd"), "")
            .await
            .0,
        404
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn registering_a_directory_fails() {
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    assert!(
        server
            .files()
            .register(std::env::temp_dir(), "video/mp4")
            .is_err()
    );
}

use std::{sync::Arc, time::Duration};

use media_server::{FileRegistry, LiveStore};

fn fast(allow: AllowList) -> ServerConfig {
    ServerConfig {
        header_timeout: Duration::from_millis(300),
        write_timeout: Duration::from_millis(300),
        ..config(allow)
    }
}

async fn closed_within(stream: &mut TcpStream, limit: Duration) -> bool {
    let mut sink = [0u8; 256];
    tokio::time::timeout(limit, async {
        loop {
            match stream.read(&mut sink).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
    .await
    .is_ok()
}

#[tokio::test]
async fn a_slowloris_head_is_cut_off() {
    let server = MediaServer::start(fast(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
        .await
        .unwrap();
    s.write_all(b"GET /x/index.m3u8 HTTP/1.1\r\nHost: x\r\nX-Drip: ")
        .await
        .unwrap();
    for _ in 0..3 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = s.write_all(b"a").await;
    }
    assert!(
        closed_within(&mut s, Duration::from_secs(3)).await,
        "partial head must time out"
    );
}

#[tokio::test]
async fn a_silent_connection_is_closed() {
    let server = MediaServer::start(fast(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
        .await
        .unwrap();
    assert!(closed_within(&mut s, Duration::from_secs(3)).await);
}

#[tokio::test]
async fn an_idle_keep_alive_connection_is_closed() {
    let server = MediaServer::start(fast(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    server.live().set_init(Bytes::from_static(b"INIT"));
    let path = path_of(&server, "init.mp4");
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
        .await
        .unwrap();
    for _ in 0..2 {
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut buf = [0u8; 512];
        let n = s.read(&mut buf).await.unwrap();
        assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
    }
    assert!(
        closed_within(&mut s, Duration::from_secs(3)).await,
        "idle keep-alive must expire"
    );
}

#[tokio::test]
async fn oversized_heads_are_refused() {
    let server = MediaServer::start(fast(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    let junk = "a".repeat(64 * 1024);
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
        .await
        .unwrap();
    let _ = s
        .write_all(format!("GET /x/y HTTP/1.1\r\nHost: x\r\nX-Big: {junk}\r\n\r\n").as_bytes())
        .await;
    let mut out = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(3), s.read_to_end(&mut out)).await;
    let text = String::from_utf8_lossy(&out);
    assert!(!text.starts_with("HTTP/1.1 200"), "{text}");
}

#[tokio::test]
async fn connections_over_the_cap_get_503() {
    let server = MediaServer::start(ServerConfig {
        max_connections: 2,
        ..config(AllowList::Device(Ipv4Addr::LOCALHOST))
    })
    .await
    .unwrap();
    let a = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
        .await
        .unwrap();
    let b = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (code, _) = get(server.port(), &path_of(&server, "index.m3u8"), "").await;
    assert_eq!(code, 503);
    drop((a, b));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (code, _) = get(server.port(), &path_of(&server, "index.m3u8"), "").await;
    assert_eq!(code, 404, "slots are released when connections close");
}

#[tokio::test]
async fn a_client_that_stops_reading_releases_its_slot() {
    let dir = std::env::temp_dir().join(format!("cast-media-stall-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("big.mp4");
    std::fs::write(&file, vec![7u8; 48 << 20]).unwrap();
    let server = MediaServer::start(ServerConfig {
        max_connections: 1,
        ..fast(AllowList::Device(Ipv4Addr::LOCALHOST))
    })
    .await
    .unwrap();
    let alias = server.files().register(file, "video/mp4").unwrap();
    let path = path_of(&server, &alias);
    let mut stalled = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
        .await
        .unwrap();
    stalled
        .write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let (code, _) = get(server.port(), &path_of(&server, "index.m3u8"), "").await;
    assert_eq!(code, 404, "the stalled download freed its slot");
    drop(stalled);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn only_get_and_head_on_exact_two_segment_paths() {
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    server.live().set_init(Bytes::from_static(b"INIT"));
    let path = path_of(&server, "init.mp4");
    for method in ["POST", "PUT", "DELETE", "TRACE"] {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
            .await
            .unwrap();
        s.write_all(
            format!("{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes(),
        )
        .await
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        assert!(out.starts_with("HTTP/1.1 404"), "{method}: {out}");
    }
    for extra in ["/extra", "/", "?x=1/y"] {
        let (code, _) = get(server.port(), &format!("{path}{extra}"), "").await;
        if extra.starts_with('?') {
            assert_eq!(code, 200);
        } else {
            assert_eq!(code, 404, "{extra}");
        }
    }
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
        .await
        .unwrap();
    s.write_all(format!("HEAD {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    assert!(
        out.starts_with("HTTP/1.1 200")
            && out.contains("content-length: 4")
            && !out.ends_with("INIT")
    );
}

#[tokio::test]
async fn token_prefixes_and_near_misses_are_rejected() {
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    server.live().set_init(Bytes::from_static(b"INIT"));
    let good = path_of(&server, "init.mp4");
    let token = good
        .trim_start_matches('/')
        .split('/')
        .next()
        .unwrap()
        .to_owned();
    for bad in [
        token[..63].to_owned(),
        format!("{token}0"),
        token.to_uppercase(),
        String::new(),
        "0".repeat(64),
    ] {
        assert_eq!(
            get(server.port(), &format!("/{bad}/init.mp4"), "").await.0,
            404,
            "{bad}"
        );
    }
}

#[tokio::test]
async fn graceful_shutdown_closes_idle_connections_and_the_listener() {
    let mut server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    let port = server.port();
    let mut idle = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), server.shutdown_and_wait())
        .await
        .expect("shutdown completes");
    assert!(closed_within(&mut idle, Duration::from_secs(1)).await);
    assert!(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_second_server_can_serve_the_same_window() {
    let live = Arc::new(LiveStore::new(4, 1 << 20));
    let files = Arc::new(FileRegistry::default());
    live.set_init(Bytes::from_static(b"INIT"));
    let first = MediaServer::start_with(
        config(AllowList::Device(Ipv4Addr::LOCALHOST)),
        live.clone(),
        files.clone(),
    )
    .await
    .unwrap();
    let second =
        MediaServer::start_with(config(AllowList::Device(Ipv4Addr::LOCALHOST)), live, files)
            .await
            .unwrap();
    assert_ne!(first.port(), second.port());
    assert!(
        get(second.port(), &path_of(&second, "init.mp4"), "")
            .await
            .1
            .ends_with("INIT")
    );
    assert_eq!(
        get(second.port(), &path_of(&first, "init.mp4"), "").await.0,
        404,
        "tokens are per server"
    );
}

#[tokio::test]
async fn a_file_that_changes_size_is_served_with_its_current_length() {
    let dir = std::env::temp_dir().join(format!("cast-media-grow-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("grow.mp4");
    std::fs::write(&file, b"abc").unwrap();
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    let alias = server.files().register(file.clone(), "video/mp4").unwrap();
    std::fs::write(&file, b"abcdef").unwrap();
    let (code, body) = get(server.port(), &path_of(&server, &alias), "").await;
    assert_eq!(code, 200);
    assert!(body.contains("content-length: 6") && body.ends_with("abcdef"));
    std::fs::remove_file(&file).unwrap();
    let (code, body) = get(server.port(), &path_of(&server, &alias), "").await;
    assert_eq!(
        (code, body.ends_with("abcdef")),
        (200, true),
        "the held handle outlives the path"
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn a_client_that_reads_just_often_enough_is_still_cut_off() {
    let dir = std::env::temp_dir().join(format!("cast-media-drip-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("big.mp4");
    std::fs::write(&file, vec![7u8; 48 << 20]).unwrap();
    let server = MediaServer::start(ServerConfig {
        max_connections: 1,
        write_timeout: Duration::from_millis(400),
        min_rate: 256 << 10,
        ..config(AllowList::Device(Ipv4Addr::LOCALHOST))
    })
    .await
    .unwrap();
    let alias = server.files().register(file, "video/mp4").unwrap();
    let path = path_of(&server, &alias);
    let mut slow = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
        .await
        .unwrap();
    slow.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut chunk = vec![0u8; 1024];
    let started = std::time::Instant::now();
    let mut freed = false;
    while started.elapsed() < Duration::from_secs(8) {
        tokio::time::sleep(Duration::from_millis(250)).await;
        let _ = slow.read(&mut chunk).await;
        let (code, _) = get(server.port(), &path_of(&server, "index.m3u8"), "").await;
        if code == 404 {
            freed = true;
            break;
        }
    }
    assert!(freed, "a trickle reader must lose its only slot");
    drop(slow);
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn non_media_files_and_symlinks_cannot_be_registered_for_serving() {
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    assert!(
        server
            .files()
            .register("/etc/hosts".into(), "video/mp4")
            .is_err()
    );
    let link = std::env::temp_dir().join(format!("cast-link-{}.mp4", std::process::id()));
    let _ = std::fs::remove_file(&link);
    std::os::unix::fs::symlink("/etc/hosts", &link).unwrap();
    assert!(server.files().register(link.clone(), "video/mp4").is_err());
    std::fs::remove_file(link).unwrap();
}

async fn raw(port: u16, request: &str) -> String {
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    out
}

#[tokio::test]
async fn cors_preflight_is_answered_for_every_name_under_the_token() {
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    for name in ["index.m3u8", "init.mp4", "seg-1.m4s"] {
        let path = path_of(&server, name);
        let out = raw(
            server.port(),
            &format!(
                "OPTIONS {path} HTTP/1.1\r\nHost: x\r\nOrigin: https://www.gstatic.com\r\nAccess-Control-Request-Method: GET\r\nAccess-Control-Request-Headers: range\r\nConnection: close\r\n\r\n"
            ),
        )
        .await
        .to_ascii_lowercase();
        assert!(out.starts_with("http/1.1 204"), "{name}: {out}");
        assert!(out.contains("access-control-allow-origin: *"), "{name}");
        assert!(out.contains("access-control-allow-methods: get, head, options"));
        assert!(out.contains("access-control-allow-headers: range"));
    }
    let wrong = raw(
        server.port(),
        "OPTIONS /nope/index.m3u8 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert!(wrong.starts_with("HTTP/1.1 404"));
}

#[tokio::test]
async fn content_types_match_what_the_receiver_expects() {
    let server = MediaServer::start(config(AllowList::Device(Ipv4Addr::LOCALHOST)))
        .await
        .unwrap();
    server.live().set_init(Bytes::from_static(b"INIT"));
    server.live().push(StoredSegment {
        sequence: 1,
        duration_us: 1_000_000,
        data: Bytes::from_static(b"SEG1"),
    });
    for (name, kind) in [
        ("index.m3u8", "content-type: application/vnd.apple.mpegurl"),
        ("init.mp4", "content-type: video/mp4"),
        ("seg-1.m4s", "content-type: video/mp4"),
    ] {
        let (code, text) = get(server.port(), &path_of(&server, name), "").await;
        assert_eq!(code, 200);
        assert!(text.to_ascii_lowercase().contains(kind), "{name}: {text}");
        assert!(
            text.to_ascii_lowercase()
                .contains("access-control-expose-headers")
        );
    }
}

#[tokio::test]
async fn a_quiet_keep_alive_connection_is_never_judged_as_a_slow_reader() {
    let server = MediaServer::start(ServerConfig {
        write_timeout: Duration::from_millis(200),
        min_rate: 1 << 20,
        header_timeout: Duration::from_secs(5),
        ..config(AllowList::Device(Ipv4Addr::LOCALHOST))
    })
    .await
    .unwrap();
    server.live().set_init(Bytes::from_static(b"INIT"));
    let path = path_of(&server, "init.mp4");
    let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, server.port()))
        .await
        .unwrap();
    for round in 0..6 {
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut buf = [0u8; 512];
        let n = s.read(&mut buf).await.unwrap();
        assert!(n > 0, "connection was cut at round {round}");
        assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}
