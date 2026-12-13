//! NetworkManager adapter for an explicitly selected Linux USB CDC-NCM link.

use std::{fmt, fs, io, path::PathBuf, process::Command};

mod tap_baseline;
pub use tap_baseline::TapBaseline;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkMode {
    Direct,
    Share,
    Receive,
}

impl NetworkMode {
    fn settings(self) -> [&'static str; 10] {
        let (method, never_default, may_fail, metric, dns_priority) = match self {
            Self::Direct => ("link-local", "yes", "no", "-1", "0"),
            Self::Share => ("shared", "yes", "no", "-1", "0"),
            Self::Receive => ("auto", "no", "no", "20000", "20000"),
        };
        [
            "ipv4.method",
            method,
            "ipv4.never-default",
            never_default,
            "ipv4.may-fail",
            may_fail,
            "ipv4.route-metric",
            metric,
            "ipv4.dns-priority",
            dns_priority,
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInterface {
    pub name: String,
    pub userspace_tap: bool,
    pub tap_index: Option<u32>,
    pub nm_managed: Option<bool>,
    pub operstate: String,
    /// IPv4 and IPv6 addresses with CIDR prefixes, as reported by the kernel.
    pub addresses: Vec<String>,
}

#[derive(Debug)]
pub enum NetworkError {
    Unsupported,
    InvalidInterface(String),
    Unavailable(String),
    Conflict(String),
    Io(io::Error),
    Nmcli {
        code: Option<i32>,
        message: String,
    },
    ApplyAndRollback {
        apply: Box<Self>,
        rollback: Box<Self>,
    },
}

impl fmt::Display for NetworkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported => write!(f, "NetworkManager backend requires Linux"),
            Self::InvalidInterface(name) => write!(f, "not a USB CDC-NCM interface: {name}"),
            Self::Unavailable(name) => write!(
                f,
                "NetworkManager does not have {name} connected or available"
            ),
            Self::Conflict(name) => write!(
                f,
                "the active connection or USB interface changed outside this session: {name}"
            ),
            Self::Io(error) => error.fmt(f),
            Self::Nmcli { code, message } => write!(f, "nmcli failed ({code:?}): {message}"),
            Self::ApplyAndRollback { apply, rollback } => write!(
                f,
                "applying network mode failed: {apply}; rollback failed: {rollback}"
            ),
        }
    }
}

impl std::error::Error for NetworkError {}

impl From<io::Error> for NetworkError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

type Runner = fn(&[&str]) -> Result<String, NetworkError>;

/// Adapter for NetworkManager using `nmcli` and the caller's existing permissions.
#[derive(Clone, Copy)]
pub struct LinuxNetworkManager {
    run: Runner,
    resolve_device: fn(&str) -> Result<Device, NetworkError>,
}

impl Default for LinuxNetworkManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxNetworkManager {
    pub fn new() -> Self {
        Self {
            run: nmcli,
            resolve_device: ncm_device,
        }
    }

    /// List USB CDC-NCM interfaces without making network changes.
    pub fn interfaces(&self) -> Result<Vec<NetworkInterface>, NetworkError> {
        linux_only()?;
        let mut interfaces = Vec::new();
        for entry in fs::read_dir("/sys/class/net")? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(device) = ncm_device(&name) else {
                continue;
            };
            let operstate = fs::read_to_string(entry.path().join("operstate"))?;
            // The external daemon owns the TAP. NM may report no addresses when
            // unmanaged; pairing requires only the kernel address, not NM ownership.
            let addresses = kernel_addresses(&name)?;
            let nm_managed = (self.run)(&["-g", "GENERAL.STATE", "device", "show", &name])
                .ok()
                .and_then(|state| state.split_whitespace().next()?.parse::<u32>().ok())
                .map(|code| code > 10);
            interfaces.push(NetworkInterface {
                name,
                userspace_tap: matches!(device, Device::Tap(_)),
                tap_index: match device {
                    Device::Tap(index) => Some(index),
                    _ => None,
                },
                nm_managed,
                operstate: operstate.trim().to_owned(),
                addresses,
            });
        }
        interfaces.sort_by(|a, b| (a.userspace_tap, &a.name).cmp(&(b.userspace_tap, &b.name)));
        Ok(interfaces)
    }

    /// Capture the current active profile without changing it.
    pub fn begin(&self, interface: &str) -> Result<NetworkSession, NetworkError> {
        linux_only()?;
        let device = (self.resolve_device)(interface)?;
        let state = (self.run)(&["-g", "GENERAL.STATE", "device", "show", interface])?;
        if state.split_whitespace().next() == Some("10") {
            return Err(NetworkError::Unavailable(format!(
                "{interface}: unmanaged；请先由管理员显式允许 NetworkManager 管理此接口"
            )));
        }
        let original = self.active(interface)?;
        match (state.split_whitespace().next(), original.as_ref()) {
            (Some("30"), None) | (Some("100"), Some(_)) => {}
            _ => return Err(NetworkError::Unavailable(interface.to_owned())),
        }
        let addresses = if matches!(device, Device::Tap(_)) {
            kernel_addresses(interface)?.join("\n")
        } else {
            (self.run)(&link_local_args(interface))?
        };
        let link_local = link_local_address(addresses).ok_or_else(|| {
            NetworkError::Unavailable(format!("{interface} has no unique link-local IPv6 address"))
        })?;
        let uuid = fs::read_to_string("/proc/sys/kernel/random/uuid")?;
        // Profiles placed above an externally managed IPv6 baseline must retain
        // its policy when sharing starts. Unrelated TAP profiles keep their
        // explicit IPv6 settings just like native interfaces.
        let external_ipv6 = if let (Device::Tap(_), Some(uuid)) = (&device, &original) {
            (self.run)(&["-g", "ipv6.method", "connection", "show", "uuid", uuid])?.trim()
                == "ignore"
        } else {
            false
        };
        let tap_eui64 = matches!(device, Device::Tap(_))
            && fs::read_to_string(
                PathBuf::from("/sys/class/net")
                    .join(interface)
                    .join("address"),
            )
            .is_ok_and(|mac| eui64_matches(&mac, &link_local));
        Ok(NetworkSession {
            tap_eui64,
            external_ipv6,
            manager: *self,
            interface: interface.to_owned(),
            device,
            original,
            link_local,
            name: format!("linekin-{}", uuid.trim()),
            uuid: String::new(),
            owns_profile: false,
            mode: None,
        })
    }

    fn active(&self, interface: &str) -> Result<Option<String>, NetworkError> {
        let connections = (self.run)(&[
            "-t",
            "-e",
            "no",
            "-f",
            "UUID,DEVICE",
            "connection",
            "show",
            "--active",
        ])?;
        let mut matching = connections.lines().filter_map(|line| {
            let (uuid, device) = line.split_once(':')?;
            (device == interface).then(|| uuid.to_owned())
        });
        let first = matching.next();
        if matching.next().is_some() {
            return Err(NetworkError::Conflict(interface.to_owned()));
        }
        Ok(first)
    }
}

/// Owns one non-autoconnecting profile on the chosen interface. Call `rollback`
/// explicitly before discarding this handle. Dropping the handle performs no I/O.
#[must_use = "keep the session handle so you can roll back its changes"]
pub struct NetworkSession {
    manager: LinuxNetworkManager,
    interface: String,
    device: Device,
    tap_eui64: bool,
    external_ipv6: bool,
    original: Option<String>,
    link_local: String,
    name: String,
    uuid: String,
    owns_profile: bool,
    mode: Option<NetworkMode>,
}

impl NetworkSession {
    pub fn interface(&self) -> &str {
        &self.interface
    }

    pub fn mode(&self) -> Option<NetworkMode> {
        self.mode
    }

    fn ipv6_settings(&self) -> Vec<&str> {
        if self.external_ipv6 {
            return vec!["ipv6.method", "ignore"];
        }
        vec![
            "ipv6.method",
            "manual",
            "ipv6.addresses",
            &self.link_local,
            "ipv6.never-default",
            "yes",
        ]
    }

    /// Apply a mode. An unsuccessful activation attempts to restore the baseline.
    pub fn apply(&mut self, mode: NetworkMode) -> Result<(), NetworkError> {
        self.check_device()?;
        let active = self.manager.active(&self.interface)?;
        let expected = if self.owns_profile {
            Some(&self.uuid)
        } else {
            self.original.as_ref()
        };
        if active.as_ref() != expected {
            return Err(NetworkError::Conflict(self.interface.clone()));
        }
        if self.mode == Some(mode) {
            return Ok(());
        }
        match self.configure(mode) {
            Ok(()) => {
                self.mode = Some(mode);
                Ok(())
            }
            Err(apply) => match self.rollback() {
                Ok(()) => Err(apply),
                Err(rollback) => Err(NetworkError::ApplyAndRollback {
                    apply: Box::new(apply),
                    rollback: Box::new(rollback),
                }),
            },
        }
    }

    fn configure(&mut self, mode: NetworkMode) -> Result<(), NetworkError> {
        let run = self.manager.run;
        if self.owns_profile {
            let mut args = vec!["connection", "modify", "--temporary", "uuid", &self.uuid];
            args.extend_from_slice(&mode.settings());
            args.extend_from_slice(&self.ipv6_settings());
            run(&args)?;
        } else {
            // A client error can occur after NetworkManager creates the profile.
            self.owns_profile = true;
            let mut args = vec![
                "connection",
                "add",
                "save",
                "no",
                "type",
                if matches!(self.device, Device::Tap(_)) {
                    "tun"
                } else {
                    "ethernet"
                },
                "ifname",
                &self.interface,
                "con-name",
                &self.name,
                "connection.autoconnect",
                "no",
            ];
            if matches!(self.device, Device::Tap(_)) {
                args.extend_from_slice(&["tun.mode", "tap", "tun.pi", "no"]);
                if self.tap_eui64 && !self.external_ipv6 {
                    args.extend_from_slice(&["ipv6.addr-gen-mode", "eui64"]);
                }
            }
            args.extend_from_slice(&mode.settings());
            args.extend_from_slice(&self.ipv6_settings());
            run(&args)?;
            self.resolve_profile_uuid()?;
            if self.uuid.is_empty() {
                return Err(NetworkError::Unavailable(self.name.clone()));
            }
        }
        self.check_device()?;
        run(&[
            "connection",
            "up",
            "uuid",
            &self.uuid,
            "ifname",
            &self.interface,
        ])?;
        Ok(())
    }

    fn resolve_profile_uuid(&mut self) -> Result<(), NetworkError> {
        let output =
            (self.manager.run)(&["-t", "-e", "no", "-f", "UUID,NAME", "connection", "show"])?;
        if let Some((uuid, _)) = output
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find(|(_, name)| *name == self.name)
        {
            self.uuid = uuid.to_owned();
        }
        Ok(())
    }

    /// Restore the previous active profile, then remove this session's profile.
    /// On cleanup failure, retain this handle and retry rollback.
    pub fn rollback(&mut self) -> Result<(), NetworkError> {
        if !self.owns_profile {
            return Ok(());
        }
        self.mode = None;
        if self.uuid.is_empty() {
            self.resolve_profile_uuid()?;
            if self.uuid.is_empty() {
                self.owns_profile = false;
                return Ok(());
            }
        }
        let run = self.manager.run;
        let same_device = self.check_device().is_ok();
        let active = self.manager.active(&self.interface)?;
        if same_device && (active.is_none() || active.as_ref() == Some(&self.uuid)) {
            if let Some(original) = &self.original {
                run(&[
                    "connection",
                    "up",
                    "uuid",
                    original,
                    "ifname",
                    &self.interface,
                ])?;
            }
        }
        let profiles = run(&["-g", "UUID", "connection", "show"])?;
        if profiles.lines().any(|uuid| uuid == self.uuid) {
            run(&["connection", "delete", "uuid", &self.uuid])?;
        }
        self.owns_profile = false;
        let conflict = !same_device
            || (active.is_some() && active != self.original && active.as_ref() != Some(&self.uuid));
        self.uuid.clear();
        if conflict {
            return Err(NetworkError::Conflict(self.interface.clone()));
        }
        Ok(())
    }

    fn check_device(&self) -> Result<(), NetworkError> {
        if (self.manager.resolve_device)(&self.interface).as_ref().ok() != Some(&self.device) {
            return Err(NetworkError::Conflict(self.interface.clone()));
        }
        Ok(())
    }
}

fn link_local_args(interface: &str) -> [&str; 7] {
    ["-e", "no", "-g", "IP6.ADDRESS", "device", "show", interface]
}

fn link_local_address(output: String) -> Option<String> {
    let mut addresses = output.lines().filter_map(|line| {
        let address = line.trim();
        let (ip, prefix) = address.rsplit_once('/')?;
        let parsed = ip.parse::<std::net::Ipv6Addr>().ok()?;
        let prefix = prefix.parse::<u8>().ok()?;
        let octets = parsed.octets();
        (prefix == 64 && octets[0] == 0xfe && octets[1] & 0xc0 == 0x80).then(|| address.to_owned())
    });
    let address = addresses.next()?;
    addresses.next().is_none().then_some(address)
}

fn linux_only() -> Result<(), NetworkError> {
    if cfg!(target_os = "linux") {
        Ok(())
    } else {
        Err(NetworkError::Unsupported)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Device {
    Native(PathBuf),
    Gadget(String, u32),
    // The daemon can recreate a TAP with the same name; never restore across generations.
    Tap(u32),
}

fn ncm_device(name: &str) -> Result<Device, NetworkError> {
    resolve_at(
        std::path::Path::new("/sys/class/net"),
        name,
        std::path::Path::new("/run/linekin-gadget/link"),
    )
}

fn resolve_at(
    net: &std::path::Path,
    name: &str,
    link: &std::path::Path,
) -> Result<Device, NetworkError> {
    let invalid = || NetworkError::InvalidInterface(name.to_owned());
    if name.is_empty()
        || name.len() > 15
        || name.starts_with('-')
        || name == "."
        || name == ".."
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
    {
        return Err(invalid());
    }
    let interface = net.join(name);
    let device = interface.join("device");
    if device
        .join("driver")
        .canonicalize()
        .ok()
        .as_deref()
        .and_then(std::path::Path::file_name)
        .and_then(|n| n.to_str())
        == Some("cdc_ncm")
    {
        return device
            .canonicalize()
            .map(Device::Native)
            .map_err(|_| invalid());
    }
    if let Ok(record) = fs::read_to_string(link) {
        let mut fields = record.lines();
        if fields.next() == Some(name) {
            let index: u32 = fields
                .next()
                .and_then(|v| v.parse().ok())
                .ok_or_else(invalid)?;
            let udc = fields.next().ok_or_else(invalid)?;
            let mac = fields.next().ok_or_else(invalid)?;
            if index > 0
                && !udc.is_empty()
                && fields.next().is_none()
                && fs::read_to_string(interface.join("ifindex"))?.trim() == index.to_string()
                && fs::read_to_string(interface.join("address"))?.trim() == mac
            {
                return Ok(Device::Gadget(udc.to_owned(), index));
            }
        }
    }
    if !matches!(name, "lk-ncm0" | "lk-ncm2") {
        return Err(invalid());
    }
    let read = |key| fs::read_to_string(interface.join(key)).map_err(|_| invalid());
    let flags = read("tun_flags")?;
    let flags =
        u32::from_str_radix(flags.trim().trim_start_matches("0x"), 16).map_err(|_| invalid())?;
    if flags & 3 != 2 || read("ifalias")?.trim_end_matches('\n') != "linekin:cdc-ncm:05ac:1905" {
        return Err(invalid());
    }
    let index = read("ifindex")?
        .trim()
        .parse::<u32>()
        .map_err(|_| invalid())?;
    if index == 0 {
        Err(invalid())
    } else {
        Ok(Device::Tap(index))
    }
}

// Avoid an additional stable-privacy link-local address on activation when
// the existing session is already bound to this daemon MAC's EUI-64 address.
fn eui64_matches(mac: &str, address: &str) -> bool {
    let Some((ip, "64")) = address.split_once('/') else {
        return false;
    };
    let Ok(ip) = ip.parse::<std::net::Ipv6Addr>() else {
        return false;
    };
    let mut bytes = [0u8; 6];
    let mut fields = mac.trim().split(':');
    for byte in &mut bytes {
        let Some(field) = fields.next() else {
            return false;
        };
        let Ok(value) = u8::from_str_radix(field, 16) else {
            return false;
        };
        *byte = value;
    }
    fields.next().is_none()
        && ip.octets()
            == [
                0xfe,
                0x80,
                0,
                0,
                0,
                0,
                0,
                0,
                bytes[0] ^ 2,
                bytes[1],
                bytes[2],
                0xff,
                0xfe,
                bytes[3],
                bytes[4],
                bytes[5],
            ]
}

fn parse_ip_addresses(output: &str) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            words.next()?; // ifindex
            words.next()?; // interface
            if !matches!(words.next()?, "inet" | "inet6") {
                return None;
            }
            let addr = words.next()?;
            if words.any(|w| matches!(w, "tentative" | "dadfailed")) {
                return None;
            }
            Some(addr.to_owned())
        })
        .collect()
}

fn kernel_addresses(interface: &str) -> Result<Vec<String>, NetworkError> {
    let output = Command::new("ip")
        .args(["-o", "address", "show", "dev", interface])
        .output()?;
    if !output.status.success() {
        return Err(NetworkError::Unavailable(interface.to_owned()));
    }
    Ok(parse_ip_addresses(&String::from_utf8_lossy(&output.stdout)))
}

fn nmcli(args: &[&str]) -> Result<String, NetworkError> {
    let output = Command::new("nmcli")
        .env("LC_ALL", "C")
        .args(["--wait", "25"])
        .args(args)
        .output()?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(NetworkError::Nmcli {
            code: output.status.code(),
            message: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, collections::VecDeque};

    const IFACE: &str = "enx123";
    const OLD: &str = "8b107d55-ae98-4a17-b036-5ff3cc65c851";
    const OWN: &str = "57d79670-31bf-4946-8086-fe89c150dcdf";
    const ACTIVE: &[&str] = &[
        "-t",
        "-e",
        "no",
        "-f",
        "UUID,DEVICE",
        "connection",
        "show",
        "--active",
    ];
    const PROFILES: &[&str] = &["-g", "UUID", "connection", "show"];

    type Response = (Vec<String>, Result<String, NetworkError>);
    thread_local! {
        static RESPONSES: RefCell<VecDeque<Response>> = const { RefCell::new(VecDeque::new()) };
    }

    fn mock(args: &[&str]) -> Result<String, NetworkError> {
        RESPONSES.with_borrow_mut(|responses| {
            let (expected, result) = responses.pop_front().expect("unexpected command");
            assert_eq!(expected, args);
            result
        })
    }

    fn expect(args: &[&str], output: &str) {
        RESPONSES.with_borrow_mut(|responses| {
            responses.push_back((
                args.iter().map(|arg| (*arg).into()).collect(),
                Ok(output.into()),
            ));
        });
    }

    fn session() -> NetworkSession {
        fn device(_: &str) -> Result<Device, NetworkError> {
            Ok(Device::Native(PathBuf::from("/devices/test-ncm")))
        }
        NetworkSession {
            manager: LinuxNetworkManager {
                run: mock,
                resolve_device: device,
            },
            interface: IFACE.into(),
            device: device(IFACE).unwrap(),
            tap_eui64: false,
            external_ipv6: false,
            original: Some(OLD.into()),
            link_local: "fe80::1234:5678:9abc:def0/64".into(),
            name: format!("linekin-{OWN}"),
            uuid: String::new(),
            owns_profile: false,
            mode: None,
        }
    }

    fn expect_add(mode: NetworkMode) {
        expect_add_for(mode, false);
    }

    fn expect_add_for(mode: NetworkMode, tap: bool) {
        let name = format!("linekin-{OWN}");
        let mut args = vec![
            "connection",
            "add",
            "save",
            "no",
            "type",
            if tap { "tun" } else { "ethernet" },
            "ifname",
            IFACE,
            "con-name",
            &name,
            "connection.autoconnect",
            "no",
        ];
        if tap {
            args.extend_from_slice(&["tun.mode", "tap", "tun.pi", "no"]);
        }
        args.extend_from_slice(&mode.settings());
        args.extend_from_slice(&[
            "ipv6.method",
            "manual",
            "ipv6.addresses",
            "fe80::1234:5678:9abc:def0/64",
            "ipv6.never-default",
            "yes",
        ]);
        expect(&args, "");
        expect(
            &["-t", "-e", "no", "-f", "UUID,NAME", "connection", "show"],
            &format!("{OWN}:{name}\n"),
        );
    }

    fn expect_rollback() {
        expect(ACTIVE, &format!("{OWN}:{IFACE}\nother:wlan0\n"));
        expect(&["connection", "up", "uuid", OLD, "ifname", IFACE], "");
        expect(PROFILES, &format!("{OLD}\n{OWN}\n"));
        expect(&["connection", "delete", "uuid", OWN], "");
    }

    fn assert_complete() {
        RESPONSES.with_borrow(|responses| assert!(responses.is_empty()));
    }

    #[test]
    fn baseline_and_sharing_leave_external_ipv6_in_kernel() {
        let mut session = session();
        session.device = Device::Tap(17);
        session.external_ipv6 = true;
        assert_eq!(session.ipv6_settings(), ["ipv6.method", "ignore"]);
        for mode in [
            NetworkMode::Direct,
            NetworkMode::Share,
            NetworkMode::Receive,
        ] {
            session.mode = Some(mode);
            assert_eq!(session.ipv6_settings(), ["ipv6.method", "ignore"]);
        }
    }

    #[test]
    fn only_preserves_eui64_generation_for_matching_source() {
        assert!(eui64_matches(
            "a6:67:3e:25:45:b2\n",
            "fe80::a467:3eff:fe25:45b2/64"
        ));
        assert!(!eui64_matches("a6:67:3e:25:45:b2", "fe80::42/64"));
    }

    #[test]
    fn kernel_addresses_include_unmanaged_taps_but_not_tentative_addresses() {
        let text = "9: lk-ncm0    inet 192.0.2.1/24 scope global lk-ncm0\n9: lk-ncm0    inet6 fe80::42/64 scope link\n9: lk-ncm0    inet6 fe80::43/64 scope link tentative";
        assert_eq!(parse_ip_addresses(text), ["192.0.2.1/24", "fe80::42/64"]);
    }

    #[test]
    fn gadget_must_match_the_live_interface_generation() {
        let root = std::env::temp_dir().join(format!("linekin-gadget-test-{}", std::process::id()));
        let dir = root.join("usb0");
        fs::create_dir_all(&dir).unwrap();
        let link = root.join("link");
        let resolve = || resolve_at(&root, "usb0", &link);
        fs::write(dir.join("ifindex"), "42\n").unwrap();
        fs::write(dir.join("address"), "02:01:02:03:04:05\n").unwrap();
        fs::write(&link, "usb0\n42\nudc0\n02:01:02:03:04:05\n").unwrap();
        assert_eq!(resolve().unwrap(), Device::Gadget("udc0".into(), 42));
        fs::write(dir.join("ifindex"), "43").unwrap();
        assert!(resolve().is_err());
        fs::write(dir.join("ifindex"), "42").unwrap();
        fs::write(dir.join("address"), "02:01:02:03:04:06").unwrap();
        assert!(resolve().is_err());
        fs::remove_dir_all(root).unwrap();
    }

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
            assert!(resolve_at(&root, name, &root.join("link")).is_err());
            write("ifalias", "linekin:cdc-ncm:05ac:1905\n");
            if matches!(name, "lk-ncm0" | "lk-ncm2") {
                assert_eq!(
                    resolve_at(&root, name, &root.join("link")).unwrap(),
                    Device::Tap(42)
                );
                write("ifindex", "43\n");
                assert_eq!(
                    resolve_at(&root, name, &root.join("link")).unwrap(),
                    Device::Tap(43)
                );
                write("tun_flags", "0x1001\n");
            }
            assert!(resolve_at(&root, name, &root.join("link")).is_err());
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nmcli_link_local_query_disables_escape_processing() {
        assert_eq!(
            link_local_args(IFACE),
            ["-e", "no", "-g", "IP6.ADDRESS", "device", "show", IFACE]
        );
        assert_eq!(
            link_local_address("fe80\\:\\:1234\\:5678\\:9abc\\:def0/64\n".into()),
            None
        );
        assert_eq!(
            link_local_address("fe80::1234:5678:9abc:def0/64\n".into()),
            Some("fe80::1234:5678:9abc:def0/64".into())
        );
    }

    #[test]
    fn captures_only_one_link_local_ipv6_with_64_bit_prefix() {
        assert_eq!(
            link_local_address("fe80::1234:5678:9abc:def0/64\n2001:db8::1/64\n".into()),
            Some("fe80::1234:5678:9abc:def0/64".into())
        );
        assert_eq!(link_local_address("2001:db8::1/64\n".into()), None);
        assert_eq!(link_local_address("fe80::1/128\n".into()), None);
        assert_eq!(link_local_address("fe80::1/64\nfe80::2/64\n".into()), None);
    }

    #[test]
    fn mode_transitions_restore_original_uuid_and_remove_only_owned_profile() {
        let mut session = session();
        expect(ACTIVE, &format!("other:wlan0\n{OLD}:{IFACE}\n"));
        expect_add(NetworkMode::Direct);
        let activate = ["connection", "up", "uuid", OWN, "ifname", IFACE];
        expect(&activate, "");
        session.apply(NetworkMode::Direct).unwrap();
        for mode in [
            NetworkMode::Share,
            NetworkMode::Receive,
            NetworkMode::Direct,
        ] {
            expect(ACTIVE, &format!("{OWN}:{IFACE}\n"));
            let mut args = vec!["connection", "modify", "--temporary", "uuid", OWN];
            args.extend_from_slice(&mode.settings());
            args.extend_from_slice(&[
                "ipv6.method",
                "manual",
                "ipv6.addresses",
                "fe80::1234:5678:9abc:def0/64",
                "ipv6.never-default",
                "yes",
            ]);
            expect(&args, "");
            expect(&activate, "");
            session.apply(mode).unwrap();
            assert_eq!(session.mode(), Some(mode));
        }
        expect_rollback();
        session.rollback().unwrap();
        session.rollback().unwrap();
        assert_eq!(session.mode(), None);
        assert_complete();
    }

    #[test]
    fn tap_sharing_uses_tap_profile_and_restores_only_same_generation() {
        let mut session = session();
        session.device = Device::Tap(42);
        session.manager.resolve_device = |_| Ok(Device::Tap(42));
        expect(ACTIVE, &format!("{OLD}:{IFACE}\n"));
        expect_add_for(NetworkMode::Share, true);
        expect(&["connection", "up", "uuid", OWN, "ifname", IFACE], "");
        session.apply(NetworkMode::Share).unwrap();
        session.manager.resolve_device = |_| Ok(Device::Tap(43));
        expect(ACTIVE, &format!("{OWN}:{IFACE}\n"));
        expect(PROFILES, &format!("{OWN}\n"));
        expect(&["connection", "delete", "uuid", OWN], "");
        assert!(matches!(session.rollback(), Err(NetworkError::Conflict(_))));
        assert_complete();
    }

    #[test]
    fn failed_activation_rolls_back_even_if_owned_connection_became_active() {
        let mut session = session();
        expect(ACTIVE, &format!("{OLD}:{IFACE}\n"));
        expect_add(NetworkMode::Receive);
        RESPONSES.with_borrow_mut(|responses| {
            responses.push_back((
                ["connection", "up", "uuid", OWN, "ifname", IFACE]
                    .map(String::from)
                    .into(),
                Err(NetworkError::Nmcli {
                    code: Some(3),
                    message: "timeout".into(),
                }),
            ));
        });
        expect_rollback();
        assert!(matches!(
            session.apply(NetworkMode::Receive),
            Err(NetworkError::Nmcli { code: Some(3), .. })
        ));
        assert_eq!(session.mode(), None);
        assert_complete();
    }

    #[test]
    fn rollback_leaves_external_replacement_active() {
        let mut session = session();
        session.owns_profile = true;
        session.uuid = OWN.into();
        expect(ACTIVE, &format!("external:{IFACE}\n"));
        expect(PROFILES, &format!("{OLD}\n{OWN}\n"));
        expect(&["connection", "delete", "uuid", OWN], "");
        assert!(matches!(session.rollback(), Err(NetworkError::Conflict(_))));
        assert_complete();
    }
}
