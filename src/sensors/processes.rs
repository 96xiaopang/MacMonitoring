//! Per-process stats (CPU%, memory, disk I/O) via libproc — the data behind
//! iStat Menus' per-panel PROCESSES tables.

use std::collections::HashMap;
use std::time::Instant;

// Explicit libproc link: `proc_pidpath` reached through libSystem alone
// resolves to a stub that always fails.
#[link(name = "proc", kind = "dylib")]
unsafe extern "C" {
    fn proc_listallpids(buffer: *mut libc::c_void, buffersize: i32) -> i32;
    fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut libc::c_void) -> i32;
    fn proc_pidpath(pid: i32, buffer: *mut libc::c_void, buffersize: u32) -> i32;
}

const RUSAGE_INFO_V3: i32 = 3;

/// rusage_info_v3 layout (<sys/resource.h>).
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct RUsageInfoV3 {
    ri_uuid: [u8; 16],
    ri_user_time: u64,
    ri_system_time: u64,
    ri_pkg_idle_wkups: u64,
    ri_interrupt_wkups: u64,
    ri_pageins: u64,
    ri_wired_size: u64,
    ri_resident_size: u64,
    ri_phys_footprint: u64,
    ri_proc_start_abstime: u64,
    ri_proc_exit_abstime: u64,
    ri_child_user_time: u64,
    ri_child_system_time: u64,
    ri_child_pkg_idle_wkups: u64,
    ri_child_interrupt_wkups: u64,
    ri_child_pageins: u64,
    ri_child_elapsed_abstime: u64,
    ri_diskio_bytesread: u64,
    ri_diskio_byteswritten: u64,
    ri_swapins: u64,
    ri_swapouts: u64,
    ri_child_swapins: u64,
    ri_child_swapouts: u64,
    ri_child_maxrss: u64,
    ri_child_wire_size: u64,
    ri_child_resident_size: u64,
    ri_child_phys_footprint: u64,
}

#[derive(Clone, Debug)]
pub struct ProcStat {
    pub pid: i32,
    pub name: String,
    /// Percent of one core (can exceed 100 across cores).
    pub cpu: f32,
    pub mem_bytes: u64,
    pub disk_read: u64,
    pub disk_write: u64,
    /// Bytes per second received / sent — filled in by the sampler from
    /// nettop deltas; 0 until the second sample of a pid.
    pub net_rx: f64,
    pub net_tx: f64,
}

pub struct ProcReader {
    /// utime, stime (mach ticks), disk_r, disk_w (bytes) at the last snapshot.
    prev: HashMap<i32, (u64, u64, u64, u64)>,
    /// Process names resolved once per pid (`proc_pidpath` is a sysctl each).
    names: HashMap<i32, String>,
    last: Option<Instant>,
}

impl ProcReader {
    pub fn new() -> Self {
        Self {
            prev: HashMap::new(),
            names: HashMap::new(),
            last: None,
        }
    }

    /// Snapshot all processes, computing CPU% and disk rates from deltas
    /// since the previous snapshot (whenever that was — this runs only while
    /// a panel shows processes).
    /// Returns every process sorted by CPU desc; callers filter/slice.
    pub fn sample(&mut self) -> Vec<ProcStat> {
        let now = Instant::now();
        let dt = self
            .last
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0)
            .max(0.001);
        self.last = Some(now);
        let Some(current) = snapshot(&mut self.names) else {
            return Vec::new();
        };
        self.names.retain(|pid, _| current.contains_key(pid));
        let ncores = super::cpu::core_count().max(1) as f64;
        let ns_per_tick = timebase_ns_per_tick();
        let mut out = Vec::with_capacity(current.len());
        let mut next_prev = HashMap::with_capacity(current.len());
        for (pid, (name, ru)) in current {
            next_prev.insert(pid, (ru.ri_user_time, ru.ri_system_time,
                ru.ri_diskio_bytesread, ru.ri_diskio_byteswritten));
            let (pu, ps, pdr, pw) = self.prev.get(&pid).copied().unwrap_or((0, 0, 0, 0));
            let had_prev = self.prev.contains_key(&pid);
            let du = ru.ri_user_time.saturating_sub(pu) as f64;
            let ds = ru.ri_system_time.saturating_sub(ps) as f64;
            // First sample of a pid carries cumulative times: no rate yet.
            // The times are mach absolute-time ticks (24 MHz on Apple
            // Silicon), not the nanoseconds the header promises; as a share
            // of the whole machine, like the panel's totals.
            let cpu = if had_prev {
                (((du + ds) * ns_per_tick) / 1e9 / dt / ncores * 100.0) as f32
            } else {
                0.0
            };
            out.push(ProcStat {
                pid,
                name,
                cpu,
                mem_bytes: ru.ri_phys_footprint,
                disk_read: if had_prev {
                    ru.ri_diskio_bytesread.saturating_sub(pdr)
                } else {
                    0
                },
                disk_write: if had_prev {
                    ru.ri_diskio_byteswritten.saturating_sub(pw)
                } else {
                    0
                },
                net_rx: 0.0,
                net_tx: 0.0,
            });
        }
        self.prev = next_prev;
        out.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal));
        out
    }
}

type Snapshot = HashMap<i32, (String, RUsageInfoV3)>;

/// Nanoseconds per mach absolute-time tick (1 on Intel, 125/3 on Apple
/// Silicon); `proc_pid_rusage` reports CPU times in those ticks.
fn timebase_ns_per_tick() -> f64 {
    static NS: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *NS.get_or_init(|| {
        #[repr(C)]
        struct TimebaseInfo {
            numer: u32,
            denom: u32,
        }
        #[link(name = "System", kind = "dylib")]
        unsafe extern "C" {
            fn mach_timebase_info(info: *mut TimebaseInfo) -> libc::c_int;
        }
        let mut tb = TimebaseInfo { numer: 1, denom: 1 };
        unsafe { mach_timebase_info(&mut tb) };
        if tb.denom == 0 {
            1.0
        } else {
            f64::from(tb.numer) / f64::from(tb.denom)
        }
    })
}

fn snapshot(names: &mut HashMap<i32, String>) -> Option<Snapshot> {
    unsafe {
        // Probe the count, then fetch.
        let mut n = proc_listallpids(std::ptr::null_mut(), 0);
        if n <= 0 {
            return None;
        }
        n += 16; // headroom for processes started in between
        let mut pids: Vec<libc::pid_t> = vec![0; n as usize];
        let got = proc_listallpids(
            pids.as_mut_ptr().cast(),
            (n as usize * std::mem::size_of::<libc::pid_t>()) as i32,
        );
        if got <= 0 {
            return None;
        }
        let mut map = HashMap::with_capacity(got as usize);
        for &pid in &pids[..got as usize] {
            if pid <= 0 {
                continue;
            }
            let mut ru = RUsageInfoV3::default();
            if proc_pid_rusage(
                pid,
                RUSAGE_INFO_V3,
                (&mut ru as *mut RUsageInfoV3).cast(),
            ) != 0
            {
                continue;
            }
            let name = names
                .entry(pid)
                .or_insert_with(|| proc_name(pid))
                .clone();
            map.insert(pid, (name, ru));
        }
        Some(map)
    }
}

fn proc_name(pid: i32) -> String {
    unsafe {
        // PROC_PIDPATHINFO_MAXSIZE = 4 * MAXPATHLEN = 1024; smaller buffers
        // fail with ENOMEM.
        let mut buf = [0u8; 1024];
        let len = proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32);
        if len > 0 {
            let s = &buf[..len as usize];
            let path = String::from_utf8_lossy(s);
            return path
                .rsplit('/')
                .next()
                .unwrap_or(&path)
                .trim_end_matches('\u{0}')
                .to_string();
        }
        format!("pid {pid}")
    }
}
