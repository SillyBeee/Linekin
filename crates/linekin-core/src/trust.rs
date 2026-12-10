//! Local storage for explicitly confirmed peer fingerprints.

use link_core::pairing::CertificatePin;

// Bound file reads so corrupted local state cannot cause unbounded allocation.
const MAX_IDENTITY_BYTES: u64 = 32 * 1024;

pub fn read_identity(directory: &Path) -> io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let path = directory.join("pairing-identity.der");
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pairing identity is not a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "pairing identity permissions are too broad",
            ));
        }
    }
    let file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(MAX_IDENTITY_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_IDENTITY_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pairing identity is too large",
        ));
    }
    Ok(Some(bytes))
}

pub fn write_identity(directory: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    fs::create_dir_all(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    let mut options = fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    // A previous crash must not permanently block a fresh installation.
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let temporary = directory.join(format!(
        "pairing-identity.{}.{nonce}.pending",
        std::process::id()
    ));
    let mut file = options.open(&temporary)?;
    let result = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::hard_link(&temporary, directory.join("pairing-identity.der"))
    })();
    drop(file);
    let _ = fs::remove_file(temporary);
    result
}
use std::{fs, io, path::Path};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_pending_file_does_not_block_identity_or_allow_replacement() {
        let dir = std::env::temp_dir().join(format!(
            "linekin-trust-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("pairing-identity.pending"), b"partial").unwrap();
        write_identity(&dir, b"original").unwrap();
        assert_eq!(
            write_identity(&dir, b"replacement").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(read_identity(&dir).unwrap().unwrap(), b"original");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn first_trusted_peer_creates_private_directory_and_marker() {
        let dir = std::env::temp_dir().join(format!(
            "linekin-trust-peer-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let identity = link_core::pairing::PairingIdentity::generate().unwrap();
        let pin = identity.pin();
        remember(&dir, pin).unwrap();
        assert!(contains(&dir, pin).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }
}

pub fn forget(directory: &Path, pin: CertificatePin) -> io::Result<()> {
    let path = directory.join("trusted-peers").join(pin.to_string());
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(error),
        Err(error) => Err(error),
    }
}

pub fn contains(directory: &Path, pin: CertificatePin) -> io::Result<bool> {
    match fs::symlink_metadata(directory.join("trusted-peers").join(pin.to_string())) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn list(directory: &Path) -> io::Result<Vec<CertificatePin>> {
    let peers = directory.join("trusted-peers");
    let entries = match fs::read_dir(peers) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut pins = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        if let Some(name) = name.to_str() {
            if let Ok(pin) = name.parse() {
                pins.push(pin);
            }
        }
    }
    pins.sort_by_key(ToString::to_string);
    Ok(pins)
}

pub fn remember(directory: &Path, pin: CertificatePin) -> io::Result<()> {
    let directory = directory.join("trusted-peers");
    fs::create_dir_all(&directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    }
    let path = directory.join(pin.to_string());
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if contains(
                directory.parent().expect("trust directory has a parent"),
                pin,
            )? {
                Ok(())
            } else {
                Err(error)
            }
        }
        Err(error) => Err(error),
    }
}
