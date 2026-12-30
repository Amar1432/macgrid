#!/usr/bin/env bash
set -euo pipefail

# One-command setup for a macgrid helper MacBook (or primary Mac with --primary-only).
# Installs dependencies (ffmpeg, Rust, optional Node/HyperFrames), builds macgrid,
# installs ~/.local/bin/macgrid, and starts the mDNS-discoverable LaunchAgent service.

PORT="${MACGRID_PORT:-7420}"
PAUSE_ON_BATTERY="${MACGRID_PAUSE_ON_BATTERY:-25}"
MAX_JOBS="${MACGRID_MAX_JOBS:-1}"
TOKEN="${MACGRID_TOKEN:-}"
WITH_HYPERFRAMES=0
NO_SERVICE=0
PRIMARY_ONLY=0
HYPERFRAMES_CMD="${MACGRID_HYPERFRAMES_CMD:-}"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --token)
      TOKEN="$2"; shift 2 ;;
    --port)
      PORT="$2"; shift 2 ;;
    --pause-on-battery)
      PAUSE_ON_BATTERY="$2"; shift 2 ;;
    --max-jobs)
      MAX_JOBS="$2"; shift 2 ;;
    --hyperframes-cmd)
      HYPERFRAMES_CMD="$2"; shift 2 ;;
    --with-hyperframes)
      WITH_HYPERFRAMES=1; shift ;;
    --no-service)
      NO_SERVICE=1; shift ;;
    --primary-only)
      PRIMARY_ONLY=1; NO_SERVICE=1; shift ;;
    -h|--help)
      cat <<'EOF'
Usage: ./scripts/setup-worker.sh [options]

Options:
  --token <secret>          Shared auth token (generated automatically if omitted)
  --port <port>             Worker HTTP port (default: 7420)
  --pause-on-battery <pct>  Pause jobs when unplugged below this % (default: 25)
  --max-jobs <n>            Max concurrent jobs on this Mac (default: 1)
  --with-hyperframes        Also ensure Node.js + HyperFrames headless browser
  --hyperframes-cmd <cmd>   Explicit HyperFrames CLI command override
  --no-service              Build & install binary without registering LaunchAgent
  --primary-only            Install macgrid CLI only (no worker daemon)
EOF
      exit 0 ;;
    *)
      echo "Unknown option: $1" >&2
      exit 1 ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
INSTALL_DIR="$HOME/.local/bin"
CONFIG_DIR="$HOME/.config/macgrid"
LOG_DIR="$HOME/Library/Logs"
PLIST_PATH="$HOME/Library/LaunchAgents/com.amar1432.macgrid.worker.plist"
LABEL="com.amar1432.macgrid.worker"

echo "==> Setting up macgrid from $REPO_DIR"

# 1. Check OS
OS="$(uname -s)"
if [[ "$OS" != "Darwin" ]]; then
  echo "Note: Running on $OS (LaunchAgent service setup is macOS-only)."
  NO_SERVICE=1
fi

# 2. Check / install ffmpeg (and node if --with-hyperframes)
if ! command -v ffmpeg >/dev/null 2>&1 || ! command -v ffprobe >/dev/null 2>&1; then
  if command -v brew >/dev/null 2>&1; then
    echo "==> Installing ffmpeg via Homebrew..."
    brew install ffmpeg
  else
    echo "ERROR: ffmpeg/ffprobe not found and Homebrew is not installed." >&2
    echo "Install Homebrew (https://brew.sh) or install ffmpeg manually, then re-run." >&2
    exit 1
  fi
fi

if [[ "$WITH_HYPERFRAMES" -eq 1 ]]; then
  if ! command -v node >/dev/null 2>&1; then
    if command -v brew >/dev/null 2>&1; then
      echo "==> Installing Node.js via Homebrew..."
      brew install node
    else
      echo "ERROR: --with-hyperframes requires Node.js 22+. Install it and re-run." >&2
      exit 1
    fi
  fi
fi

# 3. Check / install Rust toolchain
if [[ -f "$HOME/.cargo/env" ]]; then
  # shellcheck source=/dev/null
  source "$HOME/.cargo/env"
fi

if ! command -v cargo >/dev/null 2>&1; then
  echo "==> Installing Rust toolchain via rustup (minimal profile)..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable --profile minimal
  # shellcheck source=/dev/null
  source "$HOME/.cargo/env"
fi

# 4. Build & install binary
echo "==> Building macgrid (release)..."
(cd "$REPO_DIR" && cargo build --release)

mkdir -p "$INSTALL_DIR"
cp "$REPO_DIR/target/release/macgrid" "$INSTALL_DIR/macgrid"
chmod 755 "$INSTALL_DIR/macgrid"

# Ensure ~/.local/bin is in PATH for future zsh sessions
if [[ ":$PATH:" != *":$INSTALL_DIR:"* ]]; then
  ZSHRC="$HOME/.zshrc"
  if [[ ! -f "$ZSHRC" ]] || ! grep -q 'HOME/.local/bin' "$ZSHRC"; then
    {
      echo ''
      echo '# Added by macgrid setup'
      echo 'export PATH="$HOME/.local/bin:$PATH"'
    } >> "$ZSHRC"
    echo "==> Added $INSTALL_DIR to $ZSHRC (run 'source ~/.zshrc' in open shells)."
  fi
fi

# 5. Optional HyperFrames CLI & browser setup
if [[ "$WITH_HYPERFRAMES" -eq 1 ]]; then
  echo "==> Ensuring HyperFrames CLI & headless Chrome are available..."
  if [[ -d "$HOME/.cache" && "$OS" == "Darwin" ]]; then
    CACHE_PERMS="$(stat -f '%Lp' "$HOME/.cache" 2>/dev/null || echo '')"
    if [[ -n "$CACHE_PERMS" && "$CACHE_PERMS" != *0 && "$CACHE_PERMS" != *4 && "$CACHE_PERMS" != *5 && "$CACHE_PERMS" != *1 ]]; then
      echo "Note: ~/.cache has permissions $CACHE_PERMS. HyperFrames requires ~/.cache to be non-group/other-writable."
      echo "      Run 'chmod go-w ~/.cache' if HyperFrames refuses to launch Chrome."
    fi
  fi
  if ! command -v hyperframes >/dev/null 2>&1; then
    if command -v bun >/dev/null 2>&1; then
      echo "==> Installing hyperframes CLI globally via bun..."
      bun add -g hyperframes || echo "Warning: 'bun add -g hyperframes' failed."
    elif command -v npm >/dev/null 2>&1; then
      echo "==> Installing hyperframes CLI globally via npm..."
      npm install -g hyperframes || echo "Warning: 'npm install -g hyperframes' failed."
    fi
  fi
  if command -v hyperframes >/dev/null 2>&1; then
    hyperframes browser ensure || echo "Warning: 'hyperframes browser ensure' failed — check output above."
  else
    npx -y hyperframes browser ensure || echo "Warning: 'npx hyperframes browser ensure' failed — check output above."
    if [[ -z "$HYPERFRAMES_CMD" ]]; then
      HYPERFRAMES_CMD="npx -y hyperframes"
    fi
  fi
fi

echo "==> Local node status:"
"$INSTALL_DIR/macgrid" status

if [[ "$PRIMARY_ONLY" -eq 1 ]]; then
  echo ""
  echo "Done! macgrid is installed at $INSTALL_DIR/macgrid"
  echo "To discover your worker MacBook on the same Wi-Fi:"
  echo "  export MACGRID_TOKEN=<token-from-worker>"
  echo "  macgrid discover"
  exit 0
fi

# 6. Token setup (persisted privately in ~/.config/macgrid/token)
mkdir -p "$CONFIG_DIR"
chmod 700 "$CONFIG_DIR"
TOKEN_FILE="$CONFIG_DIR/token"

if [[ -n "$TOKEN" ]]; then
  printf '%s' "$TOKEN" > "$TOKEN_FILE"
elif [[ -s "$TOKEN_FILE" ]]; then
  TOKEN="$(cat "$TOKEN_FILE")"
else
  if command -v openssl >/dev/null 2>&1; then
    TOKEN="$(openssl rand -hex 16)"
  else
    TOKEN="$(LC_ALL=C tr -dc 'a-f0-9' </dev/urandom | head -c 32)"
  fi
  printf '%s' "$TOKEN" > "$TOKEN_FILE"
fi
chmod 600 "$TOKEN_FILE"

if [[ "$NO_SERVICE" -eq 1 ]]; then
  echo ""
  echo "Done! macgrid is installed at $INSTALL_DIR/macgrid"
  echo "Start the worker manually with:"
  echo "  MACGRID_TOKEN=\"$TOKEN\" macgrid worker --port $PORT --pause-on-battery $PAUSE_ON_BATTERY --max-jobs $MAX_JOBS"
  exit 0
fi

# 7. Wrapper script keeps secret token out of LaunchAgent plist args
RUN_SCRIPT="$CONFIG_DIR/run-worker.sh"
cat > "$RUN_SCRIPT" <<EOF
#!/usr/bin/env bash
set -euo pipefail
export PATH="$INSTALL_DIR:$HOME/.bun/bin:/opt/homebrew/bin:/usr/local/bin:\$PATH"
export MACGRID_TOKEN="\$(cat "$TOKEN_FILE")"
EOF

if [[ -n "$HYPERFRAMES_CMD" ]]; then
  printf 'export MACGRID_HYPERFRAMES_CMD=%q\n' "$HYPERFRAMES_CMD" >> "$RUN_SCRIPT"
fi

cat >> "$RUN_SCRIPT" <<EOF
exec "$INSTALL_DIR/macgrid" worker --port $PORT --pause-on-battery $PAUSE_ON_BATTERY --max-jobs $MAX_JOBS
EOF
chmod 700 "$RUN_SCRIPT"

# 8. Install & start LaunchAgent so worker stays running and discoverable on login
mkdir -p "$(dirname "$PLIST_PATH")" "$LOG_DIR"
cat > "$PLIST_PATH" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>$LABEL</string>
  <key>ProgramArguments</key>
  <array>
    <string>$RUN_SCRIPT</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ProcessType</key>
  <string>Background</string>
  <key>StandardOutPath</key>
  <string>$LOG_DIR/macgrid-worker.log</string>
  <key>StandardErrorPath</key>
  <string>$LOG_DIR/macgrid-worker.err.log</string>
</dict>
</plist>
EOF

UID_NUM="$(id -u)"
launchctl bootout "gui/$UID_NUM/$LABEL" >/dev/null 2>&1 || true
launchctl bootstrap "gui/$UID_NUM" "$PLIST_PATH"

sleep 1.5
LAN_IP="$(ipconfig getifaddr en0 2>/dev/null || ipconfig getifaddr en1 2>/dev/null || echo 'your-worker-ip')"

echo ""
echo "================================================================"
echo "  macgrid worker is RUNNING and discoverable on your Wi-Fi!"
echo "================================================================"
echo "  Hostname:   $(hostname)"
echo "  LAN URL:    http://${LAN_IP}:${PORT}"
echo "  mDNS:       _macgrid._tcp.local."
echo "  Auth Token: $TOKEN"
echo "  Logs:       $LOG_DIR/macgrid-worker.log"
echo "              $LOG_DIR/macgrid-worker.err.log"
echo ""
echo "On your PRIMARY Mac, run:"
echo "  export MACGRID_TOKEN=\"$TOKEN\""
echo "  macgrid discover"
echo ""
echo "To stop/remove this worker service later:"
echo "  $REPO_DIR/scripts/uninstall-worker.sh"
echo "================================================================"
