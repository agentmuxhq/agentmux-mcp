//! Zero-dependency Live VPS & Node System Monitor: CPU, Load Avg, RAM/Swap, Process-Tree RSS
//! (Daemon + Browser + CLI/FFmpeg workers), Disk Usage, and Network RX/TX throughput.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SysMonitorSnapshot {
    pub os: String,
    pub cpu_cores: usize,
    pub cpu_usage_pct: f64,
    pub load_avg: [f64; 3],
    pub ram_total_mb: f64,
    pub ram_used_mb: f64,
    pub ram_free_mb: f64,
    pub swap_total_mb: f64,
    pub swap_used_mb: f64,
    pub daemon_rss_mb: f64,
    pub browser_rss_mb: f64,
    pub worker_rss_mb: f64,
    pub disk_total_gb: f64,
    pub disk_used_gb: f64,
    pub disk_free_gb: f64,
    pub vault_size_mb: f64,
    pub net_rx_bytes: u64,
    pub net_tx_bytes: u64,
    pub net_rx_kbps: f64,
    pub net_tx_kbps: f64,
    pub active_api_workers: usize,
    pub max_api_workers: usize,
    pub active_heavy_workers: usize,
    pub max_heavy_workers: usize,
    pub browser_state: String,
}

struct NetPrev {
    rx: u64,
    tx: u64,
    at: Instant,
}

static NET_PREV: Mutex<Option<NetPrev>> = Mutex::new(None);

#[cfg(target_os = "linux")]
static CPU_PREV: Mutex<Option<(u64, u64)>> = Mutex::new(None);

fn dir_size_bytes(path: &Path, max_depth: usize) -> u64 {
    if max_depth == 0 || !path.exists() {
        return 0;
    }
    let Ok(rd) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut sum = 0u64;
    for e in rd.flatten() {
        let p = e.path();
        if let Ok(meta) = e.metadata() {
            if meta.is_file() {
                sum = sum.saturating_add(meta.len());
            } else if meta.is_dir() {
                sum = sum.saturating_add(dir_size_bytes(&p, max_depth - 1));
            }
        }
    }
    sum
}

pub fn process_tree_rss_mb(root_pid: u32) -> (f64, f64, f64) {
    // Returns (self_rss_mb, browser_rss_mb, worker_rss_mb) using `ps` across macOS and Linux.
    let out = std::process::Command::new("ps")
        .args(["-eo", "pid=,ppid=,rss=,comm="])
        .output();
    let Ok(out) = out else {
        return (0.0, 0.0, 0.0);
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut rows: Vec<(u32, u32, u64, String)> = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let Ok(pid) = parts[0].parse::<u32>() else { continue };
        let Ok(ppid) = parts[1].parse::<u32>() else { continue };
        let Ok(rss_kb) = parts[2].parse::<u64>() else { continue };
        let comm = parts[3..].join(" ").to_lowercase();
        rows.push((pid, ppid, rss_kb, comm));
    }

    let mut self_kb = 0u64;
    let mut browser_kb = 0u64;
    let mut worker_kb = 0u64;

    // Collect descendants of root_pid (plus standalone meshbot-managed chromium/xvfb processes)
    let mut tree = std::collections::HashSet::new();
    tree.insert(root_pid);
    loop {
        let before = tree.len();
        for (pid, ppid, _, _) in &rows {
            if tree.contains(ppid) {
                tree.insert(*pid);
            }
        }
        if tree.len() == before {
            break;
        }
    }

    for (pid, _, rss_kb, comm) in &rows {
        if *pid == root_pid {
            self_kb += *rss_kb;
        } else if tree.contains(pid) {
            if comm.contains("chrom") || comm.contains("xvfb") || comm.contains("lightpanda") {
                browser_kb += *rss_kb;
            } else {
                worker_kb += *rss_kb;
            }
        }
    }
    (
        self_kb as f64 / 1024.0,
        browser_kb as f64 / 1024.0,
        worker_kb as f64 / 1024.0,
    )
}

fn disk_stats_gb(path: &Path) -> (f64, f64, f64) {
    let target = if path.exists() { path } else { Path::new("/") };
    let Ok(out) = std::process::Command::new("df")
        .args(["-k", &target.to_string_lossy()])
        .output()
    else {
        return (0.0, 0.0, 0.0);
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let Some(line) = text.lines().nth(1) else {
        return (0.0, 0.0, 0.0);
    };
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 4 {
        return (0.0, 0.0, 0.0);
    }
    let total_kb = cols[1].parse::<f64>().unwrap_or(0.0);
    let used_kb = cols[2].parse::<f64>().unwrap_or(0.0);
    let avail_kb = cols[3].parse::<f64>().unwrap_or(0.0);
    (
        total_kb / (1024.0 * 1024.0),
        used_kb / (1024.0 * 1024.0),
        avail_kb / (1024.0 * 1024.0),
    )
}

#[cfg(target_os = "linux")]
fn platform_cpu_mem_net() -> (usize, f64, [f64; 3], f64, f64, f64, f64, f64, u64, u64) {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let mut cpu_pct = 0.0;
    if let Ok(stat) = std::fs::read_to_string("/proc/stat") {
        if let Some(first) = stat.lines().next() {
            let nums: Vec<u64> = first
                .split_whitespace()
                .skip(1)
                .filter_map(|x| x.parse::<u64>().ok())
                .collect();
            if nums.len() >= 4 {
                let idle = nums[3] + nums.get(4).copied().unwrap_or(0);
                let total: u64 = nums.iter().sum();
                let mut prev = CPU_PREV.lock().unwrap();
                if let Some((pt, pi)) = *prev {
                    let dt = total.saturating_sub(pt);
                    let di = idle.saturating_sub(pi);
                    if dt > 0 {
                        cpu_pct = ((dt.saturating_sub(di)) as f64 / dt as f64) * 100.0;
                    }
                }
                *prev = Some((total, idle));
            }
        }
    }
    let mut load = [0.0; 3];
    if let Ok(la) = std::fs::read_to_string("/proc/loadavg") {
        let p: Vec<f64> = la.split_whitespace().take(3).filter_map(|x| x.parse().ok()).collect();
        for i in 0..p.len().min(3) {
            load[i] = p[i];
        }
    }
    let (mut mem_total, mut mem_avail, mut swap_total, mut swap_free) = (0.0, 0.0, 0.0, 0.0);
    if let Ok(mi) = std::fs::read_to_string("/proc/meminfo") {
        for line in mi.lines() {
            let mut it = line.split_whitespace();
            let k = it.next().unwrap_or("");
            let v = it.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0;
            match k {
                "MemTotal:" => mem_total = v,
                "MemAvailable:" => mem_avail = v,
                "SwapTotal:" => swap_total = v,
                "SwapFree:" => swap_free = v,
                _ => {}
            }
        }
    }
    let (mut rx, mut tx) = (0u64, 0u64);
    if let Ok(nd) = std::fs::read_to_string("/proc/net/dev") {
        for line in nd.lines().skip(2) {
            let Some((iface, rest)) = line.split_once(':') else { continue };
            if iface.trim() == "lo" {
                continue;
            }
            let nums: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if nums.len() >= 9 {
                rx = rx.saturating_add(nums[0]);
                tx = tx.saturating_add(nums[8]);
            }
        }
    }
    (
        cores,
        cpu_pct,
        load,
        mem_total,
        (mem_total - mem_avail).max(0.0),
        mem_avail,
        swap_total,
        (swap_total - swap_free).max(0.0),
        rx,
        tx,
    )
}

#[cfg(not(target_os = "linux"))]
fn platform_cpu_mem_net() -> (usize, f64, [f64; 3], f64, f64, f64, f64, f64, u64, u64) {
    let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
    let mut load = [0.0; 3];
    if let Ok(out) = std::process::Command::new("sysctl").args(["-n", "vm.loadavg"]).output() {
        let s = String::from_utf8_lossy(&out.stdout);
        let nums: Vec<f64> = s
            .trim_matches(|c: char| c == '{' || c == '}' || c.is_whitespace())
            .split_whitespace()
            .filter_map(|x| x.parse().ok())
            .collect();
        for i in 0..nums.len().min(3) {
            load[i] = nums[i];
        }
    }
    let cpu_pct = ((load[0] / cores.max(1) as f64) * 100.0).clamp(0.0, 100.0);

    let total_mb = std::process::Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f64>().ok())
        .map(|b| b / (1024.0 * 1024.0))
        .unwrap_or(0.0);

    let mut free_mb = 0.0;
    if let Ok(out) = std::process::Command::new("vm_stat").output() {
        let s = String::from_utf8_lossy(&out.stdout);
        let page_size = s
            .lines()
            .next()
            .and_then(|l| l.split("page size of ").nth(1))
            .and_then(|r| r.split_whitespace().next())
            .and_then(|n| n.parse::<f64>().ok())
            .unwrap_or(16384.0);
        let mut free_pages = 0.0;
        let mut inactive_pages = 0.0;
        for line in s.lines() {
            if let Some(v) = line.strip_prefix("Pages free:") {
                free_pages = v.trim().trim_end_matches('.').parse().unwrap_or(0.0);
            } else if let Some(v) = line.strip_prefix("Pages inactive:") {
                inactive_pages = v.trim().trim_end_matches('.').parse().unwrap_or(0.0);
            }
        }
        free_mb = ((free_pages + inactive_pages) * page_size) / (1024.0 * 1024.0);
    }
    let used_mb = (total_mb - free_mb).max(0.0);

    let (mut rx, mut tx) = (0u64, 0u64);
    if let Ok(out) = std::process::Command::new("netstat").args(["-ibn"]).output() {
        let s = String::from_utf8_lossy(&out.stdout);
        for line in s.lines().skip(1) {
            let cols: Vec<&str> = line.split_whitespace().collect();
            if cols.len() >= 10 && cols[0] != "lo0" && cols[2].contains("<Link#") {
                rx = rx.saturating_add(cols[6].parse::<u64>().unwrap_or(0));
                tx = tx.saturating_add(cols[9].parse::<u64>().unwrap_or(0));
            }
        }
    }
    (cores, cpu_pct, load, total_mb, used_mb, free_mb, 0.0, 0.0, rx, tx)
}

pub fn sample() -> SysMonitorSnapshot {
    let (cores, cpu_pct, load, ram_total, ram_used, ram_free, swap_total, swap_used, rx, tx) =
        platform_cpu_mem_net();
    let (daemon_rss, browser_rss, worker_rss) = process_tree_rss_mb(std::process::id());
    let home = crate::config::home();
    let (disk_total_gb, disk_used_gb, disk_free_gb) = disk_stats_gb(&home);
    let vault_size_mb = dir_size_bytes(&home, 4) as f64 / (1024.0 * 1024.0);

    let (rx_kbps, tx_kbps) = {
        let mut guard = NET_PREV.lock().unwrap();
        let now = Instant::now();
        let rates = if let Some(prev) = guard.as_ref() {
            let dt = now.duration_since(prev.at).as_secs_f64().max(0.1);
            (
                rx.saturating_sub(prev.rx) as f64 / 1024.0 / dt,
                tx.saturating_sub(prev.tx) as f64 / 1024.0 / dt,
            )
        } else {
            (0.0, 0.0)
        };
        *guard = Some(NetPrev { rx, tx, at: now });
        rates
    };

    let (active_api, max_api, active_heavy, max_heavy) = crate::wakers::worker_slot_stats();
    let browser_state = crate::browser::status_label();

    SysMonitorSnapshot {
        os: std::env::consts::OS.to_string(),
        cpu_cores: cores,
        cpu_usage_pct: (cpu_pct * 10.0).round() / 10.0,
        load_avg: load,
        ram_total_mb: ram_total.round(),
        ram_used_mb: ram_used.round(),
        ram_free_mb: ram_free.round(),
        swap_total_mb: swap_total.round(),
        swap_used_mb: swap_used.round(),
        daemon_rss_mb: (daemon_rss * 10.0).round() / 10.0,
        browser_rss_mb: (browser_rss * 10.0).round() / 10.0,
        worker_rss_mb: (worker_rss * 10.0).round() / 10.0,
        disk_total_gb: (disk_total_gb * 10.0).round() / 10.0,
        disk_used_gb: (disk_used_gb * 10.0).round() / 10.0,
        disk_free_gb: (disk_free_gb * 10.0).round() / 10.0,
        vault_size_mb: (vault_size_mb * 10.0).round() / 10.0,
        net_rx_bytes: rx,
        net_tx_bytes: tx,
        net_rx_kbps: (rx_kbps * 10.0).round() / 10.0,
        net_tx_kbps: (tx_kbps * 10.0).round() / 10.0,
        active_api_workers: active_api,
        max_api_workers: max_api,
        active_heavy_workers: active_heavy,
        max_heavy_workers: max_heavy,
        browser_state,
    }
}
