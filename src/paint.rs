//! Smooth drawing (gradients, round corners) without an extra library. Coordinates are always those of the main window.
use windows::Win32::{Foundation::*, Graphics::Gdi::*};

pub type Rgb = [f32; 3];
// Graphite steps from unslop (Damir Sokolovsky, CC BY 4.0), amber accent like a meter display.
pub const TOP: Rgb = [28.0, 28.0, 30.0];
const BOTTOM: Rgb = [12.0, 12.0, 13.0];
pub const FIELD: Rgb = [35.0, 35.0, 37.0];
pub const LIGHT: Rgb = [237.0; 3];
pub const TEXT: Rgb = LIGHT;
pub const SECOND: Rgb = [161.0, 161.0, 166.0];
pub const MUTED: Rgb = [133.0, 133.0, 139.0];
pub const ACCENT: Rgb = [224.0, 166.0, 74.0];

pub fn colorref(c: Rgb) -> COLORREF { COLORREF(c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16) }

fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb { std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t.clamp(0.0, 1.0)) }

/// Share of the pixel (centre x, y) that lies inside the rounded rectangle.
fn coverage(r: &RECT, radius: f32, x: f32, y: f32) -> f32 {
    let dx = (r.left as f32 + radius - x).max(x - (r.right as f32 - radius)).max(0.0);
    let dy = (r.top as f32 + radius - y).max(y - (r.bottom as f32 - radius)).max(0.0);
    (radius - dx.hypot(dy) + 0.5).clamp(0.0, 1.0)
}

pub struct Canvas<'a> { dc: HDC, px: &'a mut [u32], area: RECT }

impl Canvas<'_> {
    fn each(&mut self, r: RECT, f: impl Fn(i32, i32, Rgb) -> Rgb) {
        unsafe { let _ = GdiFlush(); }
        let a = self.area;
        for y in r.top.max(a.top)..r.bottom.min(a.bottom) {
            for x in r.left.max(a.left)..r.right.min(a.right) {
                let p = &mut self.px[((y - a.top) * (a.right - a.left) + x - a.left) as usize];
                let c = f(x, y, [(*p >> 16 & 255) as f32, (*p >> 8 & 255) as f32, (*p & 255) as f32]);
                *p = (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
            }
        }
    }

    /// Neutral gradient from charcoal to near black.
    pub fn background(&mut self, h: i32) {
        self.each(self.area, |x, y, _| {
            // Slight noise prevents visible bands in the dark gradient.
            let noise = ((x.wrapping_mul(73) ^ y.wrapping_mul(151)) & 15) as f32 / 16.0;
            mix(TOP, BOTTOM, y as f32 / h.max(1) as f32).map(|v| v + noise)
        });
    }

    pub fn round(&mut self, r: RECT, radius: i32, color: Rgb, alpha: f32) {
        self.each(r, |x, y, old| mix(old, color, alpha * coverage(&r, radius as f32, x as f32 + 0.5, y as f32 + 0.5)));
    }

    pub fn text(&mut self, font: HFONT, s: &str, mut r: RECT, color: Rgb, flags: DRAW_TEXT_FORMAT) {
        let mut s: Vec<u16> = s.encode_utf16().collect();
        if s.is_empty() { return }
        unsafe {
            let old = SelectObject(self.dc, font.into());
            SetTextColor(self.dc, colorref(color));
            DrawTextW(self.dc, &mut s, &mut r, flags | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
            SelectObject(self.dc, old);
        }
    }
}

/// Draws `area` in memory first, then copies it to `dst` without flicker.
pub fn paint(target: HDC, dst: POINT, area: RECT, f: impl FnOnce(&mut Canvas)) {
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    if w <= 0 || h <= 0 { return }
    unsafe {
        let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default()
        }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(Some(target), &info, DIB_RGB_COLORS, &mut bits, None, 0) else { return };
        let dc = CreateCompatibleDC(Some(target));
        let old = SelectObject(dc, bmp.into());
        let _ = SetViewportOrgEx(dc, -area.left, -area.top, None);
        SetBkMode(dc, TRANSPARENT);
        f(&mut Canvas { dc, px: std::slice::from_raw_parts_mut(bits as *mut u32, (w * h) as usize), area });
        let _ = BitBlt(target, dst.x, dst.y, w, h, Some(dc), area.left, area.top, SRCCOPY);
        SelectObject(dc, old);
        let _ = DeleteDC(dc);
        let _ = DeleteObject(bmp.into());
    }
}

#[test]
fn round_corners() {
    let r = RECT { left: 0, top: 0, right: 100, bottom: 40 };
    assert_eq!(coverage(&r, 10.0, 50.0, 20.0), 1.0); // centre is full
    assert_eq!(coverage(&r, 10.0, 0.5, 0.5), 0.0); // corner is empty
    assert_eq!(coverage(&r, 10.0, 0.5, 20.5), 1.0); // straight edge is full
}
