# Troubleshooting

## Worker not discovered by `macgrid discover`

1. **Confirm both Macs are on the same Wi-Fi network** (guest Wi-Fi networks often enable client isolation, which blocks mDNS and peer-to-peer traffic).
2. **Confirm the LaunchAgent is running** on the helper MacBook:
   ```bash
   launchctl print "gui/$(id -u)/com.amar1432.macgrid.worker" | head -n 20
   tail -n 50 ~/Library/Logs/macgrid-worker.err.log
   ```
3. **Check macOS Firewall:** Allow `macgrid` under *System Settings → Network → Firewall → Options*.
4. **Bypass mDNS:** Some routers drop multicast packets. Grab the helper Mac's IP (`ipconfig getifaddr en0`) and pass it explicitly:
   ```bash
   macgrid render-ffmpeg --input in.mp4 --output out.mp4 --workers http://192.168.1.42:7420
   ```
5. **Increase browse window:**
   ```bash
   macgrid discover --timeout 6
   ```

## `HTTP 401 Unauthorized`

The `MACGRID_TOKEN` on your primary Mac does not match the worker's token. On the helper Mac, view the active token with:

```bash
cat ~/.config/macgrid/token
```

Then export the exact value on your primary Mac:

```bash
export MACGRID_TOKEN="<token>"
```

## HyperFrames fails with "Chrome not found" or `~/.cache` permission error

If you see:

```text
/Users/<name>/.cache can be changed by another user account, so HyperFrames will not install or run code from it.
```

Tighten permissions on `~/.cache` on the affected Mac:

```bash
chmod go-w ~/.cache
```

Then ensure headless Chrome is installed:

```bash
npx hyperframes browser ensure
```

(Alternatively, set `HYPERFRAMES_CACHE_DIR` to a private directory.)

## HyperFrames CLI not detected on worker

Run `macgrid status` on the helper Mac. If `hyperframes:` prints `MISSING`:

1. Ensure Node.js 22+ is installed (`node -v`).
2. Either install HyperFrames globally on `PATH` or pass its exact invocation when setting up the worker:
   ```bash
   ./scripts/setup-worker.sh --with-hyperframes --hyperframes-cmd "node /path/to/plugin-cli.mjs"
   ```

## HyperFrames version mismatch warning

```text
[warn] HyperFrames version mismatch on Helper-Mac.local: local='0.10.82' vs remote='0.10.79'
```

Different versions can produce subtle layout/font/codec differences at chunk boundaries. Update both Macs to the same HyperFrames CLI version before final delivery renders.

## Worker skips jobs with "paused: on battery"

By default, `setup-worker.sh` pauses the worker if it is unplugged and below **25% battery**. Plug the helper MacBook into power, or re-run setup with a lower threshold:

```bash
./scripts/setup-worker.sh --pause-on-battery 10
```

## Slow throughput over Wi-Fi

- Prefer **5 GHz / 6 GHz (Wi-Fi 6/6E/7)** over 2.4 GHz.
- Keep chunks compressed (`mp4` H.264/HEVC) rather than huge uncompressed sequences.
- Use `--chunk-secs 8` to `12` so startup and transfer overhead stay small compared to render time.
- **Instant upgrade:** Connect both MacBooks with a **Thunderbolt 3/4/5 cable**. macOS automatically creates a high-speed IP-over-Thunderbolt bridge (20–80 Gbps) with zero `macgrid` code changes.

## Worker stays awake / sleeps mid-render

On macOS, closing the lid or letting the helper Mac sleep drops Wi-Fi. While running a long render on a helper MacBook, either keep the lid open on power or run `caffeinate -dimsu` in a terminal on the helper Mac.

## Debugging chunk artifacts

Keep intermediate chunks and FFmpeg's `concat_list.txt` for inspection:

```bash
macgrid render-ffmpeg --input in.mp4 --output out.mp4 --keep-work-dir
# or
macgrid render-hyperframes ./my-video --output out.mp4 --keep-work-dir
```

`macgrid` stores job artifacts under `~/Library/Caches/macgrid/jobs/<job-id>/`.
