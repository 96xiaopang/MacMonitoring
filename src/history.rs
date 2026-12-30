//! Fixed-capacity history buffers for the graphs, plus SQLite-backed long
//! term history: like iStat Menus (which keeps `hour_/day_/week_/month_*`
//! tables in its own SQLite db), samples are averaged into 1-minute buckets
//! and down-sampled into 10-minute and 1-hour tables covering a month.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

use crate::sensors::{Sample, SensorGroup};

pub const HISTORY_LEN: usize = 240;

/// Aggregate-bucket columns, in a fixed order (also the DB column order).
const COLS: usize = 15;
const COL_NAMES: [&str; COLS] = [
    "cpu", "user", "sys", "gpu", "mem", "nrx", "ntx", "dr", "dw", "bat", "load1", "ctemp",
    "gtemp", "pwr", "fan",
];
const C_CPU: usize = 0;
const C_USER: usize = 1;
const C_SYS: usize = 2;
const C_GPU: usize = 3;
const C_MEM: usize = 4;
const C_NRX: usize = 5;
const C_NTX: usize = 6;
const C_DR: usize = 7;
const C_DW: usize = 8;
const C_BAT: usize = 9;
const C_LOAD1: usize = 10;
const C_CTEMP: usize = 11;
const C_GTEMP: usize = 12;
const C_PWR: usize = 13;
const C_FAN: usize = 14;

/// One averaged bucket (1 min, 10 min, or 1 h). Values are averages over the
/// bucket; the peak of a range is derivable from the finer bucket below it.
#[derive(Clone, Copy, Default, Debug)]
pub struct MetricRow {
    /// Epoch seconds, aligned to the bucket start.
    pub t: i64,
    pub cpu: f32,
    pub user: f32,
    pub sys: f32,
    pub gpu: f32,
    pub mem: f32,
    pub nrx: f32,
    pub ntx: f32,
    pub dr: f32,
    pub dw: f32,
    pub bat: f32,
    pub load1: f32,
    pub ctemp: f32,
    pub gtemp: f32,
    pub pwr: f32,
    pub fan: f32,
}

impl MetricRow {
    fn cols(&self) -> [f32; COLS] {
        [
            self.cpu, self.user, self.sys, self.gpu, self.mem, self.nrx, self.ntx, self.dr,
            self.dw, self.bat, self.load1, self.ctemp, self.gtemp, self.pwr, self.fan,
        ]
    }

    fn from_cols(t: i64, c: &[f32; COLS]) -> Self {
        MetricRow {
            t,
            cpu: c[C_CPU],
            user: c[C_USER],
            sys: c[C_SYS],
            gpu: c[C_GPU],
            mem: c[C_MEM],
            nrx: c[C_NRX],
            ntx: c[C_NTX],
            dr: c[C_DR],
            dw: c[C_DW],
            bat: c[C_BAT],
            load1: c[C_LOAD1],
            ctemp: c[C_CTEMP],
            gtemp: c[C_GTEMP],
            pwr: c[C_PWR],
            fan: c[C_FAN],
        }
    }
}

#[derive(Default, Clone)]
pub struct Series {
    data: VecDeque<f32>,
}

impl Series {
    pub fn push(&mut self, v: f32) {
        if self.data.len() == HISTORY_LEN {
            self.data.pop_front();
        }
        self.data.push_back(v);
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = f32> + '_ {
        self.data.iter().copied()
    }

    pub fn last(&self) -> Option<f32> {
        self.data.back().copied()
    }

    pub fn max(&self) -> f32 {
        self.data.iter().copied().fold(0.0, f32::max)
    }
}

/// All tracked metrics.
#[derive(Default)]
pub struct History {
    pub cpu: Series,
    pub cpu_user: Series,
    pub cpu_system: Series,
    pub gpu: Series,
    pub mem: Series,
    pub net_rx: Series,
    pub net_tx: Series,
    pub disk_read: Series,
    pub disk_write: Series,
    pub battery: Series,
    pub loadavg1: Series,
    /// Group-average temperature histories for the sensors panel.
    pub cpu_temp: Series,
    pub gpu_temp: Series,
    /// First fan's speed.
    pub fan: Series,
    /// Total system power draw (W).
    pub power: Series,
    /// Per-sensor history keyed by friendly label.
    pub sensors: HashMap<String, Series>,
    pub last: Option<Sample>,

    // ----- long term (SQLite) -----
    db: Option<Connection>,
    /// iStat-style slot tables: one instantaneous sample per time slot of
    /// each range's grid (index = `range_index`), at most 600 rows per range.
    slots: [VecDeque<MetricRow>; RANGES.len()],
}

/// The four long-term ranges, the way iStat Menus stores them: a fixed grid
/// of ~600 instantaneous samples per range (not bucket averages). Empty
/// slots — times the app wasn't running — stay empty and show as gaps.
/// (range, table, slot seconds, slots, retention seconds)
const RANGES: [(TimeRange, &str, i64, usize, i64); 4] = [
    (TimeRange::H1, "hist_1h", 6, 600, 3600),
    (TimeRange::H24, "hist_24h", 144, 600, 86400),
    (TimeRange::D7, "hist_7d", 1008, 600, 7 * 86400),
    (TimeRange::D30, "hist_30d", 4320, 600, 30 * 86400),
];

fn range_index(range: TimeRange) -> Option<usize> {
    RANGES.iter().position(|(r, ..)| *r == range)
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn db_path() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    let dir = PathBuf::from(home).join("Library/Application Support/MacMonitoring");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("history.db"))
}

impl History {
    /// The shared SQLite connection (settings live in the same db).
    pub fn db(&self) -> Option<&Connection> {
        self.db.as_ref()
    }

    pub fn open_db(&mut self) {
        let Some(path) = db_path() else { return };
        let Ok(conn) = Connection::open(&path) else {
            eprintln!("history: cannot open {}", path.display());
            return;
        };
        let cols = COL_NAMES.join(" REAL NOT NULL DEFAULT 0, ");
        for (_, table, ..) in RANGES {
            if let Err(e) = conn.execute(
                &format!("CREATE TABLE IF NOT EXISTS {table} (t INTEGER PRIMARY KEY, {cols} REAL NOT NULL DEFAULT 0)"),
                [],
            ) {
                eprintln!("history: create {table}: {e}");
            }
        }
        // Versions before the slot tables stored averaged buckets
        // (samples_min / samples_10m / samples_1h). Move what they held into
        // the slot tables (best effort: an average placed at its slot) and
        // only then drop them, so an upgrade keeps the history it had.
        Self::migrate_legacy(&conn);
        let _ = conn.execute_batch(
            "DROP TABLE IF EXISTS samples_min; DROP TABLE IF EXISTS samples_10m; DROP TABLE IF EXISTS samples_1h;",
        );
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
        self.db = Some(conn);
        self.read_back();
    }

    /// Copy rows of a legacy averaged table into a slot table, snapping each
    /// timestamp to the slot grid (newer versions of the same slot win).
    fn migrate_table(conn: &Connection, from: &str, to: &str, slot: i64) {
        let exists = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1",
                [from],
                |_| Ok(()),
            )
            .is_ok();
        if !exists {
            return;
        }
        let cols = COL_NAMES.join(", ");
        let placeholders = COL_NAMES.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let Ok(mut stmt) = conn.prepare(&format!("SELECT t, {cols} FROM {from} ORDER BY t")) else {
            return;
        };
        let rows: Vec<(i64, [f64; COLS])> = stmt
            .query_map([], |r| {
                let t: i64 = r.get(0)?;
                let mut c = [0.0f64; COLS];
                for (i, v) in c.iter_mut().enumerate() {
                    *v = r.get::<_, f64>(i + 1).unwrap_or(0.0);
                }
                Ok((t, c))
            })
            .map(|it| it.flatten().collect())
            .unwrap_or_default();
        let sql = format!("INSERT OR REPLACE INTO {to} (t, {cols}) VALUES (?, {placeholders})");
        for (t, c) in rows {
            let snapped = (t / slot) * slot;
            let params: Vec<&dyn rusqlite::ToSql> = std::iter::once(&snapped as &dyn rusqlite::ToSql)
                .chain(c.iter().map(|v| v as &dyn rusqlite::ToSql))
                .collect();
            let _ = conn.execute(&sql, params.as_slice());
        }
    }

    fn migrate_legacy(conn: &Connection) {
        Self::migrate_table(conn, "samples_min", "hist_1h", 6);
        Self::migrate_table(conn, "samples_min", "hist_24h", 144);
        Self::migrate_table(conn, "samples_1h", "hist_7d", 1008);
        Self::migrate_table(conn, "samples_1h", "hist_30d", 4320);
    }

    /// Load the persisted slot rows of every range and drop what is past
    /// its retention window.
    fn read_back(&mut self) {
        let Some(conn) = &self.db else { return };
        let now = now_epoch();
        for (idx, (_, table, slot, slots, retain)) in RANGES.iter().enumerate() {
            let cutoff = now - *retain;
            let sql = format!(
                "SELECT t, {cols} FROM {table} WHERE t > {cutoff} ORDER BY t",
                cols = COL_NAMES.join(", ")
            );
            let Ok(mut stmt) = conn.prepare(&sql) else { continue };
            let rows = stmt.query_map([], |r| {
                let t: i64 = r.get(0)?;
                let mut c = [0f32; COLS];
                for (i, v) in c.iter_mut().enumerate() {
                    // -1 is the "no reading" sentinel (no metric is negative).
                    let x = r.get::<_, f64>(i + 1).unwrap_or(-1.0) as f32;
                    *v = if x < 0.0 { f32::NAN } else { x };
                }
                Ok(MetricRow::from_cols(t, &c))
            });
            if let Ok(rows) = rows {
                let dst = &mut self.slots[idx];
                for row in rows.flatten() {
                    dst.push_back(row);
                }
                while dst.len() > *slots {
                    dst.pop_front();
                }
            }
            let _ = conn.execute(&format!("DELETE FROM {table} WHERE t <= {cutoff}"), []);
            let _ = slot;
        }
        let lens: Vec<usize> = self.slots.iter().map(|d| d.len()).collect();
        eprintln!("history: read back {lens:?} (1h/24h/7d/30d)");
    }

    fn insert_row(&self, table: &str, row: &MetricRow) {
        let Some(conn) = &self.db else { return };
        let placeholders = COL_NAMES.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!("INSERT OR REPLACE INTO {table} (t, {cols}) VALUES (?, {placeholders})", cols = COL_NAMES.join(", "));
        // NaN (no reading for a slow column) is stored as -1.
        let c = row.cols().map(|v| if v.is_finite() { v as f64 } else { -1.0 });
        let params: Vec<&dyn rusqlite::ToSql> = std::iter::once(&row.t as &dyn rusqlite::ToSql)
            .chain(c.iter().map(|v| v as &dyn rusqlite::ToSql))
            .collect();
        if let Err(e) = conn.execute(&sql, params.as_slice()) {
            eprintln!("history: insert {table}: {e}");
        }
    }

    pub fn push(&mut self, s: &Sample) {
        self.cpu.push((s.cpu.user + s.cpu.system) * 100.0);
        self.cpu_user.push(s.cpu.user * 100.0);
        self.cpu_system.push(s.cpu.system * 100.0);
        self.gpu.push(s.gpu.utilization);
        self.mem.push(s.mem.used_ratio() * 100.0);
        self.net_rx.push(s.net.rx as f32);
        self.net_tx.push(s.net.tx as f32);
        self.disk_read.push(s.disk.read as f32);
        self.disk_write.push(s.disk.write as f32);
        self.battery.push(s.battery.percent);
        self.loadavg1.push(s.loadavg[0] as f32);
        // The sensors panel's "CPU/GPU 平均" rows show group averages, so the
        // curves must average too (Sample::cpu_temp() is the hottest core,
        // which is what the menu bar icon shows — a different metric).
        let group_avg = |g: SensorGroup| {
            let (sum, n) = s
                .sensors
                .iter()
                .filter(|r| r.group == g)
                .fold((0.0, 0usize), |(a, n), r| (a + r.value, n + 1));
            (n > 0).then(|| (sum / n as f64) as f32)
        };
        if let Some(t) = group_avg(SensorGroup::CpuCore) {
            self.cpu_temp.push(t);
        }
        if let Some(t) = group_avg(SensorGroup::GpuCore) {
            self.gpu_temp.push(t);
        }
        if let Some(f) = s.sensors.iter().find(|r| r.group == SensorGroup::Fans) {
            self.fan.push(f.value as f32);
        }
        if let Some(w) = s.power.system {
            self.power.push(w as f32);
        }
        for r in &s.sensors {
            self.sensors.entry(r.label.clone()).or_default().push(r.value as f32);
        }
        self.last = Some(s.clone());

        // ----- long term: one instantaneous sample per slot of each range -----
        // `known[i]` = this sample has a value for column i; unknown slow
        // columns are stored as NaN (no reading yet / read failed), never 0.
        let mut v = [0f32; COLS];
        let mut known = [true; COLS];
        v[C_CPU] = (s.cpu.user + s.cpu.system) * 100.0;
        v[C_USER] = s.cpu.user * 100.0;
        v[C_SYS] = s.cpu.system * 100.0;
        v[C_GPU] = s.gpu.utilization;
        v[C_MEM] = s.mem.used_ratio() * 100.0;
        v[C_NRX] = s.net.rx as f32;
        v[C_NTX] = s.net.tx as f32;
        v[C_DR] = s.disk.read as f32;
        v[C_DW] = s.disk.write as f32;
        v[C_BAT] = s.battery.percent;
        v[C_LOAD1] = s.loadavg[0] as f32;
        for (col, series) in [
            (C_CTEMP, &self.cpu_temp),
            (C_GTEMP, &self.gpu_temp),
            (C_PWR, &self.power),
            (C_FAN, &self.fan),
        ] {
            match series.last() {
                Some(x) => v[col] = x,
                None => known[col] = false,
            }
        }
        for (i, k) in known.iter().enumerate() {
            if !k {
                v[i] = f32::NAN;
            }
        }
        let now = now_epoch();
        for (idx, (_, table, slot_secs, slots, _)) in RANGES.iter().enumerate() {
            let t = (now / *slot_secs) * *slot_secs;
            let row = MetricRow::from_cols(t, &v);
            let (cur, new_slot) = {
                let dq = &mut self.slots[idx];
                let new_slot = dq.back().map(|r| r.t) != Some(t);
                if new_slot {
                    dq.push_back(row);
                    while dq.len() > *slots {
                        dq.pop_front();
                    }
                } else if let Some(back) = dq.back_mut() {
                    // Same slot: the freshest sample of the slot replaces it.
                    *back = row;
                }
                (dq.back().copied(), new_slot)
            };
            if let Some(row) = cur {
                self.insert_row(table, &row);
            }
            if new_slot {
                // Drop rows that fell out of the window from the DB too.
                if let Some(conn) = &self.db {
                    let oldest = t - *slot_secs * (*slots as i64 - 1);
                    let _ = conn.execute(&format!("DELETE FROM {table} WHERE t < {oldest}"), []);
                }
            }
        }
    }
}

/// A chart's data source: the raw ring buffer or one of the SQLite-backed
/// aggregate tables.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TimeRange {
    Raw,
    H1,
    H24,
    D7,
    D30,
}

impl Default for TimeRange {
    /// Expanded charts default to the 1-hour view (iStat's default).
    fn default() -> Self {
        TimeRange::H1
    }
}

impl TimeRange {
    /// Tabs of the history window, in order (the raw series has no tab).
    pub const TABS: [TimeRange; 4] = [TimeRange::H1, TimeRange::H24, TimeRange::D7, TimeRange::D30];
    pub fn label(self) -> &'static str {
        match self {
            TimeRange::Raw => "实时",
            TimeRange::H1 => "1 小时",
            TimeRange::H24 => "24 小时",
            TimeRange::D7 => "7 天",
            TimeRange::D30 => "30 天",
        }
    }
    /// Seconds between consecutive points of this range's series (the
    /// slot grid, as iStat stores it: 6 s / 144 s / 1008 s / 4320 s).
    pub fn step_secs(self) -> u64 {
        match self {
            TimeRange::Raw => 2,
            TimeRange::H1 => 6,
            TimeRange::H24 => 144,
            TimeRange::D7 => 1008,
            TimeRange::D30 => 4320,
        }
    }
}

impl History {
    /// One series from the selected range: exactly `slots` points, one per
    /// slot of the range's grid, ending at the current slot. Slots with no
    /// sample are NaN (drawn as gaps). Empty for Raw (callers use the raw
    /// ring buffer there).
    pub fn range_series(&self, range: TimeRange, col: usize) -> Vec<f32> {
        let Some(idx) = range_index(range) else { return Vec::new() };
        let (_, _, slot_secs, slots, _) = RANGES[idx];
        let now = now_epoch();
        let end = now / slot_secs;
        let start = end - (slots as i64 - 1);
        let mut out = vec![f32::NAN; slots];
        for r in &self.slots[idx] {
            let s = r.t / slot_secs;
            if s >= start && s <= end {
                out[(s - start) as usize] = r.cols()[col];
            }
        }
        out
    }

    /// Peak of one column within the range (falls back to the raw series' peak).
    pub fn range_max(&self, range: TimeRange, col: usize, raw_max: f32) -> f32 {
        if range == TimeRange::Raw {
            return raw_max;
        }
        self.range_series(range, col)
            .into_iter()
            .filter(|v| v.is_finite())
            .fold(0.0, f32::max)
    }
}
