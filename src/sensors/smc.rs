//! Apple SMC (System Management Controller) user-client access.
//!
//! iStat Menus' binary carries the classic `SMCParamStruct` ObjC encoding
//! `{I{SMCVersion=CCCCS}{SMCPLimitData=SSIII}{SMCKeyInfoData=IIc}CccI[32c]}` —
//! that trailing `CccI` is the modern protocol: `result, status, data8
//! (command), data32` + 32 payload bytes, served by the `AppleSMCKeysEndpoint`
//! child of the `AppleSMC` service (the old standalone endpoints are gone).

use std::collections::HashMap;
use std::sync::Mutex;

use super::iokit::{
    self, IoObject, KIO_MAIN_PORT_DEFAULT, IOConnectCallStructMethod, IOServiceClose,
    IOServiceGetMatchingServices, IOServiceMatching, IOServiceOpen, K_IO_RETURN_SUCCESS,
    mach_task_self,
};

const SMC_SERVICE_NAME: &[u8] = b"AppleSMC\0";
const SMC_ENDPOINT_NAME: &[u8] = b"AppleSMCKeysEndpoint\0";
const SMC_SELECTOR: u32 = 2;

// data8 command codes of the KeysEndpoint protocol.
const CMD_READ_VALUE: u8 = 5;
const CMD_READ_KEY_INFO: u8 = 9;
const CMD_KEY_AT_INDEX: u8 = 8;

const SMC_KEY_NOT_FOUND: u8 = 132;

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SMCVersion {
    pub major: u8,
    pub minor: u8,
    pub build: u8,
    pub reserved: u8,
    pub release: u16,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SMCPLimitData {
    pub version: u16,
    pub length: u16,
    pub cpu_plimit: u32,
    pub gpu_plimit: u32,
    pub mem_plimit: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SMCKeyInfoData {
    pub data_size: u32,
    pub data_type: u32,
    pub data_attributes: u8,
}

/// The 80-byte request/response struct of the KeysEndpoint protocol.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SMCParamStruct {
    pub key: u32,
    pub vers: SMCVersion,
    pub plimit: SMCPLimitData,
    pub key_info: SMCKeyInfoData,
    pub result: u8,
    pub status: u8,
    pub data8: u8,
    pub data32: u32,
    pub data: [u8; 32],
}

impl Default for SMCParamStruct {
    fn default() -> Self {
        Self {
            key: 0,
            vers: SMCVersion::default(),
            plimit: SMCPLimitData::default(),
            key_info: SMCKeyInfoData::default(),
            result: 0,
            status: 0,
            data8: 0,
            data32: 0,
            data: [0; 32],
        }
    }
}

pub const PARAM_STRUCT_SIZE: usize = std::mem::size_of::<SMCParamStruct>();

#[derive(Clone, Copy, Debug)]
pub struct SmcKeyInfo {
    pub key: [u8; 4],
    pub data_type: [u8; 4],
    pub data_size: usize,
}

pub struct SmcValue {
    pub info: SmcKeyInfo,
    pub raw: Vec<u8>,
}

impl SmcValue {
    /// Decode to a float using the SMC fixed/float type conventions
    /// (`sp78`, `fpe2`, `flt `, `ui8`, …).
    pub fn as_f64(&self) -> Option<f64> {
        let t = &self.info.data_type;
        let d = &self.raw;
        if d.len() < self.info.data_size {
            return None;
        }
        Some(match t {
            b"flt " => f32::from_le_bytes([d[0], d[1], d[2], d[3]]) as f64,
            b"ui8 " => d[0] as f64,
            b"si8 " => d[0] as i8 as f64,
            b"ui16" => u16::from_be_bytes([d[0], d[1]]) as f64,
            b"si16" => i16::from_be_bytes([d[0], d[1]]) as f64,
            b"ui32" => u32::from_be_bytes([d[0], d[1], d[2], d[3]]) as f64,
            b"si32" => i32::from_be_bytes([d[0], d[1], d[2], d[3]]) as f64,
            b"flag" => d[0] as f64,
            _ => {
                // `sp78`, `fpe2`, `fp1f`, `fp88`, … — fixed point: signed
                // big-endian integer scaled by 2^-frac (the two hex digits
                // give int-bits and frac-bits).
                let (_, frac_bits) = decode_fp_name(t)?;
                let raw = match d.len() {
                    1 => d[0] as i8 as i32,
                    2 => i16::from_be_bytes([d[0], d[1]]) as i32,
                    4 => i32::from_be_bytes([d[0], d[1], d[2], d[3]]),
                    _ => return None,
                };
                raw as f64 / (1i64 << frac_bits) as f64
            }
        })
    }
}

fn decode_fp_name(t: &[u8]) -> Option<(u32, u32)> {
    let prefix = t.first()?;
    if *prefix != b'f' && *prefix != b's' {
        return None;
    }
    let digits = t.get(1..)?;
    let p = digits.first()?;
    if *p != b'p' {
        return None;
    }
    let hex = |b: &u8| -> Option<u32> { (*b as char).to_digit(16) };
    let int_bits = hex(digits.get(1)?)?;
    let frac_bits = hex(digits.get(2)?)?;
    Some((int_bits, frac_bits))
}

fn debug_enabled() -> bool {
    std::env::var("MACMON_DEBUG").is_ok()
}

/// Connection to the SMC KeysEndpoint.
pub struct SmcConnection {
    _service: IoObject,
    connect: iokit::io_connect_t,
    key_info_cache: Mutex<HashMap<u32, SMCKeyInfoData>>,
}

unsafe impl Send for SmcConnection {}
unsafe impl Sync for SmcConnection {}

impl SmcConnection {
    pub fn open() -> Option<Self> {
        unsafe {
            let matching = IOServiceMatching(SMC_SERVICE_NAME.as_ptr().cast());
            if matching.is_null() {
                return None;
            }
            let mut iter: iokit::io_iterator_t = 0;
            if IOServiceGetMatchingServices(KIO_MAIN_PORT_DEFAULT, matching, &mut iter)
                != K_IO_RETURN_SUCCESS
            {
                return None;
            }
            let mut endpoint: Option<IoObject> = None;
            while let Some(dev) = IoObject::take(iokit::IOIteratorNext(iter)) {
                let mut name = [0u8; 128];
                if iokit::IORegistryEntryGetName(dev.raw(), name.as_mut_ptr().cast()) == 0
                    && name.starts_with(SMC_ENDPOINT_NAME)
                {
                    endpoint = Some(dev);
                    break;
                }
            }
            iokit::IOObjectRelease(iter);
            let service = endpoint?;
            let mut connect: iokit::io_connect_t = 0;
            let kr = IOServiceOpen(service.raw(), mach_task_self(), 0, &mut connect);
            if kr != K_IO_RETURN_SUCCESS {
                if debug_enabled() {
                    eprintln!("IOServiceOpen(AppleSMCKeysEndpoint) kr={kr:#x}");
                }
                return None;
            }
            Some(Self {
                _service: service,
                connect,
                key_info_cache: Mutex::new(HashMap::new()),
            })
        }
    }

    fn cmd(&self, input: &SMCParamStruct) -> Result<SMCParamStruct, i32> {
        let mut output = SMCParamStruct::default();
        let mut out_size = std::mem::size_of::<SMCParamStruct>();
        let kr = unsafe {
            IOConnectCallStructMethod(
                self.connect,
                SMC_SELECTOR,
                input as *const SMCParamStruct as *const std::ffi::c_void,
                std::mem::size_of::<SMCParamStruct>(),
                &mut output as *mut SMCParamStruct as *mut std::ffi::c_void,
                &mut out_size,
            )
        };
        if kr != K_IO_RETURN_SUCCESS {
            if debug_enabled() {
                eprintln!("SMC cmd data8={} kr={kr:#x}", input.data8);
            }
            return Err(kr);
        }
        if output.result == SMC_KEY_NOT_FOUND {
            return Err(-1);
        }
        if output.result != 0 {
            if debug_enabled() {
                eprintln!("SMC cmd data8={} result={}", input.data8, output.result);
            }
            return Err(-(output.result as i32));
        }
        Ok(output)
    }

    fn key_info_raw(&self, key: u32) -> Option<SMCKeyInfoData> {
        if let Some(cached) = self.key_info_cache.lock().unwrap().get(&key) {
            return Some(*cached);
        }
        let input = SMCParamStruct {
            data8: CMD_READ_KEY_INFO,
            key,
            ..Default::default()
        };
        let out = self.cmd(&input).ok()?;
        self.key_info_cache
            .lock()
            .unwrap()
            .insert(key, out.key_info);
        Some(out.key_info)
    }

    fn info_of(raw: SMCKeyInfoData, key: [u8; 4]) -> SmcKeyInfo {
        SmcKeyInfo {
            key,
            data_type: raw.data_type.to_be_bytes(),
            data_size: raw.data_size as usize,
        }
    }

    /// Metadata for one key.
    pub fn key_info(&self, key: [u8; 4]) -> Option<SmcKeyInfo> {
        let raw = self.key_info_raw(u32::from_be_bytes(key))?;
        Some(Self::info_of(raw, key))
    }

    /// Read one key's raw bytes plus its type/size metadata.
    pub fn read_key(&self, key: [u8; 4]) -> Option<SmcValue> {
        let key_u32 = u32::from_be_bytes(key);
        let info = self.key_info_raw(key_u32)?;
        let input = SMCParamStruct {
            data8: CMD_READ_VALUE,
            key: key_u32,
            key_info: info,
            ..Default::default()
        };
        let out = self.cmd(&input).ok()?;
        Some(SmcValue {
            info: Self::info_of(info, key),
            raw: out.data.to_vec(),
        })
    }

    /// Number of exposed keys (via the `#KEY` meta key).
    pub fn key_count(&self) -> Option<u32> {
        let v = self.read_key(*b"#KEY")?;
        if v.raw.len() < 4 {
            return None;
        }
        Some(u32::from_be_bytes([v.raw[0], v.raw[1], v.raw[2], v.raw[3]]))
    }

    /// Key metadata at a numeric index (two round trips: name, then info).
    pub fn key_at(&self, index: u32) -> Option<SmcKeyInfo> {
        let input = SMCParamStruct {
            data8: CMD_KEY_AT_INDEX,
            data32: index,
            ..Default::default()
        };
        let out = self.cmd(&input).ok()?;
        let key = out.key.to_be_bytes();
        self.key_info(key)
    }
}

impl Drop for SmcConnection {
    fn drop(&mut self) {
        unsafe {
            IOServiceClose(self.connect);
        }
    }
}

static SMC: Mutex<Option<std::sync::Arc<SmcConnection>>> = Mutex::new(None);

/// Shared connection, opened lazily (missing on VMs / unsupported models).
pub fn shared() -> Option<std::sync::Arc<SmcConnection>> {
    let mut guard = SMC.lock().unwrap();
    if guard.is_none() {
        *guard = SmcConnection::open().map(std::sync::Arc::new);
    }
    guard.clone()
}

/// All readable keys with float-decodable values (MACMON_DUMP_SMC).
#[allow(dead_code)]
pub fn scan_sensor_keys(conn: &SmcConnection) -> Vec<SmcValue> {
    let Some(count) = conn.key_count() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for i in 0..count.min(4096) {
        let Some(info) = conn.key_at(i) else { continue };
        let value = conn.read_key(info.key);
        if let Some(v) = value {
            if v.as_f64().is_some() {
                out.push(v);
            }
        }
    }
    out
}
