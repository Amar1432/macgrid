use crate::protocol::{validate_safe_rel_path, AudioMergeMode, ChunkSpec, VideoProbe};
use crate::system::ToolInvocation;
use anyhow::{bail, Context, Result};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use tar::{Archive, Builder, EntryType, Header};
use tokio::process::Command;
use walkdir::WalkDir;

const IGNORED_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "renders",
    ".hyperframes",
    "target",
    ".macgrid-work",
    ".next",
    "dist",
];

const IGNORED_FILES: &[&str] = &[".DS_Store", "Thumbs.db"];

pub async fn ffprobe_video(path: &Path) -> Result<VideoProbe> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_format",
            "-show_streams",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .await
        .context("Failed to execute ffprobe")?;

    if !out.status.success() {
        bail!(
            "ffprobe failed on {}: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    let val: serde_json::Value =
        serde_json::from_slice(&out.stdout).context("Failed to parse ffprobe JSON")?;

    let streams = val
        .get("streams")
        .and_then(|s| s.as_array())
        .context("ffprobe output missing streams array")?;

    let video = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(|t| t.as_str()) == Some("video"))
        .context("Input file has no video stream")?;

    let audio = streams
        .iter()
        .find(|s| s.get("codec_type").and_then(|t| t.as_str()) == Some("audio"));

    let duration_secs = val
        .get("format")
        .and_then(|f| f.get("duration"))
        .and_then(|d| d.as_str())
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| {
            video
                .get("duration")
                .and_then(|d| d.as_str())
                .and_then(|s| s.parse::<f64>().ok())
        })
        .context("Could not determine video duration")?;

    let r_fps = video
        .get("r_frame_rate")
        .and_then(|v| v.as_str())
        .unwrap_or("30/1");
    let (fps_num, fps_den) = parse_rational(r_fps).unwrap_or((30, 1));
    let fps = fps_num as f64 / fps_den as f64;

    let width = video
        .get("width")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    let height = video
        .get("height")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as u32;
    let codec_name = video
        .get("codec_name")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let pix_fmt = video
        .get("pix_fmt")
        .and_then(|v| v.as_str())
        .unwrap_or("yuv420p")
        .to_string();

    let (has_audio, audio_codec) = match audio {
        Some(a) => (
            true,
            a.get("codec_name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
        ),
        None => (false, None),
    };

    Ok(VideoProbe {
        duration_secs,
        fps,
        fps_num,
        fps_den,
        width,
        height,
        codec_name,
        pix_fmt,
        has_audio,
        audio_codec,
    })
}

#[derive(Debug, Clone)]
pub struct HyperframesMeta {
    pub duration_secs: f64,
    pub fps_str: String,
}

pub async fn probe_hyperframes_project(
    inv: &ToolInvocation,
    project_dir: &Path,
) -> Result<HyperframesMeta> {
    let mut cmd = Command::new(&inv.program);
    cmd.args(&inv.prefix_args)
        .args(["info", "--json"])
        .arg(project_dir);

    let out = cmd
        .output()
        .await
        .context("Failed to execute hyperframes info --json")?;

    if !out.status.success() {
        bail!(
            "hyperframes info failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    let stdout = String::from_utf8_lossy(&out.stdout);
    let json_slice = extract_json_object(&stdout)
        .context("Could not locate JSON object in hyperframes info output")?;
    let val: serde_json::Value =
        serde_json::from_str(json_slice).context("Failed to parse hyperframes info JSON")?;

    let duration_secs = find_number(&val, &["duration", "durationSecs", "durationSeconds"])
        .or_else(|| {
            val.get("root")
                .and_then(|r| find_number(r, &["duration", "data-duration"]))
        })
        .context("Could not find project duration in hyperframes info JSON (pass --duration to override)")?;

    let fps_str = find_string_or_number(&val, &["fps", "frameRate"])
        .or_else(|| {
            val.get("root")
                .and_then(|r| find_string_or_number(r, &["fps", "data-fps"]))
        })
        .unwrap_or_else(|| "30".to_string());

    Ok(HyperframesMeta {
        duration_secs,
        fps_str,
    })
}

pub fn parse_rational(raw: &str) -> Result<(u64, u64)> {
    let trimmed = raw.trim();
    if let Some((n, d)) = trimmed.split_once('/') {
        let num: u64 = n.trim().parse()?;
        let den: u64 = d.trim().parse()?;
        if num == 0 || den == 0 {
            bail!("Zero in rational value: {raw}");
        }
        Ok((num, den))
    } else {
        let val: f64 = trimmed.parse()?;
        if !(val > 0.0 && val.is_finite()) {
            bail!("Invalid fps number: {raw}");
        }
        if (val.round() - val).abs() < 1e-6 {
            Ok((val.round() as u64, 1))
        } else {
            Ok(((val * 1000.0).round() as u64, 1000))
        }
    }
}

pub fn plan_chunks(
    duration_secs: f64,
    fps_num: u64,
    fps_den: u64,
    target_chunk_secs: f64,
) -> Result<Vec<ChunkSpec>> {
    if !(duration_secs > 0.0 && duration_secs.is_finite()) {
        bail!("Invalid duration: {duration_secs}");
    }
    let chunk_secs = target_chunk_secs.max(1.0);
    let fps = fps_num as f64 / fps_den as f64;
    let total_frames = ((duration_secs * fps).round() as u64).max(1);
    let frames_per_chunk = ((chunk_secs * fps).round() as u64).max(1);

    let mut ranges: Vec<(u64, u64)> = Vec::new();
    let mut cur = 0u64;
    while cur < total_frames {
        let end = (cur + frames_per_chunk).min(total_frames);
        ranges.push((cur, end));
        cur = end;
    }

    // Avoid a tiny trailing tail chunk (< 25% of chunk size) by merging it into the previous one
    if ranges.len() >= 2 {
        let last = ranges[ranges.len() - 1];
        if (last.1 - last.0) * 4 < frames_per_chunk {
            let popped = ranges.pop().unwrap();
            if let Some(prev) = ranges.last_mut() {
                prev.1 = popped.1;
            }
        }
    }

    let total = ranges.len();
    let chunks = ranges
        .into_iter()
        .enumerate()
        .map(|(index, (start_frame, end_frame))| {
            let start_secs = (start_frame as f64 * fps_den as f64) / fps_num as f64;
            let raw_end_secs = (end_frame as f64 * fps_den as f64) / fps_num as f64;
            let end_secs = if index + 1 == total {
                duration_secs
            } else {
                raw_end_secs.min(duration_secs)
            };
            ChunkSpec {
                index,
                total,
                start_secs,
                end_secs,
                start_frame,
                end_frame,
                duration_secs: (end_secs - start_secs).max(0.001),
            }
        })
        .collect();

    Ok(chunks)
}

pub fn hash_file_sha256(path: &Path) -> Result<String> {
    let file = File::open(path).with_context(|| format!("Cannot open {}", path.display()))?;
    let mut reader = BufReader::with_capacity(1024 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Deterministically hashes and packs a HyperFrames project directory into a gzipped tarball.
/// Returns `(content_sha256, packed_tar_gz_path, file_count, archive_bytes)`.
pub fn pack_project_dir(
    project_dir: &Path,
    dest_dir: &Path,
) -> Result<(String, PathBuf, usize, u64)> {
    fs::create_dir_all(dest_dir)?;

    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    let walker = WalkDir::new(project_dir)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            if e.file_type().is_dir() && IGNORED_DIRS.contains(&name.as_ref()) {
                return false;
            }
            if e.file_type().is_file() && IGNORED_FILES.contains(&name.as_ref()) {
                return false;
            }
            true
        });

    for entry in walker {
        let entry = entry?;
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(project_dir)
            .context("strip_prefix failed")?;
        let rel_str = normalize_rel_path(rel)?;
        validate_safe_rel_path(&rel_str)?;
        files.insert(rel_str, entry.path().to_path_buf());
    }

    if files.is_empty() {
        bail!("No files found in project directory {}", project_dir.display());
    }

    // Compute deterministic content hash over all sorted (rel_path, size, bytes)
    let mut content_hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    for (rel, full) in &files {
        let meta = fs::metadata(full)?;
        content_hasher.update(rel.as_bytes());
        content_hasher.update(b"\0");
        content_hasher.update(meta.len().to_le_bytes());
        content_hasher.update(b"\0");
        let mut f = File::open(full)?;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            content_hasher.update(&buf[..n]);
        }
    }
    let content_hash = hex::encode(content_hasher.finalize());
    let archive_path = dest_dir.join(format!("{content_hash}.tar.gz"));

    if !archive_path.is_file() {
        let tmp_path = dest_dir.join(format!("{content_hash}.tar.gz.tmp"));
        let tar_file = File::create(&tmp_path)?;
        let enc = GzEncoder::new(tar_file, Compression::fast());
        let mut builder = Builder::new(enc);

        for (rel, full) in &files {
            let meta = fs::metadata(full)?;
            let mut header = Header::new_gnu();
            header.set_size(meta.len());
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_cksum();
            let mut f = File::open(full)?;
            builder.append_data(&mut header, rel, &mut f)?;
        }

        let enc = builder.into_inner()?;
        let mut tar_file = enc.finish()?;
        tar_file.flush()?;
        drop(tar_file);
        fs::rename(&tmp_path, &archive_path)?;
    }

    let archive_bytes = fs::metadata(&archive_path)?.len();
    Ok((content_hash, archive_path, files.len(), archive_bytes))
}

/// Safely unpacks a `.tar.gz` archive into `dest_dir`, blocking traversal and special files.
pub fn unpack_tar_gz_safe(archive_path: &Path, dest_dir: &Path) -> Result<()> {
    let parent = dest_dir.parent().context("dest_dir has no parent")?;
    fs::create_dir_all(parent)?;
    let tmp_dir = parent.join(format!(
        ".unpack-{}",
        uuid::Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&tmp_dir)?;

    let result = (|| -> Result<()> {
        let file = File::open(archive_path)?;
        let gz = GzDecoder::new(file);
        let mut archive = Archive::new(gz);

        for entry_res in archive.entries()? {
            let mut entry = entry_res?;
            let kind = entry.header().entry_type();
            if matches!(
                kind,
                EntryType::Symlink
                    | EntryType::Link
                    | EntryType::Block
                    | EntryType::Char
                    | EntryType::Fifo
            ) {
                bail!("Archive contains disallowed entry type: {kind:?}");
            }

            let entry_path = entry.path()?.into_owned();
            let rel_str = normalize_rel_path(&entry_path)?;
            if rel_str.is_empty() {
                continue;
            }
            validate_safe_rel_path(&rel_str)?;
            let target = tmp_dir.join(&rel_str);

            if kind.is_dir() {
                fs::create_dir_all(&target)?;
            } else if kind.is_file() {
                if let Some(p) = target.parent() {
                    fs::create_dir_all(p)?;
                }
                entry.unpack(&target)?;
            }
        }
        Ok(())
    })();

    if let Err(e) = result {
        let _ = fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    if dest_dir.exists() {
        let _ = fs::remove_dir_all(dest_dir);
    }
    fs::rename(&tmp_dir, dest_dir)?;
    Ok(())
}

pub async fn extract_audio_track(input_video: &Path, dest_mka: &Path) -> Result<()> {
    let out = Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-i"])
        .arg(input_video)
        .args(["-vn", "-c:a", "copy"])
        .arg(dest_mka)
        .output()
        .await
        .context("Failed to execute ffmpeg for audio extraction")?;

    if !out.status.success() {
        bail!(
            "Audio extraction failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

pub async fn concat_chunks_and_mux(
    chunk_paths: &[PathBuf],
    output_path: &Path,
    audio_mode: AudioMergeMode,
    external_audio: Option<&Path>,
    work_dir: &Path,
) -> Result<()> {
    if chunk_paths.is_empty() {
        bail!("No rendered chunks to concatenate");
    }

    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let mut probes = Vec::with_capacity(chunk_paths.len());
    for p in chunk_paths {
        probes.push(ffprobe_video(p).await?);
    }

    let first = &probes[0];
    let compatible = probes.iter().all(|p| {
        p.codec_name == first.codec_name
            && p.width == first.width
            && p.height == first.height
            && p.pix_fmt == first.pix_fmt
            && p.fps_num == first.fps_num
            && p.fps_den == first.fps_den
    });

    let all_have_audio = probes.iter().all(|p| p.has_audio);
    let out_ext = output_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp4")
        .to_ascii_lowercase();

    let list_path = work_dir.join("concat_list.txt");
    let mut list_content = String::new();
    for p in chunk_paths {
        let abs = fs::canonicalize(p).unwrap_or_else(|_| p.clone());
        let escaped = abs.to_string_lossy().replace('\'', "'\\''");
        list_content.push_str(&format!("file '{escaped}'\n"));
    }
    fs::write(&list_path, &list_content)?;

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-v", "error"]);

    if compatible {
        match (external_audio, audio_mode, all_have_audio) {
            (Some(audio_path), _, _) => {
                let copy_audio_ok = can_copy_audio_into(&out_ext, audio_path).await;
                cmd.args(["-f", "concat", "-safe", "0", "-i"])
                    .arg(&list_path)
                    .arg("-i")
                    .arg(audio_path)
                    .args(["-map", "0:v:0", "-map", "1:a:0", "-c:v", "copy"]);
                if copy_audio_ok {
                    cmd.args(["-c:a", "copy"]);
                } else {
                    cmd.args(["-c:a", "aac", "-b:a", "192k"]);
                }
                cmd.arg("-shortest");
            }
            (None, AudioMergeMode::None, _) | (None, _, false) => {
                cmd.args(["-f", "concat", "-safe", "0", "-i"])
                    .arg(&list_path)
                    .args(["-c:v", "copy", "-an"]);
            }
            (None, AudioMergeMode::Copy, true) => {
                cmd.args(["-f", "concat", "-safe", "0", "-i"])
                    .arg(&list_path)
                    .args(["-c", "copy"]);
            }
            (None, AudioMergeMode::Filter, true) => {
                // Keep video lossless (-c:v copy) while decoding/re-encoding audio through
                // concat filter so AAC priming padding never pops at chunk seams.
                cmd.args(["-f", "concat", "-safe", "0", "-i"])
                    .arg(&list_path);
                let mut filter = String::new();
                for (i, p) in chunk_paths.iter().enumerate() {
                    cmd.arg("-i").arg(p);
                    filter.push_str(&format!("[{}:a:0]", i + 1));
                }
                filter.push_str(&format!("concat=n={}:v=0:a=1[aout]", chunk_paths.len()));
                cmd.args([
                    "-filter_complex",
                    &filter,
                    "-map",
                    "0:v:0",
                    "-map",
                    "[aout]",
                    "-c:v",
                    "copy",
                    "-c:a",
                    "aac",
                    "-b:a",
                    "192k",
                ]);
            }
        }
    } else {
        tracing::warn!(
            "Chunk stream parameters differed across nodes; falling back to re-encode concat"
        );
        for p in chunk_paths {
            cmd.arg("-i").arg(p);
        }
        let mut filter = String::new();
        let include_audio = external_audio.is_none()
            && !matches!(audio_mode, AudioMergeMode::None)
            && all_have_audio;
        if let Some(audio_path) = external_audio {
            cmd.arg("-i").arg(audio_path);
        }
        for i in 0..chunk_paths.len() {
            if include_audio {
                filter.push_str(&format!("[{i}:v:0][{i}:a:0]"));
            } else {
                filter.push_str(&format!("[{i}:v:0]"));
            }
        }
        if include_audio {
            filter.push_str(&format!(
                "concat=n={}:v=1:a=1[vout][aout]",
                chunk_paths.len()
            ));
            cmd.args(["-filter_complex", &filter, "-map", "[vout]", "-map", "[aout]"]);
        } else if external_audio.is_some() {
            filter.push_str(&format!("concat=n={}:v=1:a=0[vout]", chunk_paths.len()));
            cmd.args([
                "-filter_complex",
                &filter,
                "-map",
                "[vout]",
                "-map",
                &format!("{}:a:0", chunk_paths.len()),
                "-shortest",
            ]);
        } else {
            filter.push_str(&format!("concat=n={}:v=1:a=0[vout]", chunk_paths.len()));
            cmd.args(["-filter_complex", &filter, "-map", "[vout]"]);
        }
        cmd.args(["-c:v", "libx264", "-crf", "16", "-pix_fmt", "yuv420p"]);
        if include_audio || external_audio.is_some() {
            cmd.args(["-c:a", "aac", "-b:a", "192k"]);
        }
    }

    if out_ext == "mp4" || out_ext == "mov" {
        cmd.args(["-movflags", "+faststart"]);
    }
    cmd.arg(output_path);

    let out = cmd
        .output()
        .await
        .context("Failed to execute ffmpeg concat/mux")?;
    if !out.status.success() {
        bail!(
            "ffmpeg concat failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    Ok(())
}

async fn can_copy_audio_into(out_ext: &str, audio_path: &Path) -> bool {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a:0",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(audio_path)
        .output()
        .await;
    let Ok(out) = out else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let codec = String::from_utf8_lossy(&out.stdout).trim().to_ascii_lowercase();
    match out_ext {
        "mp4" | "mov" => matches!(codec.as_str(), "aac" | "mp3" | "ac3" | "eac3" | "alac"),
        "mkv" => !codec.is_empty(),
        "webm" => matches!(codec.as_str(), "opus" | "vorbis"),
        _ => false,
    }
}

fn normalize_rel_path(path: &Path) -> Result<String> {
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
            Component::ParentDir => bail!("Parent directory component (..) disallowed in archive"),
            Component::RootDir | Component::Prefix(_) => {
                bail!("Absolute path component disallowed in archive")
            }
        }
    }
    Ok(parts.join("/"))
}

fn extract_json_object(s: &str) -> Option<&str> {
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    if end >= start {
        Some(&s[start..=end])
    } else {
        None
    }
}

fn find_number(val: &serde_json::Value, keys: &[&str]) -> Option<f64> {
    for k in keys {
        if let Some(v) = val.get(*k) {
            if let Some(n) = v.as_f64() {
                return Some(n);
            }
            if let Some(s) = v.as_str() {
                if let Ok(n) = s.parse::<f64>() {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn find_string_or_number(val: &serde_json::Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(v) = val.get(*k) {
            if let Some(s) = v.as_str() {
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            } else if let Some(n) = v.as_f64() {
                return Some(n.to_string());
            }
        }
    }
    None
}
