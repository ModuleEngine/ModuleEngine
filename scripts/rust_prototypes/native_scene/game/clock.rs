//! Machine-wide QPC, never process-local Instant subtraction.
use serde_json::{Value, json};
#[cfg(windows)]
#[link(name = "Kernel32")]
unsafe extern "system" {
    fn QueryPerformanceCounter(value: *mut i64) -> i32;
    fn QueryPerformanceFrequency(value: *mut i64) -> i32;
}
#[cfg(windows)]
pub fn now() -> Option<u64> {
    let mut v = 0i64;
    let ok = unsafe { QueryPerformanceCounter(&mut v) };
    (ok != 0 && v >= 0).then_some(v as u64)
}
#[cfg(not(windows))]
pub fn now() -> Option<u64> {
    None
}
pub fn metadata() -> Value {
    #[cfg(windows)]
    {
        let mut v = 0i64;
        let ok = unsafe { QueryPerformanceFrequency(&mut v) };
        if ok != 0 && v > 0 {
            return json!({"kind":"qpc","frequency":v});
        }
    }
    json!({"kind":"unavailable","frequency":null})
}
