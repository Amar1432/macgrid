# Getting Started

This guide walks through setting up a **helper MacBook** (worker node) and a **primary MacBook** (coordinator) on the same Wi-Fi network.

## Requirements

| Component | Primary Mac | Helper Mac |
| :--- | :--- | :--- |
| macOS (Apple Silicon recommended) | Required | Required |
| Same Wi-Fi / LAN (or Thunderbolt bridge) | Required | Required |
| `ffmpeg` & `ffprobe` | Required | Required |
| Rust (`cargo`) | Auto-installed | Auto-installed |
| Node.js 22+ & HyperFrames CLI | For HyperFrames renders | For HyperFrames renders |

## Step 1: Set Up the Helper MacBook

Choose the one-line setup command that matches your workload:

### Option A: FFmpeg + HyperFrames (recommended)

```bash
git clone https://github.com/Amar1432/macgrid.git && cd macgrid && ./scripts/setup-worker.sh --with-hyperframes
```

### Option B: FFmpeg only

```bash
git clone https://github.com/Amar1432/macgrid.git && cd macgrid && ./scripts/setup-worker.sh
```

### What `setup-worker.sh` does

1. Checks for `ffmpeg` and `ffprobe` and installs `ffmpeg` via Homebrew if missing.
2. With `--with-hyperframes`, checks for `node` (installs via Homebrew if missing) and runs `hyperframes browser ensure` (or `npx -y hyperframes browser ensure`).
3. Checks for `cargo` and installs Rust (`stable`, minimal profile) via `rustup` if missing.
4. Compiles `cargo build --release` and copies the binary to `~/.local/bin/macgrid` (no `sudo` required).
5. Adds `~/.local/bin` to `~/.zshrc` if it is not already on your `PATH`.
6. Generates a persistent shared auth token in `~/.config/macgrid/token` (`chmod 600`) or reuses the existing one.
7. Creates a private launcher script (`~/.config/macgrid/run-worker.sh`, `chmod 700`) so the token is not exposed in the LaunchAgent plist arguments.
8. Registers and starts `~/Library/LaunchAgents/com.amar1432.macgrid.worker.plist` so the worker runs automatically at login, advertises `_macgrid._tcp.local.` over mDNS, and pauses jobs below 25% battery when unplugged.
9. Prints your LAN URL, auth token, log paths, and the exact verification command for the primary Mac.

### Useful setup flags

```bash
# Custom token and battery pause threshold
./scripts/setup-worker.sh --with-hyperframes --token "my-shared-secret" --pause-on-battery 30

# Allow 2 concurrent jobs on a high-RAM Mac Studio / Max
./scripts/setup-worker.sh --max-jobs 2

# Explicit HyperFrames CLI command override
./scripts/setup-worker.sh --with-hyperframes --hyperframes-cmd "node /path/to/plugin-cli.mjs"

# Build & install only, without creating a background LaunchAgent
./scripts/setup-worker.sh --no-service
```

> **Firewall prompt:** On first launch, macOS may ask whether `macgrid` can accept incoming network connections. Click **Allow**.

## Step 2: Set Up the Primary MacBook

Install the CLI only (no background worker service):

```bash
git clone https://github.com/Amar1432/macgrid.git && cd macgrid && ./scripts/setup-worker.sh --primary-only
```

Open a new terminal (or run `source ~/.zshrc`), then check your local machine:

```bash
macgrid status
```

Save the token printed by the helper MacBook in your shell profile (or export it per session):

```bash
export MACGRID_TOKEN="<token-printed-on-helper-mac>"
```

## Step 3: Verify Discovery

```bash
macgrid discover
```

Expected output:

```text
Scanning Wi-Fi/LAN for _macgrid._tcp.local. (3s)...
- Helper-MacBook-Pro.local  [http://192.168.1.42:7420]  cpu=Apple M2 Pro  cores=12
    ram=16.0GB  battery=100%  ac=true  vt=true  hf=true (0.10.82)  busy=0/1
```

If you omit `MACGRID_TOKEN`, `macgrid discover` still lists discovered hosts and CPU info, but skips querying the authenticated `/v1/info` hardware/tool specs.

## Adding More Helper MacBooks

Run the same setup command on additional MacBooks using the **same `--token`**:

```bash
git clone https://github.com/Amar1432/macgrid.git && cd macgrid && ./scripts/setup-worker.sh --with-hyperframes --token "<same-token>"
```

`macgrid` discovers all matching workers automatically and distributes chunks dynamically across every connected Mac.

## Managing the Worker Service

### View logs

```bash
tail -f ~/Library/Logs/macgrid-worker.log
tail -f ~/Library/Logs/macgrid-worker.err.log
```

### Restart the worker

```bash
launchctl kickstart -k "gui/$(id -u)/com.amar1432.macgrid.worker"
```

### Update after pulling new code

```bash
cd macgrid && git pull && ./scripts/setup-worker.sh --with-hyperframes
```

Re-running `setup-worker.sh` reuses your existing token in `~/.config/macgrid/token`, rebuilds the binary, and cleanly reloads the LaunchAgent.

### Uninstall

Stop and remove the LaunchAgent (keeps binary and token):

```bash
./scripts/uninstall-worker.sh
```

Remove the LaunchAgent, `~/.local/bin/macgrid`, and `~/.config/macgrid`:

```bash
./scripts/uninstall-worker.sh --purge
```
