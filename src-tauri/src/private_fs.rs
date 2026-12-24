//! Files and folders for this macOS account only, never written through a symbolic link.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

pub fn create_dir(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// Fails if anything is already at `path`, even a link.
pub fn create_new(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Starts over if anything is already at `path`.
pub fn recreate(path: &Path) -> io::Result<File> {
    remove(path)?;
    create_new(path)
}

pub fn append(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
    options.open(path)
}

/// Temp file and rename, so a crash mid-write cannot leave half a file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        create_dir(parent)?;
    }
    let tmp = with_suffix(path, ".tmp");
    recreate(&tmp)?.write_all(bytes)?;
    fs::rename(&tmp, path)
}

/// Removes the file, or the link itself. A missing one is fine.
pub fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Takes other accounts' access away. Leaves a missing file or a link alone.
pub fn restrict(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            meta => meta?,
        };
        let mode = if meta.is_dir() {
            0o700
        } else if meta.is_file() {
            0o600
        } else {
            return Ok(());
        };
        if meta.permissions().mode() & 0o7777 != mode {
            fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{symlink, PermissionsExt};

    use super::*;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).expect("metadata").permissions().mode() & 0o777
    }

    #[test]
    fn new_files_and_folders_are_private() {
        let dir = tempfile::tempdir().expect("dir");
        let file = dir.path().join("a/b/state.json");
        write_atomic(&file, b"{}").expect("write");
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(&dir.path().join("a")), 0o700);
        assert_eq!(mode(&dir.path().join("a/b")), 0o700);
        assert!(!dir.path().join("a/b/state.json.tmp").exists());
    }

    #[test]
    fn restricting_tightens_what_exists_and_skips_links() {
        let dir = tempfile::tempdir().expect("dir");
        let open = dir.path().join("open");
        let link = dir.path().join("link");
        fs::write(&open, b"x").expect("file");
        fs::set_permissions(&open, fs::Permissions::from_mode(0o644)).expect("chmod");
        symlink(&open, &link).expect("link");

        restrict(&link).expect("link");
        assert_eq!(mode(&open), 0o644);
        restrict(&open).expect("file");
        assert_eq!(mode(&open), 0o600);
        restrict(&dir.path().join("missing")).expect("missing");
    }

    #[test]
    fn writing_never_goes_through_a_link() {
        let dir = tempfile::tempdir().expect("dir");
        let victim = dir.path().join("victim");
        let target = dir.path().join("state.json");
        fs::write(&victim, b"keep").expect("victim");
        symlink(&victim, dir.path().join("state.json.tmp")).expect("tmp link");
        symlink(&victim, &target).expect("target link");

        assert!(append(&target).is_err());
        assert!(create_new(&target).is_err());
        write_atomic(&target, b"new").expect("write");
        assert_eq!(fs::read(&victim).expect("victim"), b"keep");
        assert_eq!(fs::read(&target).expect("target"), b"new");
        assert!(!fs::symlink_metadata(&target).expect("meta").is_symlink());
    }
}
