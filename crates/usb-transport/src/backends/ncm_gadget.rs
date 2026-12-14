use crate::{Backend, Link, Role};
use std::{fs, path::Path};
pub struct NcmGadget;
fn identify(net: &Path, record: &Path) -> Option<Link> {
    let text = fs::read_to_string(record).ok()?;
    let fields: Vec<_> = text.lines().collect();
    let [name, index, port, mac] = fields.as_slice() else {
        return None;
    };
    if name.is_empty()
        || name.len() > 15
        || name.starts_with('-')
        || matches!(*name, "." | ".." | "lk-usb0" | "lk-ncm0" | "lk-ncm2")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        return None;
    }
    let ifindex = index.parse::<u32>().ok()?;
    let attr = |key: &str| fs::read_to_string(net.join(name).join(key)).ok();
    if ifindex == 0
        || port.is_empty()
        || mac.is_empty()
        || attr("ifindex")?.trim() != ifindex.to_string()
        || attr("address")?.trim() != *mac
    {
        return None;
    }
    Some(Link {
        interface: name.to_string(),
        ifindex,
        physical_port: port.to_string(),
        role: Role::Device,
        backend: Backend::NcmGadget,
        native: None,
    })
}
impl crate::UsbBackend for NcmGadget {
    fn kind(&self) -> Backend {
        Backend::NcmGadget
    }
    fn probe(&self) -> std::io::Result<Vec<Link>> {
        let record = Path::new("/run/linekin-gadget/link");
        #[cfg(unix)]
        if !super::trusted(record.parent().unwrap(), true, 0) || !super::trusted(record, false, 0) {
            return Ok(vec![]);
        }
        Ok(identify(Path::new("/sys/class/net"), record)
            .into_iter()
            .collect())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gadget_must_match_the_live_interface_generation() {
        let root = std::env::temp_dir().join(format!("linekin-gadget-test-{}", std::process::id()));
        let dir = root.join("usb0");
        fs::create_dir_all(&dir).unwrap();
        let link = root.join("link");
        let resolve = || identify(&root, &link);
        fs::write(dir.join("ifindex"), "42\n").unwrap();
        fs::write(dir.join("address"), "02:01:02:03:04:05\n").unwrap();
        fs::write(&link, "usb0\n42\nudc0\n02:01:02:03:04:05\n").unwrap();
        let found = resolve().unwrap();
        assert_eq!(found.ifindex, 42);
        assert_eq!(found.physical_port, "udc0");
        fs::write(dir.join("ifindex"), "43").unwrap();
        assert!(resolve().is_none());
        fs::write(dir.join("ifindex"), "42").unwrap();
        fs::write(dir.join("address"), "02:01:02:03:04:06").unwrap();
        assert!(resolve().is_none());
        fs::remove_dir_all(root).unwrap();
    }
}
