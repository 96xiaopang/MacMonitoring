//! Memory via `host_statistics64` + `sysctl hw.memsize` (iStat Menus' approach).

#![allow(deprecated)] // libc::mach_host_self is deprecated in favour of mach2; it still works
use libc::{
    host_statistics64, mach_host_self, sysctlbyname, vm_statistics64_data_t,
    HOST_VM_INFO64, HOST_VM_INFO64_COUNT, kern_return_t,
};

#[derive(Clone, Copy, Default, Debug)]
pub struct MemInfo {
    pub total: u64,
    pub used: u64,
    pub wired: u64,
    pub compressed: u64,
    pub app: u64,
    pub free: u64,
    /// File cache (external pages), shown as "Cache" by iStat.
    pub cache: u64,
    pub active: u64,
    pub swap_used: u64,
    /// Memory pressure ratio 0..=1 (approximation from occupancy).
    pub pressure: f32,
}

impl MemInfo {
    pub fn used_ratio(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.used as f32 / self.total as f32).clamp(0.0, 1.0)
        }
    }
}

pub struct MemReader {
    page: u64,
    total: u64,
    prev: Option<PageCounters>,
}

#[derive(Clone, Copy)]
struct PageCounters {
    at: std::time::Instant,
    pageins: u64,
    pageouts: u64,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct PageRates {
    /// KB/s in / out.
    pub ins: f64,
    pub outs: f64,
}

impl MemReader {
    pub fn new() -> Self {
        Self {
            page: unsafe { libc::vm_page_size } as u64,
            total: sysctl_u64(b"hw.memsize\0").unwrap_or(0),
            prev: None,
        }
    }

    pub fn sample(&mut self) -> (MemInfo, PageRates) {
        unsafe {
            let mut vm = vm_statistics64_data_t::default();
            let mut count = HOST_VM_INFO64_COUNT;
            let kr: kern_return_t = host_statistics64(
                mach_host_self(),
                HOST_VM_INFO64,
                (&mut vm as *mut vm_statistics64_data_t).cast(),
                &mut count,
            );
            if kr != 0 {
                return (MemInfo { total: self.total, ..Default::default() }, PageRates::default());
            }
            let page = self.page;
            let free = vm.free_count as u64 * page;
            let speculative = vm.speculative_count as u64 * page;
            let purgeable = vm.purgeable_count as u64 * page;
            let wired = vm.wire_count as u64 * page;
            let compressor = vm.compressor_page_count as u64 * page;
            let active = vm.active_count as u64 * page;
            let inactive = vm.inactive_count as u64 * page;
            let external = vm.external_page_count as u64 * page;
            let truly_free = free + speculative;
            // "Memory Used" like Activity Monitor: app + wired + compressed.
            let app = active + inactive.min(purgeable);
            let compressed = compressor;
            let used = (app + wired + compressed).min(self.total);

            // Page in/out rates (KB/s).
            let now = std::time::Instant::now();
            let mut rates = PageRates::default();
            if let Some(prev) = self.prev {
                let dt = now.duration_since(prev.at).as_secs_f64();
                if dt > 0.5 {
                    let di = vm.pageins.saturating_sub(prev.pageins) as f64;
                    let do_ = vm
                        .pageouts
                        .saturating_sub(prev.pageouts) as f64;
                    rates.ins = di * page as f64 / 1024.0 / dt;
                    rates.outs = do_ * page as f64 / 1024.0 / dt;
                }
            }
            self.prev = Some(PageCounters {
                at: now,
                pageins: vm.pageins,
                pageouts: vm.pageouts,
            });

            let info = MemInfo {
                total: self.total,
                used,
                wired,
                compressed,
                app,
                free: truly_free,
                cache: external,
                active,
                swap_used: swap_used(),
                pressure: (used as f32 / self.total.max(1) as f32).clamp(0.0, 1.0),
            };
            (info, rates)
        }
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

/// `vm.swapusage` is a string like "total = 0.00M  used = 0.00M  free = 0.00M (encrypted)".
pub fn swap_used() -> u64 {
    unsafe {
        let mut size: usize = 0;
        let ret = sysctlbyname(
            b"vm.swapusage\0".as_ptr().cast(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        if ret != 0 || size == 0 {
            return 0;
        }
        let mut buf = vec![0u8; size];
        let ret = sysctlbyname(
            b"vm.swapusage\0".as_ptr().cast(),
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        );
        if ret != 0 {
            return 0;
        }
        buf.truncate(size.saturating_sub(1));
        let s = String::from_utf8_lossy(&buf);
        for part in s.split_whitespace() {
            if let Some(rest) = part.strip_prefix("used=") {
                let end = rest
                    .find(|c: char| !c.is_ascii_digit() && c != '.')
                    .unwrap_or(rest.len());
                let v: f64 = rest[..end].parse().unwrap_or(0.0);
                let unit = rest[end..].to_ascii_uppercase();
                return match unit.as_str() {
                    "K" => (v * 1024.0) as u64,
                    "M" => (v * 1024.0 * 1024.0) as u64,
                    "G" => (v * 1024.0 * 1024.0 * 1024.0) as u64,
                    "T" => (v * 1024.0 * 1024.0 * 1024.0 * 1024.0) as u64,
                    _ => 0,
                };
            }
        }
        0
    }
}
