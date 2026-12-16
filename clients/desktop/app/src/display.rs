// SPDX-License-Identifier: Apache-2.0
//! Choose the virtual desktop once at login. Presentation is independent of DPI.
use rdcore::DesktopSize;

const RESOLUTIONS: &[(u32, u32)] = &[
    (1024, 768),
    (1280, 720),
    (1280, 800),
    (1366, 768),
    (1440, 900),
    (1600, 900),
    (1920, 1080),
    (1920, 1200),
    (2560, 1440),
    (2560, 1600),
    (3440, 1440),
    (3840, 2160),
];
const SCALES: &[u32] = &[100, 125, 150, 175, 200, 225, 250, 300];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Display {
    resolution: Option<(u32, u32)>,
    percent: Option<u32>,
}

impl Display {
    pub fn resolution_names() -> Vec<String> {
        let mut names = vec!["Auto".into()];
        names.extend(RESOLUTIONS.iter().map(|(w, h)| format!("{w} × {h}")));
        names
    }

    pub fn scale_names() -> Vec<String> {
        let mut names = vec!["Auto".into()];
        names.extend(SCALES.iter().map(|v| format!("{v}%")));
        names
    }

    // The first item in each native selector is Auto.
    pub fn selected(resolution: usize, scale: usize) -> Self {
        Self {
            resolution: resolution
                .checked_sub(1)
                .and_then(|i| RESOLUTIONS.get(i))
                .copied(),
            percent: scale.checked_sub(1).and_then(|i| SCALES.get(i)).copied(),
        }
    }

    pub fn indices(self) -> (usize, usize) {
        let resolution = RESOLUTIONS.iter().position(|&s| Some(s) == self.resolution);
        let scale = SCALES.iter().position(|&s| Some(s) == self.percent);
        (resolution.map_or(0, |i| i + 1), scale.map_or(0, |i| i + 1))
    }

    pub fn resolution(self) -> String {
        self.resolution
            .map_or_else(|| "auto".into(), |(w, h)| format!("{w}x{h}"))
    }

    pub fn scale(self) -> String {
        self.percent
            .map_or_else(|| "auto".into(), |n| format!("{n}%"))
    }

    pub fn set_resolution(&mut self, value: &str) -> Result<(), &'static str> {
        self.resolution = if value.eq_ignore_ascii_case("auto") {
            None
        } else {
            let size = value
                .split_once(['x', 'X', '×'])
                .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
                .filter(|size| RESOLUTIONS.contains(size))
                .ok_or("Choose Auto or a supported resolution such as 1920x1080.")?;
            Some(size)
        };
        Ok(())
    }

    pub fn set_scale(&mut self, value: &str) -> Result<(), &'static str> {
        self.percent = if value.eq_ignore_ascii_case("auto") {
            None
        } else {
            let n = value
                .strip_suffix('%')
                .unwrap_or(value)
                .parse()
                .ok()
                .filter(|v| SCALES.contains(v))
                .ok_or("Choose Auto or a supported DPI scale such as 150%.")?;
            Some(n)
        };
        Ok(())
    }

    /// The monitor is in physical pixels. Never send a compositor scale of two.
    pub fn desktop(self, width: u32, height: u32, system_scale: f64) -> DesktopSize {
        if let Some((w, h)) = self.resolution {
            return DesktopSize::fit(w, h);
        }
        let system = if system_scale.is_finite() && system_scale > 0.0 {
            system_scale
        } else {
            1.0
        };
        let scale = self.percent.map_or(system, |n| f64::from(n) / 100.0);
        let (w, h) = (f64::from(width.max(1)), f64::from(height.max(1)));
        // Keep the monitor's aspect ratio at the protocol limits where possible.
        let min_scale = (w / 3840.0).max(h / 2160.0);
        let max_scale = (w / 640.0).min(h / 480.0);
        let divisor = scale.min(max_scale).max(min_scale);
        let even = |length: f64| (length / divisor / 2.0).round() as u32 * 2;
        DesktopSize::fit(even(w), even(h))
    }
}

/// Exclude empty margins from input. A drag must still release at the nearest edge.
pub fn hit_test((x, y): (f64, f64), (width, height): (u32, u32), drag: bool) -> Option<(i32, i32)> {
    if width == 0 || height == 0 || !x.is_finite() || !y.is_finite() {
        return None;
    }
    if !drag && (x < 0.0 || y < 0.0 || x >= f64::from(width) || y >= f64::from(height)) {
        return None;
    }
    Some((
        (x as i32).clamp(0, width as i32 - 1),
        (y as i32).clamp(0, height as i32 - 1),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_margins_ignore_presses_but_finish_drags() {
        let map = |x, y, drag| hit_test((x, y), (1280, 720), drag);
        assert_eq!(map(-0.25, 0.0, false), None);
        assert_eq!(map(1280.0, 0.0, false), None);
        assert_eq!(map(0.0, 720.0, false), None);
        assert_eq!(map(1279.9, 719.9, false), Some((1279, 719)));
        assert_eq!(map(-5.0, 725.0, true), Some((0, 719)));
    }

    #[test]
    fn monitor_pixels_and_dpi_only_determine_the_initial_resolution() {
        let mut settings = Display::default();
        let monitor = |d: Display, scale| d.desktop(3840, 2160, scale);
        for (scale, w, h) in [
            (1.0, 3840, 2160),
            (1.25, 3072, 1728),
            (1.5, 2560, 1440),
            (2.0, 1920, 1080),
        ] {
            assert_eq!(monitor(settings, scale), DesktopSize::fit(w, h));
        }
        settings.set_scale("150%").unwrap();
        assert_eq!(monitor(settings, 2.0), DesktopSize::fit(2560, 1440));
        settings.set_resolution("1280x720").unwrap();
        assert_eq!(monitor(settings, 1.0), DesktopSize::fit(1280, 720));
        settings.set_resolution("auto").unwrap();
        assert_eq!(monitor(settings, 1.0), DesktopSize::fit(2560, 1440));
    }

    #[test]
    fn bounds_preserve_shape_and_never_exceed_the_wire_limits() {
        let d = Display::default();
        assert_eq!(d.desktop(5120, 1440, 1.0), DesktopSize::fit(3840, 1080));
        assert_eq!(d.desktop(1280, 720, 2.0), DesktopSize::fit(854, 480));
        assert_eq!(d.desktop(1920, 1080, 0.0), DesktopSize::fit(1920, 1080));
        for (w, h) in [
            (0, 0),
            (1, u32::MAX),
            (1920, 1080),
            (1366, 768),
            (2160, 3840),
            (5120, 2880),
        ] {
            for factor in [f64::NAN, 0.0, 1.0, 1.3, 2.0, 4.0] {
                d.desktop(w, h, factor).validate().unwrap();
            }
        }
    }

    #[test]
    fn presets_round_trip_through_native_selectors_and_settings() {
        for (r, name) in Display::resolution_names().iter().enumerate() {
            for (s, percent) in Display::scale_names().iter().enumerate() {
                let expected = Display::selected(r, s);
                assert_eq!(expected.indices(), (r, s));
                let mut parsed = Display::default();
                parsed.set_resolution(name).unwrap();
                parsed.set_scale(percent).unwrap();
                assert_eq!(parsed, expected);
                parsed.set_resolution(&expected.resolution()).unwrap();
                parsed.set_scale(&expected.scale()).unwrap();
                assert_eq!(parsed, expected);
            }
        }
        assert_eq!(
            Display::selected(usize::MAX, usize::MAX),
            Display::default()
        );
    }
}
