use super::*;
use std::{fs, io};
pub fn probe() -> io::Result<Vec<Link>> {
    probe_at(std::path::Path::new("/sys/class/net"))
}

fn probe_at(net: &std::path::Path) -> io::Result<Vec<Link>> {
    let mut items = vec![];
    for entry in fs::read_dir(net)? {
        let entry = entry?;
        let Ok(interface) = entry.file_name().into_string() else {
            continue;
        };
        if interface.starts_with('-')
            || !interface
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            continue;
        }
        let path = entry.path();
        let Ok(device) = path.join("device").canonicalize() else {
            continue;
        };
        let Ok(driver) = device.join("driver").canonicalize() else {
            continue;
        };
        if driver.file_name().and_then(|n| n.to_str()) != Some("cdc_ncm") {
            continue;
        }
        let Some(port) = device
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|p| p.to_str())
        else {
            continue;
        };
        let Some(ifindex) = fs::read_to_string(path.join("ifindex"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .filter(|i| *i != 0)
        else {
            continue;
        };
        items.push(Link {
            interface,
            ifindex,
            physical_port: port.to_owned(),
            role: Role::Host,
            backend: Backend::Native,
            native: None,
        });
    }
    Ok(items)
}

#[test]
fn native_requires_cdc_ncm_and_a_live_index() {
    use std::os::unix::fs::symlink;
    let root = std::env::temp_dir().join(format!("linekin-native-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let interface = root.join("net/usb0");
    let usb = root.join("1-2/1-2:1.0");
    fs::create_dir_all(&interface).unwrap();
    fs::create_dir_all(&usb).unwrap();
    fs::create_dir(root.join("cdc_ncm")).unwrap();
    symlink(&usb, interface.join("device")).unwrap();
    fs::write(interface.join("ifindex"), "42").unwrap();
    let probe = || probe_at(&root.join("net")).unwrap();
    assert!(probe().is_empty());
    symlink(root.join("cdc_ncm"), usb.join("driver")).unwrap();
    assert_eq!(probe()[0].physical_port, "1-2");
    fs::write(interface.join("ifindex"), "0").unwrap();
    assert!(probe().is_empty());
    fs::remove_dir_all(root).unwrap();
}
