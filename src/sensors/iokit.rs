//! Minimal IOKit + CoreFoundation FFI, enough to walk the IORegistry the way
//! iStat Menus does (IOAccelerator for GPU, IOMedia for disk stats,
//! AppleSmartBattery for battery detail, AppleSMC user client for sensors).

#![allow(non_camel_case_types)]

use core_foundation_sys::base::{CFAllocatorRef, CFRelease, kCFAllocatorDefault};
use core_foundation_sys::dictionary::{CFDictionaryApplyFunction, CFDictionaryRef};
use core_foundation_sys::number::{CFNumberGetValue, kCFNumberFloat64Type};
use core_foundation_sys::string::{
    CFStringCreateWithCString, CFStringGetCString, CFStringRef, kCFStringEncodingUTF8,
};
use libc::{c_char, c_void, mach_port_t};

pub type IOReturn = i32;
pub type io_object_t = mach_port_t;
pub type io_iterator_t = io_object_t;
pub type io_service_t = io_object_t;
pub type io_connect_t = io_object_t;
pub type io_registry_entry_t = io_object_t;

pub const K_IO_RETURN_SUCCESS: IOReturn = 0;
#[allow(dead_code)]
pub const KERN_SUCCESS: IOReturn = 0;
/// `kIOMainPortDefault` — the mach port placeholder meaning "the host".
pub const KIO_MAIN_PORT_DEFAULT: mach_port_t = 0;

pub const K_IO_SERVICE_PLANE: &[u8] = b"IOService\0";
#[allow(dead_code)]
pub const K_IO_REGISTRY_SEARCH_ANCESTORS: u32 = 32;

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    // IOKit.framework
    pub fn IOServiceMatching(name: *const c_char) -> *mut c_void;
    pub fn IOServiceGetMatchingServices(
        main_port: mach_port_t,
        matching: *mut c_void,
        existing: *mut io_iterator_t,
    ) -> IOReturn;
    pub fn IOServiceGetMatchingService(
        main_port: mach_port_t,
        matching: *mut c_void,
    ) -> io_service_t;
    pub fn IOServiceOpen(
        service: io_service_t,
        owning_task: mach_port_t,
        kind: u32,
        connect: *mut io_connect_t,
    ) -> IOReturn;
    pub fn IOServiceClose(connect: io_connect_t) -> IOReturn;
    pub fn IOConnectCallStructMethod(
        connection: mach_port_t,
        selector: u32,
        input: *const c_void,
        input_size: usize,
        output: *mut c_void,
        output_size: *mut usize,
    ) -> IOReturn;
    pub fn IORegistryEntryCreateCFProperties(
        entry: io_registry_entry_t,
        properties: *mut CFDictionaryRef,
        allocator: CFAllocatorRef,
        options: u32,
    ) -> IOReturn;
    pub fn IORegistryEntrySearchCFProperty(
        entry: io_registry_entry_t,
        plane: *const c_char,
        key: CFStringRef,
        allocator: CFAllocatorRef,
        options: u32,
    ) -> *mut c_void;
    pub fn IOObjectRelease(object: io_object_t) -> IOReturn;
    pub fn IOIteratorNext(iterator: io_iterator_t) -> io_object_t;
    pub fn IORegistryEntryGetName(entry: io_registry_entry_t, name: *mut c_char) -> IOReturn;
    pub fn mach_task_self() -> mach_port_t;
}

/// An IORegistry entry that is released on drop.
pub struct IoObject(io_object_t);

impl IoObject {
    /// Take ownership of a raw handle returned with a +1 retain count.
    pub fn take(raw: io_object_t) -> Option<Self> {
        (raw != 0).then(|| Self(raw))
    }

    pub fn raw(&self) -> io_object_t {
        self.0
    }
}

impl Drop for IoObject {
    fn drop(&mut self) {
        unsafe { IOObjectRelease(self.0) };
    }
}

/// A +1 CF object released on drop, with typed accessors.
pub struct CfType(*mut c_void);

impl CfType {
    pub fn new(raw: *mut c_void) -> Option<Self> {
        (!raw.is_null()).then(|| Self(raw))
    }

    pub fn raw(&self) -> *mut c_void {
        self.0
    }

    #[allow(dead_code)]
    pub fn as_number(&self) -> Option<f64> {
        number_of(self.0.cast_const())
    }

    /// Interpret this object as a dictionary (no type check; caller knows).
    pub fn as_dict(&self) -> CfDict {
        CfDict(self.0 as CFDictionaryRef)
    }
}

impl Drop for CfType {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0.cast()) };
    }
}

/// A borrowed CFDictionary view with Rust-friendly accessors.
#[derive(Clone, Copy)]
pub struct CfDict(pub CFDictionaryRef);

impl CfDict {
    #[allow(dead_code)]
    pub fn null() -> Self {
        Self(std::ptr::null_mut())
    }

    #[allow(dead_code)]
    pub fn is_null(&self) -> bool {
        self.0.is_null()
    }

    pub fn get(&self, key: &str) -> Option<*const c_void> {
        if self.0.is_null() {
            return None;
        }
        // IORegistry dictionaries don't reliably hash lookups by value, so
        // enumerate and match on the UTF-8 key bytes instead. Dicts here are
        // small (tens of entries) and sampled at 2 s — linear scan is plenty.
        let target = key.as_bytes();
        let mut found: Option<*const c_void> = None;
        self.for_each(|k, v| {
            if found.is_none() && k == target {
                found = Some(v);
            }
        });
        found
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        number_of(self.get(key)?)
    }

    pub fn boolean(&self, key: &str) -> Option<bool> {
        let v = self.get(key)?;
        let is_true =
            unsafe { v == core_foundation_sys::number::kCFBooleanTrue.cast() };
        Some(is_true)
    }

    #[allow(dead_code)]
    pub fn string(&self, key: &str) -> Option<String> {
        cf_string_of(self.get(key)?)
    }

    /// Borrow a nested dictionary-valued key. The result must not outlive
    /// `self` (all uses here are scoped).
    pub fn dict_of(&self, key: &str) -> Option<CfDict> {
        self.get(key).map(|v| CfDict(v as CFDictionaryRef))
    }

    /// Iterate `(key, value)` pairs.
    pub fn for_each(&self, mut f: impl FnMut(&[u8], *const c_void)) {
        if self.0.is_null() {
            return;
        }
        let mut ctx = ForEachCtx { f: &mut f };
        unsafe {
            CFDictionaryApplyFunction(self.0, trampoline, (&mut ctx as *mut ForEachCtx).cast())
        }
    }
}

struct ForEachCtx<'a> {
    f: &'a mut (dyn FnMut(&[u8], *const c_void) + 'a),
}

extern "C" fn trampoline(key: *const c_void, value: *const c_void, context: *mut c_void) {
    let ctx = context.cast::<ForEachCtx<'_>>();
    let cf_key = key as CFStringRef;
    let mut buf = [0u8; 256];
    if unsafe {
        CFStringGetCString(
            cf_key,
            buf.as_mut_ptr().cast(),
            buf.len() as isize,
            kCFStringEncodingUTF8,
        ) != 0
    } {
        let end = buf.iter().position(|&b| b == 0).unwrap_or_default();
        unsafe { ((*ctx).f)(&buf[..end], value) };
    }
}

/// Create all properties of a registry entry as a dictionary (+1, released on drop).
pub fn create_properties(entry: io_registry_entry_t) -> Option<CfType> {
    let mut dict: CFDictionaryRef = std::ptr::null_mut();
    let kr =
        unsafe { IORegistryEntryCreateCFProperties(entry, &mut dict, kCFAllocatorDefault, 0) };
    (kr == K_IO_RETURN_SUCCESS && !dict.is_null())
        .then(|| CfType(dict as *mut c_void))
}

/// Search for a property on a registry entry (+1, released on drop).
pub fn search_property(entry: io_registry_entry_t, key: &str, options: u32) -> Option<CfType> {
    let cf_key = cf_string(key);
    let raw = unsafe {
        IORegistryEntrySearchCFProperty(
            entry,
            K_IO_SERVICE_PLANE.as_ptr().cast(),
            cf_key,
            kCFAllocatorDefault,
            options,
        )
    };
    unsafe { CFRelease(cf_key as *const c_void) };
    CfType::new(raw)
}

/// Create a CFString from a Rust string (+1; released by caller).
/// `CFStringCreateWithCString` reads until NUL, and Rust `&str` has none —
/// pass an explicit NUL-terminated copy or CF reads past the end of the
/// string (it happened to work for years' worth of heap layouts, until it
/// segfaulted).
pub fn cf_string(s: &str) -> CFStringRef {
    let mut buf = s.as_bytes().to_vec();
    buf.push(0);
    unsafe {
        CFStringCreateWithCString(
            kCFAllocatorDefault,
            buf.as_ptr().cast(),
            kCFStringEncodingUTF8,
        )
    }
}

pub fn cf_string_of(raw: *const c_void) -> Option<String> {
    let s = raw as CFStringRef;
    if s.is_null() {
        return None;
    }
    let mut buf = [0u8; 256];
    if unsafe {
        CFStringGetCString(s, buf.as_mut_ptr().cast(), buf.len() as isize, kCFStringEncodingUTF8)
            != 0
    } {
        let end = buf.iter().position(|&b| b == 0)?;
        Some(String::from_utf8_lossy(&buf[..end]).into_owned())
    } else {
        None
    }
}

/// Number out of an arbitrary CFType (works for CFNumber; bools stay false).
pub fn number_of(raw: *const c_void) -> Option<f64> {
    if raw.is_null() {
        return None;
    }
    let mut out = 0f64;
    let ok = unsafe {
        CFNumberGetValue(
            raw.cast::<core_foundation_sys::number::__CFNumber>(),
            kCFNumberFloat64Type,
            (&mut out) as *mut f64 as *mut c_void,
        )
    };
    ok.then_some(out)
}
