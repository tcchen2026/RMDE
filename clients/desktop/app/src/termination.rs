// SPDX-License-Identifier: Apache-2.0
use std::os::fd::RawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

static STOP: AtomicBool = AtomicBool::new(false);
static WAKE: AtomicI32 = AtomicI32::new(-1);

pub fn requested() -> bool {
    STOP.load(Ordering::Relaxed)
}

/// Stops the loops as a signal would; the caller then wakes them.
pub fn request() {
    STOP.store(true, Ordering::Relaxed);
}

/// SIGHUP, SIGINT, SIGQUIT and SIGTERM set the flag and write to `wake`.
/// Signals ignored at start (as under `nohup`) stay ignored.
pub fn install(wake: RawFd) -> std::io::Result<()> {
    extern "C" {
        fn signal(number: i32, handler: usize) -> usize;
        fn write(fd: i32, bytes: *const u8, count: usize) -> isize;
        #[cfg_attr(target_os = "macos", link_name = "__error")]
        #[cfg_attr(not(target_os = "macos"), link_name = "__errno_location")]
        fn errno_location() -> *mut i32;
    }
    extern "C" fn stop(_: i32) {
        STOP.store(true, Ordering::Relaxed);
        let fd = WAKE.load(Ordering::Relaxed);
        // SAFETY: write(2) is async-signal-safe; errno is restored for the interrupted code.
        unsafe {
            let errno = *errno_location();
            if fd >= 0 {
                write(fd, [0u8].as_ptr(), 1);
            }
            *errno_location() = errno;
        }
    }
    const IGNORE: usize = 1;
    const ERROR: usize = usize::MAX;
    WAKE.store(wake, Ordering::Relaxed);
    for number in [1, 2, 3, 15] {
        // Setting SIG_IGN first reads the old disposition without a window
        // in which our handler would run for an ignored signal.
        let previous = unsafe { signal(number, IGNORE) };
        if previous == ERROR
            || (previous != IGNORE
                && unsafe { signal(number, stop as *const () as usize) } == ERROR)
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}
