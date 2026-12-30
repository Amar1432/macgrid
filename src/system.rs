use crate::protocol::{NodeInfo, PROTOCOL_VERSION};
use anyhow::{bail, Result};
use std::path::PathBuf;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct ToolInvocation {
    pub program: String,
    pub prefix_args: Vec<String>,
}

impl ToolInvocation {
    pub fn display_string(&self) -> String {
        if self.prefix_args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.prefix_args.join(" "))
        }
    }
}

pub fn parse_tool_override(raw: &str) -> Result<ToolInvocation> {
    let parts: Vec<String> = raw
        .split_whitespace()
        .map(|s| s.to_string())
        .collect();
    let Some((first, rest)) = parts.split_first() else {
        bail!("Empty command override");
    };
    Ok(ToolInvocation {
        program: first.clone(),
        prefix_args: rest.to_vec(),
    })
}

pub fn detect_hyperframes(override_cmd: Option<&str>) -> Option<ToolInvocation> {
    if let Some(raw) = override_cmd {
        return parse_tool_override(raw).ok();
    }
    if command_exists("hyperframes") {
        return Some(ToolInvocation {
            program: "hyperframes".to_string(),
            prefix_args: vec![],
        });
    }
    if command_exists("node") {
        if let Some(home) = dirs::home_dir() {
            let candidates = [
                home.join(".gemini/antigravity-cli/skills/hyperframes/scripts/plugin-cli.mjs"),
                home.join(".agents/skills/hyperframes/scripts/plugin-cli.mjs"),
            ];
            for path in candidates {
                if path.is_file() {
                    return Some(ToolInvocation {
                        program: "node".to_string(),
                        prefix_args: vec![path.to_string_lossy().to_string()],
                    });
                }
            }
        }
    }
    None
}

pub fn command_exists(bin: &str) -> bool {
    Command::new("which")
        .arg(bin)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn detect_hostname() -> String {
    Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| {
            if o.status.success() {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
            None
        })
        .unwrap_or_else(|| "unknown-mac".to_string())
}

pub fn detect_cpu_brand() -> String {
    if cfg!(target_os = "macos") {
        if let Some(val) = run_capture("sysctl", &["-n", "machdep.cpu.brand_string"]) {
            return val;
        }
    }
    std::env::consts::ARCH.to_string()
}

pub fn detect_cpu_cores() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

pub fn detect_total_ram_bytes() -> u64 {
    if cfg!(target_os = "macos") {
        if let Some(val) = run_capture("sysctl", &["-n", "hw.memsize"]) {
            if let Ok(bytes) = val.parse::<u64>() {
                return bytes;
            }
        }
    }
    0
}

pub fn detect_battery() -> (Option<u8>, Option<bool>) {
    if !cfg!(target_os = "macos") {
        return (None, None);
    }
    let Some(out) = run_capture("pmset", &["-g", "batt"]) else {
        return (None, None);
    };
    let on_ac = if out.contains("AC Power") {
        Some(true)
    } else if out.contains("Battery Power") {
        Some(false)
    } else {
        None
    };

    let pct = out
        .split_whitespace()
        .find(|tok| tok.ends_with("%;"))
        .and_then(|tok| tok.trim_end_matches("%;").parse::<u8>().ok());

    (pct, on_ac)
}

pub fn detect_ffmpeg_info() -> (Option<String>, bool) {
    let version = run_capture("ffmpeg", &["-version"])
        .and_then(|s| s.lines().next().map(|l| l.trim().to_string()));
    if version.is_none() {
        return (None, false);
    }
    let has_vt = run_capture("ffmpeg", &["-hide_banner", "-encoders"])
        .map(|s| s.contains("h264_videotoolbox"))
        .unwrap_or(false);
    (version, has_vt)
}

pub fn detect_hyperframes_version(inv: Option<&ToolInvocation>) -> Option<String> {
    let inv = inv?;
    let mut cmd = Command::new(&inv.program);
    cmd.args(&inv.prefix_args).arg("--version");
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let line = if !stdout.is_empty() {
        stdout
    } else {
        stderr
    };
    line.lines().next().map(|l| l.trim().to_string())
}

pub fn default_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("macgrid")
}

#[derive(Debug, Clone)]
pub struct StaticHostCaps {
    pub id: String,
    pub hostname: String,
    pub cpu_brand: String,
    pub cpu_cores: usize,
    pub total_ram_bytes: u64,
    pub ffmpeg_version: Option<String>,
    pub has_videotoolbox: bool,
    pub hyperframes_inv: Option<ToolInvocation>,
    pub hyperframes_version: Option<String>,
}

impl StaticHostCaps {
    pub fn probe(node_id: String, hf_override: Option<&str>) -> Self {
        let (ffmpeg_version, has_videotoolbox) = detect_ffmpeg_info();
        let hyperframes_inv = detect_hyperframes(hf_override);
        let hyperframes_version = detect_hyperframes_version(hyperframes_inv.as_ref());
        Self {
            id: node_id,
            hostname: detect_hostname(),
            cpu_brand: detect_cpu_brand(),
            cpu_cores: detect_cpu_cores(),
            total_ram_bytes: detect_total_ram_bytes(),
            ffmpeg_version,
            has_videotoolbox,
            hyperframes_inv,
            hyperframes_version,
        }
    }

    pub fn to_node_info(
        &self,
        busy_jobs: usize,
        max_jobs: usize,
        pause_on_battery_pct: Option<u8>,
    ) -> NodeInfo {
        let (battery_pct, on_ac_power) = detect_battery();
        let mut accepting_jobs = busy_jobs < max_jobs;
        let mut pause_reason = None;

        if let (Some(threshold), Some(false), Some(pct)) =
            (pause_on_battery_pct, on_ac_power, battery_pct)
        {
            if pct < threshold {
                accepting_jobs = false;
                pause_reason = Some(format!(
                    "on battery ({pct}% < pause threshold {threshold}%)"
                ));
            }
        }

        NodeInfo {
            protocol_version: PROTOCOL_VERSION,
            id: self.id.clone(),
            hostname: self.hostname.clone(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            cpu_brand: self.cpu_brand.clone(),
            cpu_cores: self.cpu_cores,
            total_ram_bytes: self.total_ram_bytes,
            battery_pct,
            on_ac_power,
            ffmpeg_version: self.ffmpeg_version.clone(),
            has_videotoolbox: self.has_videotoolbox,
            hyperframes_version: self.hyperframes_version.clone(),
            hyperframes_available: self.hyperframes_inv.is_some(),
            busy_jobs,
            max_jobs,
            accepting_jobs,
            pause_reason,
        }
    }
}

fn run_capture(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}
