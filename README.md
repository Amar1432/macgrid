# macgrid

Distributed **HyperFrames** and **FFmpeg** video rendering across MacBooks over Wi-Fi/LAN, written in Rust.

```text
Primary Mac (Coordinator)                  Helper MacBook (Worker)
─────────────────────────                  ───────────────────────
1. Auto-discover via mDNS/Bonjour    <-->  macgrid worker (LaunchAgent)
2. Auth with shared Bearer token           Advertises _macgrid._tcp.local.
3. Content-addressed cache check     <-->  Caches source media / project by SHA-256
4. Dynamic work-stealing chunks:
     ├── chunk 1, 3, 5... (local)
     └── chunk 2, 4, 6... (Wi-Fi)    --->  FFmpeg (VideoToolbox/x264) or HyperFrames CLI
                                     <---  Encoded segment (.mp4/.mov/.webm)
5. Fallback locally if worker drops
6. Lossless video concat + clean audio mux
```

## One-line setup (helper MacBook)

Clone the repo and run the single setup script on your **second MacBook** (same Wi-Fi):

```bash
git clone https://github.com/Amar1432/macgrid.git && cd macgrid && ./scripts/setup-worker.sh
```

What `./scripts/setup-worker.sh` does automatically:
1. Installs **FFmpeg** via Homebrew (if missing)
2. Installs **Rust** via `rustup` (if missing)
3. Builds `macgrid` in release mode and installs it to `~/.local/bin/macgrid`
4. Generates a private shared auth token in `~/.config/macgrid/token` (`chmod 600`)
5. Registers and starts a macOS **LaunchAgent** so the worker runs in the background, restarts on login, pauses below **25% battery**, and is **immediately discoverable** on your primary Mac via mDNS/Bonjour
6. Prints your exact `export MACGRID_TOKEN=...` + `macgrid discover` command for the primary Mac

Optional flags for `setup-worker.sh`:

```bash
# Also ensure Node.js + HyperFrames headless Chrome are ready
./scripts/setup-worker.sh --with-hyperframes

# Set your own shared token and custom battery threshold
./scripts/setup-worker.sh --token my-shared-secret --pause-on-battery 30

# Install CLI only on your primary Mac (no background worker daemon)
git clone https://github.com/Amar1432/macgrid.git && cd macgrid && ./scripts/setup-worker.sh --primary-only

# Build & install without LaunchAgent (run worker in foreground manually)
./scripts/setup-worker.sh --no-service
```

> **macOS Firewall prompt:** If macOS asks whether `macgrid` can accept incoming network connections, click **Allow**.

> **Private repo tip:** To also support a single curl command when public:
> `curl -fsSL https://raw.githubusercontent.com/Amar1432/macgrid/main/scripts/setup-worker.sh` (or stick to the `git clone && ./scripts/setup-worker.sh` one-liner above, which always works for both public and private repos).

---

## Usage on your primary Mac

### 1. Set the token & discover workers

```bash
export MACGRID_TOKEN="<token-printed-on-helper-mac>"
macgrid discover
```

Example output:

```text
Scanning Wi-Fi/LAN for _macgrid._tcp.local. (3s)...
- Helper-MacBook-Pro.local  [http://192.168.1.42:7420]  cpu=Apple M2 Pro  cores=12
    ram=16.0GB  battery=100%  ac=true  vt=true  hf=true (0.10.82)  busy=0/1
```

Check your own machine anytime:

```bash
macgrid status
```

### 2. Distribute FFmpeg video encoding

```bash
# Auto-discovers Wi-Fi workers, uses Apple Silicon VideoToolbox
macgrid render-ffmpeg \
  --input input.mp4 \
  --output output.mp4 \
  --encoder h264-videotoolbox \
  --bitrate 12M \
  --chunk-secs 10
```

Software encoding (`libx264` / `libx265`) with scaling:

```bash
macgrid render-ffmpeg \
  --input input.mp4 \
  --output output.mp4 \
  --encoder libx264 \
  --crf 18 \
  --preset fast \
  --scale 1920:1080 \
  --chunk-secs 8
```

If your Wi-Fi router isolates multicast (mDNS), pass the worker IP directly:

```bash
macgrid render-ffmpeg \
  --input input.mp4 \
  --output output.mp4 \
  --workers http://192.168.1.42:7420
```

### 3. Distribute HyperFrames rendering

> **Desktop app vs CLI:** `macgrid` uses the **HyperFrames CLI** (`hyperframes render --start X --end Y`). You can still edit and preview your project in the **HyperFrames Desktop app** — just point `macgrid render-hyperframes` at the project folder to export faster across both MacBooks.

```bash
macgrid render-hyperframes ./my-video \
  --output out.mp4 \
  --quality looks \
  --chunk-secs 8 \
  --gpu
```

Common flags:
- `-c compositions/intro.html` — render a specific sub-composition
- `--resolution 4k` — supersample via Chrome DPR
- `--audio-file master.wav` — mux a clean master audio track
- `--audio-mode filter|copy|none` — default `filter` (lossless video copy + pop-free audio concat)
- `--variables '{"title":"Demo"}'` — override composition variables
- `--hf-workers 4` — Chromium worker count inside each chunk
- `--no-local` — offload 100% of rendering to remote worker MacBook(s)
- `--hyperframes-cmd "node /path/to/plugin-cli.mjs"` — custom CLI override (auto-detected if on `PATH` or installed in `~/.gemini/antigravity-cli/skills/` / `~/.agents/skills/`)

---

## Managing the worker service

```bash
# Check worker logs
tail -f ~/Library/Logs/macgrid-worker.log
tail -f ~/Library/Logs/macgrid-worker.err.log

# Stop & remove the background LaunchAgent
./scripts/uninstall-worker.sh

# Stop, remove LaunchAgent, binary, and token
./scripts/uninstall-worker.sh --purge
```

---

## Performance & Wi-Fi tips

- **Chunk size (`--chunk-secs`)**: `6s–12s` works best over Wi-Fi. Dynamic work-stealing naturally gives more chunks to the faster Mac (e.g., M4 vs M1 Air).
- **Content-addressed cache**: Source videos and HyperFrames project bundles are hashed by SHA-256. Repeated renders reuse cached copies on the worker with **0 bytes re-uploaded**.
- **Zero audio seam clicks**: FFmpeg mode extracts original audio once locally and sends video-only chunks; HyperFrames mode keeps video lossless (`-c:v copy`) and concatenates audio cleanly via FFmpeg's `concat` filter.
- **HyperFrames parity**: Keep the same **HyperFrames version, Chromium, and fonts** on both Macs so chunk boundaries match seamlessly (`macgrid` warns if CLI versions differ).
- **Thunderbolt bridge**: Connecting both Macs with a Thunderbolt cable automatically upgrades throughput from Wi-Fi to 20–80 Gbps with no code changes.

## Troubleshooting

- **HyperFrames says `~/.cache` permissions are unsafe**: If `ls -ld ~/.cache` shows group/other write permissions (e.g. `drwxrwxrwx`), run `chmod go-w ~/.cache` or pass a private `HYPERFRAMES_CACHE_DIR`.
- **Worker not found by `macgrid discover`**: Make sure both Macs are on the same Wi-Fi (not a guest network with client isolation), check `~/Library/Logs/macgrid-worker.err.log`, or pass `--workers http://<ip>:7420` directly.
- **Security**: Always use trusted private Wi-Fi/LAN. Every protected endpoint validates the Bearer token in constant time and executes only strict, allowlisted `ffmpeg`/`hyperframes` arguments (no shell execution). v1 uses plain HTTP over LAN — add TLS/mTLS pairing before running on untrusted networks.

## License

MIT — see [LICENSE](LICENSE).
