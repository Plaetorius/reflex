//! Resource usage of this process, for options that run in-process.

use crate::option::Usage;

/// CPU time and peak memory of the current process since it started.
pub fn self_usage() -> Usage {
    // SAFETY: `getrusage` writes a plain-old-data `rusage` into the pointer we
    // pass, which points at a zero-initialized, properly aligned local.
    let ru = unsafe {
        let mut ru: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut ru);
        ru
    };
    let secs = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    Usage {
        user_s: secs(ru.ru_utime),
        sys_s: secs(ru.ru_stime),
        // On macOS ru_maxrss is in bytes.
        max_rss_bytes: ru.ru_maxrss.max(0) as u64,
        peak_phys_footprint_bytes: peak_footprint(),
    }
}

#[cfg(target_os = "macos")]
fn peak_footprint() -> Option<u64> {
    // SAFETY: `proc_pid_rusage` with RUSAGE_INFO_V4 writes a
    // `rusage_info_v4` (plain data) into the buffer, which is a
    // zero-initialized local of exactly that type; the pointer cast to
    // `rusage_info_t` (`*mut c_void`) is what the API expects.
    unsafe {
        let mut info: libc::rusage_info_v4 = std::mem::zeroed();
        let rc = libc::proc_pid_rusage(
            libc::getpid(),
            libc::RUSAGE_INFO_V4,
            (&mut info as *mut libc::rusage_info_v4).cast(),
        );
        (rc == 0).then_some(info.ri_lifetime_max_phys_footprint)
    }
}

#[cfg(not(target_os = "macos"))]
fn peak_footprint() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn self_usage_is_plausible() {
        let u = super::self_usage();
        assert!(u.max_rss_bytes > 0);
        assert!(u.user_s >= 0.0 && u.sys_s >= 0.0);
        #[cfg(target_os = "macos")]
        assert!(u.peak_phys_footprint_bytes.unwrap_or(0) > 0);
    }
}
