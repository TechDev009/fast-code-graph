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

#[cfg(not(target_os = "macos"))]
pub(crate) use fcg_core::isolate::procfs_memory_bytes as footprint_bytes;
