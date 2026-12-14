//! Per-app volume: change the Core Audio session volume of every process of one program.
//!
//! Talks to the documented COM interfaces (IMMDeviceEnumerator, IAudioSessionManager2,
//! IAudioSessionControl2, ISimpleAudioVolume) through their vtables, so no extra crate is needed.

use std::ffi::c_void;
use std::mem::transmute;
use std::ptr::{null, null_mut};
use windows_sys::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows_sys::core::GUID;

const CLSID_MM_DEVICE_ENUMERATOR: GUID = GUID { data1: 0xBCDE0395, data2: 0xE52F, data3: 0x467C, data4: [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E] };
const IID_MM_DEVICE_ENUMERATOR: GUID = GUID { data1: 0xA95664D2, data2: 0x9614, data3: 0x4F35, data4: [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6] };
const IID_AUDIO_SESSION_MANAGER2: GUID = GUID { data1: 0x77AA99A0, data2: 0x1BD6, data3: 0x484F, data4: [0x8B, 0xC7, 0x2C, 0x65, 0x4C, 0x9A, 0x9B, 0x6F] };
const IID_AUDIO_SESSION_CONTROL2: GUID = GUID { data1: 0xBFB7FF88, data2: 0x7239, data3: 0x4FC9, data4: [0x8F, 0xA2, 0x07, 0xC9, 0x50, 0xBE, 0x9C, 0x6D] };
const IID_SIMPLE_AUDIO_VOLUME: GUID = GUID { data1: 0x87CE5498, data2: 0x68D6, data3: 0x44E5, data4: [0x92, 0x15, 0x6D, 0xA4, 0x7E, 0xF8, 0x83, 0xD8] };

/// An owned COM interface pointer; released when dropped.
struct Com(*mut c_void);

impl Com {
    /// Address of vtable slot `n` (0 QueryInterface, 1 AddRef, 2 Release, then the methods).
    unsafe fn slot(&self, n: usize) -> *const c_void {
        unsafe { *(*(self.0 as *const *const *const c_void)).add(n) }
    }

    fn query(&self, iid: &GUID) -> Option<Com> {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 = transmute(self.slot(0));
            let mut out = null_mut();
            (f(self.0, iid, &mut out) >= 0 && !out.is_null()).then_some(Com(out))
        }
    }

    /// Call a method of the form `(this, out: *mut *mut c_void) -> HRESULT`.
    fn out1(&self, slot: usize) -> Option<Com> {
        unsafe {
            let f: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 = transmute(self.slot(slot));
            let mut out = null_mut();
            (f(self.0, &mut out) >= 0 && !out.is_null()).then_some(Com(out))
        }
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        unsafe {
            let release: unsafe extern "system" fn(*mut c_void) -> u32 = transmute(self.slot(2));
            release(self.0);
        }
    }
}

/// Change the volume of `exe`'s audio sessions by `delta` percent points.
/// Returns the new volume, or `None` if the program is not playing audio.
pub fn adjust(exe: &str, delta: i32, exe_of_pid: impl Fn(u32) -> Option<String>) -> Option<u32> {
    unsafe {
        let mut raw = null_mut();
        if CoCreateInstance(&CLSID_MM_DEVICE_ENUMERATOR, null_mut(), CLSCTX_ALL, &IID_MM_DEVICE_ENUMERATOR, &mut raw) < 0 || raw.is_null() {
            return None;
        }
        let enumerator = Com(raw);
        // IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender = 0, eMultimedia = 1)
        let get_default: unsafe extern "system" fn(*mut c_void, u32, u32, *mut *mut c_void) -> i32 = transmute(enumerator.slot(4));
        let mut dev = null_mut();
        if get_default(enumerator.0, 0, 1, &mut dev) < 0 || dev.is_null() {
            return None;
        }
        let device = Com(dev);
        // IMMDevice::Activate(iid, clsctx, params, out)
        let activate: unsafe extern "system" fn(*mut c_void, *const GUID, u32, *mut c_void, *mut *mut c_void) -> i32 = transmute(device.slot(3));
        let mut mgr = null_mut();
        if activate(device.0, &IID_AUDIO_SESSION_MANAGER2, CLSCTX_ALL, null_mut(), &mut mgr) < 0 || mgr.is_null() {
            return None;
        }
        let manager = Com(mgr);
        let sessions = manager.out1(5)?; // IAudioSessionManager2::GetSessionEnumerator
        let get_count: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32 = transmute(sessions.slot(3));
        let get_session: unsafe extern "system" fn(*mut c_void, i32, *mut *mut c_void) -> i32 = transmute(sessions.slot(4));
        let mut count = 0;
        if get_count(sessions.0, &mut count) < 0 {
            return None;
        }
        let mut result = None;
        for i in 0..count {
            let mut raw = null_mut();
            if get_session(sessions.0, i, &mut raw) < 0 || raw.is_null() {
                continue;
            }
            let control = Com(raw);
            let Some(control2) = control.query(&IID_AUDIO_SESSION_CONTROL2) else { continue };
            let get_pid: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 = transmute(control2.slot(14));
            let mut pid = 0u32;
            if get_pid(control2.0, &mut pid) < 0 || !exe_of_pid(pid).is_some_and(|p| p.eq_ignore_ascii_case(exe)) {
                continue;
            }
            let Some(volume) = control.query(&IID_SIMPLE_AUDIO_VOLUME) else { continue };
            let set: unsafe extern "system" fn(*mut c_void, f32, *const GUID) -> i32 = transmute(volume.slot(3));
            let get: unsafe extern "system" fn(*mut c_void, *mut f32) -> i32 = transmute(volume.slot(4));
            let mut current = 0f32;
            if get(volume.0, &mut current) < 0 {
                continue;
            }
            let next = (current + delta as f32 / 100.0).clamp(0.0, 1.0);
            if set(volume.0, next, null()) >= 0 {
                result = Some((next * 100.0).round() as u32);
            }
        }
        result
    }
}
