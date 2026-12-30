//! Battery via IOPS power sources + `AppleSmartBattery` IORegistry entry,
//! matching iStat Menus' imports (`IOPSCopyPowerSourcesInfo`, …).

use super::iokit::{self, IoObject, KIO_MAIN_PORT_DEFAULT, create_properties};

#[derive(Clone, Copy, Default, Debug)]
pub struct BatteryInfo {
    pub present: bool,
    /// 0..=100.
    pub percent: f32,
    pub charging: bool,
    pub ac_attached: bool,
    /// AC attached and battery at/above charge limit.
    pub fully_charged: bool,
    pub cycles: u32,
    pub health: f32, // current max vs design, 0..=1
    /// Instantaneous power draw in watts (positive = discharging).
    pub watts: f32,
    /// Bus voltage in volts.
    pub volts: f32,
    /// Current in milliamps (signed; negative = discharging).
    pub amps: f32,
    /// Battery temperature in °C.
    pub temperature: f32,
    /// Estimated minutes remaining (iStat-style), None on AC.
    pub minutes: Option<u32>,
}

pub struct BatteryReader;

impl BatteryReader {
    pub fn new() -> Self {
        Self
    }

    /// Debug (MACMON_BATTERY_TEST): which step of a failed read gave up.
    fn fail(step: &'static str) {
        if std::env::var_os("MACMON_BATTERY_TEST").is_some() {
            eprintln!("battery: read failed at {step}");
        }
    }

    pub fn sample(&self) -> BatteryInfo {
        let mut info = BatteryInfo::default();
        unsafe {
            let name = std::ffi::CString::new("AppleSmartBattery").unwrap();
            let matching = iokit::IOServiceMatching(name.as_ptr());
            if matching.is_null() {
                Self::fail("IOServiceMatching");
                return info;
            }
            let service = IoObject::take(iokit::IOServiceGetMatchingService(
                KIO_MAIN_PORT_DEFAULT,
                matching,
            ));
            let Some(service) = service else {
                Self::fail("IOServiceGetMatchingService");
                return info;
            };
            let Some(props) = create_properties(service.raw()) else {
                Self::fail("IORegistryEntryCreateCFProperties");
                return info;
            };
            let d = props.as_dict();
            // Apple Silicon reports Current/MaxCapacity as percentages and the
            // real capacities in AppleRaw*; Intel Macs report mAh throughout.
            let raw_max = d.number("AppleRawMaxCapacity").unwrap_or(0.0);
            let max = d.number("MaxCapacity").unwrap_or(0.0);
            let current = d.number("CurrentCapacity").unwrap_or(0.0);
            let design = d.number("DesignCapacity").unwrap_or(0.0);
            let present = d.boolean("BatteryInstalled").unwrap_or(false) || max > 0.0;
            info.present = present;
            info.percent = if max > 0.0 && max <= 100.0 {
                current.clamp(0.0, 100.0) as f32
            } else if max > 0.0 {
                ((current / max) * 100.0).clamp(0.0, 100.0) as f32
            } else {
                0.0
            };
            let health_base = if raw_max > 0.0 { raw_max } else { max };
            info.health = if design > 0.0 && health_base > 100.0 {
                ((health_base / design) * 100.0).clamp(0.0, 200.0) as f32 / 100.0
            } else {
                0.0
            };
            info.cycles = d.number("CycleCount").unwrap_or(0.0) as u32;
            info.charging = d.boolean("IsCharging").unwrap_or(false);
            info.ac_attached = d.boolean("ExternalConnected").unwrap_or(false);
            info.fully_charged = info.ac_attached
                && (d.boolean("FullyCharged").unwrap_or(false)
                    || info.percent >= 99.5);
            let volts = d.number("Voltage").unwrap_or(0.0); // mV
            let amps = d.number("Amperage").unwrap_or(0.0); // mA, signed
            info.volts = (volts / 1000.0) as f32;
            info.amps = amps as f32;
            info.watts = (volts * amps / 1.0e9) as f32; // mV*mA = µW → W
            info.temperature = (d.number("Temperature").unwrap_or(0.0) / 100.0) as f32;
            // 65535 is the battery's "still calculating" sentinel.
            info.minutes = if !info.ac_attached {
                let t = d.number("TimeRemaining").unwrap_or(0.0);
                (t > 0.0 && t < 60000.0).then_some(t as u32)
            } else {
                None
            };
        }
        info
    }
}
