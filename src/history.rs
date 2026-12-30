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
    /// 1-minute buckets, ~26 h.
    pub min1: VecDeque<MetricRow>,
    /// 10-minute buckets, ~26 h.
    pub min10: VecDeque<MetricRow>,
    /// 1-hour buckets, ~31 days.
    pub hour1: VecDeque<MetricRow>,
    /// Current 1-minute accumulator: sum / max per column, and the number
    /// of samples that had a value for it (a minute holds however many
    /// ticks fit — not 30 — and a slow sensor may be unknown for a sample).
    agg_sum: [f64; COLS],
    agg_max: [f32; COLS],
    agg_n: [u32; COLS],
    cur_minute: i64,
    cur10: Vec<MetricRow>,
    cur60: Vec<MetricRow>,
}

const MIN1_CAP: usize = 1560; // ~26 h
const MIN10_CAP: usize = 160; // ~26 h
const HOUR_CAP: usize = 760; // ~31 d
const TABLES: [(&str, i64, &str); 3] = [
    ("samples_min", 26 * 3600, "min1"),
    ("samples_10m", 26 * 3600, "min10"),
    ("samples_1h", 31 * 86400, "hour1"),
];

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
        for (table, _, _) in TABLES {
            if let Err(e) = conn.execute(
                &format!("CREATE TABLE IF NOT EXISTS {table} (t INTEGER PRIMARY KEY, {cols} REAL NOT NULL DEFAULT 0)"),
                [],
            ) {
                eprintln!("history: create {table}: {e}");
            }
        }
        let _ = conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;");
        self.db = Some(conn);
        self.read_back();
    }

    /// Load persisted buckets and drop everything past the retention window.
    fn read_back(&mut self) {
        let Some(conn) = &self.db else { return };
        let now = now_epoch();
        for (table, window, target) in TABLES {
            let cutoff = now - window;
            let sql = format!("SELECT t, {cols} FROM {table} WHERE t > {cutoff} ORDER BY t", cols = COL_NAMES.join(", "));
            let Ok(mut stmt) = conn.prepare(&sql) else { continue };
            let rows = stmt.query_map([], |r| {
                let t: i64 = r.get(0)?;
                let mut c = [0f32; COLS];
                for (i, v) in c.iter_mut().enumerate() {
                    *v = r.get::<_, f64>(i + 1).unwrap_or(0.0) as f32;
                }
                Ok(MetricRow::from_cols(t, &c))
            });
            if let Ok(rows) = rows {
                let dst = match target {
                    "min1" => &mut self.min1,
                    "min10" => &mut self.min10,
                    _ => &mut self.hour1,
                };
                for row in rows.flatten() {
                    dst.push_back(row);
                }
            }
            // Trim rows past retention from the DB itself.
            let _ = conn.execute(&format!("DELETE FROM {table} WHERE t <= {cutoff}"), []);
        }
        let (a, b, c) = (self.min1.len(), self.min10.len(), self.hour1.len());
        eprintln!("history: read back min1={a} min10={b} hour1={c}");
    }

    fn insert_row(&self, table: &str, row: &MetricRow) {
        let Some(conn) = &self.db else { return };
        let placeholders = COL_NAMES.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!("INSERT OR REPLACE INTO {table} (t, {cols}) VALUES (?, {placeholders})", cols = COL_NAMES.join(", "));
        let c = row.cols();
        let params: Vec<&dyn rusqlite::ToSql> = std::iter::once(&row.t as &dyn rusqlite::ToSql)
            .chain(c.iter().map(|v| v as &dyn rusqlite::ToSql))
            .collect();
        if let Err(e) = conn.execute(&sql, params.as_slice()) {
            eprintln!("history: insert {table}: {e}");
        }
    }

    /// Sample count per bucket that just closed, aggregated into a row.
    fn aggregate(rows: &[MetricRow]) -> MetricRow {
        let mut c = [0f32; COLS];
        if rows.is_empty() {
            return MetricRow::default();
        }
        let t = rows.first().map(|r| r.t).unwrap_or(0);
        let n = rows.len() as f32;
        for r in rows {
            for (i, v) in r.cols().iter().enumerate() {
                c[i] += v;
            }
        }
        for v in &mut c {
            *v /= n;
        }
        MetricRow::from_cols(t, &c)
    }

    fn push_bucket(&mut self, row: MetricRow) {
        let now = now_epoch();
        // 1-minute table.
        self.min1.push_back(row);
        while self.min1.len() > MIN1_CAP || self.min1.front().is_some_and(|r| now - r.t > 26 * 3600) {
            self.min1.pop_front();
        }
        self.insert_row("samples_min", &row);
        // 10-minute table: close the bucket once it spans >= 10 min (time-
        // driven, so restart gaps can't stall it the way a fixed `t % 600`
        // boundary check did).
        self.cur10.push(row);
        let first10 = self.cur10.first().map(|r| r.t).unwrap_or(row.t);
        if now - first10 >= 600 {
            let mut agg = Self::aggregate(&self.cur10);
            agg.t = first10;
            self.cur10.clear();
            self.min10.push_back(agg);
            while self.min10.len() > MIN10_CAP
                || self.min10.front().is_some_and(|r| now - r.t > 26 * 3600)
            {
                self.min10.pop_front();
            }
            self.insert_row("samples_10m", &agg);
        }
        // 1-hour table, same time-driven closing.
        self.cur60.push(row);
        let first60 = self.cur60.first().map(|r| r.t).unwrap_or(row.t);
        if now - first60 >= 3600 {
            let mut agg = Self::aggregate(&self.cur60);
            agg.t = first60;
            self.cur60.clear();
            self.hour1.push_back(agg);
            while self.hour1.len() > HOUR_CAP
                || self.hour1.front().is_some_and(|r| now - r.t > 31 * 86400)
            {
                self.hour1.pop_front();
            }
            self.insert_row("samples_1h", &agg);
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

        // ----- long term accumulation -----
        // `known[i]` = this sample has a value for column i. The slow sensors
        // (temperature, power, fan) may have none yet — right after a fresh
        // start, or if a read failed. Those samples are left out of that
        // column's average instead of writing a fake 0 (which showed up as
        // dips to 0 °C in the history charts).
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
        let minute = now_epoch() / 60;
        if self.cur_minute == 0 {
            self.cur_minute = minute;
        }
        // Close the minute before its first sample of the next one lands.
        if minute != self.cur_minute {
            let t = self.cur_minute * 60;
            let mut c = [0f32; COLS];
            let prev = self.min1.back().map(|r| r.cols());
            for i in 0..COLS {
                c[i] = if self.agg_n[i] > 0 {
                    (self.agg_sum[i] / self.agg_n[i] as f64) as f32
                } else {
                    // Nothing measured for this column in the whole minute:
                    // carry the previous bucket's value forward, not a 0.
                    prev.map(|p| p[i]).unwrap_or(0.0)
                };
            }
            let row = MetricRow::from_cols(t, &c);
            self.agg_sum = [0.0; COLS];
            self.agg_max = [0.0; COLS];
            self.agg_n = [0; COLS];
            self.cur_minute = minute;
            self.push_bucket(row);
        }
        for i in 0..COLS {
            if known[i] {
                self.agg_sum[i] += v[i] as f64;
                self.agg_max[i] = self.agg_max[i].max(v[i]);
                self.agg_n[i] += 1;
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
    /// Seconds between consecutive points of this range's series.
    pub fn step_secs(self) -> u64 {
        match self {
            TimeRange::Raw => 2,
            TimeRange::H1 => 60,
            TimeRange::H24 => 600,
            TimeRange::D7 | TimeRange::D30 => 3600,
        }
    }
}

impl History {
    fn rows(&self, range: TimeRange) -> Vec<MetricRow> {
        let take_rev = |src: &VecDeque<MetricRow>, n: usize| -> Vec<MetricRow> {
            let tail: Vec<MetricRow> = src.iter().rev().take(n).cloned().collect();
            tail.into_iter().rev().collect()
        };
        match range {
            TimeRange::Raw => Vec::new(),
            TimeRange::H1 => take_rev(&self.min1, 60),
            TimeRange::H24 => take_rev(&self.min10, 144),
            TimeRange::D7 => take_rev(&self.hour1, 168),
            TimeRange::D30 => self.hour1.iter().copied().collect(),
        }
    }

    /// One series from the selected range; empty for Raw (callers use the raw
    /// ring buffer there).
    pub fn range_series(&self, range: TimeRange, col: usize) -> Vec<f32> {
        self.rows(range)
            .iter()
            .map(|r| r.cols()[col])
            .collect()
    }

    /// Peak of one column within the range (falls back to the raw series' peak).
    pub fn range_max(&self, range: TimeRange, col: usize, raw_max: f32) -> f32 {
        if range == TimeRange::Raw {
            return raw_max;
        }
        self.rows(range)
            .iter()
            .map(|r| r.cols()[col])
            .fold(0.0, f32::max)
    }
}
