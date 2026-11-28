# Contributing

Thanks for looking. Cast is a small project, so keep changes focused.

## Setup

Follow "Build and run" in the [README](README.md). You need Xcode 27, XcodeGen, and rustup. Build output goes to `.cache` unless you set `SSD` to another directory you own. The default signing is ad-hoc, so you do not need an Apple Developer account for most work. Control Center and the Share extension need a real team; see Signing in the README.

## Before you open a pull request

```sh
make rust-check   # cargo fmt --check and clippy -D warnings
make test         # cargo test and swift test
```

Rust changes must pass both `make rust-check` and `cargo test --workspace --locked`. CI runs the Rust checks on macOS. It does not build the Xcode project, so run `make app` locally for anything that touches `App/` or `CastKit/`.

## Guidelines

- Protocol, networking and serving code belongs in `core/`. Code that needs an Apple framework belongs in Swift.
- Do not add dependencies without a reason in the pull request. Keep `Cargo.lock` committed and builds `--locked`. Check `core/deny.toml` still passes.
- Do not weaken the security model: the random media token, device IP allow list, certificate pinning and the sandbox. Changes there need a note on the threat they address and a test.
- Add or update tests with behavior changes. UI states have screenshot tests; do not hand-edit images under `docs/screenshots`.
- Never commit signing details. `App/Config/Signing.local.xcconfig` is git-ignored for that reason.
- Write plain commit messages that say what changed and why. Pull requests should state the problem, the fix, and how you tested it.

## Reporting bugs

Open an issue with your macOS version, the device model, and what the app showed. For security issues, follow [SECURITY.md](SECURITY.md) instead.

## License

By contributing you agree your work is licensed under the GNU General Public License v3.0, the same as the project.
