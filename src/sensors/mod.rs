//! Unified sampling loop over all sensors.

pub mod battery;
pub mod cpu;
pub mod disk;
pub mod gpu;
pub mod iokit;
pub mod memory;
pub mod network;
pub mod processes;
pub mod smc;

use std::collections::HashMap;
use std::time::Instant;
use std::sync::Arc;

use battery::BatteryInfo;
use cpu::CpuUsage;
use disk::DiskRates;
use gpu::GpuInfo;
use memory::MemInfo;
use network::{IfInfo, NetRates};
pub use processes::ProcStat;

/// Sensor groups in display order (iStat-style panels).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum SensorGroup {
    Fans,
    CpuCore,
    GpuCore,
    Memory,
    Storage,
    Battery,
    Ambient,
    Other,
}

/// One discovered SMC key with a friendly group + label.
#[derive(Clone, Debug)]
pub struct SensorKey {
    pub key: [u8; 4],
    pub group: SensorGroup,
    pub label: String,
    /// Unit suffix for display (°, rpm, W, V).
    pub unit: &'static str,
    /// Display domain for the mini bar (min, max).
    pub domain: (f64, f64),
}

#[derive(Clone, Debug)]
pub struct SensorReading {
    pub label: String,
    pub value: f64,
    pub unit: &'static str,
    pub domain: (f64, f64),
    pub group: SensorGroup,
}

#[derive(Clone, Default, Debug)]
pub struct Power {
    pub system: Option<f64>,
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
}

/// One sampling tick.
#[derive(Clone, Debug)]
pub struct Sample {
    pub cpu: CpuUsage,
    pub cpu_cores: Vec<f32>,
    pub gpu: GpuInfo,
    pub mem: MemInfo,
    pub pages: memory::PageRates,
    pub net: NetRates,
    pub ifaces: Vec<IfInfo>,
    pub disk: DiskRates,
    pub battery: BatteryInfo,
    /// Per-process network rates are deltas between two nettop runs; true
    /// once a run had a previous one to diff against (false: "sampling…").
    pub net_procs_ready: bool,
    pub sensors: Vec<SensorReading>,
    pub power: Power,
    pub loadavg: [f64; 3],
    pub uptime_secs: u64,
    pub procs: Vec<ProcStat>,
}

impl Sample {
    /// Hottest CPU-core sensor reading.
    pub fn cpu_temp(&self) -> Option<f64> {
        self.sensors
            .iter()
            .filter(|s| s.group == SensorGroup::CpuCore)
            .map(|s| s.value)
            .fold(None, |a, v| Some(a.map_or(v, |m: f64| m.max(v))))
    }

    /// Hottest GPU-core sensor reading.
    pub fn gpu_temp(&self) -> Option<f64> {
        self.sensors
            .iter()
            .filter(|s| s.group == SensorGroup::GpuCore)
            .map(|s| s.value)
            .fold(None, |a, v| Some(a.map_or(v, |m: f64| m.max(v))))
    }
}

/// Curated SMC keys discovered once at startup.
pub struct SmcKeys {
    sensors: Vec<SensorKey>,
    power_gpu: Vec<[u8; 4]>,
}

/// Friendly labels following iStat's naming (best-effort per key pattern).
fn classify(k: [u8; 4], data_type: &[u8; 4]) -> Option<SensorKey> {
    let temp = |label: String, group| {
        Some(SensorKey {
            key: k,
            group,
            label,
            unit: "°",
            domain: (30.0, 110.0),
        })
    };
    let is_temp_type = data_type.starts_with(b"sp")
        || data_type.starts_with(b"fp")
        || data_type.starts_with(b"flt");

    if k[0] == b'T' && is_temp_type {
        let digits = |i: usize| k[i].is_ascii_digit();
        let suffix = String::from_utf8_lossy(&k[2..]).into_owned();
        return match k[1] {
            // Te*/Tp*: classic E-core / P-core sensors.
            b'e' => temp("能效核".into(), SensorGroup::CpuCore),
            b'p' => temp("性能核".into(), SensorGroup::CpuCore),
            // TCxy: per-cluster core sensors (cluster x, position y).
            b'C' if digits(2) && digits(3) => {
                temp(format!("核心 {}-{}", k[2] as char, k[3] as char), SensorGroup::CpuCore)
            }
            b'g' => temp("GPU".into(), SensorGroup::GpuCore),
            b'M' => temp("内存".into(), SensorGroup::Memory),
            b'S' => temp("硬盘".into(), SensorGroup::Storage),
            b'B' => temp("电池".into(), SensorGroup::Battery),
            b'A' => temp(format!("环境 {suffix}"), SensorGroup::Ambient),
            // Anything else (TD00, TDER, …) is an undocumented diode with no
            // useful identity — iStat hides these too, so drop them.
            _ => None,
        };
    }
    if k[0] == b'F' && k.len() >= 3 && k[2..] == *b"Ac" {
        return Some(SensorKey {
            key: k,
            group: SensorGroup::Fans,
            label: "风扇".into(),
            unit: " rpm",
            domain: (0.0, 6500.0),
        });
    }
    None
}

impl SmcKeys {
    fn discover(conn: &smc::SmcConnection) -> Self {
        let mut keys = Self {
            sensors: Vec::new(),
            power_gpu: vec![*b"PCGC"],
        };
        let Some(count) = conn.key_count() else {
            return keys;
        };
        for i in 0..count.min(4096) {
            let Some(info) = conn.key_at(i) else { continue };
            if let Some(sk) = classify(info.key, &info.data_type) {
                keys.sensors.push(sk);
            }
        }
        // Within a group: efficiency cores, performance cores, then the
        // per-cluster "核心 x-y" sensors; each in key order. Rank by the SMC
        // key's second byte (e/p/C), not by the (localized) label.
        let rank = |sk: &SensorKey| match sk.key[1] {
            b'e' => 0,
            b'p' => 1,
            b'C' => 2,
            _ => 0,
        };
        keys.sensors
            .sort_by(|a, b| a.group.cmp(&b.group).then_with(|| rank(a).cmp(&rank(b))).then_with(|| a.key.cmp(&b.key)));
        // Number same-named sensors within a group (iStat's "GPU 1", "GPU 2"),
        // but only when there is more than one — a lone "环境 OL" shouldn't
        // read "环境 OL 1".
        let mut counts: HashMap<String, usize> = HashMap::new();
        for sk in &keys.sensors {
            let base = format!("{:?}/{}", sk.group, sk.label);
            *counts.entry(base).or_insert(0) += 1;
        }
        let mut seen: HashMap<String, usize> = HashMap::new();
        for sk in &mut keys.sensors {
            let base = format!("{:?}/{}", sk.group, sk.label);
            if !sk.label.contains('-') && counts[&base] > 1 {
                let n = seen.entry(base).or_insert(0);
                *n += 1;
                sk.label = format!("{} {}", sk.label, n);
            }
        }
        keys
    }
}

pub struct Sampler {
    cpu: cpu::CpuReader,
    mem: memory::MemReader,
    net: network::NetReader,
    gpu: gpu::GpuReader,
    disk: disk::DiskReader,
    battery: battery::BatteryReader,
    procs: processes::ProcReader,
    smc: Option<Arc<smc::SmcConnection>>,
    smc_keys: Option<SmcKeys>,
    last: Option<Instant>,
    /// Per-pid cumulative net bytes from the previous nettop run.
    net_prev: HashMap<i32, (u64, u64)>,
    /// The slow-changing readings (SMC sensors, power, GPU) and when they
    /// were last taken; idle they're refreshed every few ticks, not each one.
    slow: Option<(Vec<SensorReading>, Power, gpu::GpuInfo)>,
}

impl Sampler {
    pub fn new() -> Self {
        let smc = smc::shared();
        let smc_keys = smc.as_ref().map(|c| SmcKeys::discover(c));
        Self {
            cpu: cpu::CpuReader::new(),
            mem: memory::MemReader::new(),
            net: network::NetReader::new(),
            gpu: gpu::GpuReader::new(),
            disk: disk::DiskReader::new(),
            battery: battery::BatteryReader::new(),
            procs: processes::ProcReader::new(),
            smc,
            smc_keys,
            last: None,
            net_prev: HashMap::new(),
            slow: None,
        }
    }

    /// One sampling tick. `per_net` is nettop's per-pid cumulative
    /// (bytes_in, bytes_out); rates come from the delta between runs.
    /// `procs`: sample per-process stats (a scan of every process — only
    /// needed while a panel that lists processes is open).
    /// `slow`: refresh the SMC sensors, power and GPU now (they cost ~17 ms
    /// a tick; temperatures and fans move slowly, so idle they're refreshed
    /// every few ticks and the last readings reused in between).
    pub fn sample(
        &mut self,
        per_net: HashMap<i32, (u64, u64)>,
        procs: bool,
        slow: bool,
    ) -> Sample {
        let now = Instant::now();
        let dt = self
            .last
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        self.last = Some(now);

        // Per-reader timing for MACMON_DEBUG ("what does a tick cost").
        let debug = std::env::var_os("MACMON_DEBUG").is_some();
        let lap = |what: &str, t: &mut Instant| {
            if debug {
                eprintln!("  {what:<8} {}µs", t.elapsed().as_micros());
            }
            *t = Instant::now();
        };
        let mut t = Instant::now();
        let (cpu, cpu_cores) = self.cpu.sample();
        lap("cpu", &mut t);
        let (mem, pages) = self.mem.sample();
        lap("mem", &mut t);
        let (net, ifaces) = self.net.sample(dt);
        lap("net", &mut t);
        let disk = self.disk.sample(dt);
        lap("disk", &mut t);
        let mut procs = if procs { self.procs.sample() } else { Vec::new() };
        lap("procs", &mut t);

        // Merge per-process network rates from the nettop deltas.
        let net_procs_ready = !self.net_prev.is_empty() && !per_net.is_empty();
        {
            let dtg = dt.max(0.001);
            for p in &mut procs {
                if let Some((i, o)) = per_net.get(&p.pid) {
                    if let Some((pi, po)) = self.net_prev.get(&p.pid) {
                        p.net_rx = (*i).saturating_sub(*pi) as f64 / dtg;
                        p.net_tx = (*o).saturating_sub(*po) as f64 / dtg;
                    }
                }
            }
            self.net_prev = per_net;
        }

        // Slow readers: SMC sensors, power, GPU. Re-read on `slow` ticks and
        // on the very first tick (nothing cached yet); on the others reuse the
        // last readings — they move slowly and an SMC read costs ~17 ms.
        let cached = self.slow.take();
        let (sensors, power, gpu) = if slow || cached.is_none() {
            let mut sensors = Vec::new();
            let mut power = Power::default();
            if let (Some(conn), Some(keys)) = (self.smc.as_ref(), self.smc_keys.as_ref()) {
                for sk in &keys.sensors {
                    if let Some(v) = conn.read_key(sk.key).and_then(|v| v.as_f64()) {
                        sensors.push(SensorReading {
                            label: sk.label.clone(),
                            value: v,
                            unit: sk.unit,
                            domain: sk.domain,
                            group: sk.group,
                        });
                    }
                }
                lap("smc", &mut t);
                power.system = read(conn, *b"PSTR");
                power.cpu = read(conn, *b"PCPC").or_else(|| read(conn, *b"PHPC"));
                power.gpu = read(conn, *b"PCGC").or_else(|| max_reading(conn, &keys.power_gpu));
                lap("power", &mut t);
            }
            let gpu = self.gpu.sample();
            lap("gpu", &mut t);
            // A tick where every SMC read failed must keep the previous
            // readings instead of replacing them with nothing.
            if sensors.is_empty() {
                if let Some((prev_s, prev_p, _)) = cached {
                    sensors = prev_s;
                    power = prev_p;
                }
            }
            (sensors, power, gpu)
        } else {
            cached.expect("cached when not rereading")
        };
        self.slow = Some((sensors.clone(), power.clone(), gpu));
        let battery = self.battery.sample();
        lap("battery", &mut t);

        Sample {
            cpu,
            cpu_cores,
            gpu,
            mem,
            pages,
            net,
            ifaces,
            disk,
            battery,
            net_procs_ready,
            sensors,
            power,
            loadavg: cpu::loadavg(),
            uptime_secs: cpu::uptime_secs(),
            procs,
        }
    }
}

fn read(conn: &smc::SmcConnection, key: [u8; 4]) -> Option<f64> {
    conn.read_key(key).and_then(|v| v.as_f64())
}

/// Max reading across a group of keys.
fn max_reading(conn: &smc::SmcConnection, keys: &[[u8; 4]]) -> Option<f64> {
    keys.iter()
        .filter_map(|k| read(conn, *k))
        .reduce(f64::max)
}
