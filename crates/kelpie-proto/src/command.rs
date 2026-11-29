//! Process-launch helpers shared by the daemon and the app.

use std::path::{Path, PathBuf};

/// Starts a Windows process without making a console window.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Hides the console window a Windows child process would otherwise open.
///
/// Everywhere else this does nothing, so callers can use it unconditionally.
pub trait NoWindow {
    fn no_window(&mut self) -> &mut Self;
}

impl NoWindow for std::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            self.creation_flags(CREATE_NO_WINDOW);
        }
        self
    }
}

impl NoWindow for tokio::process::Command {
    fn no_window(&mut self) -> &mut Self {
        #[cfg(windows)]
        self.creation_flags(CREATE_NO_WINDOW);
        self
    }
}

/// Finds `program` the way a shell's PATH lookup would.
pub fn which(program: &str) -> Option<PathBuf> {
    let dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|paths| std::env::split_paths(&paths).collect())?;
    which_in(program, &dirs)
}

/// Finds `program` in `dirs` the way a shell's PATH lookup would.
///
/// A program name containing a path separator is taken as the path itself: it is the answer
/// when it exists and there is no PATH lookup. On Windows an extension-less program name is
/// completed from PATHEXT; a name with an extension is tried exactly first, then with the
/// PATHEXT extensions.
pub fn which_in(program: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.components().count() > 1 {
        return path.exists().then(|| path.to_path_buf());
    }
    let has_ext = path.extension().is_some();
    let mut exts: Vec<String> = Vec::new();
    if cfg!(windows) {
        if has_ext {
            // The exact name comes first; an extension in the name does not stop completion.
            exts.push(String::new());
        } else if let Some(pathext) = std::env::var_os("PATHEXT") {
            exts = pathext.to_string_lossy().split(';').filter(|e| !e.is_empty()).map(|e| e.to_ascii_lowercase()).collect();
        }
        if exts.is_empty() {
            exts = [".com", ".exe", ".bat", ".cmd"].into_iter().map(str::to_string).collect();
        }
    } else {
        exts.push(String::new());
    }
    dirs.iter().flat_map(|dir| exts.iter().map(move |ext| dir.join(format!("{program}{ext}")))).find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new() -> Dir {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let d = std::env::temp_dir().join(format!("kelpie-which-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn file(&self, name: &str) -> PathBuf {
            let p = self.0.join(name);
            std::fs::write(&p, b"x").unwrap();
            p
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_program_is_completed_from_pathext() {
        let d = Dir::new();
        let cmd = d.file("x.cmd");
        assert_eq!(which_in("x", &[d.0.clone()]), Some(cmd));
    }

    #[cfg(windows)]
    #[test]
    fn an_extension_less_windows_file_is_not_a_program() {
        let d = Dir::new();
        d.file("x");
        assert_eq!(which_in("x", &[d.0.clone()]), None);
    }

    #[test]
    fn a_program_named_with_its_extension_is_found_as_it_is() {
        let d = Dir::new();
        let exe = d.file("x.exe");
        assert_eq!(which_in("x.exe", &[d.0.clone()]), Some(exe));
    }

    #[test]
    fn a_path_with_a_separator_is_not_looked_for_in_the_path() {
        let d = Dir::new();
        let direct = d.file("x");
        assert_eq!(which_in(direct.to_str().unwrap(), &[PathBuf::from("nowhere")]), Some(direct.clone()));
        assert_eq!(which_in("missing/x", &[d.0.clone()]), None);
    }

    #[test]
    fn earlier_folders_win() {
        let a = Dir::new();
        let b = Dir::new();
        let name = if cfg!(windows) { "x.exe" } else { "x" };
        let first = a.file(name);
        b.file(name);
        assert_eq!(which_in(if cfg!(windows) { "x" } else { "x" }, &[a.0.clone(), b.0.clone()]), Some(first));
    }

    #[test]
    fn no_window_is_available_for_both_command_types() {
        let mut std_cmd = std::process::Command::new("x");
        std_cmd.no_window();
        let mut tokio_cmd = tokio::process::Command::new("x");
        tokio_cmd.no_window();
    }
}
