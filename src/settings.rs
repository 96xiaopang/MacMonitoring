//! App settings, persisted in the same SQLite database as the history
//! (table `config`, one row per key) — a single store for everything the
//! app keeps on disk.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use objc2_foundation::NSInteger;
use rusqlite::{Connection, params};

use crate::status_item::ItemKind;

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Which menu bar items are shown.
    pub show_net: bool,
    pub show_temp: bool,
    pub show_cpu: bool,
    pub show_mem: bool,
    pub show_disk: bool,
    pub show_battery: bool,
    /// Sampling interval in seconds.
    pub interval: u64,
    /// Network rates in bits (false) or bytes (true, iStat style).
    pub net_bytes: bool,
    /// Show the public IP row in the network panel.
    pub show_public_ip: bool,
    /// Launch at login (registered via SMAppService; the flag is what the UI
    /// toggles, the registration itself lives in main.rs).
    pub launch_at_login: bool,
    /// Panel dismissed by a click outside.
    pub click_outside_closes: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            show_net: true,
            show_temp: true,
            show_cpu: true,
            show_mem: true,
            show_disk: true,
            show_battery: true,
            interval: 2,
            net_bytes: true,
            show_public_ip: true,
            launch_at_login: false,
            click_outside_closes: true,
        }
    }
}

impl Settings {
    pub fn shown(&self, kind: ItemKind) -> bool {
        match kind {
            ItemKind::Net => self.show_net,
            ItemKind::Temp => self.show_temp,
            ItemKind::Cpu => self.show_cpu,
            ItemKind::Mem => self.show_mem,
            ItemKind::Disk => self.show_disk,
            ItemKind::Battery => self.show_battery,
        }
    }

    pub fn set_shown(&mut self, kind: ItemKind, on: bool) {
        match kind {
            ItemKind::Net => self.show_net = on,
            ItemKind::Temp => self.show_temp = on,
            ItemKind::Cpu => self.show_cpu = on,
            ItemKind::Mem => self.show_mem = on,
            ItemKind::Disk => self.show_disk = on,
            ItemKind::Battery => self.show_battery = on,
        }
    }

    /// (key, value) pairs for the `config` table, in a fixed order.
    fn pairs(&self) -> Vec<(&'static str, String)> {
        vec![
            ("show_net", self.show_net.to_string()),
            ("show_temp", self.show_temp.to_string()),
            ("show_cpu", self.show_cpu.to_string()),
            ("show_mem", self.show_mem.to_string()),
            ("show_disk", self.show_disk.to_string()),
            ("show_battery", self.show_battery.to_string()),
            ("interval", self.interval.to_string()),
            ("net_bytes", self.net_bytes.to_string()),
            ("show_public_ip", self.show_public_ip.to_string()),
            ("launch_at_login", self.launch_at_login.to_string()),
            ("click_outside_closes", self.click_outside_closes.to_string()),
        ]
    }

    fn parse(key: &str, val: &str) -> Option<Box<dyn FnOnce(&mut Self)>> {
        let flag = val == "true";
        let b = |f: fn(&mut Settings, bool)| Some(Box::new(move |s: &mut Settings| f(s, flag)) as Box<dyn FnOnce(&mut Settings)>);
        match key {
            "show_net" => b(|s, v| s.show_net = v),
            "show_temp" => b(|s, v| s.show_temp = v),
            "show_cpu" => b(|s, v| s.show_cpu = v),
            "show_mem" => b(|s, v| s.show_mem = v),
            "show_disk" => b(|s, v| s.show_disk = v),
            "show_battery" => b(|s, v| s.show_battery = v),
            "net_bytes" => b(|s, v| s.net_bytes = v),
            "show_public_ip" => b(|s, v| s.show_public_ip = v),
            "launch_at_login" => b(|s, v| s.launch_at_login = v),
            "click_outside_closes" => b(|s, v| s.click_outside_closes = v),
            "interval" => val.parse().ok().map(|v| Box::new(move |s: &mut Settings| s.interval = v) as Box<dyn FnOnce(&mut Settings)>),
            _ => None,
        }
    }
}

/// Shared, persisted settings handle.
#[derive(Clone)]
pub struct SettingsStore(pub Arc<Mutex<Settings>>);

impl Default for SettingsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsStore {
    pub fn new() -> Self {
        Self(Arc::new(Mutex::new(Settings::default())))
    }

    pub fn get(&self) -> Settings {
        self.0.lock().unwrap().clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut Settings)) -> Settings {
        let mut s = self.0.lock().unwrap();
        f(&mut s);
        s.clone()
    }
}

/// Open (or create) the `config` table in the shared db and load settings.
pub fn load(conn: &Connection) -> Settings {
    let mut s = Settings::default();
    if conn
        .execute(
            "CREATE TABLE IF NOT EXISTS config (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
            [],
        )
        .is_err()
    {
        return s;
    }
    let Ok(mut stmt) = conn.prepare("SELECT key, value FROM config") else {
        return s;
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) else {
        return s;
    };
    for (k, v) in rows.flatten() {
        if let Some(apply) = Settings::parse(&k, &v) {
            apply(&mut s);
        }
    }
    s
}

/// Write every setting back to the `config` table.
pub fn save(conn: &Connection, s: &Settings) {
    for (k, v) in s.pairs() {
        let _ = conn.execute(
            "INSERT OR REPLACE INTO config (key, value) VALUES (?1, ?2)",
            params![k, v],
        );
    }
}

/// Where the app keeps its database (same path history.rs uses).
pub fn db_path() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let dir = PathBuf::from(home).join("Library/Application Support/MacMonitoring");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("history.db"))
}

/// Register/unregister login launch via SMAppService (macOS 13+). The app
/// registers itself (a LaunchAgent plist is generated by the system).
pub fn set_launch_at_login(on: bool) -> Result<(), String> {
    // SMAppService.mainAppService.registerWithCompletionHandler — use the
    // Objective-C runtime directly to avoid another dependency.
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    let service: *mut AnyObject = unsafe { msg_send![class!(SMAppService), mainAppService] };
    if service.is_null() {
        return Err("SMAppService unavailable".into());
    }
    // The completion handler is a block2 block; keep it simple with the
    // synchronous variant via a semaphore.
    let ok = if on {
        unsafe { msg_send![service, registerAndReturnError: std::ptr::null_mut::<*mut AnyObject>()] }
    } else {
        unsafe { msg_send![service, unregisterAndReturnError: std::ptr::null_mut::<*mut AnyObject>()] }
    };
    if ok {
        Ok(())
    } else {
        Err(if on { "注册开机自启失败(需要在「应用程序」中运行)".into() } else { "取消开机自启失败".into() })
    }
}

/// Whether login launch is currently registered.
pub fn launch_at_login_registered() -> bool {
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    let service: *mut AnyObject = unsafe { msg_send![class!(SMAppService), mainAppService] };
    if service.is_null() {
        return false;
    }
    let status: NSInteger = unsafe { msg_send![service, status] };
    status == 1 // SMAppServiceStatusEnabled
}
