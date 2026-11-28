//! The HTTP server: one accept loop, per connection hardening, no framework.

use std::{
    fmt::Write as _,
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::{Duration, Instant},
};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Full, StreamBody, combinators::BoxBody};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode,
    body::{Frame, Incoming},
    header::{self, HeaderValue},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use rand::{TryRngCore, rngs::OsRng};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
    time::{Sleep, sleep, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    error::ServerError,
    files::{FileRegistry, parse_range},
    store::LiveStore,
};

type Body = BoxBody<Bytes, io::Error>;

/// Who may fetch from the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AllowList {
    /// Only this device address.
    Device(Ipv4Addr),
}

impl AllowList {
    /// Whether `peer` may fetch. IPv4-mapped IPv6 addresses are judged as the IPv4 address they
    /// carry, so a dual-stack socket cannot be used to sidestep the list.
    pub fn permits(self, peer: IpAddr) -> bool {
        match (self, peer.to_canonical()) {
            (Self::Device(device), IpAddr::V4(ip)) => ip == device,
            (Self::Device(_), IpAddr::V6(_)) => false,
        }
    }
}

/// Server settings.
#[derive(Debug, Clone, Copy)]
pub struct ServerConfig {
    /// Interface address to bind, ideally the one facing the device.
    pub bind: Ipv4Addr,
    /// Peer filter.
    pub allow: AllowList,
    /// Simultaneous connections served; extra ones get 503.
    pub max_connections: usize,
    /// Segments kept in the live window.
    pub live_segments: usize,
    /// Byte ceiling for the live window.
    pub live_bytes: usize,
    /// Time a client has to deliver a complete request head, also bounding idle keep-alive.
    pub header_timeout: Duration,
    /// Time a client may leave the socket unable to accept more response bytes. Twice this is
    /// the window over which `min_rate` is judged.
    pub write_timeout: Duration,
    /// Slowest acceptable download speed in bytes per second while the client is applying
    /// back pressure. A client reading just often enough to dodge the stall timeout is cut off.
    pub min_rate: u64,
}

impl ServerConfig {
    /// Settings for casting to one device.
    pub fn for_device(bind: Ipv4Addr, device: Ipv4Addr) -> Self {
        Self {
            bind,
            allow: AllowList::Device(device),
            max_connections: 8,
            live_segments: 6,
            live_bytes: 48 << 20,
            header_timeout: Duration::from_secs(10),
            write_timeout: Duration::from_secs(15),
            min_rate: 64 << 10,
        }
    }
}

/// Connections from disallowed peers or over capacity that are answered with a bare error.
const REJECT_SLOTS: usize = 16;
/// How long in-flight responses get to finish at shutdown.
const DRAIN: Duration = Duration::from_secs(2);
/// Largest request head accepted.
const MAX_HEAD_BYTES: usize = 16 * 1024;

#[derive(Clone)]
struct AppState {
    token: Arc<str>,
    live: Arc<LiveStore>,
    files: Arc<FileRegistry>,
    epoch: Instant,
    last_playlist_ms: Arc<AtomicU64>,
}

#[derive(Clone, Copy)]
enum Mode {
    Serve,
    NotFound,
    Busy,
}

/// A running server. Dropping it (or calling [`MediaServer::shutdown`]) stops it.
#[derive(Debug)]
pub struct MediaServer {
    addr: SocketAddr,
    token: String,
    live: Arc<LiveStore>,
    files: Arc<FileRegistry>,
    epoch: Instant,
    last_playlist_ms: Arc<AtomicU64>,
    cancel: CancellationToken,
    task: Option<JoinHandle<()>>,
}

fn random_token() -> Result<String, ServerError> {
    let mut raw = [0u8; 32];
    OsRng
        .try_fill_bytes(&mut raw)
        .map_err(|e| ServerError::Bind(io::Error::other(e.to_string())))?;
    let mut token = String::with_capacity(64);
    for byte in raw {
        let _ = write!(token, "{byte:02x}");
    }
    Ok(token)
}

impl MediaServer {
    /// Binds a random port and starts serving.
    pub async fn start(config: ServerConfig) -> Result<Self, ServerError> {
        let live = Arc::new(LiveStore::new(config.live_segments, config.live_bytes));
        Self::start_with(config, live, Arc::new(FileRegistry::default())).await
    }

    /// Like [`MediaServer::start`] but serving existing stores, so a stream can move to another
    /// interface without losing its window.
    pub async fn start_with(
        config: ServerConfig,
        live: Arc<LiveStore>,
        files: Arc<FileRegistry>,
    ) -> Result<Self, ServerError> {
        let listener = TcpListener::bind((config.bind, 0)).await?;
        let addr = listener.local_addr()?;
        let token = random_token()?;
        let epoch = Instant::now();
        let last_playlist_ms = Arc::new(AtomicU64::new(0));
        let state = AppState {
            token: token.clone().into(),
            live: live.clone(),
            files: files.clone(),
            epoch,
            last_playlist_ms: last_playlist_ms.clone(),
        };
        let cancel = CancellationToken::new();
        let task = tokio::spawn(accept_loop(listener, config, state, cancel.clone()));
        Ok(Self {
            addr,
            token,
            live,
            files,
            epoch,
            last_playlist_ms,
            cancel,
            task: Some(task),
        })
    }

    /// Absolute URL for a name served under the session token.
    pub fn url(&self, host: Ipv4Addr, name: &str) -> String {
        format!("http://{host}:{}/{}/{name}", self.addr.port(), self.token)
    }

    /// The live window the segmenter writes into.
    pub fn live(&self) -> &Arc<LiveStore> {
        &self.live
    }

    /// Files that may be requested.
    pub fn files(&self) -> &Arc<FileRegistry> {
        &self.files
    }

    /// Time since the device last fetched the playlist, or since the server started if it never
    /// has. A playing receiver polls about once per segment, so a long silence means it stalled.
    pub fn since_last_playlist(&self) -> Duration {
        self.epoch.elapsed().saturating_sub(Duration::from_millis(
            self.last_playlist_ms.load(Ordering::Relaxed),
        ))
    }

    /// Bound port.
    pub fn port(&self) -> u16 {
        self.addr.port()
    }

    /// Stops accepting and lets in-flight responses finish for a short grace period.
    pub fn shutdown(&mut self) {
        self.cancel.cancel();
    }

    /// [`MediaServer::shutdown`], then waits until every connection is gone.
    pub async fn shutdown_and_wait(&mut self) {
        self.cancel.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for MediaServer {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn accept_loop(
    listener: TcpListener,
    config: ServerConfig,
    state: AppState,
    cancel: CancellationToken,
) {
    let slots = Arc::new(Semaphore::new(config.max_connections.max(1)));
    let rejects = Arc::new(Semaphore::new(REJECT_SLOTS));
    let mut conns = JoinSet::new();
    loop {
        tokio::select! {
            () = cancel.cancelled() => break,
            Some(_) = conns.join_next(), if !conns.is_empty() => {}
            accepted = listener.accept() => {
                let (stream, peer) = match accepted {
                    Ok(pair) => pair,
                    Err(e) => {
                        tracing::debug!("accept failed: {e}");
                        sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let (mode, permit) = if !config.allow.permits(peer.ip()) {
                    (Mode::NotFound, rejects.clone().try_acquire_owned())
                } else if let Ok(p) = slots.clone().try_acquire_owned() {
                    (Mode::Serve, Ok(p))
                } else {
                    (Mode::Busy, rejects.clone().try_acquire_owned())
                };
                let Ok(permit) = permit else {
                    drop(stream);
                    continue;
                };
                let state = state.clone();
                let cancel = cancel.clone();
                conns.spawn(async move {
                    serve_connection(stream, mode, config, state, cancel).await;
                    drop(permit);
                });
            }
        }
    }
    let _ = timeout(DRAIN + Duration::from_millis(500), async {
        while conns.join_next().await.is_some() {}
    })
    .await;
    conns.abort_all();
}

async fn serve_connection(
    stream: TcpStream,
    mode: Mode,
    config: ServerConfig,
    state: AppState,
    cancel: CancellationToken,
) {
    let _ = stream.set_nodelay(true);
    let io = TokioIo::new(StallGuard::new(
        stream,
        config.write_timeout,
        config.min_rate,
    ));
    let service = service_fn(move |req| {
        let state = state.clone();
        async move {
            let response = handle(&state, mode, &req);
            let name = req.uri().path().rsplit('/').next().unwrap_or_default();
            tracing::debug!(
                target: "media_request",
                "{} {} -> {} {}",
                req.method(),
                name,
                response.status().as_u16(),
                response
                    .headers()
                    .get(header::CONTENT_LENGTH)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("-")
            );
            Ok::<_, io::Error>(response)
        }
    });
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(config.header_timeout)
        .max_buf_size(MAX_HEAD_BYTES)
        .max_headers(32)
        .keep_alive(matches!(mode, Mode::Serve));
    let conn = builder.serve_connection(io, service);
    tokio::pin!(conn);
    tokio::select! {
        result = conn.as_mut() => {
            if let Err(e) = result {
                tracing::debug!("connection ended: {e}");
            }
        }
        () = cancel.cancelled() => {
            conn.as_mut().graceful_shutdown();
            let _ = timeout(DRAIN, conn).await;
        }
    }
}

/// Fails writes that make no progress for `limit`, and downloads that crawl below `min_rate`
/// while the client applies back pressure, so a client cannot pin a connection slot by reading a
/// trickle. Only time the socket was unable to accept bytes counts toward the rate: idle keep-alive
/// gaps and quiet streams (a static screen produces tiny segments) are never judged.
struct StallGuard<T> {
    inner: T,
    limit: Duration,
    min_rate: u64,
    deadline: Pin<Box<Sleep>>,
    blocked_since: Option<tokio::time::Instant>,
    blocked: Duration,
    blocked_bytes: u64,
}

impl<T> StallGuard<T> {
    fn new(inner: T, limit: Duration, min_rate: u64) -> Self {
        Self {
            inner,
            limit,
            min_rate,
            deadline: Box::pin(sleep(limit)),
            blocked_since: None,
            blocked: Duration::ZERO,
            blocked_bytes: 0,
        }
    }

    fn timed_out(why: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::TimedOut, why)
    }

    fn pending<R>(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<R>> {
        if self.blocked_since.is_none() {
            let now = tokio::time::Instant::now();
            self.blocked_since = Some(now);
            self.deadline.as_mut().reset(now + self.limit);
        }
        if self.deadline.as_mut().poll(cx).is_ready() {
            self.blocked_since = None;
            return Poll::Ready(Err(Self::timed_out("client stopped reading")));
        }
        Poll::Pending
    }

    /// Called after bytes were accepted. A write that completes right after the socket was full
    /// closes one blocked stretch; the rate is judged over the accumulated stretches once they
    /// span two `limit`s.
    fn progressed(&mut self, written: usize) -> io::Result<()> {
        let Some(since) = self.blocked_since.take() else {
            return Ok(());
        };
        self.blocked += since.elapsed();
        self.blocked_bytes += written as u64;
        if self.blocked >= self.limit * 2 {
            let needed = self
                .min_rate
                .saturating_mul(u64::try_from(self.blocked.as_millis()).unwrap_or(u64::MAX))
                / 1000;
            let got = self.blocked_bytes;
            self.blocked = Duration::ZERO;
            self.blocked_bytes = 0;
            if got < needed {
                return Err(Self::timed_out("client reads too slowly"));
            }
        }
        Ok(())
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for StallGuard<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for StallGuard<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_write(cx, buf) {
            Poll::Pending => self.pending(cx),
            Poll::Ready(Ok(n)) => Poll::Ready(self.progressed(n).map(|()| n)),
            ready @ Poll::Ready(Err(_)) => ready,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match Pin::new(&mut self.inner).poll_flush(cx) {
            Poll::Pending => self.pending(cx),
            ready @ Poll::Ready(_) => {
                self.blocked_since = None;
                ready
            }
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

fn empty() -> Body {
    Empty::<Bytes>::new()
        .map_err(|never| match never {})
        .boxed()
}

fn status(code: StatusCode) -> Response<Body> {
    let mut response = Response::new(empty());
    *response.status_mut() = code;
    response
}

fn ok(bytes: Bytes, content_type: &'static str, head: bool) -> Response<Body> {
    let len = bytes.len();
    let body = if head {
        empty()
    } else {
        Full::new(bytes).map_err(|never| match never {}).boxed()
    };
    let mut response = Response::new(body);
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    cors(h);
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
}

fn cors(h: &mut HeaderMap) {
    h.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    h.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        HeaderValue::from_static("Content-Length, Content-Range, Accept-Ranges"),
    );
}

/// Answers the CORS preflight the receiver's player sends before fetching with extra headers.
fn preflight_response() -> Response<Body> {
    let mut response = status(StatusCode::NO_CONTENT);
    let h = response.headers_mut();
    cors(h);
    h.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, HEAD, OPTIONS"),
    );
    h.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("Range, Content-Type, Origin, Accept"),
    );
    h.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
    response
}

fn handle(state: &AppState, mode: Mode, req: &Request<Incoming>) -> Response<Body> {
    match mode {
        Mode::NotFound => return status(StatusCode::NOT_FOUND),
        Mode::Busy => return status(StatusCode::SERVICE_UNAVAILABLE),
        Mode::Serve => {}
    }
    let preflight = *req.method() == Method::OPTIONS;
    let head = match *req.method() {
        Method::GET | Method::OPTIONS => false,
        Method::HEAD => true,
        _ => return status(StatusCode::NOT_FOUND),
    };
    let mut parts = req.uri().path().strip_prefix('/').unwrap_or("").split('/');
    let (Some(token), Some(name), None) = (parts.next(), parts.next(), parts.next()) else {
        return status(StatusCode::NOT_FOUND);
    };
    if !bool::from(token.as_bytes().ct_eq(state.token.as_bytes())) {
        return status(StatusCode::NOT_FOUND);
    }
    if preflight {
        return preflight_response();
    }
    match name {
        "index.m3u8" => state.live.playlist().map_or_else(
            || status(StatusCode::NOT_FOUND),
            |p| {
                let ms = u64::try_from(state.epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
                state.last_playlist_ms.store(ms, Ordering::Relaxed);
                ok(p.into(), "application/vnd.apple.mpegurl", head)
            },
        ),
        "init.mp4" => state.live.init().map_or_else(
            || status(StatusCode::NOT_FOUND),
            |b| ok(b, "video/mp4", head),
        ),
        n if n.starts_with("seg-") => n
            .strip_prefix("seg-")
            .and_then(|r| r.strip_suffix(".m4s"))
            .and_then(|r| r.parse().ok())
            .and_then(|seq| state.live.segment(seq))
            .map_or_else(
                || status(StatusCode::NOT_FOUND),
                |b| ok(b, "video/mp4", head),
            ),
        alias => serve_file(state, alias, req.headers(), head),
    }
}

fn range_not_satisfiable(len: u64) -> Response<Body> {
    let mut response = status(StatusCode::RANGE_NOT_SATISFIABLE);
    if let Ok(v) = HeaderValue::from_str(&format!("bytes */{len}")) {
        response.headers_mut().insert(header::CONTENT_RANGE, v);
    }
    response
}

const CHUNK: usize = 256 << 10;

fn file_stream(
    file: Arc<std::fs::File>,
    start: u64,
    len: u64,
) -> impl futures_util::Stream<Item = Result<Frame<Bytes>, io::Error>> {
    futures_util::stream::unfold((file, start, len), |(file, pos, left)| async move {
        if left == 0 {
            return None;
        }
        let want = usize::try_from(left.min(CHUNK as u64)).unwrap_or(CHUNK);
        let reader = file.clone();
        let read = tokio::task::spawn_blocking(move || {
            let mut buf = vec![0u8; want];
            let n = std::os::unix::fs::FileExt::read_at(&*reader, &mut buf, pos)?;
            buf.truncate(n);
            Ok::<_, io::Error>(buf)
        })
        .await;
        match read {
            Ok(Ok(buf)) if !buf.is_empty() => {
                let n = buf.len() as u64;
                Some((Ok(Frame::data(Bytes::from(buf))), (file, pos + n, left - n)))
            }
            Ok(Ok(_)) => Some((
                Err(io::Error::new(io::ErrorKind::UnexpectedEof, "file shrank")),
                (file, pos, 0),
            )),
            Ok(Err(e)) => Some((Err(e), (file, pos, 0))),
            Err(e) => Some((Err(io::Error::other(e.to_string())), (file, pos, 0))),
        }
    })
}

fn serve_file(state: &AppState, alias: &str, headers: &HeaderMap, head: bool) -> Response<Body> {
    let Some(entry) = state.files.get(alias) else {
        return status(StatusCode::NOT_FOUND);
    };
    let file_len = match entry.file.metadata() {
        Ok(m) if m.is_file() => m.len(),
        _ => return status(StatusCode::NOT_FOUND),
    };
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let (start, end, partial) = match range {
        None => (0, file_len.saturating_sub(1), false),
        Some(r) => match parse_range(r, file_len) {
            Some((s, e)) => (s, e, true),
            None => return range_not_satisfiable(file_len),
        },
    };
    let len = if file_len == 0 { 0 } else { end - start + 1 };
    let body = if head || len == 0 {
        empty()
    } else {
        StreamBody::new(file_stream(entry.file.clone(), start, len)).boxed()
    };
    let mut response = Response::new(body);
    *response.status_mut() = if partial {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&entry.content_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    cors(h);
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if partial && let Ok(v) = HeaderValue::from_str(&format!("bytes {start}-{end}/{file_len}")) {
        h.insert(header::CONTENT_RANGE, v);
    }
    response
}

#[cfg(test)]
mod tests {
    use std::net::Ipv6Addr;

    use super::*;

    #[test]
    fn device_list_matches_only_that_address() {
        let list = AllowList::Device(Ipv4Addr::new(192, 168, 1, 20));
        assert!(list.permits(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20))));
        assert!(!list.permits(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 21))));
        assert!(!list.permits(IpAddr::V6(Ipv6Addr::LOCALHOST)));
    }

    #[test]
    fn mapped_addresses_are_judged_as_ipv4() {
        let device = Ipv4Addr::new(192, 168, 1, 20);
        let list = AllowList::Device(device);
        assert!(list.permits(IpAddr::V6(device.to_ipv6_mapped())));
        assert!(!list.permits(IpAddr::V6(Ipv4Addr::new(8, 8, 8, 8).to_ipv6_mapped())));
        assert!(!list.permits(IpAddr::V6("::ffff:192.168.1.21".parse().unwrap())));
    }

    #[test]
    fn tokens_are_64_hex_chars_and_unique() {
        let a = random_token().unwrap();
        let b = random_token().unwrap();
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    struct BlockOnce {
        blocked: bool,
    }

    impl AsyncWrite for BlockOnce {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            if self.blocked {
                self.blocked = false;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            Poll::Ready(Ok(buf.len()))
        }
        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn idle_time_after_a_blocked_write_is_not_a_slow_reader() {
        use tokio::io::AsyncWriteExt;
        let mut guard = StallGuard::new(
            BlockOnce { blocked: true },
            Duration::from_secs(15),
            64 << 10,
        );
        guard.write_all(&[0; 1000]).await.unwrap();
        tokio::time::sleep(Duration::from_secs(120)).await;
        guard.write_all(&[0; 10]).await.unwrap();
        tokio::time::sleep(Duration::from_secs(120)).await;
        guard.write_all(&[0; 10]).await.unwrap();
    }
}
