# Security policy

## Reporting a vulnerability

Please do not open a public issue for a security problem. Use GitHub's private reporting instead: on the repository page, go to Security > Advisories > Report a vulnerability.

Include what you found, the version or commit, steps to reproduce, and the impact you expect. If you can, say whether it needs a malicious device on the LAN, another local process, or a crafted file or URL.

I will acknowledge a report within about a week and aim to ship a fix or a mitigation within 90 days. This is a one-person project, so those are goals, not guarantees.

## Scope

In scope: the Rust core (device channel, pinning, media server, token handling), the Swift app and its extensions, and the shared App Group command path.

Out of scope: vulnerabilities in Cast receivers themselves, macOS, or third-party dependencies with no reachable path from Cast (report those upstream).

## Supported versions

Only the latest commit on the default branch and the most recent release get fixes.

## Security model

A summary is in the [README](README.md#security-model) and the full model is in section 9 of [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
