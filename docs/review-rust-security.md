# Rust core security and reliability review

Scope: `core/` (6 crates), branch feat/native-cast-app. Baseline: `cargo test --workspace` (all pass), clippy `-D warnings` clean, `cargo deny` clean, `cargo audit` clean except RUSTSEC-2026-0374 (basic-toml unmaintained, build-time only). Probes ran from a scratch directory outside the repository. "Confirmed" means demonstrated by a probe; "code" means established by reading the code only.

No critical or high findings. Parsing held up: 64 KiB JSON bombs parse in under 0.5 ms, header floods give 431, duplicate Content-Length gives 400, and no request path reaches the file system.

## Medium

**M1. TOFU pin is persisted before the peer proves it is a Cast device, and the device is unauthenticated (code).**
`stream.rs:155-158` emits `certificate_seen` as soon as TLS completes; Swift `PinStore.save` stores it immediately. `channel.rs:68-78` accepts any certificate on first use.
Scenario: a LAN attacker answers mDNS with a real device's `id` (TXT is unauthenticated), or wins the first connect. The Mac pins the attacker's certificate under the legitimate id, even if the session then fails. The real device later hits a hard `CertificateChanged`, and "forget" re-opens TOFU. If the user casts to the rogue entry, it receives the whole screen.
Fix: emit `certificate_seen` only after the first valid `RECEIVER_STATUS`. Show IP and model on first-time devices. Longer term, verify CASTV2 `deviceauth`.

**M2. `cast_file` serves any readable path with no type check (confirmed for Rust behaviour).**
`files.rs:25-33` uses `metadata` (follows symlinks) and stores the path. `server.rs:475` re-opens by path on every request.
Probe: a symlink to `/etc/hosts` and `/etc/passwd` both registered.
Paths arrive from Services, the Share extension, App Intents and App Group `castFile`. `Signing.xcconfig` builds unsigned, so local builds are unsandboxed. A crafted command can send an arbitrary file to the chosen or spoofed device. Replacing the path with a symlink or FIFO after registration is also possible, and a FIFO would block a blocking-pool thread.
Fix: open once at registration and keep the `File`, serving via `try_clone`. Use `symlink_metadata` and `O_NOFOLLOW`. Allow-list media extensions and magic bytes.

## Low

**L1. `parse_host` accepts any IPv4 (code).** `discovery.rs:98-106` rejects only unspecified, multicast, broadcast and port 0. The `is_lan_address` guard exists only in cast-discovery, so FFI callers that bypass discovery can aim the session at public or loopback hosts. Fix: apply `is_lan_address` there (tests can use a cfg exception).

**L2. Cleartext HTTP (inherent).** Segments and the 256-bit token cross the LAN unencrypted. An on-path or ARP-spoofing peer sees the screen and can replay the token as the device IP. Document it; keep the token per session.

**L3. A drip-reading client defeats `StallGuard` (confirmed).** `server.rs:306-381` only times out when a write returns `Pending` for the full limit. A client reading 16 KiB every 1.5 s against `write_timeout` of 2 s was still connected after 25 s and 8 MiB unfinished, so one of 8 slots can be held for hours. Reachable only by the allowed device IP. Fix: add a minimum throughput or a total response deadline.

**L4. No bound on discovered devices (confirmed).** 1500 spoofed instances all became `Found` events (`cast-discovery lib.rs:70-84`, `cast-ffi discovery.rs:45-60`; RSS +23 MB). A flood can bury the real device in the UI. Fix: cap per-instance count, rate-limit, and dedupe by `id`.

**L5. Segmenter timestamp overflow (confirmed).** `segmenter.rs:146` computes `next_pts_us - first.pts_us` unchecked. With pts `i64::MIN` then 5, debug panics and release returns `duration_us = -9223372036854775803`, which becomes an invalid `EXTINF`. The input is the app's own encoder, so exposure is low. Fix: `checked_sub` and reject non-monotonic pts.

**L6. Task death is silent (code).** `stream.rs:265-295` (pump) and `session.rs:213` (`run`) are unsupervised. A panic there ends the task with no terminal state, `forward_state` (`stream.rs:161`) just returns, and `push_*` returns false forever. The UI would hang in "casting". Fix: supervise with `JoinHandle` and publish `Error` or `Failed`.

**L7. Swift callbacks run on the 2 shared workers (code).** `stream.rs:160`, `ffi discovery.rs:48`, `runtime.rs:15`. A Swift callback that blocks (for example on `main.sync`) stalls heartbeats, the accept loop and discovery; two blocked callbacks stall everything. No Rust lock is held during callbacks, so reentrancy itself is safe. Fix: deliver callbacks from a dedicated thread or channel.

**L8. `stop()` races pump and rebind (code).** The pump can set `inner.session` after `stop()` drained the tasks (`stream.rs:285-292`), and `rebind` can `replace` a fresh server after `stop()` took it (`stream.rs:508-511`). Both leak until the stream is dropped. Fix: a `stopped` flag checked under the lock.

**L9. `AllowList::Lan` is dead but permissive (code).** `server.rs:45-67` allows loopback and ULA, and responses send `ACAO: *`. No production caller uses it, and the Host header is unchecked. Remove it or gate it behind `cfg(test)`.

**L10. Segmenter accounting (code).** `segmenter.rs:111-113` zeroes `pending_bytes` on a discard while audio is retained. `:132-139` ignores zero-length audio samples for the byte cap. Memory stays bounded in practice.

**L11. Pins live in UserDefaults (code).** `PinStore.swift:17-21` has no integrity protection, so a local or App Group writer can swap a pin. Cast devices may also rotate certificates on reboot (unverified), which would make the hard-fail noisy.

## Informational

- `cast_url` makes no Mac-side request; there is no Mac SSRF. The device fetches the URL, and `validate_url` is sound.
- CL+TE is resolved by hyper in favour of TE. There is no proxy in front, so there is no smuggling.
- mDNS packet fuzz (777k mutated packets to loopback:5353) left the daemon alive, but delivery to our socket is unproven, so the result is inconclusive.
- FFI: no `unsafe` in our source and no `unwrap` in production paths. Panics unwind under `panic = "unwind"`.
