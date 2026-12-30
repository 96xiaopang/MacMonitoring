//! Diagnostic entry points driven by `MACMON_*` environment variables.
//!
//! Two kinds:
//! - `run_headless_checks` runs before the GUI starts (dump tools, sensor
//!   self-checks) and returns `true` when the process is done;
//! - `maybe_start` schedules the GUI self-checks after startup (open a panel
//!   without a click, pop the context menu, drive the history-window state
//!   machine) so behaviour can be exercised without touching the mouse.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::*;

use crate::app::AppState;
use crate::panel::PanelKind;
use crate::sensors;

pub fn run_headless_checks() -> bool {
    if std::env::var("MACMON_DUMP_GPU").is_ok() {
        sensors::gpu::dump_performance_statistics();
        return true;
    }
    if std::env::var("MACMON_DUMP_SMC").is_ok() {
        dump_smc();
        return true;
    }
    // Per-process CPU%: two samples 2 s apart, top 3 printed. Compare with
    // Activity Monitor's % CPU / core count.
    if std::env::var("MACMON_PROC_TEST").is_ok() {
        let mut procs = sensors::processes::ProcReader::new();
        procs.sample();
        std::thread::sleep(Duration::from_secs(2));
        for p in procs.sample().into_iter().take(3) {
            println!(
                "PROC-TEST {:<28} cpu {:.1}%  mem {} MB",
                p.name,
                p.cpu,
                p.mem_bytes / 1024 / 1024
            );
        }
        println!(
            "PROC-TEST cores={} (a process pegging one core should read ~{:.0}%)",
            sensors::cpu::core_count(),
            100.0 / sensors::cpu::core_count().max(1) as f64
        );
        return true;
    }
    // Battery reader: N reads in a row, counting the ones that come back empty.
    if let Ok(n) = std::env::var("MACMON_BATTERY_TEST") {
        let n: usize = n.parse().unwrap_or(200);
        let mut bad = 0usize;
        let mut full_bad = 0usize;
        let reader = sensors::battery::BatteryReader::new();
        let mut sampler = sensors::Sampler::new();
        for _ in 0..n {
            let b = reader.sample();
            if !b.present || b.percent <= 0.0 {
                bad += 1;
            }
            let s = sampler.sample(std::collections::HashMap::new(), true, true);
            if !s.battery.present || s.battery.percent <= 0.0 {
                full_bad += 1;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        eprintln!("BATTERY-TEST {n} reads: reader-only bad={bad}, full sampler bad={full_bad}");
        return true;
    }
    // Login-item plumbing: register → status → unregister.
    if std::env::var("MACMON_LOGIN_TEST").is_ok() {
        eprintln!("register: {:?}", crate::settings::set_launch_at_login(true));
        eprintln!("registered? {}", crate::settings::launch_at_login_registered());
        eprintln!("unregister: {:?}", crate::settings::set_launch_at_login(false));
        eprintln!("registered? {}", crate::settings::launch_at_login_registered());
        return true;
    }
    false
}

/// Schedule the GUI self-checks requested through the environment.
pub fn maybe_start(cx: &mut App, state: &Rc<AppState>) {
    // MACMON_OPEN=cpu|mem|disk|net|sensors|battery: open a panel after 2 s.
    if let Ok(k) = std::env::var("MACMON_OPEN") {
        let kind = match k.as_str() {
            "cpu" => PanelKind::Cpu,
            "mem" | "memory" => PanelKind::Memory,
            "disk" => PanelKind::Disk,
            "net" | "network" => PanelKind::Network,
            "sensors" => PanelKind::Sensors,
            "battery" => PanelKind::Battery,
            _ => PanelKind::Network,
        };
        let state = state.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = cx.update(|cx| state.toggle_panel(cx, kind));
        })
        .detach();
    }

    // MACMON_MENU=1: pop the net item's context menu after 2 s
    // (MACMON_MENU_CANCEL=<secs> closes it).
    if std::env::var("MACMON_MENU").is_ok() {
        let state = state.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            state.show_context_menu(crate::status_item::ItemKind::Net);
        })
        .detach();
    }

    // MACMON_MENU_ACTION=settings|toggle:mem|quit: the path a menu item
    // click takes (request queue → poll task → handler) without the menu.
    if let Ok(a) = std::env::var("MACMON_MENU_ACTION") {
        let state = state.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let req = match a.as_str() {
                "settings" => crate::app::MenuRequest::Settings,
                "quit" => crate::app::MenuRequest::Quit,
                other => {
                    let kind = match other.trim_start_matches("toggle:") {
                        "net" => crate::status_item::ItemKind::Net,
                        "temp" => crate::status_item::ItemKind::Temp,
                        "cpu" => crate::status_item::ItemKind::Cpu,
                        "mem" => crate::status_item::ItemKind::Mem,
                        "disk" => crate::status_item::ItemKind::Disk,
                        _ => crate::status_item::ItemKind::Battery,
                    };
                    crate::app::MenuRequest::Toggle(kind)
                }
            };
            let _ = cx.update(|_cx| state.queue_menu(req));
        })
        .detach();
    }

    if std::env::var("MACMON_HOVER_TEST").is_ok() {
        start_hover_test(cx, state.clone());
    }
}

/// Self-check of the history window's open/close/reopen logic by driving the
/// panel's hover state directly (no mouse involved). Prints one line per
/// step and a VERDICT, then exits with 0/1.
fn start_hover_test(cx: &mut App, state: Rc<AppState>) {
    cx.spawn(async move |cx| {
        let pause = |secs: u64| cx.background_executor().timer(Duration::from_secs(secs));
        pause(2).await; // the panel (MACMON_OPEN) is up
        // Wait until the panel exists and has painted its charts (the chart
        // rects are recorded in the paint pass; the hover state needs them).
        for _ in 0..60 {
            let ready = cx.update(|cx| {
                state
                    .panel_entity()
                    .map(|v| !v.read(cx).chart_rects().is_empty())
                    .unwrap_or(false)
            });
            if ready {
                break;
            }
            cx.background_executor().timer(Duration::from_millis(100)).await;
        }
        pause(1).await;

        let enter = |cx: &mut App, key: &'static str| {
            if let Some(v) = state.panel_entity() {
                v.update(cx, |p, _| p.debug_hover(key, 100.0));
            }
        };
        let leave = |cx: &mut App| {
            if let Some(v) = state.panel_entity() {
                v.update(cx, |p, _| p.pointer_left_charts());
            }
        };
        // (handle, still known to gpui) of the history window.
        let hist = |cx: &mut App| -> Option<(AnyWindowHandle, bool)> {
            let h = state.history_handle()?;
            Some((h, cx.windows().contains(&h)))
        };
        state.set_hover_test(true);
        let id = |r: Option<(AnyWindowHandle, bool)>| r.map(|(h, _)| h);
        let mut ok = true;
        let step = |n: usize, what: &str, r: Option<(AnyWindowHandle, bool)>, expect: bool| -> bool {
            let got = r.is_some();
            eprintln!(
                "HOVER-TEST {n} {what}: {} ({})",
                if got { "open" } else { "closed" },
                if got == expect { "ok" } else { "UNEXPECTED" }
            );
            got == expect
        };
        // 1. pointer on the chart → opens
        let _ = cx.update(|cx| enter(cx, "net"));
        pause(1).await;
        if std::env::var("MACMON_HOVER_OPEN").is_ok() {
            eprintln!("HOVER-TEST leaving the window open (MACMON_HOVER_OPEN)");
            return;
        }
        let first = cx.update(hist);
        ok &= step(1, "enter", first, true);
        // 2. pointer leaves the chart and the window → the poll closes it
        let _ = cx.update(leave);
        pause(1).await;
        let second = cx.update(hist);
        ok &= step(2, "leave", second, false);
        // 3. enter again → reopens (a new window)
        let _ = cx.update(|cx| enter(cx, "net"));
        pause(1).await;
        let third = cx.update(hist);
        ok &= step(3, "re-enter", third, true);
        ok &= id(third) != id(first) && second.is_none();
        // 4. pointer off the chart but inside the history window (crossed
        //    from the small graph onto the big one) → stays
        let _ = cx.update(leave);
        state.set_hover_test_in_hist(true);
        pause(1).await;
        let fourth = cx.update(hist);
        ok &= step(4, "pointer on the big graph", fourth, true);
        ok &= id(fourth) == id(third);
        // 5. pointer leaves both → closes
        state.set_hover_test_in_hist(false);
        pause(1).await;
        let fifth = cx.update(hist);
        ok &= step(5, "pointer off both", fifth, false);
        // 6. the window dies behind the poll's back → re-enter must reopen
        let _ = cx.update(|cx| enter(cx, "net"));
        pause(1).await;
        let sixth = cx.update(hist);
        ok &= step(6, "enter", sixth, true);
        if let Some(h) = id(sixth) {
            let _ = cx.update(|cx| h.update(cx, |_, w, _| w.remove_window()));
        }
        let _ = cx.update(leave);
        pause(1).await;
        let _ = cx.update(|cx| enter(cx, "net"));
        pause(1).await;
        let seventh = cx.update(hist);
        ok &= step(7, "after silent death + re-enter", seventh, true);
        ok &= id(seventh).is_some() && id(seventh) != id(sixth);
        // 8. the stale-hover bug: the chart still says "inside" (no
        //    mouse-exit arrived) while the real pointer is elsewhere → the
        //    poll must close the window and clear the state
        let _ = cx.update(|cx| enter(cx, "net"));
        pause(1).await;
        let before = cx.update(hist);
        state.set_hover_test(false);
        // The real pointer may be anywhere: answer "not on a chart".
        state.set_hover_test_pt(Some(false));
        pause(1).await;
        let (eighth, stale) = cx.update(|cx| {
            let stale = state.panel_entity().map(|v| v.read(cx).pointer_on_chart()).unwrap_or(false);
            (hist(cx), stale)
        });
        state.set_hover_test_pt(None);
        state.set_hover_test(true);
        ok &= step(8, "stale hover cleared, real pointer elsewhere", eighth, false);
        eprintln!(
            "HOVER-TEST 8 hover state still inside? {stale} (window was open before: {})",
            before.is_some()
        );
        ok &= before.is_some() && !stale;
        // 9. close the panel → the history window goes with it
        let _ = cx.update(|cx| enter(cx, "net"));
        pause(1).await;
        let _ = cx.update(|cx| state.close_panel(cx));
        pause(1).await;
        let ninth = cx.update(hist);
        ok &= step(9, "panel closed", ninth, false);
        eprintln!("HOVER-TEST VERDICT {}", if ok { "OK" } else { "FAIL" });
        std::process::exit(if ok { 0 } else { 1 });
    })
    .detach();
}

/// Debug: dump SMC temperature/power/fan keys.
fn dump_smc() {
    println!("loadavg = {:?}", sensors::cpu::loadavg());
    println!("uptime = {}", sensors::cpu::uptime_secs());
    let mut procs = sensors::processes::ProcReader::new();
    let list = procs.sample();
    for p in list.iter().take(5) {
        println!("proc {} cpu {:.1}% mem {}", p.name, p.cpu, p.mem_bytes / 1024 / 1024);
    }
    println!("total procs: {}", list.len());
    println!("SMCParamStruct size = {}", sensors::smc::PARAM_STRUCT_SIZE);
    let Some(conn) = sensors::smc::shared() else {
        println!("no AppleSMC KeysEndpoint connection");
        return;
    };
    let Some(count) = conn.key_count() else {
        println!("key_count failed");
        return;
    };
    println!("SMC key count: {count}");
    let mut shown = 0;
    for i in 0..count.min(4096) {
        let Some(info) = conn.key_at(i) else { continue };
        let key: String = info.key.iter().map(|&b| b as char).collect();
        let ty: String = info.data_type.iter().map(|&b| b as char).collect();
        let interesting = key.starts_with('T') || key.starts_with("F0") || key.starts_with('P');
        if interesting {
            if let Some(v) = conn.read_key(info.key).and_then(|v| v.as_f64()) {
                println!("  {key} ({ty}) = {v:.2}");
                shown += 1;
                if shown > 120 {
                    break;
                }
            }
        }
    }
}
