//! Menu bar (NSStatusItem) integration: one status item per metric, iStat
//! style — network rates as two-line text, temperature as `67°`, CPU as a
//! mini bar chart, memory/disk as fill bars, battery as percent text. Each
//! item opens its own GPUI panel.

use std::collections::HashMap;
use std::rc::Rc;

use block2::RcBlock;
use objc2_core_foundation::CGRect;
use objc2::AnyThread;
use objc2::DefinedClass;
use objc2::MainThreadMarker;
use objc2::define_class;
use objc2::msg_send;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, Bool};
use objc2::sel;
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBezierPath, NSBitmapImageRep,
    NSCellImagePosition, NSColor, NSEvent, NSEventMask, NSEventModifierFlags, NSEventType,
    NSFont, NSImage, NSImageScaling,
    NSLineCapStyle, NSLineJoinStyle, NSStatusBar, NSStatusBarButton, NSStatusItem, NSScreen,
    NSWindow,
    NSVariableStatusItemLength,
};
use objc2_foundation::{
    ns_string, NSAttributedString, NSMutableDictionary, NSNumber, NSPoint, NSRect, NSString,
    NSSize,
};

use crate::history::History;

type ClickHandler = Rc<dyn Fn(ItemKind)>;
/// Right-click on an item: open the context menu at the current mouse
/// position (handled in main.rs, which owns the settings and menu).
pub type ContextMenuHandler = Rc<dyn Fn(ItemKind, f64, f64)>;

/// Which metric a status item (and its panel) represents.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ItemKind {
    Net,
    Temp,
    Cpu,
    Mem,
    Disk,
    Battery,
}

struct ClickTargetIvars {
    kind: ItemKind,
    on_click: ClickHandler,
    on_menu: ContextMenuHandler,
}

define_class!(
    #[unsafe(super(objc2::runtime::NSObject))]
    #[ivars = ClickTargetIvars]
    struct ClickTarget;

    impl ClickTarget {
        #[unsafe(method(togglePanel:))]
        fn toggle_or_menu(&self, sender: *mut AnyObject) {
            // One action for both buttons: right-click (or ctrl-click) opens
            // the context menu, left-click toggles the panel.
            let mtm = MainThreadMarker::new().expect("main thread");
            let ev = NSApplication::sharedApplication(mtm).currentEvent();
            if let Some(ev) = ev {
                let ctrl = ev.modifierFlags().intersects(NSEventModifierFlags::Control);
                let right = ev.r#type() == NSEventType::RightMouseUp || ctrl;
                if right {
                    // Screen coordinates (AppKit, origin bottom-left): the menu
                    // is popped up with no view, so its location is screen-based.
                    // Where QQ (and the other apps the user compares with) put
                    // a status item's menu: top edge on the menu bar's bottom,
                    // left edge where the icon's visible content ends — the
                    // menu starts right after the icon, whatever part of it
                    // was clicked.
                    let p = ev.locationInWindow();
                    let (x, y) = match ev.window(mtm) {
                        Some(w) => {
                            // The sender is the button; its cell knows where
                            // the image/title actually sits inside the item.
                            let content_right = unsafe { sender.cast::<NSStatusBarButton>().as_ref() }
                                .and_then(|b| content_right_in_window(b, &w));
                            (content_right.unwrap_or(p.x), w.frame().origin.y)
                        }
                        None => (p.x, p.y),
                    };
                    if std::env::var("MACMON_DEBUG").is_ok() {
                        eprintln!("context menu request at screen ({x:.0}, {y:.0})");
                    }
                    (self.ivars().on_menu)(self.ivars().kind, x, y);
                    return;
                }
            }
            (self.ivars().on_click)(self.ivars().kind);
        }
    }
);

impl ClickTarget {
    fn new(ivars: ClickTargetIvars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }
}

/// Screen x of where a status bar button's visible content (image or title)
/// ends — the status item window has padding the icon doesn't show, and the
/// drawn images keep ~2pt of their own. The button is the window's content
/// view, so its coordinates are the window's.
fn content_right_in_window(button: &NSStatusBarButton, window: &NSWindow) -> Option<f64> {
    let cell = button.cell()?;
    let bounds = button.bounds();
    let r = cell.imageRectForBounds(bounds);
    let r = if r.is_empty() { cell.titleRectForBounds(bounds) } else { r };
    Some(window.convertRectToScreen(r).origin.x + r.size.width - 2.0)
}

fn attach_click(
    button: &NSStatusBarButton,
    kind: ItemKind,
    on_click: &ClickHandler,
    on_menu: &ContextMenuHandler,
) {
    let target = ClickTarget::new(ClickTargetIvars {
        kind,
        on_click: on_click.clone(),
        on_menu: on_menu.clone(),
    });
    unsafe {
        button.setAction(Some(sel!(togglePanel:)));
        button.setTarget(Some(&target));
        button.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
    }
    // Leak: the target must outlive the button (we never remove it).
    std::mem::forget(target);
}

pub struct StatusItemGroup {
    items: Vec<(ItemKind, Retained<NSStatusItem>)>,
    /// Latest sampled geometry per item: (x, bottom_y, w, h).
    anchors: HashMap<ItemKind, (f64, f64, f64, f64)>,
    scale: f64,
}

impl StatusItemGroup {
    /// Debug (MACMON_DEBUG): per item, the window's right edge vs where the
    /// visible content ends (screen coords), to check the menu's alignment.
    pub fn debug_content_insets(&self, mtm: MainThreadMarker) {
        for (kind, item) in &self.items {
            let Some(button) = item.button(mtm) else { continue };
            let Some(window) = button.window() else { continue };
            let f = window.frame();
            let cr = content_right_in_window(&button, &window);
            eprintln!(
                "{kind:?}: window=[{:.1}..{:.1}] content_right={cr:?}",
                f.origin.x,
                f.origin.x + f.size.width
            );
        }
    }

    /// Where the context menu of `kind` opens: (screen x, screen y), the same
    /// the click handler computes.
    pub fn menu_anchor(&self, kind: ItemKind, mtm: MainThreadMarker) -> Option<(f64, f64)> {
        let button = self.button(kind, mtm)?;
        let window = button.window()?;
        Some((content_right_in_window(&button, &window)?, window.frame().origin.y))
    }

    /// The status bar button of one item (its window-local origin is the
    /// button's bottom-left).
    pub fn button(&self, kind: ItemKind, mtm: MainThreadMarker) -> Option<Retained<NSStatusBarButton>> {
        self.items
            .iter()
            .find(|(k, _)| *k == kind)
            .and_then(|(_, item)| item.button(mtm))
    }

    /// Create one status item per metric; `on_click(kind)` runs per click.
    pub fn install(
        on_click: ClickHandler,
        on_menu: ContextMenuHandler,
        mtm: MainThreadMarker,
    ) -> Option<Self> {
        {
            // Menu-bar app: no Dock icon, no main window.
            let app = NSApplication::sharedApplication(mtm);
            let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

            let bar = NSStatusBar::systemStatusBar();
            let order = [
                ItemKind::Net,
                ItemKind::Temp,
                ItemKind::Cpu,
                ItemKind::Mem,
                ItemKind::Disk,
                ItemKind::Battery,
            ];
            let mut items = Vec::new();
            for kind in order {
                let item = bar.statusItemWithLength(NSVariableStatusItemLength);
                let Some(button) = item.button(mtm) else {
                    return None;
                };
                // Never let the cell scale an image; images are drawn by a
                // handler at the size we declare (see `render_net`).
                button.setImageScaling(NSImageScaling::ScaleNone);
                attach_click(&button, kind, &on_click, &on_menu);
                button.setToolTip(Some(&NSString::from_str(match kind {
                    ItemKind::Net => "网络",
                    ItemKind::Temp => "传感器",
                    ItemKind::Cpu => "CPU",
                    ItemKind::Mem => "内存",
                    ItemKind::Disk => "磁盘",
                    ItemKind::Battery => "电池",
                })));
                items.push((kind, item));
            }

            Some(Self {
                items,
                anchors: HashMap::new(),
                scale: 2.0,
            })
        }
    }

    /// Show or hide one item (hidden = zero length; the item stays alive so
    /// toggling back is instant and Bartender keeps its position).
    pub fn set_visible(&mut self, kind: ItemKind, on: bool) {
        for (k, item) in &self.items {
            if *k == kind {
                item.setLength(if on { NSVariableStatusItemLength } else { 0.0 });
            }
        }
    }

    /// Apply the persisted visibility settings (call right after install).
    pub fn apply_visibility(&mut self, s: &crate::settings::Settings) {
        for (k, item) in &self.items {
            item.setLength(if s.shown(*k) { NSVariableStatusItemLength } else { 0.0 });
        }
    }

    /// Re-render every status item from the current history.
    pub fn update(&mut self, history: &History) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let Some(s) = &history.last else {
            return;
        };
        let dark = is_dark_appearance(mtm);
        let cpu_color: [f32; 4] = if dark {
            [0.35, 0.62, 0.98, 0.95]
        } else {
            [0.16, 0.47, 0.92, 0.95]
        };

        autoreleasepool(|_| {
            for (kind, item) in &self.items {
                let Some(button) = item.button(mtm) else {
                    continue;
                };
                // Cache geometry for panel positioning.
                if let Some(window) = button.window() {
                    let f = window.frame();
                    self.anchors
                        .insert(*kind, (f.origin.x, f.origin.y, f.size.width, f.size.height));
                    self.scale = window.backingScaleFactor();
                }
                match kind {
                    ItemKind::Net => {
                        let image = render_net(s);
                        // After the first click the status bar stops auto-sizing
                        // the item to its image; size it explicitly instead so
                        // the image is never squeezed into a narrower button.
                        let w = image.size().width;
                        item.setLength(w + 6.0);
                        button.setImage(Some(&image));
                        button.setImagePosition(NSCellImagePosition::ImageOnly);
                    }
                    ItemKind::Temp => {
                        let t = s.cpu_temp().or_else(|| s.gpu_temp()).unwrap_or(0.0);
                        button.setTitle(&NSString::from_str(&format!("{:.0}°", t)));
                        button.setImage(None);
                    }
                    ItemKind::Cpu => {
                        let cpu: Vec<f32> = history.cpu.iter().collect();
                        let image = render_image(40, 15, |w, h| {
                            crate::spark::render_bars(&cpu, w, h, cpu_color, 100.0)
                        });
                        button.setTitle(&NSString::from_str(""));
                        button.setImage(Some(&image));
                        button.setImagePosition(NSCellImagePosition::ImageOnly);
                    }
                    ItemKind::Mem => {
                        let image = render_image(28, 13, |w, h| {
                            crate::spark::render_hbar(
                                s.mem.pressure,
                                w,
                                h,
                                [0.55, 0.35, 0.95, 0.95],
                                [0.5, 0.5, 0.5, 0.35],
                            )
                        });
                        button.setTitle(&NSString::from_str(""));
                        button.setImage(Some(&image));
                        button.setImagePosition(NSCellImagePosition::ImageOnly);
                    }
                    ItemKind::Disk => {
                        let ratio = disk_root_used_ratio().unwrap_or(0.5);
                        let image = render_image(28, 13, |w, h| {
                            crate::spark::render_hbar(
                                ratio,
                                w,
                                h,
                                [0.30, 0.62, 0.35, 0.95],
                                [0.5, 0.5, 0.5, 0.35],
                            )
                        });
                        button.setTitle(&NSString::from_str(""));
                        button.setImage(Some(&image));
                        button.setImagePosition(NSCellImagePosition::ImageOnly);
                    }
                    ItemKind::Battery => {
                        let b = &s.battery;
                        if !b.present {
                            // Hide the item on desktops.
                            item.setLength(0.0);
                            continue;
                        }
                        let mark = if b.charging { "⚡" } else if b.fully_charged { "✓" } else { "" };
                        button.setTitle(&NSString::from_str(&format!(
                            "{mark}{:.0}%",
                            b.percent
                        )));
                        button.setImage(None);
                    }
                }
            }
        });
    }

    /// Where a panel opened from `kind` should hang.
    ///
    /// Geometry is refreshed on the spot and the screen the item sits on is
    /// taken into account (items can live on any display's menu bar). Menu
    /// bar managers like Bartender park hidden items off-screen; in that case
    /// the panel hangs under the menu bar at the mouse position the click
    /// came from.
    pub fn panel_anchor(&mut self, kind: ItemKind) -> Option<PanelAnchor> {
        let mtm = MainThreadMarker::new()?;
        for (k, item) in &self.items {
            if let Some(button) = item.button(mtm) {
                if let Some(window) = button.window() {
                    let f = window.frame();
                    self.anchors
                        .insert(*k, (f.origin.x, f.origin.y, f.size.width, f.size.height));
                    self.scale = window.backingScaleFactor();
                }
            }
        }
        let screens = NSScreen::screens(mtm);
        let primary = NSScreen::mainScreen(mtm)?;

        let (x, y, w, _h) = self.anchors.get(&kind).copied().unwrap_or((f64::NAN, 0.0, 0.0, 0.0));
        let mut probe = (x + w / 2.0, y);
        let inside = |f: NSRect, p: (f64, f64)| {
            p.0 >= f.origin.x && p.0 <= f.origin.x + f.size.width && p.1 >= f.origin.y
                && p.1 <= f.origin.y + f.size.height
        };
        let forced_mouse = std::env::var("MACMON_FORCE_MOUSE").is_ok();
        let on_screen = !forced_mouse
            && x.is_finite()
            && w > 0.0
            && screens.iter().any(|s| inside(s.frame(), probe));
        if !on_screen {
            let m = NSEvent::mouseLocation();
            probe = (m.x, m.y);
        }
        let screen = screens.iter().find(|s| inside(s.frame(), probe)).unwrap_or(primary);
        let f = screen.frame();
        let v = screen.visibleFrame();
        let screen_top = f.origin.y + f.size.height;
        // AppKit (y-up) y of the menu bar's bottom edge.
        let menu_bar_bottom = v.origin.y + v.size.height;
        let bottom = if on_screen {
            y.clamp(menu_bar_bottom - 2.0, screen_top)
        } else {
            menu_bar_bottom
        };
        if std::env::var("MACMON_DEBUG").is_ok() {
            eprintln!(
                "anchor: on_screen={on_screen} probe=({},{}) frame=({},{},{},{}) visible=({},{},{},{}) screen_top={screen_top} menu_bar_bottom={menu_bar_bottom} bottom={bottom}",
                probe.0, probe.1, f.origin.x, f.origin.y, f.size.width, f.size.height,
                v.origin.x, v.origin.y, v.size.width, v.size.height
            );
        }
        let number = screen
            .deviceDescription()
            .objectForKey(&NSString::from_str("NSScreenNumber"))?;
        // NSScreenNumber is always an NSNumber.
        let number: Retained<NSNumber> = unsafe { Retained::cast_unchecked(number) };
        Some(PanelAnchor {
            display_id: number.unsignedIntValue() as u64,
            local_x: probe.0 - f.origin.x,
            local_y: screen_top - bottom,
            screen_w: f.size.width,
            screen_h: f.size.height,
            // AppKit (y-up, primary-origin) coordinates of this display, to
            // convert panel placement into global screen coords for hit tests.
            origin_x: f.origin.x,
            top_y: screen_top,
        })
    }
}

/// Panel placement relative to the display it opens on (top-left origin).
pub struct PanelAnchor {
    pub display_id: u64,
    pub local_x: f64,
    pub local_y: f64,
    pub screen_w: f64,
    pub screen_h: f64,
    /// AppKit x of the display's left edge.
    pub origin_x: f64,
    /// AppKit y of the display's top edge.
    pub top_y: f64,
}

/// An image of `w`×`h` points whose pixels come from `raster`, drawn by a
/// handler so the declared size is authoritative (see `render_net`).
fn render_image(
    w: u32,
    h: u32,
    raster: impl Fn(u32, u32) -> Vec<u8>,
) -> Retained<NSImage> {
    let (pw, ph) = (w as usize * 2, h as usize * 2);
    let px = raster(pw as u32, ph as u32);
    unsafe {
        let cs = NSString::from_str("NSCalibratedRGBColorSpace");
        let rep = NSBitmapImageRep::
            initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                pw as isize,
                ph as isize,
                8,
                4,
                true,
                false,
                &cs,
                (pw * 4) as isize,
                32,
            )
            .expect("bitmap rep");
        let dst = rep.bitmapData();
        if !dst.is_null() && px.len() == pw * ph * 4 {
            std::ptr::copy_nonoverlapping(px.as_ptr(), dst, px.len());
        }
        let handler: RcBlock<dyn Fn(CGRect) -> Bool> = RcBlock::new(move |dst: CGRect| -> Bool {
            rep.drawInRect(NSRect::new(
                NSPoint::new(dst.origin.x, dst.origin.y),
                NSSize::new(dst.size.width, dst.size.height),
            ));
            Bool::from(true)
        });
        NSImage::imageWithSize_flipped_drawingHandler(
            NSSize::new(w as f64, h as f64),
            false,
            &handler,
        )
    }
}

/// Two-line up/down rates like iStat's network item: a small two-way arrow
/// glyph at the left, then bold right-aligned rate text. The image is drawn
/// by a handler at display time, so its size is exactly what we declare and
/// it stays crisp on any display. (A multi-line attributed *title* does not
/// fit NSStatusBarButton's single-line cell, and bitmap reps get re-measured
/// from their pixel size after the first click — both end up clipped or
/// shrunk.)
fn render_net(s: &crate::sensors::Sample) -> Retained<NSImage> {
    let up = fmt_bytes_compact(s.net.tx);
    let down = fmt_bytes_compact(s.net.rx);
    let (line_h, h) = (11.0f64, 22.0f64);
    let (pad, arrow_w, gap) = (2.0f64, 7.0f64, 4.0f64);
    // Template image: only the alpha matters, so plain black text.
    let attrs = NSMutableDictionary::<NSString, AnyObject>::new();
    attrs.insert(
        ns_string!("NSFont"),
        &*NSFont::monospacedDigitSystemFontOfSize_weight(10.0, 0.6),
    );
    attrs.insert(ns_string!("NSColor"), &*NSColor::blackColor());
    let make = |text: &str| unsafe {
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&attrs),
        )
    };
    let (a_up, a_down) = (make(&up), make(&down));
    let width_of = |a: &NSAttributedString| -> f64 {
        let size: NSSize = unsafe { msg_send![a, size] };
        size.width
    };
    let (w_up, w_down) = (width_of(&a_up), width_of(&a_down));
    let w = (pad + arrow_w + gap + w_up.max(w_down) + pad).ceil();

    let handler: RcBlock<dyn Fn(CGRect) -> Bool> = RcBlock::new(move |dst: CGRect| -> Bool {
        // Flipped context: origin top-left, y down.
        NSBezierPath::setDefaultLineWidth(1.5);
        NSBezierPath::setDefaultLineCapStyle(NSLineCapStyle::Round);
        NSBezierPath::setDefaultLineJoinStyle(NSLineJoinStyle::Round);
        let cx = pad + arrow_w / 2.0;
        let (hw, hh) = (2.4f64, 3.4f64); // head half-width / height
        // Up arrow: tip at the top, shaft down to the middle.
        let tip = NSPoint::new(cx, 1.5);
        NSBezierPath::strokeLineFromPoint_toPoint(tip, NSPoint::new(cx, h / 2.0 - 1.0));
        NSBezierPath::strokeLineFromPoint_toPoint(NSPoint::new(cx - hw, tip.y + hh), tip);
        NSBezierPath::strokeLineFromPoint_toPoint(tip, NSPoint::new(cx + hw, tip.y + hh));
        // Down arrow: tip at the bottom, shaft up to the middle.
        let tip = NSPoint::new(cx, h - 1.5);
        NSBezierPath::strokeLineFromPoint_toPoint(NSPoint::new(cx, h / 2.0 + 1.0), tip);
        NSBezierPath::strokeLineFromPoint_toPoint(NSPoint::new(cx - hw, tip.y - hh), tip);
        NSBezierPath::strokeLineFromPoint_toPoint(tip, NSPoint::new(cx + hw, tip.y - hh));
        // Rates, right-aligned after the glyph.
        let right = dst.size.width - pad;
        let top = NSRect::new(NSPoint::new(right - w_up, 0.0), NSSize::new(w_up, line_h));
        let bottom = NSRect::new(NSPoint::new(right - w_down, h - line_h), NSSize::new(w_down, line_h));
        let _: () = unsafe { msg_send![&*a_up, drawInRect: top] };
        let _: () = unsafe { msg_send![&*a_down, drawInRect: bottom] };
        Bool::from(true)
    });
    let image = NSImage::imageWithSize_flipped_drawingHandler(NSSize::new(w, h), true, &handler);
    image.setTemplate(true);
    image
}

/// Root volume used ratio (lightweight statfs, safe per tick).
fn disk_root_used_ratio() -> Option<f32> {
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    let c = std::ffi::CString::new("/").ok()?;
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let total = st.f_blocks as f64 * st.f_bsize as f64;
    let free = st.f_bavail as f64 * st.f_bsize as f64;
    (total > 0.0).then_some((1.0 - free / total) as f32)
}

/// Bytes/s formatting like iStat's item ("1.04 MB/s", "6 KB/s") — iStat shows
/// bytes, not bits, so the numbers read 8× smaller.
pub fn fmt_bytes_compact(bytes_per_sec: f64) -> String {
    let b = bytes_per_sec.max(0.0);
    if b >= 1e9 {
        format!("{:.2} GB/s", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.2} MB/s", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB/s", b / 1e3)
    } else {
        format!("{:.0} B/s", b)
    }
}

fn is_dark_appearance(mtm: MainThreadMarker) -> bool {
    let app = NSApplication::sharedApplication(mtm);
    app.effectiveAppearance().name().to_string() == "NSAppearanceNameDarkAqua"
}
