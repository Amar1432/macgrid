use crate::discovery::Advertiser;
use crate::media::unpack_tar_gz_safe;
use crate::protocol::{
    validate_ext, validate_sha256, AssetCheckResponse, ErrorBody, FfmpegJobRequest,
    HyperframesJobRequest, PROTOCOL_VERSION,
};
use crate::runner::{run_ffmpeg_chunk, run_hyperframes_chunk};
use crate::system::StaticHostCaps;
use anyhow::{Context, Result};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path as AxumPath, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tokio::fs::{self, File};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_util::io::ReaderStream;

#[derive(Clone)]
pub struct WorkerState {
    pub caps: Arc<StaticHostCaps>,
    pub token: Arc<String>,
    pub cache_dir: PathBuf,
    pub max_jobs: usize,
    pub pause_on_battery_pct: Option<u8>,
    pub busy_jobs: Arc<AtomicUsize>,
    pub semaphore: Arc<Semaphore>,
}

impl WorkerState {
    fn media_dir(&self) -> PathBuf {
        self.cache_dir.join("media")
    }

    fn projects_dir(&self) -> PathBuf {
        self.cache_dir.join("projects")
    }

    fn tmp_dir(&self) -> PathBuf {
        self.cache_dir.join("tmp")
    }

    fn find_media_path(&self, hash: &str) -> Option<PathBuf> {
        let dir = self.media_dir();
        let entries = std::fs::read_dir(dir).ok()?;
        let prefix = format!("{hash}.");
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(&prefix) && entry.path().is_file() {
                return Some(entry.path());
            }
        }
        None
    }

    fn project_path(&self, hash: &str) -> PathBuf {
        self.projects_dir().join(hash)
    }
}

pub struct WorkerConfig {
    pub bind: String,
    pub port: u16,
    pub token: String,
    pub cache_dir: PathBuf,
    pub max_jobs: usize,
    pub pause_on_battery_pct: Option<u8>,
    pub advertise_mdns: bool,
    pub hyperframes_override: Option<String>,
}

pub async fn run_worker_server(cfg: WorkerConfig) -> Result<()> {
    fs::create_dir_all(cfg.cache_dir.join("media")).await?;
    fs::create_dir_all(cfg.cache_dir.join("projects")).await?;
    fs::create_dir_all(cfg.cache_dir.join("tmp")).await?;

    let node_id = uuid::Uuid::new_v4().simple().to_string();
    let caps = Arc::new(StaticHostCaps::probe(
        node_id,
        cfg.hyperframes_override.as_deref(),
    ));

    let max_jobs = cfg.max_jobs.max(1);
    let state = WorkerState {
        caps: caps.clone(),
        token: Arc::new(cfg.token.clone()),
        cache_dir: cfg.cache_dir.clone(),
        max_jobs,
        pause_on_battery_pct: cfg.pause_on_battery_pct,
        busy_jobs: Arc::new(AtomicUsize::new(0)),
        semaphore: Arc::new(Semaphore::new(max_jobs)),
    };

    let addr: SocketAddr = format!("{}:{}", cfg.bind, cfg.port)
        .parse()
        .context("Invalid bind address or port")?;
    let listener = TcpListener::bind(addr)
        .await
        .with_context(|| format!("Failed to bind {addr}"))?;

    let advertiser = if cfg.advertise_mdns {
        match Advertiser::register(
            &caps.id,
            &caps.hostname,
            cfg.port,
            &caps.cpu_brand,
            caps.cpu_cores,
            caps.hyperframes_inv.is_some(),
            caps.has_videotoolbox,
        ) {
            Ok(adv) => Some(adv),
            Err(e) => {
                tracing::warn!("mDNS advertise failed (direct --workers URL still works): {e}");
                None
            }
        }
    } else {
        None
    };

    let ram_gb = caps.total_ram_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    println!("macgrid worker listening on http://{addr}");
    println!("  node:        {} ({})", caps.hostname, &caps.id[..8]);
    println!("  chip:        {} ({} cores, {:.1} GB RAM)", caps.cpu_brand, caps.cpu_cores, ram_gb);
    println!("  ffmpeg:      {} (videotoolbox: {})", caps.ffmpeg_version.as_deref().unwrap_or("MISSING"), caps.has_videotoolbox);
    println!(
        "  hyperframes: {}",
        caps.hyperframes_inv
            .as_ref()
            .map(|i| format!(
                "{} ({})",
                caps.hyperframes_version.as_deref().unwrap_or("detected"),
                i.display_string()
            ))
            .unwrap_or_else(|| "NOT FOUND".to_string())
    );
    println!("  mDNS:        {}", if advertiser.is_some() { "_macgrid._tcp.local. (active)" } else { "disabled" });
    println!("  max jobs:    {}", max_jobs);
    if let Some(p) = cfg.pause_on_battery_pct {
        println!("  battery:     pause below {}% when unplugged", p);
    }
    println!("  cache dir:   {}", cfg.cache_dir.display());
    println!("  auth token:  {}", cfg.token);
    println!("  (Run `macgrid render-ffmpeg` or `macgrid render-hyperframes` on your main Mac with MACGRID_TOKEN=<token>)");

    let protected = Router::new()
        .route("/v1/info", get(get_info))
        .route("/v1/assets/media/:hash", get(check_media).put(upload_media))
        .route(
            "/v1/assets/project/:hash",
            get(check_project).put(upload_project),
        )
        .route("/v1/jobs/ffmpeg", post(handle_ffmpeg_job))
        .route("/v1/jobs/hyperframes", post(handle_hyperframes_job))
        .layer(middleware::from_fn_with_state(state.clone(), auth_middleware));

    let app = Router::new()
        .route("/ping", get(ping))
        .merge(protected)
        .layer(DefaultBodyLimit::disable())
        .with_state(state);

    let server = axum::serve(listener, app).with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
        println!("\nShutting down macgrid worker...");
    });

    let res = server.await;
    if let Some(adv) = advertiser {
        adv.shutdown();
    }
    res.context("Worker HTTP server error")
}

async fn ping() -> impl IntoResponse {
    Json(serde_json::json!({
        "ok": true,
        "service": "macgrid",
        "protocol_version": PROTOCOL_VERSION
    }))
}

async fn auth_middleware(
    State(state): State<WorkerState>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Response {
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "));

    let Some(provided) = provided else {
        return api_error(StatusCode::UNAUTHORIZED, "Missing Bearer authorization token");
    };

    let expected = state.token.as_bytes();
    let given = provided.as_bytes();
    let matched = expected.len() == given.len() && bool::from(expected.ct_eq(given));
    if !matched {
        return api_error(StatusCode::UNAUTHORIZED, "Invalid authorization token");
    }

    next.run(request).await
}

async fn get_info(State(state): State<WorkerState>) -> impl IntoResponse {
    let busy = state.busy_jobs.load(Ordering::SeqCst);
    Json(state.caps.to_node_info(busy, state.max_jobs, state.pause_on_battery_pct))
}

async fn check_media(
    State(state): State<WorkerState>,
    AxumPath(hash): AxumPath<String>,
) -> Response {
    if let Err(e) = validate_sha256(&hash) {
        return api_error(StatusCode::BAD_REQUEST, e.to_string());
    }
    let exists = state.find_media_path(&hash).is_some();
    Json(AssetCheckResponse {
        hash,
        exists,
        kind: "media".to_string(),
    })
    .into_response()
}

#[derive(Deserialize)]
struct ExtQuery {
    ext: Option<String>,
}

async fn upload_media(
    State(state): State<WorkerState>,
    AxumPath(hash): AxumPath<String>,
    Query(q): Query<ExtQuery>,
    body: Body,
) -> Response {
    if let Err(e) = validate_sha256(&hash) {
        return api_error(StatusCode::BAD_REQUEST, e.to_string());
    }
    let ext = q.ext.unwrap_or_else(|| "mp4".to_string());
    if let Err(e) = validate_ext(&ext) {
        return api_error(StatusCode::BAD_REQUEST, e.to_string());
    }

    let tmp_path = state
        .tmp_dir()
        .join(format!("upload-{}-{}.part", hash, uuid::Uuid::new_v4().simple()));
    let actual_hash = match stream_body_to_file_and_hash(body, &tmp_path).await {
        Ok(h) => h,
        Err(e) => {
            let _ = fs::remove_file(&tmp_path).await;
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
    };

    if actual_hash != hash {
        let _ = fs::remove_file(&tmp_path).await;
        return api_error(
            StatusCode::BAD_REQUEST,
            format!("SHA-256 mismatch: expected {hash}, got {actual_hash}"),
        );
    }

    let dest = state.media_dir().join(format!("{hash}.{ext}"));
    if let Err(e) = fs::rename(&tmp_path, &dest).await {
        let _ = fs::remove_file(&tmp_path).await;
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }

    tracing::info!("Cached media asset {} ({})", &hash[..12], dest.display());
    Json(AssetCheckResponse {
        hash,
        exists: true,
        kind: "media".to_string(),
    })
    .into_response()
}

async fn check_project(
    State(state): State<WorkerState>,
    AxumPath(hash): AxumPath<String>,
) -> Response {
    if let Err(e) = validate_sha256(&hash) {
        return api_error(StatusCode::BAD_REQUEST, e.to_string());
    }
    let exists = state.project_path(&hash).is_dir();
    Json(AssetCheckResponse {
        hash,
        exists,
        kind: "project".to_string(),
    })
    .into_response()
}

async fn upload_project(
    State(state): State<WorkerState>,
    AxumPath(hash): AxumPath<String>,
    body: Body,
) -> Response {
    if let Err(e) = validate_sha256(&hash) {
        return api_error(StatusCode::BAD_REQUEST, e.to_string());
    }

    let tmp_tar = state
        .tmp_dir()
        .join(format!("proj-{}-{}.tar.gz", hash, uuid::Uuid::new_v4().simple()));
    if let Err(e) = stream_body_to_file_and_hash(body, &tmp_tar).await {
        let _ = fs::remove_file(&tmp_tar).await;
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }

    let dest_dir = state.project_path(&hash);
    let tmp_tar_clone = tmp_tar.clone();
    let dest_clone = dest_dir.clone();
    let unpack_res = tokio::task::spawn_blocking(move || unpack_tar_gz_safe(&tmp_tar_clone, &dest_clone)).await;
    let _ = fs::remove_file(&tmp_tar).await;

    match unpack_res {
        Ok(Ok(())) => {
            tracing::info!("Cached project bundle {}", &hash[..12]);
            Json(AssetCheckResponse {
                hash,
                exists: true,
                kind: "project".to_string(),
            })
            .into_response()
        }
        Ok(Err(e)) => api_error(StatusCode::BAD_REQUEST, format!("Unpack failed: {e}")),
        Err(e) => api_error(StatusCode::INTERNAL_SERVER_ERROR, format!("Unpack task failed: {e}")),
    }
}

async fn handle_ffmpeg_job(
    State(state): State<WorkerState>,
    Json(req): Json<FfmpegJobRequest>,
) -> Response {
    if let Err(resp) = check_accepting_jobs(&state) {
        return resp;
    }
    if state.caps.ffmpeg_version.is_none() {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, "ffmpeg not installed on worker");
    }
    if let Err(e) = validate_sha256(&req.asset_hash) {
        return api_error(StatusCode::BAD_REQUEST, e.to_string());
    }
    if let Err(e) = validate_ext(&req.output_ext) {
        return api_error(StatusCode::BAD_REQUEST, e.to_string());
    }

    let Some(source_path) = state.find_media_path(&req.asset_hash) else {
        return api_error(StatusCode::NOT_FOUND, "Media asset not found in cache");
    };

    let Ok(_permit) = state.semaphore.clone().try_acquire_owned() else {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, "Worker is at max concurrency");
    };
    state.busy_jobs.fetch_add(1, Ordering::SeqCst);

    let out_path = state.tmp_dir().join(format!(
        "job-{}-c{:04}.{}",
        uuid::Uuid::new_v4().simple(),
        req.chunk.index,
        req.output_ext
    ));

    let started = std::time::Instant::now();
    tracing::info!(
        "Running ffmpeg job {} chunk {}/{} ({:.2}s..{:.2}s)",
        req.job_id,
        req.chunk.index + 1,
        req.chunk.total,
        req.chunk.start_secs,
        req.chunk.end_secs
    );

    let run_res = run_ffmpeg_chunk(&req, &source_path, &out_path).await;
    state.busy_jobs.fetch_sub(1, Ordering::SeqCst);

    if let Err(e) = run_res {
        let _ = fs::remove_file(&out_path).await;
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }

    tracing::info!(
        "Finished ffmpeg chunk {}/{} in {:.2}s",
        req.chunk.index + 1,
        req.chunk.total,
        started.elapsed().as_secs_f64()
    );

    stream_and_delete_file(out_path).await
}

async fn handle_hyperframes_job(
    State(state): State<WorkerState>,
    Json(req): Json<HyperframesJobRequest>,
) -> Response {
    if let Err(resp) = check_accepting_jobs(&state) {
        return resp;
    }
    let Some(hf_inv) = state.caps.hyperframes_inv.clone() else {
        return api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "HyperFrames CLI not detected on worker",
        );
    };
    if let Err(e) = validate_sha256(&req.asset_hash) {
        return api_error(StatusCode::BAD_REQUEST, e.to_string());
    }

    let project_dir = state.project_path(&req.asset_hash);
    if !project_dir.is_dir() {
        return api_error(StatusCode::NOT_FOUND, "Project bundle not found in cache");
    }

    let Ok(_permit) = state.semaphore.clone().try_acquire_owned() else {
        return api_error(StatusCode::SERVICE_UNAVAILABLE, "Worker is at max concurrency");
    };
    state.busy_jobs.fetch_add(1, Ordering::SeqCst);

    let out_path = state.tmp_dir().join(format!(
        "hf-{}-c{:04}.{}",
        uuid::Uuid::new_v4().simple(),
        req.chunk.index,
        req.format
    ));

    let started = std::time::Instant::now();
    tracing::info!(
        "Running hyperframes job {} chunk {}/{} ({:.2}s..{:.2}s)",
        req.job_id,
        req.chunk.index + 1,
        req.chunk.total,
        req.chunk.start_secs,
        req.chunk.end_secs
    );

    let run_res = run_hyperframes_chunk(&hf_inv, &req, &project_dir, &out_path).await;
    state.busy_jobs.fetch_sub(1, Ordering::SeqCst);

    if let Err(e) = run_res {
        let _ = fs::remove_file(&out_path).await;
        return api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }

    tracing::info!(
        "Finished hyperframes chunk {}/{} in {:.2}s",
        req.chunk.index + 1,
        req.chunk.total,
        started.elapsed().as_secs_f64()
    );

    stream_and_delete_file(out_path).await
}

fn check_accepting_jobs(state: &WorkerState) -> std::result::Result<(), Response> {
    let busy = state.busy_jobs.load(Ordering::SeqCst);
    let info = state
        .caps
        .to_node_info(busy, state.max_jobs, state.pause_on_battery_pct);
    if let Some(reason) = info.pause_reason {
        return Err(api_error(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("Worker paused: {reason}"),
        ));
    }
    Ok(())
}

async fn stream_body_to_file_and_hash(body: Body, dest: &PathBuf) -> Result<String> {
    let mut file = File::create(dest).await?;
    let mut hasher = Sha256::new();
    let mut stream = body.into_data_stream();

    while let Some(chunk) = stream.next().await {
        let bytes = chunk.context("Error reading upload stream")?;
        hasher.update(&bytes);
        file.write_all(&bytes).await?;
    }
    file.flush().await?;
    Ok(hex::encode(hasher.finalize()))
}

async fn stream_and_delete_file(path: PathBuf) -> Response {
    let len = match fs::metadata(&path).await {
        Ok(m) => m.len(),
        Err(e) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let file = match File::open(&path).await {
        Ok(f) => f,
        Err(e) => return api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };

    let reader_stream = ReaderStream::with_capacity(file, 256 * 1024);
    let cleanup_path = path.clone();
    let body_stream = futures_util::stream::unfold(
        (reader_stream, Some(cleanup_path)),
        |(mut rs, cleanup)| async move {
            match rs.next().await {
                Some(item) => Some((item, (rs, cleanup))),
                None => {
                    if let Some(p) = cleanup {
                        let _ = fs::remove_file(&p).await;
                    }
                    None
                }
            }
        },
    );

    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, len.to_string())
        .body(Body::from_stream(body_stream))
        .unwrap_or_else(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

fn api_error(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(ErrorBody {
            error: message.into(),
        }),
    )
        .into_response()
}
