//! Memory footprint of the current process, for the parse worker's limit.

#[cfg(target_os = "macos")]
pub(crate) fn footprint_bytes() -> u64 {
    let mut info = std::mem::MaybeUninit::<libc::rusage_info_v2>::zeroed();
    // SAFETY: the buffer is a `rusage_info_v2`, matching the requested flavor.
    let ok = unsafe {
        libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V2,
            info.as_mut_ptr().cast(),
        ) == 0
    };
    if !ok {
        return 0;
    }
    // SAFETY: zero-initialized above and filled by the successful call.
    unsafe { info.assume_init() }.ri_phys_footprint
}

/// Committed memory, so pages swapped out still count against the limit.
#[cfg(windows)]
pub(crate) fn footprint_bytes() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut info = std::mem::MaybeUninit::<PROCESS_MEMORY_COUNTERS>::zeroed();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: the pseudo-handle needs no closing, and the buffer is `size` bytes of the struct.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), info.as_mut_ptr(), size) } != 0;
    if !ok {
        return 0;
    }
    // SAFETY: zero-initialized above and filled by the successful call.
    unsafe { info.assume_init() }.PagefileUsage as u64
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) use fcg_core::isolate::procfs_memory_bytes as footprint_bytes;

#[cfg(test)]
mod tests {
    /// A probe that reports nothing would silently drop the parse worker's memory limit.
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    #[test]
    fn reports_this_process() {
        assert!(super::footprint_bytes() > 1024 * 1024);
    }
}
