# HyperFrames Distributed Rendering Guide

`macgrid` accelerates **HyperFrames** exports by splitting the composition timeline into frame-aligned slices and rendering them in parallel across your MacBooks using the **HyperFrames CLI** (`--start` / `--end`).

## Desktop App vs CLI

- `macgrid` invokes the **HyperFrames CLI**, not the Desktop GUI app (GUI apps do not expose headless chunked rendering).
- **You can keep authoring in the HyperFrames Desktop app:** projects created there are standard directories (`index.html`, `hyperframes.json`, assets). Edit and preview normally in Desktop, save your work, then run `macgrid render-hyperframes` against that folder to perform the distributed export.

## Setting Up a Helper Mac for HyperFrames

Use `--with-hyperframes` when running the setup script on your second MacBook:

```bash
git clone https://github.com/Amar1432/macgrid.git && cd macgrid && ./scripts/setup-worker.sh --with-hyperframes
```

This ensures **FFmpeg**, **Rust**, **Node.js**, and **HyperFrames' headless Chrome** (`hyperframes browser ensure`) are installed before starting the worker LaunchAgent.

### How `macgrid` discovers the HyperFrames CLI

On both coordinator and worker, `macgrid` checks in order:

1. `--hyperframes-cmd` flag / `MACGRID_HYPERFRAMES_CMD` environment variable
2. `hyperframes` executable on `PATH`
3. `node ~/.gemini/antigravity-cli/skills/hyperframes/scripts/plugin-cli.mjs` (or `~/.agents/skills/hyperframes/scripts/plugin-cli.mjs`)

To confirm detection on any machine, run:

```bash
macgrid status
```

If HyperFrames lives elsewhere, override it explicitly:

```bash
MACGRID_HYPERFRAMES_CMD="node /custom/path/to/plugin-cli.mjs" macgrid worker
```

## Common HyperFrames Commands

### Standard distributed export (auto-discovery + VideoToolbox)

```bash
macgrid render-hyperframes ./my-video \
  --output out.mp4 \
  --quality looks \
  --chunk-secs 8 \
  --gpu
```

### High-quality 4K final delivery

```bash
macgrid render-hyperframes ./my-video \
  --output final-4k.mp4 \
  --quality delivery \
  --resolution 4k \
  --chunk-secs 10 \
  --gpu
```

### Render a single sub-composition

```bash
macgrid render-hyperframes ./my-video \
  -c compositions/intro.html \
  --output intro.mp4 \
  --chunk-secs 5
```

### Parametrized variables render

```bash
macgrid render-hyperframes ./my-video \
  --output q4-report.mp4 \
  --variables '{"title":"Q4 Report","theme":"dark"}' \
  --chunk-secs 8
```

### Mux a clean external master audio track

If you have a separate voiceover/mixdown WAV or M4A:

```bash
macgrid render-hyperframes ./my-video \
  --output final.mp4 \
  --audio-file ./master-mix.wav \
  --chunk-secs 8 \
  --gpu
```

### Offload 100% of rendering to the helper MacBook

Keep your primary Mac completely free for editing or browsing:

```bash
macgrid render-hyperframes ./my-video \
  --output out.mp4 \
  --no-local \
  --chunk-secs 10 \
  --gpu
```

### Override duration when rendering from a machine without HyperFrames locally

```bash
macgrid render-hyperframes ./my-video \
  --output out.mp4 \
  --no-local \
  --duration 60 \
  --fps 30
```

## Audio Merge Modes (`--audio-mode`)

| Mode | Behavior | When to use |
| :--- | :--- | :--- |
| `filter` *(default)* | Video stays lossless (`-c:v copy`); chunk audio is decoded and concatenated through FFmpeg's `concat` filter before re-encoding AAC 192k | Best default — eliminates AAC priming clicks/drift at chunk boundaries |
| `copy` | Stream-copies both video and audio via FFmpeg concat demuxer | Fastest; use only if you've verified seamless audio on your project |
| `none` | Video-only output (`-an`) | Silent animations or overlays you will mix later |

Passing `--audio-file <path>` overrides `--audio-mode` and muxes that single continuous audio track directly.

## Project Bundling & Caching

When sending a project to remote workers over Wi-Fi:

- `macgrid` hashes all project files deterministically (sorted relative path + size + bytes) into a single SHA-256 content hash.
- These folders/files are ignored automatically: `.git`, `node_modules`, `renders`, `.hyperframes`, `target`, `.macgrid-work`, `.next`, `dist`, `.DS_Store`.
- Workers are checked via `GET /v1/assets/project/:hash` before upload — if you re-render without changing project files, **0 bytes are re-uploaded**.
- Compressed `.tar.gz` bundles are extracted safely into `<cache-dir>/projects/<hash>/` (rejecting path traversal, symlinks, hardlinks, and device nodes).

## Keeping Chunk Boundaries Identical

To prevent subtle visual differences where Mac A's chunk meets Mac B's chunk:

- **Match HyperFrames CLI versions** on both MacBooks (`macgrid` warns automatically on version mismatch).
- **Match fonts** installed on both Macs (or bundle webfonts inside the project directory).
- **Keep `--browser-gpu` consistent** across machines if a composition uses WebGL/shaders that behave differently under software GL vs hardware GPU.
- **Avoid tiny chunks (`< 4s`)**: Chrome startup adds overhead per chunk. **`6s–12s`** is typically the sweet spot for multi-minute films.

## Fixing `~/.cache` Permission Refusals

HyperFrames refuses to launch or install Chrome if `~/.cache` is writable by group or others (e.g. `drwxrwxrwx`). If you see this error from a worker or local render:

```text
/Users/<name>/.cache can be changed by another user account, so HyperFrames will not install or run code from it.
```

Fix it on the affected Mac:

```bash
chmod go-w ~/.cache
```

Alternatively, pass a private directory via `HYPERFRAMES_CACHE_DIR`.
