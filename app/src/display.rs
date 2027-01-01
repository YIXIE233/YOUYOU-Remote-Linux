//! Derive stream presets from the output. UI density follows the window.
use sdl2::VideoSubsystem;
use std::{fs, path::Path};

type Size = (u32, u32);
const VALID_PPI: std::ops::RangeInclusive<f32> = 72.0..=600.0;

pub struct Panel {
    pub size: Size,
    pub density_scale: f32,
    pub drm: bool,
}

impl Panel {
    pub fn refresh(&mut self, next: Panel, changed_output: bool) {
        self.density_scale = next.density_scale;
        // A late scale can improve an estimate. A resize on the same output cannot shrink a preset.
        let (w, h) = oriented(next.size, self.size);
        if changed_output || ((next.drm || !self.drm) && next.size.0 >= w && next.size.1 >= h) {
            *self = next;
        }
    }
}

pub fn initial_size(video: &VideoSubsystem, index: i32) -> Size {
    lobby_size(video.display_usable_bounds(index).or_else(|_| video.display_bounds(index)).ok().map(|r| r.size()))
}

fn lobby_size(usable: Option<Size>) -> Size {
    let fallback = (1040, 660);
    let Some((w, h)) = usable else { return fallback };
    let (mw, mh) = minimum_size(fallback, fallback, 1.0, fallback);
    (
        (w * 82 / 100).clamp(mw, 1120).min(w.saturating_sub(16).max(1)),
        (h * 82 / 100).clamp(mh, 700).min(h.saturating_sub(40).max(1)),
    )
}

fn oriented((w, h): Size, (mut x, mut y): Size) -> Size {
    if (w > h) != (x > y) {
        std::mem::swap(&mut x, &mut y);
    }
    (x, y)
}

// Fractional scaling rounds the logical desktop and the drawable separately.
fn matching_mode((w, h): Size, mode: Size) -> Option<(u32, Size)> {
    let (x, y) = oriented((w, h), mode);
    let (dx, dy) = (w.abs_diff(x), h.abs_diff(y));
    (x > 0 && y > 0 && dx <= 4 && dy <= 4).then_some((dx + dy, (x, y)))
}

fn drm_panel(root: &Path, desktop: Size, compositor: f32) -> Option<(Size, Option<f32>)> {
    let pixels = desktop_pixels(desktop, compositor);
    let mut matches = Vec::new();
    let connected: Vec<_> = fs::read_dir(root).ok()?.flatten().filter_map(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        (name.starts_with("card") && name.contains('-')
            && fs::read_to_string(entry.path().join("status")).is_ok_and(|s| s.trim() == "connected"))
            .then(|| entry.path())
    }).collect();
    for path in &connected {
        let Ok(modes) = fs::read_to_string(path.join("modes")) else { continue };
        let best = modes
            .lines()
            .enumerate()
            .filter_map(|(i, line)| {
                let (w, h) = line.trim().split_once('x')?;
                let mode = (w.parse().ok()?, h.parse().ok()?);
                // SDL can report either logical or already physical desktop dimensions.
                for (priority, target) in [pixels, desktop].into_iter().enumerate() {
                    if let Some((error, size)) = matching_mode(target, mode) {
                        return Some(((priority, error, i), size));
                    }
                }
                // The first Wayland configure can precede the drawable scale update.
                let (w, h) = oriented(desktop, mode);
                let (x, y) = desktop;
                (connected.len() == 1 && i == 0 && w > x && h > y
                    && (w as f64 * y as f64 / (h as f64 * x as f64) - 1.0).abs() < 0.005)
                    .then_some(((2, 0, i), (w, h)))
            })
            .min();
        if let Some((rank, size)) = best {
            matches.push((rank, size, path));
        }
    }
    matches.sort_unstable();
    let ((priority, error, _), size, path) = matches.first()?;
    // Identical modes on multiple outputs don't identify whose EDID to use.
    let ppi = if matches.get(1).is_some_and(|((p, e, _), _, _)| (p, e) == (priority, error)) {
        None
    } else {
        fs::read(path.join("edid")).ok().and_then(|bytes| edid_ppi(&bytes, *size))
    };
    Some((*size, ppi))
}

fn edid_ppi(bytes: &[u8], size: Size) -> Option<f32> {
    let block = bytes.get(..128)?;
    if block[..8] != [0, 255, 255, 255, 255, 255, 255, 0] || block.iter().copied().fold(0u8, u8::wrapping_add) != 0 {
        return None;
    }
    // First detailed timing has 12-bit millimetres. Base dimensions are in cm.
    if block[54..56] != [0, 0] {
        let x = u32::from(block[66]) | (u32::from(block[68] >> 4) << 8);
        let y = u32::from(block[67]) | (u32::from(block[68] & 15) << 8);
        if let Some(ppi) = physical_ppi(size, x, y) {
            return Some(ppi);
        }
    }
    physical_ppi(size, u32::from(block[21]) * 10, u32::from(block[22]) * 10)
}

fn physical_ppi((w, h): Size, x: u32, y: u32) -> Option<f32> {
    if x == 0 || y == 0 {
        return None;
    }
    let horizontal = w.max(h) as f32 / x.max(y) as f32;
    let vertical = w.min(h) as f32 / x.min(y) as f32;
    if (horizontal / vertical - 1.0).abs() > 0.1 {
        return None;
    }
    let ppi = 25.4 * (w as f32).hypot(h as f32) / (x as f32).hypot(y as f32);
    VALID_PPI.contains(&ppi).then_some(ppi)
}

fn desktop_pixels((w, h): Size, compositor: f32) -> Size {
    ((w as f32 * compositor).round() as u32, (h as f32 * compositor).round() as u32)
}

fn desktop_target(mode: Size, bounds: Size, compositor: f32) -> (Size, f32) {
    let mode = oriented(bounds, mode);
    // A desktop mode larger than the logical bounds already counts physical pixels.
    if mode.0 > bounds.0 + 4 && mode.1 > bounds.1 + 4 {
        (mode, 1.0)
    } else {
        (bounds, compositor)
    }
}

fn sdl_size(pixels: Size, modes: impl Iterator<Item = Size>) -> Size {
    modes
        .filter_map(|mode| matching_mode(pixels, mode))
        .min_by_key(|m| m.0)
        .map_or((pixels.0 & !1, pixels.1 & !1), |(_, size)| size)
}

fn density_scale(manual: Option<&str>, edid: Option<f32>, sdl: Option<f32>) -> f32 {
    [manual.and_then(|s| s.trim().parse().ok()), edid, sdl]
        .into_iter()
        .flatten()
        .find(|ppi| VALID_PPI.contains(ppi))
        .map_or(1.0, |ppi| (ppi / 160.0).clamp(1.0, 3.0))
}

pub fn detect(video: &VideoSubsystem, index: Option<i32>, compositor: f32) -> Panel {
    let i = index.unwrap_or(0);
    let mode_size = |m: sdl2::video::DisplayMode| Some((m.w.try_into().ok()?, m.h.try_into().ok()?));
    let desktop = video.desktop_display_mode(i).ok().and_then(mode_size);
    let current = video.current_display_mode(i).ok().and_then(mode_size);
    let bounds = video.display_bounds(i).ok().map(|r| r.size()).or(desktop).or(current).unwrap_or_default();
    let (target, scale) = desktop_target(desktop.or(current).unwrap_or(bounds), bounds, compositor);
    let drm = drm_panel(Path::new("/sys/class/drm"), target, scale);
    let (size, edid) = drm.unwrap_or_else(|| {
        // Wayland may list a physical mode separately from the logical desktop.
        let others = (0..video.num_display_modes(i).unwrap_or(0)).filter_map(|n| video.display_mode(i, n).ok().and_then(mode_size));
        let modes = desktop.into_iter().chain(current).chain(others);
        (sdl_size(desktop_pixels(target, scale), modes), None)
    });
    Panel { size, density_scale: display_density(video, index, edid), drm: drm.is_some() }
}

fn display_density(video: &VideoSubsystem, index: Option<i32>, edid: Option<f32>) -> f32 {
    let dpi = index.and_then(|i| video.display_dpi(i).ok()).map(|d| d.0);
    density_scale(std::env::var("YY_PANEL_PPI").ok().as_deref(), edid, dpi)
}

pub fn minimum_size(window: Size, drawable: Size, density: f32, initial: Size) -> Size {
    // Keep the pinned controls visible at the largest UI scale.
    let (_, unit, _) = crate::ui::metrics(window, drawable, density, 150);
    (
        window.0.min(initial.0).min((360.0 / unit).ceil() as u32),
        window.1.min(initial.1).min((240.0 / unit).ceil() as u32),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checksum(block: &mut [u8; 128]) {
        block[127] = block[..127].iter().copied().fold(0u8, u8::wrapping_sub);
    }

    fn edid_cm(width: u8, height: u8) -> [u8; 128] {
        let mut block = [0; 128];
        block[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        block[21..23].copy_from_slice(&[width, height]);
        checksum(&mut block);
        block
    }

    #[test]
    fn lobby_fits_the_usable_desktop_with_decorations() {
        let (w, h) = lobby_size(Some((1308, 818)));
        assert_eq!((w, h), (1072, 670));
        assert!(h + 40 < 818);
        assert_eq!(lobby_size(Some((600, 400))), (540, 360));
        assert_eq!(lobby_size(Some((3840, 2160))), (1120, 700));
        assert_eq!(lobby_size(None), (1040, 660));
    }

    #[test]
    fn high_density_minimum_fits_a_small_unscaled_desktop() {
        let usable = (1024, 600);
        let initial = lobby_size(Some(usable));
        let min = minimum_size(initial, initial, density_scale(None, Some(320.0), None), initial);
        assert!(min.0 <= initial.0 && initial.0 + 16 <= usable.0);
        assert!(min.1 <= initial.1 && initial.1 + 40 <= usable.1);
        assert_eq!(lobby_size(Some((480, 320))), (464, 280));
    }

    #[test]
    fn density_refresh_caps_each_minimum_at_the_window_and_lobby_target() {
        let initial = lobby_size(Some((1024, 600)));
        let window = (640, 540);
        assert_eq!(minimum_size(window, window, 2.0, initial), (640, 492));
    }

    #[test]
    fn late_fractional_scale_upgrades_the_logical_desktop_estimate() {
        let desktop = (1308, 818);
        let native = (2944, 1840);
        let estimate = |scale| Panel {
            size: sdl_size(desktop_pixels(desktop, scale), [desktop, native].into_iter()),
            density_scale: 1.0,
            drm: false,
        };
        let mut panel = estimate(1.0);
        assert_eq!(panel.size, desktop);
        panel.refresh(estimate(2.25), false);
        assert_eq!(panel.size, native);
        panel.refresh(estimate(1.0), false);
        assert_eq!(panel.size, native);
        panel.refresh(Panel { drm: true, ..estimate(2.25) }, false);
        panel.refresh(Panel { drm: true, ..estimate(1.0) }, false);
        assert_eq!(panel.size, native);
        panel.refresh(estimate(3.0), false);
        assert_eq!(panel.size, native);
        panel.refresh(estimate(1.0), true);
        assert_eq!(panel.size, desktop);
    }

    #[test]
    fn windowed_startup_uses_the_output_even_before_fractional_scale_arrives() {
        let root = std::env::temp_dir().join(format!("youyou-windowed-{}", std::process::id()));
        let panel = root.join("card1-DSI-1");
        let external = root.join("card1-DP-1");
        fs::create_dir_all(&panel).unwrap();
        fs::create_dir(&external).unwrap();
        fs::write(panel.join("status"), "connected\n").unwrap();
        fs::write(panel.join("modes"), "2944x1840\n").unwrap();
        fs::write(external.join("status"), "disconnected\n").unwrap();
        fs::write(external.join("modes"), "1308x818\n").unwrap();
        let scale = crate::ui::compositor_scale((1060, 670), (2385, 1508));
        let desktop = (1308, 818);
        let native = Some(((2944, 1840), None));
        assert_eq!(desktop_target(desktop, desktop, scale), (desktop, scale));
        assert_eq!(desktop_target((2944, 1840), desktop, scale), ((2944, 1840), 1.0));
        assert_eq!(desktop_target((2944, 1840), (818, 1308), scale), ((1840, 2944), 1.0));
        assert_eq!(desktop_pixels(desktop, scale), (2943, 1841));
        assert_eq!(drm_panel(&root, desktop, scale), native);
        assert_eq!(drm_panel(&root, desktop, 1.0), native);
        assert_eq!(drm_panel(&root, (2944, 1840), scale), native);
        assert_eq!(drm_panel(&root, (818, 1308), scale), Some(((1840, 2944), None)));
        assert_eq!(drm_panel(&root, (1280, 720), 1.0), None);

        fs::write(external.join("status"), "connected\n").unwrap();
        assert_eq!(drm_panel(&root, desktop, scale), native);
        assert_eq!(drm_panel(&root, desktop, 1.0), Some((desktop, None)));
        assert_eq!(drm_panel(&root, (1440, 900), 1.0), None);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(drm_panel(&root, desktop, scale), None);
        assert_eq!(sdl_size(desktop_pixels(desktop, scale), [desktop, (2944, 1840)].into_iter()), (2944, 1840));
    }

    #[test]
    fn drm_matches_connected_modes_in_window_orientation() {
        let root = std::env::temp_dir().join(format!("youyou-drm-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let connector = |name: &str, status: &str, modes: &str| {
            let dir = root.join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("status"), status).unwrap();
            fs::write(dir.join("modes"), modes).unwrap();
        };
        connector("card0-HDMI-A-1", "disconnected\n", "2945x1841\n");
        connector("card1-DP-1", "connected\n", "3840x2160\ninvalid\n1920x1080\n");
        assert_eq!(drm_panel(&root, (2945, 1841), 1.0), None);
        connector("card0-DSI-1", "connected\n", "1840x2944\n1840x2944\n");
        for drawable in [(2944, 1840), (2945, 1841), (2946, 1842), (2942, 1838), (2948, 1844)] {
            assert_eq!(drm_panel(&root, drawable, 1.0), Some(((2944, 1840), None)));
        }
        assert_eq!(drm_panel(&root, (1842, 2946), 1.0), Some(((1840, 2944), None)));
        assert_eq!(drm_panel(&root, (2949, 1840), 1.0), None);
        assert_eq!(drm_panel(&root, (1919, 1081), 1.0), Some(((1920, 1080), None)));
        let block = edid_cm(32, 18);
        fs::write(root.join("card1-DP-1/edid"), block).unwrap();
        assert!(drm_panel(&root, (1920, 1080), 1.0).unwrap().1.is_some());
        connector("card2-HDMI-A-1", "connected", "1920x1080");
        fs::write(root.join("card2-HDMI-A-1/edid"), block).unwrap();
        assert_eq!(drm_panel(&root, (1920, 1080), 1.0), Some(((1920, 1080), None)));
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(drm_panel(&root, (1920, 1080), 1.0), None);
    }

    #[test]
    fn sdl_skips_logical_modes_and_falls_back_to_even_desktop_pixels() {
        let modes = [(1280, 800), (1800, 2880)];
        assert_eq!(sdl_size((2882, 1801), modes.into_iter()), (2880, 1800));
        assert_eq!(sdl_size((2563, 1443), modes.into_iter()), (2562, 1442));
        assert_eq!(sdl_size((2946, 1842), std::iter::empty()), (2946, 1842));
    }

    #[test]
    fn edid_uses_detailed_mm_then_cm_and_checks_integrity() {
        let mut block = edid_cm(25, 15);
        block[54] = 1;
        block[66..69].copy_from_slice(&[44, 180, 0x10]); // 300 × 180 mm
        checksum(&mut block);
        let size = (1800, 3000);
        assert!((edid_ppi(&block, size).unwrap() - 254.0).abs() < 0.01);
        assert_eq!(edid_ppi(&block, (1920, 600)), None);
        block[54] = 0;
        assert_eq!(edid_ppi(&block, size), None);
        checksum(&mut block);
        assert!((edid_ppi(&block, size).unwrap() - 304.8).abs() < 0.01);
        assert_eq!(edid_ppi(&block[..100], size), None);
    }

    #[test]
    fn edid_falls_back_to_cm_for_aspect_only_detailed_mm() {
        let mut block = edid_cm(32, 18);
        block[54] = 1;
        block[66..68].copy_from_slice(&[16, 9]);
        checksum(&mut block);
        assert!((edid_ppi(&block, (3840, 2160)).unwrap() - 304.8).abs() < 0.01);
    }

    #[test]
    fn minimum_size_follows_monitor_density_and_compositor_at_150_percent() {
        let window = (1280, 800);
        let tablet = density_scale(None, Some(320.0), None);
        let external = density_scale(None, None, Some(96.0));
        let before = minimum_size(window, (2560, 1600), tablet, window);
        let after = minimum_size(window, window, external, window);
        assert_eq!(before, (540, 360));
        assert_eq!(after, (540, 360));
        let (_, _, (w, h)) = crate::ui::metrics(after, after, external, 150);
        assert!(w >= 360.0 && h >= 240.0);
        // A scale-only change to 1x on the tablet needs a larger minimum.
        assert_eq!(minimum_size(window, window, tablet, window), (1080, 720));
    }

    #[test]
    fn compositor_precedes_density_and_user_scale_multiplies_both() {
        let scale =
            |width, ppi, percent| crate::ui::metrics((1280, 800), (width, 800), density_scale(None, None, Some(ppi)), percent).0;
        assert_eq!(scale(2880, 273.0, 100), 2.25);
        assert_eq!(scale(1920, 243.0, 125), 1.5 * 1.25);
        assert_eq!(scale(1280, 273.0, 100), 273.0 / 160.0);
        assert_eq!(scale(1280, 408.0, 100), 2.55);
        assert_eq!(scale(1280, 96.0, 100), 1.0);
        assert_eq!(scale(1280, 600.0, 100), 3.0);
        for bad in [0.0, -1.0, 71.0, 601.0, 9999.0, f32::NAN, f32::INFINITY] {
            assert_eq!(scale(1280, bad, 100), 1.0);
            assert_eq!(scale(1920, bad, 100), 1.5);
        }
        assert_eq!(density_scale(None, None, None), 1.0);
        assert_eq!(density_scale(Some("320"), Some(240.0), Some(96.0)), 2.0);
        assert_eq!(density_scale(Some("NaN"), Some(240.0), Some(96.0)), 1.5);
        assert_eq!(density_scale(Some("bad"), Some(900.0), Some(288.0)), 1.8);
    }
}
