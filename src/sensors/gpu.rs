//! GPU utilization via the `IOAccelerator` IOService — same as iStat Menus
//! (its binary carries the `PerformanceStatistics` / `Device Utilization %`
//! strings and no IOReport import).

use std::ffi::CString;

use super::iokit::{
    self, CfType, IoObject, KIO_MAIN_PORT_DEFAULT, cf_string_of, create_properties,
    number_of,
};

#[derive(Clone, Copy, Default, Debug)]
pub struct GpuInfo {
    /// 0..=100 aggregate utilization.
    pub utilization: f32,
    pub adapter_count: usize,
}

pub struct GpuReader;

impl GpuReader {
    pub fn new() -> Self {
        Self
    }

    pub fn sample(&self) -> GpuInfo {
        let mut info = GpuInfo::default();
        unsafe {
            let name = CString::new("IOAccelerator").unwrap();
            let matching = iokit::IOServiceMatching(name.as_ptr());
            if matching.is_null() {
                return info;
            }
            let mut iter: iokit::io_iterator_t = 0;
            let kr = iokit::IOServiceGetMatchingServices(
                KIO_MAIN_PORT_DEFAULT,
                matching,
                &mut iter,
            );
            if kr != iokit::K_IO_RETURN_SUCCESS {
                return info;
            }
            while let Some(accel) = IoObject::take(iokit::IOIteratorNext(iter)) {
                info.adapter_count += 1;
                if let Some(props) = create_properties(accel.raw()) {
                    let dict = props.as_dict();
                    if let Some(stats) = dict.dict_of("PerformanceStatistics") {
                        // Apple GPUs expose "Device Utilization %" 0..=100.
                        if let Some(util) = stats
                            .get("Device Utilization %")
                            .and_then(number_of)
                        {
                            info.utilization =
                                info.utilization.max(util.clamp(0.0, 100.0) as f32);
                        }
                    }
                }
            }
            iokit::IOObjectRelease(iter);
        }
        info
    }
}

/// Dump raw PerformanceStatistics keys (debug helper).
pub fn dump_performance_statistics() {
    unsafe {
        let name = CString::new("IOAccelerator").unwrap();
        let matching = iokit::IOServiceMatching(name.as_ptr());
        println!("IOServiceMatching -> {:p}", matching);
        let mut iter: iokit::io_iterator_t = 0;
        let kr =
            iokit::IOServiceGetMatchingServices(KIO_MAIN_PORT_DEFAULT, matching, &mut iter);
        println!("IOServiceGetMatchingServices kr={kr} iter={iter}");
        if kr != iokit::K_IO_RETURN_SUCCESS {
            return;
        }
        let mut n_services = 0;
        while let Some(accel) = IoObject::take(iokit::IOIteratorNext(iter)) {
            n_services += 1;
            println!("service #{}: handle={}", n_services, accel.raw());
            let Some(props) = create_properties(accel.raw()) else {
                println!("  create_properties failed");
                continue;
            };
            let dict = props.as_dict();
            let mut top_keys = Vec::new();
            dict.for_each(|k, _| top_keys.push(k.to_vec()));
            println!("  top-level keys: {}", top_keys.len());
            // Compare enumerate vs direct lookup on the same key.
            let probe = "PerformanceStatistics".as_bytes().to_vec();
            for k in &top_keys {
                if *k == probe {
                    let v = dict.get("PerformanceStatistics");
                    println!(
                        "  probe {:?} -> get() found: {}",
                        String::from_utf8_lossy(k),
                        v.is_some()
                    );
                }
            }
            let model_v = dict.get("model");
            println!(
                "  get(model) = {:?}, cf_string_of = {:?}",
                model_v.is_some(),
                model_v.and_then(cf_string_of)
            );
            if let Some(stats) = dict.dict_of("PerformanceStatistics") {
                let mut count = 0;
                stats.for_each(|k, v| {
                    count += 1;
                    if count <= 40 {
                        if let Some(n) = number_of(v) {
                            println!("   {} = {}", String::from_utf8_lossy(k), n);
                        } else if let Some(s) = cf_string_of(v) {
                            println!("   {} = {:?}", String::from_utf8_lossy(k), s);
                        }
                    }
                });
                println!("   total keys: {count}");
            } else {
                println!("  (no PerformanceStatistics)");
            }
        }
        println!("total services: {n_services}");
        iokit::IOObjectRelease(iter);
    }
}

// Keep the CfType import referenced for doc builds.
#[allow(dead_code)]
fn _t(_: CfType) {}
