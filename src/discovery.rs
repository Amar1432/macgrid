use crate::protocol::SERVICE_TYPE;
use anyhow::{Context, Result};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, ToSocketAddrs};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct DiscoveredWorker {
    pub fullname: String,
    pub hostname: String,
    pub ip: IpAddr,
    pub port: u16,
    pub cpu_brand: Option<String>,
    pub cores: Option<usize>,
}

impl DiscoveredWorker {
    pub fn base_url(&self) -> String {
        match self.ip {
            IpAddr::V4(v4) => format!("http://{v4}:{}", self.port),
            IpAddr::V6(v6) => format!("http://[{v6}]:{}", self.port),
        }
    }
}

pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertiser {
    pub fn register(
        node_id: &str,
        hostname: &str,
        port: u16,
        cpu_brand: &str,
        cores: usize,
        has_hf: bool,
        has_vt: bool,
    ) -> Result<Self> {
        let daemon = ServiceDaemon::new().context("Failed to start mDNS daemon")?;
        let clean_host = sanitize_label(hostname);
        let instance_name = format!("{}-{}", clean_host, &node_id[..node_id.len().min(6)]);
        let host_fqdn = format!("{clean_host}.local.");

        let mut props = HashMap::new();
        props.insert("id".to_string(), node_id.to_string());
        props.insert("cpu".to_string(), cpu_brand.to_string());
        props.insert("cores".to_string(), cores.to_string());
        props.insert("hf".to_string(), if has_hf { "1" } else { "0" }.to_string());
        props.insert("vt".to_string(), if has_vt { "1" } else { "0" }.to_string());

        let service_info = ServiceInfo::new(
            SERVICE_TYPE,
            &instance_name,
            &host_fqdn,
            "",
            port,
            props,
        )
        .context("Failed to build mDNS service info")?
        .enable_addr_auto();

        let fullname = service_info.get_fullname().to_string();
        daemon
            .register(service_info)
            .context("Failed to register mDNS service")?;

        Ok(Self { daemon, fullname })
    }

    pub fn shutdown(self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

pub async fn discover_workers(timeout: Duration) -> Result<Vec<DiscoveredWorker>> {
    let mdns = ServiceDaemon::new().context("Failed to start mDNS browser")?;
    let receiver = mdns
        .browse(SERVICE_TYPE)
        .context("Failed to browse _macgrid._tcp.local.")?;

    let deadline = Instant::now() + timeout;
    let mut found_by_id: HashMap<String, DiscoveredWorker> = HashMap::new();

    tokio::task::spawn_blocking(move || {
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let wait = remaining.min(Duration::from_millis(200));
            match receiver.recv_timeout(wait) {
                Ok(ServiceEvent::ServiceResolved(info)) => {
                    if let Some(ip) = pick_best_ip(info.get_addresses()) {
                        let props = info.get_properties();
                        let dedup_key = props
                            .get_property_val_str("id")
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| info.get_fullname().to_string());

                        let candidate = DiscoveredWorker {
                            fullname: info.get_fullname().to_string(),
                            hostname: info
                                .get_hostname()
                                .trim_end_matches('.')
                                .to_string(),
                            ip,
                            port: info.get_port(),
                            cpu_brand: props
                                .get_property_val_str("cpu")
                                .map(|s| s.to_string()),
                            cores: props
                                .get_property_val_str("cores")
                                .and_then(|s| s.parse().ok()),
                        };

                        match found_by_id.get(&dedup_key) {
                            None => {
                                found_by_id.insert(dedup_key, candidate);
                            }
                            Some(existing) if ip_rank(candidate.ip) > ip_rank(existing.ip) => {
                                found_by_id.insert(dedup_key, candidate);
                            }
                            Some(_) => {}
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => {}
            }
        }
        let _ = mdns.shutdown();
        let mut list: Vec<DiscoveredWorker> = found_by_id
            .into_values()
            .map(|mut w| {
                // On macOS, multi-interface Bonjour replies can deliver link-local IPv6 (fe80::)
                // without the IPv4 A record. Resolve the .local hostname via the OS resolver
                // so HTTP connects cleanly over IPv4 without needing an IPv6 scope ID.
                if ip_rank(w.ip) < 3 {
                    if let Some(resolved_ip) = resolve_preferred_ip(&w.hostname, w.port) {
                        if ip_rank(resolved_ip) > ip_rank(w.ip) {
                            w.ip = resolved_ip;
                        }
                    }
                }
                w
            })
            .collect();
        list.sort_by(|a, b| a.fullname.cmp(&b.fullname));
        list
    })
    .await
    .context("mDNS discovery task panicked")
}

fn resolve_preferred_ip(hostname: &str, port: u16) -> Option<IpAddr> {
    let addrs = (hostname, port).to_socket_addrs().ok()?;
    addrs.map(|sa| sa.ip()).max_by_key(|ip| ip_rank(*ip))
}

fn ip_rank(ip: IpAddr) -> u8 {
    match ip {
        IpAddr::V4(a) if !a.is_loopback() && !a.is_link_local() => 4,
        IpAddr::V4(a) if !a.is_loopback() => 3,
        IpAddr::V6(a) if !a.is_loopback() && !a.is_unicast_link_local() => 2,
        IpAddr::V4(_) => 1,
        IpAddr::V6(_) => 0,
    }
}

fn pick_best_ip(addrs: &HashSet<IpAddr>) -> Option<IpAddr> {
    addrs.iter().copied().max_by_key(|ip| ip_rank(*ip))
}

fn sanitize_label(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "macgrid-node".to_string()
    } else {
        trimmed.chars().take(40).collect()
    }
}
