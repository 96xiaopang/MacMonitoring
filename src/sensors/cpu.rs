//! CPU utilization via `host_processor_info` — the same tick-delta approach
//! iStat Menus uses (confirmed by its imports).

#![allow(deprecated)] // libc::mach_host_self is deprecated in favour of mach2; it still works
use std::mem;

use libc::{
    host_processor_info, mach_host_self, mach_msg_type_number_t, natural_t,
    processor_cpu_load_info, processor_cpu_load_info_t, sysctlbyname, vm_deallocate,
    PROCESSOR_CPU_LOAD_INFO,
};

/// One core's tick delta (user/system/idle/nice).
#[derive(Clone, Copy, Default)]
pub struct CoreTicks {
    pub user: u64,
    pub system: u64,
    pub idle: u64,
    pub nice: u64,
}

/// Aggregate busy split into user/system shares (Activity-Monitor style).
#[derive(Clone, Copy, Default, Debug)]
pub struct CpuUsage {
    /// 0..=1 shares of the *total* time; user+system+idle ≈ 1.
    pub user: f32,
    pub system: f32,
    pub idle: f32,
}

pub struct CpuReader {
    prev: Vec<CoreTicks>,
}

impl CpuReader {
    pub fn new() -> Self {
        Self { prev: Vec::new() }
    }

    /// Sample tick deltas → aggregate user/system/idle shares + per-core busy ratio.
    pub fn sample(&mut self) -> (CpuUsage, Vec<f32>) {
        let Some(ticks) = read_ticks() else {
            return (CpuUsage::default(), Vec::new());
        };
        let mut per_core = Vec::with_capacity(ticks.len());
        let mut d_user = 0u64;
        let mut d_sys = 0u64;
        let mut d_idle = 0u64;
        for (i, cur) in ticks.iter().enumerate() {
            let prev = self.prev.get(i).copied().unwrap_or_default();
            let du = cur.user.saturating_sub(prev.user) + cur.nice.saturating_sub(prev.nice);
            let ds = cur.system.saturating_sub(prev.system);
            let di = cur.idle.saturating_sub(prev.idle);
            d_user += du;
            d_sys += ds;
            d_idle += di;
            let d_total = du + ds + di;
            per_core.push(if d_total > 0 {
                (du + ds) as f32 / d_total as f32
            } else {
                0.0
            });
        }
        self.prev = ticks;
        let total = (d_user + d_sys + d_idle).max(1);
        let usage = CpuUsage {
            user: d_user as f32 / total as f32,
            system: d_sys as f32 / total as f32,
            idle: d_idle as f32 / total as f32,
        };
        (usage, per_core)
    }
}

fn read_ticks() -> Option<Vec<CoreTicks>> {
    unsafe {
        let mut count: natural_t = 0;
        let mut ticks: processor_cpu_load_info_t = std::ptr::null_mut();
        let mut struct_count: mach_msg_type_number_t = 0;
        let kr = host_processor_info(
            mach_host_self(),
            PROCESSOR_CPU_LOAD_INFO,
            &mut count,
            &mut ticks as *mut _ as *mut *mut libc::c_int,
            &mut struct_count,
        );
        if kr != 0 || ticks.is_null() {
            return None;
        }
        let slice =
            std::slice::from_raw_parts(ticks as *const processor_cpu_load_info, count as usize);
        let out: Vec<CoreTicks> = slice
            .iter()
            .map(|info| {
                let t = info.cpu_ticks;
                CoreTicks {
                    user: t[0] as u64,
                    system: t[1] as u64,
                    idle: t[2] as u64,
                    nice: t[3] as u64,
                }
            })
            .collect();
        // The port-allocated buffer must be freed with vm_deallocate.
        let byte_size = count as usize * mem::size_of::<processor_cpu_load_info>();
        vm_deallocate(
            mach_host_self(),
            ticks as libc::vm_address_t,
            byte_size as libc::vm_size_t,
        );
        Some(out)
    }
}

pub fn sysctl_u64(name: &[u8]) -> Option<u64> {
    unsafe {
        let mut value: u64 = 0;
        let mut size = std::mem::size_of::<u64>();
        let ret = sysctlbyname(
            name.as_ptr().cast(),
            (&mut value as *mut u64).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        (ret == 0).then_some(value)
    }
}

/// 1/5/15-minute load averages.
pub fn loadavg() -> [f64; 3] {
    unsafe {
        // struct loadavg { Int32 ldavg[CPUSTATES=5]; long fscale } — the
        // first three slots are the 1/5/15-minute averages, fscale = 1000.
        #[repr(C)]
        struct LoadAvg {
            ldavg: [libc::c_int; 5],
            fscale: libc::c_long,
        }
        let mut la = LoadAvg {
            ldavg: [0; 5],
            fscale: 1000,
        };
        let mut size = std::mem::size_of::<LoadAvg>();
        let mib: [libc::c_int; 2] = [libc::CTL_VM, libc::VM_LOADAVG];
        let ret = libc::sysctl(
            mib.as_ptr().cast_mut(),
            2,
            (&mut la as *mut LoadAvg).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        if ret != 0 {
            if std::env::var("MACMON_DEBUG").is_ok() {
                eprintln!("sysctl(vm.loadavg) ret={ret} errno={}", *libc::__error());
            }
            return [0.0; 3];
        }
        if std::env::var("MACMON_DEBUG").is_ok() {
            eprintln!("sysctl(vm.loadavg) ok raw={:?} fscale={}", la.ldavg, la.fscale);
        }
        let f = la.fscale.max(1) as f64;
        [
            la.ldavg[0] as f64 / f,
            la.ldavg[1] as f64 / f,
            la.ldavg[2] as f64 / f,
        ]
    }
}

/// Seconds since boot.
pub fn uptime_secs() -> u64 {
    unsafe {
        #[repr(C)]
        struct Timeval {
            sec: i64,
            usec: i32,
        }
        let mut bt = Timeval { sec: 0, usec: 0 };
        let mut size = std::mem::size_of::<Timeval>();
        let ret = sysctlbyname(
            b"kern.boottime\0".as_ptr().cast(),
            (&mut bt as *mut Timeval).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        if ret != 0 || bt.sec == 0 {
            return 0;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        now.saturating_sub(bt.sec as u64)
    }
}

pub fn core_count() -> usize {
    sysctl_u64(b"hw.ncpu\0").unwrap_or(1) as usize
}
