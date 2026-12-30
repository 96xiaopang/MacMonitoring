//! The application model: all app-wide state (history store, status items,
//! the open panel / history / settings windows, settings) and every
//! operation on it.
//!
//! `main.rs` only bootstraps the process; `diag.rs` holds the env-var driven
//! self-checks. Everything here runs on the main thread inside gpui's `App`.
//!
//! Ownership (per the gpui-kit coding guide):
//! - long-running work (sampling, polling, public IP) is owned by `AppState`
//!   through stored `Task` handles — dropping them would cancel it;
//! - the sampling and poll loops sleep on timers *and* a wake-up channel, so
//!   an idle app does not spin (no 120 ms polling when nothing is open);
//! - views are repainted with `cx.notify()` on their own `Entity`; nothing
//!   calls `window.refresh()` from the tick.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::channel::mpsc::{unbounded, UnboundedSender};
use gpui_kit::*;
use objc2::rc::Retained;
use objc2::{define_class, msg_send, AnyThread, DefinedClass};
use objc2_app_kit::NSStatusItem;
use objc2_foundation::NSInteger;

use crate::history::History;
use crate::panel::{self, ChartKind, HistoryWindow, Panel, PanelKind};
use crate::settings::{self, Settings, SettingsStore};
use crate::settings_ui;
use crate::status_item::{ItemKind, StatusItemGroup};

const PANEL_W: f64 = 340.0;
const PANEL_H: f64 = 620.0;

/// The open dropdown panel.
struct OpenPanel {
    kind: PanelKind,
    handle: AnyWindowHandle,
    view: Entity<Panel>,
}

/// The iStat-style big history window (opened by hovering a panel chart).
struct OpenHistory {
    kind: ChartKind,
    handle: AnyWindowHandle,
    view: Entity<HistoryWindow>,
}

/// A request from the (modal) context menu. Menu actions run inside AppKit's
/// tracking loop, outside any gpui update, so they only enqueue; the poll
/// task drains the queue inside `App::update`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum MenuRequest {
    Toggle(ItemKind),
    Settings,
    Quit,
}

pub struct AppState {
    /// Live series + SQLite store, shared with the windows.
    history: Arc<Mutex<History>>,
    items: RefCell<Option<StatusItemGroup>>,
    panel: RefCell<Option<OpenPanel>>,
    /// Open panel's frame in AppKit global coords (x, y-bottom, w, h), for
    /// the click-outside dismiss hit test and for placing the history window.
    panel_rect: RefCell<Option<(f64, f64, f64, f64)>>,
    history_win: RefCell<Option<OpenHistory>>,
    /// History window frame in AppKit global coords (x, y-bottom, w, h).
    history_frame: RefCell<Option<(f64, f64, f64, f64)>>,
    settings: SettingsStore,
    settings_win: RefCell<Option<AnyWindowHandle>>,
    menu_requests: RefCell<Vec<MenuRequest>>,
    /// pid of the frontmost app at the previous poll (0 = unknown).
    frontmost: Cell<i32>,
    /// Task handles owned by the model (sampling loop, poll loop, public IP
    /// lookup). Dropping them cancels the work, so they are never dropped.
    tasks: RefCell<Vec<Task<()>>>,
    /// Wakes the sampling loop early (a panel needs data right now).
    tick_tx: UnboundedSender<()>,
    tick_rx: RefCell<Option<futures::channel::mpsc::UnboundedReceiver<()>>>,
    /// Wakes the poll loop early (a menu request was queued, a panel opened).
    poll_tx: UnboundedSender<()>,
    poll_rx: RefCell<Option<futures::channel::mpsc::UnboundedReceiver<()>>>,
    /// Self-check hooks (MACMON_HOVER_TEST): the test drives the hover state
    /// itself and answers the pointer hit tests, since the real cursor is
    /// wherever the user left it.
    hover_test: Cell<bool>,
    hover_test_in_hist: Cell<bool>,
    /// Self-check override for "pointer is on a chart" (None = real pointer).
    hover_test_pt: Cell<Option<bool>>,
}

impl AppState {
    pub fn new() -> Rc<Self> {
        let (tick_tx, tick_rx) = unbounded();
        let (poll_tx, poll_rx) = unbounded();
        Rc::new(Self {
            history: Arc::new(Mutex::new(History::default())),
            items: RefCell::new(None),
            panel: RefCell::new(None),
            panel_rect: RefCell::new(None),
            history_win: RefCell::new(None),
            history_frame: RefCell::new(None),
            settings: SettingsStore::new(),
            settings_win: RefCell::new(None),
            menu_requests: RefCell::new(Vec::new()),
            frontmost: Cell::new(0),
            tasks: RefCell::new(Vec::new()),
            tick_tx,
            tick_rx: RefCell::new(Some(tick_rx)),
            poll_tx,
            poll_rx: RefCell::new(Some(poll_rx)),
            hover_test: Cell::new(false),
            hover_test_in_hist: Cell::new(false),
            hover_test_pt: Cell::new(None),
        })
    }

    /// Open the SQLite history, load persisted settings, create the status
    /// items, and start the background loops. Called once at startup.
    pub fn start(self: &Rc<Self>, cx: &mut App) {
        // Long-term history: open the SQLite store and read back buckets.
        {
            let mut hist = self.history.lock().unwrap();
            hist.open_db();
            if let Some(conn) = hist.db() {
                let mut loaded = settings::load(conn);
                // The login item is the system's truth, not ours.
                loaded.launch_at_login = settings::launch_at_login_registered();
                *self.settings.0.lock().unwrap() = loaded;
            }
        }

        self.install_items(cx);
        self.install_dismiss_monitor(cx);
        self.start_services(cx);
    }

    // ----- background work -----

    /// Owned long-running tasks. Handles stay in `self.tasks`; the loop
    /// futures hold only clones of the wake-up senders, never `AppState`
    /// itself beyond the `Rc` they need for state access.
    fn start_services(self: &Rc<Self>, cx: &mut App) {
        // Public IP lookup at startup, then every 10 minutes.
        let ip_task = cx.spawn(async move |cx| loop {
            let ip = cx
                .background_executor()
                .spawn(async { crate::sensors::network::fetch_public_ip() })
                .await;
            if let Some(p) = ip {
                let cell = panel::public_ip_cell();
                *cell.lock().unwrap() = Some(p);
            }
            cx.background_executor().timer(Duration::from_secs(600)).await;
        });
        self.tasks.borrow_mut().push(ip_task);

        // Sampling loop: one sample per interval, woken early on a channel
        // when a panel opens.
        let state = self.clone();
        let mut tick_rx = self.tick_rx.borrow_mut().take().expect("services started once");
        let sample_task = cx.spawn(async move |cx| {
            use futures::future::{select, Either};
            use futures::StreamExt;
            let mut sampler = crate::sensors::Sampler::new();
            let mut tick: u32 = 0;
            loop {
                state.sample_once(cx, &mut sampler, &mut tick).await;
                // ~2 s, or until someone asks for a tick right now.
                let timer = cx.background_executor().timer(Duration::from_secs(2));
                futures::pin_mut!(timer);
                if let Either::Right(_) = select(timer, tick_rx.next()).await {
                    loop {
                        match tick_rx.try_recv() {
                            Ok(()) => continue,
                            _ => break,
                        }
                    }
                }
            }
        });
        self.tasks.borrow_mut().push(sample_task);

        // Poll loop: pending menu requests, app switches, and the chart
        // hover → history window state machine. 120 ms while a panel is
        // open; otherwise it sleeps until the wake-up channel fires.
        let state = self.clone();
        let mut poll_rx = self.poll_rx.borrow_mut().take().expect("services started once");
        let poll_task = cx.spawn(async move |cx| {
            use futures::future::{select, Either};
            use futures::StreamExt;
            loop {
                let busy = state.panel.borrow().is_some();
                let timer = cx
                    .background_executor()
                    .timer(Duration::from_millis(if busy { 120 } else { 2000 }));
                futures::pin_mut!(timer);
                if let Either::Right(_) = select(timer, poll_rx.next()).await {
                    loop {
                        match poll_rx.try_recv() {
                            Ok(()) => continue,
                            _ => break,
                        }
                    }
                }
                let _ = cx.update(|cx| state.poll(cx));
            }
        });
        self.tasks.borrow_mut().push(poll_task);
    }

    /// One sampling tick: read the sensors, append to the history, refresh
    /// the menu bar icons, notify the open windows.
    async fn sample_once(&self, cx: &mut AsyncApp, sampler: &mut crate::sensors::Sampler, tick: &mut u32) {
        let open = self.panel.borrow().as_ref().map(|p| p.kind);
        // Per-process data is only shown in panels: the process scan runs
        // while one of those panels is open, nettop (a subprocess) only while
        // the network panel is. Idle, the tick is just the cheap counters.
        let want_procs = matches!(
            open,
            Some(PanelKind::Cpu | PanelKind::Memory | PanelKind::Disk | PanelKind::Network)
        );
        let per_net = if open == Some(PanelKind::Network) {
            cx.background_executor()
                .spawn(async { crate::sensors::network::nettop_per_proc() })
                .await
        } else {
            std::collections::HashMap::new()
        };
        let per_net_len = per_net.len();
        let t0 = std::time::Instant::now();
        // Slow readers (SMC temperatures/fans/power, GPU) every 3rd tick
        // when idle (≈6 s), every tick while a panel is showing them.
        *tick = tick.wrapping_add(1);
        let slow = open.is_some() || *tick % 3 == 0;
        let sample = sampler.sample(per_net, want_procs, slow);
        let t_sample = t0.elapsed();
        let t1 = std::time::Instant::now();
        {
            let mut hist = self.history.lock().unwrap();
            hist.push(&sample);
            if let Some(items) = self.items.borrow_mut().as_mut() {
                items.update(&hist);
            }
        }
        let t_items = t1.elapsed();
        if std::env::var("MACMON_DEBUG").is_ok() {
            eprintln!(
                "tick: sample {}µs (procs={want_procs} slow={slow}) history+items {}µs; net_pids={per_net_len} ifaces={} net=(rx {:.1} KB/s, tx {:.1} KB/s)",
                t_sample.as_micros(),
                t_items.as_micros(),
                sample.ifaces.len(),
                sample.net.rx / 1e3,
                sample.net.tx / 1e3
            );
        }
        let _ = cx.update(|cx| self.notify_open_windows(cx));
    }

    /// Re-render the open panel / history window from their fresh state
    /// (`cx.notify()` on the view's own entity — the window repaints only
    /// the view that changed).
    fn notify_open_windows(&self, cx: &mut App) {
        if let Some(view) = self.panel_view() {
            let _ = view.update(cx, |_, cx| cx.notify());
        }
        if let Some(view) = self.history_view() {
            let _ = view.update(cx, |_, cx| cx.notify());
        }
    }

    /// Ask the sampling loop for a tick now (called right after a panel opens
    /// so it doesn't first draw from an idle tick with no process data).
    pub fn kick_sampler(&self) {
        let _ = self.tick_tx.unbounded_send(());
    }

    fn kick_poll(&self) {
        let _ = self.poll_tx.unbounded_send(());
    }

    // ----- status items -----

    fn install_items(self: &Rc<Self>, cx: &mut App) {
        let async_app = cx.to_async();
        let state_for_click = self.clone();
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
            let _ = app.update(move |cx| state.toggle_panel(cx, panel_kind));
        });
        let Some(mtm) = objc2::MainThreadMarker::new() else {
            eprintln!("must run on the main thread");
            std::process::exit(1);
        };
        let state_menu = self.clone();
        let on_menu: Rc<dyn Fn(ItemKind)> = Rc::new(move |kind| state_menu.show_context_menu(kind));
        match StatusItemGroup::install(on_click, on_menu, mtm) {
            Some(group) => {
                *self.items.borrow_mut() = Some(group);
                let s = self.settings.get();
                if let Some(items) = self.items.borrow_mut().as_mut() {
                    items.apply_visibility(&s);
                }
            }
            None => {
                eprintln!("failed to create status items");
                std::process::exit(1);
            }
        }
    }

    /// Toggle one status item's visibility (menu + settings share this).
    fn toggle_item_visibility(&self, cx: &mut App, kind: ItemKind) {
        let new_val = !self.settings.get().shown(kind);
        let s = self.settings.update(|s| s.set_shown(kind, new_val));
        self.apply_settings(cx, &s);
    }

    /// Apply a settings change: persist it and update what's live right now.
    fn apply_settings(&self, cx: &mut App, s: &Settings) {
        self.persist_settings(s);
        if let Some(items) = self.items.borrow_mut().as_mut() {
            items.apply_visibility(s);
        }
        let _ = cx;
    }

    /// Write settings back to the SQLite `config` table.
    fn persist_settings(&self, s: &Settings) {
        let hist = self.history.lock().unwrap();
        if let Some(conn) = hist.db() {
            settings::save(conn, s);
        }
    }

    // ----- context menu -----

    pub(crate) fn queue_menu(&self, req: MenuRequest) {
        self.menu_requests.borrow_mut().push(req);
        self.kick_poll();
    }

    /// Right-click menu on a status item: per-icon show toggles, settings,
    /// quit. Runs entirely outside gpui's update: the menu tracks modally,
    /// and gpui timers would otherwise re-enter `App::update` while it does.
    pub fn show_context_menu(self: &Rc<Self>, kind: ItemKind) {
        use objc2::sel;
        use objc2::MainThreadOnly;
        use objc2_app_kit::{NSControlStateValueOn, NSMenu, NSMenuItem};
        use objc2_foundation::{NSAutoreleasePool, NSString};

        let _pool = unsafe { NSAutoreleasePool::new() };
        let mtm = objc2::MainThreadMarker::new().expect("main thread");
        let settings = self.settings.get();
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

        // Target that routes clicks back into Rust via the request queue.
        let target = MenuTargetObj::new(self.clone());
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

        // Hand the menu to the status item: AppKit positions it under the
        // item and highlights the button while it tracks — the same as any
        // other menu bar item's menu. `popUpStatusItemMenu:` is deprecated in
        // favour of `menu`, but setting `menu` swallows the button's click
        // action, which the left-click panel needs; this is the standard way
        // around that.
        let item = self.items.borrow().as_ref().and_then(|g| g.item(kind));
        let item_send = item.as_ref().map(|i| Retained::into_raw(i.clone()) as usize);
        // ObjC objects aren't Send: move the menu as a raw pointer and
        // rebuild it on the main queue (== main thread), on the next run-loop
        // turn, strictly outside any `App::update`.
        let menu_ptr = Retained::into_raw(menu);
        let menu_send = menu_ptr as usize;
        let debug = std::env::var("MACMON_DEBUG").is_ok();
        let cancel_after = std::env::var("MACMON_MENU_CANCEL")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(Duration::from_secs);
        if let Some(d) = cancel_after {
            // Debug aid: the menu tracks modally, so cancel it from a timer.
            // The timer owns a reference, so the menu outlives however it was
            // shown.
            let extra = unsafe { Retained::retain(menu_ptr) };
            let ptr = extra.map(|m| Retained::into_raw(m) as usize).unwrap_or(0);
            let _ = dispatch2::DispatchQueue::main().after(dispatch2::DispatchTime::try_from(d).unwrap(), move || {
                if let Some(m) = unsafe { Retained::from_raw(ptr as *mut NSMenu) } {
                    m.cancelTracking();
                }
            });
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
        // Leak the target: the menu is released after tracking, the target
        // must outlive it.
        std::mem::forget(target);
    }

    /// Run requests queued by the modal context menu.
    fn drain_menu_requests(self: &Rc<Self>, cx: &mut App) {
        let reqs: Vec<MenuRequest> = std::mem::take(&mut *self.menu_requests.borrow_mut());
        if std::env::var("MACMON_DEBUG").is_ok() && !reqs.is_empty() {
            eprintln!("menu requests: {reqs:?}");
        }
        for r in reqs {
            match r {
                MenuRequest::Toggle(kind) => self.toggle_item_visibility(cx, kind),
                MenuRequest::Settings => self.open_settings_window(cx),
                MenuRequest::Quit => std::process::exit(0),
            }
        }
    }

    // ----- windows -----

    /// Open (or focus) the settings window.
    fn open_settings_window(self: &Rc<Self>, cx: &mut App) {
        if let Some(handle) = self.settings_win.borrow().as_ref() {
            let handle = *handle;
            if handle.update(cx, |_, window, _| window.activate_window()).is_err() {
                *self.settings_win.borrow_mut() = None;
            } else {
                return;
            }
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
        let store = self.settings.clone();
        let state2 = self.clone();
        let apply: settings_ui::ApplyFn =
            Arc::new(move |s: &Settings, cx: &mut App| state2.apply_settings(cx, s));
        let task = gpui_kit::open_window(options, cx, move |_window, cx| {
            cx.new(|_| settings_ui::SettingsView::new(store, apply))
        });
        let state3 = self.clone();
        cx.spawn(async move |cx| {
            if let Ok((handle, _view)) = task.await {
                *state3.settings_win.borrow_mut() = Some(handle);
                state3.kick_poll();
            }
            let _ = &cx;
        })
        .detach();
    }

    /// Close the history window (if open) and forget its frame.
    fn close_history_window(&self, cx: &mut App) {
        if let Some(h) = self.history_win.borrow_mut().take() {
            let _ = h.handle.update(cx, |_, window, _| window.remove_window());
        }
        *self.history_frame.borrow_mut() = None;
    }

    /// Close the open panel (and its history window), if any.
    pub fn close_panel(&self, cx: &mut App) {
        self.close_history_window(cx);
        if let Some(p) = self.panel.borrow_mut().take() {
            let _ = p.handle.update(cx, |_, window, _| window.remove_window());
        }
        *self.panel_rect.borrow_mut() = None;
    }

    /// Toggle (or switch) the panel for a metric.
    pub fn toggle_panel(self: &Rc<Self>, cx: &mut App, kind: PanelKind) {
        // Close if a panel is open; a click on the same item just toggles it off.
        let open_kind = self.panel.borrow().as_ref().map(|p| p.kind);
        if let Some(open_kind) = open_kind {
            self.close_panel(cx);
            if open_kind == kind {
                return;
            }
        }

        let item_kind = item_kind_of(kind);
        let anchor = {
            let mut borrow = self.items.borrow_mut();
            borrow.as_mut().and_then(|items| items.panel_anchor(item_kind))
        };
        let Some(anchor) = anchor else {
            return;
        };
        let gap = 6.0;

        // gpui window origins are top-left, y-down, relative to the display
        // they open on, which is the display the status item lives on.
        let panel_w = PANEL_W.min(anchor.screen_w - 16.0);
        let panel_h = PANEL_H.min(anchor.screen_h - 16.0);
        let gpui_x =
            (anchor.local_x - panel_w / 2.0).clamp(8.0, (anchor.screen_w - panel_w - 8.0).max(8.0));
        let gpui_y = (anchor.local_y + gap).clamp(8.0, (anchor.screen_h - panel_h - 8.0).max(8.0));

        // The same rect in AppKit global coords (y-up) for the dismiss hit
        // test and for placing the history window beside the panel.
        let rect_x = anchor.origin_x + gpui_x;
        let rect_y = anchor.top_y - gpui_y - panel_h;
        *self.panel_rect.borrow_mut() = Some((rect_x, rect_y, panel_w, panel_h));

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

        let history = self.history.clone();
        let task = gpui_kit::open_window(options, cx, move |_window, cx| {
            cx.new(|_| Panel::new(kind, history))
        });

        let state2 = self.clone();
        cx.spawn(async move |cx| {
            if let Ok((handle, view)) = task.await {
                *state2.panel.borrow_mut() = Some(OpenPanel { kind, handle, view });
                // The panel first draws from the last idle tick, which has no
                // process data (and no nettop baseline): sample right now,
                // and once more shortly after so per-process rates have a
                // delta to diff against.
                state2.kick_sampler();
                state2.kick_poll();
                cx.background_executor().timer(Duration::from_millis(500)).await;
                state2.kick_sampler();
            }
        })
        .detach();
    }

    // ----- polling -----

    /// One poll step: menu requests, app switches, and the chart hover →
    /// history window state machine.
    fn poll(self: &Rc<Self>, cx: &mut App) {
        self.drain_menu_requests(cx);
        if self.panel.borrow().is_none() {
            // Nothing open: only menu requests matter (drained above).
            self.frontmost.set(0);
            return;
        }
        self.poll_frontmost(cx);
        self.poll_history_window(cx);
    }

    /// Another app coming to the front (Cmd-Tab, a click in another window…)
    /// dismisses the dropdown and its history window, as menu bar apps do. Our
    /// own windows never make us frontmost (accessory app, non-activating
    /// panels), except the settings window — dismissing then is right too.
    fn poll_frontmost(&self, cx: &mut App) {
        use objc2_app_kit::NSWorkspace;
        if self.hover_test.get() {
            return;
        }
        let Some(front) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
            return;
        };
        let pid = front.processIdentifier() as i32;
        let prev = self.frontmost.replace(pid);
        if prev != 0 && prev != pid && self.panel.borrow().is_some() {
            self.close_panel(cx);
        }
    }

    /// Open the big history window for the chart the pointer is dwelling on
    /// in the open panel, placed beside the panel (left of it, like iStat).
    fn poll_history_window(self: &Rc<Self>, cx: &mut App) {
        let Some(view) = self.panel_view() else { return };
        // Close when the pointer is neither on a panel chart nor inside the
        // history window. Both answers come from the *global* pointer
        // position against the real rects — hover events alone can go stale
        // (a mouse-exit that never arrives left the chart "hovered" and the
        // window stuck open).
        let on_chart = self.pointer_on_panel_chart(cx, &view);
        let in_hist = self.mouse_in_history_window();
        if !on_chart && !in_hist {
            self.close_history_window(cx);
            return;
        }
        let Some((kind, small_y, _small_h)) = view.read(cx).take_open_request() else {
            return;
        };
        // Already open for another chart: reopen so it follows the chart the
        // pointer moved onto. Same chart: keep it. A handle whose window is
        // gone (closed some other way) is treated as "not open" — otherwise
        // it would block every reopen.
        let existing = self.history_win.borrow_mut().take();
        if let Some(h) = existing {
            let alive = h.handle.update(cx, |_, _, _| ()).is_ok();
            let same = alive && h.kind == kind && self.history_frame.borrow().is_some();
            if same {
                // Keep it; put the whole record back.
                *self.history_win.borrow_mut() = Some(h);
                return;
            }
            let _ = h.handle.update(cx, |_, window, _| window.remove_window());
            *self.history_frame.borrow_mut() = None;
        }
        self.open_history_window(cx, kind, small_y);
    }

    fn open_history_window(self: &Rc<Self>, cx: &mut App, kind: ChartKind, small_y: f32) {
        // Display geometry only (constant); the panel's position comes from
        // its real screen rect, not from re-deriving it from the status item —
        // the item moves when its text changes, the open panel doesn't.
        let Some(kind_panel) = self.panel.borrow().as_ref().map(|p| p.kind) else {
            return;
        };
        let Some((_, _, _, display_id, screen_h, origin_x, top_y)) =
            self.panel_geometry(kind_panel)
        else {
            return;
        };
        let Some((rect_x, rect_y, panel_w, panel_h)) = *self.panel_rect.borrow() else {
            return;
        };
        let panel_x = rect_x - origin_x;
        let panel_y = top_y - (rect_y + panel_h);
        // iStat's big graph is about this size — compact, beside the panel,
        // flush against its left edge (right edge if there's no room).
        let (hw, hh) = (560.0f64, 330.0f64);
        let x = if panel_x >= hw { panel_x - hw } else { panel_x + panel_w };
        // Align the big plot's top with the small chart's top, keeping the
        // whole window on screen.
        let want_y = panel_y + f64::from(small_y) - f64::from(panel::HISTORY_PLOT_TOP);
        let y = want_y.clamp(6.0, (screen_h - hh - 6.0).max(6.0));
        // AppKit global frame for the pointer hit test (display origin + local).
        *self.history_frame.borrow_mut() = Some((origin_x + x, top_y - y - hh, hw, hh));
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
        let history = self.history.clone();
        let task = gpui_kit::open_window(options, cx, move |_window, cx| {
            cx.new(|_| HistoryWindow::new(kind, history))
        });
        let state2 = self.clone();
        cx.spawn(async move |_cx| {
            if let Ok((handle, view)) = task.await {
                *state2.history_win.borrow_mut() = Some(OpenHistory { kind, handle, view });
            }
        })
        .detach();
    }

    /// Is the pointer on one of the open panel's charts? By position: the
    /// chart rects the panel last painted, in the panel's screen rect. If the
    /// panel's hover state still says "inside" while the pointer is not, the
    /// state is stale and gets cleared (and the readout with it).
    fn pointer_on_panel_chart(&self, cx: &mut App, view: &Entity<Panel>) -> bool {
        use objc2_app_kit::NSEvent;
        let hover_says_yes = view.read(cx).pointer_on_chart();
        let on_chart = if let Some(v) = self.hover_test_pt.get() {
            v
        } else if self.hover_test.get() {
            // Self-check: the test drives the hover state itself.
            hover_says_yes
        } else {
            let Some((rect_x, rect_y, _w, rect_h)) = *self.panel_rect.borrow() else {
                return hover_says_yes;
            };
            let m = NSEvent::mouseLocation();
            view.read(cx).chart_rects().into_iter().any(|(x, y, w, h)| {
                let left = rect_x + f64::from(x);
                let top = rect_y + rect_h - f64::from(y);
                m.x >= left && m.x <= left + f64::from(w) && m.y >= top - f64::from(h) && m.y <= top
            })
        };
        if hover_says_yes && !on_chart {
            view.update(cx, |p, cx| {
                p.pointer_left_charts();
                cx.notify();
            });
        }
        on_chart
    }

    /// Is the pointer inside the history window's frame (AppKit coords)?
    fn mouse_in_history_window(&self) -> bool {
        use objc2_app_kit::NSEvent;
        if self.hover_test.get() {
            return self.hover_test_in_hist.get();
        }
        if self.history_win.borrow().is_none() {
            return false;
        }
        // The window handle's bounds aren't readable here; use the last
        // opened frame we stored.
        let Some((x, y, w, h)) = *self.history_frame.borrow() else {
            return false;
        };
        let m = NSEvent::mouseLocation();
        m.x >= x && m.x <= x + w && m.y >= y && m.y <= y + h
    }

    /// Panel placement + display geometry for `kind`:
    /// (gpui x, gpui y, panel w, display_id, screen_h, display origin x, top y).
    fn panel_geometry(
        &self,
        kind: PanelKind,
    ) -> Option<(f64, f64, f64, u64, f64, f64, f64)> {
        let mut borrow = self.items.borrow_mut();
        let anchor = borrow
            .as_mut()
            .and_then(|items| items.panel_anchor(item_kind_of(kind)))?;
        let panel_w = PANEL_W.min(anchor.screen_w - 16.0);
        let gx =
            (anchor.local_x - panel_w / 2.0).clamp(8.0, (anchor.screen_w - panel_w - 8.0).max(8.0));
        let gy = (anchor.local_y + 6.0).clamp(8.0, (anchor.screen_h - PANEL_H - 8.0).max(8.0));
        Some((gx, gy, panel_w, anchor.display_id, anchor.screen_h, anchor.origin_x, anchor.top_y))
    }

    /// Watch mouse-downs system-wide; if one lands outside the open panel,
    /// close it. Global monitors only see events for *other* processes, so
    /// clicks inside the panel (or on our own status items) never double-fire.
    fn install_dismiss_monitor(self: &Rc<Self>, cx: &mut App) {
        use block2::RcBlock;
        use objc2_app_kit::{NSEvent, NSEventMask};
        use std::ptr::NonNull;

        let app = cx.to_async();
        let state = self.clone();
        let handler = RcBlock::new(move |_event: NonNull<NSEvent>| {
            let Some((x, y, w, h)) = *state.panel_rect.borrow() else {
                return;
            };
            let m = NSEvent::mouseLocation();
            let inside = m.x >= x && m.x <= x + w && m.y >= y && m.y <= y + h;
            if !inside {
                let st = state.clone();
                let _ = app.update(move |cx| st.close_panel(cx));
            }
        });
        let mask =
            NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown;
        // The observer token stays valid for the app's lifetime.
        let observer = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &handler);
        std::mem::forget(observer);
    }

    // ----- accessors (windows, self-check hooks) -----

    fn panel_view(&self) -> Option<Entity<Panel>> {
        self.panel.borrow().as_ref().map(|p| p.view.clone())
    }

    fn history_view(&self) -> Option<Entity<HistoryWindow>> {
        self.history_win.borrow().as_ref().map(|h| h.view.clone())
    }

    /// The open panel's view (self-check: drive the hover state directly).
    pub fn panel_entity(&self) -> Option<Entity<Panel>> {
        self.panel_view()
    }

    /// The history window's handle, if open (self-check).
    pub fn history_handle(&self) -> Option<AnyWindowHandle> {
        self.history_win.borrow().as_ref().map(|h| h.handle)
    }

    pub fn set_hover_test(&self, on: bool) {
        self.hover_test.set(on);
    }

    pub fn set_hover_test_in_hist(&self, on: bool) {
        self.hover_test_in_hist.set(on);
    }

    pub fn set_hover_test_pt(&self, on: Option<bool>) {
        self.hover_test_pt.set(on);
    }
}

fn item_kind_of(kind: PanelKind) -> ItemKind {
    match kind {
        PanelKind::Network => ItemKind::Net,
        PanelKind::Sensors => ItemKind::Temp,
        PanelKind::Cpu => ItemKind::Cpu,
        PanelKind::Memory => ItemKind::Mem,
        PanelKind::Disk => ItemKind::Disk,
        PanelKind::Battery => ItemKind::Battery,
    }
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
            if std::env::var("MACMON_DEBUG").is_ok() {
                eprintln!("menu action toggleItem tag={tag}");
            }
            let kind = match tag {
                0 => ItemKind::Net,
                1 => ItemKind::Temp,
                2 => ItemKind::Cpu,
                3 => ItemKind::Mem,
                4 => ItemKind::Disk,
                _ => ItemKind::Battery,
            };
            self.ivars().state.queue_menu(MenuRequest::Toggle(kind));
        }
        #[unsafe(method(openSettings:))]
        fn open_settings(&self, _sender: *mut objc2::runtime::AnyObject) {
            if std::env::var("MACMON_DEBUG").is_ok() {
                eprintln!("menu action openSettings");
            }
            self.ivars().state.queue_menu(MenuRequest::Settings);
        }
        #[unsafe(method(quit:))]
        fn quit(&self, _sender: *mut objc2::runtime::AnyObject) {
            self.ivars().state.queue_menu(MenuRequest::Quit);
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
