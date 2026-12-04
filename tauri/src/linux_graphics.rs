//! WebKitGTK and NVIDIA's own driver often disagree (a blank or white window, or the program
//! closing at start on Wayland). Before any window opens, the known workarounds are switched
//! on for that driver, unless the user set those variables already:
//!
//! - `WEBKIT_DISABLE_DMABUF_RENDERER=1`: WebKit draws without DMA-BUF (the blank window);
//! - on Wayland also `__NV_DISABLE_EXPLICIT_SYNC=1` (the "Error 71" crash).
//!
//! Other drivers keep the faster DMA-BUF path. See https://v2.tauri.app/develop/debug/linux-graphics/.

/// The variables to set: those not set already.
pub fn workarounds(nvidia: bool, wayland: bool, is_set: impl Fn(&str) -> bool) -> Vec<(&'static str, &'static str)> {
    if !nvidia {
        return Vec::new();
    }
    let mut wanted = vec![("WEBKIT_DISABLE_DMABUF_RENDERER", "1")];
    if wayland {
        wanted.push(("__NV_DISABLE_EXPLICIT_SYNC", "1"));
    }
    wanted.into_iter().filter(|(name, _)| !is_set(name)).collect()
}

/// Sets them for this process (and the ones it starts). Call first thing in `main`, before
/// any thread starts.
pub fn apply() {
    if !cfg!(target_os = "linux") {
        return;
    }
    // The proprietary driver's kernel module (nouveau doesn't have this file).
    let nvidia = std::path::Path::new("/proc/driver/nvidia/version").exists();
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    for (name, value) in workarounds(nvidia, wayland, |name| std::env::var_os(name).is_some()) {
        std::env::set_var(name, value);
    }
}

#[cfg(test)]
mod tests {
    use super::workarounds;

    #[test]
    fn only_for_nvidia_and_never_over_the_users_own() {
        assert!(workarounds(false, true, |_| false).is_empty());
        assert_eq!(workarounds(true, false, |_| false), vec![("WEBKIT_DISABLE_DMABUF_RENDERER", "1")]);
        assert_eq!(
            workarounds(true, true, |_| false),
            vec![("WEBKIT_DISABLE_DMABUF_RENDERER", "1"), ("__NV_DISABLE_EXPLICIT_SYNC", "1")]
        );
        assert_eq!(workarounds(true, true, |name| name == "WEBKIT_DISABLE_DMABUF_RENDERER"), vec![("__NV_DISABLE_EXPLICIT_SYNC", "1")]);
    }
}
