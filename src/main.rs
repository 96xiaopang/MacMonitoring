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

use std::cell::RefCell;
use std::rc::Rc;

use objc2::define_class;
use objc2::DefinedClass;
use objc2::msg_send;
use objc2::AnyThread;

use objc2::rc::Retained;
use objc2_foundation::NSInteger;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui_kit::*;

use history::History;
use panel::{ChartKind, HistoryWindow, Panel, PanelKind};
use status_item::{ItemKind, StatusItemGroup};
use settings::SettingsStore;

const PANEL_W: f64 = 340.0;
const PANEL_H: f64 = 620.0;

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
        });

        // Long-term history: open the SQLite store and read back buckets.
        {
            let mut hist = state.history.lock().unwrap();
            hist.open_db();
            if let Some(conn) = hist.db() {
                let loaded = settings::load(conn);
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
            let async_menu = async_app.clone();
            let on_menu: Rc<dyn Fn(ItemKind, f64, f64)> = Rc::new(move |kind, x, y| {
                let state = state_menu.clone();
                let app = async_menu.clone();
                let _ = app.update(move |cx| show_context_menu(cx, &state, kind, x, y));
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
                    // nettop spawns a process; run it off the main thread.
                    let per_net = cx
                        .background_executor()
                        .spawn(async { sensors::network::nettop_per_proc() })
                        .await;
                    let per_net_len = per_net.len();
                    let sample = sampler.sample(per_net);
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

        // Poll for chart dwell (hover ≥ 0.6 s) and open/close the history
        // window — iStat's "hover a graph to unfold it" behaviour.
        cx.spawn({
            let state = state.clone();
            async move |cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(120)).await;
                    let _ = cx.update(|cx| poll_history_window(cx, &state));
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

/// Right-click menu on a status item: per-icon show toggles, settings, quit.
fn show_context_menu(cx: &mut App, state: &Rc<AppState>, _kind: ItemKind, x: f64, y: f64) {
    use objc2::sel;
    use objc2::MainThreadOnly;
    use objc2_app_kit::{NSMenu, NSMenuItem, NSControlStateValueOn};
    use objc2_foundation::{NSAutoreleasePool, NSPoint, NSString};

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

    // Target that routes clicks back into Rust (toggle / settings / quit).
    let target = MenuTargetObj::new(state.clone(), cx.to_async());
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

    // Pop up at the click (window-local coords; NSMenu tracks synchronously).
    let _ = menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(x, y), None);
    // Leak the target: the menu is released after tracking, the target must
    // outlive it.
    std::mem::forget(target);
}

/// Target for the context menu's items.
struct MenuTarget {
    state: Rc<AppState>,
    app: gpui::AsyncApp,
}

define_class!(
    #[unsafe(super(objc2::runtime::NSObject))]
    #[ivars = MenuTargetIvars]
    struct MenuTargetObj;

    impl MenuTargetObj {
        #[unsafe(method(toggleItem:))]
        fn toggle_item(&self, sender: *mut objc2::runtime::AnyObject) {
            let s = self.ivars();
            let tag: NSInteger = unsafe { msg_send![sender, tag] };
            let kind = match tag {
                0 => ItemKind::Net, 1 => ItemKind::Temp, 2 => ItemKind::Cpu,
                3 => ItemKind::Mem, 4 => ItemKind::Disk, _ => ItemKind::Battery,
            };
            let st = s.state.clone();
            let app = s.app.clone();
            let _ = app.update(move |cx| toggle_item_visibility(cx, &st, kind));
        }
        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: *mut objc2::runtime::AnyObject) {
            let s = self.ivars();
            let st = s.state.clone();
            let app = s.app.clone();
            let _ = app.update(move |cx| open_settings_window(cx, &st));
        }
        #[unsafe(method(quit:))]
        fn quit(&self, _sender: *mut objc2::runtime::AnyObject) {
            std::process::exit(0);
        }
    }
);

struct MenuTargetIvars {
    state: Rc<AppState>,
    app: gpui::AsyncApp,
}

impl MenuTargetObj {
    fn new(state: Rc<AppState>, app: gpui::AsyncApp) -> Retained<Self> {
        let this = Self::alloc().set_ivars(MenuTargetIvars { state, app });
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
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(200.0), px(200.0)),
            size: size(px(460.0), px(640.0)),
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

/// Close the open panel (and its history window), if any.
fn close_panel(cx: &mut App, state: &Rc<AppState>) {
    if let Some((_, handle)) = state.history_win.borrow_mut().take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    if let Some((_, handle, _)) = state.panel.borrow_mut().take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    *state.panel_rect.borrow_mut() = None;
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
    // history window itself (switching apps / clicking elsewhere included).
    let on_chart = view.read(cx).pointer_on_chart();
    let in_hist = mouse_in_history_window(state);
    if !on_chart && !in_hist {
        if let Some((_, handle)) = state.history_win.borrow_mut().take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
        return;
    }
    let Some((kind, small_y, _small_h)) = view.read(cx).take_open_request() else {
        return;
    };
    // Already open for another chart (or another position): reopen so it
    // follows the chart the pointer moved onto. Same chart + same spot:
    // keep it.
    if let Some((open_kind, handle)) = state.history_win.borrow_mut().take() {
        if open_kind == kind && state.history_frame.borrow().is_some() {
            // Keep it; restore the handle we just took.
            *state.history_win.borrow_mut() = Some((open_kind, handle));
            return;
        }
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        *state.history_frame.borrow_mut() = None;
    }
    let Some((panel_x, panel_y, panel_w, display_id, screen_h, origin_x, top_y)) =
        panel_anchor_for(state, panel_kind)
    else {
        return;
    };
    // iStat's big graph is about this size — compact, beside the panel.
    let (hw, hh) = (560.0f64, 330.0f64);
    let x = if panel_x >= hw + 24.0 { panel_x - hw } else { panel_x + panel_w };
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

/// Panel's (gpui-local x, y, width, display_id) relative to its display.
/// Is the pointer inside the history window's frame (AppKit coords)?
fn mouse_in_history_window(state: &Rc<AppState>) -> bool {
    use objc2_app_kit::NSEvent;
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
    let list = procs.sample(1.0);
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
