#[cfg(any(target_os = "linux", test))]
pub mod apple_ncm;
pub mod native;
#[cfg(any(target_os = "linux", test))]
pub mod ncm_gadget;
#[cfg(all(unix, any(target_os = "linux", test)))]
pub mod usb_bulk;
#[cfg(all(unix, any(target_os = "linux", test)))]
use std::{fs, path::Path};
#[cfg(all(unix, any(target_os = "linux", test)))]
pub(crate) fn trusted(path: &Path, dir: bool, owner: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    fs::symlink_metadata(path).is_ok_and(|m| {
        m.uid() == owner
            && m.mode() & 0o022 == 0
            && if dir {
                m.is_dir()
            } else {
                m.is_file() && m.len() <= 512
            }
    })
}
