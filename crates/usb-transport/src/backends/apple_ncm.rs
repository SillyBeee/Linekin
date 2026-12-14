use crate::{Backend, Link, Role};
use std::{fs, path::Path};
pub struct AppleNcm;
fn identify(net: &Path, name: &str) -> Option<Link> {
    if !matches!(name, "lk-ncm0" | "lk-ncm2") {
        return None;
    }
    let read = |k: &str| fs::read_to_string(net.join(name).join(k)).ok();
    let flags = read("tun_flags")?;
    if u32::from_str_radix(flags.trim().trim_start_matches("0x"), 16).ok()? & 3 != 2
        || read("ifalias")?.trim_end_matches('\n') != "linekin:cdc-ncm:05ac:1905"
    {
        return None;
    }
    let ifindex = read("ifindex")?.trim().parse().ok()?;
    if ifindex == 0 {
        return None;
    }
    Some(Link {
        interface: name.into(),
        ifindex,
        role: Role::Host,
        backend: Backend::AppleNcm,
        physical_port: apple_port().unwrap_or_default(),
        native: None,
    })
}
impl crate::UsbBackend for AppleNcm {
    fn kind(&self) -> Backend {
        Backend::AppleNcm
    }
    fn probe(&self) -> std::io::Result<Vec<Link>> {
        Ok(["lk-ncm0", "lk-ncm2"]
            .into_iter()
            .filter_map(|n| identify(Path::new("/sys/class/net"), n))
            .collect())
    }
}
fn apple_port() -> Option<String> {
    let mut ports = fs::read_dir("/sys/bus/usb/devices")
        .ok()?
        .flatten()
        .filter(|d| {
            let read = |k: &str| fs::read_to_string(d.path().join(k)).unwrap_or_default();
            read("idVendor").trim() == "05ac" && read("idProduct").trim() == "1905"
        });
    let first = ports.next()?.file_name().into_string().ok()?;
    ports.next().is_none().then_some(first)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_accepts_partner_taps_and_distinguishes_recreated_devices() {
        let root = std::env::temp_dir().join(format!("linekin-tap-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for name in ["lk-ncm0", "lk-ncm2", "lk-ncm1", "tap0"] {
            let dir = root.join(name);
            fs::create_dir(&dir).unwrap();
            let write = |key, value| fs::write(dir.join(key), value).unwrap();
            write("tun_flags", "0x1002\n");
            write("ifindex", "42\n");
            write("ifalias", "unrelated\n");
            assert!(identify(&root, name).is_none());
            write("ifalias", "linekin:cdc-ncm:05ac:1905\n");
            if matches!(name, "lk-ncm0" | "lk-ncm2") {
                assert_eq!(identify(&root, name).unwrap().ifindex, 42);
                write("ifindex", "43\n");
                assert_eq!(identify(&root, name).unwrap().ifindex, 43);
                write("tun_flags", "0x1001\n");
            }
            assert!(identify(&root, name).is_none());
        }
        fs::remove_dir_all(root).unwrap();
    }
}
