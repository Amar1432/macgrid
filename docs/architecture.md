# Architecture & Security

`macgrid` is implemented as a single Rust binary supporting both **coordinator** and **worker** roles.

## System Flow

```text
┌─────────────────────────────────────┐         ┌─────────────────────────────────────┐
│        Primary Mac (Coordinator)    │         │       Helper MacBook (Worker)       │
│                                     │         │                                     │
│  1. mDNS browse _macgrid._tcp.local │◄──UDP──►│  Advertises chip, cores, vt, hf     │
│  2. GET /v1/info (Bearer token)     │◄──HTTP─►│  Returns RAM, battery, versions     │
│  3. GET /v1/assets/.../<sha256>     │◄──HTTP─►│  Cache hit? Skip upload (0 bytes)   │
│  4. PUT /v1/assets/.../<sha256>     │──HTTP──►│  Stream to disk + verify SHA-256    │
│  5. Dynamic work-stealing queue:    │         │                                     │
│     • local slot(s)                 │         │  Executes structured ffmpeg /       │
│     • remote slot(s) POST /v1/jobs/ │──HTTP──►│  hyperframes render subprocess      │
│                                     │◄──HTTP──│  Streams encoded chunk back + cleans│
│  6. ffprobe compat check + merge    │         │                                     │
└─────────────────────────────────────┘         └─────────────────────────────────────┘
```

## Key Design Decisions

### Single-binary, streaming I/O
- Built on `tokio`, `axum`, and `reqwest` (with pure-Rust `rustls`, no OpenSSL dependency).
- Request bodies and chunk downloads stream straight to/from disk in 256 KB chunks with Axum's default 2 MB body limit disabled — multi-GB source videos do not blow up RAM.
- TCP `NODELAY` is enabled on coordinator HTTP connections.

### mDNS discovery with IPv4 preference
- Uses pure-Rust `mdns-sd` (`_macgrid._tcp.local.`) with zero C Bonjour SDK dependencies.
- Multi-interface hosts emit multiple `ServiceResolved` events (including link-local `fe80::` IPv6 addresses). `macgrid` deduplicates discovered workers by node ID and prefers non-loopback, non-link-local IPv4 addresses.

### Content-addressed caching
- **FFmpeg media:** Stream-hashed in 1 MB chunks with SHA-256 and stored at `<cache-dir>/media/<sha256>.<ext>`. Workers verify the SHA-256 digest during upload and reject mismatches.
- **HyperFrames projects:** Files are walked in sorted order (ignoring `.git`, `node_modules`, `renders`, `.hyperframes`, `target`, `.macgrid-work`, `.next`, `dist`, `.DS_Store`), hashed deterministically (`rel_path + size + bytes`), compressed as `.tar.gz`, and safely unpacked into `<cache-dir>/projects/<sha256>/`.

### Dynamic work-stealing & fault tolerance
- Rather than a rigid 50/50 split, all local and remote slots pull chunks from a shared queue as soon as they finish their previous chunk. Faster Apple Silicon chips naturally process more chunks.
- If a remote chunk fails (Wi-Fi blip, sleep, HTTP 503 battery pause), it is re-queued immediately. After 2 consecutive failures on a worker, that node is marked offline for the remainder of the job so local/other workers finish cleanly.
- If a worker drops mid-render, the trailing partial file is ignored (downloads write to `.part` and rename atomically on completion).

### macOS power awareness
- Workers query `pmset -g batt` on every `/v1/info` and job admission check.
- When `--pause-on-battery <pct>` is set and the MacBook is unplugged below that threshold, new jobs receive `HTTP 503` with a descriptive `pause_reason` so the coordinator skips or re-queues them cleanly.

## HTTP API Reference

All endpoints except `/ping` require `Authorization: Bearer <token>`.

| Method | Path | Purpose |
| :--- | :--- | :--- |
| `GET` | `/ping` | Unauthenticated liveness check (`ok`, `service`, `protocol_version`) |
| `GET` | `/v1/info` | Node specs, battery/AC state, FFmpeg/VideoToolbox, HyperFrames version, busy slots |
| `GET` | `/v1/assets/media/:hash` | Check whether source media SHA-256 exists in worker cache |
| `PUT` | `/v1/assets/media/:hash?ext=<ext>` | Stream source media upload and verify SHA-256 |
| `GET` | `/v1/assets/project/:hash` | Check whether project bundle SHA-256 exists in worker cache |
| `PUT` | `/v1/assets/project/:hash` | Stream `.tar.gz` project bundle and unpack safely |
| `POST` | `/v1/jobs/ffmpeg` | Execute one validated FFmpeg chunk and stream encoded video back |
| `POST` | `/v1/jobs/hyperframes` | Execute one validated HyperFrames chunk and stream encoded video back |

## Security Model

- **Authentication:** Every protected endpoint validates the Bearer token using **constant-time comparison** (`subtle::ConstantTimeEq`).
- **No arbitrary command execution:** Workers never invoke a shell (`sh -c`). All subprocess arguments are built via `tokio::process::Command` arrays after strict allowlist validation:
  - SHA-256 hashes (64 hex chars), file extensions (alphanumeric, ≤10 chars)
  - Relative composition paths (rejecting leading `/`, `\`, `..`, NUL)
  - Allowlisted encoders, presets, pixel formats, bitrates, scales, FPS, HyperFrames qualities/formats/resolutions/worker counts, JSON-validated `--variables`
- **Safe archive extraction:** `unpack_tar_gz_safe` rejects absolute paths, `..`, symlinks, hardlinks, FIFOs, and block/char device entries, and unpacks atomically via a temporary sibling directory.
- **Secret handling in LaunchAgent:** `setup-worker.sh` stores the token in `~/.config/macgrid/token` (`chmod 600`) and reads it at runtime via `~/.config/macgrid/run-worker.sh` (`chmod 700`) so it is not written into the plist.
- **Transport limitation (v1):** Traffic uses plain HTTP over LAN. Only run `macgrid` on **trusted private Wi-Fi/LAN or a Thunderbolt bridge** (or tunnel via Tailscale/WireGuard). TLS/mTLS pairing is recommended before using untrusted networks.
