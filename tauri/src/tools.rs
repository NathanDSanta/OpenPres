//! External programs the app relies on. ffmpeg ships inside the installer (Tauri
//! `externalBin`, placed next to the app executable); a path set in Settings wins, and
//! the system one is the last resort.

use std::path::{Path, PathBuf};

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

fn is_file(p: &Path) -> bool {
    p.is_file()
}

/// The ffmpeg to run. `configured` is the Settings value ("ffmpeg" or empty = automatic).
pub fn ffmpeg(configured: &str) -> String {
    let configured = configured.trim();
    if !configured.is_empty() && configured != "ffmpeg" {
        return configured.to_string();
    }
    if let Some(bundled) = bundled("ffmpeg") {
        return bundled.to_string_lossy().into_owned();
    }
    if let Some(found) = in_path("ffmpeg") {
        return found.to_string_lossy().into_owned();
    }
    // GUI apps on macOS do not get the shell PATH (Homebrew, MacPorts).
    for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin"] {
        let p = Path::new(dir).join(exe_name("ffmpeg"));
        if is_file(&p) {
            return p.to_string_lossy().into_owned();
        }
    }
    "ffmpeg".into()
}

/// A program shipped with the app: next to the executable, or in `binaries/` during
/// development (`tauri dev` runs from target/debug).
pub fn bundled(base: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = exe_name(base);
    let mut candidates = vec![dir.join(&name)];
    #[cfg(target_os = "macos")]
    candidates.push(dir.join("../Resources").join(&name));
    // tauri dev: target/<profile>/openpres -> ../../binaries/ffmpeg-<triple>
    for up in [dir.join("../../binaries"), dir.join("../../../binaries")] {
        if let Ok(entries) = std::fs::read_dir(&up) {
            for e in entries.flatten() {
                let file = e.file_name().to_string_lossy().into_owned();
                if file.starts_with(&format!("{base}-")) && !file.ends_with(".txt") {
                    candidates.push(e.path());
                }
            }
        }
    }
    // A real ffmpeg is several MB; anything tiny is a placeholder.
    candidates
        .into_iter()
        .find(|p| is_file(p) && std::fs::metadata(p).is_ok_and(|m| m.len() > 1_000_000))
}

fn in_path(base: &str) -> Option<PathBuf> {
    let name = exe_name(base);
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(&name))
        .find(|p| is_file(p))
}

/// First line of `ffmpeg -version`, or the error when it cannot run.
pub fn ffmpeg_version(path: &str) -> Result<String, String> {
    let mut cmd = std::process::Command::new(path);
    cmd.arg("-version")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    no_window(&mut cmd);
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap_or("ffmpeg")
            .to_string()),
        Ok(out) => Err(format!("ffmpeg exited with {}", out.status)),
        Err(e) => Err(format!("cannot run `{path}`: {e}")),
    }
}

/// Prepares another program's start: no console window flashing up on Windows, and, from the
/// Linux AppImage, the system's environment rather than the AppImage's (`outside_appimage`).
pub fn no_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    for (name, value) in outside_appimage(|name| std::env::var(name).ok()) {
        match value {
            Some(value) => cmd.env(name, value),
            None => cmd.env_remove(name),
        };
    }
}

/// Same for tokio commands.
pub fn no_window_tokio(cmd: &mut tokio::process::Command) {
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    for (name, value) in outside_appimage(|name| std::env::var(name).ok()) {
        match value {
            Some(value) => cmd.env(name, value),
            None => cmd.env_remove(name),
        };
    }
}

/// Variables the AppImage's launcher and its hooks point at the AppImage's own libraries and
/// plugins (only those entries go).
const APPIMAGE_LISTS: &[&str] = &[
    "LD_LIBRARY_PATH", "PATH", "XDG_DATA_DIRS", "PYTHONPATH", "PERLLIB", "GSETTINGS_SCHEMA_DIR", "QT_PLUGIN_PATH",
    "GST_PLUGIN_SYSTEM_PATH", "GST_PLUGIN_SYSTEM_PATH_1_0", "GST_PLUGIN_PATH_1_0", "GI_TYPELIB_PATH", "GTK_PATH", "GIO_MODULE_DIR",
];
/// Variables only the AppImage sets (they go).
const APPIMAGE_OWN: &[&str] = &[
    "GST_PLUGIN_SCANNER_1_0", "GST_PTP_HELPER_1_0", "GST_REGISTRY_REUSE_PLUGIN_SCANNER", "GTK_EXE_PREFIX", "GTK_DATA_PREFIX",
    "GTK_IM_MODULE_FILE", "GDK_PIXBUF_MODULE_FILE", "GTK_THEME", "APPDIR", "APPIMAGE", "ARGV0", "OWD",
];

/// Inside the Linux AppImage (`APPDIR` set): what another program's environment needs changed,
/// as (name, the value without the AppImage's entries, or None to remove it). Started with
/// them, a program of the system would load the AppImage's older libraries: bash (xdg-open is
/// a shell script) then fails with "undefined symbol: rl_trim_arg_from_keyseq". Not for
/// starting this program again (`--server`): that one needs them.
pub fn outside_appimage(get: impl Fn(&str) -> Option<String>) -> Vec<(&'static str, Option<String>)> {
    let Some(appdir) = get("APPDIR").filter(|d| !d.trim_matches('/').is_empty()) else {
        return Vec::new();
    };
    let appdir = appdir.trim_end_matches('/').to_string();
    let ours = |entry: &str| entry == appdir || entry.starts_with(&format!("{appdir}/"));
    let mut changes = Vec::new();
    for name in APPIMAGE_LISTS {
        let Some(value) = get(name) else { continue };
        let kept: Vec<&str> = value.split(':').filter(|e| !e.is_empty() && !ours(e)).collect();
        if kept.join(":") != value {
            changes.push((*name, (!kept.is_empty()).then(|| kept.join(":"))));
        }
    }
    for name in APPIMAGE_OWN {
        if get(name).is_some() {
            changes.push((*name, None));
        }
    }
    changes
}

/// Opens a web page in the default browser of this computer.
pub fn open_url(url: &str) -> Result<(), String> {
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("rundll32");
        c.args(["url.dll,FileProtocolHandler", url]);
        c
    } else if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    no_window(&mut cmd);
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::outside_appimage;
    use std::collections::HashMap;

    #[test]
    fn other_programs_get_the_systems_environment_back() {
        let env: HashMap<&str, &str> = HashMap::from([
            ("APPDIR", "/tmp/.mount_OpenPrXyz"),
            // As the AppImage's launcher writes them: its own entries, then what there was.
            ("LD_LIBRARY_PATH", "/tmp/.mount_OpenPrXyz/usr/lib/:/tmp/.mount_OpenPrXyz/usr/lib/x86_64-linux-gnu/:"),
            ("PATH", "/tmp/.mount_OpenPrXyz/usr/bin/:/tmp/.mount_OpenPrXyz/usr/sbin/:/usr/local/bin:/usr/bin"),
            ("XDG_DATA_DIRS", "/tmp/.mount_OpenPrXyz/usr/share:/usr/share:/usr/local/share"),
            ("GIO_MODULE_DIR", "/tmp/.mount_OpenPrXyz//usr/lib/gio/modules"),
            ("GTK_THEME", "Adwaita:dark"),
            ("APPIMAGE", "/home/ana/OpenPres.AppImage"),
            // Not the AppImage's: untouched.
            ("GTK_PATH", "/usr/lib/gtk-3.0"),
            ("HOME", "/home/ana"),
        ]);
        let mut changes = outside_appimage(|name| env.get(name).map(|v| v.to_string()));
        changes.sort();
        assert_eq!(
            changes,
            vec![
                ("APPDIR", None),
                ("APPIMAGE", None),
                ("GIO_MODULE_DIR", None),
                ("GTK_THEME", None),
                ("LD_LIBRARY_PATH", None),
                ("PATH", Some("/usr/local/bin:/usr/bin".to_string())),
                ("XDG_DATA_DIRS", Some("/usr/share:/usr/local/share".to_string())),
            ]
        );
        // Outside an AppImage, nothing changes.
        assert!(outside_appimage(|name| (name != "APPDIR").then(|| env.get(name).map(|v| v.to_string())).flatten()).is_empty());
    }
}
