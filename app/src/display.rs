//! Capture the fullscreen mode once for presets. UI density follows the window.
use sdl2::VideoSubsystem;
use std::{fs, path::Path};

type Size = (u32, u32);
const VALID_PPI: std::ops::RangeInclusive<f32> = 72.0..=600.0;

pub struct Panel {
    pub size: Size,
    pub density_scale: f32,
}

// Fractional scaling rounds the logical desktop and the drawable separately.
fn matching_mode((w, h): Size, (mut x, mut y): Size) -> Option<(u32, Size)> {
    if (w > h) != (x > y) {
        std::mem::swap(&mut x, &mut y);
    }
    let (dx, dy) = (w.abs_diff(x), h.abs_diff(y));
    (x > 0 && y > 0 && dx <= 4 && dy <= 4).then_some((dx + dy, (x, y)))
}

fn drm_panel(root: &Path, drawable: Size) -> Option<(Size, Option<f32>)> {
    let mut matches = Vec::new();
    for entry in fs::read_dir(root).ok()?.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("card")
            || !name.contains('-')
            || !fs::read_to_string(path.join("status")).is_ok_and(|s| s.trim() == "connected")
        {
            continue;
        }
        let Ok(modes) = fs::read_to_string(path.join("modes")) else { continue };
        let best = modes
            .lines()
            .enumerate()
            .filter_map(|(i, line)| {
                let (w, h) = line.trim().split_once('x')?;
                let (error, size) = matching_mode(drawable, (w.parse().ok()?, h.parse().ok()?))?;
                Some(((error, i), size))
            })
            .min();
        if let Some((rank, size)) = best {
            matches.push((rank, size, path));
        }
    }
    matches.sort_unstable();
    let ((error, _), size, path) = matches.first()?;
    // Identical modes on multiple outputs don't identify whose EDID to use.
    let ppi = if matches.get(1).is_some_and(|((other, _), _, _)| other == error) {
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

fn sdl_size(drawable: Size, modes: impl Iterator<Item = Size>) -> Size {
    modes
        .filter_map(|mode| matching_mode(drawable, mode))
        .min_by_key(|m| m.0)
        .map_or((drawable.0 & !1, drawable.1 & !1), |(_, size)| size)
}

fn density_scale(manual: Option<&str>, edid: Option<f32>, sdl: Option<f32>) -> f32 {
    [manual.and_then(|s| s.trim().parse().ok()), edid, sdl]
        .into_iter()
        .flatten()
        .find(|ppi| VALID_PPI.contains(ppi))
        .map_or(1.0, |ppi| (ppi / 160.0).clamp(1.0, 3.0))
}

pub fn detect(video: &VideoSubsystem, index: Option<i32>, drawable: Size) -> Panel {
    let (size, edid) = drm_panel(Path::new("/sys/class/drm"), drawable).unwrap_or_else(|| {
        // Wayland may list a physical mode separately from the logical desktop.
        let modes = index
            .into_iter()
            .flat_map(|i| {
                let desktop = [video.current_display_mode(i), video.desktop_display_mode(i)];
                let others = (0..video.num_display_modes(i).unwrap_or(0)).map(move |n| video.display_mode(i, n));
                desktop.into_iter().chain(others).flatten()
            })
            .filter_map(|m| Some((m.w.try_into().ok()?, m.h.try_into().ok()?)));
        (sdl_size(drawable, modes), None)
    });
    Panel { size, density_scale: display_density(video, index, edid) }
}

fn display_density(video: &VideoSubsystem, index: Option<i32>, edid: Option<f32>) -> f32 {
    let dpi = index.and_then(|i| video.display_dpi(i).ok()).map(|d| d.0);
    density_scale(std::env::var("YY_PANEL_PPI").ok().as_deref(), edid, dpi)
}

pub fn window_density(video: &VideoSubsystem, index: Option<i32>, compositor: f32) -> f32 {
    // Match EDID against the whole output, never a resized window's drawable.
    let edid = index.and_then(|i| video.display_bounds(i).ok()).and_then(|bounds| {
        let pixels = |n: u32| (n as f32 * compositor).round() as u32;
        drm_panel(Path::new("/sys/class/drm"), (pixels(bounds.width()), pixels(bounds.height())))?.1
    });
    display_density(video, index, edid)
}

pub fn minimum_size(window: Size, drawable: Size, density: f32) -> Size {
    // Keep the pinned controls visible at the largest UI scale.
    let (_, unit, _) = crate::ui::metrics(window, drawable, density, 150);
    ((360.0 / unit).ceil() as u32, (240.0 / unit).ceil() as u32)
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
        assert_eq!(drm_panel(&root, (2945, 1841)), None);
        connector("card0-DSI-1", "connected\n", "1840x2944\n1840x2944\n");
        for drawable in [(2944, 1840), (2945, 1841), (2946, 1842), (2942, 1838), (2948, 1844)] {
            assert_eq!(drm_panel(&root, drawable), Some(((2944, 1840), None)));
        }
        assert_eq!(drm_panel(&root, (1842, 2946)), Some(((1840, 2944), None)));
        assert_eq!(drm_panel(&root, (2949, 1840)), None);
        assert_eq!(drm_panel(&root, (1919, 1081)), Some(((1920, 1080), None)));
        let block = edid_cm(32, 18);
        fs::write(root.join("card1-DP-1/edid"), block).unwrap();
        assert!(drm_panel(&root, (1920, 1080)).unwrap().1.is_some());
        connector("card2-HDMI-A-1", "connected", "1920x1080");
        fs::write(root.join("card2-HDMI-A-1/edid"), block).unwrap();
        assert_eq!(drm_panel(&root, (1920, 1080)), Some(((1920, 1080), None)));
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(drm_panel(&root, (1920, 1080)), None);
    }

    #[test]
    fn sdl_skips_logical_modes_and_falls_back_to_even_drawable() {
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
        let before = minimum_size(window, (2560, 1600), tablet);
        let after = minimum_size(window, window, external);
        assert_eq!(before, (540, 360));
        assert_eq!(after, (540, 360));
        let (_, _, (w, h)) = crate::ui::metrics(after, after, external, 150);
        assert!(w >= 360.0 && h >= 240.0);
        // A scale-only change to 1x on the tablet needs a larger minimum.
        assert_eq!(minimum_size(window, window, tablet), (1080, 720));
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
