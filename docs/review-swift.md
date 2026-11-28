# Swift review: Cast (feat/native-cast-app)

Scope: CastKit/ and App/. Read-only review at 17:45; other agents were editing CastController and LivePipeline while I read, so line numbers drift. "Confirmed" means proven by reading the code. Nothing was reproduced at runtime.

Verification:
- `swift test` passed: 95 tests in 4 runs, with one Swift 6 warning in a UI test (main-actor call from a nonisolated `#expect`).
- `xcodebuild` (own DerivedData) failed once, at `CastUI/Model/DiscoveryPhase.swift:7`. The switch is non-exhaustive after another agent added `DiscoveryState.idle`. Treat it as an in-flight edit and rebuild.
- DocumentationSearch: no deprecated API found. `CGPreflight/RequestScreenCaptureAccess`, `SCShareableContent` and `NSWorkspace.open(_:withApplicationAt:)` are current.
- Entitlements and Info.plist are minimal and correct. Hardened runtime is on, and `CODE_SIGN_INJECT_BASE_ENTITLEMENTS=NO` for Release. The Local Network keys are present.

## High

**H1. Stop during capture start leaks a live SCStream, feeder timer and encoder (confirmed).**
- Where: `LivePipeline.start` (~119-175), `teardown` (~310), `ScreenCaptureSource.stop` (110).
- Failure: Stop, or a second Cast, arrives while `await source.start` is suspended. `stop()` sets `stopped` and tears down. `ScreenCaptureSource.stop` finds `stream == nil` and returns. `start` then resumes, assigns `self.stream`, builds the encoder, and starts the `FrameFeeder` and its 100 ms timer. Nothing stops them again, and `stop()` is guarded by `!stopped`. The result is a running capture (recording indicator on), a VT session and a timer.
- The feeder timer is never cancelled in a deinit. A resumed `DispatchSourceTimer` keeps firing after release.
- `encoderBox` and the encoder's `onEncoded` closure form a cycle that only `teardown` breaks.
- Fix:
  - Re-check `stopped` after every `await` in `start` and call `teardown` plus `source.stop()` if set.
  - Make `ScreenCaptureSource` an actor, or lock `stream`/`stopping`, and stop the stream it just started if `stopping` is set.
  - Add `deinit { timer?.cancel() }` to `FrameFeeder`.
- Test gap: no test stops while `source.start` is in flight. The fakes start instantly.

**H2. Stale state callbacks from an old stream corrupt the new cast (confirmed).**
- Where: `CastController.apply` (~453), `stateBridge`, `fail` and the `.failed` Task in `apply`.
- Failure: Stop then Cast on the same device, or a double click. The old stream's `Stopped`/`Failed` hops to the main actor after the new `activeDevice` is set. `apply` guards only on device id, so `.stopped` becomes `.idle` mid-connect.
- A late `.failed` runs `Task { stopInternal(); set(failed) }` with no generation check. That kills the new cast.
- `startDirect` never compares `generation`, so concurrent `castFile` calls leak a stream.
- Fix: capture `generation` in `stateBridge` and drop events whose generation is stale. Guard the `.failed` Task. Check `generation` after `stopInternal` in `startDirect`.
- Test gap: `overlappingCastRequestsStartOnlyTheLastOne` uses two different devices and fakes that never suspend.

## Medium

**M1. `CastFileIntent` (`App/Cast/Intents/CastFileIntent.swift:26-34`, confirmed).**
- `readableURL` runs on `@MainActor` and does `file.data.write` of the whole file. A large video blocks the main thread and spikes memory.
- `file.filename` is used unsanitized in `appending(path:)`. A Shortcut can supply `../../Library/Preferences/...` and write outside the UUID directory, inside the sandbox container. Container escape is not possible.
- The temp copy is never deleted.
- Fix: use `URL(filePath:).lastPathComponent`, stream the copy off the main actor, delete after the cast, and require a movie or audio type.

**M2. Non-file URLs are treated as file paths (confirmed).**
- Where: `CastController.handle(.castFile)` and `castFile` (`url.path`), `ServicesProvider` (accepts `public.url`), and the Share fallback (`ShareViewController.swift:52`).
- Failure: `https://x/Users/me/a.mov` becomes the local path `/Users/me/a.mov`. A web link in Share or Services therefore casts a local path chosen by the link's author, or fails with "Something went wrong". Sandbox limits the reach.
- The UI never calls `castURL`: `MainWindowView.castSelection` has `case .url: break`. The URL source is a no-op.
- Fix: require `isFileURL` in `castFile`, route http(s) to `castURL`, and validate `CastCommand` on decode.

**M3. `handle(.castFile)` falls back to `devices.first` (confirmed).** `devices.first(where: id) ?? devices.first` sends the cast to the wrong device when the requested one vanished. Do not fall back when an id was given.

**M4. `.stop` does not cancel `AppModel.pending` (`AppModel.swift:54-62`, confirmed).** A Siri or Control "Stop" while a launch-time cast is waiting for discovery is overtaken by the pending cast up to 20 s later. Cancel `pending` on `.stop`.

**M5. Unsynchronized closures and state under `@unchecked Sendable` (confirmed, benign in most runs).**
- `ScreenCaptureSource.onVideo/onAudio/onStopped/onActivity` are written by `teardown` on the actor while the capture queues read them.
- `VideoEncoder.onEncoded` is written by `teardown` and read on the VT thread.
- `ScreenCaptureSource.stream` and `stopping` have no lock, and `didStopWithError` reads `stopping` from an SCK queue.
- Fix: put them behind `OSAllocatedUnfairLock`, as `LockedBox` already does elsewhere. Run a TSan pass.

**M6. Volume path (confirmed code, impact suspected).**
- Each slider tick runs `publish()`, which in `SnapshotPublisher` does a JSON decode, encode and defaults write on the main actor.
- It also re-evaluates `MainWindowView.body`, because `presentation` reads `volume` together with everything else.
- `currentStream` spawns an unordered `Task` per tick, and Rust `set_volume` does `rt.spawn` per call, so values can reach the device out of order.
- Fix: debounce publish and send, keep the last snapshot in memory, read `volume` only in the control bar, and serialize volume sends.

**M7. Stale "Casting" snapshot after quit or crash.** `prepareForTermination` does not set `.idle` or publish. Control Center shows the toggle on with nothing casting. Publish idle on terminate and add a pid or timestamp to the snapshot.

**M8. Extensions link all of CastKit.** CastControl and CastShare pull in the Rust static library and ScreenCaptureKit, which costs size and widget memory. Split a small shared-model target (`CastSharedStore`, models) for the extensions.

**M9. Hotkey re-registered on every defaults write (`AppModel.swift:38`).** `UserDefaults.didChangeNotification` fires for every write, including pins and `lastDevice`. It calls `unregister` then `register`, and the OSStatus is ignored, so a taken combo fails silently. Observe only the shortcut key and surface registration failure.

**M10. `devices` is reassigned on every Found.** `@Observable` does not compare values, so each re-announce invalidates every view and re-publishes (suspected). Guard with `!=`. The list is also unbounded and keyed by the TXT `id`, so a LAN host can flood it or spoof an id (last write wins). The TOFU pin stops a spoof only for a previously trusted device. Cap the list.

**M11. Sleep and quit.**
- `prepareForTermination` blocks main on a `DispatchSemaphore` for up to 1.5 s.
- `.willSleep` fires `Task { stopInternal }` without awaiting it, so STOP is probably not sent before sleep.

## Low

- `MainWindowView` calls `startAccessingSecurityScopedResource()` and never stops it (leak). Files from Launch Services handoff and the file importer rely on process-lifetime extensions with no bookmark.
- `ContentPicker.pick`: if the system dismisses the picker with no callback, the continuation hangs and `guard continuation == nil` then blocks every later pick.
- The Bonjour fallback runs for the rest of the session once started.
- Command channel: a single `command` slot with a read-then-remove, so racing senders lose a command. `CommandObserver` holds an unretained pointer. Any process can post the Darwin name, but the payload is trusted only from the group container.
- `LiveIndicator` runs a repeating symbol effect for as long as a cast is active, even when the window is idle. The dock icon is not the cost; stop it when the window is occluded. Reduce Motion is handled for the transition and the indicator only. `.fade` and `.listDiff` are not conditioned.
- `rust.refresh()` and `start()` run on the main actor and bind sockets (suspected, ms).
- Capture restarts use stop and start, not `updateConfiguration` or `updateContentFilter`.

## Test quality

- `ScreenshotTests` assert only `data.count > 1000`, so they prove the render ran, not layout.
- `FailureCopyTests` check only length and the em dash.
- The `SnapshotPublisher` tests never check that `reloadControls` is skipped for volume-only changes. They also leave random suites in Preferences.
- `EncoderPerformanceTests` depend on a hardware encoder, wall-clock sleeps and CPU thresholds, which is flaky on CI.
- Uncovered: stop during start, same-device double cast, `CommandObserver`, intents, `AppGroup` TTL, hostile `CastCommand` payloads, and non-file `castFile`.
