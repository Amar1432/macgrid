#!/usr/bin/env bash
set -euo pipefail

LABEL="com.amar1432.macgrid.worker"
PLIST_PATH="$HOME/Library/LaunchAgents/${LABEL}.plist"
UID_NUM="$(id -u)"

if [[ -f "$PLIST_PATH" ]]; then
  echo "==> Stopping and removing LaunchAgent $LABEL..."
  launchctl bootout "gui/$UID_NUM/$LABEL" >/dev/null 2>&1 || true
  rm -f "$PLIST_PATH"
  echo "==> LaunchAgent removed."
else
  echo "No LaunchAgent found at $PLIST_PATH."
fi

if [[ "${1:-}" == "--purge" ]]; then
  echo "==> Removing ~/.local/bin/macgrid and ~/.config/macgrid..."
  rm -f "$HOME/.local/bin/macgrid"
  rm -rf "$HOME/.config/macgrid"
  echo "==> Purged."
else
  echo "Note: Binary (~/.local/bin/macgrid) and token (~/.config/macgrid/token) kept."
  echo "Re-run with --purge to remove them too."
fi
