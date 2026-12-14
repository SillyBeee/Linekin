use std::net::Ipv4Addr;
// Only DHCP (including its automatic LinkLocal child) can be restored by ipconfig set DHCP.
pub(super) fn verify_dynamic_usb(summary: &str, ifconfig: &str) -> Result<(), String> {
    let mut methods = Vec::new();
    let mut addresses = Vec::new();
    let mut in_addresses = false;
    let mut lines = summary
        .lines()
        .skip_while(|line| *line != "  IPv4 : <array> {");
    lines
        .next()
        .ok_or("USB interface has no IPv4 configuration summary")?;
    for line in lines.take_while(|line| *line != "  }") {
        if let Some(method) = line.strip_prefix("      ConfigMethod : ") {
            methods.push(method);
        }
        if in_addresses {
            if line == "      }" {
                in_addresses = false;
            } else {
                let ip = line
                    .split_once(" : ")
                    .and_then(|(_, ip)| ip.parse::<Ipv4Addr>().ok())
                    .ok_or("invalid dynamic IPv4 address")?;
                addresses.push(ip);
            }
        } else {
            in_addresses = line == "      Addresses : <array> {";
        }
    }
    if !methods.contains(&"DHCP") || !methods.iter().all(|m| matches!(*m, "DHCP" | "LinkLocal")) {
        return Err("USB IPv4 configuration must be DHCP with optional LinkLocal fallback".into());
    }
    for line in ifconfig
        .lines()
        .filter_map(|line| line.trim().strip_prefix("inet "))
    {
        let ip = line
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<Ipv4Addr>().ok())
            .ok_or("invalid interface IPv4 address")?;
        if !addresses.contains(&ip) {
            return Err(
                "USB interface has an IPv4 address outside its dynamic configuration".into(),
            );
        }
    }
    Ok(())
}

pub(super) fn service_for_interface(text: &str, interface: &str) -> Result<Option<String>, String> {
    let mut service = None;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('(') && !line.starts_with("(Hardware Port:") && line.contains(')') {
            service = line.split_once(')').map(|(_, name)| name.trim().to_owned());
        } else if let Some(detail) = line.strip_prefix("(Hardware Port: ") {
            let detail = detail.trim_end_matches(')');
            let Some((port, device)) = detail.split_once(", Device: ") else {
                continue;
            };
            if device.trim() == interface {
                return service
                    .filter(|name| !name.is_empty())
                    .map(Some)
                    .ok_or_else(|| "USB network service name is missing".into());
            }
            let _ = port;
        }
    }
    Ok(None)
}
