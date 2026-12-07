use std::{
    net::Ipv4Addr,
    process::Command,
    time::{Duration, Instant},
};

const DHCP_DEADLINE: Duration = Duration::from_secs(15);

pub struct MacReceiver {
    interface: String,
    original_service: Option<String>,
    original_network: ScopedNetwork,
    original_lease: Option<DhcpLease>,
    original_xid: Option<String>,
    sharing_lease: Option<DhcpLease>,
    staged: bool,
    lease_deadline: Option<Instant>,
    next_probe: Instant,
    renewal: Option<crate::mac_supplier::SupplierBroker>,
    renewed: bool,
}

impl MacReceiver {
    pub fn begin(interface: &str) -> Result<Self, String> {
        crate::validate_mac_usb_interface(interface)?;
        let original_service = dynamic_configuration(interface)?;
        let snapshot = Self::lease_snapshot(interface)?;
        let (original_lease, original_xid) =
            snapshot.map_or((None, None), |(lease, xid)| (Some(lease), xid));
        let receiver = Self {
            interface: interface.to_owned(),
            original_service,
            original_network: ScopedNetwork::capture(interface)?,
            original_lease,
            original_xid,
            sharing_lease: None,
            staged: true, // The peer may start DHCP as soon as Request/Accept is sent.
            lease_deadline: None,
            next_probe: Instant::now(),
            renewal: None,
            renewed: false,
        };
        if receiver.usb_is_default_route()? {
            return Err("USB link is currently carrying the default route".into());
        }
        Ok(receiver)
    }

    /// The baseline already requires active system DHCP. Poll for its new lease.
    pub fn start_dhcp(&mut self) -> Result<(), String> {
        self.validate_unchanged()?;
        self.lease_deadline = Some(Instant::now() + DHCP_DEADLINE);
        self.next_probe = Instant::now();
        Ok(())
    }

    pub fn poll_dhcp(&mut self, request_deadline: Instant) -> Result<bool, String> {
        self.poll_dhcp_with(
            Instant::now(),
            request_deadline,
            Self::sharing_lease_now,
            crate::mac_supplier::SupplierBroker::renew,
        )
    }

    fn poll_dhcp_with(
        &mut self,
        now: Instant,
        request_deadline: Instant,
        probe: impl FnOnce(&Self) -> Result<Option<DhcpLease>, String>,
        renew: impl FnOnce(&str) -> Result<crate::mac_supplier::SupplierBroker, String>,
    ) -> Result<bool, String> {
        if now >= request_deadline {
            return Err("receiver request expired".into());
        }
        if !self.renewed {
            if self.renewal.is_none() {
                self.renewal = Some(renew(&self.interface)?);
            }
            if !self
                .renewal
                .as_mut()
                .expect("receiver helper")
                .poll(request_deadline)?
            {
                return Ok(false);
            }
            self.renewed = true;
            self.lease_deadline = Some(now + DHCP_DEADLINE);
        }
        let deadline = self.lease_deadline.ok_or("receiver has no pending lease")?;
        if now >= deadline {
            return Err("USB DHCP did not provide a fresh sharing lease before timeout".into());
        }
        if now < self.next_probe {
            return Ok(false);
        }
        self.next_probe = now + Duration::from_millis(250);
        if let Some(lease) = probe(self)? {
            self.sharing_lease = Some(lease);
            self.lease_deadline = None;
            return Ok(true);
        }
        Ok(false)
    }

    /// Clear stale lease-derived router/DNS state, re-enable original DHCP mode, and verify a fresh lease.
    /// On any error retain `staged`, so the caller may retry rollback.
    pub fn rollback(&mut self) -> Result<(), String> {
        if let Some(broker) = self.renewal.as_mut() {
            broker.stop()?;
            self.renewal = None;
        }
        if !self.staged {
            return Ok(());
        }
        // After helper STOP the interface can briefly have neither an IPv4 summary
        // nor a packet. All validation belongs inside the bounded read-only retry.

        // The session helper has already reset this interface when acknowledging STOP.
        // Always verify against the application's pre-publication baseline.

        // DHCP can briefly have no addresses or packet while it is negotiating.
        // Only acknowledge a settled original lease or link-local fallback.
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut settled_since = None;
        loop {
            // A transient summary/packet mismatch after NONE -> DHCP is inconclusive.
            // Keep this attempt read-only until the deadline, including on probe errors.
            if self.rollback_observed().unwrap_or(false) {
                if settled_since.get_or_insert_with(Instant::now).elapsed()
                    >= Duration::from_secs(2)
                {
                    break;
                }
            } else {
                settled_since = None;
            }
            if Instant::now() >= deadline {
                return Err(super::ROLLBACK_VERIFICATION_TIMED_OUT.into());
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        self.staged = false;
        Ok(())
    }

    fn rollback_observed(&self) -> Result<bool, String> {
        self.validate_unchanged()?;
        let live = Self::usb_dhcp_lease(&self.interface)?;
        let config = output("/sbin/ifconfig", &[&self.interface])?;
        Ok(rollback_matches(
            &self.original_network,
            &ScopedNetwork::capture(&self.interface)?,
            self.original_lease.as_ref(),
            self.sharing_lease.as_ref(),
            live.as_ref(),
            &config,
        ))
    }

    fn validate_unchanged(&self) -> Result<(), String> {
        if dynamic_configuration(&self.interface)? != self.original_service {
            return Err("USB network service mapping changed".into());
        }
        Ok(())
    }

    fn usb_is_default_route(&self) -> Result<bool, String> {
        let output = Command::new("/sbin/route")
            .args(["-n", "get", "default"])
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Ok(false);
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(text.lines().any(|line| {
            line.trim()
                .strip_prefix("interface:")
                .is_some_and(|name| name.trim() == self.interface)
        }))
    }

    fn sharing_lease_now(&self) -> Result<Option<DhcpLease>, String> {
        Ok(
            Self::lease_snapshot(&self.interface)?.and_then(|(lease, xid)| {
                (lease.supports_sharing()
                    && fresh_lease(
                        self.original_lease.as_ref(),
                        self.original_xid.as_deref(),
                        &lease,
                        xid.as_deref(),
                    ))
                .then_some(lease)
            }),
        )
    }

    fn usb_dhcp_lease(interface: &str) -> Result<Option<DhcpLease>, String> {
        Ok(Self::lease_snapshot(interface)?.map(|(lease, _)| lease))
    }

    fn lease_snapshot(interface: &str) -> Result<Option<(DhcpLease, Option<String>)>, String> {
        let packet = Command::new("/usr/sbin/ipconfig")
            .args(["getpacket", interface])
            .output()
            .map_err(|e| e.to_string())?;
        let config = output("/sbin/ifconfig", &[interface])?;
        let packet = packet
            .status
            .success()
            .then(|| String::from_utf8_lossy(&packet.stdout));
        active_snapshot(packet.as_deref(), &config)
    }
}

// getpacket can retain an earlier transaction after the interface has reverted to
// IPv4LL. Use the kernel addresses to decide whether a packet is a live baseline.
fn active_snapshot(
    packet: Option<&str>,
    config: &str,
) -> Result<Option<(DhcpLease, Option<String>)>, String> {
    let addresses = kernel_addresses(config)?;
    let mut assigned = addresses.into_iter().filter(|ip| !ip.is_link_local());
    let Some(ip) = assigned.next() else {
        return Ok(None);
    };
    if assigned.next().is_some() {
        return Err("ambiguous USB IPv4 baseline".into());
    }
    let packet = packet.ok_or("USB address has no matching DHCP packet")?;
    let lease = parse_dhcp_packet(packet)?;
    if !lease.matches_interface_ip(ip) {
        return Err("DHCP packet and kernel USB address disagree".into());
    }
    let xid = packet
        .lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim() == "xid")
        .map(|(_, v)| v.trim().to_owned());
    Ok(Some((lease, xid)))
}

#[derive(Default, Debug, PartialEq, Eq)]
struct ScopedNetwork {
    resolvers: Vec<Vec<String>>,
    gateways: Vec<String>,
}

impl ScopedNetwork {
    fn capture(interface: &str) -> Result<Self, String> {
        Self::parse(
            interface,
            &output("/usr/sbin/scutil", &["--dns"])?,
            &output("/usr/sbin/netstat", &["-rn", "-f", "inet"])?,
        )
    }

    fn parse(interface: &str, dns: &str, routes: &str) -> Result<Self, String> {
        if !dns.trim_start().starts_with("DNS configuration")
            && dns.trim() != "No DNS configuration available"
        {
            return Err("unrecognized DNS configuration".into());
        }
        let mut resolvers = Vec::new();
        let mut scoped = false;
        let mut block = Vec::new();
        let mut ours = false;
        for line in dns
            .lines()
            .map(str::trim)
            .chain(std::iter::once("resolver #end"))
        {
            if line.starts_with("DNS configuration") || line.starts_with("resolver #") {
                if ours {
                    resolvers.push(std::mem::take(&mut block));
                } else {
                    block.clear();
                }
                ours = false;
                if line.starts_with("DNS configuration") {
                    scoped = line == "DNS configuration (for scoped queries)";
                }
            } else if scoped {
                if let Some((key, value)) = line.split_once(':') {
                    let (key, value) = (key.trim(), value.trim());
                    if key == "if_index" {
                        ours = value.split_once('(').and_then(|(_, v)| v.strip_suffix(')'))
                            == Some(interface);
                    } else if key.starts_with("nameserver[")
                        || key.starts_with("search domain[")
                        || matches!(key, "domain" | "port" | "options" | "order")
                    {
                        block.push(format!("{key}={value}"));
                    }
                }
            }
        }
        resolvers.sort();
        let mut lines = routes
            .lines()
            .map(|line| line.split_whitespace().collect::<Vec<_>>());
        let header = lines
            .find(|row| row.first() == Some(&"Destination"))
            .ok_or("missing IPv4 routing table")?;
        let column = |name| {
            header
                .iter()
                .position(|&field| field == name)
                .ok_or("invalid IPv4 routing columns")
        };
        let (gateway, netif) = (column("Gateway")?, column("Netif")?);
        let mut gateways = Vec::new();
        for row in lines.filter(|row| matches!(row.first(), Some(&"default" | &"0.0.0.0/0"))) {
            if *row.get(netif).ok_or("truncated IPv4 default route")? == interface {
                gateways.push(row.get(gateway).ok_or("missing IPv4 gateway")?.to_string());
            }
        }
        gateways.sort();
        Ok(Self {
            resolvers,
            gateways,
        })
    }
}

fn kernel_addresses(config: &str) -> Result<Vec<Ipv4Addr>, String> {
    config
        .lines()
        .filter_map(|line| line.trim().strip_prefix("inet "))
        .map(|v| {
            v.split_whitespace()
                .next()
                .and_then(|ip| ip.parse().ok())
                .ok_or_else(|| "invalid interface IPv4 address".into())
        })
        .collect()
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct DhcpLease {
    yiaddr: Ipv4Addr,
    subnet_mask: Ipv4Addr,
    routers: Vec<Ipv4Addr>,
    dns_servers: Vec<Ipv4Addr>,
    server: Option<Ipv4Addr>,
}
impl DhcpLease {
    fn supports_sharing(&self) -> bool {
        !self.routers.is_empty() && !self.dns_servers.is_empty()
    }

    fn matches_interface_ip(&self, ip: Ipv4Addr) -> bool {
        self.yiaddr == ip
    }
}

fn fresh_lease(
    original: Option<&DhcpLease>,
    old_xid: Option<&str>,
    lease: &DhcpLease,
    xid: Option<&str>,
) -> bool {
    original != Some(lease) || matches!((old_xid, xid), (Some(old), Some(new)) if old != new)
}

fn rollback_matches(
    original_network: &ScopedNetwork,
    live_network: &ScopedNetwork,
    original: Option<&DhcpLease>,
    sharing: Option<&DhcpLease>,
    live: Option<&DhcpLease>,
    config: &str,
) -> bool {
    original_network == live_network && restored(original, sharing, live, config)
}

fn restored(
    original: Option<&DhcpLease>,
    sharing: Option<&DhcpLease>,
    live: Option<&DhcpLease>,
    config: &str,
) -> bool {
    let Ok(addresses) = kernel_addresses(config) else {
        return false;
    };
    if let Some(lease) = live {
        return Some(lease) == original
            && addresses.contains(&lease.yiaddr)
            && addresses
                .iter()
                .all(|ip| *ip == lease.yiaddr || ip.is_link_local());
    }
    if addresses.is_empty() {
        return config.lines().any(|line| line.trim() == "status: inactive");
    }
    original.is_none()
        && addresses
            .iter()
            .all(|ip| ip.is_link_local() && sharing.is_none_or(|lease| lease.yiaddr != *ip))
}

fn parse_dhcp_packet(packet: &str) -> Result<DhcpLease, String> {
    let value = |key: &str| -> Result<&str, String> {
        packet
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(['=', ':'])?;
                (name.split_whitespace().next()? == key).then_some(value.trim())
            })
            .ok_or_else(|| format!("DHCP packet is missing {key}"))
    };
    let yiaddr = parse_single_ipv4(value("yiaddr")?, "yiaddr")?;
    let subnet_mask = parse_single_ipv4(value("subnet_mask")?, "subnet_mask")?;
    // DHCP options 3 and 6 may be absent on the original USB network.
    // Preserve absence in the snapshot, and reject malformed options when present.
    let optional_list = |key| -> Result<Vec<Ipv4Addr>, String> {
        value(key)
            .ok()
            .map(|s| parse_ipv4_list(s, key))
            .transpose()
            .map(Option::unwrap_or_default)
    };
    let routers = optional_list("router")?;
    let dns_servers = optional_list("domain_name_server")?;
    let server = value("server_identifier")
        .ok()
        .map(|s| parse_single_ipv4(s, "server_identifier"))
        .transpose()?;
    Ok(DhcpLease {
        yiaddr,
        subnet_mask,
        routers,
        dns_servers,
        server,
    })
}

fn parse_single_ipv4(value: &str, field: &str) -> Result<Ipv4Addr, String> {
    let addresses = parse_ipv4_list(value, field)?;
    if addresses.len() != 1 {
        return Err(format!(
            "DHCP {field} must contain exactly one IPv4 address"
        ));
    }
    Ok(addresses[0])
}

fn parse_ipv4_list(value: &str, field: &str) -> Result<Vec<Ipv4Addr>, String> {
    let value = value
        .trim()
        .trim_start_matches('{')
        .trim_end_matches('}')
        .trim();
    let mut addresses = Vec::new();
    for item in value.split(',') {
        let ip = item
            .trim()
            .parse::<Ipv4Addr>()
            .map_err(|_| format!("DHCP {field} contains an invalid IPv4 address"))?;
        if !usable_ipv4(ip) {
            return Err(format!("DHCP {field} contains an unusable IPv4 address"));
        }
        addresses.push(ip);
    }
    if addresses.is_empty() {
        return Err(format!("DHCP {field} is empty"));
    }
    Ok(addresses)
}

fn usable_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast() && !ip.is_broadcast()
}

fn dynamic_configuration(interface: &str) -> Result<Option<String>, String> {
    let service = network_service(interface)?;
    if let Some(name) = &service {
        let info = output("/usr/sbin/networksetup", &["-getinfo", name])?;
        if !info.lines().any(|line| line.trim() == "DHCP Configuration") {
            return Err("USB network service must use DHCP".into());
        }
    }
    let summary = output("/usr/sbin/ipconfig", &["getsummary", interface])?;
    let addresses = output("/sbin/ifconfig", &[interface])?;
    verify_dynamic_usb(&summary, &addresses)?;
    Ok(service)
}

fn output(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "{program}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

#[path = "mac_receiver_guard.rs"]
mod receiver_guard;
use receiver_guard::{service_for_interface, verify_dynamic_usb};

fn network_service(interface: &str) -> Result<Option<String>, String> {
    crate::validate_mac_usb_interface(interface)?;
    let output = Command::new("/usr/sbin/networksetup")
        .arg("-listnetworkserviceorder")
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    service_for_interface(&text, interface)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fresh_dhcp_is_ready_stale_bound_requests_renewal_and_missing_ack_times_out() {
        let now = Instant::now();
        let lease = parse_dhcp_packet("yiaddr = 10.42.0.201\nsubnet_mask (ip): 255.255.255.0\nrouter (ip_mult): {10.42.0.1}\ndomain_name_server (ip_mult): {10.42.0.1}").unwrap();
        let mut receiver = MacReceiver {
            interface: "test-usb".into(),
            original_service: None,
            original_network: ScopedNetwork::default(),
            original_lease: Some(lease.clone()),
            original_xid: Some("1".into()),
            sharing_lease: None,
            staged: true,
            lease_deadline: Some(now + DHCP_DEADLINE),
            next_probe: now,
            renewal: None,
            renewed: false,
        };
        let request_deadline = now + Duration::from_secs(120);
        let stale = receiver.poll_dhcp_with(
            now,
            request_deadline,
            |_| Ok(None),
            |iface| {
                assert_eq!(iface, "test-usb");
                Err("test renewal requested".into())
            },
        );
        assert_eq!(stale.unwrap_err(), "test renewal requested");
        assert!(receiver
            .poll_dhcp_with(
                now,
                request_deadline,
                |_| Ok(Some(lease.clone())),
                |_| Err("authority unavailable".into())
            )
            .is_err());
        assert!(receiver.sharing_lease.is_none());
        receiver.renewed = true; // Simulate the helper acknowledgement.

        assert!(receiver
            .poll_dhcp_with(
                now + DHCP_DEADLINE,
                request_deadline,
                |_| panic!("expired probe"),
                |_| panic!("expired renewal")
            )
            .unwrap_err()
            .contains("fresh sharing lease"));
        assert!(receiver.sharing_lease.is_none());
        assert!(receiver
            .poll_dhcp_with(
                now + Duration::from_secs(1),
                request_deadline,
                |_| Ok(Some(lease.clone())),
                |_| panic!("fresh lease requested renewal")
            )
            .unwrap());
        assert_eq!(receiver.sharing_lease.as_ref(), Some(&lease));
    }

    #[test]
    fn unchanged_bound_lease_requires_a_new_dhcp_transaction() {
        let lease = parse_dhcp_packet("yiaddr = 10.42.0.201\nsubnet_mask (ip): 255.255.255.0\nrouter (ip_mult): {10.42.0.1}\ndomain_name_server (ip_mult): {10.42.0.1}").unwrap();
        assert!(!fresh_lease(Some(&lease), Some("0x1"), &lease, Some("0x1")));
        assert!(!fresh_lease(Some(&lease), None, &lease, None));
        assert!(fresh_lease(Some(&lease), Some("0x1"), &lease, Some("0x2")));
    }

    #[test]
    fn parses_complete_dhcp_lease_and_requires_usb_address_match() {
        let sample = "yiaddr = 169.254.42.8\nsubnet_mask (ip): 255.255.0.0\nrouter (ip_mult): { 169.254.42.1 }\ndomain_name_server (ip_mult): { 1.1.1.1, 8.8.8.8 }\n";
        let lease = parse_dhcp_packet(sample).unwrap();
        assert!(lease.supports_sharing());
        assert_eq!(lease.yiaddr, Ipv4Addr::new(169, 254, 42, 8));
        assert!(lease.matches_interface_ip("169.254.42.8".parse().unwrap()));
        assert!(!lease.matches_interface_ip("169.254.42.9".parse().unwrap()));
    }

    #[test]
    fn rejects_missing_or_invalid_lease_fields() {
        let cases = [
            "subnet_mask = 255.255.0.0\nrouter = { 169.254.42.1 }\ndomain_name_server = { 1.1.1.1 }",
            "yiaddr = 169.254.42.8\nsubnet_mask = 255.255.0.0\nrouter = { 0.0.0.0 }\ndomain_name_server = { 1.1.1.1 }",
            "yiaddr = 169.254.42.8\nsubnet_mask = 255.255.0.0\nrouter = { 169.254.42.1 }\ndomain_name_server = { localhost }",
            "yiaddr = 127.0.0.1\nsubnet_mask = 255.255.0.0\nrouter = { 169.254.42.1 }\ndomain_name_server = { 1.1.1.1 }",
        ];
        for packet in cases {
            assert!(parse_dhcp_packet(packet).is_err(), "accepted {packet}");
        }
    }

    #[test]
    fn original_dhcp_without_router_or_dns_is_restorable_but_cannot_supply_sharing() {
        let base = "yiaddr = 192.0.2.23\nsubnet_mask = 255.255.255.0";
        let bound = "inet 192.0.2.23 netmask 0xffffff00";
        for option in [
            "",
            "\nrouter = {192.0.2.1}",
            "\ndomain_name_server = {192.0.2.53}",
        ] {
            let lease = parse_dhcp_packet(&format!("{base}{option}")).unwrap();
            assert!(!lease.supports_sharing());
            assert!(restored(Some(&lease), None, Some(&lease), bound));
            assert!(!restored(None, None, Some(&lease), bound));
            assert!(!restored(Some(&lease), None, None, "inet 169.254.5.2"));
        }
    }

    #[test]
    fn service_mapping_selects_only_matching_hardware_device() {
        let order = "(1) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n(2) USB Ethernet\n(Hardware Port: USB Ethernet, Device: en3)\n";
        assert_eq!(
            service_for_interface(order, "en3").unwrap().as_deref(),
            Some("USB Ethernet")
        );
        assert!(service_for_interface(order, "en4").unwrap().is_none());
    }

    #[test]
    fn unnamed_dynamic_usb_accepts_dhcp_and_rejects_static_aliases() {
        let summary = "  IPv4 : <array> {\n      ConfigMethod : DHCP\n      Addresses : <array> {\n        0 : 10.42.0.200\n      }\n      ConfigMethod : LinkLocal\n  }\n";
        assert!(verify_dynamic_usb(summary, "inet 10.42.0.200 netmask 0xffffff00").is_ok());
        assert!(verify_dynamic_usb(summary, "inet 10.42.0.222 netmask 0xffffff00").is_err());
        assert!(verify_dynamic_usb(&summary.replace("DHCP", "Manual"), "").is_err());
    }

    #[test]
    fn scoped_network_compares_only_usb_resolvers_and_ipv4_default_gateways() {
        let dns="DNS configuration\nresolver #1\n nameserver[0] : 1.1.1.1\nDNS configuration (for scoped queries)\nresolver #1\n nameserver[0] : 192.0.2.1\n if_index : 3 (en0)\nresolver #2\n search domain[0] : usb.test\n nameserver[0] : fe80::1%en4\n if_index : 5 (en4)\n reach : reachable\n";
        let routes="Internet:\nDestination Gateway Flags Netif Expire\ndefault 192.0.2.1 UGScg en0\ndefault 10.42.0.1 UGScIg en4\n";
        let baseline = ScopedNetwork::parse("en4", dns, routes).unwrap();
        assert_eq!(baseline.gateways, ["10.42.0.1"]);
        assert_eq!(
            baseline.resolvers,
            [vec![
                "search domain[0]=usb.test",
                "nameserver[0]=fe80::1%en4"
            ]]
        );
        assert_eq!(
            baseline,
            ScopedNetwork::parse("en4", &dns.replace("192.0.2.1", "8.8.8.8"), routes).unwrap()
        );
        assert_ne!(
            baseline,
            ScopedNetwork::parse("en4", &dns.replace("fe80::1", "fe80::2"), routes).unwrap()
        );
        assert_ne!(
            baseline,
            ScopedNetwork::parse("en4", dns, &routes.replace("10.42.0.1", "10.42.0.2")).unwrap()
        );
        assert_eq!(
            ScopedNetwork::parse(
                "en4",
                "No DNS configuration available",
                &routes.replace("en4", "en7")
            )
            .unwrap(),
            ScopedNetwork::default()
        );
        assert!(ScopedNetwork::parse("en4", dns, "incomplete").is_err());
    }

    #[test]
    fn link_local_rollback_requires_original_scoped_dns_and_routes() {
        let linklocal = "inet 169.254.235.101 netmask 0xffff0000";
        let empty = ScopedNetwork::default();
        let resolver = vec![vec!["nameserver[0]=10.42.0.1".into()]];
        let gateway = vec!["10.42.0.1".into()];
        let matches = |original: &ScopedNetwork, live: &ScopedNetwork| {
            rollback_matches(original, live, None, None, None, linklocal)
        };
        assert!(!matches(
            &empty,
            &ScopedNetwork {
                resolvers: resolver.clone(),
                gateways: vec![]
            }
        ));
        assert!(!matches(
            &empty,
            &ScopedNetwork {
                resolvers: vec![],
                gateways: gateway.clone()
            }
        ));
        let existing = ScopedNetwork {
            resolvers: resolver,
            gateways: gateway,
        };
        assert!(!matches(&existing, &empty));
        assert!(matches(&existing, &existing));
        assert!(matches(&empty, &empty));
    }

    #[test]
    fn cached_packet_is_not_a_lease_on_an_ipv4ll_interface() {
        let packet = "yiaddr = 10.42.0.201\nsubnet_mask (ip): 255.255.255.0\nrouter (ip_mult): {10.42.0.1}\ndomain_name_server (ip_mult): {10.42.0.1}";
        let linklocal = "inet 169.254.235.101 netmask 0xffff0000";
        assert_eq!(active_snapshot(Some(packet), linklocal).unwrap(), None);
        let lease = active_snapshot(Some(packet), "inet 10.42.0.201")
            .unwrap()
            .unwrap()
            .0;
        assert!(active_snapshot(Some(packet), "inet 10.42.0.202").is_err());
        assert!(active_snapshot(None, "inet 10.42.0.201").is_err());
        assert!(restored(None, Some(&lease), None, linklocal));
        assert!(!restored(Some(&lease), Some(&lease), None, linklocal));
    }

    #[test]
    fn rollback_rejects_reacquired_sharing_lease_and_transient_empty_address() {
        let stale = parse_dhcp_packet("yiaddr = 10.42.0.201\nsubnet_mask (ip): 255.255.255.0\nrouter (ip_mult): {10.42.0.1}\ndomain_name_server (ip_mult): {10.42.0.1}\nserver_identifier (ip): 10.42.0.1").unwrap();
        let bound = "inet 10.42.0.201 netmask 0xffffff00";
        assert!(!restored(None, Some(&stale), Some(&stale), bound));
        assert!(!restored(None, Some(&stale), None, bound));
        assert!(!restored(None, Some(&stale), None, "status: active"));
        assert!(restored(
            None,
            Some(&stale),
            None,
            "inet 169.254.5.2 netmask 0xffff0000"
        ));
        assert!(restored(None, Some(&stale), None, "status: inactive"));
        // An unchanged pre-session lease is valid, even if this server also supplied sharing.
        assert!(restored(Some(&stale), Some(&stale), Some(&stale), bound));
        let mut different = stale.clone();
        different.dns_servers = vec![Ipv4Addr::new(192, 0, 2, 1)];
        assert!(!restored(
            Some(&different),
            Some(&stale),
            Some(&stale),
            bound
        ));
        assert!(!restored(
            Some(&stale),
            Some(&stale),
            Some(&stale),
            &format!("{bound}\ninet 192.0.2.100 netmask 0xffffff00")
        ));
    }

    #[test]
    fn lease_address_must_be_usable() {
        for address in [
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::new(224, 1, 2, 3),
        ] {
            assert!(address.is_unspecified() || address.is_loopback() || address.is_multicast());
        }
    }
}
