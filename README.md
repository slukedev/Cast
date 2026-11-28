# Cast

Cast your Mac screen, a video file, or a URL to a Chromecast. No Chrome, no browser tab, no extension.

![Cast main window with a device found](docs/screenshots/mac/main-found-light.png)

Cast is a native macOS app. The UI is SwiftUI and the Cast protocol, discovery, muxing and media server live in a Rust core. It targets Chromecast and other Google Cast receivers on your local network.

| Casting (dark) | Menu bar | Settings |
| --- | --- | --- |
| ![Casting in dark mode](docs/screenshots/mac/main-casting-dark.png) | ![Menu bar popover while casting](docs/screenshots/mac/menu-casting-dark.png) | ![General settings](docs/screenshots/mac/settings-general-light.png) |

## Why

Casting a screen from a Mac normally means opening Chrome. Cast replaces that with a small app that captures the screen with ScreenCaptureKit, encodes it with VideoToolbox, and serves it to the device itself. The protocol work is in Rust so it can be tested without a UI and does not depend on Apple frameworks.

## Features

- Cast a display, a window, a local video or audio file, or a web URL.
- Menu bar quick cast, plus a main window with a device list and drag and drop onto a device.
- Control Center control, App Intents and Shortcuts actions, Share menu and Services entry.
- Global shortcut, Now Playing media keys, Dock menu, launch at login.
- Failure notifications only when the app is in the background.

## Requirements

- macOS 26 or later to run.
- Xcode 27 (the project is generated for 27.2) to build.
- Rust through [rustup](https://rustup.rs). `core/rust-toolchain.toml` selects stable and installs both Apple targets.
- [XcodeGen](https://github.com/yonaskolb/XcodeGen) (`brew install xcodegen`).
- A Chromecast or other Cast receiver on the same network as the Mac.

## Build and run

```sh
git clone https://github.com/slukedev/Cast.git
cd Cast

# Build output goes to .cache in the repository. Set SSD to use another root (see "Build root").
make core       # Rust: both architectures, Swift bindings, build/CastCore.xcframework
make test       # cargo test plus swift test
make app        # xcodegen, then xcodebuild (Debug) into .cache/DerivedData/Cast
```

`make rust-check` runs `cargo fmt --check` and `cargo clippy -D warnings`. `make release` builds the Release configuration into `.cache/DerivedData/Cast-release`.

The Debug app is at `.cache/DerivedData/Cast/Build/Products/Debug/Cast.app`.

### Build root

The Makefile and `scripts/env.sh` keep every Rust and Xcode artifact under one directory, `.cache` in the repository unless `SSD` is set. Set `SSD` to any directory you own (for example `export SSD=/Volumes/external`) to build there; only then are `CARGO_HOME` and `RUSTUP_HOME` moved under it too, so a fresh clone uses your normal toolchain. `CARGO_HOME`, `RUSTUP_HOME`, `CARGO_TARGET_DIR`, `DERIVED_DATA` and `TMPDIR` can each be set separately and win over the defaults.

### Signing

The committed default in `App/Config/Signing.xcconfig` is ad-hoc signing with no team and the app group `group.app.cast.shared`, so a fresh clone builds without an Apple account. Casting works in that build. The Control Center control and the Share extension need a real team and app group, because macOS only lets extensions read the app's shared state when the group is provisioned or team-prefixed.

To sign with your own Developer ID:

1. Copy `App/Config/Signing.local.xcconfig.example` to `App/Config/Signing.local.xcconfig` (git-ignored).
2. Set `DEVELOPMENT_TEAM` to your team id. The example sets the app group to `<team>.app.cast.shared`.
3. `make release`, then `make verify` (checks the Developer ID signature, extension signatures and that `get-task-allow` is absent).
4. `make install` replaces `/Applications/Cast.app` (quit Cast first) and registers the extensions. `make dist` writes a zip to `build/`. Both run `verify`, so both need the Developer ID setup. Builds are not notarized.

### Permissions

- **Local Network.** macOS asks the first time Cast looks for devices. Without it the device list stays empty. Fix it in System Settings > Privacy & Security > Local Network.
- **Screen Recording.** Needed only to cast a screen or window. Cast asks from a button, never at launch. macOS may require relaunching the app after you grant it.

## Using it

1. Open Cast. It finds devices on its own.
2. Pick a source (screen, window, file or URL) and click a device, or use the menu bar icon.
3. Stop from the same place, the Dock menu, or the Control Center toggle.

Control Center: Edit Controls, add Cast, optionally choose a device in its configuration.
Shortcuts: "Cast to device", "Stop Cast" and "Set Cast volume" appear in the Shortcuts app and Spotlight.
Share: choose Cast in the Share menu of a video or audio file, or right click a file and use Services.

## How it works

```
 SwiftUI (main actor): MainWindow, MenuBar, Settings
          |
   CastController
     |                 |                  |
 LivePipeline      CastEngine (Rust)   App Group store
 capture + encode  discovery, session,   ^          |
 (ScreenCaptureKit  fMP4 + HLS,        CastControl  CastShare
  VideoToolbox)     HTTP server        (extensions send commands)
        \__ H.264 / AAC samples __/
                   |
     HLS over HTTP to the Cast device (Default Media Receiver)
```

The Swift side captures and encodes. The Rust side finds devices over mDNS, holds the CASTV2 session over TLS, cuts fMP4 segments, and serves an HLS playlist the device pulls. Details, module APIs and edge cases are in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Security model

- Everything is local. Cast talks to devices on your LAN and serves media to them. There is no account, server, telemetry or update check.
- The media server is plain HTTP on the interface facing the device. It answers only the chosen device's IP, only GET and HEAD, and only under a random 256-bit token path. Everything else returns 404.
- Device certificates are self-signed, so trust is pinned per device: the first connection records the certificate's SHA-256, later connections must match, and a mismatch is a hard error. "Forget Trusted Devices" clears the pins.
- All three targets run in the App Sandbox with the hardened runtime. The app excludes itself from capture and never writes frames to disk.
- `Cargo.lock` is committed and CI-style checks use `--locked`. `core/deny.toml` covers licenses, advisories and sources.

Report vulnerabilities as described in [SECURITY.md](SECURITY.md). The internal reviews are in `docs/review-rust-security.md` and `docs/review-swift.md`.

## Reliability

The controller reconnects after a heartbeat timeout (15 s) with backoff, handles wake from sleep, and never stops a receiver app it did not launch. If another sender takes over the device, the cast ends. Only one cast runs at a time.

## Limitations

- Latency is about 3 seconds or more, because the stream is HLS. That suits slides and video, not interaction. A lower-latency Cast Streaming path is planned, not built.
- Cast uses the Default Media Receiver. There is no custom receiver app.
- DRM-protected content (Netflix, Apple TV+ and similar) cannot be captured or cast.
- Automated tests run against a fake Cast device. Compatibility with real Chromecast, Google TV and speaker hardware has not been tested across models, so expect device-specific problems.
- Discovery uses mDNS from a sandboxed process. Managed or VPN networks that block multicast show an empty device list.
- Display changes during a cast end the cast. Auto-restart is planned.
- URL casting hands the address to the device, so it must point to media the device can fetch itself. The architecture doc lists the other open risks.
- Mac only. No iOS or Windows version.

## Troubleshooting

- **No devices listed.** Check Local Network access for Cast, that the Mac and device share a network and subnet, and that no VPN or firewall blocks multicast.
- **"Screen Recording is off".** Enable Cast in Privacy & Security > Screen & System Audio Recording, then relaunch Cast.
- **Device says playback failed.** The Mac's firewall may have blocked the incoming connection from the device. Allow Cast, then retry.
- **Control Center control or Share extension shows nothing.** Expected in an ad-hoc build. Sign with a real team (see Signing).
- **Certificate changed.** The device's certificate no longer matches the pinned one. Use "Forget Trusted Devices" in Settings only if you expect the change, such as after a factory reset.
- **Where do builds go?** Into `.cache` in the repository. Set `SSD=/path/to/disk` (for example `export SSD=/Volumes/slukedev`) to put the Rust and Xcode build output, and the Cargo and Rustup homes, on another disk.

## Credits

The CASTV2 flow and receiver behavior were worked out from the Raycast Screen Casting extension by michaelhazan. The extension carries no license file, so Cast is a clean-room native implementation in Rust and Swift: no code, asset or text from it is included in this repository or the app.

## License

Cast is licensed under the [GNU General Public License v3.0](LICENSE). Contributions are accepted under the same license. See [CONTRIBUTING.md](CONTRIBUTING.md).
