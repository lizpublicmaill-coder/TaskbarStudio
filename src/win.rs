//! Everything that touches Windows. Per-user registry and window calls only:
//! no admin rights, no injection into Explorer, no system files.

use crate::settings::{Effects, Material, Native, data_dir, read_json, write_json};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, CreateRoundRectRgn, DeleteObject, EqualRgn, GetWindowRgn, SetWindowRgn};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_DWORD, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW};
use windows_sys::Win32::System::Threading::{EVENT_MODIFY_STATE, CreateMutexW, OpenEventW, OpenMutexW, ReleaseMutex, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForSingleObject};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::{ABM_GETSTATE, ABM_SETSTATE, ABS_ALWAYSONTOP, ABS_AUTOHIDE, APPBARDATA, SHAppBarMessage, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, FindWindowW, GWL_EXSTYLE, GetWindowLongPtrW, GetWindowRect, HWND_BROADCAST, LWA_ALPHA, MB_OK,
    MessageBoxW, SMTO_ABORTIFHUNG, SW_SHOWNORMAL, SendMessageTimeoutW, SetLayeredWindowAttributes,
    SW_HIDE, SW_SHOWNA, SetWindowLongPtrW, ShowWindow, WM_SETTINGCHANGE, WS_EX_LAYERED,
};

const ADVANCED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
const SEARCH: &str = r"Software\Microsoft\Windows\CurrentVersion\Search";
const THEME: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub(crate) const MUTEX: &str = r"Local\TaskbarStudioAgent";
pub(crate) const STOP: &str = r"Local\TaskbarStudioStop";

#[derive(Default)]
pub struct Report(pub Vec<String>);

impl Report {
    pub fn message(&self, ok: &str) -> String {
        if self.0.is_empty() { ok.into() } else { self.0.join("\n") }
    }
}

/// What the user had before this app first changed anything.
#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Backup {
    /// "subkey|value" -> original data, `None` if the value did not exist.
    registry: BTreeMap<String, Option<u32>>,
    pub(crate) auto_hide: Option<bool>,
    /// The dock hid the Windows taskbar window.
    pub(crate) hid: bool,
    pub(crate) shaped: bool,
    pub(crate) accented: bool,
    pub(crate) faded: bool,
    pub(crate) added_layered: bool,
}

impl Backup {
    fn load() -> Self {
        read_json(&data_dir().join("backup.json")).unwrap_or_default()
    }
    fn save(&self) -> std::io::Result<()> {
        write_json(&data_dir().join("backup.json"), self)
    }
}

/// Load, change and save the backup file while holding a lock, so the settings window and
/// the background helper never overwrite each other.
pub(crate) fn with_backup<R>(f: impl FnOnce(&mut Backup) -> R) -> R {
    unsafe {
        let lock = CreateMutexW(null(), 0, wide(r"Local\TaskbarStudioBackup").as_ptr());
        if !lock.is_null() {
            WaitForSingleObject(lock, 5000);
        }
        let mut backup = Backup::load();
        let before = backup.clone();
        let out = f(&mut backup);
        if backup != before {
            let _ = backup.save();
        }
        if !lock.is_null() {
            ReleaseMutex(lock);
            CloseHandle(lock);
        }
        out
    }
}

/// Give the Windows taskbar back (auto-hide state and visibility).
pub(crate) fn release_taskbar() {
    with_backup(|b| {
        if let Some(on) = b.auto_hide.take() {
            set_auto_hide(on);
        }
        if b.hid {
            for bar in taskbars() {
                unsafe { ShowWindow(bar, SW_SHOWNA) };
            }
            b.hid = false;
        }
    });
}

pub(crate) fn release_taskbar_visibility() {
    for bar in taskbars() {
        unsafe { ShowWindow(bar, SW_SHOWNA) };
    }
}

pub(crate) fn hide_taskbars() {
    for bar in taskbars() {
        unsafe { ShowWindow(bar, SW_HIDE) };
    }
}

/// Keep taskbar effects applied from the helper without rewriting the backup every tick.
pub(crate) fn tick_effects(e: &Effects, flags: &mut Backup) {
    if !e.active() && !flags.accented && !flags.shaped && !flags.faded {
        return;
    }
    let before = flags.clone();
    apply_effects(e, flags);
    if *flags != before {
        with_backup(|d| {
            (d.accented, d.shaped, d.faded, d.added_layered) = (flags.accented, flags.shaped, flags.faded, flags.added_layered)
        });
    }
}

pub(crate) fn load_flags() -> Backup {
    Backup::load()
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn read_dword(key: &str, name: &str) -> Option<u32> {
    let (mut data, mut size) = (0u32, 4u32);
    let rc = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr(), RRF_RT_REG_DWORD, null_mut(), (&mut data as *mut u32).cast(), &mut size)
    };
    (rc == 0).then_some(data)
}

fn write_dword(key: &str, name: &str, value: u32) -> Result<(), String> {
    let rc = unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr(), REG_DWORD, (&value as *const u32).cast(), 4)
    };
    match rc {
        0 if read_dword(key, name) == Some(value) => Ok(()),
        0 => Err(format!("{name}: Windows did not keep the value")),
        code => Err(format!("{name}: Windows refused the change (error {code}). A policy may protect it.")),
    }
}

fn delete_value(key: &str, name: &str) -> Result<(), String> {
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) } {
        0 | ERROR_FILE_NOT_FOUND => Ok(()),
        code => Err(format!("{name}: could not restore (error {code})")),
    }
}

pub fn build_number() -> u32 {
    let mut buf = [0u16; 32];
    let mut size = 64u32;
    let rc = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").as_ptr(), wide("CurrentBuildNumber").as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr().cast(), &mut size)
    };
    if rc != 0 {
        return 0;
    }
    String::from_utf16_lossy(&buf).trim_end_matches('\0').parse().unwrap_or(0)
}

fn appbar() -> APPBARDATA {
    let mut data: APPBARDATA = unsafe { std::mem::zeroed() };
    data.cbSize = size_of::<APPBARDATA>() as u32;
    data.hWnd = unsafe { FindWindowW(wide("Shell_TrayWnd").as_ptr(), null()) };
    data
}

pub(crate) fn auto_hide() -> bool {
    let mut data = appbar();
    unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) as u32 & ABS_AUTOHIDE != 0 }
}

pub(crate) fn set_auto_hide(on: bool) {
    let mut data = appbar();
    data.lParam = if on { ABS_AUTOHIDE } else { ABS_ALWAYSONTOP } as isize;
    unsafe { SHAppBarMessage(ABM_SETSTATE, &mut data) };
}

/// (subkey, value name, wanted data) for every registry-backed setting.
fn entries(n: &Native) -> [(&'static str, &'static str, u32); 11] {
    [
        (ADVANCED, "TaskbarLocation", n.position),
        (ADVANCED, "IconSizePreference", n.button_size),
        (ADVANCED, "TaskbarAl", n.alignment),
        (ADVANCED, "TaskbarGlomLevel", n.combine),
        (SEARCH, "SearchboxTaskbarMode", n.search),
        (ADVANCED, "ShowTaskViewButton", n.task_view as u32),
        (ADVANCED, "ShowSecondsInSystemClock", n.seconds as u32),
        (ADVANCED, "MMTaskbarEnabled", n.all_displays as u32),
        (THEME, "ColorPrevalence", n.accent_on_bar as u32),
        (THEME, "AppsUseLightTheme", n.light_apps as u32),
        (THEME, "SystemUsesLightTheme", n.light_system as u32),
    ]
}

pub fn read_native() -> Native {
    let d = Native::default();
    let v = entries(&d).map(|(key, name, default)| read_dword(key, name).unwrap_or(default));
    Native {
        position: v[0],
        button_size: v[1],
        alignment: v[2],
        combine: v[3],
        search: v[4],
        task_view: v[5] != 0,
        seconds: v[6] != 0,
        all_displays: v[7] != 0,
        accent_on_bar: v[8] != 0,
        auto_hide: auto_hide(),
        light_apps: v[9] != 0,
        light_system: v[10] != 0,
        mode_set: false,
    }
}

fn broadcast() {
    for area in ["TraySettings", "ImmersiveColorSet", "WindowsThemeElement"] {
        let text = wide(area);
        let mut out = 0usize;
        unsafe {
            SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, text.as_ptr() as isize, SMTO_ABORTIFHUNG, 500, &mut out)
        };
    }
}

fn apply_native(wanted: &Native, backup: &mut Backup, report: &mut Report, dock_owns_taskbar: bool) {
    let current = read_native();
    let mut changed = false;
    // Only touch what differs, so untouched settings are never rewritten.
    for ((key, name, new), (_, _, old)) in entries(wanted).into_iter().zip(entries(&current)) {
        if new == old {
            continue;
        }
        backup.registry.entry(format!("{key}|{name}")).or_insert_with(|| read_dword(key, name));
        // Persist the original before changing it, in case of a crash.
        if let Err(e) = backup.save() {
            report.0.push(format!("Could not write backup, nothing changed: {e}"));
            return;
        }
        match write_dword(key, name, new) {
            Ok(()) => changed = true,
            Err(e) => report.0.push(e),
        }
    }
    if !dock_owns_taskbar && wanted.auto_hide != current.auto_hide {
        backup.auto_hide.get_or_insert(current.auto_hide);
        set_auto_hide(wanted.auto_hide);
    }
    if changed {
        broadcast();
    }
}

pub(crate) fn taskbars() -> Vec<HWND> {
    let mut found = Vec::new();
    for class in ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
        let class = wide(class);
        let mut previous: HWND = null_mut();
        loop {
            previous = unsafe { FindWindowExW(null_mut(), previous, class.as_ptr(), null()) };
            if previous.is_null() {
                break;
            }
            found.push(previous);
        }
    }
    found
}

// SetWindowCompositionAttribute is undocumented, so it is looked up at run time.
#[repr(C)]
struct AccentPolicy {
    state: u32,
    flags: u32,
    color: u32,
    animation: u32,
}
#[repr(C)]
struct CompositionData {
    attribute: u32,
    data: *mut c_void,
    size: usize,
}
type SetComposition = unsafe extern "system" fn(HWND, *mut CompositionData) -> i32;

pub(crate) fn set_accent(hwnd: HWND, material: Material, color: u32) -> bool {
    let state = match material {
        Material::Windows => 0,
        Material::Solid => 1,
        Material::Clear | Material::Tinted => 2,
        Material::Blur => 3,
        Material::Acrylic => 4,
    };
    unsafe {
        let user32 = GetModuleHandleW(wide("user32.dll").as_ptr());
        let Some(address) = GetProcAddress(user32, c"SetWindowCompositionAttribute".as_ptr().cast()) else {
            return false;
        };
        let call: SetComposition = std::mem::transmute(address);
        let mut policy = AccentPolicy { state, flags: 2, color, animation: 0 };
        let mut data = CompositionData {
            attribute: 19, // WCA_ACCENT_POLICY
            data: (&mut policy as *mut AccentPolicy).cast(),
            size: size_of::<AccentPolicy>(),
        };
        call(hwnd, &mut data) != 0
    }
}

fn set_shape(hwnd: HWND, e: &Effects) -> bool {
    unsafe {
        if !e.shaped() {
            return SetWindowRgn(hwnd, null_mut(), 1) != 0;
        }
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut r) == 0 {
            return false;
        }
        let (left, top, right, bottom, d) = e.region(r.right - r.left, r.bottom - r.top, GetDpiForWindow(hwnd));
        // Skip if already shaped this way, so the bar does not flicker.
        let current = CreateRectRgn(0, 0, 0, 0);
        let wanted = CreateRoundRectRgn(left, top, right + 1, bottom + 1, d, d);
        let same = GetWindowRgn(hwnd, current) != 0 && EqualRgn(current, wanted) != 0;
        DeleteObject(current);
        // On success the system owns the region; otherwise it is ours to delete.
        if same || SetWindowRgn(hwnd, wanted, 1) == 0 {
            DeleteObject(wanted);
            return same;
        }
        true
    }
}

fn set_opacity(hwnd: HWND, percent: u8, backup: &mut Backup) -> bool {
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let layered = style & WS_EX_LAYERED as isize != 0;
        if percent < 100 {
            if !layered {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style | WS_EX_LAYERED as isize);
                backup.added_layered = true;
            }
            backup.faded = true;
            SetLayeredWindowAttributes(hwnd, 0, (percent as u32 * 255 / 100) as u8, LWA_ALPHA) != 0
        } else if backup.faded {
            let ok = !layered || SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) != 0;
            if backup.added_layered {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style & !(WS_EX_LAYERED as isize));
            }
            ok
        } else {
            true
        }
    }
}

/// Apply effects to every taskbar. Only reverts things this app set earlier.
pub(crate) fn apply_effects(e: &Effects, backup: &mut Backup) -> Report {
    let mut report = Report::default();
    let bars = taskbars();
    if bars.is_empty() {
        report.0.push("No taskbar window found. Is Explorer running?".into());
        return report;
    }
    for &bar in &bars {
        if e.material != Material::Windows || backup.accented {
            backup.accented = true;
            if !set_accent(bar, e.material, e.abgr()) {
                report.0.push("This Windows build rejected the background material.".into());
            }
        }
        if e.shaped() || backup.shaped {
            backup.shaped = true;
            if !set_shape(bar, e) {
                report.0.push("Could not change the taskbar shape.".into());
            }
        }
        if !set_opacity(bar, e.opacity, backup) {
            report.0.push("Could not change the taskbar opacity.".into());
        }
    }
    // Clear markers once everything is back to normal.
    backup.accented &= e.material != Material::Windows;
    backup.shaped &= e.shaped();
    if e.opacity == 100 {
        backup.faded = false;
        backup.added_layered = false;
    }
    report.0.dedup();
    report
}

pub(crate) fn agent_running() -> bool {
    unsafe {
        let handle = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, wide(MUTEX).as_ptr());
        if handle.is_null() {
            return false;
        }
        CloseHandle(handle);
        true
    }
}

pub(crate) fn stop_agent() {
    unsafe {
        let event = OpenEventW(EVENT_MODIFY_STATE, 0, wide(STOP).as_ptr());
        if !event.is_null() {
            SetEvent(event);
            CloseHandle(event);
        }
    }
    for _ in 0..40 {
        if !agent_running() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// Apply a profile. Registry settings are written now; visual effects, the dock and window
/// theming are carried out by the background helper, which this starts when needed.
pub fn apply(native: &Native, effects: &Effects, autostart: bool, engine_needed: bool, dock_on: bool) -> Report {
    let mut report = Report::default();
    let mut native = *native;
    if !native.mode_set {
        let now = read_native();
        (native.light_apps, native.light_system) = (now.light_apps, now.light_system);
    }
    let native = &native;
    with_backup(|backup| {
        apply_native(native, backup, &mut report, dock_on);
        // Immediate feedback for the taskbar effects (the helper keeps them in place).
        report.0.extend(apply_effects(effects, backup).0);
    });
    if let Err(e) = set_autostart(autostart) {
        report.0.push(e);
    }
    if engine_needed && !agent_running() {
        let spawned = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg("--background").spawn());
        if let Err(e) = spawned {
            report.0.push(format!("Background helper did not start: {e}"));
        }
    }
    report
}

/// Put back exactly what was there before the first change.
pub fn restore() -> Report {
    // The helper undoes the dock, window theming and effects itself when it stops.
    stop_agent();
    let mut report = with_backup(|backup| {
        let mut report = apply_effects(&Effects::default(), backup);
        for (id, original) in &backup.registry {
            let Some((key, name)) = id.split_once('|') else { continue };
            let result = match original {
                Some(v) => write_dword(key, name, *v),
                None => delete_value(key, name),
            };
            if let Err(e) = result {
                report.0.push(e);
            }
        }
        if let Some(on) = backup.auto_hide.take() {
            set_auto_hide(on);
        }
        if backup.hid {
            for bar in taskbars() {
                unsafe { ShowWindow(bar, SW_SHOWNA) };
            }
            backup.hid = false;
        }
        if report.0.is_empty() {
            *backup = Backup::default();
        }
        report
    });
    broadcast();
    if let Err(e) = set_autostart(false) {
        report.0.push(e);
    }
    // Keep the backup if anything failed so Restore can be tried again.
    if report.0.is_empty() {
        let _ = std::fs::remove_file(data_dir().join("backup.json"));
    }
    report
}

pub fn set_autostart(on: bool) -> Result<(), String> {
    if !on {
        return delete_value(RUN, "TaskbarStudio");
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let command = wide(&format!("\"{}\" --background", exe.display()));
    let rc = unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, wide(RUN).as_ptr(), wide("TaskbarStudio").as_ptr(), REG_SZ, command.as_ptr().cast(), (command.len() * 2) as u32)
    };
    if rc == 0 { Ok(()) } else { Err(format!("Could not enable start with Windows (error {rc})")) }
}

/// Entry point of the resident helper (see engine.rs).
pub fn run_agent() {
    crate::engine::run();
}

pub fn notify(text: &str) {
    unsafe { MessageBoxW(null_mut(), wide(text).as_ptr(), wide("Taskbar Studio").as_ptr(), MB_OK) };
}

/// Open a Settings page or folder.
pub fn open(target: &str) {
    unsafe {
        ShellExecuteW(null_mut(), wide("open").as_ptr(), wide(target).as_ptr(), null(), null(), SW_SHOWNORMAL)
    };
}
