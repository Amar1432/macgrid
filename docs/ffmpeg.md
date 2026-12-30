# FFmpeg Distributed Encoding Guide

`macgrid render-ffmpeg` speeds up heavy video transcoding and scaling by splitting a source video into frame-aligned video-only chunks, encoding them in parallel across all connected Macs, and losslessly merging them with the untouched original audio track.

## Why It Produces Click-Free Audio & Exact Frame Counts

1. **Audio extracted once locally:** Before chunking, `macgrid` extracts the source audio stream untouched (`ffmpeg -vn -c:a copy`).
2. **Video-only chunks over Wi-Fi:** Workers encode with `-an`, reducing Wi-Fi transfer sizes and avoiding AAC priming clicks at chunk seams.
3. **Frame-accurate boundaries:** Chunk ranges snap to integer frame indices derived from `ffprobe`'s rational `r_frame_rate`, passing `-frames:v <count>`, `-video_track_timescale 90000`, and `-avoid_negative_ts make_zero`.
4. **Compatibility check before concat:** `macgrid` runs `ffprobe` on every returned chunk. If `codec_name`, dimensions, `pix_fmt`, and `r_frame_rate` match (the standard case), it performs an instant lossless `-c:v copy` concat and muxes the original audio (`-c:a copy` if container-compatible, otherwise AAC 192k). If chunks differ, it logs a warning and falls back to a safe re-encode concat.

## Choosing an Encoder

| Encoder | Hardware / Software | Best For | Key Flags |
| :--- | :--- | :--- | :--- |
| `h264-videotoolbox` *(default)* | Apple Silicon Media Engine | Fastest H.264 exports, lowest power/heat | `--bitrate 12M` |
| `hevc-videotoolbox` | Apple Silicon Media Engine | Smaller 4K/high-res files at high speed | `--bitrate 8M` |
| `libx264` | CPU software | Best compression-per-bit, CRF control | `--crf 18 --preset fast` |
| `libx265` | CPU software | Archival compression (very CPU-heavy; benefits most from 2+ Macs) | `--crf 22 --preset medium` |

> If a worker does not advertise VideoToolbox support (e.g., a future non-Mac node), `macgrid` skips it for hardware encoders automatically.

## Common Examples

### Hardware H.264 (default, fastest on Apple Silicon)

```bash
macgrid render-ffmpeg \
  --input raw.mov \
  --output delivery.mp4 \
  --encoder h264-videotoolbox \
  --bitrate 16M \
  --chunk-secs 10
```

### Software H.264 with CRF and 1080p downscale

```bash
macgrid render-ffmpeg \
  --input 4k-master.mp4 \
  --output 1080p.mp4 \
  --encoder libx264 \
  --crf 18 \
  --preset fast \
  --scale 1920:1080 \
  --chunk-secs 8
```

### Heavy H.265 / HEVC software re-encode

```bash
macgrid render-ffmpeg \
  --input source.mov \
  --output archive.mp4 \
  --encoder libx265 \
  --crf 21 \
  --preset medium \
  --chunk-secs 10
```

### Offload entire encode to the helper MacBook

```bash
macgrid render-ffmpeg \
  --input source.mp4 \
  --output out.mp4 \
  --no-local \
  --chunk-secs 10
```

### Direct worker IP (when mDNS is blocked)

```bash
macgrid render-ffmpeg \
  --input source.mp4 \
  --output out.mp4 \
  --workers http://192.168.1.42:7420,http://192.168.1.55:7420
```

## Tuning Chunk Size Over Wi-Fi

- **Short clips (< 15s):** Local VideoToolbox is often faster than uploading over Wi-Fi — unless the source is already cached from a previous pass.
- **Long clips (1 min+):** Use **`--chunk-secs 8` to `15`**. Smaller chunks improve dynamic load balancing between mismatched chips (e.g. M4 vs M1 Air); larger chunks reduce HTTP/startup overhead.
- **Multi-pass re-encodes:** Because source media is cached by SHA-256 on each worker, testing different `--crf`, `--bitrate`, or `--scale` settings re-uses the cached upload with **0 bytes transferred** on the upload phase.
