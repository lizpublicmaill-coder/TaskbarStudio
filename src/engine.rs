//! Resident helper: one small Win32 process (no GPU, no UI toolkit) that runs the dock,
#![allow(clippy::too_many_arguments)]
//! themes the frames of other apps' windows and keeps the taskbar effects applied.
//! Everything is undone when it exits; `--restore` also works if it ever dies.

use crate::platform::{self, Backup, wide};
use crate::settings::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Globalization::{DATE_SHORTDATE, GetDateFormatEx};
use windows_sys::Win32::Graphics::Dwm::{
    DWM_THUMBNAIL_PROPERTIES, DWM_TNP_OPACITY, DWM_TNP_RECTDESTINATION, DWM_TNP_SOURCECLIENTAREAONLY, DWM_TNP_VISIBLE, DwmGetWindowAttribute,
    DwmQueryThumbnailSourceSize, DwmRegisterThumbnail, DwmSetWindowAttribute, DwmUnregisterThumbnail, DwmUpdateThumbnailProperties,
};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, GetCurrentProcessId, GetSystemTimes, OpenProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW, WaitForSingleObject,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{KEYEVENTF_KEYUP, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, VK_LWIN, keybd_event};
use windows_sys::Win32::UI::Shell::*;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_THEME: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;
const WM_BAR: u32 = WM_APP + 3;
const TICK_MS: u32 = 500;
const WM_MOUSELEAVE: u32 = 0x02A3;

// Hover preview geometry, in 96-dpi pixels.
const PV_W: f32 = 220.0;
const PV_H: f32 = 124.0;
const PV_TITLE: f32 = 26.0;
const PV_CLOSE: f32 = 20.0;
const PV_MAX: usize = 8;

/// The picture area of a preview cell.
fn pv_slot(cell: [i32; 4], s: f32) -> [i32; 4] {
    let px = |v: f32| (v * s).round() as i32;
    [cell[0] + px(6.0), cell[1] + px(PV_TITLE), cell[2] - px(12.0), px(PV_H) - px(6.0)]
}

/// Ask DWM to draw `src` inside `dst`, scaled down to fit `slot`. Returns the thumbnail handle or 0.
fn register_thumb(dst: HWND, src: HWND, slot: [i32; 4]) -> isize {
    unsafe {
        let mut t: isize = 0;
        if DwmRegisterThumbnail(dst, src, &mut t) < 0 || t == 0 {
            return 0;
        }
        let mut size = SIZE { cx: 0, cy: 0 };
        let (mut w, mut h) = (slot[2], slot[3]);
        if DwmQueryThumbnailSourceSize(t, &mut size) >= 0 && size.cx > 0 && size.cy > 0 {
            let k = (slot[2] as f32 / size.cx as f32).min(slot[3] as f32 / size.cy as f32).min(1.0);
            w = ((size.cx as f32 * k) as i32).max(1);
            h = ((size.cy as f32 * k) as i32).max(1);
        }
        let (x, y) = (slot[0] + (slot[2] - w) / 2, slot[1] + (slot[3] - h) / 2);
        let props = DWM_THUMBNAIL_PROPERTIES {
            dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE | DWM_TNP_OPACITY | DWM_TNP_SOURCECLIENTAREAONLY,
            rcDestination: RECT { left: x, top: y, right: x + w, bottom: y + h },
            rcSource: zeroed(),
            opacity: 255,
            fVisible: 1,
            fSourceClientAreaOnly: 0,
        };
        DwmUpdateThumbnailProperties(t, &props);
        t
    }
}

static MSG_WND: AtomicIsize = AtomicIsize::new(0);
thread_local! {
    static ENGINE: RefCell<Option<Engine>> = const { RefCell::new(None) };
}

/// Run `f` on the engine unless it is already borrowed (re-entrant window messages).
fn with<R>(f: impl FnOnce(&mut Engine) -> R) -> Option<R> {
    ENGINE.with(|cell| {
        let mut guard = cell.try_borrow_mut().ok()?;
        guard.as_mut().map(f)
    })
}

// ---------------------------------------------------------------- drawing

/// 32-bit premultiplied-alpha bitmap that we draw into ourselves, then copy to the window.
struct Canvas {
    w: i32,
    h: i32,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
}

impl Canvas {
    fn new(w: i32, h: i32) -> Option<Self> {
        unsafe {
            let screen = GetDC(null_mut());
            let dc = CreateCompatibleDC(screen);
            ReleaseDC(null_mut(), screen);
            let mut bmi: BITMAPINFO = zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut c_void = null_mut();
            let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp);
            Some(Self { w, h, dc, bmp, old, bits: bits.cast() })
        }
    }

    fn px(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }

    fn clear(&mut self) {
        self.px().fill(0);
    }

    /// Source-over a straight-alpha colour onto one pixel.
    fn blend(&mut self, x: i32, y: i32, rgb: [u8; 3], a: u32) {
        if a == 0 || x < 0 || y < 0 || x >= self.w || y >= self.h {
            return;
        }
        let w = self.w;
        let p = &mut self.px()[(y * w + x) as usize];
        let [r, g, b] = rgb.map(u32::from);
        *p = over(*p, a, r * a / 255, g * a / 255, b * a / 255);
    }

    fn rrect(&mut self, x: i32, y: i32, w: i32, h: i32, r: f32, rgb: [u8; 3], alpha: u32) {
        let (cx, cy, hw, hh) = (x as f32 + w as f32 / 2.0, y as f32 + h as f32 / 2.0, w as f32 / 2.0, h as f32 / 2.0);
        for py in y.max(0)..(y + h).min(self.h) {
            for px in x.max(0)..(x + w).min(self.w) {
                let c = coverage(px as f32 + 0.5, py as f32 + 0.5, cx, cy, hw, hh, r);
                self.blend(px, py, rgb, (c * alpha as f32) as u32);
            }
        }
    }

    fn ring(&mut self, x: i32, y: i32, w: i32, h: i32, r: f32, sw: f32, rgb: [u8; 3], alpha: u32) {
        let (cx, cy, hw, hh) = (x as f32 + w as f32 / 2.0, y as f32 + h as f32 / 2.0, w as f32 / 2.0, h as f32 / 2.0);
        for py in y.max(0)..(y + h).min(self.h) {
            for px in x.max(0)..(x + w).min(self.w) {
                let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
                let outer = coverage(fx, fy, cx, cy, hw, hh, r);
                let inner = coverage(fx, fy, cx, cy, hw - sw, hh - sw, (r - sw).max(0.0));
                self.blend(px, py, rgb, ((outer - inner).max(0.0) * alpha as f32) as u32);
            }
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

/// Premultiplied source-over for packed ARGB.
fn over(dst: u32, sa: u32, sr: u32, sg: u32, sb: u32) -> u32 {
    let inv = 255 - sa;
    let a = sa + (dst >> 24) * inv / 255;
    let r = sr + ((dst >> 16) & 255) * inv / 255;
    let g = sg + ((dst >> 8) & 255) * inv / 255;
    let b = sb + (dst & 255) * inv / 255;
    (a.min(255) << 24) | (r.min(255) << 16) | (g.min(255) << 8) | b.min(255)
}

/// Anti-aliased coverage of a rounded rectangle at a pixel centre.
fn coverage(x: f32, y: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let r = r.min(hw).min(hh).max(0.0);
    let (qx, qy) = ((x - cx).abs() - (hw - r), (y - cy).abs() - (hh - r));
    let d = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - r;
    (0.5 - d).clamp(0.0, 1.0)
}

/// Filled triangle, anti-aliased by 4x4 supersampling.
fn tri(cv: &mut Canvas, p: [(f32, f32); 3], rgb: [u8; 3]) {
    let (min_x, max_x) = (p.iter().map(|q| q.0).fold(f32::MAX, f32::min).floor() as i32, p.iter().map(|q| q.0).fold(f32::MIN, f32::max).ceil() as i32);
    let (min_y, max_y) = (p.iter().map(|q| q.1).fold(f32::MAX, f32::min).floor() as i32, p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil() as i32);
    let side = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let mut hit = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let q = (x as f32 + (sx as f32 + 0.5) / 4.0, y as f32 + (sy as f32 + 0.5) / 4.0);
                    let (a, b, c) = (side(p[0], p[1], q), side(p[1], p[2], q), side(p[2], p[0], q));
                    if (a >= 0.0 && b >= 0.0 && c >= 0.0) || (a <= 0.0 && b <= 0.0 && c <= 0.0) {
                        hit += 1;
                    }
                }
            }
            cv.blend(x, y, rgb, hit * 255 / 16);
        }
    }
}

/// Anti-aliased line segment with round ends (used for the chevron and the close cross).
fn seg(cv: &mut Canvas, a: (f32, f32), b: (f32, f32), th: f32, rgb: [u8; 3], alpha: u32) {
    let (min_x, max_x) = ((a.0.min(b.0) - th).floor() as i32, (a.0.max(b.0) + th).ceil() as i32);
    let (min_y, max_y) = ((a.1.min(b.1) - th).floor() as i32, (a.1.max(b.1) + th).ceil() as i32);
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = (dx * dx + dy * dy).max(0.0001);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let t = (((fx - a.0) * dx + (fy - a.1) * dy) / len2).clamp(0.0, 1.0);
            let d = ((fx - a.0 - t * dx).powi(2) + (fy - a.1 - t * dy).powi(2)).sqrt();
            let c = (th / 2.0 + 0.5 - d).clamp(0.0, 1.0);
            cv.blend(x, y, rgb, (c * alpha as f32) as u32);
        }
    }
}

/// Shorten `s` with an ellipsis until it fits in `max` pixels.
fn fit_text(scratch: &Canvas, font: HFONT, s: &str, max: i32) -> String {
    let s: String = s.chars().take(120).collect();
    if text_w(scratch, font, &s) <= max {
        return s;
    }
    let mut chars: Vec<char> = s.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let t: String = chars.iter().collect::<String>().trim_end().to_string() + "\u{2026}";
        if text_w(scratch, font, &t) <= max {
            return t;
        }
    }
    String::new()
}

/// Press a Windows shortcut such as Win+A.
fn win_combo(key: u8) {
    unsafe {
        keybd_event(VK_LWIN as u8, 0, 0, 0);
        keybd_event(key, 0, 0, 0);
        keybd_event(key, 0, KEYEVENTF_KEYUP, 0);
        keybd_event(VK_LWIN as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

fn text_w(scratch: &Canvas, font: HFONT, s: &str) -> i32 {
    unsafe {
        let old = SelectObject(scratch.dc, font);
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut size = SIZE { cx: 0, cy: 0 };
        GetTextExtentPoint32W(scratch.dc, w.as_ptr(), w.len() as i32, &mut size);
        SelectObject(scratch.dc, old);
        size.cx
    }
}

/// GDI draws white-on-black into a scratch bitmap; that brightness becomes our alpha, so text
/// stays correct on a see-through window.
fn draw_text(dst: &mut Canvas, scratch: &mut Canvas, font: HFONT, s: &str, x: i32, y: i32, rgb: [u8; 3], alpha: u32) {
    if s.is_empty() {
        return;
    }
    scratch.clear();
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut size = SIZE { cx: 0, cy: 0 };
    unsafe {
        let old = SelectObject(scratch.dc, font);
        SetBkMode(scratch.dc, TRANSPARENT as i32);
        SetTextColor(scratch.dc, 0x00FF_FFFF);
        GetTextExtentPoint32W(scratch.dc, w.as_ptr(), w.len() as i32, &mut size);
        TextOutW(scratch.dc, 0, 0, w.as_ptr(), w.len() as i32);
        SelectObject(scratch.dc, old);
    }
    let (tw, th) = (size.cx.min(scratch.w), size.cy.min(scratch.h));
    let sw = scratch.w;
    for iy in 0..th {
        for ix in 0..tw {
            let cov = scratch.px()[(iy * sw + ix) as usize] & 0xFF;
            dst.blend(x + ix, y + iy, rgb, cov * alpha / 255);
        }
    }
}

struct Icon {
    w: i32,
    h: i32,
    /// Premultiplied ARGB.
    px: Vec<u32>,
}

/// Read an HICON's pixels into memory so the handle does not have to be kept.
fn decode_icon(icon: HICON) -> Option<Icon> {
    unsafe {
        let mut info: ICONINFO = zeroed();
        if GetIconInfo(icon, &mut info) == 0 {
            return None;
        }
        let result = (|| {
            if info.hbmColor.is_null() {
                return None;
            }
            let mut bm: BITMAP = zeroed();
            if GetObjectW(info.hbmColor, size_of::<BITMAP>() as i32, (&mut bm as *mut BITMAP).cast()) == 0 {
                return None;
            }
            let (w, h) = (bm.bmWidth, bm.bmHeight);
            if w <= 0 || h <= 0 || w > 512 || h > 512 {
                return None;
            }
            let mut bmi: BITMAPINFO = zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;
            let n = (w * h) as usize;
            let mut color = vec![0u32; n];
            let screen = GetDC(null_mut());
            let got = GetDIBits(screen, info.hbmColor, 0, h as u32, color.as_mut_ptr().cast(), &mut bmi, DIB_RGB_COLORS);
            let mut mask = vec![0u32; n];
            let have_mask = !info.hbmMask.is_null()
                && GetDIBits(screen, info.hbmMask, 0, h as u32, mask.as_mut_ptr().cast(), &mut bmi, DIB_RGB_COLORS) != 0;
            ReleaseDC(null_mut(), screen);
            if got == 0 {
                return None;
            }
            let has_alpha = color.iter().any(|p| p >> 24 != 0);
            let px = color
                .iter()
                .enumerate()
                .map(|(i, &p)| {
                    let a = if has_alpha {
                        p >> 24
                    } else if have_mask && mask[i] & 0xFF_FFFF != 0 {
                        0
                    } else {
                        255
                    };
                    let (r, g, b) = ((p >> 16) & 255, (p >> 8) & 255, p & 255);
                    if has_alpha { (a << 24) | (r << 16) | (g << 8) | b } else { (a << 24) | ((r * a / 255) << 16) | ((g * a / 255) << 8) | (b * a / 255) }
                })
                .collect();
            Some(Icon { w, h, px })
        })();
        DeleteObject(info.hbmColor);
        DeleteObject(info.hbmMask);
        result
    }
}

fn draw_icon(dst: &mut Canvas, ic: &Icon, x: i32, y: i32, size: i32, alpha: u32) {
    let (sx, sy) = (ic.w as f32 / size as f32, ic.h as f32 / size as f32);
    let at = |ix: i32, iy: i32| ic.px[(iy.clamp(0, ic.h - 1) * ic.w + ix.clamp(0, ic.w - 1)) as usize];
    for dy in 0..size {
        for dx in 0..size {
            let (fx, fy) = ((dx as f32 + 0.5) * sx - 0.5, (dy as f32 + 0.5) * sy - 0.5);
            let (x0, y0) = (fx.floor() as i32, fy.floor() as i32);
            let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
            let mut ch = [0f32; 4];
            for (ox, oy, wgt) in [(0, 0, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)] {
                let p = at(x0 + ox, y0 + oy);
                for (k, shift) in [24, 16, 8, 0].into_iter().enumerate() {
                    ch[k] += ((p >> shift) & 255) as f32 * wgt;
                }
            }
            let [a, r, g, b] = ch.map(|v| (v * alpha as f32 / 255.0) as u32);
            if a == 0 || x + dx < 0 || y + dy < 0 || x + dx >= dst.w || y + dy >= dst.h {
                continue;
            }
            let w = dst.w;
            let p = &mut dst.px()[((y + dy) * w + x + dx) as usize];
            *p = over(*p, a, r, g, b);
        }
    }
}

// ---------------------------------------------------------------- dock model

#[derive(Clone)]
struct Item {
    key: String,
    exe: String,
    hwnds: Vec<HWND>,
    pinned: bool,
    active: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Hit {
    Start,
    App(usize),
    Shelf,
    Media(u8),
    Chevron,
    Clock,
}

#[derive(Default)]
struct Orig {
    dark: Option<u32>,
    backdrop: bool,
    colors: bool,
    corner: bool,
}

/// One window shown in the hover preview.
struct PvWin {
    hwnd: HWND,
    title: String,
    thumb: isize,
    /// Cell rectangle inside the preview window.
    cell: [i32; 4],
}

struct Engine {
    msg: HWND,
    stop: HANDLE,
    stamp: Option<std::time::SystemTime>,
    effects: Effects,
    dock_cfg: Dock,
    theme: WinTheme,
    flags: Backup,
    ticks: u32,
    hooks: Vec<HWINEVENTHOOK>,
    // dock
    dock: HWND,
    canvas: Option<Canvas>,
    scratch: Option<Canvas>,
    fonts: Option<(HFONT, HFONT, HFONT, u32)>,
    geom: Option<(i32, i32, i32, i32, i32)>,
    items: Vec<Item>,
    order: Vec<String>,
    icons: HashMap<String, Option<Icon>>,
    hits: Vec<([i32; 4], Hit)>,
    hover: Option<Hit>,
    tracking: bool,
    blocks: Vec<(String, String)>,
    sig: String,
    dirty: bool,
    cpu: (u64, u64),
    cpu_pct: u32,
    held: bool,
    hidden: bool,
    shown: bool,
    bar_registered: bool,
    bar_sig: (i32, i32, i32, i32, bool),
    last_tb: i32,
    shelf: Vec<String>,
    note: Option<(String, u32, Instant)>,
    // hover preview
    pv: HWND,
    pv_canvas: Option<Canvas>,
    pv_wins: Vec<PvWin>,
    pv_key: String,
    pv_hover: Option<(usize, bool)>,
    pv_miss: u8,
    pv_tracking: bool,
    pv_s: f32,
    // window theming
    themed: HashMap<isize, Orig>,
    pids: HashMap<u32, String>,
}

impl Engine {
    fn new(msg: HWND, stop: HANDLE) -> Self {
        Self {
            msg,
            stop,
            stamp: None,
            effects: Effects::default(),
            dock_cfg: Dock::default(),
            theme: WinTheme::default(),
            flags: platform::load_flags(),
            ticks: 0,
            hooks: Vec::new(),
            dock: null_mut(),
            canvas: None,
            scratch: None,
            fonts: None,
            geom: None,
            items: Vec::new(),
            order: Vec::new(),
            icons: HashMap::new(),
            hits: Vec::new(),
            hover: None,
            tracking: false,
            blocks: Vec::new(),
            sig: String::new(),
            dirty: true,
            cpu: (0, 0),
            cpu_pct: 0,
            held: false,
            hidden: false,
            shown: true,
            bar_registered: false,
            bar_sig: (0, 0, 0, 0, false),
            last_tb: 0,
            shelf: Vec::new(),
            note: None,
            pv: null_mut(),
            pv_canvas: None,
            pv_wins: Vec::new(),
            pv_key: String::new(),
            pv_hover: None,
            pv_miss: 0,
            pv_tracking: false,
            pv_s: 1.0,
            themed: HashMap::new(),
            pids: HashMap::new(),
        }
    }

    fn active(&self) -> bool {
        self.effects.active() || self.dock_cfg.enabled || self.theme.active()
    }

    // ------------------------------------------------------- configuration

    fn reload(&mut self, force: bool) {
        let stamp = std::fs::metadata(Config::path()).and_then(|m| m.modified()).ok();
        if !force && stamp == self.stamp {
            return;
        }
        self.stamp = stamp;
        let cfg = Config::load();
        self.flags = platform::load_flags();
        self.effects = cfg.applied.unwrap_or_default();
        let theme = cfg.applied_theme.unwrap_or_default();
        if theme != self.theme {
            self.revert_themes();
            self.theme = theme;
            self.theme_pass();
        }
        let dock = cfg.applied_dock.unwrap_or_default();
        if dock != self.dock_cfg {
            let was = self.dock_cfg.enabled;
            self.dock_cfg = dock;
            self.geom = None;
            self.dirty = true;
            if self.dock_cfg.enabled {
                self.create_dock();
                self.apply_look();
            } else if was {
                self.destroy_dock();
            }
        }
        if !self.active() {
            unsafe { PostQuitMessage(0) };
        }
    }

    fn tick(&mut self) {
        self.ticks = self.ticks.wrapping_add(1);
        unsafe {
            if WaitForSingleObject(self.stop, 0) == WAIT_OBJECT_0 {
                PostQuitMessage(0);
                return;
            }
        }
        self.reload(false);
        platform::tick_effects(&self.effects, &mut self.flags);
        if self.dock_cfg.enabled && !self.dock.is_null() {
            if self.dock_cfg.taskbar == TaskbarMode::Keep {
                // Follow the Windows taskbar if its size or place changes.
                let tb = taskbar_top(primary_monitor().0);
                if tb != self.last_tb {
                    self.last_tb = tb;
                    self.geom = None;
                }
                // Put the Windows taskbar back exactly as it was, if we had touched it.
                self.release_taskbar();
            } else {
                self.hold_taskbar();
            }
            self.refresh();
            self.fullscreen_check();
        }
        if self.theme.active() && self.ticks.is_multiple_of(6) {
            self.theme_pass();
        }
        if self.ticks % 20 == 1 {
            self.tray(NIM_MODIFY);
        }
    }

    fn on_explorer_restart(&mut self) {
        self.tray(NIM_ADD);
        self.bar_registered = false;
        self.geom = None;
        self.dirty = true;
    }

    // --------------------------------------------------- Windows taskbar

    fn hold_taskbar(&mut self) {
        if !self.held {
            platform::with_backup(|b| {
                b.auto_hide.get_or_insert_with(platform::auto_hide);
            });
            self.held = true;
        }
        if !platform::auto_hide() {
            platform::set_auto_hide(true);
        }
        if self.dock_cfg.taskbar == TaskbarMode::Hide {
            platform::hide_taskbars();
            if !self.hidden {
                platform::with_backup(|b| b.hid = true);
                self.hidden = true;
            }
        } else if self.hidden {
            platform::release_taskbar_visibility();
            platform::with_backup(|b| b.hid = false);
            self.hidden = false;
        }
    }

    fn release_taskbar(&mut self) {
        if self.held {
            platform::release_taskbar();
            self.held = false;
            self.hidden = false;
        }
    }

    // ------------------------------------------------------------- dock

    fn create_dock(&mut self) {
        if !self.dock.is_null() {
            return;
        }
        unsafe {
            self.dock = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_ACCEPTFILES,
                wide("TaskbarStudioDock").as_ptr(),
                wide("Taskbar Studio dock").as_ptr(),
                WS_POPUP,
                0,
                0,
                10,
                10,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            if self.dock.is_null() {
                return;
            }
        }
        self.apply_look();
        self.shown = true;
        self.dirty = true;
    }

    fn apply_look(&self) {
        if !self.dock.is_null() {
            let look = self.dock_cfg.look();
            platform::set_accent(self.dock, look.material, look.abgr());
        }
    }

    fn destroy_dock(&mut self) {
        self.hide_preview();
        unsafe {
            if self.bar_registered {
                let mut abd = self.appbar_data();
                SHAppBarMessage(ABM_REMOVE, &mut abd);
                self.bar_registered = false;
            }
            if !self.dock.is_null() {
                DestroyWindow(self.dock);
                self.dock = null_mut();
            }
        }
        self.canvas = None;
        self.geom = None;
        self.hits.clear();
        self.release_taskbar();
    }

    fn appbar_data(&self) -> APPBARDATA {
        let mut abd: APPBARDATA = unsafe { zeroed() };
        abd.cbSize = size_of::<APPBARDATA>() as u32;
        abd.hWnd = self.dock;
        abd.uCallbackMessage = WM_BAR;
        abd
    }

    /// Reserve screen space so maximised windows stop at the dock.
    fn reserve_space(&mut self, mon: RECT, thickness: i32) {
        let want = (mon.left, mon.top, mon.right, thickness, self.dock_cfg.reserve);
        if want == self.bar_sig {
            return;
        }
        self.bar_sig = want;
        unsafe {
            if !self.dock_cfg.reserve {
                if self.bar_registered {
                    let mut abd = self.appbar_data();
                    SHAppBarMessage(ABM_REMOVE, &mut abd);
                    self.bar_registered = false;
                }
                return;
            }
            let mut abd = self.appbar_data();
            if !self.bar_registered {
                SHAppBarMessage(ABM_NEW, &mut abd);
                self.bar_registered = true;
            }
            let top = self.dock_cfg.edge == Edge::Top;
            abd.uEdge = if top { ABE_TOP } else { ABE_BOTTOM };
            abd.rc = mon;
            if top {
                abd.rc.bottom = mon.top + thickness;
            } else {
                abd.rc.top = mon.bottom - thickness;
            }
            SHAppBarMessage(ABM_QUERYPOS, &mut abd);
            if top {
                abd.rc.bottom = abd.rc.top + thickness;
            } else {
                abd.rc.top = abd.rc.bottom - thickness;
            }
            SHAppBarMessage(ABM_SETPOS, &mut abd);
        }
    }

    fn fullscreen_check(&mut self) {
        unsafe {
            let fg = GetForegroundWindow();
            let mut cover = false;
            if !fg.is_null() && fg != self.dock {
                let mut class = [0u16; 64];
                let n = GetClassNameW(fg, class.as_mut_ptr(), 64) as usize;
                let class = String::from_utf16_lossy(&class[..n]);
                let shell = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&class.as_str());
                let mut r: RECT = zeroed();
                let mut mi: MONITORINFO = zeroed();
                mi.cbSize = size_of::<MONITORINFO>() as u32;
                GetWindowRect(fg, &mut r);
                let caption = GetWindowLongPtrW(fg, GWL_STYLE) as u32 & WS_CAPTION == WS_CAPTION;
                if !shell && !caption && GetMonitorInfoW(MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST), &mut mi) != 0 {
                    let m = mi.rcMonitor;
                    cover = r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom;
                }
            }
            if cover == self.shown {
                if cover {
                    self.hide_preview();
                }
                self.shown = !cover;
                ShowWindow(self.dock, if cover { SW_HIDE } else { SW_SHOWNOACTIVATE });
            }
        }
    }

    // --------------------------------------------------------- model

    fn refresh(&mut self) {
        // CPU load from kernel/user times.
        unsafe {
            let (mut idle, mut kernel, mut user): (FILETIME, FILETIME, FILETIME) = (zeroed(), zeroed(), zeroed());
            if GetSystemTimes(&mut idle, &mut kernel, &mut user) != 0 {
                let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
                let (i, total) = (f(idle), f(kernel) + f(user));
                let (di, dt) = (i.wrapping_sub(self.cpu.0), total.wrapping_sub(self.cpu.1));
                if self.cpu.1 != 0 && dt > 0 {
                    self.cpu_pct = (100 * dt.saturating_sub(di) / dt) as u32;
                }
                self.cpu = (i, total);
            }
        }
        self.blocks = self.widget_blocks();

        if self.note.as_ref().is_some_and(|n| n.2.elapsed() > Duration::from_millis(1500)) {
            self.note = None;
        }
        let tasks = running_windows();
        let fg_root = unsafe { GetAncestor(GetForegroundWindow(), GA_ROOT) };
        let mut items: Vec<Item> = self
            .dock_cfg
            .pinned
            .iter()
            .map(|p| Item { key: p.to_lowercase(), exe: p.clone(), hwnds: Vec::new(), pinned: true, active: false })
            .collect();
        for (hwnd, exe) in tasks {
            let uwp = exe.to_lowercase().ends_with("applicationframehost.exe");
            let key = if uwp { format!("uwp:{}", hwnd as usize) } else { exe.to_lowercase() };
            let at = match items.iter().position(|i| i.key == key) {
                Some(i) => i,
                None => {
                    if !self.order.contains(&key) {
                        self.order.push(key.clone());
                    }
                    items.push(Item { key, exe: exe.clone(), hwnds: Vec::new(), pinned: false, active: false });
                    items.len() - 1
                }
            };
            items[at].active |= hwnd == fg_root;
            items[at].hwnds.push(hwnd);
        }
        let pinned = self.dock_cfg.pinned.len();
        let order = &self.order;
        items[pinned..].sort_by_key(|i| order.iter().position(|k| *k == i.key));
        // Icons are decoded once per program; keep the caches bounded.
        if self.icons.len() > 200 {
            self.icons.clear();
        }
        if self.order.len() > 200 {
            self.order.clear();
        }
        for it in &items {
            if !self.icons.contains_key(&it.key) {
                let icon = icon_for(&it.exe, it.hwnds.first().copied());
                self.icons.insert(it.key.clone(), icon);
            }
        }
        let sig = format!(
            "{}|{:?}|{}|{:?}|{}",
            items.iter().map(|i| format!("{}:{}:{}", i.key, i.hwnds.len(), i.active)).collect::<Vec<_>>().join(","),
            self.blocks,
            self.dock_cfg.edge as u8,
            self.note.as_ref().map(|n| (&n.0, n.1)),
            self.shelf.len()
        );
        self.items = items;
        if self.pv_visible() {
            let key = self.pv_key.clone();
            let mut now: Vec<isize> = self.items.iter().find(|it| it.key == key).map(|it| it.hwnds.iter().take(PV_MAX).map(|&h| h as isize).collect()).unwrap_or_default();
            let mut shown: Vec<isize> = self.pv_wins.iter().map(|w| w.hwnd as isize).collect();
            now.sort_unstable();
            shown.sort_unstable();
            if now != shown {
                self.hide_preview();
            }
        }
        if sig != self.sig || self.dirty || self.geom.is_none() {
            self.sig = sig;
            self.dirty = false;
            self.paint();
        }
    }

    fn widget_blocks(&self) -> Vec<(String, String)> {
        let w = self.dock_cfg.widgets;
        let mut out = Vec::new();
        let t = unsafe {
            let mut t = zeroed();
            GetLocalTime(&mut t);
            t
        };
        // Short date in the user's own regional format, like the Windows clock.
        let date = {
            let mut buf = [0u16; 40];
            let n = unsafe { GetDateFormatEx(null(), DATE_SHORTDATE, &t, null(), buf.as_mut_ptr(), buf.len() as i32, null()) };
            if n > 1 { String::from_utf16_lossy(&buf[..n as usize - 1]) } else { format!("{}/{}/{}", t.wMonth, t.wDay, t.wYear) }
        };
        let time = {
            let (h, suffix) = if w.clock24 {
                (t.wHour, "")
            } else {
                (if t.wHour % 12 == 0 { 12 } else { t.wHour % 12 }, if t.wHour < 12 { " AM" } else { " PM" })
            };
            if w.seconds { format!("{:02}:{:02}:{:02}{suffix}", h, t.wMinute, t.wSecond) } else { format!("{:02}:{:02}{suffix}", h, t.wMinute) }
        };
        match (w.clock, w.date) {
            (true, true) => out.push((time, date)),
            (true, false) => out.push((time, String::new())),
            (false, true) => out.push((date, String::new())),
            _ => {}
        }
        if w.cpu {
            out.push((format!("{}%", self.cpu_pct), "CPU".into()));
        }
        if w.memory {
            let mut m: MEMORYSTATUSEX = unsafe { zeroed() };
            m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
            if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 {
                out.push((format!("{}%", m.dwMemoryLoad), "RAM".into()));
            }
        }
        if w.battery {
            let mut p: SYSTEM_POWER_STATUS = unsafe { zeroed() };
            if unsafe { GetSystemPowerStatus(&mut p) } != 0 && p.BatteryLifePercent <= 100 {
                out.push((format!("{}%", p.BatteryLifePercent), if p.ACLineStatus == 1 { "Charging" } else { "Battery" }.into()));
            }
        }
        out
    }

    fn ensure_fonts(&mut self, s: f32, dpi: u32) -> (HFONT, HFONT, HFONT) {
        if let Some((a, b, c, d)) = self.fonts {
            if d == dpi {
                return (a, b, c);
            }
            unsafe {
                DeleteObject(a);
                DeleteObject(b);
                DeleteObject(c);
            }
        }
        let make = |px: f32, weight: i32| unsafe {
            CreateFontW(-(px * s).round() as i32, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, OUT_DEFAULT_PRECIS as u32, CLIP_DEFAULT_PRECIS as u32, ANTIALIASED_QUALITY as u32, (DEFAULT_PITCH | FF_DONTCARE) as u32, wide("Segoe UI").as_ptr())
        };
        let fonts = (make(13.0, 600), make(10.0, 400), make(12.0, 400), dpi);
        self.fonts = Some(fonts);
        (fonts.0, fonts.1, fonts.2)
    }

    fn paint(&mut self) {
        if self.dock.is_null() {
            return;
        }
        let (mon, dpi) = primary_monitor();
        let s = dpi as f32 / 96.0;
        let d = self.dock_cfg.clone();
        let (big, small, _) = self.ensure_fonts(s, dpi);
        if self.scratch.is_none() {
            self.scratch = Canvas::new(640, 96);
        }
        let Some(mut scratch) = self.scratch.take() else { return };
        let px = |v: f32| (v * s).round() as i32;
        let (u, pad, cell, gap) = (px(d.size.icon() as f32), px(10.0), px(d.size.icon() as f32 + 14.0), px(14.0));
        let (card_pad, gap2) = (px(14.0), px(8.0));
        let widths: Vec<i32> = self.blocks.iter().map(|(v, l)| text_w(&scratch, big, v).max(text_w(&scratch, small, l)) + 2 * card_pad).collect();
        let cells_w = cell * (1 + self.items.len() as i32);
        let h = u + 2 * pad;
        let card_h = h - pad;
        let chevron_w = if d.widgets.tray { card_h } else { 0 };
        let n_right = d.widgets.tray as i32 + widths.len() as i32;
        let right_w = if n_right == 0 { 0 } else { gap + chevron_w + widths.iter().sum::<i32>() + gap2 * (n_right - 1) };
        let mw = px(28.0);
        let shelf_w = if d.widgets.shelf { cell } else { 0 };
        let music_w = if d.widgets.music { 3 * mw } else { 0 };
        let w = pad + cells_w + shelf_w + music_w + right_w + pad;
        let margin = px(8.0);
        let mon_w = mon.right - mon.left;
        let x = mon.left + (mon_w - w) / 2;
        // With the Windows taskbar kept, the dock floats just above it.
        let mut area = mon;
        if d.taskbar == TaskbarMode::Keep && d.edge == Edge::Bottom {
            area.bottom = taskbar_top(mon);
        }
        let y = if d.edge == Edge::Top { mon.top + margin } else { area.bottom - margin - h };
        let radius = px(d.radius as f32).min(h / 2);
        let want = (x, y, w, h, radius);
        if self.geom != Some(want) || self.canvas.as_ref().is_none_or(|c| c.w != w || c.h != h) {
            self.geom = Some(want);
            self.canvas = Canvas::new(w, h);
            unsafe {
                // The window is created hidden; this is what makes it appear.
                SetWindowPos(self.dock, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE | if self.shown { SWP_SHOWWINDOW } else { 0 });
                let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, radius * 2, radius * 2);
                if SetWindowRgn(self.dock, region, 1) == 0 {
                    DeleteObject(region);
                }
            }
            self.reserve_space(area, h + 2 * margin);
        }
        let Some(mut cv) = self.canvas.take() else {
            self.scratch = Some(scratch);
            return;
        };
        cv.clear();
        let light = d.light_text();
        let ink: [u8; 3] = if light { [255, 255, 255] } else { [22, 24, 34] };
        if d.material == Material::Solid {
            cv.rrect(0, 0, w, h, radius as f32, d.color, 255);
        }
        cv.ring(0, 0, w, h, radius as f32, (s).max(1.0), ink, if light { 46 } else { 38 });

        self.hits.clear();
        let mut cx = pad;
        let hover_bg = |cv: &mut Canvas, x: i32| cv.rrect(x, pad / 2, cell, h - pad, px(10.0) as f32, ink, 30);
        // Start button: four squares in the accent colour.
        if self.hover == Some(Hit::Start) {
            hover_bg(&mut cv, cx);
        }
        let q = u * 40 / 100;
        let (ox, oy) = (cx + (cell - 2 * q - px(3.0)) / 2, pad + (u - 2 * q - px(3.0)) / 2);
        for (i, j) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            cv.rrect(ox + i * (q + px(3.0)), oy + j * (q + px(3.0)), q, q, px(2.0) as f32, d.accent, 255);
        }
        self.hits.push(([cx, 0, cx + cell, h], Hit::Start));
        cx += cell;
        for (i, it) in self.items.iter().enumerate() {
            if self.hover == Some(Hit::App(i)) {
                hover_bg(&mut cv, cx);
            } else if it.active {
                cv.rrect(cx, pad / 2, cell, h - pad, px(10.0) as f32, ink, 18);
            }
            if let Some(Some(ic)) = self.icons.get(&it.key) {
                draw_icon(&mut cv, ic, cx + (cell - u) / 2, pad, u, if it.hwnds.is_empty() { 200 } else { 255 });
            }
            if !it.hwnds.is_empty() {
                let (dw, dh) = (if it.active { px(14.0) } else { px(5.0) }, px(3.0).max(2));
                cv.rrect(cx + (cell - dw) / 2, pad + u + (pad - dh) / 2 + 1, dw, dh, dh as f32 / 2.0, d.accent, 255);
            }
            if let Some((key, pct, _)) = &self.note {
                if *key == it.key {
                    let label = format!("{pct}%");
                    let tw = text_w(&scratch, small, &label);
                    let (bw, bh) = (tw + px(10.0), px(16.0));
                    cv.rrect(cx + (cell - bw) / 2, pad + (u - bh) / 2, bw, bh, bh as f32 / 2.0, [0, 0, 0], 200);
                    draw_text(&mut cv, &mut scratch, small, &label, cx + (cell - tw) / 2, pad + (u - px(13.0)) / 2, [255, 255, 255], 255);
                }
            }
            self.hits.push(([cx, 0, cx + cell, h], Hit::App(i)));
            cx += cell;
        }
        if d.widgets.shelf {
            if self.hover == Some(Hit::Shelf) {
                hover_bg(&mut cv, cx);
            }
            // A small folder: tab and body.
            let (fw, fh) = (u * 62 / 100, u * 46 / 100);
            let (fx, fy) = (cx + (cell - fw) / 2, pad + (u - fh) / 2 + px(2.0));
            cv.rrect(fx, fy - px(3.0), fw * 2 / 5, px(6.0), px(2.0) as f32, d.accent, 200);
            cv.rrect(fx, fy, fw, fh, px(3.0) as f32, d.accent, 255);
            if !self.shelf.is_empty() {
                let label = self.shelf.len().min(99).to_string();
                let tw = text_w(&scratch, small, &label);
                draw_text(&mut cv, &mut scratch, small, &label, fx + (fw - tw) / 2, fy + (fh - px(13.0)) / 2, if d.accent.iter().map(|&c| c as u32).sum::<u32>() > 450 { [20, 22, 30] } else { [255, 255, 255] }, 255);
            }
            self.hits.push(([cx, 0, cx + cell, h], Hit::Shelf));
            cx += cell;
        }
        if d.widgets.music {
            let g = px(6.0) as f32;
            for k in 0..3u8 {
                if self.hover == Some(Hit::Media(k)) {
                    cv.rrect(cx, pad / 2, mw, h - pad, px(10.0) as f32, ink, 30);
                }
                let (gx, gy) = (cx as f32 + mw as f32 / 2.0, h as f32 / 2.0);
                match k {
                    0 => {
                        cv.rrect((gx - g) as i32 - 1, (gy - g) as i32, px(2.0).max(2), (2.0 * g) as i32, 0.0, ink, 255);
                        tri(&mut cv, [(gx + g, gy - g), (gx + g, gy + g), (gx - g + 3.0, gy)], ink);
                    }
                    1 => tri(&mut cv, [(gx - g + 1.0, gy - g - 1.0), (gx - g + 1.0, gy + g + 1.0), (gx + g + 2.0, gy)], ink),
                    _ => {
                        cv.rrect((gx + g) as i32 - 1, (gy - g) as i32, px(2.0).max(2), (2.0 * g) as i32, 0.0, ink, 255);
                        tri(&mut cv, [(gx - g, gy - g), (gx - g, gy + g), (gx + g - 3.0, gy)], ink);
                    }
                }
                self.hits.push(([cx, 0, cx + mw, h], Hit::Media(k)));
                cx += mw;
            }
        }
        if n_right > 0 {
            cv.rrect(cx + gap / 2, pad + px(4.0), 1.max(px(1.0)), u - px(8.0), 0.0, ink, 50);
            cx += gap;
            let card_r = px(12.0) as f32;
            if d.widgets.tray {
                let hot = self.hover == Some(Hit::Chevron);
                cv.rrect(cx, pad / 2, chevron_w, card_h, card_r, ink, if hot { 34 } else { 14 });
                cv.ring(cx, pad / 2, chevron_w, card_h, card_r, s.max(1.0), ink, 34);
                let (mx, my, a) = (cx as f32 + chevron_w as f32 / 2.0, h as f32 / 2.0 + 1.0 * s, 5.0 * s);
                seg(&mut cv, (mx - a, my + a / 2.0), (mx, my - a / 2.0), 1.6 * s, ink, 230);
                seg(&mut cv, (mx, my - a / 2.0), (mx + a, my + a / 2.0), 1.6 * s, ink, 230);
                self.hits.push(([cx, 0, cx + chevron_w, h], Hit::Chevron));
                cx += chevron_w + if self.blocks.is_empty() { 0 } else { gap2 };
            }
            let clock_on = d.widgets.clock || d.widgets.date;
            let count = self.blocks.len();
            for (k, ((value, label), bw)) in self.blocks.iter().zip(&widths).enumerate() {
                let is_clock = k == 0 && clock_on;
                let hot = is_clock && self.hover == Some(Hit::Clock);
                cv.rrect(cx, pad / 2, *bw, card_h, card_r, ink, if hot { 34 } else { 14 });
                cv.ring(cx, pad / 2, *bw, card_h, card_r, s.max(1.0), ink, 34);
                let (vh, lh) = (px(17.0), if label.is_empty() { 0 } else { px(13.0) });
                let top = pad / 2 + (card_h - vh - lh) / 2;
                let vw = text_w(&scratch, big, value);
                draw_text(&mut cv, &mut scratch, big, value, cx + (*bw - vw) / 2, top, ink, 255);
                if lh > 0 {
                    let lw = text_w(&scratch, small, label);
                    draw_text(&mut cv, &mut scratch, small, label, cx + (*bw - lw) / 2, top + vh, ink, 150);
                }
                if is_clock {
                    self.hits.push(([cx, 0, cx + *bw, h], Hit::Clock));
                }
                cx += *bw + if k + 1 < count { gap2 } else { 0 };
            }
        }
        self.canvas = Some(cv);
        self.scratch = Some(scratch);
        self.present();
    }

    // ------------------------------------------------------- hover preview
    //
    // Thumbnails are drawn by Windows' own compositor (DWM), so this costs no memory of ours
    // beyond a small canvas that only exists while the popup is open.

    fn pv_visible(&self) -> bool {
        !self.pv.is_null()
    }

    fn on_hover_change(&mut self) {
        unsafe {
            KillTimer(self.dock, 2);
        }
        match self.hover {
            Some(Hit::App(i)) if self.dock_cfg.widgets.previews && self.items.get(i).is_some_and(|it| !it.hwnds.is_empty()) => {
                if self.pv_visible() {
                    if self.pv_key != self.items[i].key {
                        self.show_preview(i);
                    }
                } else {
                    unsafe {
                        SetTimer(self.dock, 2, 350, None);
                    }
                }
            }
            _ => self.hide_preview(),
        }
    }

    fn pv_timer(&mut self, id: usize) {
        match id {
            2 => {
                unsafe {
                    KillTimer(self.dock, 2);
                }
                if let (Some(Hit::App(i)), false) = (self.hover, self.pv_visible()) {
                    self.show_preview(i);
                }
            }
            3 => self.pv_watch(),
            _ => {}
        }
    }

    /// Close the popup once the mouse has left both the dock and the popup for a moment.
    fn pv_watch(&mut self) {
        if self.pv.is_null() || self.dock.is_null() {
            self.hide_preview();
            return;
        }
        unsafe {
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            let rect = |h: HWND| {
                let mut r: RECT = zeroed();
                GetWindowRect(h, &mut r);
                r
            };
            let (a, b) = (rect(self.dock), rect(self.pv));
            let inside = |r: &RECT| r.left < r.right && r.top < r.bottom && p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom;
            // The strip between the two windows, so the mouse can travel from one to the other.
            let (top, bottom) = if b.bottom <= a.top {
                (b.bottom, a.top)
            } else if a.bottom <= b.top {
                (a.bottom, b.top)
            } else {
                (0, 0)
            };
            let bridge = RECT { left: a.left.max(b.left), right: a.right.min(b.right), top, bottom };
            if inside(&a) || inside(&b) || inside(&bridge) {
                self.pv_miss = 0;
            } else {
                self.pv_miss += 1;
                if self.pv_miss >= 2 {
                    self.hide_preview();
                }
            }
        }
    }

    fn free_thumbs(&mut self) {
        for w in &mut self.pv_wins {
            if w.thumb != 0 {
                unsafe {
                    DwmUnregisterThumbnail(w.thumb);
                }
                w.thumb = 0;
            }
        }
    }

    fn hide_preview(&mut self) {
        unsafe {
            if !self.dock.is_null() {
                KillTimer(self.dock, 2);
                KillTimer(self.dock, 3);
            }
        }
        self.free_thumbs();
        if !self.pv.is_null() {
            unsafe {
                DestroyWindow(self.pv);
            }
            self.pv = null_mut();
        }
        self.pv_canvas = None;
        self.pv_wins.clear();
        self.pv_key.clear();
        self.pv_hover = None;
        self.pv_tracking = false;
        self.pv_miss = 0;
    }

    fn show_preview(&mut self, i: usize) {
        self.free_thumbs();
        let Some(it) = self.items.get(i).cloned() else { return };
        let Some((dx, dy, dw, dh, _)) = self.geom else { return };
        if it.hwnds.is_empty() || self.dock.is_null() {
            self.hide_preview();
            return;
        }
        let (mon, dpi) = primary_monitor();
        let s = dpi as f32 / 96.0;
        let px = |v: f32| (v * s).round() as i32;
        let (tw, pad, gap) = (px(PV_W), px(10.0), px(10.0));
        let wins: Vec<HWND> = it.hwnds.iter().copied().take(PV_MAX).collect();
        let n = wins.len() as i32;
        let cols = n.min(4);
        let rows = (n + cols - 1) / cols;
        let cell_h = px(PV_TITLE + PV_H);
        let (w, h) = (pad * 2 + cols * tw + (cols - 1) * gap, pad * 2 + rows * cell_h + (rows - 1) * gap);
        let anchor = self.hits.iter().find(|(_, hit)| *hit == Hit::App(i)).map(|(r, _)| dx + (r[0] + r[2]) / 2).unwrap_or(dx + dw / 2);
        let margin = px(8.0);
        let x = (anchor - w / 2).min(mon.right - margin - w).max(mon.left + margin);
        let y = if self.dock_cfg.edge == Edge::Top { dy + dh + margin } else { dy - margin - h };
        let radius = px(16.0);
        unsafe {
            if self.pv.is_null() {
                self.pv = CreateWindowExW(
                    WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    wide("TaskbarStudioPreview").as_ptr(),
                    wide("Taskbar Studio preview").as_ptr(),
                    WS_POPUP,
                    x,
                    y,
                    w,
                    h,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                );
                if self.pv.is_null() {
                    return;
                }
                let look = self.dock_cfg.look();
                platform::set_accent(self.pv, look.material, look.abgr());
            }
            SetWindowPos(self.pv, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
            let region = CreateRoundRectRgn(0, 0, w + 1, h + 1, radius * 2, radius * 2);
            if SetWindowRgn(self.pv, region, 1) == 0 {
                DeleteObject(region);
            }
        }
        self.pv_canvas = Canvas::new(w, h);
        self.pv_s = s;
        self.pv_key = it.key.clone();
        self.pv_hover = None;
        self.pv_miss = 0;
        self.pv_wins = wins
            .iter()
            .enumerate()
            .map(|(k, &hwnd)| {
                let (col, row) = (k as i32 % cols, k as i32 / cols);
                let cell = [pad + col * (tw + gap), pad + row * (cell_h + gap), tw, cell_h];
                let mut buf = [0u16; 256];
                let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) }.max(0) as usize;
                let mut title = String::from_utf16_lossy(&buf[..len]);
                if title.is_empty() {
                    title = it.exe.rsplit(['\\', '/']).next().unwrap_or("").to_string();
                }
                // Minimised windows have no live picture; those get a big icon instead.
                let thumb = if unsafe { IsIconic(hwnd) } != 0 { 0 } else { register_thumb(self.pv, hwnd, pv_slot(cell, s)) };
                PvWin { hwnd, title, thumb, cell }
            })
            .collect();
        self.paint_preview();
        unsafe {
            ShowWindow(self.pv, SW_SHOWNOACTIVATE);
            SetTimer(self.dock, 3, 150, None);
        }
        self.present_pv();
    }

    fn paint_preview(&mut self) {
        if self.pv.is_null() {
            return;
        }
        let (_, dpi) = primary_monitor();
        let s = self.pv_s;
        let px = |v: f32| (v * s).round() as i32;
        let (_, _, mid) = self.ensure_fonts(dpi as f32 / 96.0, dpi);
        let Some(mut scratch) = self.scratch.take() else { return };
        let Some(mut cv) = self.pv_canvas.take() else {
            self.scratch = Some(scratch);
            return;
        };
        let d = &self.dock_cfg;
        let light = d.light_text();
        let ink: [u8; 3] = if light { [255, 255, 255] } else { [22, 24, 34] };
        cv.clear();
        let (w, h) = (cv.w, cv.h);
        let radius = px(16.0);
        if d.material == Material::Solid {
            cv.rrect(0, 0, w, h, radius as f32, d.color, 255);
        }
        cv.ring(0, 0, w, h, radius as f32, s.max(1.0), ink, if light { 46 } else { 38 });
        let (title_h, ic, close) = (px(PV_TITLE), px(16.0), px(PV_CLOSE));
        for (k, win) in self.pv_wins.iter().enumerate() {
            let [x, y, cw, ch] = win.cell;
            let hot = self.pv_hover.map(|v| v.0) == Some(k);
            cv.rrect(x, y, cw, ch, px(10.0) as f32, ink, if hot { 30 } else { 12 });
            if let Some(Some(icon)) = self.icons.get(&self.pv_key) {
                draw_icon(&mut cv, icon, x + px(8.0), y + (title_h - ic) / 2, ic, 255);
            }
            let tx = x + px(8.0) + ic + px(6.0);
            let title = fit_text(&scratch, mid, &win.title, cw - (tx - x) - close - px(6.0));
            draw_text(&mut cv, &mut scratch, mid, &title, tx, y + (title_h - px(16.0)) / 2, ink, 235);
            let slot = pv_slot(win.cell, s);
            cv.rrect(slot[0], slot[1], slot[2], slot[3], px(8.0) as f32, [0, 0, 0], 70);
            if win.thumb == 0 {
                if let Some(Some(icon)) = self.icons.get(&self.pv_key) {
                    let big = px(48.0);
                    draw_icon(&mut cv, icon, slot[0] + (slot[2] - big) / 2, slot[1] + (slot[3] - big) / 2, big, 150);
                }
            }
            if hot {
                let (bx, by) = (x + cw - close - px(4.0), y + (title_h - close) / 2);
                let on_close = self.pv_hover == Some((k, true));
                if on_close {
                    cv.rrect(bx, by, close, close, px(8.0) as f32, [232, 17, 35], 235);
                }
                let (cx, cy, a) = (bx as f32 + close as f32 / 2.0, by as f32 + close as f32 / 2.0, 4.0 * s);
                let col = if on_close { [255, 255, 255] } else { ink };
                seg(&mut cv, (cx - a, cy - a), (cx + a, cy + a), 1.5 * s, col, 240);
                seg(&mut cv, (cx - a, cy + a), (cx + a, cy - a), 1.5 * s, col, 240);
            }
        }
        self.pv_canvas = Some(cv);
        self.scratch = Some(scratch);
    }

    fn present_pv(&self) {
        if let (Some(cv), false) = (&self.pv_canvas, self.pv.is_null()) {
            unsafe {
                let dc = GetDC(self.pv);
                BitBlt(dc, 0, 0, cv.w, cv.h, cv.dc, 0, 0, SRCCOPY);
                ReleaseDC(self.pv, dc);
            }
        }
    }

    /// Which thumbnail (and whether its close button) is under a point of the popup.
    fn pv_hit(&self, x: i32, y: i32) -> Option<(usize, bool)> {
        let s = self.pv_s;
        let px = |v: f32| (v * s).round() as i32;
        let (title_h, close) = (px(PV_TITLE), px(PV_CLOSE));
        self.pv_wins.iter().enumerate().find_map(|(k, win)| {
            let [cx, cy, cw, ch] = win.cell;
            if x < cx || x >= cx + cw || y < cy || y >= cy + ch {
                return None;
            }
            let (bx, by) = (cx + cw - close - px(4.0), cy + (title_h - close) / 2);
            Some((k, x >= bx && x < bx + close && y >= by && y < by + close))
        })
    }

    fn pv_click(&mut self, k: usize, close: bool) {
        let Some(hwnd) = self.pv_wins.get(k).map(|w| w.hwnd) else { return };
        unsafe {
            if close {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            } else {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                SetForegroundWindow(hwnd);
            }
        }
        self.hide_preview();
    }

    fn present(&self) {
        if let (Some(cv), false) = (&self.canvas, self.dock.is_null()) {
            unsafe {
                let dc = GetDC(self.dock);
                BitBlt(dc, 0, 0, cv.w, cv.h, cv.dc, 0, 0, SRCCOPY);
                ReleaseDC(self.dock, dc);
            }
        }
    }

    fn hit_at(&self, x: i32, y: i32) -> Option<Hit> {
        self.hits.iter().find(|(r, _)| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]).map(|(_, h)| *h)
    }

    fn activate(&mut self, i: usize) {
        let Some(it) = self.items.get(i).cloned() else { return };
        unsafe {
            if it.hwnds.is_empty() {
                platform::open(&it.exe);
                return;
            }
            let fg = GetAncestor(GetForegroundWindow(), GA_ROOT);
            let target = match it.hwnds.iter().position(|&h| h == fg) {
                None => it.hwnds[0],
                Some(_) if it.hwnds.len() == 1 => {
                    ShowWindow(fg, SW_MINIMIZE);
                    return;
                }
                Some(p) => it.hwnds[(p + 1) % it.hwnds.len()],
            };
            if IsIconic(target) != 0 {
                ShowWindow(target, SW_RESTORE);
            }
            SetForegroundWindow(target);
        }
    }

    /// Mouse wheel over a running app: change that app's volume only.
    fn wheel(&mut self, x: i32, y: i32, delta: i32) {
        let Some(Hit::App(i)) = self.hit_at(x, y) else { return };
        let Some(it) = self.items.get(i) else { return };
        if it.hwnds.is_empty() || it.key.starts_with("uwp:") {
            return;
        }
        let step = (delta / 120).clamp(-3, 3) * 5;
        if step == 0 {
            return;
        }
        if let Some(pct) = crate::volume::adjust(&it.exe, step, exe_path) {
            self.note = Some((it.key.clone(), pct, Instant::now()));
            self.dirty = true;
            self.paint();
        }
    }

    fn add_to_shelf(&mut self, files: Vec<String>) {
        for f in files {
            if !self.shelf.iter().any(|s| s.eq_ignore_ascii_case(&f)) && self.shelf.len() < 50 {
                self.shelf.push(f);
            }
        }
        self.save_shelf();
        self.dirty = true;
        self.paint();
    }

    fn save_shelf(&self) {
        let _ = write_json(&data_dir().join("shelf.json"), &self.shelf);
    }

    // ------------------------------------------------------ window theme

    fn exe_name(&mut self, h: HWND) -> String {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(h, &mut pid) };
        if let Some(name) = self.pids.get(&pid) {
            return name.clone();
        }
        let name = exe_path(pid).unwrap_or_default();
        if self.pids.len() > 256 {
            self.pids.clear();
        }
        self.pids.insert(pid, name.clone());
        name
    }

    fn theme_window(&mut self, h: HWND) {
        if !self.theme.active() || self.themed.contains_key(&(h as isize)) {
            return;
        }
        unsafe {
            if IsWindow(h) == 0 || IsWindowVisible(h) == 0 {
                return;
            }
            // Only real framed windows; menus, tooltips, the dock and the shell are left alone.
            let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            if style & WS_CAPTION != WS_CAPTION || pid == GetCurrentProcessId() || GetAncestor(h, GA_ROOT) != h {
                return;
            }
        }
        let exe = self.exe_name(h);
        let t = self.theme.clone();
        let mut orig = Orig::default();
        if !exe.is_empty() && t.excluded(&exe) {
            self.themed.insert(h as isize, orig);
            return;
        }
        if t.titlebar != TitleBar::Leave {
            orig.dark = dwm_get(h, DWMWA_USE_IMMERSIVE_DARK_MODE);
            dwm_set(h, DWMWA_USE_IMMERSIVE_DARK_MODE, (t.titlebar == TitleBar::Dark) as u32);
        }
        if t.backdrop != Backdrop::Leave {
            let kind = match t.backdrop {
                Backdrop::Mica => 2,
                Backdrop::Acrylic => 3,
                _ => 4,
            };
            orig.backdrop = dwm_set(h, DWMWA_SYSTEMBACKDROP_TYPE, kind);
        }
        if t.tint_titles {
            let [r, g, b] = t.color.map(u32::from);
            let colorref = r | (g << 8) | (b << 16);
            let text = if 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32 > 150.0 { 0x0000_0000 } else { 0x00FF_FFFF };
            dwm_set(h, DWMWA_CAPTION_COLOR, colorref);
            dwm_set(h, DWMWA_BORDER_COLOR, colorref);
            dwm_set(h, DWMWA_TEXT_COLOR, text);
            orig.colors = true;
        }
        if t.corners != Corners::Leave {
            let pref = match t.corners {
                Corners::Square => 1,
                Corners::Round => 2,
                _ => 3,
            };
            orig.corner = dwm_set(h, DWMWA_WINDOW_CORNER_PREFERENCE, pref);
        }
        self.themed.insert(h as isize, orig);
    }

    fn theme_pass(&mut self) {
        self.themed.retain(|&h, _| unsafe { IsWindow(h as HWND) != 0 });
        if !self.theme.active() {
            return;
        }
        for h in top_windows() {
            self.theme_window(h);
        }
    }

    fn revert_themes(&mut self) {
        const DEFAULT_COLOR: u32 = 0xFFFF_FFFF;
        for (h, o) in std::mem::take(&mut self.themed) {
            let h = h as HWND;
            if unsafe { IsWindow(h) } == 0 {
                continue;
            }
            if let Some(dark) = o.dark {
                dwm_set(h, DWMWA_USE_IMMERSIVE_DARK_MODE, dark);
            }
            if o.backdrop {
                dwm_set(h, DWMWA_SYSTEMBACKDROP_TYPE, 0);
            }
            if o.colors {
                dwm_set(h, DWMWA_CAPTION_COLOR, DEFAULT_COLOR);
                dwm_set(h, DWMWA_BORDER_COLOR, DEFAULT_COLOR);
                dwm_set(h, DWMWA_TEXT_COLOR, DEFAULT_COLOR);
            }
            if o.corner {
                dwm_set(h, DWMWA_WINDOW_CORNER_PREFERENCE, 0);
            }
        }
    }

    // ---------------------------------------------------------- tray

    fn tray(&self, op: NOTIFY_ICON_MESSAGE) {
        unsafe {
            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.msg;
            nid.uID = 1;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY;
            nid.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
            let mut pmc: PROCESS_MEMORY_COUNTERS = zeroed();
            pmc.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            let mb = if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 { pmc.WorkingSetSize as f32 / 1_048_576.0 } else { 0.0 };
            let tip: Vec<u16> = format!("Taskbar Studio helper: {mb:.1} MB").encode_utf16().take(127).collect();
            nid.szTip[..tip.len()].copy_from_slice(&tip);
            Shell_NotifyIconW(op, &nid);
        }
    }

    /// Undo everything this process changed.
    fn shutdown(&mut self) {
        self.destroy_dock();
        self.revert_themes();
        platform::tick_effects(&Effects::default(), &mut self.flags);
        unsafe {
            for h in self.hooks.drain(..) {
                UnhookWinEvent(h);
            }
            let mut nid: NOTIFYICONDATAW = zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.msg;
            nid.uID = 1;
            Shell_NotifyIconW(NIM_DELETE, &nid);
            if let Some((a, b, c, _)) = self.fonts.take() {
                DeleteObject(a);
                DeleteObject(b);
                DeleteObject(c);
            }
        }
    }
}

// ---------------------------------------------------------------- helpers

const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWA_BORDER_COLOR: u32 = 34;
const DWMWA_CAPTION_COLOR: u32 = 35;
const DWMWA_TEXT_COLOR: u32 = 36;
const DWMWA_SYSTEMBACKDROP_TYPE: u32 = 38;
const DWMWA_CLOAKED: u32 = 14;

/// Older Windows builds reject attributes they do not know; that is not an error for us.
fn dwm_set(h: HWND, attr: u32, value: u32) -> bool {
    unsafe { DwmSetWindowAttribute(h, attr as _, (&value as *const u32).cast(), 4) >= 0 }
}

fn dwm_get(h: HWND, attr: u32) -> Option<u32> {
    let mut value = 0u32;
    (unsafe { DwmGetWindowAttribute(h, attr as _, (&mut value as *mut u32).cast(), 4) } >= 0).then_some(value)
}

pub(crate) fn exe_path(pid: u32) -> Option<String> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(process);
        ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
    }
}

/// Top edge of the Windows taskbar when it sits along the bottom of the monitor, else the monitor bottom.
fn taskbar_top(mon: RECT) -> i32 {
    unsafe {
        let tb = FindWindowW(wide("Shell_TrayWnd").as_ptr(), null());
        if tb.is_null() || IsWindowVisible(tb) == 0 {
            return mon.bottom;
        }
        let mut r: RECT = zeroed();
        GetWindowRect(tb, &mut r);
        let mid = (mon.top + mon.bottom) / 2;
        if r.top > mid && r.top < mon.bottom && r.left < mon.right && r.right > mon.left { r.top } else { mon.bottom }
    }
}

fn primary_monitor() -> (RECT, u32) {
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi: MONITORINFO = zeroed();
        mi.cbSize = size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) != 0 {
            dx = 96;
        }
        (mi.rcMonitor, dx.max(96))
    }
}

unsafe extern "system" fn collect(h: HWND, lparam: LPARAM) -> windows_sys::core::BOOL {
    unsafe { (*(lparam as *mut Vec<HWND>)).push(h) };
    1
}

fn top_windows() -> Vec<HWND> {
    let mut list: Vec<HWND> = Vec::new();
    unsafe { EnumWindows(Some(collect), (&mut list as *mut Vec<HWND>) as LPARAM) };
    list
}

/// Windows that would have a taskbar button, with the program that owns them (z-order).
fn running_windows() -> Vec<(HWND, String)> {
    let mut out = Vec::new();
    let me = unsafe { GetCurrentProcessId() };
    for h in top_windows() {
        unsafe {
            if IsWindowVisible(h) == 0 || GetWindowTextLengthW(h) == 0 {
                continue;
            }
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let owned = !GetWindow(h, GW_OWNER).is_null();
            if (ex & WS_EX_TOOLWINDOW != 0 || owned) && ex & WS_EX_APPWINDOW == 0 {
                continue;
            }
            if dwm_get(h, DWMWA_CLOAKED).unwrap_or(0) != 0 {
                continue;
            }
            let mut class = [0u16; 64];
            let n = GetClassNameW(h, class.as_mut_ptr(), 64) as usize;
            if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&String::from_utf16_lossy(&class[..n]).as_str()) {
                continue;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            if pid == me {
                continue;
            }
            if let Some(exe) = exe_path(pid) {
                out.push((h, exe));
            }
        }
    }
    out
}

fn icon_for(exe: &str, hwnd: Option<HWND>) -> Option<Icon> {
    unsafe {
        let mut info: SHFILEINFOW = zeroed();
        let ok = SHGetFileInfoW(wide(exe).as_ptr(), FILE_ATTRIBUTE_NORMAL, &mut info, size_of::<SHFILEINFOW>() as u32, SHGFI_ICON | SHGFI_LARGEICON);
        if ok != 0 && !info.hIcon.is_null() {
            let icon = decode_icon(info.hIcon);
            DestroyIcon(info.hIcon);
            if icon.is_some() {
                return icon;
            }
        }
        // Store apps and anything without a file icon: ask the window itself.
        let h = hwnd?;
        let mut out = 0usize;
        SendMessageTimeoutW(h, WM_GETICON, ICON_BIG as usize, 0, SMTO_ABORTIFHUNG, 80, &mut out);
        if out != 0 {
            return decode_icon(out as HICON);
        }
        None
    }
}

// ---------------------------------------------------------------- windows

unsafe extern "system" fn win_event(_: HWINEVENTHOOK, _: u32, hwnd: HWND, id_object: i32, id_child: i32, _: u32, _: u32) {
    unsafe {
        if hwnd.is_null() || id_object != 0 || id_child != 0 || !GetParent(hwnd).is_null() {
            return;
        }
        PostMessageW(MSG_WND.load(Ordering::Relaxed) as HWND, WM_THEME, hwnd as usize, 0);
    }
}

unsafe extern "system" fn msg_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        static EXPLORER_RESTART: AtomicIsize = AtomicIsize::new(0);
        if EXPLORER_RESTART.load(Ordering::Relaxed) == 0 {
            EXPLORER_RESTART.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) as isize, Ordering::Relaxed);
        }
        match msg {
            WM_TIMER => {
                with(|e| e.tick());
                return 0;
            }
            WM_THEME => {
                with(|e| e.theme_window(wp as HWND));
                return 0;
            }
            WM_TRAY => {
                match (lp & 0xFFFF) as u32 {
                    WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(hwnd),
                    WM_LBUTTONDBLCLK => open_settings(),
                    _ => {}
                }
                return 0;
            }
            WM_ENDSESSION if wp != 0 => {
                with(|e| e.shutdown());
                return 0;
            }
            m if m as isize == EXPLORER_RESTART.load(Ordering::Relaxed) => {
                with(|e| e.on_explorer_restart());
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn dock_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
        match msg {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                with(|e| {
                    if let Some(cv) = &e.canvas {
                        BitBlt(dc, 0, 0, cv.w, cv.h, cv.dc, 0, 0, SRCCOPY);
                    }
                });
                EndPaint(hwnd, &ps);
                return 0;
            }
            WM_MOUSEMOVE => {
                with(|e| {
                    let hover = e.hit_at(x, y);
                    if !e.tracking {
                        let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                        TrackMouseEvent(&mut t);
                        e.tracking = true;
                    }
                    if hover != e.hover {
                        e.hover = hover;
                        e.paint();
                        e.on_hover_change();
                    }
                });
                return 0;
            }
            WM_MOUSELEAVE => {
                with(|e| {
                    e.tracking = false;
                    // Cancel a preview that has not opened yet; an open one closes by itself
                    // once the mouse is away from both windows.
                    KillTimer(e.dock, 2);
                    if e.hover.take().is_some() {
                        e.paint();
                    }
                });
                return 0;
            }
            WM_TIMER => {
                with(|e| e.pv_timer(wp));
                return 0;
            }
            WM_MOUSEWHEEL => {
                let mut p = POINT { x, y };
                ScreenToClient(hwnd, &mut p);
                let delta = (wp >> 16) as i16 as i32;
                with(|e| e.wheel(p.x, p.y, delta));
                return 0;
            }
            WM_DROPFILES => {
                let drop = wp as HDROP;
                let count = DragQueryFileW(drop, u32::MAX, null_mut(), 0);
                let mut files = Vec::new();
                for i in 0..count {
                    let len = DragQueryFileW(drop, i, null_mut(), 0) as usize;
                    let mut buf = vec![0u16; len + 1];
                    DragQueryFileW(drop, i, buf.as_mut_ptr(), buf.len() as u32);
                    files.push(String::from_utf16_lossy(&buf[..len]));
                }
                DragFinish(drop);
                with(|e| e.add_to_shelf(files));
                return 0;
            }
            WM_LBUTTONUP => {
                if with(|e| e.hit_at(x, y)).flatten() == Some(Hit::Shelf) {
                    shelf_menu(hwnd, false);
                    return 0;
                }
                with(|e| match e.hit_at(x, y) {
                    Some(Hit::Media(k)) => {
                        // Previous, play/pause, next: the same keys a keyboard sends.
                        let key = [0xB1u8, 0xB3, 0xB0][k as usize % 3];
                        keybd_event(key, 0, 0, 0);
                        keybd_event(key, 0, KEYEVENTF_KEYUP, 0);
                    }
                    Some(Hit::Shelf) => {}
                    Some(Hit::Start) => {
                        keybd_event(VK_LWIN as u8, 0, 0, 0);
                        keybd_event(VK_LWIN as u8, 0, KEYEVENTF_KEYUP, 0);
                    }
                    Some(Hit::App(i)) => {
                        e.hide_preview();
                        e.activate(i);
                    }
                    // Windows' own shortcuts: quick settings (Win+A) and calendar (Win+N).
                    Some(Hit::Chevron) => win_combo(b'A'),
                    Some(Hit::Clock) => win_combo(b'N'),
                    None => {}
                });
                return 0;
            }
            WM_RBUTTONUP => {
                if with(|e| e.hit_at(x, y)).flatten() == Some(Hit::Shelf) {
                    shelf_menu(hwnd, true);
                    return 0;
                }
                let target = with(|e| match e.hit_at(x, y) {
                    Some(Hit::App(i)) => e.items.get(i).cloned(),
                    _ => None,
                })
                .flatten();
                with(|e| e.hide_preview());
                dock_menu(hwnd, target);
                return 0;
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                with(|e| {
                    e.hide_preview();
                    e.geom = None;
                    e.dirty = true;
                });
                return 0;
            }
            WM_BAR => {
                if wp == ABN_POSCHANGED as usize {
                    with(|e| {
                        e.bar_sig = (0, 0, 0, 0, false);
                        e.geom = None;
                    });
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

unsafe extern "system" fn pv_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let (x, y) = ((lp & 0xFFFF) as i16 as i32, ((lp >> 16) & 0xFFFF) as i16 as i32);
        match msg {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                with(|e| {
                    if let Some(cv) = &e.pv_canvas {
                        BitBlt(dc, 0, 0, cv.w, cv.h, cv.dc, 0, 0, SRCCOPY);
                    }
                });
                EndPaint(hwnd, &ps);
                return 0;
            }
            WM_MOUSEMOVE => {
                with(|e| {
                    if !e.pv_tracking {
                        let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                        TrackMouseEvent(&mut t);
                        e.pv_tracking = true;
                    }
                    let hit = e.pv_hit(x, y);
                    if hit != e.pv_hover {
                        e.pv_hover = hit;
                        e.paint_preview();
                        e.present_pv();
                    }
                });
                return 0;
            }
            WM_MOUSELEAVE => {
                with(|e| {
                    e.pv_tracking = false;
                    if e.pv_hover.take().is_some() {
                        e.paint_preview();
                        e.present_pv();
                    }
                });
                return 0;
            }
            WM_LBUTTONUP => {
                with(|e| {
                    if let Some((k, close)) = e.pv_hit(x, y) {
                        e.pv_click(k, close);
                    }
                });
                return 0;
            }
            // Middle-click closes a window, like the Windows taskbar.
            WM_MBUTTONUP => {
                with(|e| {
                    if let Some((k, _)) = e.pv_hit(x, y) {
                        e.pv_click(k, true);
                    }
                });
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }
}

fn open_settings() {
    unsafe {
        let existing = FindWindowW(null(), wide("Taskbar Studio").as_ptr());
        if !existing.is_null() {
            ShowWindow(existing, SW_RESTORE);
            SetForegroundWindow(existing);
        } else if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).spawn();
        }
    }
}

fn menu(owner: HWND, entries: &[(u32, &str)], top: bool) -> u32 {
    unsafe {
        let m = CreatePopupMenu();
        for &(id, text) in entries {
            if id == 0 {
                AppendMenuW(m, MF_SEPARATOR, 0, null());
            } else {
                AppendMenuW(m, MF_STRING, id as usize, wide(text).as_ptr());
            }
        }
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        SetForegroundWindow(owner);
        let align = if top { TPM_TOPALIGN } else { TPM_BOTTOMALIGN };
        let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | align, p.x, p.y, 0, owner, null());
        PostMessageW(owner, WM_NULL, 0, 0);
        DestroyMenu(m);
        cmd as u32
    }
}

/// Click: open a shelved file. Right-click: remove one (or clear the shelf).
fn shelf_menu(owner: HWND, remove: bool) {
    let files = with(|e| e.shelf.clone()).unwrap_or_default();
    let top = with(|e| e.dock_cfg.edge == Edge::Top).unwrap_or(false);
    let label = |p: &String| p.rsplit(['\\', '/']).next().unwrap_or(p).replace('&', "&&");
    let names: Vec<String> = files.iter().take(30).map(|p| if remove { format!("Remove: {}", label(p)) } else { label(p) }).collect();
    let mut entries: Vec<(u32, &str)> = names.iter().enumerate().map(|(i, n)| (100 + i as u32, n.as_str())).collect();
    if files.is_empty() {
        entries.push((1, "Drop files on the shelf to keep them here"));
    } else {
        entries.extend([(0, ""), (2, "Clear shelf")]);
    }
    match menu(owner, &entries, top) {
        c if c >= 100 => {
            let at = (c - 100) as usize;
            if remove {
                with(|e| {
                    if at < e.shelf.len() {
                        e.shelf.remove(at);
                        e.save_shelf();
                        e.dirty = true;
                        e.paint();
                    }
                });
            } else if let Some(path) = files.get(at) {
                platform::open(path);
            }
        }
        2 => {
            with(|e| {
                e.shelf.clear();
                e.save_shelf();
                e.dirty = true;
                e.paint();
            });
        }
        _ => {}
    }
}

fn tray_menu(owner: HWND) {
    match menu(owner, &[(1, "Open Taskbar Studio"), (0, ""), (2, "Exit and restore")], false) {
        1 => open_settings(),
        2 => unsafe { PostQuitMessage(0) },
        _ => {}
    }
}

fn dock_menu(owner: HWND, item: Option<Item>) {
    let top = with(|e| e.dock_cfg.edge == Edge::Top).unwrap_or(false);
    let mut entries: Vec<(u32, &str)> = Vec::new();
    if let Some(it) = &item {
        if it.pinned || !it.key.starts_with("uwp:") {
            entries.push((1, if it.pinned { "Unpin from dock" } else { "Pin to dock" }));
        }
        if !it.hwnds.is_empty() {
            entries.push((2, "Close window"));
        }
        entries.push((0, ""));
    }
    entries.extend([(3, "Taskbar Studio settings"), (4, "Exit and restore")]);
    match menu(owner, &entries, top) {
        1 => {
            if let Some(it) = item {
                toggle_pin(&it);
            }
        }
        2 => {
            if let Some(h) = item.and_then(|i| i.hwnds.first().copied()) {
                unsafe { PostMessageW(h, WM_CLOSE, 0, 0) };
            }
        }
        3 => open_settings(),
        4 => unsafe { PostQuitMessage(0) },
        _ => {}
    }
}

/// Pinning edits the saved profile and the live dock together.
fn toggle_pin(it: &Item) {
    let edit = |pins: &mut Vec<String>| {
        if let Some(at) = pins.iter().position(|p| p.eq_ignore_ascii_case(&it.exe)) {
            pins.remove(at);
        } else if pins.len() < MAX_PINNED {
            pins.push(it.exe.clone());
        }
    };
    let mut cfg = Config::load();
    if let Some(d) = cfg.applied_dock.as_mut() {
        edit(&mut d.pinned);
    }
    if let Some(p) = cfg.profiles.get_mut(cfg.active) {
        edit(&mut p.dock.pinned);
    }
    if cfg.save().is_ok() {
        // The next tick notices the new file and rebuilds the dock.
    }
}

pub fn run() {
    unsafe {
        // Sharp rendering and correct pixel coordinates on high-DPI screens.
        SetProcessDpiAwarenessContext(-4isize as *mut c_void);
        let _ = windows_sys::Win32::System::Com::CoInitializeEx(null(), windows_sys::Win32::System::Com::COINIT_APARTMENTTHREADED as u32);
        let mutex = CreateMutexW(null(), 0, wide(platform::MUTEX).as_ptr());
        if mutex.is_null() || GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        let stop = CreateEventW(null(), 1, 0, wide(platform::STOP).as_ptr());
        if stop.is_null() {
            return;
        }
        // If anything goes wrong, never leave the user without a taskbar.
        std::panic::set_hook(Box::new(|_| platform::release_taskbar()));

        let hinst = GetModuleHandleW(null());
        let procs: [(&str, WNDPROC); 3] = [("TaskbarStudioMsg", Some(msg_proc)), ("TaskbarStudioDock", Some(dock_proc)), ("TaskbarStudioPreview", Some(pv_proc))];
        for (name, proc_) in procs {
            let class = WNDCLASSW {
                style: 0,
                lpfnWndProc: proc_,
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: wide(name).leak().as_ptr(),
            };
            RegisterClassW(&class);
        }
        let msg = CreateWindowExW(0, wide("TaskbarStudioMsg").as_ptr(), wide("Taskbar Studio helper").as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), hinst, null());
        if msg.is_null() {
            return;
        }
        MSG_WND.store(msg as isize, Ordering::Relaxed);
        ENGINE.with(|cell| *cell.borrow_mut() = Some(Engine::new(msg, stop)));
        with(|e| {
            e.hooks = [(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW), (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND)]
                .into_iter()
                .map(|(lo, hi)| SetWinEventHook(lo, hi, null_mut(), Some(win_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS))
                .filter(|h| !h.is_null())
                .collect();
            e.shelf = read_json(&data_dir().join("shelf.json")).unwrap_or_default();
            e.tray(NIM_ADD);
            e.reload(true);
        });
        SetTimer(msg, 1, TICK_MS, None);
        let mut m: MSG = zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        KillTimer(msg, 1);
        if let Some(mut engine) = ENGINE.with(|cell| cell.borrow_mut().take()) {
            engine.shutdown();
        }
        DestroyWindow(msg);
        CloseHandle(stop);
        CloseHandle(mutex);
    }
}
