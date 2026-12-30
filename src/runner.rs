use crate::protocol::{
    validate_bitrate, validate_ext, validate_fps, validate_hf_format, validate_hf_quality,
    validate_hf_resolution, validate_hf_workers, validate_pix_fmt, validate_preset,
    validate_safe_rel_path, validate_scale, validate_sha256, FfmpegJobRequest,
    HyperframesJobRequest,
};
use crate::system::ToolInvocation;
use anyhow::{bail, Context, Result};
use std::path::Path;
use tokio::process::Command;

pub async fn run_ffmpeg_chunk(
    req: &FfmpegJobRequest,
    source_path: &Path,
    out_path: &Path,
) -> Result<()> {
    validate_sha256(&req.asset_hash)?;
    validate_ext(&req.source_ext)?;
    validate_ext(&req.output_ext)?;
    validate_pix_fmt(&req.pix_fmt)?;
    if let Some(ref b) = req.bitrate {
        validate_bitrate(b)?;
    }
    if let Some(ref p) = req.preset {
        validate_preset(p)?;
    }
    if let Some(ref s) = req.scale {
        validate_scale(s)?;
    }
    if let Some(ref fps) = req.fps_override {
        validate_fps(fps)?;
    }

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-v", "error", "-nostdin"])
        .arg("-ss")
        .arg(format!("{:.6}", req.chunk.start_secs))
        .arg("-i")
        .arg(source_path)
        .arg("-t")
        .arg(format!("{:.6}", req.chunk.duration_secs));

    if req.fps_override.is_none() && req.chunk.end_frame > req.chunk.start_frame {
        let frames = req.chunk.end_frame - req.chunk.start_frame;
        cmd.arg("-frames:v").arg(frames.to_string());
    }

    cmd.args(["-an", "-map", "0:v:0", "-c:v", req.encoder.ffmpeg_name()]);

    if req.encoder.is_hardware() {
        let bitrate = req.bitrate.as_deref().unwrap_or("12M");
        cmd.args(["-b:v", bitrate, "-allow_sw", "1"]);
    } else {
        if let Some(ref bitrate) = req.bitrate {
            cmd.args(["-b:v", bitrate]);
        } else {
            let crf = req.crf.unwrap_or(18);
            cmd.args(["-crf", &crf.to_string()]);
        }
        if let Some(ref preset) = req.preset {
            cmd.args(["-preset", preset]);
        }
    }

    if let Some(ref scale) = req.scale {
        cmd.args(["-vf", &format!("scale={scale}")]);
    }
    if let Some(ref fps) = req.fps_override {
        cmd.args(["-r", fps]);
    }

    cmd.args([
        "-pix_fmt",
        &req.pix_fmt,
        "-video_track_timescale",
        "90000",
        "-avoid_negative_ts",
        "make_zero",
    ])
    .arg(out_path);

    let out = cmd
        .output()
        .await
        .context("Failed to execute ffmpeg worker process")?;
    if !out.status.success() {
        bail!(
            "ffmpeg chunk {} failed: {}",
            req.chunk.index,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

pub async fn run_hyperframes_chunk(
    hf_inv: &ToolInvocation,
    req: &HyperframesJobRequest,
    project_dir: &Path,
    out_path: &Path,
) -> Result<()> {
    validate_sha256(&req.asset_hash)?;
    validate_hf_quality(&req.quality)?;
    validate_hf_format(&req.format)?;
    validate_fps(&req.fps)?;
    if let Some(ref comp) = req.composition {
        validate_safe_rel_path(comp)?;
    }
    if let Some(ref b) = req.video_bitrate {
        validate_bitrate(b)?;
    }
    if let Some(ref res) = req.resolution {
        validate_hf_resolution(res)?;
    }
    if let Some(ref w) = req.hyperframes_workers {
        validate_hf_workers(w)?;
    }
    if let Some(ref vars) = req.variables_json {
        serde_json::from_str::<serde_json::Value>(vars)
            .context("Invalid --variables JSON payload")?;
    }

    let mut cmd = Command::new(&hf_inv.program);
    cmd.args(&hf_inv.prefix_args)
        .arg("render")
        .arg(project_dir)
        .arg("-o")
        .arg(out_path)
        .arg("--start")
        .arg(format!("{:.6}", req.chunk.start_secs))
        .arg("--end")
        .arg(format!("{:.6}", req.chunk.end_secs))
        .arg("--fps")
        .arg(&req.fps)
        .arg("--quality")
        .arg(&req.quality)
        .arg("--format")
        .arg(&req.format)
        .arg("--quiet")
        .arg("--wait");

    if let Some(ref comp) = req.composition {
        cmd.arg("-c").arg(comp);
    }
    if let Some(crf) = req.crf {
        cmd.arg("--crf").arg(crf.to_string());
    }
    if let Some(ref bitrate) = req.video_bitrate {
        cmd.arg("--video-bitrate").arg(bitrate);
    }
    if let Some(gop) = req.keyframe_interval {
        cmd.arg("--keyframe-interval").arg(gop.to_string());
    }
    if let Some(ref res) = req.resolution {
        cmd.arg("--resolution").arg(res);
    }
    if req.gpu_encode {
        cmd.arg("--gpu");
    }
    if let Some(bgpu) = req.browser_gpu {
        if bgpu {
            cmd.arg("--browser-gpu");
        } else {
            cmd.arg("--no-browser-gpu");
        }
    }
    if let Some(ref vars) = req.variables_json {
        cmd.arg("--variables").arg(vars);
    }
    if let Some(ref w) = req.hyperframes_workers {
        cmd.arg("--workers").arg(w);
    }

    let out = cmd
        .output()
        .await
        .context("Failed to execute hyperframes render process")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        bail!(
            "hyperframes chunk {} failed:\n{}\n{}",
            req.chunk.index,
            stderr.trim(),
            stdout.trim()
        );
    }
    Ok(())
}
