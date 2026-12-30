//! The settings window: the same icon toggles as the right-click menu, plus
//! general options (launch at login, sampling interval, units, dismiss
//! behaviour) and a permissions note.

use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::panel::Palette;
use crate::settings::{Settings, SettingsStore};

/// Handle back to the app: apply a setting after it changed.
pub type ApplyFn = Arc<dyn Fn(&Settings, &mut App)>;

pub struct SettingsView {
    store: SettingsStore,
    apply: ApplyFn,
    /// Message shown briefly under the launch-at-login row.
    login_msg: Option<Result<(), String>>,
}

impl SettingsView {
    pub fn new(store: SettingsStore, apply: ApplyFn) -> Self {
        Self { store, apply, login_msg: None }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.store.get();
        let dark = matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark);
        let pal = Palette::for_appearance(dark);
        let (text, dim, title_c, divider, track, on) =
            (pal.text, pal.dim, pal.title, pal.divider, pal.track, pal.blue);
        let bg = if dark { rgb(0x1c1c1e) } else { rgb(0xf5f5f7) };

        // Section header with a hairline above, like System Settings.
        let section = |t: &str| {
            div()
                .mt(px(8.0))
                .pt(px(10.0))
                .pb(px(4.0))
                .border_t_1()
                .border_color(divider)
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(title_c)
                .child(t.to_string())
        };

        // A row: label + optional hint on the left, a toggle on the right.
        let toggle_row = |key: &'static str, label: &str, hint: &str, value: bool, cx: &mut Context<Self>| {
            let key_val = key.to_string();
            div()
                .id(SharedString::from(format!("set-{key}")))
                .flex()
                .items_center()
                .justify_between()
                .py(px(6.0))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.store.update(|s| match key_val.as_str() {
                        "show_net" => s.show_net = !s.show_net,
                        "show_temp" => s.show_temp = !s.show_temp,
                        "show_cpu" => s.show_cpu = !s.show_cpu,
                        "show_mem" => s.show_mem = !s.show_mem,
                        "show_disk" => s.show_disk = !s.show_disk,
                        "show_battery" => s.show_battery = !s.show_battery,
                        "net_bytes" => s.net_bytes = !s.net_bytes,
                        "show_public_ip" => s.show_public_ip = !s.show_public_ip,
                        "click_outside_closes" => s.click_outside_closes = !s.click_outside_closes,
                        "launch_at_login" => {
                            s.launch_at_login = !s.launch_at_login;
                            let on = s.launch_at_login;
                            this.login_msg = Some(crate::settings::set_launch_at_login(on));
                        }
                        _ => {}
                    });
                    let cur = this.store.get();
                    (this.apply.clone())(&cur, cx);
                    window.refresh();
                }))
                .child(
                    div().flex().flex_col()
                        .child(div().text_size(px(13.0)).text_color(text).child(label.to_string()))
                        .when(!hint.is_empty(), |d| d.child(div().text_size(px(11.0)).text_color(dim).child(hint.to_string()))),
                )
                .child(switch(value, on, track))
        };

        let interval_row = |cx: &mut Context<Self>| {
            let cur = self.store.get().interval;
            div()
                .flex()
                .items_center()
                .justify_between()
                .py(px(6.0))
                .child(div().text_size(px(13.0)).text_color(text).child("采样间隔"))
                .child(
                    div().flex().items_center().gap(px(4.0)).children([1u64, 2, 3, 5].into_iter().map(|v| {
                        let selected = v == cur;
                        div()
                            .id(SharedString::from(format!("interval-{v}")))
                            .px(px(8.0)).py(px(2.0)).rounded(px(4.0))
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .text_color(if selected { Hsla::from(rgb(0xffffff)) } else { dim })
                            .bg(if selected { on } else { track })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.store.update(|s| s.interval = v);
                                let cur = this.store.get();
                                (this.apply.clone())(&cur, cx);
                                window.refresh();
                            }))
                            .child(format!("{v} 秒"))
                    })),
                )
        };

        let login_msg = self.login_msg.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(bg)
            .text_size(px(13.0))
            .text_color(text)
            .p(px(18.0))
            .gap(px(2.0))
            .child(div().text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD).child("MacMonitoring 设置"))
            // ---- 菜单栏图标 ----
            .child(section("菜单栏图标"))
            .child(toggle_row("show_net", "网络", "上下行速率", s.show_net, cx))
            .child(toggle_row("show_temp", "传感器", "最热核心温度", s.show_temp, cx))
            .child(toggle_row("show_cpu", "CPU", "利用率柱状图", s.show_cpu, cx))
            .child(toggle_row("show_mem", "内存", "内存压力", s.show_mem, cx))
            .child(toggle_row("show_disk", "磁盘", "系统盘占用", s.show_disk, cx))
            .child(toggle_row("show_battery", "电池", "电量百分比", s.show_battery, cx))
            // ---- 常规 ----
            .child(section("常规"))
            .child(toggle_row("launch_at_login", "开机自动启动", "登录后自动在菜单栏运行", s.launch_at_login, cx))
            .child(match &login_msg {
                Some(Err(m)) => div()
                    .pb(px(6.0))
                    .text_size(px(11.0))
                    .text_color(rgb(0xff3b30))
                    .child(m.clone()),
                _ => div(),
            })
            .child(interval_row(cx))
            .child(toggle_row("net_bytes", "网络速率用字节单位", "KB/s(与 iStat 一致);关闭则用 Kb/s", s.net_bytes, cx))
            .child(toggle_row("show_public_ip", "显示公网 IP", "网络面板顶部,每 10 分钟刷新", s.show_public_ip, cx))
            .child(toggle_row("click_outside_closes", "点击面板外部自动收起", "", s.click_outside_closes, cx))
            // ---- 权限 ----
            .child(section("权限"))
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(dim)
                    .line_height(px(17.0))
                    .child("所有数据(CPU / 内存 / 磁盘 / 网络 / 传感器 / 电池 / 进程)均通过系统公开接口获取,不需要「辅助功能」、「完整磁盘访问」等任何额外权限。"),
            )
            .child(
                div()
                    .pt(px(6.0))
                    .text_size(px(11.5))
                    .text_color(dim)
                    .line_height(px(17.0))
                    .child("历史数据与设置保存在 ~/Library/Application Support/MacMonitoring/history.db(SQLite)。"),
            )
            .child(div().pb(px(8.0)))
    }
}

fn switch(on: bool, color: Hsla, track: Hsla) -> impl IntoElement {
    div()
        .w(px(36.0))
        .h(px(20.0))
        .rounded(px(10.0))
        .bg(if on { color } else { track })
        .flex()
        .items_center()
        .px(px(2.0))
        .child(
            div()
                .size(px(16.0))
                .rounded(px(8.0))
                .bg(rgb(0xffffff))
                .when(on, |d| d.ml_auto()),
        )
}
