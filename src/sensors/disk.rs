//! Disk activity: IOMedia `Statistics` dictionaries (what iStat Menus reads
//! via DiskArbitration's `DADiskCopyIOMedia`), plus `statfs` for capacity.

use std::collections::HashMap;
use std::ffi::CString;

use libc::statfs;

use super::iokit::{
    self, IoObject, KIO_MAIN_PORT_DEFAULT, create_properties, number_of,
};

#[derive(Clone, Copy, Default, Debug)]
pub struct DiskRates {
    pub read: f64,
    pub write: f64,
}

#[derive(Clone, Debug)]
pub struct Volume {
    pub mount: String,
    #[allow(dead_code)]
    pub name: String,
    pub capacity: u64,
    pub free: u64,
}

pub struct DiskReader {
    prev: u64,
    prev_write: u64,
    has_prev: bool,
}

impl DiskReader {
    pub fn new() -> Self {
        Self {
            prev: 0,
            prev_write: 0,
            has_prev: false,
        }
    }

    /// Read IOMedia `Statistics` on every whole disk and diff to rates.
    pub fn sample(&mut self, dt: f64) -> DiskRates {
        let (read, write) = whole_disk_bytes();
        let mut rates = DiskRates::default();
        if self.has_prev && dt > 0.001 {
            rates.read = read.saturating_sub(self.prev) as f64 / dt;
            rates.write = write.saturating_sub(self.prev_write) as f64 / dt;
        }
        self.prev = read;
        self.prev_write = write;
        self.has_prev = true;
        rates
    }
}

/// Sum of per-volume `Statistics` counters across all leaf IOMedia objects.
/// The APFS volumes (Leaf=true) carry the counters; the whole disks
/// themselves expose none, and the keys are the long "Bytes … by user" form
/// (same VNOP-layer numbers libproc's per-process diskio uses).
fn whole_disk_bytes() -> (u64, u64) {
    let mut read = 0u64;
    let mut write = 0u64;
    unsafe {
        let name = CString::new("IOMedia").unwrap();
        let matching = iokit::IOServiceMatching(name.as_ptr());
        if matching.is_null() {
            return (0, 0);
        }
        let mut iter: iokit::io_iterator_t = 0;
        if iokit::IOServiceGetMatchingServices(KIO_MAIN_PORT_DEFAULT, matching, &mut iter)
            != iokit::K_IO_RETURN_SUCCESS
        {
            return (0, 0);
        }
        while let Some(media) = IoObject::take(iokit::IOIteratorNext(iter)) {
            // Leaf media = mounted volumes (the counters' owners), not whole
            // disks or container slices.
            let is_leaf = super::iokit::search_property(media.raw(), "Leaf", 0)
                .map(|v| v.raw() == core_foundation_sys::number::kCFBooleanTrue as *mut _);
            if is_leaf != Some(true) {
                continue;
            }
            if let Some(props) = create_properties(media.raw()) {
                let dict = props.as_dict();
                if let Some(stats) = dict.dict_of("Statistics") {
                    read += stats
                        .get("Bytes read by user")
                        .and_then(number_of)
                        .unwrap_or(0.0) as u64;
                    write += stats
                        .get("Bytes written by user")
                        .and_then(number_of)
                        .unwrap_or(0.0) as u64;
                }
            }
        }
        iokit::IOObjectRelease(iter);
    }
    (read, write)
}

/// Mounted volumes with capacity info (skip system-internal mounts).
/// Planned for the panel's disk section; kept until wired up.
#[allow(dead_code)]
pub fn volumes() -> Vec<Volume> {
    let mut out = Vec::new();
    let mut seen = HashMap::new();
    unsafe {
        let mut buf: *mut statfs = std::ptr::null_mut();
        let count = libc::getmntinfo(&mut buf, libc::MNT_WAIT);
        if count <= 0 {
            return out;
        }
        for i in 0..count as usize {
            let st = &*buf.add(i);
            let mnt = std::ffi::CStr::from_ptr(st.f_mntonname.as_ptr())
                .to_string_lossy()
                .into_owned();
            if seen.contains_key(&mnt) {
                continue;
            }
            seen.insert(mnt.clone(), ());
            if !mnt.starts_with("/Volumes/") && mnt != "/" {
                continue;
            }
            let bsize = st.f_bsize as u64;
            out.push(Volume {
                mount: mnt,
                name: std::ffi::CStr::from_ptr(st.f_mntfromname.as_ptr())
                    .to_string_lossy()
                    .into_owned(),
                capacity: bsize * st.f_blocks as u64,
                free: bsize * st.f_bavail as u64,
            });
        }
    }
    out
}

/// Volume display name via CoreFoundation (basename of mount).
pub fn display_name(v: &Volume) -> String {
    if v.mount == "/" {
        "Macintosh HD".into()
    } else {
        v.mount
            .rsplit('/')
            .next()
            .unwrap_or(&v.mount)
            .to_string()
    }
}
