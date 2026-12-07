//! Where the helper keeps its config and its state (tokens, CA, server certificate) on each system.
use std::path::PathBuf;

pub fn default_config() -> PathBuf {
    if cfg!(target_os = "windows") {
        program_data().join("helper.toml")
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/Dashledge Helper/helper.toml")
    } else {
        PathBuf::from("/etc/dashledge-helper/helper.toml")
    }
}

pub fn default_data_dir() -> PathBuf {
    if cfg!(target_os = "windows") {
        program_data()
    } else if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/Dashledge Helper")
    } else {
        PathBuf::from("/var/lib/dashledge-helper")
    }
}

fn program_data() -> PathBuf {
    std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
        .join("Dashledge Helper")
}

/// Creates the data folder, readable only by the helper's own user.
pub fn ensure_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Writes a file readable only by its owner, replacing it in one step.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        use std::io::Write;
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    // Run as root (pairing on an installed system), give the file to the folder's owner, the
    // helper's own user, so the service can read it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Some(parent) = path.parent() {
            let (me, dir) = (std::fs::metadata(path)?, std::fs::metadata(parent)?);
            if me.uid() != dir.uid() {
                let _ = std::os::unix::fs::chown(path, Some(dir.uid()), Some(dir.gid()));
            }
        }
    }
    Ok(())
}
