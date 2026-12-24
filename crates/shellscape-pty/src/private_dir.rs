//! A folder for our temporary files that other users can't reach. On Linux
//! the system's temporary folder is shared: whoever makes a folder there
//! first owns it and what is in it.

use std::io;
use std::path::PathBuf;

/// `<temporary folder>/shellscape-<user>`, made or checked to be ours alone.
pub fn private_dir() -> io::Result<PathBuf> {
    #[cfg(unix)]
    {
        unix::private_dir_in(&std::env::temp_dir())
    }
    // Windows gives each user a temporary folder of their own.
    #[cfg(not(unix))]
    {
        let dir = std::env::temp_dir().join("shellscape");
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }
}

#[cfg(unix)]
mod unix {
    use std::fs::{DirBuilder, Permissions};
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    pub fn private_dir_in(tmp: &Path) -> io::Result<PathBuf> {
        // SAFETY: no arguments, can't fail.
        let uid = unsafe { libc::geteuid() };
        let dir = tmp.join(format!("shellscape-{uid}"));
        if ours_alone(&dir, uid) {
            return Ok(dir);
        }
        // Someone else's: use a new one, which must not exist yet.
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = tmp.join(format!("shellscape-{uid}-{}-{now}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(dir)
    }

    fn ours_alone(dir: &Path, uid: u32) -> bool {
        let made = DirBuilder::new().mode(0o700).create(dir);
        if made.is_err_and(|e| e.kind() != io::ErrorKind::AlreadyExists) {
            return false;
        }
        // Not following a symlink.
        let Ok(meta) = std::fs::symlink_metadata(dir) else {
            return false;
        };
        meta.is_dir()
            && meta.uid() == uid
            && (meta.mode() & 0o077 == 0
                || std::fs::set_permissions(dir, Permissions::from_mode(0o700)).is_ok())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn mode(p: &Path) -> u32 {
            std::fs::symlink_metadata(p).unwrap().mode() & 0o777
        }

        #[test]
        fn is_ours_alone() {
            let tmp = std::env::temp_dir().join(format!("ss-private-{}", std::process::id()));
            std::fs::create_dir_all(&tmp).unwrap();
            let dir = private_dir_in(&tmp).unwrap();
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(private_dir_in(&tmp).unwrap(), dir, "used again");

            // Open to others: closed again.
            std::fs::set_permissions(&dir, Permissions::from_mode(0o777)).unwrap();
            assert_eq!(private_dir_in(&tmp).unwrap(), dir);
            assert_eq!(mode(&dir), 0o700);

            // A link someone put there: left alone.
            let elsewhere = tmp.join("elsewhere");
            std::fs::create_dir(&elsewhere).unwrap();
            std::fs::remove_dir(&dir).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &dir).unwrap();
            let other = private_dir_in(&tmp).unwrap();
            assert_ne!(other, dir);
            assert_eq!(mode(&other), 0o700);
            std::fs::remove_dir_all(&tmp).unwrap();
        }
    }
}
