# Cast architecture

Cast is a native macOS app that casts the screen, a local video or audio file, or a URL to a Chromecast and other Google Cast receivers without Chrome. Mac only. License GPL v3.

Status of this document: design plus the scaffold that exists in the repository. Signatures below are the ones in the code unless marked "planned".

## 1. Decisions

| Decision | Choice | Reason |
| --- | --- | --- |
| Language split | Rust core, SwiftUI shell | Protocol, networking, muxing and serving are portable, testable without a Mac UI, and memory safe. Only Apple-API work stays in Swift. |
| Swift keeps | ScreenCaptureKit capture, VideoToolbox H.264, AAC encode, UI, permissions, App Intents, WidgetKit, menu bar, system integration | These need Apple frameworks. |
| Rust keeps | mDNS discovery, TLS CASTV2 channel, session state machine, fMP4 muxing, HLS playlist, HTTP server | No Apple API needed. |
| Bridge | UniFFI proc-macro, static library, XCFramework (arm64 + x86_64) | Typed records, enums, callback traits, async. No hand-written C. |
| Streaming path | Encoded H.264/AAC samples from Swift to Rust, fMP4 segments, HLS live playlist served over HTTP to the device, Default Media Receiver `CC1AD845` | Works on every Cast device. |
| Low latency path | Cast Streaming (`urn:x-cast:com.google.cast.webrtc` OFFER/ANSWER, AES-128-CTR Cast RTP over UDP, receiver `0F5096E8`), crate `cast-streaming`, selected with `Transport::CastStreaming`; `Transport::Hls` keeps the HLS path. The core falls back to HLS by itself when the device refuses the app or the offer | HLS gives 3 to 6 s latency. Cast Streaming adds the receiver playout delay (250 ms start, adapts up to 450 ms) plus capture, encode and decode time. See 4.3.1. |
| Dependencies | Rust: tokio, rustls, tokio-rustls, prost, serde_json, mdns-sd, axum, uniffi, sha2, subtle, bytes, thiserror. Swift: none | Small, maintained, no OpenSSL, no aws-lc (ring provider). |
| Deployment target | macOS 26 (package and app). The macOS 27 SDK builds it. Raise when a 27-only API is adopted | ControlWidget on macOS needs 26. |

What the protocol work established (the Raycast Screen Casting extension was studied for the CASTV2 flow; Cast is a clean-room implementation and does not carry its code):

- Discovery: mDNS `_googlecast._tcp`, TXT keys `id` (stable id), `fn` (friendly name), `md` (model). Re-query every 1.5 s because devices waking from standby miss a single query.
- Channel: TLS to port 8009 with a self-signed device certificate, 4 byte big endian length prefix, protobuf `CastMessage` (fields 1 to 7), 64 KiB limit. Sender id `sender-0`, platform receiver `receiver-0`.
- Handshake: `CONNECT` on the connection namespace, `PING` every 5 s on the heartbeat namespace and answer the device's `PING` with `PONG`, `GET_STATUS`, `LAUNCH` `CC1AD845`, wait for `RECEIVER_STATUS` containing the app, `CONNECT` to the app's transport id, `LOAD` on the media namespace with `contentType application/x-mpegURL` and `streamType LIVE`.
- Cleanup: send `STOP` with the session id only for the session we launched. Never stop an app we did not start.
- Server: bind to the interface facing the device, random port, only answer the device IP, only under a random token path, 404 for everything else.

## 2. Repository map

```
Cast/
  core/                         Rust workspace (workstream 1)
    Cargo.toml  rust-toolchain.toml  rustfmt.toml  deny.toml
    crates/
      cast-proto/               CastMessage codec, framing, namespaces, JSON payloads
      cast-discovery/           mDNS browse
      cast-session/             TLS channel, pinning, session actor, state machine, backoff, mirror sessions
      cast-streaming/           Cast Streaming sender: OFFER/ANSWER, Cast RTP, AES-CTR, pacing, ack/NACK repair, RTCP
      fmp4/                     fMP4 muxer, live segmenter
      media-server/             axum server, live window, file registry, ranges, allow list
      cast-ffi/                 UniFFI exports (the only crate that may contain unsafe)
  CastKit/                      Swift package
    Sources/CastCore/           generated UniFFI Swift (git-ignored) + binary target CastCoreFFI
    Sources/CastKit/            engine: capture, encode, controller, shared store (workstream 2)
    Sources/CastUI/             SwiftUI views, copy deck (workstream 3)
    Sources/CastIntegration/    system integration helpers (workstream 4)
    Tests/{CastKitTests,CastUITests,CastIntegrationTests}
  App/                          XcodeGen project (workstream 4 owns project.yml and all of App/)
    project.yml  Config/Signing.xcconfig
    Cast/                       app shell: CastApp, AppDelegate, AppModel, Info.plist, entitlements, assets
    Shared/Intents/             App Intents compiled into Cast and CastControl
    CastControl/                ControlWidget extension
    CastShare/                  Share extension
  scripts/                      env.sh, build-core.sh
  Makefile
  docs/                         this file, notion notes
```

## 3. Process and module diagram

```
                       SwiftUI (main actor)
                 MainWindowView  QuickCastView  SettingsView
                             |
                  CastController  @MainActor @Observable
                   |            |              |
        LivePipeline (actor)  CastEngine (Rust)  CastSharedStore (App Group)
         |        |                |                    ^        |
 ScreenCapture  VideoEncoder   discovery          CastControl  CastShare
   Source       AudioEncoder   session            (extensions, read state, send commands)
 (SCStream)    (VT, AVAudio)   media server
         \________ EncodedSample ________/  fMP4 -> HLS -> device
```

Data flow for a screen cast:

1. `CastController.castScreen(to:)` checks Screen Recording permission, creates a `LivePipeline` actor.
2. `ScreenCaptureSource` starts an `SCStream` on the chosen display (own app excluded, fitted to at most 1920x1080, 30 fps, NV12) and 48 kHz stereo audio.
3. `VideoEncoder` (VTCompressionSession, hardware, High profile, no B frames, 1 s keyframe interval, 8 Mbps) emits AVCC access units. `AudioEncoder` (AVAudioConverter) emits AAC-LC packets.
4. Callbacks yield into one `AsyncStream` (bounded, newest wins). A single consumer task on the actor preserves order.
5. On the first keyframe with SPS and PPS the actor calls `CastEngine.prepareLiveCast`, which binds the media server on the interface facing the device and returns a `CastStream`. Samples go in with `pushVideo` and `pushAudio`.
6. In Rust, `LiveSegmenter` cuts on keyframes at or after 1 s, `Muxer` writes `moof` + `mdat`, `LiveStore` keeps a sliding window. When the first segment exists, the Cast session starts: connect, launch, load `http://<mac-ip>:<port>/<token>/index.m3u8`.
7. State changes return through `StateListener.stateChanged`. The certificate fingerprint returns through `certificateSeen` and is pinned.

## 4. Rust core: public API

All crates: Rust 2024, `unsafe_code = forbid` (except `cast-ffi`), `clippy::pedantic` as warnings, CI runs `cargo clippy --all-targets --all-features --locked -- -D warnings`, `cargo fmt --check`, `cargo test --workspace`, `cargo deny check`, `cargo audit`.

### 4.1 cast-proto

```rust
pub const MAX_FRAME_LEN: usize = 64 * 1024;

#[derive(Clone, PartialEq, prost::Message)]
pub struct CastMessage {
    pub protocol_version: i32,          // tag 1, ProtocolVersion::Castv210
    pub source_id: String,              // tag 2
    pub destination_id: String,         // tag 3
    pub namespace: String,              // tag 4
    pub payload_type: i32,              // tag 5, PayloadType::{String, Binary}
    pub payload_utf8: Option<String>,   // tag 6
    pub payload_binary: Option<Vec<u8>> // tag 7
}
impl CastMessage { pub fn json(source, destination, namespace, payload) -> Self; pub fn text(&self) -> Option<&str>; }

pub struct FrameCodec;
impl FrameCodec {
    pub fn encode(message: &CastMessage, dst: &mut BytesMut) -> Result<(), FrameError>;
    pub fn decode(src: &mut BytesMut) -> Result<Option<CastMessage>, FrameError>; // Ok(None): need more bytes
}
pub enum FrameError { TooLarge(usize), Malformed(String) }

pub mod namespace { CONNECTION, HEARTBEAT, RECEIVER, MEDIA, DEFAULT_MEDIA_RECEIVER, SENDER_ID, PLATFORM_RECEIVER }
pub mod payload {
    pub enum Request<'a> { Connect, Close, Ping, Pong, GetStatus{..}, Launch{..}, Stop{..}, SetVolume{..}, Load{..}, Pause{..}, Play{..} }
    pub struct Incoming { pub kind: String, pub request_id: Option<u32>, pub status: Option<Value>, pub reason: Option<String> }
    impl Incoming { pub fn parse(&str) -> Self; pub fn app(&self, app_id: &str) -> Option<AppSession>;
                    pub fn volume(&self) -> Option<Volume>; pub fn player_state(&self) -> Option<(String, i64)>;
                    pub fn idle_reason(&self) -> Option<String>; }
}
```

The protobuf codec is derived with `prost` derive macros, so there is no `build.rs` and no `protoc`.

### 4.2 cast-discovery

```rust
pub struct Device { pub id: String, pub instance: String, pub name: String, pub model: String, pub host: Ipv4Addr, pub port: u16 }
pub enum DiscoveryEvent { Found(Device), Lost(String /* mDNS instance */) }
pub struct Discovery { /* ServiceDaemon */ }
impl Discovery {
    pub fn start() -> Result<(Discovery, mpsc::Receiver<DiscoveryEvent>), DiscoveryError>; // bounded 64
    pub fn refresh(&self);
}
pub fn device_from_service(info: &ServiceInfo) -> Option<Device>;
```

### 4.3 cast-session

```rust
pub enum PinPolicy { TrustOnFirstUse, Pinned([u8; 32]) }  // SHA-256 of the leaf certificate

pub struct Connection { pub tx: mpsc::Sender<CastMessage>, pub rx: mpsc::Receiver<CastMessage>, pub fingerprint: [u8; 32] /* private tasks, abort on drop */ }
impl Connection { pub async fn connect(host: Ipv4Addr, port: u16, policy: PinPolicy, timeout: Duration) -> Result<Self, SessionError>; }

pub enum SessionState {
    Idle, Connecting { attempt: u32 }, Launching, Loaded, Playing, Buffering, Paused,
    Error(SessionError), Stopped,
}
pub struct Backoff { pub base: Duration, pub max: Duration, pub max_attempts: u32 }   // 1 2 4 8 16 30 30 30 s, 8 attempts
impl Backoff { pub fn delay(&self, attempt: u32) -> Option<Duration>; }

pub struct SessionConfig { host, port, pin, media_url, content_type, stream_kind: Live|Buffered,
                           connect_timeout, heartbeat_interval (5 s), heartbeat_timeout (15 s), step_timeout (30 s), backoff }
pub fn spawn(config: SessionConfig) -> SessionHandle;  // one task owns the connection
impl SessionHandle {
    pub fn state(&self) -> SessionState;  pub fn subscribe(&self) -> watch::Receiver<SessionState>;
    pub fn fingerprint(&self) -> Option<[u8; 32]>;
    pub async fn set_volume(&self, level: f32);  pub async fn set_muted(&self, muted: bool);
    pub async fn play(&self);  pub async fn pause(&self);  pub async fn stop(&self);  // stop resolves when terminal
}
```

State machine (one connection attempt, driven by one `select!`):

```
Idle -> Connecting{0} -> Launching -> Loaded -> Playing <-> Buffering
                                         \                  <-> Paused
 any state --retryable error--> Connecting{n} (backoff) --> ... --> Error (attempts exhausted)
 any state --fatal error (pin mismatch, TLS, launch refused, playback failed)--> Error
 any state --Stop command / media finished / receiver app gone--> Stopped
```

Phases inside a connection: AwaitStatus (GET_STATUS sent) then either reuse a running `CC1AD845` or `LAUNCH` (AwaitLaunch), then `LOAD` (AwaitLoad), then Active. A step that does not complete within `step_timeout` fails. Silence longer than `heartbeat_timeout` is `HeartbeatTimeout`. The attempt counter resets when `PLAYING` is reached.

Volume: `SET_VOLUME` on the receiver namespace to `receiver-0` (device volume), clamped to 0 to 1.

### 4.3.1 cast-streaming and mirror sessions

Wire format (implemented from openscreen's `cast/streaming` sources and checked against a real Nest Hub):

- Control: sender `CONNECT`s to the app's transport id, sends `OFFER` on `urn:x-cast:com.google.cast.webrtc` (`castMode: mirroring`, one H.264 `video_source`, optionally one `audio_source` Opus; per stream `ssrc`, `rtpPayloadType` 96 video and 127 audio, `aesKey`, `aesIvMask` as 32 hex digits, `targetDelay`, `rtpExtensions: [adaptive_playout_delay]`) and gets `ANSWER` with `udpPort`, `sendIndexes` and the receiver `ssrcs`. A `result: error` answer, a missing answer or a refused `LAUNCH` makes the session fail with a fall-back-eligible error.
- Packet: 12 byte RTP header (marker on a frame's last packet, a new sequence number for every transmission), then a 7 byte Cast header (flags: key frame 0x80, has reference 0x40, extension count; 8 bit frame id; 16 bit packet id and max packet id; 8 bit reference frame id), then optional extensions (`type << 10 | size`; type 1 is the playout delay in ms, sent on a frame's first packet), then up to `1400 - 23` payload bytes. The payload size always reserves room for the extension so retransmissions slice frames identically.
- Frame bytes: H.264 Annex B (SPS and PPS in front of every key frame, `AVCC` converted by `h264::AnnexBConverter`), encrypted per frame with AES-128-CTR; the counter block is the IV mask with the 32 bit frame id XORed into bytes 8 to 11. Opus: one packet per frame, always a key frame.
- Clocks: video RTP clock 90 kHz, audio 48 kHz, both from capture timestamps, starting at a random base below 2^30 (see risks). The sender report (SR, every 500 ms per stream) carries NTP and RTP time of the same instant.
- Feedback (receiver to sender, one compound RTCP datagram): RR with a report block (round trip time from last-SR and delay-since-last-SR), PSFB FMT 15 "CAST" feedback (8 bit checkpoint frame id, loss fields `frame id, packet id or 0xFFFF for the whole frame, 8 bit mask of the next packets`, receiver playout delay, then an optional `CST2` bit vector of frames received after the checkpoint), PSFB FMT 1 picture loss (key frame request).
- Repair: frames are kept encrypted until acknowledged (bounded by 90 frames and 24 MiB), NACKed packets are queued ahead of new data and not resent twice within about 1.5 round trips, and a receiver that goes quiet about the oldest unacknowledged frame is kickstarted (last packet, then the whole frame, with backoff up to 1 s). When more than 90 frames are unacknowledged the sender drops delta frames, asks for a key frame and abandons the old frames when it arrives.
- Pacing: token bucket at 1.5 times the peak bitrate (at least 8 Mbps), bursts of 10 packets, retransmissions first. Frames entering through bounded queues (8 video, 128 audio); a full queue drops the frame and demands a key frame.
- Playout delay: starts at the OFFER's `targetDelay`; the controller raises it (x1.25 or to 1.5 times the ack p95) on more than 6% NACKed packets or acks slower than 1.5 times the delay, lowers it by 15% after 10 s of calm, within 80 to 450 ms. Announced on the first packet of the next frames until the receiver acknowledges one; a receiver that stalls after a change loses the extension.

```rust
// cast-streaming
pub struct OfferBuilder { video, audio, target_delay_ms, adaptive_delay }  // build(seq) -> PendingOffer
impl PendingOffer { fn json(&self) -> &str; fn accept(&self, answer: &str) -> Result<Negotiated, Error>; }
pub struct FrameSender;      // sans-io: push_frame, on_feedback, poll_transmit, poll_timeout, on_timeout
pub struct Streamer;         // async: start(StreamerConfig), send_video, send_audio, take_keyframe_request, stats, stop
pub mod testkit;             // feature "testkit": FakeReceiver with loss and reorder injection

// cast-session
pub struct MirrorConfig { host, port, pin, local, video: VideoOffer, audio: Option<AudioOffer>, target_delay_ms, adaptive_delay, .. }
impl MirrorSession { async fn start(MirrorConfig) -> Result<Self, MirrorError>; fn send_video/send_audio/take_keyframe_request/stats/state/subscribe; async fn stop(&self) }
impl MirrorError { fn can_fall_back(&self) -> bool }   // launch refused, offer rejected, no answer
```

A `MirrorSession` does not reconnect by itself: a dead control channel or a receiver that stops acknowledging ends it with an error. The stream that owns it (`cast-ffi`, `stream/mirror.rs`) reconnects, see below. How the receiver status is read: a `RECEIVER_STATUS` that lists the mirroring app keeps the session; one that lists only other apps ends it (`Stopped`, another sender took the device); one that lists no applications is ambiguous, because the device sends the same shape for a volume or mute change. That case is settled with a `GET_STATUS` probe and only the answer to the probe, which lists no application either, ends the session (`AppPresence` in `cast-proto`). The Default Media Receiver session applies the same rule. Stop sends the receiver `STOP` only for an app this session launched; a failed negotiation stops the app it launched before the caller falls back.

`cast-session/examples/mirror_probe.rs` is the headless hardware probe: it finds a device by name, mirrors an `ffmpeg` test pattern for at most 45 s and always stops the app.

### 4.4 fmp4

```rust
pub struct VideoConfig { width: u16, height: u16, sps: Vec<u8>, pps: Vec<u8> }
pub struct AudioConfig { sample_rate: u32, channels: u8 }
pub struct Sample { data: Bytes, pts_us: i64, duration_us: u32, is_keyframe: bool }
pub struct Muxer; impl Muxer { new(video, Option<audio>) -> Result<Self, MuxError>; init_segment() -> Bytes; media_segment(seq, &[Sample], &[Sample]) -> Result<Bytes, MuxError> }
pub struct LiveSegmenter; impl { new(Muxer, SegmenterConfig{target_us: 1_000_000}); init_segment(); push_video(Sample) -> Result<Option<Segment>, MuxError>; push_audio(Sample) }
pub struct Segment { sequence: u32, duration_us: i64, data: Bytes }
```

Video timescale 90 kHz, audio timescale = sample rate, track ids 1 and 2, one `traf` per track, `trun` data offsets patched after the `moof` size is known.

### 4.5 media-server

```rust
pub enum AllowList { Device(Ipv4Addr), Lan }
pub struct ServerConfig { bind: Ipv4Addr, allow: AllowList, max_connections: usize (8), live_segments: usize (6), live_bytes: usize (48 MiB) }
pub struct MediaServer;
impl MediaServer {
    pub async fn start(config: ServerConfig) -> Result<Self, ServerError>;   // random port, 256 bit hex token
    pub fn url(&self, host: Ipv4Addr, name: &str) -> String;                  // http://host:port/<token>/<name>
    pub fn live(&self) -> &Arc<LiveStore>;  pub fn files(&self) -> &Arc<FileRegistry>;  pub fn shutdown(&mut self);
}
pub struct LiveStore; // set_init, push, segment(seq), playlist(), bytes()  (count and byte bounded)
pub struct FileRegistry; // register(path, content_type) -> alias; Range support; no request path reaches the file system
```

Served names: `index.m3u8`, `init.mp4`, `seg-<n>.m4s`, and registered file aliases `f<n>`. Everything else, any other peer, any other token, any method but GET and HEAD: bare 404. Over capacity: 503. Memory is bounded by the segment window and byte ceiling; files stream from disk through a bounded reader. Backpressure is per connection through hyper and TCP, because the store hands out `Bytes` clones, not per-client buffers.

### 4.6 cast-ffi (UniFFI surface)

```rust
#[uniffi::export] impl CastEngine {
    #[uniffi::constructor] pub fn new() -> Arc<Self>;
    pub fn start_discovery(&self, listener: Arc<dyn DeviceListener>) -> Result<(), CastError>;
    pub fn refresh_discovery(&self);  pub fn stop_discovery(&self);
    pub fn prepare_live_cast(&self, device: CastDevice, video: VideoParams, audio: Option<AudioParams>,
                             pin: Option<Vec<u8>>, listener: Arc<dyn StateListener>) -> Result<Arc<CastStream>, CastError>;
    pub fn prepare_live_cast_tuned(&self, device, video, audio, pin, profile: LatencyProfile, listener) -> Result<Arc<CastStream>, CastError>;  // new
    pub fn prepare_live_cast_with_transport(&self, device, video, audio, pin, transport: Transport, options: StreamingOptions,
                                            profile: LatencyProfile, listener) -> Result<Arc<CastStream>, CastError>;  // new
    pub fn cast_file(&self, device: CastDevice, path: String, content_type: String,
                     pin: Option<Vec<u8>>, listener: Arc<dyn StateListener>) -> Result<Arc<CastStream>, CastError>;
    pub fn cast_url(&self, device: CastDevice, url: String, content_type: String,
                    pin: Option<Vec<u8>>, listener: Arc<dyn StateListener>) -> Result<Arc<CastStream>, CastError>;  // new
}
#[uniffi::export] impl CastStream {
    pub fn push_video(&self, sample: EncodedSample) -> Result<bool, CastError>;  // non-blocking, false = dropped
    pub fn push_audio(&self, sample: EncodedSample) -> Result<bool, CastError>;
    pub fn dropped_samples(&self) -> u64;
    pub fn take_keyframe_request(&self) -> bool;     // new
    pub fn transport(&self) -> Transport;                              // new: active transport, Hls after a fallback
    pub fn audio_codec(&self) -> StreamAudioCodec;                     // new: Opus (Cast Streaming) or AacLc (HLS)
    pub fn push_audio_tagged(&self, codec: StreamAudioCodec, sample: EncodedSample) -> Result<bool, CastError>;  // new
    pub fn streaming_stats(&self) -> Option<StreamingStats>;           // new
    pub fn notify_network_changed(&self);            // new
    pub fn set_volume(&self, level: f32);  pub fn set_muted(&self, muted: bool);  pub fn play(&self);  pub fn pause(&self);
    pub async fn stop(&self);
}
#[uniffi::export] pub fn recommended_keyframe_interval_ms(profile: LatencyProfile) -> u32;  // new
pub enum LatencyProfile { Balanced, Low }            // new
pub enum Transport { CastStreaming, Hls }            // new
pub enum StreamAudioCodec { Opus, AacLc }            // new
pub struct StreamingOptions { fps: u32, max_bitrate: u32, target_delay_ms: u32, adaptive_delay: bool }  // new
pub struct StreamingStats { frames_sent, frames_acked, frames_dropped, packets_sent, packets_retransmitted, nack_packets,
                            in_flight_frames, rtt_ms: Option<f64>, ack_p95_ms: Option<f64>, receiver_delay_ms }  // new
pub trait DeviceListener { fn device_found(&self, device: CastDevice, instance: String); fn device_lost(&self, instance: String); }   // with_foreign
pub trait StateListener  { fn state_changed(&self, state: CastState); fn certificate_seen(&self, sha256: Vec<u8>); }  // with_foreign
pub enum CastState { Idle, Connecting{attempt}, Launching, Loaded, Playing, Buffering, Paused, Failed{reason: FailureReason, detail}, Stopped }
pub enum FailureReason { Unreachable, Secure, CertificateChanged, Busy, Playback, Protocol }
pub enum CastError { Discovery, Server, Media, BadAddress, NotLive, BadPin /* new */, BadUrl /* new */ }
```

One shared two-worker tokio runtime inside the crate. Swift never blocks on Rust except the constructors of a stream (`prepare_live_cast*`, `cast_file`: bind a local socket, about 1 ms). Those must be called from a caller thread, never from inside a listener callback (callbacks run on core threads); doing so returns `CastError::Server` instead of deadlocking.

Surface changes in this revision (all additive except the two behavior notes):

- `cast_url`: loads an absolute `http` or `https` URL directly on the device, no local server. Credentials in the URL, other schemes, whitespace and control characters are refused with `BadUrl`. An empty `content_type` is guessed from the extension (`m3u8` gives `application/x-mpegURL`, default `video/mp4`). The session uses `BUFFERED`.
- `take_keyframe_request()`: returns true once after video samples were dropped (full queue, byte budget, oversized sample). Until the next keyframe arrives `push_video` refuses non-keyframes and returns false, so the device never receives a broken reference chain. The engine should poll it after each push and force a keyframe when it returns true.
- `notify_network_changed()`: call on wake, Wi-Fi roam or interface change. The stream re-checks the route to the device immediately; it also checks every 2 s on its own. When the local address facing the device changed, the media server restarts on the new address over the same segment window and the session sends a new `LOAD` with the new URL (buffered media resumes at the last known position).
- `refresh_discovery()` now starts a fresh mDNS daemon on new sockets instead of re-sending a query on the old ones, which is what makes it useful after wake.
- `prepare_live_cast_tuned` and `LatencyProfile`: `Balanced` is the previous behavior (1 s segments, keyframe every 1000 ms). `Low` cuts 0.5 s segments and adds `EXT-X-START:TIME-OFFSET=-1.5`; the encoder must then emit a keyframe every `recommended_keyframe_interval_ms(.low)` = 500 ms. `prepare_live_cast` is `Balanced`. Low has not been measured on a real receiver; keep Balanced as the default until it has.
- `CastError.BadPin`: a pin that is not exactly 32 bytes now fails the cast. Before this it silently fell back to trust on first use. `CastError.BadUrl` accompanies `cast_url`. Swift code that switches over `CastError` exhaustively needs the two new cases.
- Behavior: `push_video` and `push_audio` also return false for samples above 16 MiB (video) or 64 KiB (audio), and the queue is bounded by 64 MiB as well as 512 samples. `BadAddress` is also returned for unspecified, multicast and broadcast hosts and port 0. Dropping a `CastStream` without `stop()` now asks the session to stop instead of leaving the receiver app running.
- Session semantics the engine can rely on: Stop sends the receiver `STOP` only for an app this session launched; a reused Default Media Receiver gets a media `STOP` instead. The device certificate seen on the first connection is pinned for every later reconnect of the same session; a change is `Failed(.certificateChanged)`. A garbage or oversize frame is `Failed(.protocol)` after retries are exhausted.

Security hardening revision (no signature changes):

- `StateListener.certificate_seen` now fires only after the device answered with a valid `RECEIVER_STATUS`, so a peer that merely completes TLS never gets pinned. Persist the pin only from this callback.
- `cast_file` accepts only regular audio or video files with an audio or video content type and a known media extension. Symlinks, FIFOs, devices and documents are refused with `CastError.Media`. The file is opened once at registration and served from that handle, so replacing the path later has no effect. Content type defaults to `video/mp4` when empty.
- Device hosts must be LAN addresses (private, link-local or 100.64.0.0/10); loopback, public, unspecified and multicast hosts are `BadAddress`.
- Discovery tracks at most 64 devices, one per device id, and passes on at most about 20 events per second; services with more than 32 TXT properties are dropped.
- Listener callbacks (`DeviceListener`, `StateListener`) run in order on a dedicated core thread, not on the two runtime workers. A slow callback delays later callbacks only. If the media pipeline task dies, the listener receives `Failed(.protocol)`.
- The media server is plain HTTP on the LAN (the receiver fetches it), so the screen and the per-session token are visible to an on-path host. The token is per session and answered only to the device IP. Downloads slower than 64 KiB/s under back pressure lose their connection.

Cast Streaming revision (all additive; Swift fakes that conform to `CastStreamProtocol` need the four new `CastStream` methods):

- `prepare_live_cast_with_transport`: `Transport::Hls` is `prepare_live_cast_tuned`. `Transport::CastStreaming` returns at once, then launches receiver `0F5096E8` and negotiates in the background. Samples pushed meanwhile are discarded; when streaming starts `take_keyframe_request()` turns true and delta frames are refused until a key frame arrives. Video samples are the same `AVCC` H.264 as for HLS (4 byte length prefixes, no B-frames); the core converts to Annex B and adds SPS and PPS on key frames. Options are validated (fps 1 to 120, bitrate 100 kbps to 100 Mbps, delay 50 to 1000 ms) and refused with `CastError.Media`.
- Fallback: when the launch is refused, the offer is rejected or unanswered, or the app cannot start, the same `CastStream` stops the mirroring app it launched and switches to the HLS pipeline (local server, fMP4, Default Media Receiver). `transport()` then returns `Hls` and `audio_codec()` switches from `Opus` to `AacLc`. Unreachable, TLS and pin failures do not fall back; they fail the stream like HLS does. The listener sees `Connecting`, `Launching`, then either `Loaded` and `Playing` (mirroring) or the HLS states.
- Audio: Opus (48 kHz, 20 ms packets, one per sample) for Cast Streaming, AAC-LC for HLS. Push with `push_audio_tagged` using the codec `audio_codec()` reports; a sample in the wrong codec returns false without counting a drop (it was in flight during a fallback). Untagged `push_audio` is refused on streams prepared with a transport. `AudioParams` only says whether audio exists and its channel count (and is the AAC configuration after a fallback).
- The receiver stops acknowledging when it gets no frames for a while, and a static screen produces none: the encoder side must keep sending a frame at least every second (`FrameFeeder` repeats the last frame every 250 ms).
- Reconnect: after a mirror session was established, a dropped control channel, a silent receiver or a failed streaming socket starts a new session on the same `CastStream` with jittered doubling delays (1, 2, 4, 8 s, four attempts, `reconnect_policy`). The listener sees `Connecting{attempt}` and never `Failed`. The certificate seen first is pinned for the retries; a mismatch is fatal. A session that played for 30 s resets the count. When the attempts are used up the stream falls back to HLS, the same path as a refused offer. A route change reported through `notify_network_changed` also restarts the session on the new local address. Volume and mute are remembered and applied again after every (re)connect and after the first connect, so a mute pressed during negotiation is not lost. The first connection attempt still fails fast when the device is unreachable.
- `Streaming` states: `Loaded` once negotiated, `Playing` once the receiver acknowledged video, `Failed(.unreachable)` when the receiver stops acknowledging or the control channel dies, `Stopped` when the receiver closes the app. The state stream never shows a recoverable drop as `Failed`; see the reconnect paragraph.

Unsafe policy: `cast-ffi` has `unsafe_code = "allow"` because the UniFFI scaffolding macro generates `extern "C"` functions and raw pointer handling. Nothing in this crate's own source is unsafe. Every other crate has `forbid`. The release profile uses `panic = "unwind"` so UniFFI turns a Rust panic into a thrown error instead of aborting the host app; non-test code denies `unwrap`, `expect`, `panic!` and unchecked indexing through clippy.

### 4.7 Build

`scripts/build-core.sh` (also `make core`): cargo build `--locked` for `aarch64-apple-darwin` and `x86_64-apple-darwin`, `lipo` to one `.a`, `uniffi-bindgen generate --library` for Swift, copy `cast_ffi.swift` into `CastKit/Sources/CastCore/Generated/`, `xcodebuild -create-xcframework` into `build/CastCore.xcframework`. `scripts/env.sh` pins `CARGO_HOME`, `RUSTUP_HOME`, `CARGO_TARGET_DIR`, `TMPDIR` and DerivedData under one build root (`SSD`).

## 5. Swift layers

### 5.1 CastKit (engine)

```swift
public struct CastDeviceInfo: Identifiable, Hashable, Sendable, Codable { id, name, model, host, port }
public enum CastPhase: Sendable, Equatable, Codable { idle; connecting(deviceName:); casting(deviceName:paused:buffering:); failed(CastFailure, deviceName:) }
public enum CastFailure: String, Sendable, Codable { permissionDenied, unreachable, secure, certificateChanged, busy, playback, capture, localNetworkDenied, unknown }

public final class ScreenCaptureSource: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    public static func displays() async throws -> [DisplayChoice]
    public func start(displayID: CGDirectDisplayID, fps: Int, captureAudio: Bool) async throws -> (width: Int, height: Int)
    public func stop() async
    public var onVideo, onAudio: (@Sendable (CMSampleBuffer) -> Void)?;  public var onStopped: (@Sendable (Error?) -> Void)?
}
public final class VideoEncoder: @unchecked Sendable { init(width:height:fps:bitrate:) throws; func encode(_:) throws; var onEncoded; func flush() }
public final class AudioEncoder: @unchecked Sendable { func encode(_ buffer: CMSampleBuffer, baseUs: Int64) -> [EncodedSample] }
actor LivePipeline { start(device:displayID:pin:listener:onCaptureStopped:) async throws; stop() async; currentStream }

@MainActor @Observable public final class CastController {
    devices, phase, discovery (searching|ready|localNetworkDenied), displays, volume, activeDevice, selectedDisplayID
    func startDiscovery(); refreshDiscovery(); stopDiscovery(); reloadDisplays() async
    func castScreen(to:) async; castFile(_:to:) async; stop() async; setVolume(_:); setPaused(_:); handle(_ command: CastCommand)
    var onSnapshot: ((CastSnapshot) -> Void)?
}

public struct CastSharedStore: Sendable { snapshot(); save(_:); send(_ command:); takeCommand() }   // App Group UserDefaults + Darwin notification
public enum CastCommand: Codable { cast(deviceID:), stop, setVolume(Double), castFile(URL, deviceID: String?) }
public struct PinStore: Sendable { pin(for:), save(_:for:), forget(_:), forgetAll() }
```

### 5.2 CastIntegration

`SnapshotPublisher` (saves the snapshot, calls `ControlCenter.shared.reloadControls(ofKind:)` only when it changed), `NowPlayingBridge` (MPNowPlayingInfoCenter, MPRemoteCommandCenter play, pause, stop, toggle), `FailureNotifier` (UserNotifications, failures only, only while the app is not active), `LaunchAtLogin` (SMAppService.mainApp), `GlobalHotKey` (Carbon `RegisterEventHotKey`, no Accessibility permission, default control + option + command + C), `ServicesProvider` (NSServices "Cast to Device"), `HandoffActivity` (NSUserActivity `app.cast.casting`), `DockMenuBuilder`, `FailureCopy`.

### 5.3 CastUI

Views only. Models stay `@MainActor @Observable` in CastKit. `MainWindowView`, `QuickCastView`, `SettingsView`, `DeviceRow`, `CastControlBar`, `DiscoveryPlaceholder`, `Copy` (all strings).

## 6. System integration targets

| Target | Type | Bundle id | Sources | Entitlements |
| --- | --- | --- | --- | --- |
| Cast | application | app.cast.Cast | `App/Cast`, `App/Shared` | sandbox, network.client, network.server, user-selected read-only, app group |
| CastControl | WidgetKit extension | app.cast.Cast.Control | `App/CastControl`, `App/Shared/Intents` | sandbox, app group |
| CastShare | Share extension | app.cast.Cast.Share | `App/CastShare` | sandbox, app group |

Control Center (verified against Xcode documentation, WidgetKit `ControlWidgetToggle`, `AppIntentControlConfiguration`, `AppIntentControlValueProvider`, `ControlCenter.reloadControls(ofKind:)`; on Mac controls appear in Control Center and as menu bar items):

- `CastControl: ControlWidget` uses `AppIntentControlConfiguration(kind:provider:)`. The configuration intent `CastControlConfiguration` carries an optional `DeviceEntity` chosen in the control's configuration UI. `CastControlProvider.currentValue` reads the shared snapshot.
- `ControlWidgetToggle(title, isOn:, action: CastToggleIntent)`. `CastToggleIntent: SetValueIntent` has `value: Bool`. The system flips the toggle immediately and the intent then runs. Value label states: Off, Connecting, Casting to X, Failed.
- Live update: the app calls `ControlCenter.shared.reloadControls(ofKind:)` from `SnapshotPublisher` on every phase or device list change. The control never talks to the network.
- Intents write a `CastCommand` into the App Group and post a Darwin notification. The app's `CommandObserver` consumes it. If the app is not running the intent launches it with `NSWorkspace.openApplication` with `activates = false`.

App Intents and Shortcuts: `CastToDeviceIntent(device)`, `StopCastIntent`, `SetCastVolumeIntent(percent)`, `DeviceEntity` with `DeviceQuery` reading the snapshot. `CastShortcuts: AppShortcutsProvider` (in the app target only) offers spoken and Spotlight phrases: "Cast to <device> with Cast", "Stop Cast", "Set Cast volume".

Other integration:

- MenuBarExtra with `.window` style: native quick cast popover (device list, volume, stop, Open Cast, Quit).
- Now Playing: media keys play, pause, stop control the cast (`NowPlayingBridge`).
- Notifications: failures only, only when the app is not active, one line.
- Global shortcut: toggles cast to the first device or stops. Setting to turn it off.
- Launch at login: `SMAppService.mainApp`, shown in Settings; `requiresApproval` is surfaced.
- Dock menu: devices, Stop Casting.
- Handoff: `NSUserActivity` while casting (`app.cast.casting`). v1 only advertises; resume opens the window.
- Drag and drop: onto a device row, onto the window, onto the Dock icon (`CFBundleDocumentTypes` movie and audio, handled by `application(_:open:)`).
- Share extension (Share menu) and Services entry (right click, Services) both send `.castFile(url)` through the shared store. Web URLs need `cast_url` (planned).

## 7. Threading model

| Thread or actor | Owns | Rules |
| --- | --- | --- |
| Main actor | SwiftUI, `CastController`, AppModel, NowPlayingBridge, notifier, hot key | Only view state and cheap orchestration. No capture, no encoding, no Rust blocking calls except the two stream constructors. |
| `LivePipeline` actor | capture source, encoders, current `CastStream`, ordering consumer | Capture queues and VT threads only yield into the `AsyncStream`. |
| SCStream queues (video user-interactive, audio user-initiated) | sample delivery | No allocation heavy work, hand buffers to the encoder. |
| VideoToolbox callback thread | encoded frames | Yields into the stream. |
| Rust runtime (2 workers) | discovery, sessions, server, segmenter pump | Callbacks to Swift listeners run here. Listeners hop to the main actor with `Task { @MainActor in }`. |
| Extensions | read snapshot, write command | No network, no capture. |

Back pressure: the `AsyncStream` is `bufferingNewest(256)`. The Rust sample queue is 512 and `push_*` drops (returns false) when full, never blocks. The store window, the connection cap and the 64 KiB frame cap bound memory. Dropping is visible through `dropped_samples()`; the encoder should request a keyframe after drops (planned).

Motion and timing: UI animation uses SwiftUI and Core Animation, which follow the display refresh rate and real elapsed time. Nothing is timer-stepped.

## 8. Error taxonomy

| Layer | Type | Retryable | UI mapping |
| --- | --- | --- | --- |
| Frame | `FrameError::{TooLarge, Malformed}` | yes (reconnect) | unknown |
| Channel | `SessionError::{Unreachable, Tls, PinMismatch}` | Unreachable yes, Tls no, PinMismatch no | unreachable, secure, certificateChanged |
| Session | `HeartbeatTimeout`, `Closed`, `Protocol` | yes with backoff | unreachable |
| Session | `LaunchRefused`, `PlaybackFailed` | no | busy, playback |
| Discovery | `DiscoveryError::Daemon` | user action | localNetworkDenied |
| Server | `ServerError::{Bind, BadFile}` | no | unknown |
| Mux | `MuxError::{MissingParameterSets, EmptySegment}` | no | unknown |
| Capture | `CaptureError::{permissionDenied, displayNotFound}`, SCStream stop | no | permissionDenied, capture |
| Encode | `EncodeError` | no | capture |

User-facing failure copy is in section 12 and lives in `FailureCopy`. Raw error text goes to `os.Logger` only.

## 9. Security model

- Sandbox: App Sandbox on for all three targets. `network.client` (TLS to devices, mDNS), `network.server` (media server), app group, `files.user-selected.read-only` (dropped files). Hardened runtime on. No JIT, no library validation exceptions, no Apple Events.
- Local Network privacy: `NSLocalNetworkUsageDescription` and `NSBonjourServices = [_googlecast._tcp]`. The first browse triggers the system prompt. Denial surfaces as `discovery == .localNetworkDenied`, which shows a placeholder with a button to the Privacy pane.
- ATS: the media server is plain HTTP on the LAN because the Cast receiver fetches it; this is outbound from the device, so the Mac app needs no ATS exception. The URL carries a 256 bit random token, the server answers only the chosen device IP (or private ranges for files when the device address is unknown), only GET and HEAD, constant-time token compare, no directory listing, no path reaches the file system (files are addressed by alias).
- Device TLS: Cast devices use self-signed certificates. Trust is per device and pinned: first connect records the SHA-256 of the leaf certificate (`certificate_seen`), later connects must match (`PinPolicy::Pinned`), a mismatch is a hard error (`certificateChanged`) with no silent retry. The custom verifier lives in one private module (`cast-session/src/channel.rs`), still verifies handshake signatures with the ring provider, and is never used for any other connection. Fingerprints are public hashes stored in UserDefaults; "Forget Trusted Devices" clears them.
- Screen Recording: `CGPreflightScreenCaptureAccess` first, `CGRequestScreenCaptureAccess` only from a user action, never at launch. The app excludes itself from capture. No frames are written to disk.
- App Group: carries device names and phase only, no secrets. Commands are decoded with a closed `Codable` enum, unknown payloads are ignored.
- Signing: the committed default is ad-hoc with the neutral app group `group.app.cast.shared`. Release builds use Developer ID, hardened runtime, not notarized, configured in the git-ignored `App/Config/Signing.local.xcconfig` (see `Signing.local.xcconfig.example`). Without a profile or a team-prefixed group id, the extensions cannot read the shared store; see risks.
- Supply chain: `Cargo.lock` committed, `--locked` builds, `deny.toml` (licenses, advisories, sources), `cargo audit`. No build scripts that fetch.

## 10. Edge cases

| Case | Behavior |
| --- | --- |
| Device sleeps or powers off | Heartbeat times out at 15 s, reconnect with backoff (1 to 30 s, 8 tries), then Failed(unreachable) plus one notification if the app is in the background. |
| Network change, Wi-Fi drop | Same path. On wake or network change the controller calls `refreshDiscovery()`; the media server is rebound only when a new session starts (planned: rebind on interface change). |
| Permission denied (Screen Recording) | Failed(permissionDenied), placeholder with a button to Privacy. The system needs a relaunch after granting; copy says so (planned). |
| Display added, removed, resolution change | `SCStream` stops with an error: Failed(capture), cast ends. Planned: restart on the same display id with new size. |
| Display sleep | Capture keeps delivering no frames; HLS stalls, the device buffers. On wake frames resume. A watchdog that restarts after 10 s without frames is planned. |
| Multiple displays | Picker in the toolbar, enabled only with two or more displays. |
| Device busy with another sender | `LAUNCH_ERROR` or a foreign app in `RECEIVER_STATUS`: Failed(busy). We never stop an app we did not launch. A foreign app taking over mid-cast ends the session as Stopped (our app disappears from `RECEIVER_STATUS`). |
| App quit mid-cast | `applicationWillTerminate` stops discovery; `CastStream` drop aborts tasks. Planned: send `STOP` on quit and on `NSWorkspace.willSleepNotification`. The receiver app otherwise times out when the stream ends. |
| Wake from sleep | Sockets are dead: heartbeat timeout, reconnect. `LAUNCH` is skipped when the receiver app is still running. |
| VPN | `local_ip_towards` picks the interface by routing to the device, so a VPN that does not route the LAN is not chosen. A full-tunnel VPN that blocks the LAN shows as unreachable. |
| Firewall prompt | Binding a listening socket can trigger the macOS incoming connection prompt. The server binds to the device-facing interface only. Denial shows as unreachable stream fetch: the device reports a playback failure. |
| Two casts at once | `castScreen` stops the previous cast first. One active cast per app in v1. |
| Dropped frames under load | `push_*` returns false, `dropped_samples` counts. Keyframe request after drops planned. |
| File not readable, directory | `ServerError::BadFile`, Failed(unknown). |
| mDNS blocked in sandbox or on managed networks | `discovery = localNetworkDenied` or empty list. Fallback: a Network.framework `NWBrowser` provider in Swift feeding devices into the engine (planned, see risks). |

## 11. UX spec

Principles: first-party restraint (Messages, Control Center), system controls in system places, one signature. Clickable things look clickable at rest (bordered buttons, not hover-only). No bounce, no glow, no accent bars, no one-sided borders, no gray fills, no legends. Mac only.

Signature: the device row that becomes the control surface. Pressing Cast turns the row's button into Stop and the status line under the name changes in place; the control bar (pause, volume, stop) slides in at the bottom with a short ease-out.

Window (single `Window`, min 380 x 320, default 420 x 520):

```
+--------------------------------------------+
| Cast                         [Display  v]  |  toolbar: display picker, only enabled with 2+ displays
+--------------------------------------------+
|  [tv]  Living Room TV            [ Cast ]  |  row: 32 pt symbol column, name, model (secondary), bordered button
|        Chromecast                          |
|  [tv]  Bedroom                   [ Stop ]  |  active row: status replaces model ("Casting", "Connecting", "Buffering")
|        Casting                             |
+--------------------------------------------+
|  [pause]  speaker ---o------        [Stop] |  control bar, only while active, .bar material
+--------------------------------------------+
```

States:

| State | Content |
| --- | --- |
| Loading | `ContentUnavailableView` "Looking for Devices" is replaced by the list as soon as one device resolves. Small spinner under the text. |
| Empty | "No Devices Found", one line: same Wi-Fi hint. |
| Local network denied | "Local Network Is Off" with "Open Privacy Settings". |
| Screen Recording denied | Row status "Allow Screen Recording in System Settings." with an "Open Privacy Settings" button in the row. |
| Connecting | Row status "Connecting", button reads Stop. |
| Casting | Status "Casting", control bar visible. Paused: "Paused". Buffering: "Buffering". |
| Failed | Row status shows the one-line failure; the button returns to Cast so retry is one click. No alert. |
| Drop target | Dropping a file on a row casts to that device; on the window it casts to the first device. A glass pill "Drop a Video to Cast It" appears. |

Menu bar extra: symbol `airplayvideo`, `airplayvideo.circle.fill` while a cast is active. Window-style popover 340 pt wide: the same rows, control bar when active, footer buttons Open Cast and Quit Cast. Same code as the window rows.

Settings (standard Settings scene, grouped form, 440 pt): Open at Login, Cast Shortcut, Notify When a Cast Fails, and Forget Trusted Devices (destructive, confirms with a count when there is something to forget, planned).

Control Center control: toggle titled with the configured device or "Cast"; value label Off, Connecting, Casting to X, Failed; symbol `airplayvideo`, filled circle while casting. Configuration sheet picks the device.

Motion spec:

| Element | Motion | Value |
| --- | --- | --- |
| Row status text change | cross-fade | `.smooth(duration: 0.2)`, system |
| Control bar in and out | move from bottom plus fade | `.smooth(duration: 0.25)`, ease-out, no overshoot |
| Drop pill | fade | 0.15 s |
| Menu bar symbol swap | none (system) | |
| Reduce Motion | all movement replaced with opacity only | read `accessibilityReduceMotion` |
| Keyboard shortcut or global hotkey | no animation | high frequency |

All motion runs on the display refresh rate through SwiftUI animations. No timers drive visuals.

Accessibility: every control has a label (icon-only buttons use `Button(title, systemImage:)` with `.labelStyle(.iconOnly)`), rows combine into one element reading "Name, status, Cast button", volume slider labeled "Volume", status is text not color alone, contrast from system colors only, full keyboard navigation (Tab, Space, Return), Dynamic Type is not applicable on Mac but text uses system styles so Settings text size changes apply, Reduce Transparency and Increase Contrast come free with system materials, VoiceOver announces phase changes through the row's status text.

Copy deck (Title Case for titles and buttons, sentence case for lines, no em dashes):

| Key | Text |
| --- | --- |
| searchingTitle | Looking for Devices |
| noDevicesTitle | No Devices Found |
| noDevicesDetail | Make sure this Mac and your device are on the same Wi-Fi. |
| localNetworkTitle | Local Network Is Off |
| privacy action | Open Privacy Settings |
| cast / stop | Cast / Stop |
| status | Connecting, Casting, Buffering, Paused |
| failures | Allow Screen Recording in System Settings. / The device isn't responding. / A secure connection couldn't be made. / The device's identity changed. / The device is in use by another app. / The device couldn't play the stream. / The screen is no longer available. / Allow Local Network access in System Settings. / Something went wrong. |
| notification title | Couldn't Cast to <device> |
| drop | Drop a Video to Cast It |
| settings | Open at Login, Cast Shortcut, Notify When a Cast Fails, Forget Trusted Devices |
| menu | Open Cast, Quit Cast |

App icon plan: one concept, a screen outline with signal arcs, flat, Mac only. `App/Cast/Resources/Assets.xcassets/AppIcon.appiconset` holds the default 1024 px render (placeholder generated from a script). The dark and tinted renders are in `App/Cast/Resources/IconSources/` and are the inputs for an Icon Composer `.icon` file, which is the supported way to ship default, dark, clear and tinted variants on macOS 26 and later. Authoring the `.icon` needs the Icon Composer GUI and is an open item for workstream 3. In-app glyphs are SF Symbols only: `tv`, `airplayvideo`, `airplayvideo.circle.fill`, `play.fill`, `pause.fill`, `stop.fill`, `speaker.fill`, `wifi`, `wifi.slash`, `network.slash`, `arrow.down.doc`.

## 12. Testing and verification

- Rust: unit tests per crate; `cast-session/tests/fake_device.rs` runs a TLS fake Cast device (rcgen self-signed, tokio-rustls acceptor) and covers launch, load, play, heartbeat, pin match, pin mismatch, refused launch, silent device, unreachable device. `media-server/tests/http.rs` covers token, allow list, ranges, alias-only files.
- Swift: Swift Testing for phase mapping, shared store, capture sizing, failure copy; `ImageRenderer` snapshot test for `DeviceRow`. No test touches real defaults or the real App Group (random suite names).
- UI verification without a visible window: Xcode previews, `RenderPreview`, `ImageRenderer` renders, hidden hosts. No synthetic input to the user's Mac.

## 13. Open risks

1. mDNS from a sandboxed process with raw multicast sockets (`mdns-sd`) under macOS Local Network privacy is unverified on a real network. Fallback is an `NWBrowser` provider in Swift.
2. App Group on Developer ID without a provisioning profile: macOS requires a team-prefixed group id or a profile. `CastSharedStore.groupID` and the entitlement must change together once the team id is known. Without it the extensions cannot read state.
3. Where Control Center runs `SetValueIntent`: shared intent code is compiled into the app and the extension; the system may run it in the extension, which then relies on `CastBridge` to wake the app. Needs a real-device check.
4. Screen Recording grant needs an app relaunch on some macOS versions.
5. HLS latency (3 to 6 s) is acceptable for slides and video, poor for interaction. Cast Streaming is the fix; it is verified on one Nest Hub only (video, not audio) and its end-to-end latency has not been measured with a camera. Observed: a Nest Hub stalled after about 130 frames when the RTP timestamp base was above 2^31 (the sender now starts below 2^30), so receivers may treat RTP time as signed.
5a. Opus audio over Cast Streaming is covered by loopback tests and Swift unit tests, not by a real receiver. Some receivers may want a different audio payload type or AAC-ELD.
6. Long lived `SCStream` with display sleep or HDR: watchdog and restart are planned, not built.
7. The UniFFI generated Swift targets Swift 5 language mode in `CastCore`; the rest is Swift 6.

## 14. Workstreams

Four workstreams with disjoint file ownership. Each owns whole files and directories, never part of a file.

| # | Workstream | Owns | Next work |
| --- | --- | --- | --- |
| 1 | Rust core | `core/**`, `scripts/build-core.sh`, `scripts/env.sh`, `deny.toml`, the Rust half of `Makefile` | `cast_url` direct load, discovery re-browse on wake, rebind on interface change, Cast Streaming transport, keyframe request signal, fuzz the frame codec, benchmarks, `cargo deny` in CI. Public API changes go through `crates/cast-ffi` only. |
| 2 | Capture and encode | `CastKit/Sources/CastKit/**` (capture, encode, engine, shared), `CastKit/Tests/CastKitTests/**`, `CastKit/Package.swift`, `CastKit/Sources/CastCore/CastCore.swift` | Display change restart, no-frame watchdog, keyframe on drop, quit and sleep STOP, NWBrowser fallback, audio sync checks, performance pass (CPU per state, leaks), `cast_url` controller call. |
| 3 | UI and design | `CastKit/Sources/CastUI/**`, `CastKit/Tests/CastUITests/**`, `App/Cast/Resources/**`, `App/Cast/CastApp.swift`, icon, previews | Polish all states with previews and ImageRenderer snapshots, empty and error states, settings refinements, icon variants, accessibility audit, motion check on 120 Hz. |
| 4 | System integration | `CastKit/Sources/CastIntegration/**`, `CastKit/Tests/CastIntegrationTests/**`, `App/project.yml`, `App/Config/**`, `App/Cast/{AppDelegate,AppModel}.swift`, `App/Cast/{Info.plist,Cast.entitlements}`, `App/Cast/Intents/**`, `App/Shared/**`, `App/CastControl/**`, `App/CastShare/**`, the Xcode half of `Makefile` | Control Center control on a real device, App Group provisioning, Shortcuts and Spotlight phrases, Share extension UI, Services, Handoff resume, Developer ID signing, release packaging (GPL v3 LICENSE, not notarized). |

Interfaces between workstreams (change only by agreement):

- 1 to 2: `cast-ffi` UniFFI surface (section 4.6). 1 regenerates bindings with `make core`.
- 2 to 3: `CastController` observable properties and methods (section 5.1).
- 2 to 4: `CastSharedStore`, `CastCommand`, `CastSnapshot`, `CastController.onSnapshot`, `CastController.handle`.
- 3 to 4: `SettingsView(forgetDevices:)`, `MainWindowView(controller:)`, `QuickCastView(controller:openMainWindow:)`.

Build and test: see `README.md` and the `Makefile` (`make core`, `make test`, `make app`, `make all`).
