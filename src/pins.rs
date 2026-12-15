//! Reads the apps pinned to the Windows taskbar (read-only), in the order the taskbar shows them.
//!
//! Windows keeps one .lnk shortcut per pinned desktop app in
//! `%APPDATA%\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar`. The order lives in
//! the `Taskband\Favorites` registry value, which names those shortcuts; we only look it up.
//! Store (UWP) pins have no shortcut and are not listed.

use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::null_mut;
use windows_sys::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_BINARY, RegGetValueW};
use windows_sys::core::GUID;

const CLSID_SHELL_LINK: GUID = GUID { data1: 0x00021401, data2: 0, data3: 0, data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };
const IID_SHELL_LINK_W: GUID = GUID { data1: 0x000214F9, data2: 0, data3: 0, data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };
const IID_PERSIST_FILE: GUID = GUID { data1: 0x0000010B, data2: 0, data3: 0, data4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Pin {
    /// The shortcut itself; opening it starts the app exactly as the taskbar does.
    pub lnk: String,
    /// Target program.
    pub exe: String,
    /// Name shown on the dock (the shortcut's name).
    pub label: String,
    /// Where to take the icon from, and which icon in that file.
    pub icon: String,
    pub icon_index: i32,
    /// Lower-case program file names that belong to this pin (the target plus any `*.exe`
    /// named in its arguments, which is how updaters such as Discord's start the real app).
    pub names: Vec<String>,
}

fn wstr(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

fn pin_dir() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(std::path::PathBuf::from(base).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"))
}

unsafe fn slot(obj: *mut c_void, n: usize) -> *const c_void {
    unsafe { *(*(obj as *const *const *const c_void)).add(n) }
}

/// Resolve one shortcut with the documented IShellLinkW / IPersistFile interfaces.
pub fn resolve(path: &std::path::Path) -> Option<Pin> {
    unsafe {
        let mut link: *mut c_void = null_mut();
        if CoCreateInstance(&CLSID_SHELL_LINK, null_mut(), CLSCTX_INPROC_SERVER, &IID_SHELL_LINK_W, &mut link) < 0 || link.is_null() {
            return None;
        }
        let release = |p: *mut c_void| {
            let f: unsafe extern "system" fn(*mut c_void) -> u32 = transmute(slot(p, 2));
            f(p);
        };
        let mut file: *mut c_void = null_mut();
        let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 = transmute(slot(link, 0));
        if qi(link, &IID_PERSIST_FILE, &mut file) < 0 || file.is_null() {
            release(link);
            return None;
        }
        let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain([0]).collect();
        // IPersistFile::Load is slot 5.
        let load: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32 = transmute(slot(file, 5));
        let loaded = load(file, wide.as_ptr(), 0) >= 0;
        release(file);
        if !loaded {
            release(link);
            return None;
        }
        // IShellLinkW: GetPath 3, GetArguments 10, GetIconLocation 16.
        let mut target = [0u16; 1024];
        let get_path: unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut c_void, u32) -> i32 = transmute(slot(link, 3));
        let got = get_path(link, target.as_mut_ptr(), target.len() as i32, null_mut(), 0);
        let mut args = [0u16; 1024];
        let get_args: unsafe extern "system" fn(*mut c_void, *mut u16, i32) -> i32 = transmute(slot(link, 10));
        get_args(link, args.as_mut_ptr(), args.len() as i32);
        let mut icon = [0u16; 1024];
        let mut index = 0i32;
        let get_icon: unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut i32) -> i32 = transmute(slot(link, 16));
        get_icon(link, icon.as_mut_ptr(), icon.len() as i32, &mut index);
        release(link);
        if got < 0 {
            return None;
        }
        let (exe, args, icon) = (wstr(&target), wstr(&args), wstr(&icon));
        if !exe.to_lowercase().ends_with(".exe") {
            return None;
        }
        let file_name = |p: &str| p.rsplit(['\\', '/']).next().unwrap_or(p).to_lowercase();
        let mut names = vec![file_name(&exe)];
        for token in args.split_whitespace() {
            let t = token.trim_matches('"').to_lowercase();
            if t.ends_with(".exe") {
                names.push(file_name(&t));
            }
        }
        names.dedup();
        let label = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        Some(Pin { lnk: path.to_string_lossy().into_owned(), exe, label, icon, icon_index: index, names })
    }
}

fn favorites() -> Vec<u8> {
    unsafe {
        let key: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Taskband".encode_utf16().chain([0]).collect();
        let name: Vec<u16> = "Favorites".encode_utf16().chain([0]).collect();
        let mut size = 0u32;
        if RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_BINARY, null_mut(), null_mut(), &mut size) != 0 || size == 0 || size > 1 << 20 {
            return Vec::new();
        }
        let mut data = vec![0u8; size as usize];
        if RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_BINARY, null_mut(), data.as_mut_ptr().cast(), &mut size) != 0 {
            return Vec::new();
        }
        data.truncate(size as usize);
        data
    }
}

/// Position of `needle` in `blob` (UTF-16 little endian, ignoring case), if present.
fn find_wide(blob: &[u8], needle: &str) -> Option<usize> {
    let want: Vec<u16> = needle.to_lowercase().encode_utf16().collect();
    if want.is_empty() || blob.len() < want.len() * 2 {
        return None;
    }
    let units: Vec<u16> = blob.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    // Odd-aligned text is possible, so look at both alignments.
    for start in [0usize, 1] {
        let units: Vec<u16> = if start == 0 {
            units.clone()
        } else {
            blob[1..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()
        };
        let lower: Vec<u16> = units.iter().map(|&u| char::from_u32(u as u32).map_or(u, |c| c.to_lowercase().next().map_or(u, |l| l as u32 as u16))).collect();
        if let Some(i) = lower.windows(want.len()).position(|w| w == want.as_slice()) {
            return Some(i * 2 + start);
        }
    }
    None
}

/// The taskbar's pinned programs, left to right.
pub fn read() -> Vec<Pin> {
    let Some(dir) = pin_dir() else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut pins: Vec<Pin> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")))
        .filter_map(|p| resolve(&p))
        .collect();
    let blob = favorites();
    // Shortcuts the order list names come first, by where they appear; the rest follow by name.
    let mut keyed: Vec<(usize, Pin)> = pins
        .drain(..)
        .map(|p| {
            let file = std::path::Path::new(&p.lnk).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
            (find_wide(&blob, &file).unwrap_or(usize::MAX), p)
        })
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.label.to_lowercase().cmp(&b.1.label.to_lowercase())));
    keyed.into_iter().map(|(_, p)| p).collect()
}

