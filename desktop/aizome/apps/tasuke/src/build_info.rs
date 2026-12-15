//! Identify the running window independently of the daemon and the current checkout.
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub(crate) struct BuildInfo {
    pub version: String,
    pub replaced: bool,
    watch: Option<PathBuf>,
}

fn date(seconds: i64) -> String {
    let (y, m, d) = crate::time::civil(seconds.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

impl BuildInfo {
    #[cfg(feature = "live")]
    pub fn running() -> Self {
        let path = std::env::current_exe().ok();
        let version = env!("CARGO_PKG_VERSION");
        if let Some(store) = path.as_deref().and_then(|p| p.strip_prefix("/nix/store").ok()) {
            let builds = fs::read_to_string("/etc/tasuke/builds.json").unwrap_or_default();
            let details = package_details(store, &builds);
            return Self { version: format!("{version} · Nix package\n{details}"), replaced: false, watch: None };
        }
        let commit = option_env!("TASUKE_GIT_REV").unwrap_or("unavailable");
        let built = fs::metadata("/proc/self/exe").map(|m| date(m.mtime())).unwrap_or_else(|_| "unknown".into());
        Self {
            version: format!("{version} · Development\nCommit {commit}\nBuilt {built} UTC"),
            replaced: false,
            watch: path,
        }
    }

    pub fn development(&self) -> bool {
        self.watch.is_some()
    }

    pub fn check_for_replacement(&mut self) {
        if let Some(path) = &self.watch {
            self.replaced = replaced(Path::new("/proc/self/exe"), path);
        }
    }
}

// Nix normalizes executable timestamps. Use the pinned source date and only
// the record for this executable's own store path, even after a system switch.
fn package_details(store: &Path, builds: &str) -> String {
    let packages: serde_json::Value = serde_json::from_str(builds).unwrap_or_default();
    let name = store.iter().next().and_then(|s| s.to_str()).unwrap_or_default();
    let info = &packages[name];
    match (info["revision"].as_str(), info["timestamp"].as_i64()) {
        (Some(rev), Some(t)) => format!("Commit {rev}\nSource dated {} UTC", date(t)),
        _ => "Source details unavailable".to_owned(),
    }
}

// Cargo can unlink the old executable before linking the new one. Wait for
// a replacement at the original path rather than warning during that gap.
fn replaced(running: &Path, path: &Path) -> bool {
    let (Ok(old), Ok(new)) = (fs::metadata(running), fs::metadata(path)) else { return false };
    new.is_file() && new.mode() & 0o111 != 0 && (old.dev(), old.ino()) != (new.dev(), new.ino())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_running_package_supplies_the_source_date() {
        let builds = r#"{"abc-tasuke":{"revision":"12345678","timestamp":1709164800}}"#;
        let details = package_details(Path::new("abc-tasuke/bin/aizome-tasuke"), builds);
        assert_eq!(details, "Commit 12345678\nSource dated 2024-02-29 UTC");
        assert!(!package_details(Path::new("other/bin/aizome-tasuke"), builds).contains("12345678"));
    }

    #[test]
    fn the_window_distinguishes_dev_rebuilt_and_installed_copies() {
        use crate::app::{Msg, Tasuke};
        use aizome_kit::Program;
        use aizome_kit::testing::Harness;
        use aizome_kit::theme::Appearance;

        let mut app = Tasuke::fixture("home").unwrap();
        app.build = Some(BuildInfo {
            version: "0.1.0 · Development".into(),
            replaced: false,
            watch: Some(std::env::current_exe().unwrap()),
        });
        let mut h = Harness::with(app, Appearance::default(), false);
        let w = h.window();
        h.send(Msg::Tick);
        assert!(h.texts(w).iter().any(|s| s == "DEV"));
        assert!(h.title(w).ends_with("Tasuke DEV"));
        assert_eq!(h.program().info().app_id, "org.aizome.TasukeDev");
        assert_eq!(h.program().info().name, "Tasuke Dev");
        assert!(h.program().info().version.unwrap().contains("Development"));
        assert!(!h.texts(w).iter().any(|s| s.contains("New build ready")));
        h.program_mut().build.as_mut().unwrap().watch = Some("/bin/sh".into());
        h.send(Msg::Tick);
        assert!(h.texts(w).iter().any(|s| s.contains("New build ready")));
        h.program_mut().build =
            Some(BuildInfo { version: "0.1.0 · Nix package".into(), replaced: false, watch: None });
        h.send(Msg::Tick);
        assert!(h.title(w).ends_with("Tasuke"));
        assert_eq!(h.program().info().app_id, "org.aizome.Tasuke");
        assert_eq!(h.program().info().name, "Tasuke");
        assert!(!h.texts(w).iter().any(|s| s == "DEV" || s.contains("New build ready")));
    }

    #[test]
    fn only_an_executable_replacement_triggers_the_notice() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("tasuke-build-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let old = root.join("original");
        let path = root.join("tasuke");
        fs::write(&old, "old").unwrap();
        fs::set_permissions(&old, fs::Permissions::from_mode(0o755)).unwrap();
        fs::hard_link(&old, &path).unwrap();
        assert!(!replaced(&old, &path));
        fs::remove_file(&path).unwrap();
        assert!(!replaced(&old, &path));
        fs::write(&path, "new").unwrap();
        assert!(!replaced(&old, &path));
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(replaced(&old, &path));
        fs::remove_dir_all(root).unwrap();
    }
}
