<div align="center">

# macgrid

**Turn a spare MacBook into a Wi-Fi render node for HyperFrames and FFmpeg.**

Zero-config mDNS discovery · Content-addressed caching · Dynamic work-stealing · Built in Rust

[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
[![Platform: macOS](https://img.shields.io/badge/Platform-macOS%20(Apple%20Silicon)-black.svg)](#requirements)
[![Language: Rust](https://img.shields.io/badge/Built%20with-Rust-orange.svg)](#requirements)

</div>

---

## Overview

`macgrid` is a lightweight distributed rendering engine for macOS written in Rust. When you run a heavy **FFmpeg** encode or **HyperFrames** composition export on your primary Mac, `macgrid` automatically discovers helper MacBooks on the same Wi-Fi network, syncs assets once (cached by SHA-256), splits the timeline into frame-aligned chunks, renders them in parallel across every machine, and merges the result back into a single seamless video.

### Highlights

- **One-line worker setup** — Clone and run a single script to install dependencies, build `macgrid`, configure auth, and launch a background `launchd` service that stays discoverable on login.
- **Zero-config discovery** — Uses mDNS/Bonjour (`_macgrid._tcp.local.`) with automatic IPv4 LAN preference and per-node deduplication.
- **Apple Silicon first** — Uses hardware Media Engines (`h264_videotoolbox` / `hevc_videotoolbox`) as well as software `libx264` / `libx265`, and automatically pauses jobs when a helper MacBook drops below a configurable battery threshold.
- **HyperFrames native** — Splits compositions with `--start`/`--end`, verifies CLI version parity, caches compressed project bundles by content hash, and eliminates AAC priming pops on merge.
- **Content-addressed caching** — Re-rendering an unchanged video or project transfers **0 bytes** to workers that already have it cached.
- **Wi-Fi resilient** — If a helper MacBook sleeps, disconnects, or drops off Wi-Fi, unfinished chunks are re-queued and completed locally so your export still finishes.

---

## Quick Start

### 1. Helper MacBook (Render Node)

Run this one-line command on your **second MacBook** (same Wi-Fi):

**FFmpeg + HyperFrames ready (recommended):**

```bash
git clone https://github.com/Amar1432/macgrid.git && cd macgrid && ./scripts/setup-worker.sh --with-hyperframes
```

**FFmpeg only (skips Node.js and headless Chrome setup):**

```bash
git clone https://github.com/Amar1432/macgrid.git && cd macgrid && ./scripts/setup-worker.sh
```

The script installs missing dependencies (`ffmpeg`, Rust, and optionally Node.js + HyperFrames' headless Chrome), builds the release binary into `~/.local/bin/macgrid`, generates a private token in `~/.config/macgrid/token`, starts a background macOS `LaunchAgent` (pausing below 25% battery), and prints the exact token and discovery command for your primary Mac.

> When macOS prompts to allow incoming network connections for `macgrid`, click **Allow**.

### 2. Primary MacBook (Coordinator)

Install the CLI (without starting a background worker daemon):

```bash
git clone https://github.com/Amar1432/macgrid.git && cd macgrid && ./scripts/setup-worker.sh --primary-only
```

Set the token printed by the helper MacBook and verify discovery:

```bash
export MACGRID_TOKEN="<token-from-helper-mac>"
macgrid discover
```

### 3. Run Your First Distributed Render

**FFmpeg (Apple Silicon VideoToolbox):**

```bash
macgrid render-ffmpeg \
  --input input.mp4 \
  --output output.mp4 \
  --encoder h264-videotoolbox \
  --bitrate 12M \
  --chunk-secs 10
```

**HyperFrames composition:**

```bash
macgrid render-hyperframes ./my-video \
  --output out.mp4 \
  --quality looks \
  --chunk-secs 8 \
  --gpu
```

> **Using HyperFrames Desktop?** Edit and preview in the Desktop app as usual — it saves normal project folders (`index.html`, `hyperframes.json`, assets). Pass that folder to `macgrid render-hyperframes` to export across both MacBooks.

---

## Documentation

| Guide | What it covers |
| :--- | :--- |
| [Getting Started](docs/getting-started.md) | Requirements, helper & primary setup, `--with-hyperframes`, LaunchAgent management, uninstall |
| [CLI Reference](docs/cli-reference.md) | Every subcommand, flag, default value, and environment variable |
| [HyperFrames Guide](docs/hyperframes.md) | Desktop app vs CLI workflow, chunking, audio merge modes, version parity, `~/.cache` fix |
| [FFmpeg Guide](docs/ffmpeg.md) | Hardware VideoToolbox vs `libx264`/`libx265`, scaling, audio extraction, chunk sizing |
| [Architecture & Security](docs/architecture.md) | System flow, HTTP/mDNS protocol, caching, work-stealing, retries, security model |
| [Troubleshooting](docs/troubleshooting.md) | Discovery issues, firewall, Wi-Fi vs Thunderbolt, HyperFrames cache errors, logs |

---

## Requirements

- **OS:** macOS (Apple Silicon recommended; Intel Macs work too)
- **Tools:** `ffmpeg` & `ffprobe` (Homebrew `ffmpeg` includes VideoToolbox on macOS)
- **Toolchain:** Rust stable (auto-installed by `scripts/setup-worker.sh` if missing)
- **For HyperFrames renders:** Node.js 22+, HyperFrames CLI, and headless Chrome (`hyperframes browser ensure`)

## What It Works With (and Doesn't)

`macgrid` accelerates workloads that split cleanly into independent frame/time chunks (**HyperFrames**, **FFmpeg**). It does not pool raw RAM/CPU at the OS level across Wi-Fi for arbitrary GUI editors (like Final Cut Pro or Premiere Pro).

## Project Status

`v0.1.0` — Functional CLI and macOS worker daemon with mDNS discovery, content-addressed caching, distributed FFmpeg & HyperFrames chunk rendering, and seamless merge. Planned improvements include TLS/mTLS pairing, interactive live progress bars, and an optional SwiftUI menu-bar wrapper.

## License

MIT — see [LICENSE](LICENSE).
