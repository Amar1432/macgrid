mod coordinator;
mod discovery;
mod media;
mod protocol;
mod runner;
mod system;
mod worker;

use anyhow::Result;
use clap::{Parser, Subcommand};
use coordinator::{
    build_http_client, fetch_worker_info, run_ffmpeg_distributed, run_hyperframes_distributed,
    FfmpegRenderOptions, HyperframesRenderOptions,
};
use discovery::discover_workers;
use protocol::{AudioMergeMode, VideoEncoder, DEFAULT_PORT};
use rand::RngCore;
use std::path::PathBuf;
use std::time::Duration;
use system::{default_cache_dir, StaticHostCaps};
use worker::{run_worker_server, WorkerConfig};

#[derive(Parser)]
#[command(
    name = "macgrid",
    version,
    about = "Distributed HyperFrames & FFmpeg video rendering across Macs over Wi-Fi/LAN"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the worker daemon on a helper MacBook (advertises via mDNS over Wi-Fi)
    Worker {
        #[arg(long, default_value = "0.0.0.0")]
        bind: String,

        #[arg(long, default_value_t = DEFAULT_PORT)]
        port: u16,

        /// Shared auth token (auto-generated and printed if omitted)
        #[arg(long, env = "MACGRID_TOKEN")]
        token: Option<String>,

        /// Max concurrent render jobs on this worker
        #[arg(long, default_value_t = 1)]
        max_jobs: usize,

        /// Pause accepting new jobs if running on battery below this %
        #[arg(long)]
        pause_on_battery: Option<u8>,

        /// Cache directory for content-addressed media & project bundles
        #[arg(long)]
        cache_dir: Option<PathBuf>,

        /// Disable mDNS/Bonjour advertisement
        #[arg(long)]
        no_mdns: bool,

        /// Explicit HyperFrames CLI invocation (e.g. "node /path/to/plugin-cli.mjs")
        #[arg(long, env = "MACGRID_HYPERFRAMES_CMD")]
        hyperframes_cmd: Option<String>,
    },

    /// Discover macgrid workers on the same Wi-Fi/LAN via mDNS
    Discover {
        #[arg(long, default_value_t = 3)]
        timeout: u64,

        /// Optional token to also query full hardware/tool specs from each worker
        #[arg(long, env = "MACGRID_TOKEN")]
        token: Option<String>,
    },

    /// Show local host capabilities (chip, RAM, battery, FFmpeg/VideoToolbox, HyperFrames)
    Status {
        #[arg(long, env = "MACGRID_HYPERFRAMES_CMD")]
        hyperframes_cmd: Option<String>,
    },

    /// Distribute an FFmpeg video encode across local + Wi-Fi workers
    RenderFfmpeg {
        #[arg(short, long)]
        input: PathBuf,

        #[arg(short, long)]
        output: PathBuf,

        /// Explicit worker URLs (comma-separated or repeated, e.g. http://192.168.1.42:7420)
        #[arg(short, long, value_delimiter = ',')]
        workers: Vec<String>,

        #[arg(long, env = "MACGRID_TOKEN")]
        token: Option<String>,

        #[arg(long, default_value_t = 3)]
        discover_timeout: u64,

        /// Skip mDNS auto-discovery
        #[arg(long)]
        no_discover: bool,

        /// Render only on remote Wi-Fi workers
        #[arg(long)]
        no_local: bool,

        /// Concurrent local slots on the coordinator Mac
        #[arg(long, default_value_t = 1)]
        local_workers: usize,

        /// Target chunk duration in seconds (frame-aligned)
        #[arg(long, default_value_t = 10.0)]
        chunk_secs: f64,

        #[arg(long, value_enum, default_value_t = VideoEncoder::H264Videotoolbox)]
        encoder: VideoEncoder,

        /// CRF for libx264/libx265 (default 18)
        #[arg(long)]
        crf: Option<u8>,

        /// Video bitrate (e.g. 12M). Used by VideoToolbox (default 12M)
        #[arg(long)]
        bitrate: Option<String>,

        /// Encoder preset for libx264/libx265 (e.g. fast, medium)
        #[arg(long)]
        preset: Option<String>,

        /// Optional output scale W:H (e.g. 1920:1080 or 1280:-2)
        #[arg(long)]
        scale: Option<String>,

        /// Optional output FPS override (e.g. 30 or 60)
        #[arg(long)]
        fps: Option<String>,

        #[arg(long, default_value = "yuv420p")]
        pix_fmt: String,

        /// Keep intermediate chunk directory for debugging
        #[arg(long)]
        keep_work_dir: bool,
    },

    /// Distribute a HyperFrames composition render across local + Wi-Fi workers
    RenderHyperframes {
        /// Project directory containing index.html
        #[arg(default_value = ".")]
        project: PathBuf,

        #[arg(short, long)]
        output: PathBuf,

        /// Optional sub-composition file (e.g. compositions/intro.html)
        #[arg(short, long)]
        composition: Option<String>,

        /// Explicit worker URLs (comma-separated or repeated)
        #[arg(short, long, value_delimiter = ',')]
        workers: Vec<String>,

        #[arg(long, env = "MACGRID_TOKEN")]
        token: Option<String>,

        #[arg(long, default_value_t = 3)]
        discover_timeout: u64,

        #[arg(long)]
        no_discover: bool,

        #[arg(long)]
        no_local: bool,

        #[arg(long, default_value_t = 1)]
        local_workers: usize,

        /// Target chunk duration in seconds (frame-aligned)
        #[arg(long, default_value_t = 8.0)]
        chunk_secs: f64,

        /// Override project duration in seconds (skips hyperframes info probe)
        #[arg(long)]
        duration: Option<f64>,

        /// Override output FPS
        #[arg(long)]
        fps: Option<String>,

        /// draft, looks, delivery, standard, or high
        #[arg(short, long, default_value = "looks")]
        quality: String,

        /// mp4, mov, or webm
        #[arg(long, default_value = "mp4")]
        format: String,

        #[arg(long)]
        crf: Option<u8>,

        #[arg(long)]
        video_bitrate: Option<String>,

        #[arg(long)]
        keyframe_interval: Option<u32>,

        #[arg(long)]
        resolution: Option<String>,

        /// Pass --gpu to hyperframes render (VideoToolbox hardware encode)
        #[arg(long)]
        gpu: bool,

        /// Force --browser-gpu (true) or --no-browser-gpu (false)
        #[arg(long)]
        browser_gpu: Option<bool>,

        /// JSON object passed to hyperframes --variables
        #[arg(long)]
        variables: Option<String>,

        /// Value passed to hyperframes --workers inside each chunk
        #[arg(long)]
        hf_workers: Option<String>,

        /// How to merge chunk audio: filter (seamless, default), copy, or none
        #[arg(long, value_enum, default_value_t = AudioMergeMode::Filter)]
        audio_mode: AudioMergeMode,

        /// Optional master audio file to mux instead of chunk audio
        #[arg(long)]
        audio_file: Option<PathBuf>,

        #[arg(long, env = "MACGRID_HYPERFRAMES_CMD")]
        hyperframes_cmd: Option<String>,

        #[arg(long)]
        keep_work_dir: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    let cli = Cli::parse();

    match cli.command {
        Commands::Worker {
            bind,
            port,
            token,
            max_jobs,
            pause_on_battery,
            cache_dir,
            no_mdns,
            hyperframes_cmd,
        } => {
            let token = token.unwrap_or_else(generate_token);
            let cfg = WorkerConfig {
                bind,
                port,
                token,
                cache_dir: cache_dir.unwrap_or_else(default_cache_dir),
                max_jobs,
                pause_on_battery_pct: pause_on_battery,
                advertise_mdns: !no_mdns,
                hyperframes_override: hyperframes_cmd,
            };
            run_worker_server(cfg).await
        }

        Commands::Discover { timeout, token } => {
            println!("Scanning Wi-Fi/LAN for _macgrid._tcp.local. ({timeout}s)...");
            let found = discover_workers(Duration::from_secs(timeout)).await?;
            if found.is_empty() {
                println!("No macgrid workers found.");
                return Ok(());
            }
            let client = build_http_client(5)?;
            for w in found {
                let url = w.base_url();
                println!(
                    "- {}  [{}]  cpu={}  cores={}",
                    w.hostname,
                    url,
                    w.cpu_brand.as_deref().unwrap_or("?"),
                    w.cores.map(|c| c.to_string()).unwrap_or_else(|| "?".into())
                );
                if token.is_some() {
                    if let Ok(info) = fetch_worker_info(&client, &url, token.as_deref()).await {
                        let ram_gb = info.total_ram_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
                        println!(
                            "    ram={:.1}GB  battery={}  ac={}  vt={}  hf={} ({})  busy={}/{}",
                            ram_gb,
                            info.battery_pct
                                .map(|b| format!("{b}%"))
                                .unwrap_or_else(|| "n/a".into()),
                            info.on_ac_power
                                .map(|b| b.to_string())
                                .unwrap_or_else(|| "n/a".into()),
                            info.has_videotoolbox,
                            info.hyperframes_available,
                            info.hyperframes_version.as_deref().unwrap_or("-"),
                            info.busy_jobs,
                            info.max_jobs
                        );
                    }
                }
            }
            Ok(())
        }

        Commands::Status { hyperframes_cmd } => {
            let caps = StaticHostCaps::probe("local".to_string(), hyperframes_cmd.as_deref());
            let info = caps.to_node_info(0, 1, None);
            let ram_gb = info.total_ram_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
            println!("host:        {}", info.hostname);
            println!("os/arch:     {}/{}", info.os, info.arch);
            println!("chip:        {} ({} cores, {:.1} GB RAM)", info.cpu_brand, info.cpu_cores, ram_gb);
            println!(
                "power:       battery={}%  on_ac={}",
                info.battery_pct.map(|b| b.to_string()).unwrap_or_else(|| "n/a".into()),
                info.on_ac_power.map(|b| b.to_string()).unwrap_or_else(|| "n/a".into())
            );
            println!(
                "ffmpeg:      {} (videotoolbox: {})",
                info.ffmpeg_version.as_deref().unwrap_or("MISSING"),
                info.has_videotoolbox
            );
            println!(
                "hyperframes: {} ({})",
                info.hyperframes_version.as_deref().unwrap_or("MISSING"),
                caps.hyperframes_inv
                    .as_ref()
                    .map(|i| i.display_string())
                    .unwrap_or_else(|| "not found".into())
            );
            println!("cache dir:   {}", default_cache_dir().display());
            Ok(())
        }

        Commands::RenderFfmpeg {
            input,
            output,
            workers,
            token,
            discover_timeout,
            no_discover,
            no_local,
            local_workers,
            chunk_secs,
            encoder,
            crf,
            bitrate,
            preset,
            scale,
            fps,
            pix_fmt,
            keep_work_dir,
        } => {
            run_ffmpeg_distributed(FfmpegRenderOptions {
                input,
                output,
                worker_urls: workers,
                token,
                discover_timeout_secs: discover_timeout,
                no_discover,
                no_local,
                local_workers,
                chunk_secs,
                encoder,
                crf,
                bitrate,
                preset,
                scale,
                fps_override: fps,
                pix_fmt,
                keep_work_dir,
            })
            .await
        }

        Commands::RenderHyperframes {
            project,
            output,
            composition,
            workers,
            token,
            discover_timeout,
            no_discover,
            no_local,
            local_workers,
            chunk_secs,
            duration,
            fps,
            quality,
            format,
            crf,
            video_bitrate,
            keyframe_interval,
            resolution,
            gpu,
            browser_gpu,
            variables,
            hf_workers,
            audio_mode,
            audio_file,
            hyperframes_cmd,
            keep_work_dir,
        } => {
            run_hyperframes_distributed(HyperframesRenderOptions {
                project_dir: project,
                output,
                composition,
                worker_urls: workers,
                token,
                discover_timeout_secs: discover_timeout,
                no_discover,
                no_local,
                local_workers,
                chunk_secs,
                duration_override: duration,
                fps_override: fps,
                quality,
                format,
                crf,
                video_bitrate,
                keyframe_interval,
                resolution,
                gpu_encode: gpu,
                browser_gpu,
                variables_json: variables,
                hyperframes_workers: hf_workers,
                audio_mode,
                audio_file,
                hyperframes_override: hyperframes_cmd,
                keep_work_dir,
            })
            .await
        }
    }
}

fn generate_token() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}
