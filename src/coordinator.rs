use crate::discovery::discover_workers;
use crate::media::{
    concat_chunks_and_mux, extract_audio_track, ffprobe_video, hash_file_sha256, pack_project_dir,
    plan_chunks, probe_hyperframes_project,
};
use crate::protocol::{
    AssetCheckResponse, AudioMergeMode, ChunkSpec, ErrorBody, FfmpegJobRequest,
    HyperframesJobRequest, NodeInfo, VideoEncoder,
};
use crate::runner::{run_ffmpeg_chunk, run_hyperframes_chunk};
use crate::system::{default_cache_dir, detect_hyperframes, detect_hyperframes_version};
use anyhow::{bail, Context, Result};
use futures_util::StreamExt;
use reqwest::Client;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::fs::{self, File};
use tokio::io::AsyncWriteExt;
use tokio::sync::{watch, Mutex};
use tokio_util::io::ReaderStream;

#[derive(Clone)]
pub struct WorkerHandle {
    pub base_url: String,
    pub info: NodeInfo,
    pub healthy: Arc<AtomicBool>,
    pub consecutive_failures: Arc<AtomicUsize>,
}

pub struct FfmpegRenderOptions {
    pub input: PathBuf,
    pub output: PathBuf,
    pub worker_urls: Vec<String>,
    pub token: Option<String>,
    pub discover_timeout_secs: u64,
    pub no_discover: bool,
    pub no_local: bool,
    pub local_workers: usize,
    pub chunk_secs: f64,
    pub encoder: VideoEncoder,
    pub crf: Option<u8>,
    pub bitrate: Option<String>,
    pub preset: Option<String>,
    pub scale: Option<String>,
    pub fps_override: Option<String>,
    pub pix_fmt: String,
    pub keep_work_dir: bool,
}

pub struct HyperframesRenderOptions {
    pub project_dir: PathBuf,
    pub output: PathBuf,
    pub composition: Option<String>,
    pub worker_urls: Vec<String>,
    pub token: Option<String>,
    pub discover_timeout_secs: u64,
    pub no_discover: bool,
    pub no_local: bool,
    pub local_workers: usize,
    pub chunk_secs: f64,
    pub duration_override: Option<f64>,
    pub fps_override: Option<String>,
    pub quality: String,
    pub format: String,
    pub crf: Option<u8>,
    pub video_bitrate: Option<String>,
    pub keyframe_interval: Option<u32>,
    pub resolution: Option<String>,
    pub gpu_encode: bool,
    pub browser_gpu: Option<bool>,
    pub variables_json: Option<String>,
    pub hyperframes_workers: Option<String>,
    pub audio_mode: AudioMergeMode,
    pub audio_file: Option<PathBuf>,
    pub hyperframes_override: Option<String>,
    pub keep_work_dir: bool,
}

#[derive(Clone)]
struct QueuedChunk {
    spec: ChunkSpec,
    attempts: usize,
}

#[derive(Debug)]
struct ChunkCompletion {
    node_label: String,
    elapsed_secs: f64,
    bytes: u64,
}

pub fn build_http_client(timeout_secs: u64) -> Result<Client> {
    Client::builder()
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .context("Failed to create HTTP client")
}

pub async fn resolve_workers(
    explicit_urls: &[String],
    token: Option<&str>,
    no_discover: bool,
    discover_timeout_secs: u64,
    client: &Client,
) -> Result<Vec<WorkerHandle>> {
    let mut urls: Vec<String> = explicit_urls
        .iter()
        .map(|u| normalize_worker_url(u))
        .collect();

    if urls.is_empty() && !no_discover {
        println!(
            "Searching Wi-Fi/LAN for macgrid workers ({}s)...",
            discover_timeout_secs
        );
        let found = discover_workers(Duration::from_secs(discover_timeout_secs)).await?;
        for w in found {
            let u = w.base_url();
            if !urls.contains(&u) {
                urls.push(u);
            }
        }
    }

    let mut handles = Vec::new();
    for url in urls {
        match fetch_worker_info(client, &url, token).await {
            Ok(info) => {
                if !info.accepting_jobs {
                    println!(
                        "  [skip] {} ({}) not accepting jobs: {}",
                        info.hostname,
                        url,
                        info.pause_reason.as_deref().unwrap_or("busy")
                    );
                    continue;
                }
                println!(
                    "  [ready] {} ({}) — {} ({} cores, vt:{}, hf:{})",
                    info.hostname,
                    url,
                    info.cpu_brand,
                    info.cpu_cores,
                    info.has_videotoolbox,
                    info.hyperframes_available
                );
                handles.push(WorkerHandle {
                    base_url: url,
                    info,
                    healthy: Arc::new(AtomicBool::new(true)),
                    consecutive_failures: Arc::new(AtomicUsize::new(0)),
                });
            }
            Err(e) => {
                println!("  [unreachable] {} — {e}", url);
            }
        }
    }

    Ok(handles)
}

pub async fn fetch_worker_info(
    client: &Client,
    base_url: &str,
    token: Option<&str>,
) -> Result<NodeInfo> {
    let mut req = client.get(format!("{base_url}/v1/info"));
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    let resp = req
        .send()
        .await
        .with_context(|| format!("Failed to reach {base_url}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("HTTP {status}: {}", extract_error_msg(&body));
    }
    resp.json::<NodeInfo>()
        .await
        .context("Invalid /v1/info JSON from worker")
}

pub async fn run_ffmpeg_distributed(opts: FfmpegRenderOptions) -> Result<()> {
    let wall_start = Instant::now();
    if !opts.input.is_file() {
        bail!("Input video not found: {}", opts.input.display());
    }

    let probe = ffprobe_video(&opts.input).await?;
    let chunks = plan_chunks(
        probe.duration_secs,
        probe.fps_num,
        probe.fps_den,
        opts.chunk_secs,
    )?;

    let out_ext = opts
        .output
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp4")
        .to_ascii_lowercase();
    let source_ext = opts
        .input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp4")
        .to_ascii_lowercase();

    println!(
        "FFmpeg job: {} ({}x{}, {:.3} fps, {:.2}s, {} chunks ~{:.1}s each, encoder: {})",
        opts.input.display(),
        probe.width,
        probe.height,
        probe.fps,
        probe.duration_secs,
        chunks.len(),
        opts.chunk_secs,
        opts.encoder.ffmpeg_name()
    );

    let client = build_http_client(1800)?;
    let probe_client = build_http_client(15)?;
    let workers = resolve_workers(
        &opts.worker_urls,
        opts.token.as_deref(),
        opts.no_discover,
        opts.discover_timeout_secs,
        &probe_client,
    )
    .await?;

    let remote_workers: Vec<WorkerHandle> = workers
        .into_iter()
        .filter(|w| {
            if w.info.ffmpeg_version.is_none() {
                println!("  [skip] {} missing ffmpeg", w.info.hostname);
                return false;
            }
            if opts.encoder.is_hardware() && !w.info.has_videotoolbox {
                println!("  [skip] {} missing VideoToolbox encoder", w.info.hostname);
                return false;
            }
            true
        })
        .collect();

    if opts.no_local && remote_workers.is_empty() {
        bail!("--no-local set, but no usable Wi-Fi workers found");
    }

    let job_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let work_dir = default_cache_dir().join("jobs").join(&job_id);
    let chunks_dir = work_dir.join("chunks");
    fs::create_dir_all(&chunks_dir).await?;

    // Extract original audio track concurrently while chunk encoding begins immediately
    let audio_task = if probe.has_audio {
        let inp = opts.input.clone();
        let audio_path = work_dir.join("source_audio.mka");
        Some(tokio::spawn(async move {
            match extract_audio_track(&inp, &audio_path).await {
                Ok(()) => Some(audio_path),
                Err(e) => {
                    println!(
                        "Warning: could not copy original audio ({e}); output will be video-only"
                    );
                    None
                }
            }
        }))
    } else {
        None
    };

    let queue = Arc::new(Mutex::new(
        chunks
            .iter()
            .cloned()
            .map(|spec| QueuedChunk { spec, attempts: 0 })
            .collect::<VecDeque<_>>(),
    ));
    let completions = Arc::new(Mutex::new(Vec::<ChunkCompletion>::new()));
    let remaining_chunks = Arc::new(AtomicUsize::new(chunks.len()));
    let (done_tx, done_rx) = watch::channel(false);
    let chunk_paths: Vec<PathBuf> = chunks
        .iter()
        .map(|c| chunks_dir.join(format!("chunk_{:04}.{out_ext}", c.index)))
        .collect();

    let mut join_handles = Vec::new();
    let local_slots = if opts.no_local {
        0
    } else {
        opts.local_workers.max(1)
    };

    let base_req_template = FfmpegJobRequest {
        job_id: job_id.clone(),
        asset_hash: "0".repeat(64),
        source_ext: source_ext.clone(),
        chunk: chunks[0].clone(),
        encoder: opts.encoder,
        crf: opts.crf,
        bitrate: opts.bitrate.clone(),
        preset: opts.preset.clone(),
        scale: opts.scale.clone(),
        fps_override: opts.fps_override.clone(),
        pix_fmt: opts.pix_fmt.clone(),
        output_ext: out_ext.clone(),
    };

    // Start local slots immediately — zero wait for hashing or Wi-Fi uploads!
    for slot in 0..local_slots {
        let q = queue.clone();
        let comp = completions.clone();
        let rem = remaining_chunks.clone();
        let done_tx = done_tx.clone();
        let input = opts.input.clone();
        let paths = chunk_paths.clone();
        let tmpl = base_req_template.clone();
        let label = if local_slots == 1 {
            "local".to_string()
        } else {
            format!("local#{slot}")
        };
        join_handles.push(tokio::spawn(async move {
            loop {
                let Some(item) = q.lock().await.pop_front() else {
                    break;
                };
                let mut req = tmpl.clone();
                req.chunk = item.spec.clone();
                let out_path = paths[item.spec.index].clone();
                let t0 = Instant::now();
                match run_ffmpeg_chunk(&req, &input, &out_path).await {
                    Ok(()) => {
                        let secs = t0.elapsed().as_secs_f64();
                        let bytes = fs::metadata(&out_path).await.map(|m| m.len()).unwrap_or(0);
                        println!(
                            "  [{:>14}] chunk {:>2}/{} done in {:>5.2}s ({:.1} MB)",
                            label,
                            item.spec.index + 1,
                            item.spec.total,
                            secs,
                            bytes as f64 / (1024.0 * 1024.0)
                        );
                        comp.lock().await.push(ChunkCompletion {
                            node_label: label.clone(),
                            elapsed_secs: secs,
                            bytes,
                        });
                        if rem.fetch_sub(1, Ordering::SeqCst) == 1 {
                            let _ = done_tx.send(true);
                        }
                    }
                    Err(e) => {
                        if item.attempts + 1 < 3 {
                            println!(
                                "  [{label}] chunk {} failed (retrying): {e}",
                                item.spec.index + 1
                            );
                            q.lock().await.push_back(QueuedChunk {
                                spec: item.spec,
                                attempts: item.attempts + 1,
                            });
                        } else {
                            let _ = done_tx.send(true);
                            return Err(anyhow::anyhow!(
                                "chunk {} failed permanently on {label}: {e}",
                                item.spec.index + 1
                            ));
                        }
                    }
                }
            }
            Ok::<(), anyhow::Error>(())
        }));
    }

    // Hash + upload to remote workers concurrently while local slots are already encoding.
    // Any upload still in flight when all chunks complete is cancelled automatically.
    if !remote_workers.is_empty() {
        let hash_cell = Arc::new(tokio::sync::OnceCell::<String>::new());
        for worker in &remote_workers {
            let w = worker.clone();
            let q = queue.clone();
            let comp = completions.clone();
            let rem = remaining_chunks.clone();
            let done_tx = done_tx.clone();
            let mut done_rx = done_rx.clone();
            let client = client.clone();
            let token = opts.token.clone();
            let input = opts.input.clone();
            let source_ext = source_ext.clone();
            let paths = chunk_paths.clone();
            let mut tmpl = base_req_template.clone();
            let hash_cell = hash_cell.clone();

            join_handles.push(tokio::spawn(async move {
                let hash_res = tokio::select! {
                    biased;
                    _ = done_rx.wait_for(|&d| d) => return Ok(()),
                    r = hash_cell.get_or_try_init(|| async {
                        let inp = input.clone();
                        let h = tokio::task::spawn_blocking(move || hash_file_sha256(&inp))
                            .await
                            .context("hash task panicked")??;
                        println!("Hashed source video: {}", &h[..12]);
                        Ok::<String, anyhow::Error>(h)
                    }) => r.cloned(),
                };
                let asset_hash = match hash_res {
                    Ok(h) => h,
                    Err(e) => {
                        println!("  [disable] Failed hashing media for {}: {e}", w.info.hostname);
                        w.healthy.store(false, Ordering::SeqCst);
                        return Ok(());
                    }
                };

                if q.lock().await.is_empty() {
                    return Ok(());
                }

                let upload_res = tokio::select! {
                    biased;
                    _ = done_rx.wait_for(|&d| d) => {
                        println!("  [skip upload] {} — job already finished locally", w.info.hostname);
                        return Ok(());
                    }
                    r = ensure_media_uploaded(
                        &client,
                        &w.base_url,
                        token.as_deref(),
                        &asset_hash,
                        &source_ext,
                        &input,
                        &w.info.hostname,
                    ) => r,
                };

                if let Err(e) = upload_res {
                    println!("  [disable] Failed syncing media to {}: {e}", w.info.hostname);
                    w.healthy.store(false, Ordering::SeqCst);
                    return Ok(());
                }

                tmpl.asset_hash = asset_hash;
                let slots = w.info.max_jobs.max(1);
                let mut slot_handles = Vec::with_capacity(slots);
                for slot in 0..slots {
                    let w = w.clone();
                    let q = q.clone();
                    let comp = comp.clone();
                    let rem = rem.clone();
                    let done_tx = done_tx.clone();
                    let client = client.clone();
                    let token = token.clone();
                    let paths = paths.clone();
                    let tmpl = tmpl.clone();
                    let label = if slots == 1 {
                        w.info.hostname.clone()
                    } else {
                        format!("{}#{slot}", w.info.hostname)
                    };
                    slot_handles.push(tokio::spawn(async move {
                        while w.healthy.load(Ordering::SeqCst) {
                            let Some(item) = q.lock().await.pop_front() else {
                                break;
                            };
                            let mut req = tmpl.clone();
                            req.chunk = item.spec.clone();
                            let out_path = paths[item.spec.index].clone();
                            let t0 = Instant::now();
                            match submit_remote_ffmpeg_chunk(
                                &client,
                                &w.base_url,
                                token.as_deref(),
                                &req,
                                &out_path,
                            )
                            .await
                            {
                                Ok(bytes) => {
                                    w.consecutive_failures.store(0, Ordering::SeqCst);
                                    let secs = t0.elapsed().as_secs_f64();
                                    println!(
                                        "  [{:>14}] chunk {:>2}/{} done in {:>5.2}s ({:.1} MB)",
                                        label,
                                        item.spec.index + 1,
                                        item.spec.total,
                                        secs,
                                        bytes as f64 / (1024.0 * 1024.0)
                                    );
                                    comp.lock().await.push(ChunkCompletion {
                                        node_label: label.clone(),
                                        elapsed_secs: secs,
                                        bytes,
                                    });
                                    if rem.fetch_sub(1, Ordering::SeqCst) == 1 {
                                        let _ = done_tx.send(true);
                                    }
                                }
                                Err(e) => {
                                    let fails =
                                        w.consecutive_failures.fetch_add(1, Ordering::SeqCst) + 1;
                                    println!(
                                        "  [{label}] chunk {} failed ({fails}/2): {e} — re-queueing",
                                        item.spec.index + 1
                                    );
                                    q.lock().await.push_front(QueuedChunk {
                                        spec: item.spec,
                                        attempts: item.attempts + 1,
                                    });
                                    if fails >= 2 {
                                        println!("  [{label}] marked offline for remainder of job");
                                        w.healthy.store(false, Ordering::SeqCst);
                                        break;
                                    }
                                }
                            }
                        }
                    }));
                }
                for sh in slot_handles {
                    let _ = sh.await;
                }
                Ok::<(), anyhow::Error>(())
            }));
        }
    }

    for h in join_handles {
        h.await??;
    }

    let extracted_audio = match audio_task {
        Some(t) => t.await.ok().flatten(),
        None => None,
    };

    let remaining = queue.lock().await.len();
    if remaining > 0 {
        bail!("{remaining} chunk(s) left unfinished (all workers disconnected?)");
    }

    println!("Merging {} chunks into {}...", chunk_paths.len(), opts.output.display());
    concat_chunks_and_mux(
        &chunk_paths,
        &opts.output,
        if extracted_audio.is_some() {
            AudioMergeMode::Copy
        } else {
            AudioMergeMode::None
        },
        extracted_audio.as_deref(),
        &work_dir,
    )
    .await?;

    print_summary(&completions.lock().await, wall_start.elapsed().as_secs_f64(), &opts.output);

    if !opts.keep_work_dir {
        let _ = fs::remove_dir_all(&work_dir).await;
    }
    Ok(())
}

pub async fn run_hyperframes_distributed(opts: HyperframesRenderOptions) -> Result<()> {
    let wall_start = Instant::now();
    if !opts.project_dir.is_dir() {
        bail!(
            "HyperFrames project directory not found: {}",
            opts.project_dir.display()
        );
    }

    let local_hf_inv = detect_hyperframes(opts.hyperframes_override.as_deref());
    let local_hf_version = detect_hyperframes_version(local_hf_inv.as_ref());

    let (duration_secs, fps_str, fps_num, fps_den) =
        if let Some(dur) = opts.duration_override {
            let fps_s = opts.fps_override.clone().unwrap_or_else(|| "30".to_string());
            let (n, d) = crate::media::parse_rational(&fps_s)?;
            (dur, fps_s, n, d)
        } else {
            let inv = local_hf_inv
                .as_ref()
                .context("HyperFrames CLI not found locally (install it or pass --duration and --no-local)")?;
            let meta = probe_hyperframes_project(inv, &opts.project_dir).await?;
            let fps_s = opts.fps_override.clone().unwrap_or(meta.fps_str);
            let (n, d) = crate::media::parse_rational(&fps_s)?;
            (meta.duration_secs, fps_s, n, d)
        };

    let chunks = plan_chunks(duration_secs, fps_num, fps_den, opts.chunk_secs)?;
    println!(
        "HyperFrames job: {} ({:.2}s, {} fps, quality: {}, format: {}, {} chunks ~{:.1}s each)",
        opts.project_dir.display(),
        duration_secs,
        fps_str,
        opts.quality,
        opts.format,
        chunks.len(),
        opts.chunk_secs
    );

    let client = build_http_client(3600)?;
    let probe_client = build_http_client(15)?;
    let workers = resolve_workers(
        &opts.worker_urls,
        opts.token.as_deref(),
        opts.no_discover,
        opts.discover_timeout_secs,
        &probe_client,
    )
    .await?;

    let remote_workers: Vec<WorkerHandle> = workers
        .into_iter()
        .filter(|w| {
            if !w.info.hyperframes_available {
                println!(
                    "  [skip] {} does not have HyperFrames CLI available",
                    w.info.hostname
                );
                return false;
            }
            if let (Some(local_v), Some(remote_v)) = (&local_hf_version, &w.info.hyperframes_version)
            {
                if local_v != remote_v {
                    println!(
                        "  [warn] HyperFrames version mismatch on {}: local='{}' vs remote='{}'",
                        w.info.hostname, local_v, remote_v
                    );
                }
            }
            true
        })
        .collect();

    if opts.no_local && remote_workers.is_empty() {
        bail!("--no-local set, but no usable HyperFrames Wi-Fi workers found");
    }
    if !opts.no_local && local_hf_inv.is_none() {
        bail!("Local HyperFrames CLI not found (pass --no-local to render purely on remote workers)");
    }

    let job_id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
    let work_dir = default_cache_dir().join("jobs").join(&job_id);
    let chunks_dir = work_dir.join("chunks");
    let bundle_cache = default_cache_dir().join("bundles");
    fs::create_dir_all(&chunks_dir).await?;

    let queue = Arc::new(Mutex::new(
        chunks
            .iter()
            .cloned()
            .map(|spec| QueuedChunk { spec, attempts: 0 })
            .collect::<VecDeque<_>>(),
    ));
    let completions = Arc::new(Mutex::new(Vec::<ChunkCompletion>::new()));
    let remaining_chunks = Arc::new(AtomicUsize::new(chunks.len()));
    let (done_tx, done_rx) = watch::channel(false);
    let chunk_paths: Vec<PathBuf> = chunks
        .iter()
        .map(|c| chunks_dir.join(format!("chunk_{:04}.{}", c.index, opts.format)))
        .collect();

    let base_req_template = HyperframesJobRequest {
        job_id: job_id.clone(),
        asset_hash: "0".repeat(64),
        chunk: chunks[0].clone(),
        composition: opts.composition.clone(),
        quality: opts.quality.clone(),
        fps: fps_str,
        format: opts.format.clone(),
        crf: opts.crf,
        video_bitrate: opts.video_bitrate.clone(),
        keyframe_interval: opts.keyframe_interval,
        resolution: opts.resolution.clone(),
        gpu_encode: opts.gpu_encode,
        browser_gpu: opts.browser_gpu,
        variables_json: opts.variables_json.clone(),
        hyperframes_workers: opts.hyperframes_workers.clone(),
    };

    let mut join_handles = Vec::new();
    let local_slots = if opts.no_local {
        0
    } else {
        opts.local_workers.max(1)
    };

    // Start local HyperFrames slots immediately while packing & uploading in the background
    if let Some(inv) = local_hf_inv {
        for slot in 0..local_slots {
            let q = queue.clone();
            let comp = completions.clone();
            let rem = remaining_chunks.clone();
            let done_tx = done_tx.clone();
            let inv = inv.clone();
            let pdir = opts.project_dir.clone();
            let paths = chunk_paths.clone();
            let tmpl = base_req_template.clone();
            let label = if local_slots == 1 {
                "local".to_string()
            } else {
                format!("local#{slot}")
            };
            join_handles.push(tokio::spawn(async move {
                loop {
                    let Some(item) = q.lock().await.pop_front() else {
                        break;
                    };
                    let mut req = tmpl.clone();
                    req.chunk = item.spec.clone();
                    let out_path = paths[item.spec.index].clone();
                    let t0 = Instant::now();
                    match run_hyperframes_chunk(&inv, &req, &pdir, &out_path).await {
                        Ok(()) => {
                            let secs = t0.elapsed().as_secs_f64();
                            let bytes = fs::metadata(&out_path).await.map(|m| m.len()).unwrap_or(0);
                            println!(
                                "  [{:>14}] chunk {:>2}/{} ({:.1}s..{:.1}s) done in {:>5.2}s ({:.1} MB)",
                                label,
                                item.spec.index + 1,
                                item.spec.total,
                                item.spec.start_secs,
                                item.spec.end_secs,
                                secs,
                                bytes as f64 / (1024.0 * 1024.0)
                            );
                            comp.lock().await.push(ChunkCompletion {
                                node_label: label.clone(),
                                elapsed_secs: secs,
                                bytes,
                            });
                            if rem.fetch_sub(1, Ordering::SeqCst) == 1 {
                                let _ = done_tx.send(true);
                            }
                        }
                        Err(e) => {
                            if item.attempts + 1 < 3 {
                                println!(
                                    "  [{label}] chunk {} failed (retrying): {e}",
                                    item.spec.index + 1
                                );
                                q.lock().await.push_back(QueuedChunk {
                                    spec: item.spec,
                                    attempts: item.attempts + 1,
                                });
                            } else {
                                let _ = done_tx.send(true);
                                return Err(anyhow::anyhow!(
                                    "chunk {} failed permanently on {label}: {e}",
                                    item.spec.index + 1
                                ));
                            }
                        }
                    }
                }
                Ok::<(), anyhow::Error>(())
            }));
        }
    }

    if !remote_workers.is_empty() {
        let bundle_cell = Arc::new(tokio::sync::OnceCell::<(String, PathBuf)>::new());
        for worker in &remote_workers {
            let w = worker.clone();
            let q = queue.clone();
            let comp = completions.clone();
            let rem = remaining_chunks.clone();
            let done_tx = done_tx.clone();
            let mut done_rx = done_rx.clone();
            let client = client.clone();
            let token = opts.token.clone();
            let pdir = opts.project_dir.clone();
            let bdir = bundle_cache.clone();
            let paths = chunk_paths.clone();
            let mut tmpl = base_req_template.clone();
            let bundle_cell = bundle_cell.clone();

            join_handles.push(tokio::spawn(async move {
                let pack_res = tokio::select! {
                    biased;
                    _ = done_rx.wait_for(|&d| d) => return Ok(()),
                    r = bundle_cell.get_or_try_init(|| async {
                        let pdir = pdir.clone();
                        let bdir = bdir.clone();
                        let (hash, archive_path, file_count, archive_bytes) =
                            tokio::task::spawn_blocking(move || pack_project_dir(&pdir, &bdir))
                                .await
                                .context("bundle pack task panicked")??;
                        println!(
                            "Packed project bundle: {} ({} files, {:.1} MB compressed)",
                            &hash[..12],
                            file_count,
                            archive_bytes as f64 / (1024.0 * 1024.0)
                        );
                        Ok::<(String, PathBuf), anyhow::Error>((hash, archive_path))
                    }) => r.cloned(),
                };
                let (asset_hash, archive_path) = match pack_res {
                    Ok(v) => v,
                    Err(e) => {
                        println!(
                            "  [disable] Failed packing project for {}: {e}",
                            w.info.hostname
                        );
                        w.healthy.store(false, Ordering::SeqCst);
                        return Ok(());
                    }
                };

                if q.lock().await.is_empty() {
                    return Ok(());
                }

                let upload_res = tokio::select! {
                    biased;
                    _ = done_rx.wait_for(|&d| d) => {
                        println!("  [skip upload] {} — job already finished locally", w.info.hostname);
                        return Ok(());
                    }
                    r = ensure_project_uploaded(
                        &client,
                        &w.base_url,
                        token.as_deref(),
                        &asset_hash,
                        &archive_path,
                        &w.info.hostname,
                    ) => r,
                };

                if let Err(e) = upload_res {
                    println!(
                        "  [disable] Failed syncing project to {}: {e}",
                        w.info.hostname
                    );
                    w.healthy.store(false, Ordering::SeqCst);
                    return Ok(());
                }

                tmpl.asset_hash = asset_hash;
                let slots = w.info.max_jobs.max(1);
                let mut slot_handles = Vec::with_capacity(slots);
                for slot in 0..slots {
                    let w = w.clone();
                    let q = q.clone();
                    let comp = comp.clone();
                    let rem = rem.clone();
                    let done_tx = done_tx.clone();
                    let client = client.clone();
                    let token = token.clone();
                    let paths = paths.clone();
                    let tmpl = tmpl.clone();
                    let label = if slots == 1 {
                        w.info.hostname.clone()
                    } else {
                        format!("{}#{slot}", w.info.hostname)
                    };
                    slot_handles.push(tokio::spawn(async move {
                        while w.healthy.load(Ordering::SeqCst) {
                            let Some(item) = q.lock().await.pop_front() else {
                                break;
                            };
                            let mut req = tmpl.clone();
                            req.chunk = item.spec.clone();
                            let out_path = paths[item.spec.index].clone();
                            let t0 = Instant::now();
                            match submit_remote_hyperframes_chunk(
                                &client,
                                &w.base_url,
                                token.as_deref(),
                                &req,
                                &out_path,
                            )
                            .await
                            {
                                Ok(bytes) => {
                                    w.consecutive_failures.store(0, Ordering::SeqCst);
                                    let secs = t0.elapsed().as_secs_f64();
                                    println!(
                                        "  [{:>14}] chunk {:>2}/{} ({:.1}s..{:.1}s) done in {:>5.2}s ({:.1} MB)",
                                        label,
                                        item.spec.index + 1,
                                        item.spec.total,
                                        item.spec.start_secs,
                                        item.spec.end_secs,
                                        secs,
                                        bytes as f64 / (1024.0 * 1024.0)
                                    );
                                    comp.lock().await.push(ChunkCompletion {
                                        node_label: label.clone(),
                                        elapsed_secs: secs,
                                        bytes,
                                    });
                                    if rem.fetch_sub(1, Ordering::SeqCst) == 1 {
                                        let _ = done_tx.send(true);
                                    }
                                }
                                Err(e) => {
                                    let fails =
                                        w.consecutive_failures.fetch_add(1, Ordering::SeqCst) + 1;
                                    println!(
                                        "  [{label}] chunk {} failed ({fails}/2): {e} — re-queueing",
                                        item.spec.index + 1
                                    );
                                    q.lock().await.push_front(QueuedChunk {
                                        spec: item.spec,
                                        attempts: item.attempts + 1,
                                    });
                                    if fails >= 2 {
                                        println!("  [{label}] marked offline for remainder of job");
                                        w.healthy.store(false, Ordering::SeqCst);
                                        break;
                                    }
                                }
                            }
                        }
                    }));
                }
                for sh in slot_handles {
                    let _ = sh.await;
                }
                Ok::<(), anyhow::Error>(())
            }));
        }
    }

    for h in join_handles {
        h.await??;
    }

    let remaining = queue.lock().await.len();
    if remaining > 0 {
        bail!("{remaining} chunk(s) left unfinished (all workers disconnected?)");
    }

    println!("Merging {} chunks into {}...", chunk_paths.len(), opts.output.display());
    concat_chunks_and_mux(
        &chunk_paths,
        &opts.output,
        opts.audio_mode,
        opts.audio_file.as_deref(),
        &work_dir,
    )
    .await?;

    print_summary(&completions.lock().await, wall_start.elapsed().as_secs_f64(), &opts.output);

    if !opts.keep_work_dir {
        let _ = fs::remove_dir_all(&work_dir).await;
    }
    Ok(())
}

async fn ensure_media_uploaded(
    client: &Client,
    base_url: &str,
    token: Option<&str>,
    hash: &str,
    ext: &str,
    path: &Path,
    hostname: &str,
) -> Result<()> {
    let mut check = client.get(format!("{base_url}/v1/assets/media/{hash}"));
    if let Some(t) = token {
        check = check.bearer_auth(t);
    }
    let resp = check.send().await?;
    if resp.status().is_success() {
        let status: AssetCheckResponse = resp.json().await?;
        if status.exists {
            println!("  [cache hit] {hostname} already has source media {}", &hash[..12]);
            return Ok(());
        }
    }

    let len = fs::metadata(path).await?.len();
    let t0 = Instant::now();
    println!(
        "  [upload] sending source media ({:.1} MB) to {hostname}...",
        len as f64 / (1024.0 * 1024.0)
    );
    let file = File::open(path).await?;
    let stream = ReaderStream::with_capacity(file, 256 * 1024);
    let mut put = client
        .put(format!("{base_url}/v1/assets/media/{hash}?ext={ext}"))
        .header(reqwest::header::CONTENT_LENGTH, len.to_string())
        .body(reqwest::Body::wrap_stream(stream));
    if let Some(t) = token {
        put = put.bearer_auth(t);
    }
    let resp = put.send().await?;
    if !resp.status().is_success() {
        let s = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("HTTP {s}: {}", extract_error_msg(&body));
    }
    let mbps = (len as f64 * 8.0 / 1_000_000.0) / t0.elapsed().as_secs_f64().max(0.001);
    println!(
        "  [upload] done in {:.2}s ({:.1} Mbps)",
        t0.elapsed().as_secs_f64(),
        mbps
    );
    Ok(())
}

async fn ensure_project_uploaded(
    client: &Client,
    base_url: &str,
    token: Option<&str>,
    hash: &str,
    archive_path: &Path,
    hostname: &str,
) -> Result<()> {
    let mut check = client.get(format!("{base_url}/v1/assets/project/{hash}"));
    if let Some(t) = token {
        check = check.bearer_auth(t);
    }
    let resp = check.send().await?;
    if resp.status().is_success() {
        let status: AssetCheckResponse = resp.json().await?;
        if status.exists {
            println!("  [cache hit] {hostname} already has project bundle {}", &hash[..12]);
            return Ok(());
        }
    }

    let len = fs::metadata(archive_path).await?.len();
    let t0 = Instant::now();
    println!(
        "  [upload] sending project bundle ({:.1} MB) to {hostname}...",
        len as f64 / (1024.0 * 1024.0)
    );
    let file = File::open(archive_path).await?;
    let stream = ReaderStream::with_capacity(file, 256 * 1024);
    let mut put = client
        .put(format!("{base_url}/v1/assets/project/{hash}"))
        .header(reqwest::header::CONTENT_LENGTH, len.to_string())
        .body(reqwest::Body::wrap_stream(stream));
    if let Some(t) = token {
        put = put.bearer_auth(t);
    }
    let resp = put.send().await?;
    if !resp.status().is_success() {
        let s = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("HTTP {s}: {}", extract_error_msg(&body));
    }
    let mbps = (len as f64 * 8.0 / 1_000_000.0) / t0.elapsed().as_secs_f64().max(0.001);
    println!(
        "  [upload] done in {:.2}s ({:.1} Mbps)",
        t0.elapsed().as_secs_f64(),
        mbps
    );
    Ok(())
}

async fn submit_remote_ffmpeg_chunk(
    client: &Client,
    base_url: &str,
    token: Option<&str>,
    req_body: &FfmpegJobRequest,
    dest_path: &Path,
) -> Result<u64> {
    let mut req = client
        .post(format!("{base_url}/v1/jobs/ffmpeg"))
        .json(req_body);
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    let resp = req.send().await?;
    save_chunk_response(resp, dest_path).await
}

async fn submit_remote_hyperframes_chunk(
    client: &Client,
    base_url: &str,
    token: Option<&str>,
    req_body: &HyperframesJobRequest,
    dest_path: &Path,
) -> Result<u64> {
    let mut req = client
        .post(format!("{base_url}/v1/jobs/hyperframes"))
        .json(req_body);
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    let resp = req.send().await?;
    save_chunk_response(resp, dest_path).await
}

async fn save_chunk_response(resp: reqwest::Response, dest_path: &Path) -> Result<u64> {
    if !resp.status().is_success() {
        let s = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("HTTP {s}: {}", extract_error_msg(&body));
    }
    let tmp = dest_path.with_extension("part");
    let mut file = File::create(&tmp).await?;
    let mut stream = resp.bytes_stream();
    let mut total = 0u64;
    while let Some(item) = stream.next().await {
        let bytes = item?;
        total += bytes.len() as u64;
        file.write_all(&bytes).await?;
    }
    file.flush().await?;
    fs::rename(&tmp, dest_path).await?;
    Ok(total)
}

fn normalize_worker_url(raw: &str) -> String {
    let s = raw.trim().trim_end_matches('/');
    if s.starts_with("http://") || s.starts_with("https://") {
        s.to_string()
    } else {
        format!("http://{s}")
    }
}

fn extract_error_msg(raw: &str) -> String {
    if let Ok(err) = serde_json::from_str::<ErrorBody>(raw) {
        return err.error;
    }
    raw.trim().to_string()
}

fn print_summary(completions: &[ChunkCompletion], wall_secs: f64, output: &Path) {
    let compute_secs: f64 = completions.iter().map(|c| c.elapsed_secs).sum();
    let total_bytes: u64 = completions.iter().map(|c| c.bytes).sum();
    let mut per_node = std::collections::BTreeMap::<String, (usize, f64)>::new();
    for c in completions {
        let entry = per_node.entry(c.node_label.clone()).or_insert((0, 0.0));
        entry.0 += 1;
        entry.1 += c.elapsed_secs;
    }

    println!("\nDone: {}", output.display());
    println!(
        "  wall time:    {:.2}s (sum of chunk time: {:.2}s, effective speedup: {:.2}x)",
        wall_secs,
        compute_secs,
        if wall_secs > 0.0 {
            compute_secs / wall_secs
        } else {
            1.0
        }
    );
    println!(
        "  chunks data:  {:.1} MB across {} chunks",
        total_bytes as f64 / (1024.0 * 1024.0),
        completions.len()
    );
    for (node, (count, secs)) in per_node {
        println!("  - {:<14} {} chunk(s), {:.2}s total", node, count, secs);
    }
}
