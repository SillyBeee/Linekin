use std::process::Command;
pub fn mac_usb_interfaces() -> Result<Vec<String>, String> {
    let ports = Command::new("/usr/sbin/networksetup")
        .arg("-listallhardwareports")
        .output()
        .map_err(|error| error.to_string())?;
    if !ports.status.success() {
        return Err("无法读取 macOS 硬件端口".into());
    }
    let text = String::from_utf8_lossy(&ports.stdout);
    Ok(text
        .lines()
        .zip(text.lines().skip(1))
        .filter_map(|(label, device)| {
            let name = device.strip_prefix("Device: ")?;
            let suffix = name.strip_prefix("en")?;
            (!suffix.is_empty()
                && suffix.bytes().all(|b| b.is_ascii_digit())
                && label == format!("Hardware Port: Ethernet Adapter ({name})"))
            .then(|| name.to_owned())
        })
        .collect())
}

use super::*;
use crate::NativeInfo;
fn parse(output: &str) -> NativeInfo {
    let mut info = NativeInfo {
        adapter_id: None,
        active: None,
        addresses: vec![],
    };
    for line in output.lines() {
        let mut fields = line.split_whitespace();
        match (fields.next(), fields.next()) {
            (Some("status:"), Some("active")) => info.active = Some(true),
            (Some("status:"), Some("inactive")) => info.active = Some(false),
            (Some("inet" | "inet6"), Some(ip)) => info.addresses.push(ip.to_owned()),
            _ => {}
        }
    }
    info
}
pub fn probe() -> std::io::Result<Vec<Link>> {
    let mut links = vec![];
    for interface in mac_usb_interfaces().map_err(std::io::Error::other)? {
        let name = std::ffi::CString::new(interface.as_str())?;
        unsafe extern "C" {
            fn if_nametoindex(name: *const std::ffi::c_char) -> u32;
        }
        let ifindex = unsafe { if_nametoindex(name.as_ptr()) };
        if ifindex == 0 {
            continue;
        }
        let out = Command::new("/sbin/ifconfig").arg(&interface).output()?;
        if !out.status.success() {
            continue;
        }
        links.push(Link {
            interface,
            ifindex,
            physical_port: String::new(),
            role: Role::Unknown,
            backend: Backend::Native,
            native: Some(parse(&String::from_utf8_lossy(&out.stdout))),
        });
    }
    Ok(links)
}
#[test]
fn reads_usb_addresses_and_distinguishes_inactive_link() {
    let link = parse(
        "inet6 fe80::1%en3 prefixlen 64\ninet 169.254.1.2 netmask 0xffff0000\nstatus: active\n",
    );
    assert_eq!(link.active, Some(true));
    assert_eq!(link.addresses, ["fe80::1%en3", "169.254.1.2"]);
    assert_eq!(parse("status: inactive").active, Some(false));
}
