//! MacMonitoring — an iStat Menus style menu-bar monitor.
//!
//! One NSStatusItem per metric (rates / temperature / CPU bars / memory /
//! disk / battery), each opening its own GPUI panel. Sensor reading mirrors
//! what iStat Menus does internally (see src/sensors/).

mod history;
mod panel;
mod sensors;
mod settings;
mod settings_ui;
mod spark;
mod status_item;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use objc2::define_class;
use objc2::DefinedClass;
use objc2::msg_send;
use objc2::AnyThread;

use objc2::rc::Retained;
use objc2_app_kit::NSStatusItem;
use objc2_foundation::NSInteger;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::*;

use history::History;
use panel::{ChartKind, HistoryWindow, Panel, PanelKind};
use status_item::{ItemKind, StatusItemGroup};
use settings::SettingsStore;

const PANEL_W: f64 = 340.0;
const PANEL_H: f64 = 620.0;

/// Set (Some) when MACMON_HOVER_TEST runs; then it stands in for the pointer
/// hit test of the history window.
static HOVER_TEST_IN_HIST: AtomicBool = AtomicBool::new(false);
static HOVER_TEST_ON: AtomicBool = AtomicBool::new(false);
fn hover_test_in_hist() -> Option<&'static AtomicBool> {
    HOVER_TEST_ON.load(Ordering::Relaxed).then_some(&HOVER_TEST_IN_HIST)
}

struct AppState {
    history: Arc<Mutex<History>>,
    items: RefCell<Option<StatusItemGroup>>,
    panel: RefCell<Option<(PanelKind, AnyWindowHandle, Entity<Panel>)>>,
    /// Open panel's frame in AppKit global coords (x, y-bottom, w, h), for
    /// the click-outside-to-dismiss hit test.
    panel_rect: RefCell<Option<(f64, f64, f64, f64)>>,
    /// The iStat-style big history window, opened by dwelling on a chart.
    history_win: RefCell<Option<(ChartKind, AnyWindowHandle)>>,
    /// Persisted settings (icon toggles, general).
    settings: SettingsStore,
    /// Open settings window, if any.
    settings_win: RefCell<Option<AnyWindowHandle>>,
    /// History window frame in AppKit global coords (x, y-bottom, w, h).
    history_frame: RefCell<Option<(f64, f64, f64, f64)>>,
    /// Requests from the (modal) context menu, drained by the poll task.
    menu_requests: RefCell<Vec<MenuRequest>>,
    /// pid of the frontmost app at the previous poll (0 = unknown).
    frontmost: Cell<i32>,
}

#[derive(Clone, Copy)]
enum MenuRequest {
    Toggle(ItemKind),
    Settings,
    Quit,
}

fn main() {
    if std::env::var("MACMON_DUMP_GPU").is_ok() {
        sensors::gpu::dump_performance_statistics();
        return;
    }
    if std::env::var("MACMON_DUMP_SMC").is_ok() {
        dump_smc();
        return;
    }
    // Self-check of per-process CPU%: two samples 2 s apart, top 3 printed.
    // Compare with Activity Monitor's % CPU / core count.
    if std::env::var("MACMON_PROC_TEST").is_ok() {
        let mut procs = sensors::processes::ProcReader::new();
        procs.sample();
        std::thread::sleep(std::time::Duration::from_secs(2));
        for p in procs.sample().into_iter().take(3) {
            println!("PROC-TEST {:<28} cpu {:.1}%  mem {} MB", p.name, p.cpu, p.mem_bytes / 1024 / 1024);
        }
        println!(
            "PROC-TEST cores={} (a process pegging one core should read ~{:.0}%)",
            sensors::cpu::core_count(),
            100.0 / sensors::cpu::core_count().max(1) as f64
        );
        return;
    }

    // Self-check of the battery reader (and the full sampler): N reads in a
    // row, counting the ones that come back empty.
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
            let s = sampler.sample(std::collections::HashMap::new(), true);
            if !s.battery.present || s.battery.percent <= 0.0 {
                full_bad += 1;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        eprintln!("BATTERY-TEST {n} reads: reader-only bad={bad}, full sampler bad={full_bad}");
        return;
    }

    // Self-check of the login-item plumbing (register → status → unregister).
    if std::env::var("MACMON_LOGIN_TEST").is_ok() {
        eprintln!("register: {:?}", settings::set_launch_at_login(true));
        eprintln!("registered? {}", settings::launch_at_login_registered());
        eprintln!("unregister: {:?}", settings::set_launch_at_login(false));
        eprintln!("registered? {}", settings::launch_at_login_registered());
        return;
    }

    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    app.run(|cx| {
        gpui_kit::init(cx);

        let state = Rc::new(AppState {
            history: Arc::new(Mutex::new(History::default())),
            items: RefCell::new(None),
            panel: RefCell::new(None),
            panel_rect: RefCell::new(None),
            history_win: RefCell::new(None),
            settings: SettingsStore::new(),
            settings_win: RefCell::new(None),
            history_frame: RefCell::new(None),
            menu_requests: RefCell::new(Vec::new()),
            frontmost: Cell::new(0),
        });

        // Long-term history: open the SQLite store and read back buckets.
        {
            let mut hist = state.history.lock().unwrap();
            hist.open_db();
            if let Some(conn) = hist.db() {
                let mut loaded = settings::load(conn);
                // The login item is the system's truth, not ours.
                loaded.launch_at_login = settings::launch_at_login_registered();
                *state.settings.0.lock().unwrap() = loaded;
            }
        }

        // One status item per metric; clicks carry which metric was hit.
        let async_app = cx.to_async();
        {
            let state_for_click = state.clone();
            let async_app_click = async_app.clone();
            let on_click: Rc<dyn Fn(ItemKind)> = Rc::new(move |kind| {
                let panel_kind = match kind {
                    ItemKind::Net => PanelKind::Network,
                    ItemKind::Temp => PanelKind::Sensors,
                    ItemKind::Battery => PanelKind::Battery,
                    ItemKind::Cpu => PanelKind::Cpu,
                    ItemKind::Mem => PanelKind::Memory,
                    ItemKind::Disk => PanelKind::Disk,
                };
                let app = async_app_click.clone();
                let state = state_for_click.clone();
                let _ = app.update(move |cx| toggle_panel(cx, &state, panel_kind));
            });
            let Some(mtm) = objc2::MainThreadMarker::new() else {
                eprintln!("must run on the main thread");
                std::process::exit(1);
            };
            // Right-click → context menu (toggles + settings + quit).
            let state_menu = state.clone();
            let on_menu: Rc<dyn Fn(ItemKind)> = Rc::new(move |kind| {
                let state = state_menu.clone();
                show_context_menu(&state, kind);
            });
            match StatusItemGroup::install(on_click, on_menu, mtm) {
                Some(group) => {
                    *state.items.borrow_mut() = Some(group);
                    let s = state.settings.get();
                    if let Some(items) = state.items.borrow_mut().as_mut() {
                        items.apply_visibility(&s);
                    }
                }
                None => {
                    eprintln!("failed to create status items");
                    std::process::exit(1);
                }
            }
        }

        // Public IP lookup at startup, then every 10 minutes.
        cx.spawn(async move |cx| {
            loop {
                let ip = cx
                    .background_executor()
                    .spawn(async { sensors::network::fetch_public_ip() })
                    .await;
                if let Some(p) = ip {
                    let cell = panel::public_ip_cell();
                    *cell.lock().unwrap() = Some(p);
                }
                cx.background_executor().timer(Duration::from_secs(600)).await;
            }
        })
        .detach();

        // Sampling loop: main-thread executor, every 2 s.
        cx.spawn({
            let state = state.clone();
            async move |cx| {
                let mut sampler = sensors::Sampler::new();
                loop {
                    // Per-process data is only shown in panels: the process
                    // scan runs while one of those panels is open, nettop (a
                    // subprocess) only while the network panel is. Idle, the
                    // tick is just the cheap system counters.
                    let open = state.panel.borrow().as_ref().map(|(k, _, _)| *k);
                    let want_procs = matches!(
                        open,
                        Some(PanelKind::Cpu | PanelKind::Memory | PanelKind::Disk | PanelKind::Network)
                    );
                    let per_net = if open == Some(PanelKind::Network) {
                        cx.background_executor()
                            .spawn(async { sensors::network::nettop_per_proc() })
                            .await
                    } else {
                        std::collections::HashMap::new()
                    };
                    let per_net_len = per_net.len();
                    let sample = sampler.sample(per_net, want_procs);
                    if std::env::var("MACMON_DEBUG").is_ok() {
                        eprintln!(
                            "tick: net_pids={} ifaces={} net=(rx {:.1} KB/s, tx {:.1} KB/s)",
                            per_net_len,
                            sample.ifaces.len(),
                            sample.net.rx / 1e3,
                            sample.net.tx / 1e3
                        );
                    }
                    {
                        let mut hist = state.history.lock().unwrap();
                        hist.push(&sample);
                        if let Some(items) = state.items.borrow_mut().as_mut() {
                            items.update(&hist);
                        }
                    }
                    // Refresh the open panel once per tick.
                    if let Some((_, handle, _)) = state.panel.borrow().as_ref() {
                        let handle = *handle;
                        let _ = cx.update(move |cx| {
                            let _ = handle.update(cx, |_, window, _| window.refresh());
                        });
                    }
                    cx.background_executor()
                        .timer(Duration::from_secs(2))
                        .await;
                }
            }
        })
        .detach();

        // Debug: open a panel without a click (MACMON_OPEN=cpu|mem|disk|net|sensors|battery).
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
            let state2 = state.clone();
            let app2 = async_app.clone();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let _ = app2.update(move |cx| toggle_panel(cx, &state2, kind));
            })
            .detach();
        }

        // Debug: pop up the net item's context menu without a click
        // (MACMON_MENU_CANCEL=<secs> auto-closes it) — lets the menu be
        // exercised without touching the mouse.
        if std::env::var("MACMON_MENU").is_ok() {
            let state2 = state.clone();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                show_context_menu(&state2, ItemKind::Net);
            })
            .detach();
        }

        // Self-check of the history window's open/close/reopen logic by
        // driving the panel's hover state directly (no mouse involved).
        if std::env::var("MACMON_HOVER_TEST").is_ok() {
            let state = state.clone();
            cx.spawn(async move |cx| {
                let pause = |secs: u64| cx.background_executor().timer(Duration::from_secs(secs));
                pause(3).await; // the panel (MACMON_OPEN) is up
                let enter = |cx: &mut App, key: &'static str| {
                    let view = state.panel.borrow().as_ref().map(|(_, _, v)| v.clone());
                    if let Some(v) = view {
                        v.update(cx, |p, _| p.debug_hover(key, 100.0));
                    }
                };
                let leave = |cx: &mut App| {
                    let view = state.panel.borrow().as_ref().map(|(_, _, v)| v.clone());
                    if let Some(v) = view {
                        v.update(cx, |p, _| p.pointer_left_charts());
                    }
                };
                // (handle id, still known to AppKit) of the history window.
                let hist = |cx: &mut App| -> Option<(AnyWindowHandle, bool)> {
                    let h = state.history_win.borrow().as_ref().map(|(_, h)| *h)?;
                    Some((h, cx.windows().contains(&h)))
                };
                HOVER_TEST_ON.store(true, Ordering::Relaxed);
                let id = |r: Option<(AnyWindowHandle, bool)>| r.map(|(h, _)| h);
                let mut ok = true;
                let step = |n: usize, what: &str, r: Option<(AnyWindowHandle, bool)>, expect: bool| -> bool {
                    let got = r.is_some();
                    eprintln!("HOVER-TEST {n} {what}: {} ({})", if got { "open" } else { "closed" }, if got == expect { "ok" } else { "UNEXPECTED" });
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
                // 4. pointer off the chart but inside the history window
                //    (crossed from the small graph onto the big one) → stays
                let _ = cx.update(leave);
                HOVER_TEST_IN_HIST.store(true, Ordering::Relaxed);
                pause(1).await;
                let fourth = cx.update(hist);
                ok &= step(4, "pointer on the big graph", fourth, true);
                ok &= id(fourth) == id(third);
                // 5. pointer leaves both → closes
                HOVER_TEST_IN_HIST.store(false, Ordering::Relaxed);
                pause(1).await;
                let fifth = cx.update(hist);
                ok &= step(5, "pointer off both", fifth, false);
                // 6. the window dies behind the poll's back (the old bug) →
                //    re-enter must still reopen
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
                //    mouse-exit arrived) while the real pointer is elsewhere →
                //    the poll must close the window and clear the state
                let _ = cx.update(|cx| enter(cx, "net"));
                pause(1).await;
                let before = cx.update(hist);
                HOVER_TEST_ON.store(false, Ordering::Relaxed);
                pause(1).await;
                let (eighth, stale) = cx.update(|cx| {
                    let open = state.panel.borrow().as_ref().map(|(_, _, v)| v.clone());
                    let stale = open.map(|v| v.read(cx).pointer_on_chart()).unwrap_or(false);
                    (hist(cx), stale)
                });
                HOVER_TEST_ON.store(true, Ordering::Relaxed);
                ok &= step(8, "stale hover cleared, real pointer elsewhere", eighth, false);
                eprintln!("HOVER-TEST 8 hover state still inside? {stale} (window was open before: {})", before.is_some());
                ok &= before.is_some() && !stale;
                // 9. close the panel → the history window goes with it
                let _ = cx.update(|cx| enter(cx, "net"));
                pause(1).await;
                let _ = cx.update(|cx| close_panel(cx, &state));
                pause(1).await;
                let ninth = cx.update(hist);
                ok &= step(9, "panel closed", ninth, false);
                eprintln!("HOVER-TEST VERDICT {}", if ok { "OK" } else { "FAIL" });
                std::process::exit(if ok { 0 } else { 1 });
            })
            .detach();
        }

        // Poll for chart dwell (hover ≥ 0.6 s) and open/close the history
        // window — iStat's "hover a graph to unfold it" behaviour.
        cx.spawn({
            let state = state.clone();
            async move |cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(120)).await;
                    let _ = cx.update(|cx| {
                        drain_menu_requests(cx, &state);
                        poll_frontmost(cx, &state);
                        poll_history_window(cx, &state);
                    });
                }
            }
        })
        .detach();

        // A click anywhere outside the panel dismisses it. Global monitors
        // only see events for *other* processes, so clicks inside the panel
        // (or on our own status items) never double-fire.
        install_dismiss_monitor(state.clone(), async_app.clone());
    });
}

/// Run requests queued by the modal context menu (outside gpui's update).
fn drain_menu_requests(cx: &mut App, state: &Rc<AppState>) {
    let reqs: Vec<MenuRequest> = std::mem::take(&mut *state.menu_requests.borrow_mut());
    for r in reqs {
        match r {
            MenuRequest::Toggle(kind) => toggle_item_visibility(cx, state, kind),
            MenuRequest::Settings => open_settings_window(cx, state),
            MenuRequest::Quit => std::process::exit(0),
        }
    }
}

/// Right-click menu on a status item: per-icon show toggles, settings, quit.
/// Runs entirely outside gpui's update: the menu tracks modally, and gpui
/// timers would otherwise re-enter `App::update` while it does.
fn show_context_menu(state: &Rc<AppState>, kind: ItemKind) {
    use objc2::sel;
    use objc2::MainThreadOnly;
    use objc2_app_kit::{NSMenu, NSMenuItem, NSControlStateValueOn};
    use objc2_foundation::{NSAutoreleasePool, NSString};

    let _pool = unsafe { NSAutoreleasePool::new() };
    let mtm = objc2::MainThreadMarker::new().expect("main thread");
    let settings = state.settings.get();
    let items = [
        (ItemKind::Net, "网络"),
        (ItemKind::Temp, "传感器"),
        (ItemKind::Cpu, "CPU"),
        (ItemKind::Mem, "内存"),
        (ItemKind::Disk, "磁盘"),
        (ItemKind::Battery, "电池"),
    ];

    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);

    // Target that routes clicks back into Rust via the request queue (the
    // poll task drains it, outside the menu's modal tracking).
    let target = MenuTargetObj::new(state.clone());
    let empty = NSString::from_str("");
    for (i, (kind, title)) in items.into_iter().enumerate() {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(sel!(toggleItem:)),
                &empty,
            )
        };
        unsafe { item.setTarget(Some(&*target)) };
        item.setTag(i as NSInteger);
        item.setState(if settings.shown(kind) { NSControlStateValueOn } else { 0 });
        menu.addItem(&item);
    }
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let s_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("设置…"),
            Some(sel!(openSettings:)),
            &empty,
        )
    };
    unsafe { s_item.setTarget(Some(&*target)) };
    menu.addItem(&s_item);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let q_item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str("退出 MacMonitoring"),
            Some(sel!(quit:)),
            &NSString::from_str("q"),
        )
    };
    unsafe { q_item.setTarget(Some(&*target)) };
    menu.addItem(&q_item);

    // Pop up on the next main-run-loop turn. We're inside the status
    // button's action; the status-bar action is itself dispatched by
    // NSApp's run loop (not by a gpui update), but gpui may be inside an
    // update when the click is processed — deferring one turn makes the
    // modal tracking happen strictly outside any `App::update`.
    // Send the menu to the main queue: ObjC objects aren't Send, so move
    // it as a raw pointer and rebuild it there (main queue == main thread).
    let menu_ptr = Retained::into_raw(menu);
    let menu_send = menu_ptr as usize;
    // Default: screen coordinates (nil view). Debug modes: "view" anchors to
    // the button, "mouse" pops at the pointer.
    // Hand the menu to the status item: AppKit positions it under the item
    // and highlights the button while it tracks — the same as any other
    // menu bar item's menu. `popUpStatusItemMenu:` is deprecated in favour of
    // `menu`, but setting `menu` swallows the button's click action, which
    // the left-click panel needs; this is the standard way around that.
    let item = state.items.borrow().as_ref().and_then(|g| g.item(kind));
    let item_send = item.as_ref().map(|i| Retained::into_raw(i.clone()) as usize);
    let debug = std::env::var("MACMON_DEBUG").is_ok();
    let cancel_after = std::env::var("MACMON_MENU_CANCEL")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs);
    if let Some(d) = cancel_after {
        // Debug aid: the menu tracks modally, so cancel it from a timer. The
        // timer owns a reference, so the menu outlives however it was shown.
        let extra = unsafe { Retained::retain(menu_ptr) };
        let ptr = extra.map(|m| Retained::into_raw(m) as usize).unwrap_or(0);
        let _ = dispatch2::DispatchQueue::main().after(
            dispatch2::DispatchTime::try_from(d).unwrap(),
            move || {
                if let Some(m) = unsafe { Retained::from_raw(ptr as *mut NSMenu) } {
                    m.cancelTracking();
                }
            },
        );
    }
    dispatch2::DispatchQueue::main().exec_async(move || {
        if let (Some(menu), Some(item)) = (
            unsafe { Retained::from_raw(menu_send as *mut NSMenu) },
            item_send.and_then(|p| unsafe { Retained::from_raw(p as *mut NSStatusItem) }),
        ) {
            if debug {
                eprintln!("popping up context menu");
            }
            #[allow(deprecated)]
            item.popUpStatusItemMenu(&menu);
            if debug {
                eprintln!("context menu closed");
            }
        }
    });
    // Leak the target: the menu is released after tracking, the target must
    // outlive it.
    std::mem::forget(target);
}

// Target for the context menu's items: routes item clicks into the request queue.
define_class!(
    #[unsafe(super(objc2::runtime::NSObject))]
    #[ivars = MenuTargetIvars]
    struct MenuTargetObj;

    impl MenuTargetObj {
        #[unsafe(method(toggleItem:))]
        fn toggle_item(&self, sender: *mut objc2::runtime::AnyObject) {
            let tag: NSInteger = unsafe { msg_send![sender, tag] };
            let kind = match tag {
                0 => ItemKind::Net, 1 => ItemKind::Temp, 2 => ItemKind::Cpu,
                3 => ItemKind::Mem, 4 => ItemKind::Disk, _ => ItemKind::Battery,
            };
            self.ivars().state.menu_requests.borrow_mut().push(MenuRequest::Toggle(kind));
        }
        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: *mut objc2::runtime::AnyObject) {
            self.ivars().state.menu_requests.borrow_mut().push(MenuRequest::Settings);
        }
        #[unsafe(method(quit:))]
        fn quit(&self, _sender: *mut objc2::runtime::AnyObject) {
            self.ivars().state.menu_requests.borrow_mut().push(MenuRequest::Quit);
        }
    }
);

struct MenuTargetIvars {
    state: Rc<AppState>,
}

impl MenuTargetObj {
    fn new(state: Rc<AppState>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(MenuTargetIvars { state });
        unsafe { msg_send![super(this), init] }
    }
}

/// Toggle one status item's visibility (menu + settings share this).
fn toggle_item_visibility(cx: &mut App, state: &Rc<AppState>, kind: ItemKind) {
    let new_val = !state.settings.get().shown(kind);
    let s = state.settings.update(|s| s.set_shown(kind, new_val));
    persist_settings(state, &s);
    if let Some(items) = state.items.borrow_mut().as_mut() {
        items.set_visible(kind, new_val);
    }
    let _ = cx;
}

/// Apply a settings change: persist it and update what's live right now.
fn apply_settings(cx: &mut App, state: &Rc<AppState>, s: &settings::Settings) {
    persist_settings(state, s);
    if let Some(items) = state.items.borrow_mut().as_mut() {
        items.apply_visibility(s);
    }
    // Dismiss monitor follows the toggle: install/remove on each change is
    // cheap (one global monitor).
    let _ = cx;
}

/// Open (or focus) the settings window.
fn open_settings_window(cx: &mut App, state: &Rc<AppState>) {
    if let Some(handle) = state.settings_win.borrow().as_ref() {
        let handle = *handle;
        let _ = handle.update(cx, |_, window, _| window.activate_window());
        return;
    }
    // Centred on the main display (clear of the Dock).
    let (dw, dh) = cx
        .primary_display()
        .map(|d| (f64::from(d.bounds().size.width), f64::from(d.bounds().size.height)))
        .unwrap_or((1440.0, 900.0));
    let center = (((dw - 460.0) / 2.0).max(0.0), ((dh - 960.0) / 2.0).max(0.0));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(center.0 as f32), px(center.1 as f32)),
            size: size(px(460.0), px(880.0)),
        })),
        titlebar: Some(TitlebarOptions {
            title: Some("MacMonitoring 设置".into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        window_background: WindowBackgroundAppearance::Opaque,
        is_movable: true,
        is_resizable: false,
        ..WindowOptions::default()
    };
    let store = state.settings.clone();
    let state2 = state.clone();
    let apply: settings_ui::ApplyFn = std::sync::Arc::new(move |s: &settings::Settings, cx: &mut App| {
        apply_settings(cx, &state2, s);
    });
    let task = gpui_kit::open_window(options, cx, move |_window, cx| {
        cx.new(|_| settings_ui::SettingsView::new(store, apply))
    });
    let state3 = state.clone();
    cx.spawn(async move |_cx| {
        if let Ok((handle, _view)) = task.await {
            *state3.settings_win.borrow_mut() = Some(handle);
        }
    })
    .detach();
}

/// Write settings back to the SQLite `config` table.
fn persist_settings(state: &Rc<AppState>, s: &settings::Settings) {
    let hist = state.history.lock().unwrap();
    if let Some(conn) = hist.db() {
        settings::save(conn, s);
    }
}

/// Close the history window (if open) and forget its frame.
fn close_history_window(cx: &mut App, state: &Rc<AppState>) {
    if let Some((_, handle)) = state.history_win.borrow_mut().take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    *state.history_frame.borrow_mut() = None;
}

/// Close the open panel (and its history window), if any.
fn close_panel(cx: &mut App, state: &Rc<AppState>) {
    close_history_window(cx, state);
    if let Some((_, handle, _)) = state.panel.borrow_mut().take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    *state.panel_rect.borrow_mut() = None;
}

/// Another app coming to the front (Cmd-Tab, a click in another window…)
/// dismisses the dropdown and its history window, as menu bar apps do. Our
/// own windows never make us frontmost (accessory app, non-activating
/// panels), except the settings window — dismissing then is right too.
fn poll_frontmost(cx: &mut App, state: &Rc<AppState>) {
    use objc2_app_kit::NSWorkspace;
    // The hover self-check keeps its panel open whatever the user does.
    if HOVER_TEST_ON.load(Ordering::Relaxed) {
        return;
    }
    let Some(front) = NSWorkspace::sharedWorkspace().frontmostApplication() else { return };
    let pid = front.processIdentifier() as i32;
    let prev = state.frontmost.replace(pid);
    if prev != 0 && prev != pid && state.panel.borrow().is_some() {
        close_panel(cx, state);
    }
}

/// Open the big history window for the chart the pointer is dwelling on in
/// the open panel, placed beside the panel (left of it, like iStat).
fn poll_history_window(cx: &mut App, state: &Rc<AppState>) {
    // Which chart is being dwelt on?
    let (panel_kind, view) = {
        let open = state.panel.borrow().as_ref().map(|(k, _, v)| (*k, v.clone()));
        let Some(open) = open else { return };
        open
    };
    // Close when the pointer is neither on a panel chart nor inside the
    // history window (switching apps / clicking elsewhere included). Both
    // answers come from the *global* pointer position against the real
    // rects — hover events alone can go stale (a mouse-exit that never
    // arrives left the chart "hovered" and the window stuck open).
    let on_chart = pointer_on_panel_chart(cx, state, &view);
    let in_hist = mouse_in_history_window(state);
    if !on_chart && !in_hist {
        close_history_window(cx, state);
        return;
    }
    let Some((kind, small_y, _small_h)) = view.read(cx).take_open_request() else {
        return;
    };
    // Already open for another chart (or another position): reopen so it
    // follows the chart the pointer moved onto. Same chart + same spot:
    // keep it. A handle whose window is gone (closed some other way) is
    // treated as "not open" — otherwise it would block every reopen.
    // (Bind the taken handle first: a `RefMut` temporary in an `if let`
    // scrutinee lives until the block ends, and the "keep" branch below
    // re-borrows — that double borrow panicked and killed the poll task.)
    let existing = state.history_win.borrow_mut().take();
    if let Some((open_kind, handle)) = existing {
        let alive = handle.update(cx, |_, _, _| ()).is_ok();
        if alive && open_kind == kind && state.history_frame.borrow().is_some() {
            // Keep it; restore the handle we just took.
            *state.history_win.borrow_mut() = Some((open_kind, handle));
            return;
        }
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        *state.history_frame.borrow_mut() = None;
    }
    // Display geometry only (constant); the panel's position comes from its
    // real screen rect, not from re-deriving it from the status item — the
    // item moves when its text changes, the open panel doesn't.
    let Some((_, _, _, display_id, screen_h, origin_x, top_y)) =
        panel_anchor_for(state, panel_kind)
    else {
        return;
    };
    let Some((rect_x, rect_y, panel_w, panel_h)) = *state.panel_rect.borrow() else {
        return;
    };
    let panel_x = rect_x - origin_x;
    let panel_y = top_y - (rect_y + panel_h);
    // iStat's big graph is about this size — compact, beside the panel,
    // flush against its left edge (right edge if there's no room).
    let (hw, hh) = (560.0f64, 330.0f64);
    let x = if panel_x >= hw { panel_x - hw } else { panel_x + panel_w };
    // Align the big plot's top with the small chart's top, keeping the whole
    // window on screen.
    let want_y = panel_y + f64::from(small_y) - f64::from(panel::HISTORY_PLOT_TOP);
    let y = want_y.clamp(6.0, (screen_h - hh - 6.0).max(6.0));
    // AppKit global frame for the pointer hit test (display origin + local).
    *state.history_frame.borrow_mut() = Some((origin_x + x, top_y - y - hh, hw, hh));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(x as f32), px(y as f32)),
            size: size(px(hw as f32), px(hh as f32)),
        })),
        display_id: Some(DisplayId::new(display_id)),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Blurred,
        is_movable: false,
        is_resizable: false,
        ..WindowOptions::default()
    };
    let history = state.history.clone();
    let task = gpui_kit::open_window(options, cx, move |_window, cx| {
        cx.new(|_| HistoryWindow::new(kind, history))
    });
    let state2 = state.clone();
    cx.spawn(async move |_cx| {
        if let Ok((handle, _view)) = task.await {
            *state2.history_win.borrow_mut() = Some((kind, handle));
        }
    })
    .detach();
}

/// Is the pointer on one of the open panel's charts? By position: the
/// chart rects the panel last painted, in the panel's screen rect. If the
/// panel's hover state still says "inside" while the pointer is not, the
/// state is stale and gets cleared (and the readout with it).
fn pointer_on_panel_chart(cx: &mut App, state: &Rc<AppState>, view: &Entity<Panel>) -> bool {
    use objc2_app_kit::NSEvent;
    let hover_says_yes = view.read(cx).pointer_on_chart();
    // The self-check drives the hover state itself; the real pointer is
    // wherever the user left it.
    if HOVER_TEST_ON.load(Ordering::Relaxed) {
        return hover_says_yes;
    }
    let Some((rect_x, rect_y, rect_w, rect_h)) = *state.panel_rect.borrow() else {
        return hover_says_yes;
    };
    let _ = rect_w;
    let m = NSEvent::mouseLocation();
    let on_chart = view.read(cx).chart_rects().into_iter().any(|(x, y, w, h)| {
        let left = rect_x + f64::from(x);
        let top = rect_y + rect_h - f64::from(y);
        m.x >= left && m.x <= left + f64::from(w) && m.y >= top - f64::from(h) && m.y <= top
    });
    if hover_says_yes && !on_chart {
        view.update(cx, |p, cx| {
            p.pointer_left_charts();
            cx.notify();
        });
    }
    on_chart
}

/// Panel's (gpui-local x, y, width, display_id) relative to its display.
/// Is the pointer inside the history window's frame (AppKit coords)?
fn mouse_in_history_window(state: &Rc<AppState>) -> bool {
    use objc2_app_kit::NSEvent;
    // MACMON_HOVER_TEST drives the pointer-in-window answer itself (the real
    // cursor may be anywhere).
    if let Some(f) = hover_test_in_hist() {
        return f.load(Ordering::Relaxed);
    }
    let Some(mtm) = objc2::MainThreadMarker::new() else { return false };
    let open = state.history_win.borrow().as_ref().map(|(_, h)| *h);
    let Some(handle) = open else { return false };
    // The window handle's bounds aren't directly readable here; use the
    // last opened frame we stored.
    let frame = match state.history_frame.borrow().as_ref() {
        Some(f) => *f,
        None => return false,
    };
    let _ = (mtm, handle);
    let m = NSEvent::mouseLocation();
    let (x, y, w, h) = frame;
    m.x >= x && m.x <= x + w && m.y >= y && m.y <= y + h
}

/// Panel's (gpui x, y, width, display_id, screen_h, display origin x, top y).
fn panel_anchor_for(
    state: &Rc<AppState>,
    kind: PanelKind,
) -> Option<(f64, f64, f64, u64, f64, f64, f64)> {
    // Reuse the status-item anchor: the panel was placed under it.
    let item_kind = match kind {
        PanelKind::Network => ItemKind::Net,
        PanelKind::Sensors => ItemKind::Temp,
        PanelKind::Cpu => ItemKind::Cpu,
        PanelKind::Memory => ItemKind::Mem,
        PanelKind::Disk => ItemKind::Disk,
        PanelKind::Battery => ItemKind::Battery,
    };
    let mut borrow = state.items.borrow_mut();
    let anchor = borrow.as_mut().and_then(|items| items.panel_anchor(item_kind))?;
    let panel_w = PANEL_W.min(anchor.screen_w - 16.0);
    let gx = (anchor.local_x - panel_w / 2.0).clamp(8.0, (anchor.screen_w - panel_w - 8.0).max(8.0));
    let gy = (anchor.local_y + 6.0).clamp(8.0, (anchor.screen_h - PANEL_H - 8.0).max(8.0));
    Some((gx, gy, panel_w, anchor.display_id, anchor.screen_h, anchor.origin_x, anchor.top_y))
}

/// Watch mouse-downs system-wide; if one lands outside the open panel, close it.
fn install_dismiss_monitor(state: Rc<AppState>, app: gpui::AsyncApp) {
    use block2::RcBlock;
    use objc2_app_kit::{NSEvent, NSEventMask};
    use std::ptr::NonNull;

    let handler = RcBlock::new(move |_event: NonNull<NSEvent>| {
        let Some((x, y, w, h)) = *state.panel_rect.borrow() else {
            return;
        };
        let m = NSEvent::mouseLocation();
        let inside = m.x >= x && m.x <= x + w && m.y >= y && m.y <= y + h;
        if !inside {
            let st = state.clone();
            let _ = app.update(move |cx| close_panel(cx, &st));
        }
    });
    let mask =
        NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
    // The observer token stays valid for the app's lifetime.
    // Safe: the handler block carries its own safety contract via types.
    let observer = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &handler);
    std::mem::forget(observer);
}

/// Toggle (or switch) the panel for a metric.
fn toggle_panel(cx: &mut App, state: &Rc<AppState>, kind: PanelKind) {
    // Close if a panel is open; a click on the same item just toggles it off.
    let open_kind = state.panel.borrow().as_ref().map(|(k, _, _)| *k);
    if let Some(open_kind) = open_kind {
        close_panel(cx, state);
        if open_kind == kind {
            return;
        }
    }

    let item_kind = match kind {
        PanelKind::Network => ItemKind::Net,
        PanelKind::Sensors => ItemKind::Temp,
        PanelKind::Cpu => ItemKind::Cpu,
        PanelKind::Memory => ItemKind::Mem,
        PanelKind::Disk => ItemKind::Disk,
        PanelKind::Battery => ItemKind::Battery,
    };
    let anchor = {
        let mut borrow = state.items.borrow_mut();
        borrow.as_mut().and_then(|items| items.panel_anchor(item_kind))
    };
    let Some(anchor) = anchor else {
        return;
    };
    let gap = 6.0;

    // gpui window origins are top-left, y-down, relative to the display they
    // open on, which is the display the status item lives on.
    let panel_w = PANEL_W.min(anchor.screen_w - 16.0);
    let panel_h = PANEL_H.min(anchor.screen_h - 16.0);
    let gpui_x = (anchor.local_x - panel_w / 2.0).clamp(8.0, (anchor.screen_w - panel_w - 8.0).max(8.0));
    let gpui_y = (anchor.local_y + gap).clamp(8.0, (anchor.screen_h - panel_h - 8.0).max(8.0));

    // The same rect in AppKit global coords (y-up) for the dismiss hit test.
    let rect_x = anchor.origin_x + gpui_x;
    let rect_y = anchor.top_y - gpui_y - panel_h;
    *state.panel_rect.borrow_mut() = Some((rect_x, rect_y, panel_w, panel_h));

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(gpui_x as f32), px(gpui_y as f32)),
            size: size(px(panel_w as f32), px(panel_h as f32)),
        })),
        display_id: Some(DisplayId::new(anchor.display_id)),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        window_background: WindowBackgroundAppearance::Blurred,
        is_movable: false,
        is_resizable: false,
        ..WindowOptions::default()
    };

    let history = state.history.clone();
    let task = gpui_kit::open_window(options, cx, move |_window, cx| {
        cx.new(|_| Panel::new(kind, history))
    });

    let state2 = state.clone();
    cx.spawn(async move |_cx| {
        if let Ok((handle, view)) = task.await {
            *state2.panel.borrow_mut() = Some((kind, handle, view));
        }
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
        let interesting = key.starts_with('T')
            || key.starts_with("F0")
            || key.starts_with('P');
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
