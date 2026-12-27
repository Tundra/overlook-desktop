//! Where the app and its child processes keep their data.

use std::fs;
use std::path::{Path, PathBuf};

use crate::embed::model::{self, EMBEDDING_GEMMA};
use crate::private_fs;

const FOLDER: &str = "Overlook";

#[derive(Debug, Clone)]
pub struct DataDir(PathBuf);

impl DataDir {
    pub fn locate() -> Result<Self, String> {
        dirs::data_dir()
            .map(|parent| Self::under(&parent))
            .ok_or_else(|| "this account has no data folder".to_owned())
    }

    /// The app's folder inside `parent`, which is `~/Library/Application Support` on a Mac.
    pub fn under(parent: &Path) -> Self {
        Self(parent.join(FOLDER))
    }

    pub fn state(&self) -> PathBuf {
        self.0.join(per_build("state.json", "state.dev.json"))
    }

    /// The settings file's name before 0.27.
    fn old_state(&self) -> PathBuf {
        self.0
            .join(per_build("agent-state.json", "agent-state.dev.json"))
    }

    pub fn store(&self) -> PathBuf {
        self.0.join(per_build("overlook.db", "overlook.dev.db"))
    }

    pub fn activity(&self) -> PathBuf {
        self.0
            .join(per_build("ai-activity.json", "ai-activity.dev.json"))
    }

    pub fn models(&self) -> PathBuf {
        self.0.join("models")
    }

    pub fn model(&self) -> PathBuf {
        model::path(&self.models(), &EMBEDDING_GEMMA)
    }

    /// Holds the app version whose first Metal run is already paid for.
    pub fn warm_marker(&self) -> PathBuf {
        self.models()
            .join(per_build("warm-version", "warm-version.dev"))
    }

    /// Creates the folder and tightens what earlier versions left readable by other accounts.
    pub fn prepare(&self) -> std::io::Result<()> {
        private_fs::create_dir(&self.0)?;
        if self.old_state().exists() && !self.state().exists() {
            fs::rename(self.old_state(), self.state())?;
        }
        for dir in [self.0.clone(), self.models()] {
            private_fs::restrict(&dir)?;
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                    private_fs::restrict(&entry.path())?;
                }
            }
        }
        Ok(())
    }

    /// For uninstalling: an app from before 0.27, opened later, makes the old file again.
    pub fn remove_old_state(&self) -> std::io::Result<()> {
        private_fs::remove(&self.old_state())
    }

    /// Another build's files keep the folder.
    pub fn remove_if_empty(&self) {
        let _ = fs::remove_dir(&self.0);
    }

    /// The real path of an existing file, refused if a link takes it out of this folder.
    pub fn confine(&self, path: &Path) -> Result<PathBuf, String> {
        let real = |path: &Path| {
            fs::canonicalize(path).map_err(|e| format!("could not find {}: {e}", path.display()))
        };
        let file = real(path)?;
        if file.starts_with(real(&self.0)?) {
            Ok(file)
        } else {
            Err(format!("{} leads outside the data folder", path.display()))
        }
    }
}

/// Dev builds share the folder with the installed app, so they keep separate files.
const fn per_build(release: &'static str, dev: &'static str) -> &'static str {
    if tauri::is_dev() {
        dev
    } else {
        release
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preparing_keeps_settings_saved_under_the_old_name() {
        let parent = tempfile::tempdir().expect("dir");
        let data = DataDir::under(parent.path());
        let old = data.old_state();
        fs::create_dir(&data.0).expect("folder");
        fs::write(&old, "old").expect("old");
        data.prepare().expect("prepare");
        assert_eq!(fs::read(data.state()).expect("state"), b"old");
        assert!(!old.exists());

        fs::write(&old, "older").expect("old");
        data.prepare().expect("prepare");
        assert_eq!(fs::read(data.state()).expect("state"), b"old");

        data.remove_old_state().expect("remove");
        assert!(!old.exists());
        assert!(data.state().exists());
        data.remove_old_state().expect("nothing left");
    }

    #[cfg(unix)]
    #[test]
    fn preparing_tightens_an_existing_folder() {
        use std::os::unix::fs::PermissionsExt;

        let parent = tempfile::tempdir().expect("dir");
        let data = DataDir::under(parent.path());
        let wal = private_fs::with_suffix(&data.store(), "-wal");
        let files = [data.state(), data.store(), wal, data.model()];
        fs::create_dir_all(data.models()).expect("models");
        for file in &files {
            fs::write(file, b"x").expect("file");
        }
        let set = |path: &Path, mode| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
        };
        for file in &files {
            set(file, 0o644);
        }
        set(&data.models(), 0o755);
        set(&data.0, 0o755);

        data.prepare().expect("prepare");
        let mode = |path: &Path| fs::metadata(path).expect("meta").permissions().mode() & 0o777;
        assert!(files.iter().all(|file| mode(file) == 0o600));
        assert_eq!((mode(&data.0), mode(&data.models())), (0o700, 0o700));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_leads_outside_is_refused() {
        let parent = tempfile::tempdir().expect("dir");
        let data = DataDir::under(parent.path());
        data.prepare().expect("prepare");
        let outside = parent.path().join("outside.db");
        fs::write(&outside, b"x").expect("outside");
        std::os::unix::fs::symlink(&outside, data.store()).expect("link");

        assert!(data.confine(&data.store()).is_err());
        assert!(data.confine(&outside).is_err());
        assert!(data.confine(&data.state()).is_err(), "missing");
        fs::write(data.state(), b"{}").expect("state");
        assert!(data.confine(&data.state()).is_ok());
    }
}
