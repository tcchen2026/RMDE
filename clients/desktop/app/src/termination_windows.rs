// SPDX-License-Identifier: Apache-2.0
use std::io;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use windows::core::BOOL;
use windows::Win32::{
    Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS, HANDLE},
    System::{
        Console::{SetConsoleCtrlHandler, CTRL_BREAK_EVENT, CTRL_CLOSE_EVENT, CTRL_C_EVENT},
        Threading::{CreateEventW, GetCurrentProcess, SetEvent, WaitForSingleObject},
    },
};

static STOP: AtomicBool = AtomicBool::new(false);
static WAKE: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());
static COMPLETE: AtomicPtr<std::ffi::c_void> = AtomicPtr::new(std::ptr::null_mut());

pub fn requested() -> bool {
    STOP.load(Ordering::Relaxed)
}
pub fn request() {
    STOP.store(true, Ordering::Relaxed);
}

unsafe extern "system" fn stop(event: u32) -> BOOL {
    if !matches!(event, CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT) {
        return false.into();
    }
    request();
    let _ = unsafe { SetEvent(HANDLE(WAKE.load(Ordering::Acquire))) };
    if event == CTRL_CLOSE_EVENT {
        // Returning from a close handler terminates the process; allow cleanup first.
        unsafe { WaitForSingleObject(HANDLE(COMPLETE.load(Ordering::Acquire)), 5000) };
    }
    true.into()
}

pub fn install(wake: HANDLE) -> io::Result<()> {
    // The handler may run during shutdown, after the main loop dropped its Wake.
    // These two handles live until process exit.
    unsafe {
        let process = GetCurrentProcess();
        let mut owned = HANDLE::default();
        DuplicateHandle(
            process,
            wake,
            process,
            &mut owned,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
        .map_err(io::Error::other)?;
        let complete = CreateEventW(None, true, false, None).map_err(io::Error::other)?;
        WAKE.store(owned.0, Ordering::Release);
        COMPLETE.store(complete.0, Ordering::Release);
        SetConsoleCtrlHandler(Some(stop), true).map_err(io::Error::other)
    }
}

pub fn complete() {
    let event = COMPLETE.load(Ordering::Acquire);
    if !event.is_null() {
        let _ = unsafe { SetEvent(HANDLE(event)) };
    }
}
