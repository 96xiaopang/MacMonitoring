//! Network throughput via `getifaddrs` per-interface byte counters.

use std::collections::HashMap;

use libc::{AF_INET, AF_INET6, AF_LINK, IFF_UP, freeifaddrs, getifaddrs, ifaddrs, if_data};

#[derive(Clone, Copy, Default, Debug)]
pub struct NetRates {
    /// Bytes per second in.
    pub rx: f64,
    /// Bytes per second out.
    pub tx: f64,
}

#[derive(Clone, Debug)]
pub struct IfInfo {
    pub name: String,
    /// Human label: Wi-Fi for en0, Ethernet for en1+, etc.
    pub label: String,
    pub up: bool,
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    /// Bytes per second over the last sample interval.
    pub rx_rate: f64,
    pub tx_rate: f64,
}

impl IfInfo {
    pub fn display_name(bsd: &str) -> String {
        match bsd {
            "lo0" => "Loopback".into(),
            n if n.starts_with("en0") => "Wi-Fi".into(),
            n if n.starts_with("en") => "Ethernet".into(),
            n if n.starts_with("bridge") => "Bridge".into(),
            n if n.starts_with("awdl") || n.starts_with("llw") => "AirDrop".into(),
            n if n.starts_with("utun") => "Tunnel".into(),
            n if n.starts_with("anpi") => "Network Processor".into(),
            n if n.starts_with("ap") => "Access Point".into(),
            n if n.starts_with("gif") => "GIF".into(),
            n if n.starts_with("stf") => "6to4".into(),
            n if n.starts_with("vlan") => "VLAN".into(),
            other => other.into(),
        }
    }
}

pub struct NetReader {
    prev: HashMap<String, (u64, u64)>,
}

impl NetReader {
    pub fn new() -> Self {
        Self {
            prev: HashMap::new(),
        }
    }

    /// Aggregate rates + per-interface snapshot with addresses and rates.
    pub fn sample(&mut self, dt: f64) -> (NetRates, Vec<IfInfo>) {
        let Some(mut ifaces) = read_ifaces() else {
            return (NetRates::default(), Vec::new());
        };
        let mut rx = 0u64;
        let mut tx = 0u64;
        let dt = dt.max(0.001);
        for ifc in &mut ifaces {
            if ifc.name.starts_with("lo") || ifc.name.starts_with("awdl") || ifc.name.starts_with("llw") {
                continue;
            }
            if let Some(prev) = self.prev.get(&ifc.name) {
                let drx = ifc.rx_bytes.saturating_sub(prev.0);
                let dtx = ifc.tx_bytes.saturating_sub(prev.1);
                rx += drx;
                tx += dtx;
                ifc.rx_rate = drx as f64 / dt;
                ifc.tx_rate = dtx as f64 / dt;
            }
        }
        self.prev = ifaces
            .iter()
            .map(|i| (i.name.clone(), (i.rx_bytes, i.tx_bytes)))
            .collect();
        (
            NetRates {
                rx: rx as f64 / dt,
                tx: tx as f64 / dt,
            },
            ifaces,
        )
    }
}

fn read_ifaces() -> Option<Vec<IfInfo>> {
    unsafe {
        let mut addrs: *mut ifaddrs = std::ptr::null_mut();
        if getifaddrs(&mut addrs) != 0 {
            return None;
        }
        // name → (info, link counters seen?)
        let mut map: HashMap<String, IfInfo> = HashMap::new();
        let mut cursor = addrs;
        while !cursor.is_null() {
            let ifa = &*cursor;
            cursor = ifa.ifa_next;
            let Some(cname) = (ifa.ifa_name as *const std::ffi::c_char).as_ref() else {
                continue;
            };
            let name = std::ffi::CStr::from_ptr(cname as *const _)
                .to_string_lossy()
                .into_owned();
            if ifa.ifa_addr.is_null() {
                continue;
            }
            let family = (*ifa.ifa_addr).sa_family as i32;
            let entry = map
                .entry(name.clone())
                .or_insert_with(|| IfInfo {
                    label: IfInfo::display_name(&name),
                    name: name.clone(),
                    up: (ifa.ifa_flags as i32 & IFF_UP) != 0,
                    ipv4: Vec::new(),
                    ipv6: Vec::new(),
                    rx_bytes: 0,
                    tx_bytes: 0,
                    rx_rate: 0.0,
                    tx_rate: 0.0,
                });
            match family {
                AF_LINK => {
                    let data = ifa.ifa_data as *const if_data;
                    if !data.is_null() {
                        entry.rx_bytes = (*data).ifi_ibytes as u64;
                        entry.tx_bytes = (*data).ifi_obytes as u64;
                    }
                }
                AF_INET => {
                    if let Some(addr) = sockaddr_to_string(ifa.ifa_addr) {
                        entry.ipv4.push(addr);
                    }
                }
                AF_INET6 => {
                    if let Some(addr) = sockaddr_to_string(ifa.ifa_addr) {
                        // Trim scope id for display.
                        let short = addr.split('%').next().unwrap_or(&addr).to_string();
                        entry.ipv6.push(short);
                    }
                }
                _ => {}
            }
        }
        freeifaddrs(addrs);
        let mut out: Vec<IfInfo> = map.into_values().collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Some(out)
    }
}

fn sockaddr_to_string(sa: *const libc::sockaddr) -> Option<String> {
    unsafe {
        match (*sa).sa_family as i32 {
            AF_INET => {
                let a = sa.cast::<libc::sockaddr_in>();
                // s_addr is stored in network byte order; read the raw bytes
                // instead of byte-swapping the integer (wrong on little-endian).
                let b = (*a).sin_addr.s_addr.to_ne_bytes();
                Some(format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3]))
            }
            AF_INET6 => {
                let a = sa.cast::<libc::sockaddr_in6>();
                let seg = (*a).sin6_addr.s6_addr;
                let mut out = String::new();
                for i in 0..8 {
                    if i > 0 {
                        out.push(':');
                    }
                    out.push_str(&format!("{:02x}{:02x}", seg[i * 2], seg[i * 2 + 1]));
                }
                // Compress the longest zero run (RFC 5952) for readability.
                Some(compress_v6(&out))
            }
            _ => None,
        }
    }
}

fn compress_v6(expanded: &str) -> String {
    let groups: Vec<&str> = expanded.split(':').collect();
    let mut best_start = usize::MAX;
    let mut best_len = 0;
    let mut i = 0;
    while i < groups.len() {
        if groups[i] == "00" {
            let mut j = i;
            while j < groups.len() && groups[j] == "00" {
                j += 1;
            }
            if j - i > best_len {
                best_len = j - i;
                best_start = i;
            }
            i = j;
        } else {
            i += 1;
        }
    }
    if best_len < 2 {
        // Just trim leading zeros in each group.
        return groups
            .iter()
            .map(|g| g.trim_start_matches('0').to_string())
            .collect::<Vec<_>>()
            .join(":");
    }
    let left: Vec<String> = groups[..best_start]
        .iter()
        .map(|g| g.trim_start_matches('0').to_string())
        .collect();
    let right: Vec<String> = groups[best_start + best_len..]
        .iter()
        .map(|g| g.trim_start_matches('0').to_string())
        .collect();
    format!("{}::{}", left.join(":"), right.join(":"))
}

/// Per-process cumulative network bytes via `nettop` — libproc's rusage has
/// no per-process network counters, but nettop (libnettop) reports each
/// process's totals since it started. Returns pid -> (bytes_in, bytes_out).
pub fn nettop_per_proc() -> HashMap<i32, (u64, u64)> {
    let Ok(out) = std::process::Command::new("/usr/bin/nettop")
        .args(["-P", "-L", "1", "-x", "-J", "bytes_in,bytes_out"])
        .output()
    else {
        return HashMap::new();
    };
    if !out.status.success() {
        return HashMap::new();
    }
    // Rows look like "Name.pid,bytes_in,bytes_out," (the header row has no
    // pid and is dropped by the parse).
    let text = String::from_utf8_lossy(&out.stdout);
    let mut map = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split(',');
        let Some((name, pid)) = parts.next().unwrap_or("").rsplit_once('.') else {
            continue;
        };
        let Ok(pid) = pid.parse::<i32>() else { continue };
        let Ok(bin) = parts.next().unwrap_or("").trim().parse::<u64>() else {
            continue;
        };
        let Ok(bout) = parts.next().unwrap_or("").trim().parse::<u64>() else {
            continue;
        };
        let _ = name;
        map.insert(pid, (bin, bout));
    }
    map
}

/// Public IP as seen by the internet, for the network panel header.
#[derive(Clone, Debug)]
pub struct PublicIp {
    pub ip: String,
    #[allow(dead_code)]
    pub country: String,
    /// Two-letter country code, for the flag emoji.
    pub cc: String,
}

/// Query ip-api.com (free, no key, reachable from CN without a proxy).
pub fn fetch_public_ip() -> Option<PublicIp> {
    let out = std::process::Command::new("/usr/bin/curl")
        .args([
            "-s",
            "--max-time",
            "6",
            "http://ip-api.com/json/?fields=query,countryCode,country",
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let body = String::from_utf8_lossy(&out.stdout);
    Some(PublicIp {
        ip: json_str(&body, "query")?.to_string(),
        cc: json_str(&body, "countryCode")?.to_string(),
        country: json_str(&body, "country").unwrap_or("").to_string(),
    })
}

/// Minimal string-field extractor for the flat ip-api.com response.
fn json_str<'a>(v: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\":\"");
    let start = v.find(&pat)? + pat.len();
    let rest = &v[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

/// Country code → flag emoji (regional indicator symbols).
pub fn flag_emoji(cc: &str) -> String {
    let letters: Vec<char> = cc.chars().filter(|c| c.is_ascii_alphabetic()).take(2).collect();
    if letters.len() != 2 {
        return String::new();
    }
    letters
        .iter()
        .map(|&c| char::from_u32(0x1F1E6 + (c.to_ascii_uppercase() as u32 - 'A' as u32)).unwrap_or(c))
        .collect()
}
