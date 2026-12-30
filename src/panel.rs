//! The dropdown panels, laid out the way iStat Menus does: one translucent
//! surface, hairline dividers between sections, centered blue section titles,
//! compact label/value rows, hand-drawn charts, and an icon tab strip at the
//! bottom to switch panels.
//!
//! Every row built in a loop carries an explicit element id: gpui keeps some
//! per-element text state keyed by element id, and id-less siblings generated
//! from the same code location collide (e.g. a "GPU" title painting "CPU").

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::history::{History, Series, TimeRange};
use crate::sensors::{Sample, SensorGroup, SensorReading};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PanelKind {
    Cpu,
    Memory,
    Disk,
    Network,
    Sensors,
    Battery,
}

const TABS: [PanelKind; 6] = [
    PanelKind::Cpu,
    PanelKind::Memory,
    PanelKind::Disk,
    PanelKind::Network,
    PanelKind::Sensors,
    PanelKind::Battery,
];

// Lucide icons (ISC license), embedded so the tab strip does not depend on
// the asset bundle's default set.
fn icon_svg(kind: PanelKind) -> &'static str {
    match kind {
        PanelKind::Cpu => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="2"/><rect x="9" y="9" width="6" height="6"/><path d="M15 2v2"/><path d="M15 20v2"/><path d="M2 15h2"/><path d="M2 9h2"/><path d="M20 15h2"/><path d="M20 9h2"/><path d="M9 2v2"/><path d="M9 20v2"/></svg>"#
        }
        PanelKind::Memory => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 19v-3"/><path d="M10 19v-3"/><path d="M14 19v-3"/><path d="M18 19v-3"/><path d="M8 5v3"/><path d="M16 5v3"/><rect x="2" y="2" width="20" height="14" rx="2"/></svg>"#
        }
        PanelKind::Disk => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="22" x2="2" y1="12" y2="12"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/><line x1="6" x2="6.01" y1="16" y2="16"/><line x1="10" x2="10.01" y1="16" y2="16"/></svg>"#
        }
        PanelKind::Network => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/></svg>"#
        }
        PanelKind::Sensors => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 4v10.54a4 4 0 1 1-4 0V4a2 2 0 0 1 4 0Z"/></svg>"#
        }
        PanelKind::Battery => {
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="7" width="16" height="10" rx="2"/><line x1="22" x2="22" y1="11" y2="13"/><line x1="6" x2="6" y1="11" y2="13"/></svg>"#
        }
    }
}

// ---------- palette ----------

#[derive(Clone, Copy)]
pub(crate) struct Palette {
    pub(crate) surface: Hsla,
    pub(crate) text: Hsla,
    pub(crate) dim: Hsla,
    pub(crate) title: Hsla,
    pub(crate) blue: Hsla,
    pub(crate) red: Hsla,
    pub(crate) purple: Hsla,
    pub(crate) green: Hsla,
    pub(crate) divider: Hsla,
    pub(crate) track: Hsla,
    pub(crate) chart_bg: Hsla,
    pub(crate) grid: Hsla,
    pub(crate) tab_active: Hsla,
    pub(crate) tab_hover: Hsla,
    pub(crate) icon_on: Hsla,
    /// Opaque-ish background for the chart hover readout.
    pub(crate) tip: Hsla,
    /// Opaque window background (the settings window).
    pub(crate) window_bg: Hsla,
    /// Foreground on an accent-coloured control (switch knob, selected chip).
    pub(crate) on_accent: Hsla,
}

fn rgba(hex: u32) -> Hsla {
    gpui::rgba(hex).into()
}

fn rgb(hex: u32) -> Hsla {
    gpui::rgb(hex).into()
}

impl Palette {
    pub(crate) fn for_appearance(dark: bool) -> Self {
        if dark {
            Self {
                surface: rgba(0x1f1f22e6),
                text: rgb(0xf2f2f7),
                dim: rgb(0x98989f),
                title: rgb(0x3f9ff0),
                blue: rgb(0x3e9ef5),
                red: rgb(0xff453a),
                purple: rgb(0xbf5af2),
                green: rgb(0x30d158),
                divider: rgba(0xffffff1f),
                track: rgb(0x3a3a40),
                chart_bg: rgb(0x2a2a2e),
                grid: rgb(0x3a3a40),
                tab_active: rgb(0x5a5a5f),
                tab_hover: rgba(0xffffff14),
                icon_on: rgb(0xffffff),
                tip: rgba(0x2c2c30f2),
                window_bg: rgb(0x1c1c1e),
                on_accent: rgb(0xffffff),
            }
        } else {
            Self {
                surface: rgba(0xf5f5f7e6),
                text: rgb(0x1d1d1f),
                dim: rgb(0x8a8a8e),
                title: rgb(0x1e9bf0),
                blue: rgb(0x4098f7),
                red: rgb(0xff3b30),
                purple: rgb(0xaf52de),
                green: rgb(0x34c759),
                divider: rgba(0x00000014),
                track: rgb(0xe3e3e8),
                chart_bg: rgb(0xededf1),
                grid: rgb(0xffffff),
                tab_active: rgb(0x2c2c2e),
                tab_hover: rgba(0x0000000d),
                icon_on: rgb(0xffffff),
                tip: rgba(0xfafafaf7),
                window_bg: rgb(0xf5f5f7),
                on_accent: rgb(0xffffff),
            }
        }
    }
}

// ---------- formatting ----------

fn fmt_size(v: f64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = v.max(0.0);
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

fn fmt_size_2(v: f64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = v.max(0.0);
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.2} {}", UNITS[u])
    }
}

fn fmt_rate(v: f64) -> String {
    format!("{}/s", fmt_size(v))
}

fn fmt_bytes(bytes_per_sec: f64) -> String {
    let b = bytes_per_sec.max(0.0);
    if b >= 1e9 {
        format!("{:.2} GB/s", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.2} MB/s", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.1} KB/s", b / 1e3)
    } else {
        format!("{:.0} B/s", b)
    }
}

fn fmt_bytes_short(bytes_per_sec: f64) -> String {
    // "1.9M" style like iStat's peak labels.
    let b = bytes_per_sec.max(0.0);
    if b >= 1e9 {
        format!("{:.1}G", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1}M", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.1}K", b / 1e3)
    } else {
        format!("{:.0}", b)
    }
}

fn fmt_uptime(secs: u64) -> String {
    let d = secs / 86400;
    let h = (secs % 86400) / 3600;
    let m = (secs % 3600) / 60;
    if d > 0 {
        format!("{d} 天 {h} 小时 {m} 分钟")
    } else if h > 0 {
        format!("{h} 小时 {m} 分钟")
    } else {
        format!("{m} 分钟")
    }
}

fn fmt_minutes(m: u32) -> String {
    format!("{}:{:02}", m / 60, m % 60)
}

fn nice_max(v: f64, floor: f64) -> f64 {
    let v = v.max(floor);
    let pow = 10f64.powf(v.log10().floor());
    (v / pow).ceil() * pow
}

fn chip_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "machdep.cpu.brand_string"])
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "System".into())
    })
}

// ---------- public IP (network panel header) ----------

static PUBLIC_IP: OnceLock<Mutex<Option<crate::sensors::network::PublicIp>>> = OnceLock::new();

pub fn public_ip_cell() -> &'static Mutex<Option<crate::sensors::network::PublicIp>> {
    PUBLIC_IP.get_or_init(|| Mutex::new(None))
}

fn public_ip() -> Option<crate::sensors::network::PublicIp> {
    public_ip_cell().lock().ok()?.clone()
}

// ---------- building blocks ----------

/// Centered blue uppercase section title.
fn title(text: &str, pal: &Palette) -> Div {
    div()
        .w_full()
        .pt(px(8.0))
        .pb(px(3.0))
        .text_align(TextAlign::Center)
        .text_size(px(11.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(pal.title)
        .child(text.to_string())
}

fn divider(pal: &Palette) -> Div {
    div().w_full().h(px(1.0)).mt(px(6.0)).mb(px(1.0)).bg(pal.divider)
}

/// Secondary-color sub header ("Public IP", "Fans", "NOT CONNECTED").
fn sub_label(text: &str, pal: &Palette) -> Div {
    div()
        .px(px(12.0))
        .pt(px(5.0))
        .pb(px(1.0))
        .text_size(px(12.0))
        .text_color(pal.dim)
        .child(text.to_string())
}

/// Label left, value right.
fn row(label: &str, value: &str, pal: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .px(px(12.0))
        .h(px(20.0))
        .text_size(px(12.0))
        .text_color(pal.text)
        .child(div().flex_1().truncate().child(label.to_string()))
        .child(div().flex_shrink_0().child(value.to_string()))
}

fn bar(ratio: f32, width: f32, height: f32, color: Hsla, track: Hsla) -> Div {
    div()
        .w(px(width))
        .h(px(height))
        .rounded(px(height / 2.0))
        .bg(track)
        .overflow_hidden()
        .flex()
        .items_end()
        .child(
            div()
                .h_full()
                .w(relative(ratio.clamp(0.0, 1.0)))
                .rounded(px(height / 2.0))
                .bg(color),
        )
}

/// Sensor row: label, value, then a short bar at the right edge (iStat style).
/// The bar is colored by how far into its domain the reading sits
/// (cold blue → green → yellow → orange → red hot).
fn sensor_row(r: &SensorReading, pal: &Palette) -> Div {
    let ratio = ((r.value - r.domain.0) / (r.domain.1 - r.domain.0).max(1e-6)) as f32;
    let value = format_sensor(r);
    div()
        .flex()
        .items_center()
        .px(px(12.0))
        .h(px(20.0))
        .text_size(px(12.0))
        .text_color(pal.text)
        .child(div().flex_1().truncate().child(r.label.clone()))
        .child(div().w(px(70.0)).text_align(TextAlign::Right).child(value))
        .child(div().ml(px(8.0)).child(bar(ratio, 36.0, 5.0, heat_color(ratio), pal.track)))
}

/// How far the group's latest average sits in its display domain (0..1).
fn heat_ratio(items: &[&SensorReading]) -> f32 {
    let (Some(r), Some((d0, d1))) = (items.first(), items.first().map(|r| r.domain)) else {
        return 0.0;
    };
    let _ = r;
    let (sum, n) = items.iter().fold((0.0f64, 0usize), |(a, n), r| (a + r.value, n + 1));
    let avg = sum / n.max(1) as f64;
    ((avg - d0) / (d1 - d0).max(1e-6)) as f32
}

/// Green → yellow → orange → red scale for "how close to the limit" bars.
fn heat_color(ratio: f32) -> Hsla {
    let r = ratio.clamp(0.0, 1.0);
    let hex = if r < 0.30 {
        0x4098f7 // cool — blue
    } else if r < 0.50 {
        0x34c759 // green
    } else if r < 0.70 {
        0xffcc00 // yellow
    } else if r < 0.85 {
        0xff9500 // orange
    } else {
        0xff3b30 // hot — red
    };
    rgb(hex)
}

fn format_sensor(r: &SensorReading) -> String {
    match r.unit.trim() {
        "°" => format!("{:.0}°", r.value),
        "rpm" => format!("{:.0} rpm", r.value),
        "W" => format!("{:.2} W", r.value),
        "V" => format!("{:.2} V", r.value),
        "A" => format!("{:.2} A", r.value),
        _ => format!("{:.1}{}", r.value, r.unit.trim()),
    }
}

/// Colored square + label + value (chart legends, memory breakdown).
fn legend(color: Hsla, label: &str, value: &str, pal: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .text_size(px(12.0))
        .text_color(pal.text)
        .child(div().size(px(8.0)).rounded(px(2.0)).bg(color))
        .child(div().child(label.to_string()))
        .child(div().child(value.to_string()))
}

/// Label left, value + bar at the right edge (iStat's chip "Memory / GPU").
fn meter(label: &str, ratio: f32, value: &str, color: Hsla, pal: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .px(px(12.0))
        .h(px(21.0))
        .text_size(px(12.0))
        .text_color(pal.text)
        .child(div().child(label.to_string()))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(70.0)).text_align(TextAlign::Right).text_color(pal.dim).child(value.to_string()))
                .child(bar(ratio, 92.0, 6.0, color, pal.track)),
        )
}

/// Full-width rounded bar with a label row above it.
fn meter_block(label: &str, pct: f32, pal: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .px(px(12.0))
        .py(px(4.0))
        .child(row(label, &format!("{:.0}%", pct * 100.0), pal).px_0())
        .child(bar(pct, 300.0, 8.0, pal.blue, pal.track).w_full())
}

/// PROCESSES table: name + one or two right-aligned value columns. With a
/// single column the values hug the panel's right edge (two-column tables
/// keep both 66px columns so rows align).
fn proc_table(col_a: &str, col_b: &str, rows: &[(String, String, String)], pal: &Palette) -> Div {
    let single = col_b.is_empty();
    let col_a_w = if single { 72.0 } else { 66.0 };
    let mut table = div().flex().flex_col();
    let mut head = div()
        .id("proc-head")
        .flex()
        .items_center()
        .justify_between()
        .px(px(12.0))
        .pt(px(2.0))
        .pb(px(2.0))
        .text_size(px(11.0))
        .text_color(pal.dim)
        .child(div().flex_1().child("进程"))
        .child(
            div()
                .w(px(col_a_w))
                .text_align(TextAlign::Right)
                .child(col_a.to_string()),
        );
    if !single {
        head = head.child(div().w(px(66.0)).text_align(TextAlign::Right).child(col_b.to_string()));
    }
    table = table.child(head);
    for (i, (name, a, b)) in rows.iter().enumerate() {
        let mut row = div()
            .id(("proc", i))
            .flex()
            .items_center()
            .justify_between()
            .px(px(12.0))
            .h(px(19.0))
            .text_size(px(12.0))
            .text_color(pal.text)
            .child(div().flex_1().truncate().child(name.clone()))
            .child(
                div()
                    .w(px(col_a_w))
                    .text_align(TextAlign::Right)
                    .child(a.clone()),
            );
        if !single {
            row = row.child(div().w(px(66.0)).text_align(TextAlign::Right).child(b.clone()));
        }
        table = table.child(row);
    }
    table
}

// ---------- charts (canvas-drawn) ----------

/// Shared hover state for all charts in a panel: which chart, where, and the
/// canvas bounds it painted with last frame.
#[derive(Default)]
pub struct ChartHover {
    pub key: String,
    /// x within the chart, in pixels.
    pub x: f32,
    pub inside: bool,
    /// Chart key the pointer just entered — main.rs opens its history window
    /// on the next tick and clears this (immediate, no dwell).
    pub want_open: Option<String>,
    /// Last painted bounds of every chart in the panel (all charts repaint
    /// each frame, so a single field would end up holding whichever chart
    /// painted last).
    pub bounds: std::collections::HashMap<String, Bounds<Pixels>>,
}



pub type HoverCell = Rc<std::cell::RefCell<ChartHover>>;

/// A view whose charts share one hover state (the panel, the history window).
/// Chart mouse handlers are registered with `cx.listener`, so the state is
/// mutated through the owning entity and the repaint is a `cx.notify()`.
pub trait HoverHost {
    fn hover_cell(&self) -> &HoverCell;
}

struct Trace {
    series: Vec<f32>,
    y_max: f32,
    fill: Hsla,
    line: Option<Hsla>,
    /// Name in the hover readout; single-series charts usually omit it.
    label: Option<&'static str>,
    /// Basine position as a fraction of the height from the top (1.0 = bottom).
    baseline: f32,
    /// Direction the area grows from the baseline.
    up: bool,
}

impl Trace {
    fn area(series: Vec<f32>, y_max: f32, fill: Hsla) -> Self {
        Self { series, y_max, fill, line: None, label: None, baseline: 1.0, up: true }
    }
    fn line(mut self, line: Hsla) -> Self {
        self.line = Some(line);
        self
    }
    /// Name shown in the hover readout for this series.
    fn label(mut self, label: &'static str) -> Self {
        self.label = Some(label);
        self
    }
    fn baseline(mut self, baseline: f32, up: bool) -> Self {
        self.baseline = baseline;
        self.up = up;
        self
    }
}

/// Catmull-Rom smoothing: turn the polyline through `pts` into a dense
/// point list so charts read as flowing curves (Argus-style) instead of
/// jagged 2 s zigzags.
fn smooth(pts: &[Point<Pixels>]) -> Vec<Point<Pixels>> {
    const STEPS: usize = 6;
    if pts.len() < 3 || pts.len() * STEPS > 8192 {
        return pts.to_vec();
    }
    let mut out = Vec::with_capacity(pts.len() * STEPS);
    for i in 0..pts.len() - 1 {
        let p0 = pts[i.saturating_sub(1)];
        let p1 = pts[i];
        let p2 = pts[i + 1];
        let p3 = pts.get(i + 2).copied().unwrap_or(p2);
        for k in 0..STEPS {
            let t = k as f32 / STEPS as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let cm = |a: f32, b: f32, c: f32, d: f32| {
                0.5 * ((2.0 * b) + (-a + c) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2 + (-a + 3.0 * b - 3.0 * c + d) * t3)
            };
            out.push(point(
                px(cm(f32::from(p0.x), f32::from(p1.x), f32::from(p2.x), f32::from(p3.x))),
                px(cm(f32::from(p0.y), f32::from(p1.y), f32::from(p2.y), f32::from(p3.y))),
            ));
        }
    }
    if let Some(last) = pts.last() {
        out.push(*last);
    }
    out
}

/// Value formatting for the hover readout.
pub type FmtValue = Rc<dyn Fn(f32) -> String>;

/// Paint the traces as filled areas over a light grid. Hovering shows a
/// cursor line, dots on each curve, and a readout with the values at that
/// moment (relative age + one row per labeled series).
#[allow(clippy::too_many_arguments)]
fn chart<C: Render + HoverHost + 'static>(
    key: &'static str,
    traces: Vec<Trace>,
    height: f32,
    pal: &Palette,
    vertical_grid: bool,
    fmt: FmtValue,
    hover: &HoverCell,
    cx: &mut Context<C>,
    step: u64,
    smooth_curve: bool,
) -> Stateful<Div> {
    let (bg, grid, dim) = (pal.chart_bg, pal.grid, pal.dim);
    let colors: Vec<(Hsla, Option<Hsla>)> = traces.iter().map(|t| (t.fill, t.line)).collect();
    let corner = px(4.0);

    // Hovering a chart opens the big history window (iStat style); the
    // in-panel chart itself stays a fixed-size live sparkline.
    let disp_h = height;

    // Readout data, read before `traces` moves into the canvas closure.
    let readout: Option<(String, Vec<(Hsla, String, String)>, f32, bool)> = {
        let st = hover.borrow();
        let bounds = st.bounds.get(key).copied();
        if !st.inside || st.key != key || bounds.map(|b| b.size.width) <= Some(px(0.0)) {
            None
        } else {
            let wb = bounds.unwrap();
            let w = f32::from(wb.size.width);
            let n = traces.iter().map(|t| t.series.len()).max().unwrap_or(0);
            if n < 2 {
                None
            } else {
                let idx = ((st.x / w).clamp(0.0, 1.0) * (n - 1) as f32).round() as usize;
                let secs = (n - 1 - idx) as u64 * step;
                let age = age_label(secs);
                let rows: Vec<(Hsla, String, String)> = traces
                    .iter()
                    .filter_map(|t| {
                        let label = t.label?;
                        let v = t.series.get(idx).copied().unwrap_or(f32::NAN);
                        let c = t.line.unwrap_or(t.fill);
                        let text = if v.is_finite() { fmt(v) } else { "—".to_string() };
                        Some((c, label.to_string(), text))
                    })
                    .collect();
                (!rows.is_empty()).then(|| (age, rows, st.x, st.x > w * 0.55))
            }
        }
    };

    // Canvas paint pass: remember bounds for the mouse handlers, and build
    // the smooth area/stroke paths plus the hover cursor line and dots.
    let hover_for_layout = hover.clone();
    let hover_for_paint = hover.clone();

    let canvas_el = canvas(
        move |bounds, _window, _cx| {
            {
                let mut st = hover_for_layout.borrow_mut();
                if st.bounds.get(key) != Some(&bounds) {
                    st.bounds.insert(key.to_string(), bounds);
                }
            }
            let w = bounds.size.width;
            let h = bounds.size.height;
            let mut built = Vec::with_capacity(traces.len());
            for t in &traces {
                let n = t.series.len();
                if n < 2 || w <= px(0.0) || h <= px(0.0) {
                    built.push((None, None, None, Vec::new(), t.line.unwrap_or(t.fill)));
                    continue;
                }
                let amp = if t.up { t.baseline } else { 1.0 - t.baseline };
                let x = |i: usize| bounds.origin.x + w * (i as f32 / (n - 1) as f32);
                let (y_max, baseline, top_y, bot_y) =
                    (t.y_max, t.baseline, bounds.origin.y, bounds.origin.y + h);
                let y = move |v: f32| {
                    let r = (v / y_max).clamp(0.0, 1.0);
                    let dy = h * amp * r;
                    let base = top_y + h * baseline;
                    let yy = if baseline >= 0.9999 { base - dy } else { base + dy };
                    yy.clamp(top_y, bot_y)
                };
                let base = bounds.origin.y + h * t.baseline;
                // Non-finite values are holes (a history slot where the app
                // wasn't running): each run of finite points is drawn on its
                // own, so nothing is connected across a gap. A lone sample is
                // a hairline bar from the baseline, like iStat's old graphs.
                let mut runs: Vec<(usize, usize)> = Vec::new();
                let mut start: Option<usize> = None;
                for i in 0..n {
                    match (t.series[i].is_finite(), start) {
                        (true, None) => start = Some(i),
                        (false, Some(s0)) => {
                            runs.push((s0, i));
                            start = None;
                        }
                        _ => {}
                    }
                }
                if let Some(s0) = start {
                    runs.push((s0, n));
                }
                let mut pb_fill = PathBuilder::fill();
                let mut pb_stroke = PathBuilder::stroke(px(2.0));
                let (mut has_fill, mut has_stroke) = (false, false);
                for (a, b) in runs {
                    let pts: Vec<Point<Pixels>> =
                        (a..b).map(|i| point(x(i), y(t.series[i]))).collect();
                    if pts.len() == 1 {
                        let q = pts[0];
                        let half = px(1.0);
                        pb_fill.move_to(point(q.x - half, q.y));
                        pb_fill.line_to(point(q.x + half, q.y));
                        pb_fill.line_to(point(q.x + half, base));
                        pb_fill.line_to(point(q.x - half, base));
                        pb_fill.close();
                        has_fill = true;
                        if t.line.is_some() {
                            pb_stroke.move_to(q);
                            pb_stroke.line_to(point(q.x, base));
                            has_stroke = true;
                        }
                        continue;
                    }
                    let curve = if smooth_curve { smooth(&pts) } else { pts };
                    pb_fill.move_to(point(curve[0].x, base));
                    for p in &curve {
                        pb_fill.line_to(*p);
                    }
                    pb_fill.line_to(point(curve[curve.len() - 1].x, base));
                    pb_fill.close();
                    has_fill = true;
                    if t.line.is_some() {
                        for (i, p) in curve.iter().enumerate() {
                            if i == 0 { pb_stroke.move_to(*p) } else { pb_stroke.line_to(*p) }
                        }
                        has_stroke = true;
                    }
                }
                let area = has_fill.then(|| pb_fill.build().ok()).flatten();
                let stroke = has_stroke.then(|| pb_stroke.build().ok()).flatten();
                built.push((area, stroke, Some(Box::new(y)), t.series.clone(), t.line.unwrap_or(t.fill)));
            }
            built
        },
        move |bounds, built, window, _cx| {
            let w = bounds.size.width;
            let h = bounds.size.height;
            window.paint_quad(fill(bounds, bg).corner_radii(corner));
            for i in 1..4 {
                let y = bounds.origin.y + h * (i as f32 / 4.0);
                window.paint_quad(fill(Bounds::new(point(bounds.origin.x, y), size(w, px(1.0))), grid));
            }
            if vertical_grid {
                // 8 columns is iStat's density for the big graph; the panel's
                // small net chart keeps the finer 16.
                let cols = if key == "big" { 8 } else { 16 };
                for i in 1..cols {
                    let x = bounds.origin.x + w * (i as f32 / cols as f32);
                    window.paint_quad(fill(Bounds::new(point(x, bounds.origin.y), size(px(1.0), h)), grid));
                }
            }
            // Hover cursor: a vertical hairline, then (after all curves, so
            // the dots stay on top) a dot per curve under the hairline.
            let st = hover_for_paint.borrow();
            let mut cursor_idx: Option<usize> = None;
            if st.inside && st.key == key {
                let hx = px(st.x).clamp(px(0.0), w);
                window.paint_quad(fill(
                    Bounds::new(point(bounds.origin.x + hx, bounds.origin.y), size(px(1.0), h)),
                    dim.opacity(0.55),
                ));
                let n = built.iter().filter_map(|b| b.3.first().map(|_| ())).count();
                let max_len = built.iter().filter_map(|b| b.3.get(0).map(|_| b.3.len())).max().unwrap_or(0);
                let _ = n;
                if max_len > 1 {
                    let idx = ((px(st.x) / w.max(px(1.0))).clamp(0.0, 1.0) * (max_len - 1) as f32).round() as usize;
                    cursor_idx = Some(idx);
                }
            }
            let mut dots: Vec<(Pixels, Hsla)> = Vec::new();
            for (i, (area, stroke, yf, series, dot_color)) in built.into_iter().enumerate() {
                let (fill_color, line_color) = colors[i];
                if let Some(a) = area {
                    window.paint_path(a, fill_color);
                }
                if let (Some(s), Some(c)) = (stroke, line_color) {
                    window.paint_path(s, c);
                }
                if let (Some(idx), Some(yf)) = (cursor_idx, yf.as_deref()) {
                    if let Some(&v) = series.get(idx) {
                        if v.is_finite() {
                            dots.push((yf(v), dot_color));
                        }
                    }
                }
            }
            for (y, color) in dots {
                let halo = Bounds::new(
                    point(bounds.origin.x + px(f32::from(st.x)) - px(4.0), y - px(4.0)),
                    size(px(8.0), px(8.0)),
                );
                let dot = Bounds::new(
                    point(bounds.origin.x + px(f32::from(st.x)) - px(2.5), y - px(2.5)),
                    size(px(5.0), px(5.0)),
                );
                window.paint_quad(fill(halo, bg).corner_radii(px(4.0)));
                window.paint_quad(fill(dot, color).corner_radii(px(2.5)));
            }
        },
    ).size_full();

    // Readout markup, from the pre-move snapshot above.
    let (hover_x, flip) = readout.as_ref().map(|(_, _, x, flip)| (*x, *flip)).unwrap_or((0.0, false));
    let tip = readout.map(|(age, rows, _, _)| {
        let mut tip = div()
            .absolute()
            .top(px(6.0))
            .min_w(px(132.0))
            .px(px(9.0))
            .py(px(5.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(pal.divider)
            .bg(pal.tip)
            .text_size(px(11.0))
            .text_color(pal.text);
        tip = if flip {
            tip.right(px(6.0))
        } else {
            tip.left(px(hover_x) + px(10.0))
        };
        tip = tip
            .child(
                div()
                    .text_color(pal.dim)
                    .pb(px(2.0))
                    .text_size(px(10.5))
                    .child(age),
            )
            .children(rows.into_iter().map(|(c, label, value)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div().flex().items_center().gap(px(5.0))
                            .child(div().size(px(7.0)).rounded(px(2.0)).bg(c))
                            .child(label),
                    )
                    .child(value)
            }));
        tip
    });

    let wrapper = div()
        .id(SharedString::from(key))
        .relative()
        .w_full()
        .h(px(disp_h))
        .on_mouse_move(cx.listener(move |this: &mut C, ev: &MouseMoveEvent, _window, cx| {
            let hover = this.hover_cell();
            let mut st = hover.borrow_mut();
            if st.key != key {
                st.key = key.to_string();
                st.x = 0.0;
                st.inside = false;
            }
            let inside = st.bounds.get(key).is_some_and(|b| b.contains(&ev.position));
            if inside {
                st.x = f32::from(ev.position.x - st.bounds.get(key).unwrap().origin.x);
            }
            let changed = st.inside != inside || inside;
            if inside && !st.inside {
                st.want_open = Some(key.to_string());
            }
            st.inside = inside;
            drop(st);
            if changed {
                cx.notify();
            }
        }))
        .on_mouse_exit(cx.listener(move |this: &mut C, _ev: &MouseExitEvent, _window, cx| {
            let hover = this.hover_cell();
            let mut st = hover.borrow_mut();
            if st.key == key && st.inside {
                st.inside = false;
                drop(st);
                cx.notify();
            }
        }))
        .child(canvas_el)
        .children(tip);

    wrapper
}

/// How long ago a point at `secs` back is, in Chinese.
fn age_label(secs: u64) -> String {
    if secs < 60 {
        format!("{secs} 秒前")
    } else if secs < 3600 {
        format!("{} 分钟前", secs / 60)
    } else if secs < 86400 {
        format!("{} 小时 {:02} 分前", secs / 3600, (secs % 3600) / 60)
    } else {
        format!("{} 天前", secs / 86400)
    }
}

fn series_vec(s: &Series) -> Vec<f32> {
    s.iter().collect()
}

// ---------- the panel ----------

/// Which metric a history window shows.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ChartKind {
    Cpu,
    LoadAvg,
    Mem,
    Disk,
    Net,
    Battery,
    Power,
    CpuTemp,
    GpuTemp,
    Fan,
}

impl ChartKind {
    pub fn key(self) -> &'static str {
        match self {
            ChartKind::Cpu => "cpu",
            ChartKind::LoadAvg => "loadavg",
            ChartKind::Mem => "mem",
            ChartKind::Disk => "disk",
            ChartKind::Net => "net",
            ChartKind::Battery => "battery",
            ChartKind::Power => "power",
            ChartKind::CpuTemp => "cpu-temp",
            ChartKind::GpuTemp => "gpu-temp",
            ChartKind::Fan => "fan",
        }
    }

    pub fn from_key(k: &str) -> Option<Self> {
        Some(match k {
            "cpu" => ChartKind::Cpu,
            "loadavg" => ChartKind::LoadAvg,
            "mem" => ChartKind::Mem,
            "disk" => ChartKind::Disk,
            "net" => ChartKind::Net,
            "battery" => ChartKind::Battery,
            "power" => ChartKind::Power,
            "cpu-temp" => ChartKind::CpuTemp,
            "gpu-temp" => ChartKind::GpuTemp,
            "fan" => ChartKind::Fan,
            _ => return None,
        })
    }

    pub fn title(self) -> &'static str {
        match self {
            ChartKind::Cpu => "CPU",
            ChartKind::LoadAvg => "系统负载",
            ChartKind::Mem => "内存",
            ChartKind::Disk => "磁盘活动",
            ChartKind::Net => "网络",
            ChartKind::Battery => "电量",
            ChartKind::Power => "功耗",
            ChartKind::CpuTemp => "CPU 温度",
            ChartKind::GpuTemp => "GPU 温度",
            ChartKind::Fan => "风扇",
        }
    }

    /// Traces + y-axis formatter for the big window, from the aggregate rows.
    fn traces(self, hist: &History, range: TimeRange, pal: &Palette) -> (Vec<Trace>, FmtValue, Option<(usize, usize)>) {
        let r = |c: usize| hist.range_series(range, c);
        match self {
            ChartKind::Cpu => (
                vec![
                    Trace::area(r(0), 100.0, pal.red.opacity(0.35)).line(pal.red).label("系统"),
                    Trace::area(r(1), 100.0, pal.blue.opacity(0.85)).label("用户"),
                ],
                Rc::new(|v| format!("{v:.0}%")),
                None,
            ),
            ChartKind::LoadAvg => {
                let mx = hist.range_max(range, 10, 0.0).max(1.0);
                (
                    vec![Trace::area(r(10), mx, pal.blue.opacity(0.8)).line(pal.blue).label("1 分钟")],
                    Rc::new(|v| format!("{v:.2}")),
                    None,
                )
            }
            ChartKind::Mem => (
                vec![Trace::area(r(4), 100.0, pal.green.opacity(0.8)).line(pal.green).label("使用率")],
                Rc::new(|v| format!("{v:.0}%")),
                None,
            ),
            ChartKind::Disk => {
                let mx = hist.range_max(range, 7, 0.0).max(hist.range_max(range, 8, 0.0)).max(1024.0);
                (
                    vec![
                        Trace::area(r(8), mx, pal.red.opacity(0.35)).line(pal.red).label("写"),
                        Trace::area(r(7), mx, pal.blue.opacity(0.85)).label("读"),
                    ],
                    Rc::new(|v| fmt_rate(f64::from(v))),
                    Some((7, 8)),
                )
            }
            ChartKind::Net => {
                let mx = hist.range_max(range, 5, 0.0).max(hist.range_max(range, 6, 0.0)).max(1024.0);
                (
                    vec![
                        Trace::area(r(6), mx, pal.red.opacity(0.85)).line(pal.red).baseline(0.5, true).label("发送"),
                        Trace::area(r(5), mx, pal.blue.opacity(0.85)).line(pal.blue).baseline(0.5, false).label("接收"),
                    ],
                    Rc::new(|v| fmt_bytes(f64::from(v))),
                    Some((5, 6)),
                )
            }
            ChartKind::Battery => (
                vec![Trace::area(r(9), 100.0, pal.green.opacity(0.15)).line(pal.green).label("电量")],
                Rc::new(|v| format!("{v:.0}%")),
                None,
            ),
            ChartKind::Power => {
                let mx = nice_max(f64::from(hist.range_max(range, 13, 0.0)), 60.0);
                (
                    vec![Trace::area(r(13), mx as f32, rgb(0xff9500).opacity(0.3)).line(rgb(0xff9500)).label("功率")],
                    Rc::new(|v| format!("{v:.1} W")),
                    None,
                )
            }
            ChartKind::CpuTemp => (
                vec![Trace::area(r(11), 100.0, rgb(0xff9500).opacity(0.25)).line(rgb(0xff9500)).label("温度")],
                Rc::new(|v| format!("{v:.0}°C")),
                None,
            ),
            ChartKind::GpuTemp => (
                vec![Trace::area(r(12), 100.0, pal.purple.opacity(0.25)).line(pal.purple).label("温度")],
                Rc::new(|v| format!("{v:.0}°C")),
                None,
            ),
            ChartKind::Fan => (
                vec![Trace::area(r(14), 6500.0, pal.blue.opacity(0.25)).line(pal.blue).label("转速")],
                Rc::new(|v| format!("{v:.0} rpm")),
                None,
            ),
        }
    }
}

/// The iStat-style history window: a big chart with range buttons, y-axis
/// labels and a time axis, opened by dwelling on a panel chart.
pub struct HistoryWindow {
    pub kind: ChartKind,
    history: Arc<Mutex<History>>,
    range: TimeRange,
    hover: HoverCell,
}

/// Chrome above the plot in the history window: padding + header + gap.
/// Keep in sync with `HistoryWindow::render`.
pub const HISTORY_PLOT_TOP: f32 = 10.0 + 23.0 + 6.0;

impl HistoryWindow {
    pub fn new(kind: ChartKind, history: Arc<Mutex<History>>) -> Self {
        // MACMON_RANGE=24h|7d|30d: open on another tab (self-check/screenshots).
        let range = match std::env::var("MACMON_RANGE").ok().as_deref() {
            Some("24h") => TimeRange::H24,
            Some("7d") => TimeRange::D7,
            Some("30d") => TimeRange::D30,
            _ => TimeRange::H1,
        };
        Self {
            kind,
            history,
            range,
            hover: Rc::new(std::cell::RefCell::new(ChartHover { key: "big".into(), ..Default::default() })),
        }
    }
}

impl HoverHost for HistoryWindow {
    fn hover_cell(&self) -> &HoverCell {
        &self.hover
    }
}

impl Render for HistoryWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
        let pal = Palette::for_appearance(dark);
        let hist = self.history.lock().unwrap();
        let (traces, fmt, _cols) = self.kind.traces(&hist, self.range, &pal);
        let n = traces.iter().map(|t| t.series.len()).max().unwrap_or(0);
        let step = self.range.step_secs();
        let y_max = traces.iter().map(|t| t.y_max).fold(0.0f32, f32::max);
        drop(hist);

        // Y axis: 0 / 25 / 50 / 75 / 100 % of y_max.
        let y_labels: Vec<String> = (0..=4)
            .map(|i| fmt(y_max * (4 - i) as f32 / 4.0))
            .collect();
        // X axis: 6 labels, oldest → now.
        let x_labels: Vec<String> = (0..6)
            .map(|i| {
                let back = (n.saturating_sub(1) as u64) * step * (5 - i) as u64 / 5;
                if i == 5 { "现在".to_string() } else { age_label(back) }
            })
            .collect();

        let tab = |label: &'static str, r: TimeRange, selected: bool, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(format!("hist-range-{r:?}")))
                .px(px(8.0))
                .py(px(2.5))
                .rounded(px(4.0))
                .text_size(px(10.5))
                .cursor_pointer()
                .text_color(if selected { pal.icon_on } else { pal.dim })
                .bg(if selected { pal.tab_active } else { pal.tab_hover })
                .on_click(cx.listener(move |this, _, _window, cx| {
                    this.range = r;
                    cx.notify();
                }))
                .child(label.to_string())
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(pal.surface)
            .text_size(px(12.0))
            .text_color(pal.text)
            .p(px(10.0))
            .gap(px(6.0))
            // Header: title + range buttons.
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_size(px(12.0)).font_weight(FontWeight::SEMIBOLD).child(self.kind.title().to_string()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .children(TimeRange::TABS.into_iter().map(|r| {
                                tab(r.label(), r, self.range == r, cx)
                            })),
                    ),
            )
            // Y axis + chart.
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .justify_between()
                            .w(px(50.0))
                            .text_size(px(9.0))
                            .text_color(pal.dim)
                            .text_align(TextAlign::Right)
                            .children(y_labels.into_iter().map(|l| div().child(l))),
                    )
                    .child(div().flex_1().h_full().child(chart("big", traces, 230.0, &pal, true, fmt, &self.hover, cx, step, false))),
            )
            // X axis.
            .child(
                div()
                    .flex()
                    .justify_between()
                    .ml(px(58.0))
                    .text_size(px(9.0))
                    .text_color(pal.dim)
                    .children(x_labels.into_iter().map(|l| div().child(l))),
            )

    }
}

// ---------- the dropdown panel ----------

pub struct Panel {
    pub kind: PanelKind,
    history: Arc<Mutex<History>>,
    expanded: HashSet<SensorGroup>,
    /// Shared chart hover state (cursor line + readout + dwell timer).
    hover: HoverCell,
}

impl HoverHost for Panel {
    fn hover_cell(&self) -> &HoverCell {
        &self.hover
    }
}

impl Panel {
    pub fn new(kind: PanelKind, history: Arc<Mutex<History>>) -> Self {
        Self {
            kind,
            history,
            expanded: HashSet::new(),
            hover: Rc::new(std::cell::RefCell::new(ChartHover::default())),
        }
    }

    /// Take the pending "pointer entered chart X" request, with the small
    /// chart's window-local top y and height (the history window aligns its
    /// plot area to it). None if nothing is pending.
    pub fn take_open_request(&self) -> Option<(ChartKind, f32, f32)> {
        let mut st = self.hover.borrow_mut();
        let key = st.want_open.take()?;
        let kind = ChartKind::from_key(&key)?;
        let b = st.bounds.get(&key)?;
        Some((kind, f32::from(b.origin.y), f32::from(b.size.height)))
    }

    /// True while the pointer is still over some chart in this panel.
    pub fn pointer_on_chart(&self) -> bool {
        self.hover.borrow().inside
    }

    /// Debug (MACMON_HOVER_TEST): pretend the pointer entered chart `key` at
    /// window-local x, exactly as the chart's mouse-move handler would.
    pub fn debug_hover(&self, key: &str, x: f32) {
        let mut st = self.hover.borrow_mut();
        st.key = key.to_string();
        st.x = x;
        st.inside = true;
        st.want_open = Some(key.to_string());
    }

    /// The charts' rects in window coordinates (x, y, w, h; origin top-left)
    /// — what was last painted.
    pub fn chart_rects(&self) -> Vec<(f32, f32, f32, f32)> {
        self.hover
            .borrow()
            .bounds
            .values()
            .map(|b| (f32::from(b.origin.x), f32::from(b.origin.y), f32::from(b.size.width), f32::from(b.size.height)))
            .collect()
    }

    /// The pointer is off every chart (the global position says so, even if
    /// no mouse-exit event reached the chart): drop the hover state.
    pub fn pointer_left_charts(&self) {
        let mut st = self.hover.borrow_mut();
        st.inside = false;
        st.want_open = None;
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
        let pal = Palette::for_appearance(dark);
        let hist = self.history.lock().unwrap();

        let mut body = div().flex().flex_col().pb(px(6.0));
        if let Some(s) = &hist.last {
            body = match self.kind {
                PanelKind::Cpu => self.render_cpu(cx, s, &hist, &pal, body),
                PanelKind::Memory => self.render_memory(cx, s, &hist, &pal, body),
                PanelKind::Disk => self.render_disk(cx, s, &hist, &pal, body),
                PanelKind::Network => self.render_network(cx, s, &hist, &pal, body),
                PanelKind::Sensors => self.render_sensors(s, &hist, cx, &pal, body),
                PanelKind::Battery => self.render_battery(cx, s, &hist, &pal, body),
            };
        } else {
            body = body.child(
                div().py(px(40.0)).text_align(TextAlign::Center).text_color(pal.dim).child("采样中…"),
            );
        }
        drop(hist);

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(pal.surface)
            .text_size(px(12.0))
            .text_color(pal.text)
            .child(
                div()
                    .id(SharedString::from(format!("body-{:?}", self.kind)))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(self.render_tabs(cx, &pal))
    }
}

impl Panel {
    fn render_tabs(&self, cx: &mut Context<Self>, pal: &Palette) -> Div {
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(14.0))
            .h(px(36.0))
            .flex_shrink_0()
            .border_t_1()
            .border_color(pal.divider)
            .children(TABS.iter().enumerate().map(|(i, kind)| {
                let selected = *kind == self.kind;
                let icon_color = if selected { pal.icon_on } else { pal.dim };
                div()
                    .id(("tab", i))
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(pal.tab_active))
                    .when(!selected, |d| d.hover(|s| s.bg(pal.tab_hover)))
                    .on_click(cx.listener(move |this, _, _window, cx| {
                        if this.kind != *kind {
                            this.kind = *kind;
                            cx.notify();
                        }
                    }))
                    .child(Icon::default().data(icon_svg(*kind).as_bytes()).size(px(14.0)).text_color(icon_color))
            }))
    }

    // ----- CPU -----

    fn render_cpu(&self, cx: &mut Context<Self>, s: &Sample, hist: &History, pal: &Palette, root: Div) -> Div {
        let total = (s.cpu.user + s.cpu.system) * 100.0;
        let user = hist.cpu_user.last().unwrap_or(0.0);
        let system = hist.cpu_system.last().unwrap_or(0.0);
        let idle = s.cpu.idle * 100.0;
        let mut root = root
            .child(title("CPU", pal))
            .child(div().px(px(12.0)).child(chart(
                "cpu",
                vec![
                    Trace::area(series_vec(&hist.cpu), 100.0, pal.red.opacity(0.35)).line(pal.red).label("系统"),
                    Trace::area(series_vec(&hist.cpu_user), 100.0, pal.blue.opacity(0.85)).label("用户"),
                ],
                110.0,
                pal,
                false,
                Rc::new(|v| format!("{v:.0}%")),
                &self.hover,
                cx,
                2,
                true,
            )));

        let mut cores = div().flex().gap(px(3.0));
        for (i, load) in s.cpu_cores.iter().enumerate() {
            cores = cores.child(
                div()
                    .id(("core", i))
                    .flex_1()
                    .h(px(28.0))
                    .rounded(px(2.0))
                    .bg(pal.track)
                    .overflow_hidden()
                    .flex()
                    .items_end()
                    .child(div().w_full().h(relative((*load).clamp(0.0, 1.0))).bg(pal.blue)),
            );
        }
        let temp = s.cpu_temp().map(|t| format!("{t:.0}°")).unwrap_or_else(|| "—".into());
        root = root
            .child(div()
                .id("cpu-legend")
                .flex()
                .items_center()
                .justify_between()
                .px(px(12.0))
                .py(px(5.0))
                .child(legend(pal.blue, "用户", &format!("{user:.0}%"), pal))
                .child(legend(pal.red, "系统", &format!("{system:.0}%"), pal))
                .child(legend(pal.track, "空闲", &format!("{idle:.0}%"), pal)))
            .child(
                div()
                    .id("cpu-temp")
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .pt(px(2.0))
                    .pb(px(2.0))
                    .text_size(px(12.0))
                    .child(div().child("总计"))
                    .child(div().text_color(pal.dim).child(format!("{total:.0}%  ·  CPU 温度 {temp}"))),
            )
            .child(div().px(px(12.0)).child(cores))
            .child(divider(pal))
            .child(title("进程", pal))
            .child(proc_table(
                "CPU",
                "",
                &top_procs(&s.procs, |p| p.cpu, 7, |p| (format!("{:.1}%", p.cpu), String::new())),
                pal,
            ))
            .child(divider(pal))
            .child(title(&chip_name().to_uppercase(), pal))
            .child(meter("内存", s.mem.used_ratio(), &fmt_size_2(s.mem.used as f64), pal.blue, pal).id("chip-mem"))
            .child(meter("GPU", s.gpu.utilization / 100.0, &format!("{:.0}%", s.gpu.utilization), pal.blue, pal).id("chip-gpu"))
            .child(divider(pal))
            .child(title("系统负载", pal))
            .child(div().px(px(12.0)).child(chart(
                "loadavg",
                vec![Trace::area(series_vec(&hist.loadavg1), nice_max(hist.loadavg1.max() as f64, 4.0) as f32, pal.blue.opacity(0.8)).line(pal.blue).label("1 分钟")],
                60.0,
                pal,
                false,
                Rc::new(|v| format!("{v:.2}")),
                &self.hover,
                cx,
                2,
                true,
            )))
            .child(row("1 分钟", &format!("{:.2}", s.loadavg[0]), pal).id("la1"))
            .child(row("5 分钟", &format!("{:.2}", s.loadavg[1]), pal).id("la5"))
            .child(row("15 分钟", &format!("{:.2}", s.loadavg[2]), pal).id("la15"))
            .child(divider(pal))
            .child(title("运行时间", pal))
            .child(div().id("uptime").px(px(12.0)).py(px(2.0)).text_size(px(12.0)).child(fmt_uptime(s.uptime_secs)));
        root
    }

    // ----- Memory -----

    fn render_memory(&self, cx: &mut Context<Self>, s: &Sample, hist: &History, pal: &Palette, root: Div) -> Div {
        let total = s.mem.total as f64;
        root
            .child(title("内存", pal))
            .child(divider(pal))
            .child(title("压力", pal))
            .child(meter_block("压力", s.mem.pressure, pal).id("pressure"))
            .child(row("应用内存", &fmt_size_2(s.mem.app as f64), pal).id("m-app"))
            .child(row("联动", &fmt_size_2(s.mem.wired as f64), pal).id("m-wired"))
            .child(row("已压缩", &fmt_size_2(s.mem.compressed as f64), pal).id("m-comp"))
            .child(row("缓存", &fmt_size_2(s.mem.cache as f64), pal).id("m-cache"))
            .child(divider(pal))
            .child(title("内存", pal))
            .child(
                div()
                    .id("mem-stack")
                    .flex()
                    .mx(px(12.0))
                    .h(px(9.0))
                    .rounded(px(4.5))
                    .overflow_hidden()
                    .bg(pal.track)
                    .child(seg(s.mem.wired as f64 / total, pal.red))
                    .child(seg(s.mem.active as f64 / total, pal.blue))
                    .child(seg(s.mem.compressed as f64 / total, pal.purple))
                    .child(seg(s.mem.free as f64 / total, pal.track)),
            )
            .child(legend_row(pal.red, "联动", &fmt_size_2(s.mem.wired as f64), pal).id("l-wired"))
            .child(legend_row(pal.blue, "活跃", &fmt_size_2(s.mem.active as f64), pal).id("l-active"))
            .child(legend_row(pal.purple, "已压缩", &fmt_size_2(s.mem.compressed as f64), pal).id("l-comp"))
            .child(legend_row(pal.track, "可用", &fmt_size_2(s.mem.free as f64), pal).id("l-free"))
            .child(divider(pal))
            .child(title("进程", pal))
            .child(proc_table(
                "内存",
                "",
                &top_procs(&s.procs, |p| p.mem_bytes as f32, 7, |p| (fmt_size(p.mem_bytes as f64), String::new())),
                pal,
            ))
            .child(divider(pal))
            .child(title("交换内存", pal))
            .child(
                div()
                    .id("swap")
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .px(px(12.0))
                    .py(px(3.0))
                    .child(bar((s.mem.swap_used as f64 / (7.0 * 1024.0 * 1024.0 * 1024.0)) as f32, 300.0, 8.0, pal.blue, pal.track).w_full())
                    .child(div().text_size(px(12.0)).child(format!("{} / 共 7.00 GB", fmt_size_2(s.mem.swap_used as f64)))),
            )
            .child(divider(pal))
            .child(title("页面", pal))
            .child(row("页面调入", &fmt_rate(s.pages.ins * 1024.0), pal).id("p-in"))
            .child(row("页面调出", &fmt_rate(s.pages.outs * 1024.0), pal).id("p-out"))
            .child(divider(pal))
            .child(title("使用历史", pal))
            .child(div().px(px(12.0)).child(chart(
                "mem",
                vec![Trace::area(series_vec(&hist.mem), 100.0, pal.green.opacity(0.8)).line(pal.green).label("使用率")],
                64.0,
                pal,
                false,
                Rc::new(|v| format!("{v:.0}%")),
                &self.hover,
                cx,
                2,
                true,
            )))
    }

    // ----- Disk -----

    fn render_disk(&self, cx: &mut Context<Self>, s: &Sample, hist: &History, pal: &Palette, root: Div) -> Div {
        let mut root = root.child(title("磁盘", pal));
        if let Some((used, total)) = root_volume() {
            root = root
                .child(
                    div()
                        .id("vol-head")
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(12.0))
                        .pt(px(6.0))
                        .text_size(px(12.0))
                        .child(div().child("Macintosh HD"))
                        .child(div().text_color(pal.dim).child(format!("可用 {}", fmt_size(total - used)))),
                )
                .child(
                    div()
                        .id("vol-bar")
                        .flex()
                        .mx(px(12.0))
                        .my(px(6.0))
                        .h(px(9.0))
                        .rounded(px(4.5))
                        .overflow_hidden()
                        .bg(pal.track)
                        .child(seg(used / total, pal.blue)),
                )
                .child(
                    div()
                        .id("vol-used")
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(12.0))
                        .pb(px(4.0))
                        .text_size(px(11.0))
                        .text_color(pal.dim)
                        .child(div().child(format!("已用 {}", fmt_size(used))))
                        .child(div().child(format!("共 {}", fmt_size(total)))),
                );
        }
        let peak = nice_max(hist.disk_read.max().max(hist.disk_write.max()) as f64, 64.0 * 1024.0) as f32;
        root = root
            .child(divider(pal))
            .child(title("活动", pal))
            .child(div().px(px(12.0)).child(chart(
                "disk",
                vec![
                    Trace::area(series_vec(&hist.disk_write), peak, pal.red.opacity(0.35)).line(pal.red).label("写"),
                    Trace::area(series_vec(&hist.disk_read), peak, pal.blue.opacity(0.8)).label("读"),
                ],
                80.0,
                pal,
                false,
                Rc::new(|v| fmt_rate(f64::from(v))),
                &self.hover,
                cx,
                2,
                true,
            )))
            .child(
                div()
                    .id("rw-legend")
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(14.0))
                    .px(px(12.0))
                    .py(px(4.0))
                    .child(legend(pal.blue, "读", &fmt_rate(s.disk.read), pal))
                    .child(legend(pal.red, "写", &fmt_rate(s.disk.write), pal)),
            )
            .child(divider(pal))
            .child(title("进程", pal))
            .child(proc_table(
                "读",
                "写",
                &top_procs(&s.procs, |p| (p.disk_read + p.disk_write) as f32, 8, |p| {
                    (fmt_rate(p.disk_read as f64), fmt_rate(p.disk_write as f64))
                }),
                pal,
            ))
            .child(divider(pal))
            .child(title("卷", pal));
        for (i, v) in crate::sensors::disk::volumes().iter().take(5).enumerate() {
            let used = (v.capacity - v.free) as f64;
            root = root.child(
                div()
                    .id(("vol", i))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .px(px(12.0))
                    .py(px(3.0))
                    .text_size(px(12.0))
                    .child(div().flex().justify_between()
                        .child(div().child(crate::sensors::disk::display_name(v)))
                        .child(div().text_color(pal.dim).child(format!("可用 {}", fmt_size(v.free as f64)))))
                    .child(bar((used / v.capacity.max(1) as f64) as f32, 300.0, 6.0, pal.blue, pal.track).w_full()),
            );
        }
        root
    }

    // ----- Network -----

    fn render_network(&self, cx: &mut Context<Self>, s: &Sample, hist: &History, pal: &Palette, root: Div) -> Div {
        let mut root = root.child(title("网络", pal));
        root = root.child(match public_ip() {
            Some(p) => {
                let flag = crate::sensors::network::flag_emoji(&p.cc);
                let value = if flag.is_empty() { p.ip.clone() } else { format!("{} {}", p.ip, flag) };
                div()
                    .id("pub-ip")
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .h(px(22.0))
                    .text_size(px(12.0))
                    .child(div().text_color(pal.dim).child("公网 IP"))
                    .child(div().child(value))
            }
            None => row("公网 IP", "获取中…", pal).id("pub-ip"),
        });
        let active = s
            .ifaces
            .iter()
            .find(|i| i.up && i.ipv4.iter().any(|a| !a.starts_with("169.254.")))
            .or_else(|| s.ifaces.iter().find(|i| i.up && !i.ipv4.is_empty()));
        if let Some(a) = active {
            let mut block = div().flex().flex_col().id("iface-active");
            block = block.child(sub_label("接口", pal));
            block = block.child(
                div()
                    .id("iface-name")
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .h(px(21.0))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(div().child(a.label.clone()))
                    .child(div().text_color(pal.dim).child("已连接")),
            );
            for (i, ip) in a.ipv4.iter().take(2).enumerate() {
                block = block.child(row_ip(ip, pal).id(("ip4", i)));
            }
            for (i, ip) in a.ipv6.iter().filter(|x| !x.starts_with("fe80:")).take(2).enumerate() {
                block = block.child(row_ip(ip, pal).id(("ip6", i)));
            }
            root = root.child(block);
        }

        let peak = nice_max(hist.net_rx.max().max(hist.net_tx.max()) as f64, 64.0 * 1024.0) as f32;
        root = root
            .child(div().px(px(12.0)).pt(px(6.0)).child(chart(
                "net",
                vec![
                    Trace::area(series_vec(&hist.net_tx), peak, pal.red.opacity(0.85)).line(pal.red).baseline(0.5, true).label("发送"),
                    Trace::area(series_vec(&hist.net_rx), peak, pal.blue.opacity(0.85)).line(pal.blue).baseline(0.5, false).label("接收"),
                ],
                104.0,
                pal,
                true,
                Rc::new(|v| fmt_bytes(f64::from(v))),
                &self.hover,
                cx,
                2,
                true,
            )))
            .child(
                div()
                    .id("net-peak")
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(4.0))
                    .child(legend(pal.red, "峰值 ↑", &fmt_bytes_short(hist.net_tx.max() as f64), pal))
                    .child(legend(pal.blue, "峰值 ↓", &fmt_bytes_short(hist.net_rx.max() as f64), pal)),
            )
            .child(
                div()
                    .id("net-now")
                    .flex()
                    .items_center()
                    .justify_around()
                    .px(px(12.0))
                    .py(px(2.0))
                    .text_size(px(13.0))
                    .child(div().flex().gap(px(6.0)).items_center().child(div().text_color(pal.dim).child("↑")).child(div().child(fmt_bytes(s.net.tx))))
                    .child(div().flex().gap(px(6.0)).items_center().child(div().text_color(pal.dim).child("↓")).child(div().child(fmt_bytes(s.net.rx)))),
            )
            .child(divider(pal));

        let others: Vec<_> = s
            .ifaces
            .iter()
            .filter(|i| !i.name.starts_with("lo") && !i.name.starts_with("utun"))
            .collect();
        if !others.is_empty() {
            root = root.child(sub_label("接口列表", pal));
            for (i, ifc) in others.iter().take(8).enumerate() {
                let busy = ifc.up && (ifc.rx_rate + ifc.tx_rate) > 0.5;
                let rate = if busy {
                    format!("↑{} ↓{}", fmt_bytes_short(ifc.tx_rate), fmt_bytes_short(ifc.rx_rate))
                } else if ifc.up {
                    "空闲".to_string()
                } else {
                    "—".to_string()
                };
                root = root.child(
                    div()
                        .id(("ifc", i))
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(12.0))
                        .h(px(22.0))
                        .text_size(px(12.0))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(if ifc.up { pal.text } else { pal.dim })
                                .child(format!("{}  ({})", ifc.label, ifc.name)),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .ml(px(8.0))
                                .text_align(TextAlign::Right)
                                .text_color(if busy { pal.text } else { pal.dim })
                                .child(rate),
                        ),
                );
            }
        }

        let mut net_procs: Vec<&crate::sensors::ProcStat> = s
            .procs
            .iter()
            .filter(|p| p.net_rx + p.net_tx > 0.5)
            .collect();
        net_procs.sort_by(|a, b| {
            (b.net_rx + b.net_tx).partial_cmp(&(a.net_rx + a.net_tx)).unwrap_or(std::cmp::Ordering::Equal)
        });
        let rows: Vec<(String, String, String)> = net_procs
            .iter()
            .take(7)
            .map(|p| (p.name.clone(), fmt_bytes(p.net_tx), fmt_bytes(p.net_rx)))
            .collect();
        // The table needs two nettop runs (rates are deltas): say so instead
        // of leaving a hole where the section will be.
        root = root.child(divider(pal)).child(title("进程", pal));
        if !rows.is_empty() {
            root = root.child(proc_table("↑", "↓", &rows, pal));
        } else {
            let note = if s.net_procs_ready { "无网络活动" } else { "采样中…" };
            root = root.child(
                div()
                    .py(px(4.0))
                    .text_size(px(11.5))
                    .text_color(pal.dim)
                    .child(note),
            );
        }
        root
    }

    // ----- Sensors -----

    fn render_sensors(&self, s: &Sample, hist: &History, cx: &mut Context<Self>, pal: &Palette, root: Div) -> Div {
        let order = [
            (SensorGroup::Fans, "风扇"),
            (SensorGroup::CpuCore, "CPU"),
            (SensorGroup::GpuCore, "GPU"),
            (SensorGroup::Memory, "内存"),
            (SensorGroup::Storage, "硬盘"),
            (SensorGroup::Battery, "电池"),
            (SensorGroup::Ambient, "环境"),
        ];
        let mut root = root.child(div().h(px(4.0)));
        let mut first = true;
        for (gi, (group, name)) in order.iter().enumerate() {
            let items: Vec<&SensorReading> = s.sensors.iter().filter(|r| r.group == *group).collect();
            if items.is_empty() {
                continue;
            }
            if !first {
                root = root.child(divider(pal));
            }
            first = false;
            root = root.child(title(name, pal));
            let graph: Option<(ChartKind, Vec<f32>, f32, Hsla, &'static str, FmtValue)> = match group {
                SensorGroup::CpuCore => Some((
                    ChartKind::CpuTemp,
                    series_vec(&hist.cpu_temp),
                    100.0,
                    heat_color(heat_ratio(items.as_slice())),
                    "温度",
                    Rc::new(|v| format!("{v:.0}°C")),
                )),
                SensorGroup::GpuCore => Some((
                    ChartKind::GpuTemp,
                    series_vec(&hist.gpu_temp),
                    100.0,
                    heat_color(heat_ratio(items.as_slice())),
                    "温度",
                    Rc::new(|v| format!("{v:.0}°C")),
                )),
                SensorGroup::Fans => Some((
                    ChartKind::Fan,
                    series_vec(&hist.fan),
                    6500.0,
                    heat_color(hist.fan.last().unwrap_or(0.0) / 6500.0),
                    "转速",
                    Rc::new(|v| format!("{v:.0} rpm")),
                )),
                _ => None,
            };
            if let Some((kind, series, y_max, color, label, fmt)) = graph {
                if series.len() > 1 {
                    root = root.child(div().px(px(12.0)).pb(px(4.0)).child(chart(
                        kind.key(),
                        vec![Trace::area(series, y_max, color.opacity(0.25)).line(color).label(label)],
                        44.0,
                        pal,
                        false,
                        fmt,
                        &self.hover,
                cx,
                        2,
                true,
                    )));
                }
            }
            if matches!(group, SensorGroup::Memory | SensorGroup::Storage | SensorGroup::Battery) && items.len() > 1 {
                let avg = items.iter().map(|r| r.value).sum::<f64>() / items.len() as f64;
                root = root.child(div().id(("avg", gi)).child(sensor_row(
                    &SensorReading { label: format!("{name} 平均"), value: avg, unit: items[0].unit, domain: items[0].domain, group: *group },
                    pal,
                )));
                continue;
            }
            if matches!(group, SensorGroup::CpuCore | SensorGroup::GpuCore) && items.len() > 1 {
                let avg = items.iter().map(|r| r.value).sum::<f64>() / items.len() as f64;
                root = root.child(div().id(("avg", gi)).child(sensor_row(
                    &SensorReading { label: format!("{name} 平均"), value: avg, unit: items[0].unit, domain: items[0].domain, group: *group },
                    pal,
                )));
            }
            let collapsible = matches!(group, SensorGroup::CpuCore | SensorGroup::GpuCore);
            let expanded = self.expanded.contains(group);
            let mut shown: Vec<&SensorReading> = items.clone();
            if collapsible && !expanded && items.len() > 4 {
                let mut idx: Vec<usize> = (0..items.len()).collect();
                idx.sort_by(|&a, &b| items[b].value.partial_cmp(&items[a].value).unwrap_or(std::cmp::Ordering::Equal));
                idx.truncate(4);
                idx.sort_unstable();
                shown = idx.into_iter().map(|i| items[i]).collect();
            }
            for (i, r) in shown.iter().enumerate() {
                root = root.child(div().id(("sensor", gi * 4096 + i)).child(sensor_row(r, pal)));
            }
            if collapsible && items.len() > 4 {
                let label = if expanded { "收起" } else { "显示全部" };
                let g = *group;
                root = root.child(
                    div()
                        .id(("toggle", gi))
                        .px(px(12.0))
                        .py(px(4.0))
                        .text_size(px(11.5))
                        .text_color(pal.title)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _window, cx| {
                            if !this.expanded.remove(&g) {
                                this.expanded.insert(g);
                            }
                            cx.notify();
                        }))
                        .child(label.to_string()),
                );
            }
        }

        let mut power_items: Vec<(&str, f64, &str)> = Vec::new();
        if let Some(w) = s.power.system { power_items.push(("总功率", w, "W")); }
        if let Some(w) = s.power.cpu { power_items.push(("CPU 功率", w, "W")); }
        if !power_items.is_empty() {
            root = root.child(divider(pal)).child(title("功耗", pal));
            for (i, (label, value, unit)) in power_items.iter().enumerate() {
                root = root.child(
                    div().id(("pwr", i)).child(sensor_row(
                        &SensorReading { label: label.to_string(), value: *value, unit: unit, domain: (0.0, 60.0), group: SensorGroup::Other },
                        pal,
                    )),
                );
            }
        }
        root
    }

    // ----- Battery -----

    fn render_battery(&self, cx: &mut Context<Self>, s: &Sample, hist: &History, pal: &Palette, root: Div) -> Div {
        let b = &s.battery;
        let mut root = root.child(title("电池", pal));
        if !b.present {
            return root.child(
                div().id("no-bat").px(px(12.0)).py(px(16.0)).text_size(px(12.0)).text_color(pal.dim).child("未检测到电池"),
            );
        }
        let state = if b.charging {
            "充电中"
        } else if b.fully_charged {
            "已充满"
        } else if b.ac_attached {
            "电源供电"
        } else {
            "电池供电"
        };
        let pct = (b.percent / 100.0).clamp(0.0, 1.0) as f32;
        let bat_color = if b.charging || b.fully_charged {
            pal.green
        } else if pct < 0.2 {
            pal.red
        } else {
            pal.blue
        };
        root = root
            .child(
                div()
                    .id("bat-head")
                    .flex()
                    .items_end()
                    .justify_between()
                    .px(px(12.0))
                    .pt(px(4.0))
                    .child(
                        div().flex().items_end().gap(px(6.0))
                            .child(div().text_size(px(24.0)).font_weight(FontWeight::SEMIBOLD).child(format!("{:.0}%", b.percent)))
                            .child(div().pb(px(3.0)).text_color(pal.dim).child(state)),
                    ),
            )
            .child(
                div()
                    .id("bat-bar")
                    .flex()
                    .mx(px(12.0))
                    .mt(px(4.0))
                    .h(px(8.0))
                    .rounded(px(4.0))
                    .overflow_hidden()
                    .bg(pal.track)
                    .child(seg(pct as f64, bat_color)),
            )
            .child(divider(pal))
            .child(title("电量", pal))
            .child(div().px(px(12.0)).child(chart(
                "battery",
                vec![Trace::area(series_vec(&hist.battery), 100.0, pal.green.opacity(0.15)).line(pal.green).label("电量")],
                72.0,
                pal,
                false,
                Rc::new(|v| format!("{v:.0}%")),
                &self.hover,
                cx,
                2,
                true,
            )))
            .child(
                div()
                    .id("bat-time")
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .h(px(20.0))
                    .text_size(px(12.0))
                    .child(div().child("剩余时间"))
                    .child(div().child(if b.ac_attached && b.fully_charged {
                        "已充满".to_string()
                    } else if b.ac_attached && !b.charging {
                        "未在充电".to_string()
                    } else if b.charging {
                        b.minutes.map(|m| format!("{} 充满", fmt_minutes(m))).unwrap_or_else(|| "计算中".into())
                    } else {
                        b.minutes.map(fmt_minutes).unwrap_or_else(|| "计算中".into())
                    })),
            )
            .child(divider(pal))
            .child(title("健康", pal))
            .child(meter(
                "最大容量",
                b.health as f32,
                &if b.health > 0.0 { format!("{:.0}%", b.health * 100.0) } else { "—".into() },
                if b.health >= 0.8 { pal.green } else if b.health >= 0.6 { rgb(0xffcc00) } else { pal.red },
                pal,
            )
            .id("b-cap"))
            .child(
                div()
                    .id("b-cond")
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .h(px(21.0))
                    .text_size(px(12.0))
                    .text_color(pal.text)
                    .child(div().child("状态"))
                    .child(div().text_color(if b.health == 0.0 { pal.dim } else if b.health >= 0.8 { pal.green } else { rgb(0xff9500) })
                        .child(if b.health == 0.0 { "未知" } else if b.health >= 0.8 { "正常" } else { "建议维修" })),
            )
            .child(meter("循环次数", (b.cycles as f32 / 1000.0).min(1.0), &format!("{}", b.cycles), pal.blue, pal).id("b-cycles"))
            .child(divider(pal))
            .child(title("功耗", pal))
            .child(div().px(px(12.0)).pb(px(2.0)).child(chart(
                "power",
                vec![Trace::area(series_vec(&hist.power), nice_max(hist.power.max() as f64, 60.0) as f32, rgb(0xff9500).opacity(0.3)).line(rgb(0xff9500)).label("功率")],
                52.0,
                pal,
                false,
                Rc::new(|v| format!("{v:.1} W")),
                &self.hover,
                cx,
                2,
                true,
            )))
            .child(row("电压", &format!("{:.3} V", b.volts), pal).id("b-v"))
            .child(row("电流", &format!("{:.3} A", b.amps / 1000.0), pal).id("b-a"))
            .child(meter("功率", (b.watts.abs() / 60.0) as f32, &format!("{:.2} W", b.watts.abs()), pal.blue, pal).id("b-w"))
            .child(meter("温度", (b.temperature / 60.0) as f32, &format!("{:.1}°C", b.temperature), heat_color(b.temperature / 60.0), pal).id("b-t"))
            .child(divider(pal))
            .child(title("电源", pal))
            .child(row("来源", if b.ac_attached { "电源适配器" } else { "电池" }, pal).id("b-src"));
        root
    }
}

fn seg(ratio: f64, color: Hsla) -> Div {
    div().h_full().w(relative(ratio.clamp(0.0, 1.0) as f32)).bg(color)
}

fn legend_row(color: Hsla, label: &str, value: &str, pal: &Palette) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .px(px(12.0))
        .h(px(20.0))
        .text_size(px(12.0))
        .child(legend(color, label, "", pal))
        .child(div().child(value.to_string()))
}

fn row_ip(ip: &str, pal: &Palette) -> Div {
    div().px(px(12.0)).h(px(18.0)).text_size(px(12.0)).text_color(pal.text).child(ip.to_string())
}

fn top_procs(
    procs: &[crate::sensors::ProcStat],
    key: impl Fn(&crate::sensors::ProcStat) -> f32,
    n: usize,
    fmt: impl Fn(&crate::sensors::ProcStat) -> (String, String),
) -> Vec<(String, String, String)> {
    let mut v: Vec<_> = procs.iter().collect();
    v.sort_by(|a, b| key(b).partial_cmp(&key(a)).unwrap_or(std::cmp::Ordering::Equal));
    v.iter()
        .take(n)
        .map(|p| {
            let (a, b) = fmt(p);
            (p.name.clone(), a, b)
        })
        .collect()
}

fn root_volume() -> Option<(f64, f64)> {
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    let c = std::ffi::CString::new("/").ok()?;
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let bsize = st.f_bsize as f64;
    let total = bsize * st.f_blocks as f64;
    let free = bsize * st.f_bavail as f64;
    Some((total - free, total))
}
