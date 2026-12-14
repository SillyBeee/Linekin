#[cfg(unix)]
use super::trusted;
use crate::{Backend, Link, Role};
use std::{fs, path::Path};
#[cfg(unix)]
fn bulk(net: &Path, run: &Path, owner: u32) -> Option<Link> {
    let record = run.join("link");
    if !trusted(run, true, owner) || !trusted(&record, false, owner) {
        return None;
    }
    let text = fs::read_to_string(record).ok()?;
    let fields: Vec<_> = text.lines().collect();
    let ["lk-usb0", idx, port, mac, side] = fields.as_slice() else {
        return None;
    };
    let role = match (*side, *mac) {
        ("host", "02:4c:4b:01:00:01") => Role::Host,
        ("device", "02:4c:4b:01:00:02") => Role::Device,
        _ => return None,
    };
    let name = "lk-usb0";
    let read = |key: &str| {
        fs::read_to_string(net.join(name).join(key))
            .ok()
            .map(|v| v.trim().to_owned())
    };
    let ifindex = idx.parse::<u32>().ok()?;
    let flags = read("tun_flags")?;
    if ifindex == 0
        || port.is_empty()
        || read("ifindex")? != *idx
        || read("address")? != *mac
        || read("ifalias")? != "linekin:bulk:v1"
        || u32::from_str_radix(flags.trim_start_matches("0x"), 16).ok()? & 3 != 2
    {
        return None;
    }
    Some(Link {
        interface: name.into(),
        ifindex,
        physical_port: port.to_string(),
        role,
        backend: Backend::UsbBulk,
        native: None,
    })
}

/// Only explicitly started Bulk helpers publish this record.
/// Never accept the interface name alone as proof of ownership.
#[cfg(target_os = "linux")]
fn probe() -> Option<Link> {
    bulk(
        Path::new("/sys/class/net"),
        Path::new("/run/linekin-bulk"),
        0,
    )
}

#[cfg(target_os = "linux")]
mod process {
    use super::*;
    use std::{
        io,
        process::{Child, Command},
    };
    pub struct Session {
        child: Child,
        role: Role,
        port: String,
    }
    impl Session {
        /// Caller supplies a trusted absolute supervisor path and runs with required privileges.
        pub fn start(helper: &Path, role: Role, id: &str, port: &str) -> io::Result<Self> {
            let side = match role {
                Role::Host => "host",
                Role::Device => "device",
                Role::Unknown => return Err(io::ErrorKind::InvalidInput.into()),
            };
            if !helper.is_absolute() || !helper.is_file() {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            if Path::new("/run/linekin-bulk").exists() {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            use std::os::unix::process::CommandExt;
            let mut command = Command::new("/usr/bin/python3");
            let parent = std::process::id();
            // Exiting the owner should unwind the supervisor's ConfigFS stack.
            unsafe {
                command.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::getppid() as u32 != parent {
                        return Err(io::Error::from_raw_os_error(libc::ESRCH));
                    }
                    Ok(())
                });
            }
            let child = command
                .arg("-I")
                .arg(helper)
                .args([side, id, port, "--tap"])
                .spawn()?;
            Ok(Self {
                child,
                role,
                port: port.into(),
            })
        }
        pub fn status(&mut self) -> io::Result<Option<Link>> {
            if self.child.try_wait()?.is_some() {
                return Ok(None);
            }
            let pid = fs::read_to_string("/run/linekin-bulk/owner")
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok());
            if pid != Some(self.child.id()) {
                return Ok(None);
            }
            Ok(probe().filter(|l| l.role == self.role && l.physical_port == self.port))
        }
        pub fn stop(&mut self) -> io::Result<()> {
            if self.child.try_wait()?.is_none() {
                // Unreaped children retain their PID.
                if unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) } != 0 {
                    return Err(io::Error::last_os_error());
                }
                self.child.wait()?;
            }
            Ok(())
        }
    }
    impl Drop for Session {
        fn drop(&mut self) {
            let _ = self.stop();
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    #[test]
    fn rejects_replaced_or_untrusted_tap() {
        let root = std::env::temp_dir().join(format!("lk-bulk-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let owner = root.metadata().unwrap().uid();
        let tap = root.join("lk-usb0");
        fs::create_dir(&tap).unwrap();
        let record = root.join("link");
        fs::write(&record, "lk-usb0\n17\n1-3\n02:4c:4b:01:00:01\nhost\n").unwrap();
        let attrs = [
            ("ifindex", "17"),
            ("address", "02:4c:4b:01:00:01"),
            ("ifalias", "linekin:bulk:v1"),
            ("tun_flags", "0x1002"),
        ];
        for (k, v) in attrs {
            fs::write(tap.join(k), v).unwrap();
        }
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&record, fs::Permissions::from_mode(0o644)).unwrap();
        let test = || bulk(&root, &root, owner);
        assert_eq!(test().unwrap().ifindex, 17);
        for (k, v) in attrs {
            fs::write(tap.join(k), "18x").unwrap();
            assert!(test().is_none());
            fs::write(tap.join(k), v).unwrap();
        }
        fs::set_permissions(record, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(test().is_none());
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(target_os = "linux")]
pub struct UsbBulk;
#[cfg(target_os = "linux")]
impl crate::UsbBackend for UsbBulk {
    fn kind(&self) -> Backend {
        Backend::UsbBulk
    }
    fn probe(&self) -> std::io::Result<Vec<Link>> {
        Ok(probe().into_iter().collect())
    }
    fn start(
        self: std::sync::Arc<Self>,
        request: crate::Start<'_>,
    ) -> std::io::Result<Box<dyn crate::Session>> {
        match request {
            crate::Start::Existing(link) => crate::backend::attach(self, link),
            crate::Start::Bulk {
                helper,
                role,
                id,
                port,
            } => Ok(Box::new(process::Session::start(helper, role, id, port)?)),
        }
    }
}
#[cfg(target_os = "linux")]
impl crate::Session for process::Session {
    fn status(&mut self) -> std::io::Result<Option<Link>> {
        self.status()
    }
    fn stop(&mut self) -> std::io::Result<()> {
        self.stop()
    }
}
