# CLI Reference

Complete reference for `macgrid` subcommands, flags, defaults, environment variables, and setup scripts.

## Global Environment Variables

| Variable | Description |
| :--- | :--- |
| `MACGRID_TOKEN` | Shared Bearer auth token used by workers and coordinator commands |
| `MACGRID_HYPERFRAMES_CMD` | Explicit HyperFrames CLI command (e.g. `"node /path/to/plugin-cli.mjs"`) |
| `RUST_LOG` | Log verbosity (`error`, `warn`, `info`, `debug`; default: `info`) |

---

## `macgrid worker`

Starts the authenticated worker daemon and advertises `_macgrid._tcp.local.` via mDNS.

```bash
macgrid worker [OPTIONS]
```

| Flag | Default | Env | Description |
| :--- | :--- | :--- | :--- |
| `--bind <IP>` | `0.0.0.0` | — | Local interface address to bind |
| `--port <PORT>` | `7420` | — | HTTP listen port |
| `--token <SECRET>` | auto-generated | `MACGRID_TOKEN` | Shared Bearer token (printed on startup if generated) |
| `--max-jobs <N>` | `1` | — | Max concurrent chunk jobs accepted by this worker |
| `--pause-on-battery <PCT>` | disabled | — | Refuse new jobs when unplugged and battery is below `<PCT>%` |
| `--cache-dir <PATH>` | `~/Library/Caches/macgrid` | — | Directory for content-addressed media & project caches |
| `--no-mdns` | `false` | — | Disable mDNS/Bonjour advertisement |
| `--hyperframes-cmd <CMD>` | auto-detect | `MACGRID_HYPERFRAMES_CMD` | Override HyperFrames CLI invocation |

---

## `macgrid discover`

Scans the local Wi-Fi/LAN for `_macgrid._tcp.local.` workers.

```bash
macgrid discover [OPTIONS]
```

| Flag | Default | Env | Description |
| :--- | :--- | :--- | :--- |
| `--timeout <SECS>` | `3` | — | mDNS browse window in seconds |
| `--token <SECRET>` | none | `MACGRID_TOKEN` | When set, also queries `/v1/info` for RAM, battery, VideoToolbox, HyperFrames version, and busy slots |

---

## `macgrid status`

Prints local hardware and toolchain capabilities (chip, cores, RAM, battery/AC state, FFmpeg + VideoToolbox, detected HyperFrames CLI & version, cache path).

```bash
macgrid status [--hyperframes-cmd <CMD>]
```

---

## `macgrid render-ffmpeg`

Distributes an FFmpeg video encode across local and remote Wi-Fi workers using frame-aligned video-only chunks and lossless audio remuxing.

```bash
macgrid render-ffmpeg --input <FILE> --output <FILE> [OPTIONS]
```

| Flag | Default | Env | Description |
| :--- | :--- | :--- | :--- |
| `-i, --input <FILE>` | **required** | — | Source video file |
| `-o, --output <FILE>` | **required** | — | Final merged output video path |
| `-w, --workers <URLS>` | auto-discover | — | Explicit worker URLs (comma-separated or repeated, e.g. `http://192.168.1.42:7420`) |
| `--token <SECRET>` | none | `MACGRID_TOKEN` | Bearer token for authenticating with workers |
| `--discover-timeout <SECS>` | `3` | — | mDNS discovery timeout when `--workers` is omitted |
| `--no-discover` | `false` | — | Skip mDNS auto-discovery |
| `--no-local` | `false` | — | Render exclusively on remote worker(s) |
| `--local-workers <N>` | `1` | — | Concurrent local execution slots on the coordinator |
| `--chunk-secs <SECS>` | `10.0` | — | Target chunk length in seconds (snapped to frame boundaries) |
| `--encoder <ENCODER>` | `h264-videotoolbox` | — | `libx264`, `libx265`, `h264-videotoolbox`, or `hevc-videotoolbox` |
| `--crf <0-51>` | encoder default (`18`) | — | CRF target for `libx264` / `libx265` |
| `--bitrate <RATE>` | `12M` (VideoToolbox) | — | Video bitrate target (e.g. `8M`, `5000k`) |
| `--preset <PRESET>` | none | — | `ultrafast`, `superfast`, `veryfast`, `faster`, `fast`, `medium`, `slow`, `slower`, `veryslow` (`libx264`/`libx265`) |
| `--scale <W:H>` | none | — | Optional scale filter (e.g. `1920:1080` or `1280:-2`) |
| `--fps <FPS>` | source fps | — | Optional output FPS override (integer or rational like `30000/1001`) |
| `--pix-fmt <FMT>` | `yuv420p` | — | `yuv420p`, `yuv420p10le`, `yuv422p`, `yuv444p`, `nv12`, `p010le` |
| `--keep-work-dir` | `false` | — | Retain intermediate chunk files and concat list for debugging |

---

## `macgrid render-hyperframes`

Distributes a HyperFrames composition export across local and remote Wi-Fi workers via `hyperframes render --start <t> --end <t>`.

```bash
macgrid render-hyperframes [PROJECT] --output <FILE> [OPTIONS]
```

| Flag | Default | Env | Description |
| :--- | :--- | :--- | :--- |
| `[PROJECT]` | `.` | — | HyperFrames project directory containing `index.html` |
| `-o, --output <FILE>` | **required** | — | Final merged output video path |
| `-c, --composition <FILE>` | `index.html` | — | Sub-composition relative path (e.g. `compositions/intro.html`) |
| `-w, --workers <URLS>` | auto-discover | — | Explicit worker URLs (comma-separated or repeated) |
| `--token <SECRET>` | none | `MACGRID_TOKEN` | Bearer token for authenticating with workers |
| `--discover-timeout <SECS>` | `3` | — | mDNS discovery timeout when `--workers` is omitted |
| `--no-discover` | `false` | — | Skip mDNS auto-discovery |
| `--no-local` | `false` | — | Render exclusively on remote worker(s) |
| `--local-workers <N>` | `1` | — | Concurrent local execution slots on the coordinator |
| `--chunk-secs <SECS>` | `8.0` | — | Target chunk length in seconds (snapped to frame boundaries) |
| `--duration <SECS>` | probed | — | Override duration (skips local `hyperframes info --json` probe) |
| `--fps <FPS>` | probed / `30` | — | Override output FPS |
| `-q, --quality <QUALITY>` | `looks` | — | `draft`, `looks`, `delivery`, `standard`, or `high` |
| `--format <FMT>` | `mp4` | — | `mp4`, `mov`, or `webm` |
| `--crf <0-51>` | none | — | Passed to HyperFrames `--crf` |
| `--video-bitrate <RATE>` | none | — | Passed to HyperFrames `--video-bitrate` |
| `--keyframe-interval <SECS>` | none | — | Passed to HyperFrames `--keyframe-interval` |
| `--resolution <PRESET>` | none | — | HyperFrames resolution preset (`landscape`, `portrait`, `4k`, `1440p`, etc.) |
| `--gpu` | `false` | — | Pass `--gpu` to HyperFrames (VideoToolbox hardware encoding) |
| `--browser-gpu <BOOL>` | auto | — | Pass `--browser-gpu` (`true`) or `--no-browser-gpu` (`false`) |
| `--variables <JSON>` | none | — | JSON object passed to HyperFrames `--variables` |
| `--hf-workers <N\|auto>` | auto | — | Value passed to HyperFrames `--workers` inside each chunk |
| `--audio-mode <MODE>` | `filter` | — | `filter` (lossless video + pop-free audio concat), `copy`, or `none` |
| `--audio-file <FILE>` | none | — | External master audio file to mux instead of chunk audio |
| `--hyperframes-cmd <CMD>` | auto-detect | `MACGRID_HYPERFRAMES_CMD` | Override HyperFrames CLI invocation |
| `--keep-work-dir` | `false` | — | Retain intermediate chunk files and concat list for debugging |

---

## Setup Scripts

### `scripts/setup-worker.sh`

| Flag | Default | Env | Description |
| :--- | :--- | :--- | :--- |
| `--with-hyperframes` | off | — | Also ensure Node.js + HyperFrames headless Chrome |
| `--primary-only` | off | — | Install `~/.local/bin/macgrid` without starting a worker daemon |
| `--no-service` | off | — | Build & install binary without registering a LaunchAgent |
| `--token <SECRET>` | auto / reused | `MACGRID_TOKEN` | Shared auth token stored in `~/.config/macgrid/token` |
| `--port <PORT>` | `7420` | `MACGRID_PORT` | Worker HTTP listen port |
| `--pause-on-battery <PCT>` | `25` | `MACGRID_PAUSE_ON_BATTERY` | Battery % pause threshold when unplugged |
| `--max-jobs <N>` | `1` | `MACGRID_MAX_JOBS` | Max concurrent worker jobs |
| `--hyperframes-cmd <CMD>` | auto-detect | `MACGRID_HYPERFRAMES_CMD` | Persist a custom HyperFrames CLI invocation |

### `scripts/uninstall-worker.sh`

| Flag | Description |
| :--- | :--- |
| *(none)* | Stops and removes the LaunchAgent; keeps binary and token |
| `--purge` | Also deletes `~/.local/bin/macgrid` and `~/.config/macgrid` |
