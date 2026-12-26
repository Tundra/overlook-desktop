//! Where the app and its child processes keep their data.

use std::fs;
use std::path::{Path, PathBuf};

use crate::embed::model::{self, EMBEDDING_GEMMA};
use crate::private_fs;

const FOLDER: &str = "Overlook";
/// The folder's name before 0.25.
const OLD_FOLDER: &str = "com.tundraspace.crm.imessage-agent";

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
        let current = Self(parent.join(FOLDER));
        let old = Self(parent.join(OLD_FOLDER));
        let in_use = current.state().exists() || current.store().exists();
        if old.0.exists() && !in_use {
            old
        } else {
            current
        }
    }

    /// Gives the folder its current name. Call before anything in it is open.
    #[must_use]
    pub fn rename_old(self) -> Self {
        // An installed app from before the rename may be running next to a dev build.
        if tauri::is_dev() {
            return self;
        }
        self.renamed()
    }

    /// Stays in the old folder if macOS refuses, so nothing is lost.
    fn renamed(self) -> Self {
        if !self.0.ends_with(OLD_FOLDER) {
            return self;
        }
        let current = self.0.with_file_name(FOLDER);
        match fs::rename(&self.0, &current) {
            Ok(()) => Self(current),
            Err(error) => {
                eprintln!("could not rename the data folder: {error}");
                self
            }
        }
    }

    pub fn state(&self) -> PathBuf {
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

    /// Another build's files keep the folder.
    pub fn remove_if_empty(&self) {
        let _ = fs::remove_dir(&self.0);
    }

    /// For uninstalling: an app from before the rename, opened later, makes the old folder again.
    pub fn remove_leftover(&self) -> std::io::Result<()> {
        let old = Self(self.0.with_file_name(OLD_FOLDER));
        if old.0 == self.0 || !old.0.exists() {
            return Ok(());
        }
        let store = old.store();
        for file in [
            old.state(),
            old.activity(),
            private_fs::with_suffix(&store, "-wal"),
            private_fs::with_suffix(&store, "-shm"),
            store,
        ] {
            private_fs::remove(&file)?;
        }
        match fs::remove_dir_all(old.models()) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        old.remove_if_empty();
        Ok(())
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

    fn with_state(folder: PathBuf, state: &str) {
        let data = DataDir(folder);
        fs::create_dir_all(data.models()).expect("folder");
        fs::write(data.state(), state).expect("state");
        fs::write(data.model(), b"model").expect("model");
    }

    #[test]
    fn a_new_install_uses_the_current_name() {
        let parent = tempfile::tempdir().expect("dir");
        let data = DataDir::under(parent.path()).renamed();
        assert_eq!(data.0, parent.path().join(FOLDER));
    }

    #[test]
    fn an_old_folder_is_used_until_it_is_renamed_with_everything_in_it() {
        let parent = tempfile::tempdir().expect("dir");
        let old = parent.path().join(OLD_FOLDER);
        with_state(old.clone(), "old");
        let data = DataDir::under(parent.path());
        assert_eq!(data.0, old);

        let data = data.renamed();
        assert_eq!(data.0, parent.path().join(FOLDER));
        assert_eq!(fs::read(data.state()).expect("state"), b"old");
        assert!(data.model().exists());
        assert!(!old.exists());
        assert_eq!(DataDir::under(parent.path()).0, data.0);
    }

    #[test]
    fn a_folder_that_cannot_be_renamed_stays_in_use() {
        let parent = tempfile::tempdir().expect("dir");
        let old = parent.path().join(OLD_FOLDER);
        with_state(old.clone(), "old");
        let current = parent.path().join(FOLDER);
        fs::create_dir(&current).expect("current");
        fs::write(current.join("unrelated"), b"x").expect("file");

        assert_eq!(DataDir::under(parent.path()).renamed().0, old);
    }

    #[test]
    fn an_old_folder_without_settings_keeps_its_database() {
        let parent = tempfile::tempdir().expect("dir");
        let old = DataDir(parent.path().join(OLD_FOLDER));
        fs::create_dir(&old.0).expect("folder");
        fs::write(old.store(), b"messages").expect("store");

        let data = DataDir::under(parent.path()).renamed();
        assert_eq!(data.0, parent.path().join(FOLDER));
        assert_eq!(fs::read(data.store()).expect("store"), b"messages");
    }

    #[test]
    fn a_leftover_old_folder_does_not_replace_the_current_one_and_can_be_removed() {
        let parent = tempfile::tempdir().expect("dir");
        let old = parent.path().join(OLD_FOLDER);
        with_state(old.clone(), "old");
        with_state(parent.path().join(FOLDER), "current");
        let data = DataDir::under(parent.path()).renamed();
        assert_eq!(fs::read(data.state()).expect("state"), b"current");

        data.remove_leftover().expect("remove");
        assert!(!old.exists());
        assert_eq!(fs::read(data.state()).expect("state"), b"current");
        data.remove_leftover().expect("nothing left");
    }

    #[test]
    fn removing_a_leftover_spares_the_folder_in_use_and_files_of_other_builds() {
        let parent = tempfile::tempdir().expect("dir");
        let old = parent.path().join(OLD_FOLDER);
        with_state(old.clone(), "old");
        DataDir(old.clone()).remove_leftover().expect("in use");
        assert!(DataDir(old.clone()).state().exists());

        fs::write(old.join("other-build.json"), b"x").expect("file");
        let current = DataDir(parent.path().join(FOLDER));
        current.remove_leftover().expect("remove");
        assert!(old.join("other-build.json").exists());
        assert!(!DataDir(old).state().exists());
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
