//! OS-accounted cumulative CPU, not wall time or a sum of overlapping waits.
#[cfg(windows)]
pub fn current_100ns() -> Result<u64, String> {
    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn GetProcessTimes(
            handle: *mut std::ffi::c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }
    let mut values: [FileTime; 4] = std::array::from_fn(|_| FileTime { low: 0, high: 0 });
    let [creation, exit, kernel, user] = &mut values;
    if unsafe { GetProcessTimes(GetCurrentProcess(), creation, exit, kernel, user) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let value = |v: &FileTime| ((v.high as u64) << 32) | v.low as u64;
    Ok(value(kernel) + value(user))
}
#[cfg(not(windows))]
pub fn current_100ns() -> Result<u64, String> {
    Err("P2 CPU accounting route requires Windows".into())
}
