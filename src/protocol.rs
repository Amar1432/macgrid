use anyhow::{bail, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

pub const DEFAULT_PORT: u16 = 7420;
pub const SERVICE_TYPE: &str = "_macgrid._tcp.local.";
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeInfo {
    pub protocol_version: u32,
    pub id: String,
    pub hostname: String,
    pub os: String,
    pub arch: String,
    pub cpu_brand: String,
    pub cpu_cores: usize,
    pub total_ram_bytes: u64,
    pub battery_pct: Option<u8>,
    pub on_ac_power: Option<bool>,
    pub ffmpeg_version: Option<String>,
    pub has_videotoolbox: bool,
    pub hyperframes_version: Option<String>,
    pub hyperframes_available: bool,
    pub busy_jobs: usize,
    pub max_jobs: usize,
    pub accepting_jobs: bool,
    pub pause_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetCheckResponse {
    pub hash: String,
    pub exists: bool,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoProbe {
    pub duration_secs: f64,
    pub fps: f64,
    pub fps_num: u64,
    pub fps_den: u64,
    pub width: u32,
    pub height: u32,
    pub codec_name: String,
    pub pix_fmt: String,
    pub has_audio: bool,
    pub audio_codec: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChunkSpec {
    pub index: usize,
    pub total: usize,
    pub start_secs: f64,
    pub end_secs: f64,
    pub start_frame: u64,
    pub end_frame: u64,
    pub duration_secs: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VideoEncoder {
    Libx264,
    Libx265,
    H264Videotoolbox,
    HevcVideotoolbox,
}

impl VideoEncoder {
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            VideoEncoder::Libx264 => "libx264",
            VideoEncoder::Libx265 => "libx265",
            VideoEncoder::H264Videotoolbox => "h264_videotoolbox",
            VideoEncoder::HevcVideotoolbox => "hevc_videotoolbox",
        }
    }

    pub fn is_hardware(self) -> bool {
        matches!(
            self,
            VideoEncoder::H264Videotoolbox | VideoEncoder::HevcVideotoolbox
        )
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, ValueEnum, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AudioMergeMode {
    Filter,
    Copy,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FfmpegJobRequest {
    pub job_id: String,
    pub asset_hash: String,
    pub source_ext: String,
    pub chunk: ChunkSpec,
    pub encoder: VideoEncoder,
    pub crf: Option<u8>,
    pub bitrate: Option<String>,
    pub preset: Option<String>,
    pub scale: Option<String>,
    pub fps_override: Option<String>,
    pub pix_fmt: String,
    pub output_ext: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HyperframesJobRequest {
    pub job_id: String,
    pub asset_hash: String,
    pub chunk: ChunkSpec,
    pub composition: Option<String>,
    pub quality: String,
    pub fps: String,
    pub format: String,
    pub crf: Option<u8>,
    pub video_bitrate: Option<String>,
    pub keyframe_interval: Option<u32>,
    pub resolution: Option<String>,
    pub gpu_encode: bool,
    pub browser_gpu: Option<bool>,
    pub variables_json: Option<String>,
    pub hyperframes_workers: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

pub fn validate_sha256(hash: &str) -> Result<()> {
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("Invalid SHA-256 asset hash: {hash}");
    }
    Ok(())
}

pub fn validate_ext(ext: &str) -> Result<()> {
    if ext.is_empty()
        || ext.len() > 10
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        bail!("Invalid file extension: {ext}");
    }
    Ok(())
}

pub fn validate_safe_rel_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\0')
        || path.contains("..")
        || path.contains('\\')
    {
        bail!("Unsafe relative path rejected: {path}");
    }
    Ok(())
}

pub fn validate_bitrate(bitrate: &str) -> Result<()> {
    if bitrate.is_empty()
        || bitrate.len() > 16
        || !bitrate
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'k' | b'K' | b'm' | b'M' | b'g' | b'G' | b'.'))
    {
        bail!("Invalid bitrate value: {bitrate}");
    }
    Ok(())
}

pub fn validate_preset(preset: &str) -> Result<()> {
    const ALLOWED: &[&str] = &[
        "ultrafast",
        "superfast",
        "veryfast",
        "faster",
        "fast",
        "medium",
        "slow",
        "slower",
        "veryslow",
    ];
    if !ALLOWED.contains(&preset) {
        bail!("Invalid encoder preset: {preset}");
    }
    Ok(())
}

pub fn validate_scale(scale: &str) -> Result<()> {
    let parts: Vec<&str> = scale.split(':').collect();
    if parts.len() != 2 {
        bail!("Invalid scale format (expected W:H): {scale}");
    }
    for p in parts {
        let valid = p == "-2"
            || p == "-1"
            || (p.parse::<u32>().map(|v| (16..=16384).contains(&v)).unwrap_or(false));
        if !valid {
            bail!("Invalid scale dimension: {scale}");
        }
    }
    Ok(())
}

pub fn validate_fps(fps: &str) -> Result<()> {
    if fps.is_empty() || fps.len() > 24 {
        bail!("Invalid fps: {fps}");
    }
    if let Some((n, d)) = fps.split_once('/') {
        let num: f64 = n.parse()?;
        let den: f64 = d.parse()?;
        if !(num > 0.0 && den > 0.0) {
            bail!("Invalid rational fps: {fps}");
        }
        let val = num / den;
        if !(1.0..=240.0).contains(&val) {
            bail!("FPS out of range (1..=240): {val}");
        }
    } else {
        let val: f64 = fps.parse()?;
        if !(1.0..=240.0).contains(&val) {
            bail!("FPS out of range (1..=240): {val}");
        }
    }
    Ok(())
}

pub fn validate_pix_fmt(pix_fmt: &str) -> Result<()> {
    const ALLOWED: &[&str] = &["yuv420p", "yuv420p10le", "yuv422p", "yuv444p", "nv12", "p010le"];
    if !ALLOWED.contains(&pix_fmt) {
        bail!("Unsupported pix_fmt: {pix_fmt}");
    }
    Ok(())
}

pub fn validate_hf_quality(quality: &str) -> Result<()> {
    const ALLOWED: &[&str] = &["draft", "looks", "delivery", "standard", "high"];
    if !ALLOWED.contains(&quality) {
        bail!("Unsupported HyperFrames quality: {quality}");
    }
    Ok(())
}

pub fn validate_hf_format(format: &str) -> Result<()> {
    const ALLOWED: &[&str] = &["mp4", "mov", "webm"];
    if !ALLOWED.contains(&format) {
        bail!("Unsupported distributed HyperFrames format: {format} (use mp4, mov, or webm)");
    }
    Ok(())
}

pub fn validate_hf_resolution(res: &str) -> Result<()> {
    const ALLOWED: &[&str] = &[
        "landscape",
        "portrait",
        "landscape-4k",
        "portrait-4k",
        "square",
        "square-4k",
        "landscape-1440p",
        "portrait-1440p",
        "square-1440p",
        "1080p",
        "4k",
        "uhd",
        "1440p",
        "qhd",
        "1080p-square",
        "square-1080p",
        "4k-square",
        "1440p-portrait",
        "1440p-square",
    ];
    if !ALLOWED.contains(&res) {
        bail!("Unsupported HyperFrames resolution preset: {res}");
    }
    Ok(())
}

pub fn validate_hf_workers(val: &str) -> Result<()> {
    if val == "auto" {
        return Ok(());
    }
    let n: u32 = val.parse()?;
    if !(1..=64).contains(&n) {
        bail!("HyperFrames worker count out of range (1..=64): {n}");
    }
    Ok(())
}
