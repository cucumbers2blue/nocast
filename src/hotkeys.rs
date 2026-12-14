//! Register only the configured global shortcuts with macOS.

use crate::config::{CMD, CTRL, Config, Hotkey, OPT, SHIFT};
use std::cell::RefCell;
use std::ffi::c_void;
use std::ptr::null_mut;

type EventRef = *mut c_void;
type EventTargetRef = *mut c_void;
type HotkeyRef = *mut c_void;

const KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const HOTKEY_ID: u32 = u32::from_be_bytes(*b"hkid");
const SIGNATURE: u32 = u32::from_be_bytes(*b"noct");
const PRESSED: u32 = 5;
const RELEASED: u32 = 6;
const EXCLUSIVE: u32 = 1;
const NOT_HANDLED: i32 = -9874;

#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

#[repr(C)]
struct HotkeyId {
    signature: u32,
    id: u32,
}

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> EventTargetRef;
    fn GetEventKind(event: EventRef) -> u32;
    fn GetEventParameter(
        event: EventRef, name: u32, kind: u32, actual_kind: *mut u32,
        size: usize, actual_size: *mut usize, value: *mut HotkeyId,
    ) -> i32;
    fn InstallEventHandler(
        target: EventTargetRef, handler: extern "C" fn(*mut c_void, EventRef, *mut c_void) -> i32,
        count: usize, types: *const EventType, context: *mut c_void, out: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        key: u32, modifiers: u32, id: HotkeyId, target: EventTargetRef,
        options: u32, out: *mut HotkeyRef,
    ) -> i32;
    fn UnregisterEventHotKey(hotkey: HotkeyRef) -> i32;
}

struct Registration {
    key: Hotkey,
    id: u32,
    handle: HotkeyRef,
    pressed: bool,
}

thread_local! {
    static REGISTRATIONS: RefCell<Vec<Registration>> = const { RefCell::new(Vec::new()) };
}

pub fn init() -> bool {
    let types = [
        EventType { class: KEYBOARD, kind: PRESSED },
        EventType { class: KEYBOARD, kind: RELEASED },
    ];
    let status = unsafe {
        InstallEventHandler(
            GetApplicationEventTarget(), handle_event, types.len(), types.as_ptr(),
            null_mut(), null_mut(),
        )
    };
    if status != 0 {
        log!("could not install the global shortcut handler (OSStatus {status})");
    }
    status == 0
}

pub fn update(config: &Config) {
    let keys: Vec<_> = config.bindings().map(|(key, _)| key).collect();
    REGISTRATIONS.with_borrow_mut(|registrations| {
        registrations.retain(|entry| {
            if keys.contains(&entry.key) {
                return true;
            }
            unsafe { UnregisterEventHotKey(entry.handle) };
            false
        });
        for key in keys {
            if registrations.iter().any(|entry| entry.key == key) {
                continue;
            }
            let modifiers = carbon_modifiers(key.mods);
            let id = (modifiers << 16) | u32::from(key.key);
            let mut handle = null_mut();
            let status = unsafe {
                RegisterEventHotKey(
                    u32::from(key.key), modifiers, HotkeyId { signature: SIGNATURE, id },
                    GetApplicationEventTarget(), EXCLUSIVE, &mut handle,
                )
            };
            if status == 0 {
                registrations.push(Registration { key, id, handle, pressed: false });
            } else {
                log!("could not register shortcut {key} (OSStatus {status})");
            }
        }
    });
}

pub fn registered_count() -> usize {
    REGISTRATIONS.with_borrow(Vec::len)
}

fn carbon_modifiers(mods: u64) -> u32 {
    [(CMD, 8), (SHIFT, 9), (OPT, 11), (CTRL, 12)]
        .into_iter()
        .filter(|(flag, _)| mods & flag != 0)
        .fold(0, |mask, (_, bit)| mask | (1 << bit))
}

extern "C" fn handle_event(_: *mut c_void, event: EventRef, _: *mut c_void) -> i32 {
    let mut id = HotkeyId { signature: 0, id: 0 };
    let status = unsafe {
        GetEventParameter(
            event, DIRECT_OBJECT, HOTKEY_ID, null_mut(), size_of::<HotkeyId>(),
            null_mut(), &mut id,
        )
    };
    if status != 0 || id.signature != SIGNATURE {
        return NOT_HANDLED;
    }
    let pressed = unsafe { GetEventKind(event) } == PRESSED;
    let key = REGISTRATIONS.with_borrow_mut(|registrations| {
        let entry = registrations.iter_mut().find(|entry| entry.id == id.id)?;
        let first_press = pressed && !entry.pressed;
        entry.pressed = pressed;
        first_press.then_some(entry.key)
    });
    if let Some(key) = key
        && let Some(action) = crate::with_config(|c| c.lookup(key.key, key.mods))
    {
        debug!("hotkey: {key} -> {action:?}");
        crate::run_action(action);
    }
    0
}
