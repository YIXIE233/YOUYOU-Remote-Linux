//! What the stream shows over the picture: the side drawer (opened by an edge
//! swipe, Select+Start or F8) and the connecting / reconnecting panel.
use crate::ui::{alpha, Kind, Rect, Ui, BLACK, INK, LINE, MUTED, RADIUS, RED, SURFACE};
use serde_json::Value;

pub enum Action {
    Close,
    Disconnect,
    ToggleFullscreen,
    UiScale(u16),
    Touch(bool),
    /// Stream this host screen id instead.
    Screen(i64),
    /// Windows display scale of the dedicated desktop, in percent.
    Scale(u32),
    /// Upstream PrivacyMode: 1 normal display, 2 privacy screensaver, 3 display off.
    Privacy(u32),
}

const WIDTH: f32 = 420.0;
const PAD: f32 = 28.0;

fn drawer_layout(panel: Rect) -> (Rect, Rect) {
    let (header, gap, button) = if panel.h < 400.0 { (48.0, 8.0, 44.0) } else { (74.0, PAD, 56.0) };
    let footer = Rect::new(panel.x + PAD, panel.h - gap - button, panel.w - 2.0 * PAD, button);
    let body = Rect::new(panel.x, header, panel.w, (footer.y - header - 8.0).max(0.0));
    (body, footer)
}

/// The drawer sliding in from the left (`side` < 0) or right edge. Returns how
/// far it is out (0 = gone, so the caller can stop drawing) and what was picked.
pub fn drawer(ui: &mut Ui, open: bool, side: f32, alias: &str, s: &Value, prefs: &crate::Prefs, fullscreen: bool) -> (f32, Option<Action>) {
    let t = ui.tween("drawer", open as u8 as f32, if open { 240.0 } else { 200.0 });
    if t <= 0.0 {
        return (0.0, None);
    }
    let (w, h) = ui.size;
    let pw = WIDTH.min(w);
    let x = if side < 0.0 { -pw * (1.0 - t) } else { w - pw * t };
    let panel = Rect::new(x, 0.0, pw, h);
    ui.rect(Rect::new(0.0, 0.0, w, h), 0.0, alpha(BLACK, 0.32 * t));
    ui.rect(panel, 0.0, SURFACE);
    let mut action = None;
    if open && (ui.back || ui.tap(Rect::new(0.0, 0.0, w, h)) && !ui.tap(panel)) {
        action = Some(Action::Close);
    }

    let (body, footer) = drawer_layout(panel);
    let (x, cw) = (footer.x, footer.w);
    let name = ui.clip(alias, cw, 24.0, true);
    ui.text(&name, x, body.y / 2.0, 24.0, true, INK, 0.0);
    let mut y = ui.begin_scroll("drawer", body) + 8.0;
    let (m, n) = (&s["media"], &s["network"]);
    // `play` has no upstream snapshot.
    if m["width"].is_u64() {
        let codec = m["codec"].as_str().unwrap_or("").to_uppercase();
        let line = format!("{codec} · {}×{} · {:.0} 帧", m["width"], m["height"], m["fps"].as_f64().unwrap_or(0.0));
        y += ui.paragraph(&line, x, y, cw, 16.0, MUTED, 0.0) + 4.0;
        let f = |v: &Value| v.as_f64().unwrap_or(0.0);
        let line = format!("解码 {:.1} ms · 往返 {:.0} ms · {:.0} Mbps · 丢包 {:.1}%", f(&m["decodeMs"]), f(&n["rttMs"]),
            f(&n["bitrateMbps"]), f(&n["lossPercent"]));
        y += ui.paragraph(&line, x, y, cw, 16.0, MUTED, 0.0) + 18.0;
    }
    ui.rect(Rect::new(x, y, cw, 1.0), 0.0, LINE);
    y += 28.0;

    let sc = &s["screens"];
    let list = sc["list"].as_array().map_or(&[][..], Vec::as_slice);
    if list.len() > 1 {
        ui.text("显示器", x, y + 10.0, 17.0, true, INK, 0.0);
        y += 32.0;
        let (labels, ids) = screen_labels(list);
        let want = sc["requested"].as_i64().filter(|&v| v >= 0).or(sc["current"].as_i64());
        let (pick, used) = ui.chips("menu/screen", x, y, cw, &labels, ids.iter().position(|&v| Some(v) == want));
        if let Some(i) = pick {
            action = Some(Action::Screen(ids[i]));
        }
        y += used;
        let notice = sc["notice"].as_str().unwrap_or("");
        y += if notice.is_empty() { 0.0 } else { ui.paragraph(notice, x, y + 8.0, cw, 14.0, MUTED, 0.0) + 8.0 };
        y += 32.0;
    }

    ui.text("触屏", x, y + 10.0, 17.0, true, INK, 0.0);
    y += 32.0;
    let labels = ["多点触控".to_string(), "桌面鼠标".to_string()];
    let (pick, used) = ui.chips("menu/touch", x, y, cw, &labels, Some(prefs.touch_mouse() as usize));
    if let Some(i) = pick {
        action = Some(Action::Touch(i == 1));
    }
    y += used + 32.0;

    // Allow Windows display scale on any screen whose host ScreenSources advertises options
    // (dedicated virtual display, SnugWin virtual display, or physical monitor).
    let d = &s["desktopScale"];
    let options: Vec<u64> = d["options"].as_array().map_or(vec![], |a| a.iter().filter_map(Value::as_u64).collect());
    if !options.is_empty() {
        let title = if d["virtual"] == true { "专用桌面缩放" } else { "屏幕缩放 (Windows DPI)" };
        ui.text(title, x, y + 10.0, 17.0, true, INK, 0.0);
        y += 32.0;
        let labels: Vec<String> = options.iter().map(|v| format!("{v}%")).collect();
        let want = d["requested"].as_u64().filter(|&v| v > 0).or(d["current"].as_u64());
        let (pick, used) = ui.chips("menu/scale", x, y, cw, &labels, options.iter().position(|&v| Some(v) == want));
        if let Some(i) = pick {
            action = Some(Action::Scale(options[i] as u32));
        }
        y += used;
        let notice = d["notice"].as_str().unwrap_or("");
        y += if notice.is_empty() { 0.0 } else { ui.paragraph(notice, x, y + 8.0, cw, 14.0, MUTED, 0.0) + 8.0 };
        y += 32.0;
    }

    ui.text("电脑屏幕", x, y + 10.0, 17.0, true, INK, 0.0);
    y += 32.0;
    // GameViewer answers 508 to modes 2 and 3 while its virtual display is up (tools/results/20261102-input.txt).
    if d["virtual"] == true {
        y += 8.0 + ui.paragraph("专用桌面下电脑不接受隐私屏保和关闭显示屏，要用请在设置里关掉专用桌面再连接。", x, y + 8.0, cw, 14.0, MUTED, 0.0);
    } else {
        y += privacy(ui, x, y, cw, &s["privacy"], &mut action);
    }

    y += 32.0;
    ui.text("UI 缩放", x, y + 10.0, 17.0, true, INK, 0.0);
    y += 32.0;
    let (pick, used) = ui.scale_chips(x, y, cw, prefs.scale());
    if let Some(percent) = pick {
        action = Some(Action::UiScale(percent));
    }
    y += used + 24.0;
    if ui.button("menu/window", Rect::new(x, y, cw, 48.0), crate::window_label(fullscreen), None, Kind::Plain, true) {
        action = Some(Action::ToggleFullscreen);
    }
    ui.end_scroll(y + 64.0);

    let half = (cw - 12.0) / 2.0;
    let left = Rect { w: half, ..footer };
    let right = Rect { x: x + half + 12.0, ..left };
    if ui.button("menu/close", left, "继续串流", None, Kind::Plain, true) {
        action = Some(Action::Close);
    }
    if ui.button("menu/disconnect", right, "断开连接", (half >= 124.0).then_some("exit"), Kind::Danger, true) {
        action = Some(Action::Disconnect);
    }
    (t, action.filter(|_| open))
}

/// Chip labels and ids for the host's screens: monitors numbered in the host's
/// order with their refresh rate ("1 · 480 Hz"; the host only gives the size of the
/// streamed screen, so that is the fallback), the virtual display as 专用桌面 and
/// GameViewer's tablet-sized stand-in for the whole desktop as 超级屏.
fn screen_labels(list: &[Value]) -> (Vec<String>, Vec<i64>) {
    let mut n = 0;
    list.iter()
        .filter_map(|v| {
            let id = v["id"].as_i64()?;
            match v["type"].as_i64() {
                Some(1) => return Some(("专用桌面".to_string(), id)),
                Some(2) => return Some(("超级屏".to_string(), id)),
                _ => {}
            }
            n += 1;
            let u = |k: &str| v[k].as_u64().unwrap_or(0);
            Some(match (u("fps"), u("width"), u("height")) {
                (f, _, _) if f > 0 => (format!("{n} · {f} Hz"), id),
                (_, w, h) if w > 0 && h > 0 => (format!("{n} · {w}×{h}"), id),
                _ => (format!("显示器 {n}"), id),
            })
        })
        .unzip()
}

/// The three privacy chips and the host's last answer under them.
fn privacy(ui: &mut Ui, x: f32, y: f32, cw: f32, p: &Value, action: &mut Option<Action>) -> f32 {
    let labels = ["正常显示".to_string(), "隐私屏保".to_string(), "关闭显示屏".to_string()];
    let mode = if p["pending"] == true { &p["requested"] } else { &p["mode"] };
    let chosen = mode.as_u64().filter(|m| (1..=3).contains(m) && (p["known"] == true || p["pending"] == true));
    let (pick, used) = ui.chips("menu/privacy", x, y, cw, &labels, chosen.map(|m| m as usize - 1));
    if let Some(i) = pick {
        *action = Some(Action::Privacy(i as u32 + 1));
    }
    let notice = p["notice"].as_str().unwrap_or("");
    used + if notice.is_empty() { 0.0 } else { 8.0 + ui.paragraph(notice, x, y + used + 8.0, cw, 14.0, MUTED, 0.0) }
}

/// The panel shown while connecting or reconnecting; true when cancelled.
pub fn status(ui: &mut Ui, title: &str, detail: &str, error: bool) -> bool {
    let (w, h) = ui.size;
    let (pw, ph) = ((w - 24.0).min(480.0), (h - 16.0).min(236.0));
    let r = Rect::new(((w - pw) / 2.0).round(), ((h - ph) / 2.0).round(), pw, ph);
    ui.rect(r, RADIUS + 2.0, SURFACE);
    let title = ui.clip(title, pw - 64.0, 22.0, true);
    ui.text(&title, r.x + 32.0, r.y + 48.0, 22.0, true, INK, 0.0);
    // Upstream's reconnect text names the Switch's B button; the pad's B works here too.
    let detail = detail.trim_end_matches("，B 取消");
    let y = ui.begin_scroll("status", Rect::new(r.x, r.y + 68.0, pw, (ph - 148.0).max(0.0)));
    let used = ui.paragraph(detail, r.x + 32.0, y, pw - 64.0, 16.0, if error { RED } else { MUTED }, 0.0);
    ui.end_scroll(y + used);
    ui.button("status/cancel", Rect::new(r.x + pw - 32.0 - 140.0, r.y + ph - 72.0, 140.0, 52.0), "取消", None, Kind::Plain, true)
        || ui.back
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn drawer_body_stops_above_pinned_footer_at_every_scale() {
        use crate::ui::{metrics, scroll_offset, UI_SCALES};
        for (window, drawable) in [((1308, 818), (2944, 1840)), ((1280, 800), (1280, 800)),
            ((1280, 800), (2880, 1800)), ((540, 360), (1215, 810))] {
            for percent in UI_SCALES {
                let (_, _, (w, h)) = metrics(window, drawable, 1.7, percent);
                let (body, footer) = drawer_layout(Rect::new(0.0, 0.0, WIDTH.min(w), h));
                assert!(body.y >= 48.0 && body.h > 48.0);
                assert!(body.y + body.h + 7.9 <= footer.y && footer.y + footer.h <= h);
                assert!(footer.w > 200.0 && footer.h >= 44.0);
                assert_eq!(scroll_offset(-10.0, 1200.0, body.h), 0.0);
                let end = scroll_offset(5000.0, 1200.0, body.h);
                assert!((body.y - end + 1200.0 - (body.y + body.h)).abs() < 0.001);
                assert_eq!(scroll_offset(end, 48.0, body.h), 0.0);
            }
        }
    }

    #[test]
    fn screen_labels_number_monitors_only() {
        let list = [
            json!({"id": 0, "type": 0, "width": 0, "height": 0, "fps": 480}),
            json!({"id": 1, "type": 0, "width": 2560, "height": 1440}),
            json!({"id": 14, "type": 1, "width": 2560, "height": 1600, "fps": 144}),
            json!({"id": 2, "type": 0}),
            json!({"type": 0}),
            json!({"id": 15, "type": 2, "fps": 144}),
        ];
        let (labels, ids) = screen_labels(&list);
        assert_eq!(labels, ["1 · 480 Hz", "2 · 2560×1440", "专用桌面", "显示器 3", "超级屏"]);
        assert_eq!(ids, [0, 1, 14, 2, 15]);
    }
}
