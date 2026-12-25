//! iOS system diagnostics via Darwin `sysctlbyname` and Mach `task_info`.
//!
//! Sandboxed iOS apps cannot spawn `sw_vers`, `sysctl`, or `ps`, and `libc::proc_pidinfo` is
//! prohibited on iOS. This module keeps the `unsafe` FFI calls inside `horizon-threads` so the
//! `#![forbid(unsafe_code)]` client crates can query OS version, device model, installed memory,
//! and resident memory safely.

/// iOS product version string from `kern.osproductversion` (for example `"18.3"`).
#[cfg(target_os = "ios")]
pub fn os_version() -> Option<String> {
    sysctl_string(c"kern.osproductversion")
}

#[cfg(not(target_os = "ios"))]
pub fn os_version() -> Option<String> {
    None
}

/// Hardware model identifier from `hw.machine` (for example `"iPhone16,2"`).
#[cfg(target_os = "ios")]
pub fn device_model() -> Option<String> {
    sysctl_string(c"hw.machine")
}

#[cfg(not(target_os = "ios"))]
pub fn device_model() -> Option<String> {
    None
}

/// Physical RAM installed on the device in bytes (`hw.memsize`).
#[cfg(target_os = "ios")]
pub fn total_memory_bytes() -> Option<u64> {
    let mut bytes: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    // SAFETY: `c"hw.memsize"` is NUL-terminated; `bytes` and `size` are valid locals.
    let read = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut bytes).cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (read == 0 && size == std::mem::size_of::<u64>() && bytes > 0).then_some(bytes)
}

#[cfg(not(target_os = "ios"))]
pub fn total_memory_bytes() -> Option<u64> {
    None
}

/// Current and peak resident memory of this process in bytes via Mach `MACH_TASK_BASIC_INFO`.
#[cfg(target_os = "ios")]
pub fn task_memory_bytes() -> Option<(u64, u64)> {
    unsafe extern "C" {
        static mach_task_self_: libc::mach_port_t;
    }
    // SAFETY: `info` is a plain C struct zero-initialized to the exact count passed to `task_info`;
    // `mach_task_self_` is libSystem's current task port. Fields of the packed struct are copied by
    // value without creating unaligned references.
    unsafe {
        let mut info: libc::mach_task_basic_info = std::mem::zeroed();
        let mut count: libc::mach_msg_type_number_t = libc::MACH_TASK_BASIC_INFO_COUNT;
        let status = libc::task_info(
            mach_task_self_,
            libc::MACH_TASK_BASIC_INFO,
            (&raw mut info).cast(),
            &mut count,
        );
        if status == libc::KERN_SUCCESS {
            let resident = info.resident_size;
            let peak = info.resident_size_max;
            Some((resident, peak))
        } else {
            None
        }
    }
}

#[cfg(not(target_os = "ios"))]
pub fn task_memory_bytes() -> Option<(u64, u64)> {
    None
}

#[cfg(target_os = "ios")]
fn sysctl_string(name: &std::ffi::CStr) -> Option<String> {
    let mut len: libc::size_t = 0;
    // SAFETY: `name` is NUL-terminated; passing a null `oldp` queries the required buffer size.
    if unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || len == 0
    {
        return None;
    }
    let mut buf = vec![0u8; len];
    // SAFETY: `name` is NUL-terminated and `buf` has `len` writable bytes.
    if unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    buf.truncate(len);
    while buf.last() == Some(&0) {
        buf.pop();
    }
    let text = String::from_utf8(buf).ok()?;
    (!text.is_empty()).then_some(text)
}
