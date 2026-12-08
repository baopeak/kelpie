//! Optional launch at sign-in. The registration belongs to the operating system, not to
//! app-state.json: the settings page reads it back, and rewriting it on every start keeps a moved
//! or updated executable pointed to correctly.

use auto_launch::{AutoLaunch, AutoLaunchBuilder, MacOSLaunchMode, WindowsEnableMode};

use crate::fs_ops::{blocking, err, CmdResult};

/// Release and debug builds write different entries, so testing a debug build never touches the
/// installed app's registration.
fn app_name(debug: bool) -> &'static str {
    if debug { "Kelpie Dev" } else { "Kelpie" }
}

fn launch_args(minimized: bool) -> Vec<&'static str> {
    let mut args = vec!["--autostart"];
    if minimized {
        args.push("--minimized");
    }
    args
}

fn launcher(app_path: &str, minimized: bool) -> auto_launch::Result<AutoLaunch> {
    AutoLaunchBuilder::new()
        .set_app_name(app_name(cfg!(debug_assertions)))
        .set_app_path(app_path)
        .set_macos_launch_mode(MacOSLaunchMode::LaunchAgent)
        .set_windows_enable_mode(WindowsEnableMode::CurrentUser)
        .set_args(&launch_args(minimized))
        .build()
}

fn current_launcher(minimized: bool) -> CmdResult<AutoLaunch> {
    if !AutoLaunch::is_support() {
        return Err("automatic startup is not available on this system".into());
    }
    let exe = std::env::current_exe().map_err(err)?;
    let path = exe.to_str().ok_or_else(|| format!("the executable path is not valid UTF-8: {}", exe.display()))?;
    launcher(path, minimized).map_err(err)
}

/// The operating system's truth (`false` also when the user disabled the entry in its startup
/// manager), not the last setting this window remembers.
#[tauri::command]
pub async fn autostart_get() -> CmdResult<bool> {
    blocking(|| current_launcher(false)?.is_enabled().map_err(err)).await
}

/// Writes or removes the registration. Enabling again rewrites it, so an update or a changed
/// minimized choice takes effect.
#[tauri::command]
pub async fn autostart_set(enabled: bool, minimized: bool) -> CmdResult<()> {
    blocking(move || {
        let launcher = current_launcher(minimized)?;
        let result = if enabled { launcher.enable() } else { launcher.disable() };
        result.map_err(err)
    })
    .await
}

/// Whether this process was asked to open minimized. `--autostart` itself changes nothing else.
pub(crate) fn starts_minimized() -> bool {
    minimized_in(&std::env::args_os().collect::<Vec<_>>())
}

fn minimized_in(args: &[impl AsRef<std::ffi::OsStr>]) -> bool {
    args.iter().any(|a| a.as_ref() == std::ffi::OsStr::new("--minimized"))
}

#[cfg(test)]
mod tests {
    use super::{app_name, launch_args, launcher, minimized_in};

    #[test]
    fn launch_args_carry_autostart_and_optionally_minimized() {
        assert_eq!(launch_args(false), ["--autostart"]);
        assert_eq!(launch_args(true), ["--autostart", "--minimized"]);
    }

    #[test]
    fn debug_and_release_registrations_have_different_names() {
        assert_eq!(app_name(true), "Kelpie Dev");
        assert_eq!(app_name(false), "Kelpie");
    }

    #[test]
    fn the_launcher_uses_the_executable_the_args_and_the_debug_name() {
        let plain = launcher("D:/apps/kelpie.exe", false).unwrap();
        assert_eq!(plain.get_app_name(), app_name(cfg!(debug_assertions)));
        assert_eq!(plain.get_app_path(), "D:/apps/kelpie.exe");
        assert_eq!(plain.get_args(), ["--autostart"]);
        let minimized = launcher("D:/apps/kelpie.exe", true).unwrap();
        assert_eq!(minimized.get_args(), ["--autostart", "--minimized"]);
    }

    #[test]
    fn only_the_exact_minimized_argument_counts() {
        assert!(minimized_in(&["kelpie", "--minimized"]));
        assert!(minimized_in(&["kelpie", "--autostart", "--minimized"]));
        assert!(!minimized_in(&["kelpie", "--autostart"]));
        assert!(!minimized_in(&["kelpie", "--minimized=x"]));
        assert!(!minimized_in(&["kelpie", "minimized"]));
    }
}
