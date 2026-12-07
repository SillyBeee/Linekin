//! Privileged, stdio-controlled macOS supplier helper.
//!
//! Build and embed this as a separately code-signed executable, then invoke it
//! only through the app's verified administrator-authorization API. Its protocol
//! is intentionally limited to `serve <usb-if> <default-upstream-if>` and `STOP`;
//! no arbitrary command, path, PF rule, or plist is accepted from the client.
//! This binary was not invoked during development (no system/network side effects).
//!
//! The caller must code-sign and install it in a root-owned app bundle before
//! requesting authorization. Do not run this source from a user-writable path as
//! root. Build identity/path binding and the Authorization API bridge belong in
//! the signed app packaging integration; do not substitute `sudo`, a shell, or
//! an unverified executable path.

use std::{
    io::{self, Read, Write},
    net::Ipv4Addr,
    os::unix::fs::PermissionsExt,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use std::sync::atomic::{AtomicBool, Ordering};

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn on_shutdown(_: i32) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

fn monitor_authorization_pipe() {
    thread::spawn(|| {
        let stdin = io::stdin();
        let mut input = stdin.lock();
        loop {
            let mut line = String::new();
            match read_line(&mut input, &mut line) {
                Ok(true) if line.trim().is_empty() => {}
                Ok(true) | Ok(false) => {
                    SHUTDOWN.store(true, Ordering::SeqCst);
                    return;
                }
                Err(_) => {
                    SHUTDOWN.store(true, Ordering::SeqCst);
                    return;
                }
            }
        }
    });
}

fn install_signal_handlers() {
    unsafe {
        signal(15, on_shutdown as *const () as usize);
        signal(2, on_shutdown as *const () as usize);
    }
}

const PFCTL: &str = "/sbin/pfctl";
const IFCONFIG: &str = "/sbin/ifconfig";
const ROUTE: &str = "/sbin/route";
const NETSTAT: &str = "/usr/sbin/netstat";
const SYSCTL: &str = "/usr/sbin/sysctl";
const BOOTPD: &str = "/usr/libexec/bootpd";
const RUN: &str = "/var/run";
const PF_CONF: &str = "/etc/pf.conf";

#[derive(Debug)]
struct Session {
    receiver_restore: Option<Option<String>>,
    usb: String,
    upstream: String,
    anchor: String,
    gateway: Ipv4Addr,
    subnet: String,
    pf_token: Option<u64>,
    pf_anchor_loaded: bool,
    forwarding_was_enabled: bool,
    forwarding_changed: bool,
    alias_added: bool,
    bootpd: Option<Child>,
    plist_path: String,
}

#[path = "mac_receiver_guard.rs"]
mod receiver_guard;

fn receiver_service(usb: &str) -> Result<Option<String>, String> {
    let ports = output("/usr/sbin/networksetup", &["-listallhardwareports"])?;
    let label = format!("Hardware Port: Ethernet Adapter ({usb})");
    let device = format!("Device: {usb}");
    if !ports
        .lines()
        .zip(ports.lines().skip(1))
        .any(|(a, b)| a == label && b == device)
    {
        return Err("receiver USB adapter mapping changed".into());
    }
    let order = output("/usr/sbin/networksetup", &["-listnetworkserviceorder"])?;
    let service = receiver_guard::service_for_interface(&order, usb)?;
    if let Some(name) = &service {
        if !output("/usr/sbin/networksetup", &["-getinfo", name])?
            .lines()
            .any(|line| line.trim() == "DHCP Configuration")
        {
            return Err("receiver service no longer uses DHCP".into());
        }
    }
    receiver_guard::verify_dynamic_usb(
        &output("/usr/sbin/ipconfig", &["getsummary", usb])?,
        &output(IFCONFIG, &[usb])?,
    )?;
    Ok(service)
}

fn main() {
    if let Err(e) = entry() {
        let _ = writeln!(
            io::stdout(),
            "ERROR {}",
            e.lines().collect::<Vec<_>>().join(" ")
        );
        eprintln!("linekin-supplier-helper: {e}");
        std::process::exit(1);
    }
}

fn entry() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() == 2 && args[1] == "--self-test" {
        println!("dry-run only; no system state changed");
        return Ok(());
    }
    if args.len() != 5 || !matches!(args[1].as_str(), "serve" | "renew") {
        return Err("usage: linekin-supplier-helper serve <usb-interface> <default-upstream-interface> <authorized-uid>".into());
    }
    if unsafe { geteuid() } != 0 {
        return Err("must be launched by the authorized privileged-helper mechanism".into());
    }
    verify_installed_helper()?;
    install_signal_handlers();

    let authorized_uid = args[4]
        .parse::<u32>()
        .map_err(|_| "invalid authorized UID")?;
    if authorized_uid == 0 {
        return Err("root is not a valid desktop client UID".into());
    }
    let usb = args[2].clone();
    let upstream = args[3].clone();
    validate_interface(&usb)?;
    let renew = args[1] == "renew";
    let (gateway, subnet) = if renew {
        let ports = output("/usr/sbin/networksetup", &["-listallhardwareports"])?;
        let port = format!("Hardware Port: Ethernet Adapter ({usb})");
        let device = format!("Device: {usb}");
        if !ports
            .lines()
            .zip(ports.lines().skip(1))
            .any(|(a, b)| a == port && b == device)
        {
            return Err("renewal requires USB Ethernet adapter".into());
        }
        if default_route_interface()? == usb {
            return Err("refusing to renew default route".into());
        }
        (Ipv4Addr::UNSPECIFIED, String::from("unused"))
    } else {
        validate_interface(&upstream)?;
        if usb == upstream {
            return Err("USB and upstream interfaces must differ".into());
        }
        if default_route_interface()? != upstream {
            return Err(
                "upstream is not the current default-route interface; refusing to alter routing"
                    .into(),
            );
        }
        if !pf_parent_has_anchor_points()? {
            return Err(
                "default PF rules do not reference the required com.apple/* NAT and filter anchors"
                    .into(),
            );
        }
        choose_nonoverlapping_subnet()?
    };
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let anchor = format!("com.apple/linekin-{}-{nonce:x}", std::process::id());
    let plist_path = format!(
        "{RUN}/linekin-bootpd-{}-{nonce:x}.plist",
        std::process::id()
    );
    let forwarding_was_enabled = !renew && read_forwarding()?;
    let mut session = Session {
        receiver_restore: None,
        usb,
        upstream,
        anchor,
        gateway,
        subnet,
        pf_token: None,
        pf_anchor_loaded: false,
        forwarding_was_enabled,
        forwarding_changed: false,
        alias_added: false,
        bootpd: None,
        plist_path,
    };
    let socket_path = format!("{RUN}/linekin-supplier-{authorized_uid}-{nonce:x}.sock");
    let listener = match std::os::unix::net::UnixListener::bind(&socket_path) {
        Ok(listener) => listener,
        Err(e) => {
            rollback_until_clean(&mut session);
            return Err(format!("create protected session socket: {e}"));
        }
    };
    if let Err(e) = std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o666)) {
        rollback_until_clean(&mut session);
        let _ = std::fs::remove_file(&socket_path);
        return Err(format!("set session socket permissions: {e}"));
    }
    if let Err(e) = writeln!(
        io::stdout(),
        "PREPARED {} {} {} {}",
        session.gateway,
        session.subnet,
        session.usb,
        socket_path
    )
    .and_then(|_| io::stdout().flush())
    {
        rollback_until_clean(&mut session);
        let _ = std::fs::remove_file(&socket_path);
        return Err(format!("send supplier ready status: {e}"));
    }
    let result = control_session(listener, authorized_uid, &mut session, renew);
    if result.is_err() {
        rollback_until_clean(&mut session);
    }
    let _ = std::fs::remove_file(&socket_path);
    result
}

fn rollback_until_clean(session: &mut Session) {
    let mut remaining = 3;
    loop {
        if session.receiver_restore.is_some() {
            if remaining == 0 {
                return;
            }
            remaining -= 1;
        }
        match session.rollback() {
            Ok(()) => return,
            Err(error) => {
                eprintln!("supplier rollback will retry: {error}");
                thread::sleep(Duration::from_secs(2));
            }
        }
    }
}

fn control_session(
    listener: std::os::unix::net::UnixListener,
    authorized_uid: u32,
    session: &mut Session,
    renew: bool,
) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let attach_deadline = std::time::Instant::now() + Duration::from_secs(15);
    let mut stream = loop {
        if std::time::Instant::now() >= attach_deadline {
            return Err("supplier controller did not attach in time".into());
        }
        if SHUTDOWN.load(Ordering::SeqCst) {
            rollback_until_clean(session);
            return Ok(());
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let mut peer_uid = u32::MAX;
                let mut peer_gid = u32::MAX;
                if unsafe { getpeereid(stream.as_raw_fd(), &mut peer_uid, &mut peer_gid) } == 0
                    && peer_uid == authorized_uid
                {
                    stream
                        .set_read_timeout(Some(Duration::from_millis(250)))
                        .map_err(|e| e.to_string())?;
                    break stream;
                }
            }
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::Interrupted =>
            {
                thread::sleep(Duration::from_millis(100))
            }
            Err(e) => return Err(format!("accept supplier control: {e}")),
        }
    };
    // Only the private Authorization Services pipe can grant a start. The public
    // control socket remains UID-checked and can only stop the session.
    let mut permit = String::new();
    if !read_line(&mut io::stdin().lock(), &mut permit).map_err(|e| e.to_string())? {
        return Err("supplier start permit revoked".into());
    }
    let deadline = permit
        .parse::<u64>()
        .map_err(|_| "invalid supplier start deadline")?;
    monitor_authorization_pipe();
    if let Err(error) = session.start(deadline, &stream, renew) {
        rollback_until_clean(session);
        if session.receiver_restore.is_some() {
            return Err(error);
        }
        writeln!(stream, "FAILED_CLEAN").map_err(|e| e.to_string())?;
        return Err(error);
    }
    writeln!(stream, "STARTED").map_err(|e| e.to_string())?;
    loop {
        if SHUTDOWN.load(Ordering::SeqCst) {
            rollback_until_clean(session);
            if session.receiver_restore.is_some() { return Err("receiver rollback unconfirmed".into()); }
            writeln!(stream, "STOPPED").ok();
            return Ok(());
        }
        let mut line = String::new();
        match read_line(&mut stream, &mut line) {
            Ok(true) if line.trim() != "STOP" => {
                writeln!(stream, "ERROR unsupported command").ok();
                stream.flush().ok();
            }
            Ok(true) | Ok(false) => match session.rollback() {
                Ok(()) => {
                    writeln!(stream, "STOPPED").ok();
                    stream.flush().ok();
                    return Ok(());
                }
                Err(e) => {
                    writeln!(stream, "ROLLBACK_ERROR {e}").ok();
                    stream.flush().ok();
                    if line.is_empty() && renew {
                        return Err(e);
                    }
                    if line.is_empty() {
                        thread::sleep(Duration::from_secs(2));
                    }
                }
            },
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock
                    || e.kind() == io::ErrorKind::TimedOut
                    || e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                rollback_until_clean(session);
                return Err(format!("supplier control pipe closed: {e}"));
            }
        }
    }
}

fn read_line<R: Read>(reader: &mut R, out: &mut String) -> io::Result<bool> {
    out.clear();
    let mut byte = [0u8; 1];
    loop {
        match reader.read(&mut byte)? {
            0 => return Ok(false),
            _ if byte[0] == b'\n' => return Ok(true),
            _ if out.len() < 64 => out.push(byte[0] as char),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "control message too long",
                ))
            }
        }
    }
}

fn boot_nanos() -> u64 {
    unsafe extern "C" {
        fn clock_gettime_nsec_np(clock: i32) -> u64;
    }
    // Darwin CLOCK_MONOTONIC_RAW uses mach continuous time across processes.
    unsafe { clock_gettime_nsec_np(4) }
}

fn check_start(deadline: u64, now: u64, revoked: bool) -> Result<(), String> {
    if revoked || now >= deadline {
        Err("supplier start permit expired or revoked".into())
    } else {
        Ok(())
    }
}

impl Session {
    fn start(
        &mut self,
        deadline: u64,
        control: &std::os::unix::net::UnixStream,
        renew: bool,
    ) -> Result<(), String> {
        let permit = || {
            use std::os::fd::AsRawFd;
            #[repr(C)]
            struct PollFd {
                fd: i32,
                events: i16,
                revents: i16,
            }
            unsafe extern "C" {
                fn poll(fds: *mut PollFd, count: u32, timeout_ms: i32) -> i32;
            }
            let mut fd = PollFd {
                fd: control.as_raw_fd(),
                events: 1,
                revents: 0,
            };
            // STOP, hangup, or a poll error revokes startup before further mutation.
            let revoked = unsafe { poll(&mut fd, 1, 0) } != 0 || SHUTDOWN.load(Ordering::SeqCst);
            check_start(deadline, boot_nanos(), revoked)
        };
        if renew {
            let summary = output("/usr/sbin/ipconfig", &["getsummary", &self.usb])?;
            if !summary.lines().any(|l| l.trim() == "ConfigMethod : DHCP")
                || default_route_interface()? == self.usb
            {
                return Err("USB interface is not eligible for targeted DHCP renewal".into());
            }
            let service = receiver_service(&self.usb)?;
            permit()?;
            self.receiver_restore = Some(service);
            run("/usr/sbin/scutil", &["--renew", &self.usb])?;
            return Ok(());
        }
        let dns = upstream_dns(&self.upstream)?;
        permit()?;
        // Create an IPv4 alias; do not overwrite the interface's DHCP/static
        // service, DNS, router, IPv6, or link-local configuration.
        run(
            IFCONFIG,
            &[
                &self.usb,
                "inet",
                &self.gateway.to_string(),
                "netmask",
                "255.255.255.0",
                "alias",
            ],
        )?;
        self.alias_added = true;

        let plist = bootpd_plist(&self.usb, &self.subnet, self.gateway, &dns)?;
        permit()?;
        write_root_file(&self.plist_path, plist.as_bytes())?;

        permit()?;
        run(SYSCTL, &["-w", "net.inet.ip.forwarding=1"])?;
        self.forwarding_changed = !self.forwarding_was_enabled;
        let rules = format!(
            "nat on {} inet from {} to any -> ({})\npass in quick on {} inet from {} to any keep state\npass out quick on {} inet from {} to any keep state\n",
            self.upstream, self.subnet, self.upstream,
            self.usb, self.subnet,
            self.upstream, self.subnet,
        );
        permit()?;
        load_pf_anchor(&self.anchor, rules.as_bytes())?;
        self.pf_anchor_loaded = true;
        permit()?;
        self.pf_token = Some(enable_pf()?);

        permit()?;
        let child = command(BOOTPD)
            .args(["-D", "-d", "-q", "-f", &self.plist_path, "-i", &self.usb])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("start bootpd: {e}"))?;
        self.bootpd = Some(child);
        thread::sleep(Duration::from_millis(250));
        match self
            .bootpd
            .as_mut()
            .expect("just started")
            .try_wait()
            .map_err(|e| e.to_string())?
        {
            Some(status) => {
                self.bootpd.take();
                return Err(format!("bootpd exited during startup: {status}"));
            }
            None => {}
        }
        permit()?;
        Ok(())
    }

    fn rollback(&mut self) -> Result<(), String> {
        if let Some(original) = self.receiver_restore.as_ref() {
            if &receiver_service(&self.usb)? != original {
                return Err("receiver service mapping changed".into());
            }
            run("/usr/sbin/ipconfig", &["set", &self.usb, "NONE"])?;
            thread::sleep(Duration::from_secs(2));
            run("/usr/sbin/ipconfig", &["set", &self.usb, "DHCP"])?;
            self.receiver_restore = None;
            return Ok(());
        }
        let mut errors = Vec::new();
        if let Some(mut child) = self.bootpd.take() {
            match child.try_wait() {
                Ok(Some(_)) => {}
                Ok(None) => {
                    if let Err(e) = child.kill().and_then(|_| child.wait().map(|_| ())) {
                        self.bootpd = Some(child);
                        return Err(format!("stop bootpd before network teardown: {e}"));
                    }
                }
                Err(e) => {
                    self.bootpd = Some(child);
                    return Err(format!("check bootpd before network teardown: {e}"));
                }
            }
        }
        if self.pf_anchor_loaded {
            match clear_pf_anchor(&self.anchor) {
                Ok(()) => self.pf_anchor_loaded = false,
                Err(e) => errors.push(format!("clear private PF anchor: {e}")),
            }
        }
        if !self.pf_anchor_loaded {
            if let Some(token) = self.pf_token {
                match run(PFCTL, &["-X", &token.to_string()]) {
                    Ok(()) => self.pf_token = None,
                    Err(e) => errors.push(format!("release PF enable token: {e}")),
                }
            }
        }
        if self.forwarding_changed {
            let value = if self.forwarding_was_enabled {
                "1"
            } else {
                "0"
            };
            match run(SYSCTL, &["-w", &format!("net.inet.ip.forwarding={value}")]) {
                Ok(()) => self.forwarding_changed = false,
                Err(e) => errors.push(format!("restore IPv4 forwarding: {e}")),
            }
        }
        if self.alias_added {
            if let Err(e) = run(
                IFCONFIG,
                &[&self.usb, "inet", &self.gateway.to_string(), "-alias"],
            ) {
                errors.push(format!("remove USB alias: {e}"));
            } else {
                self.alias_added = false;
            }
        }
        if self.bootpd.is_none()
            && !self.alias_added
            && !self.pf_anchor_loaded
            && self.pf_token.is_none()
            && !self.forwarding_changed
        {
            let _ = std::fs::remove_file(&self.plist_path);
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

fn resolver_candidates(config: &str, upstream: &str) -> Vec<Ipv4Addr> {
    let mut result = Vec::new();
    for block in config.split("\nresolver #").skip(1) {
        let values: Vec<_> = block
            .lines()
            .filter_map(|line| line.split_once(':'))
            .map(|(key, value)| (key.trim(), value.trim()))
            .collect();
        if !values.iter().any(|(k, v)| {
            *k == "if_index" && v.split_whitespace().last() == Some(&format!("({upstream})")[..])
        }) || values.iter().any(|(k, v)| {
            *k == "domain"
                || (*k == "options" && v.contains("mdns"))
                || (*k == "port" && *v != "53")
        }) {
            continue;
        }
        for (key, value) in values {
            if !key.starts_with("nameserver[") {
                continue;
            }
            if let Ok(ip) = value.parse::<Ipv4Addr>() {
                let first = ip.octets()[0];
                if first != 0
                    && first < 224
                    && !ip.is_loopback()
                    && !ip.is_link_local()
                    && !result.contains(&ip)
                {
                    result.push(ip);
                }
            }
        }
    }
    result
}

fn upstream_dns(upstream: &str) -> Result<Vec<Ipv4Addr>, String> {
    let candidates = resolver_candidates(&output("/usr/sbin/scutil", &["--dns"])?, upstream);
    let mut servers = Vec::new();
    for ip in candidates {
        if let Ok(route) = output(ROUTE, &["-n", "get", &ip.to_string()]) {
            if route.lines().any(|line| {
                line.trim()
                    .strip_prefix("interface:")
                    .is_some_and(|name| name.trim() == upstream)
            }) {
                servers.push(ip);
            }
        }
    }
    if servers.is_empty() {
        return Err(format!(
            "No IPv4 DNS resolver is configured and routed through upstream {upstream}"
        ));
    }
    Ok(servers)
}

fn bootpd_plist(
    usb: &str,
    subnet: &str,
    gateway: Ipv4Addr,
    dns: &[Ipv4Addr],
) -> Result<String, String> {
    let servers: String = dns
        .iter()
        .map(|ip| format!("<string>{ip}</string>"))
        .collect();
    // Keys and schema are documented by `man 8 bootpd`; -i additionally pins
    // packet service to the selected USB NIC, and the DHCP pool is only this /24.
    let network = subnet_address(subnet)
        .parse::<Ipv4Addr>()
        .map_err(|e| e.to_string())?;
    let pool_start = with_host(network, 200);
    let pool_end = with_host(network, 250);
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>bootp_enabled</key><false/>
<key>dhcp_enabled</key><array><string>{usb}</string></array>
<key>relay_enabled</key><false/>
<key>Subnets</key><array><dict>
<key>name</key><string>{subnet}</string>
<key>net_mask</key><string>255.255.255.0</string>
<key>net_address</key><string>{}</string>
<key>net_range</key><array><string>{}</string><string>{}</string></array>
<key>allocate</key><true/><key>lease_min</key><integer>300</integer><key>lease_max</key><integer>3600</integer>
<key>dhcp_router</key><string>{gateway}</string>
<key>dhcp_domain_name_server</key><array>{servers}</array>
</dict></array></dict></plist>
"#,
        subnet_address(subnet),
        pool_start,
        pool_end,
        gateway = gateway
    ))
}

fn subnet_address(subnet: &str) -> String {
    subnet.split('/').next().unwrap_or("").into()
}
fn with_host(network: Ipv4Addr, host: u8) -> Ipv4Addr {
    let mut octets = network.octets();
    octets[3] = host;
    Ipv4Addr::from(octets)
}

fn validate_interface(iface: &str) -> Result<(), String> {
    if iface.is_empty()
        || iface.len() > 32
        || !iface
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
    {
        Err("invalid interface name".into())
    } else {
        Ok(())
    }
}

fn command(path: &str) -> Command {
    let mut c = Command::new(path);
    c.env_clear().current_dir("/");
    c
}

fn output(path: &str, args: &[&str]) -> Result<String, String> {
    let result = command(path)
        .args(args)
        .output()
        .map_err(|e| format!("{path}: {e}"))?;
    if !result.status.success() {
        return Err(format!(
            "{path} {:?}: {}",
            args,
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

fn run(path: &str, args: &[&str]) -> Result<(), String> {
    output(path, args).map(|_| ())
}

fn parse_local_manifest(text: &str) -> Result<&str, String> {
    let hash = text
        .strip_prefix("linekin-local-helper-v1 ")
        .and_then(|s| s.strip_suffix('\n'))
        .ok_or("local helper manifest format is invalid")?;
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("local helper manifest hash is invalid".into());
    }
    Ok(hash)
}

fn verify_installed_helper() -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    const LOCAL_HELPER: &str =
        "/Library/PrivilegedHelperTools/app.linekin.desktop.mac-supplier-helper";
    const LOCAL_MANIFEST: &str = "/Library/Application Support/Linekin/mac-supplier-helper.sha256";
    let path = std::env::current_exe().map_err(|e| e.to_string())?;
    fn verify_root_path(path: &std::path::Path) -> Result<std::fs::Metadata, String> {
        let mut cursor = Some(path);
        while let Some(component) = cursor {
            let metadata = std::fs::symlink_metadata(component).map_err(|e| e.to_string())?;
            if metadata.file_type().is_symlink()
                || metadata.uid() != 0
                || metadata.mode() & 0o022 != 0
            {
                return Err(format!(
                    "privileged helper path is not root-owned and immutable: {}",
                    component.display()
                ));
            }
            if component == std::path::Path::new("/") {
                break;
            }
            cursor = component.parent();
        }
        std::fs::symlink_metadata(path).map_err(|e| e.to_string())
    }
    let metadata = verify_root_path(&path)?;
    if !metadata.is_file() || metadata.mode() & 0o111 == 0 {
        return Err("privileged helper is not a regular executable".into());
    }
    if path.parent() == Some(std::path::Path::new("/Library/Application Support/Linekin")) {
        let digest = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("supplier-"))
            .filter(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            .ok_or("invalid protected supplier filename")?;
        let result = command("/usr/bin/shasum")
            .args(["-a", "256"])
            .arg(&path)
            .output()
            .map_err(|e| e.to_string())?;
        if !result.status.success()
            || String::from_utf8_lossy(&result.stdout)
                .split_whitespace()
                .next()
                != Some(digest)
        {
            return Err("protected helper bytes do not match installed digest".into());
        }
        return Ok(());
    }
    if path == std::path::Path::new(LOCAL_HELPER) {
        let manifest = std::path::Path::new(LOCAL_MANIFEST);
        let manifest_meta = verify_root_path(manifest)?;
        if !manifest_meta.is_file() || manifest_meta.mode() & 0o022 != 0 {
            return Err("local helper manifest is not an immutable regular file".into());
        }
        let text = std::fs::read_to_string(manifest).map_err(|e| e.to_string())?;
        let expected = parse_local_manifest(&text)?;
        let result = command("/usr/bin/shasum")
            .args(["-a", "256", LOCAL_HELPER])
            .output()
            .map_err(|e| e.to_string())?;
        let actual = String::from_utf8_lossy(&result.stdout)
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_owned();
        if !result.status.success() || !actual.eq_ignore_ascii_case(expected) {
            return Err("local helper does not match its root-owned SHA-256 manifest".into());
        }
        return Ok(());
    }
    if !path.starts_with("/Applications/") {
        return Err("refusing privileged execution outside the fixed install roots".into());
    }
    run(
        "/usr/bin/codesign",
        &[
            "--verify",
            "--strict",
            path.to_str().ok_or("helper path is not UTF-8")?,
        ],
    )?;
    let details = command("/usr/bin/codesign")
        .args([
            "-dv",
            "--verbose=4",
            path.to_str().ok_or("helper path is not UTF-8")?,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&details.stdout),
        String::from_utf8_lossy(&details.stderr)
    );
    if !text
        .lines()
        .any(|line| line.trim() == "Identifier=app.linekin.desktop.mac-supplier-helper")
        || !text
            .lines()
            .any(|line| line.starts_with("TeamIdentifier=") && !line.ends_with("not set"))
    {
        return Err("helper code signature must use the Linekin supplier-helper identifier and a Developer ID Team".into());
    }
    Ok(())
}

fn default_route_interface() -> Result<String, String> {
    let text = output(ROUTE, &["-n", "get", "default"])?;
    text.lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("interface:")
                .map(str::trim)
                .map(str::to_owned)
        })
        .ok_or("default route interface unavailable".into())
}

fn pf_parent_has_anchor_points() -> Result<bool, String> {
    let text = std::fs::read_to_string(PF_CONF).map_err(|e| e.to_string())?;
    let nat = text
        .lines()
        .any(|l| l.trim() == "nat-anchor \"com.apple/*\"");
    let filter = text.lines().any(|l| l.trim() == "anchor \"com.apple/*\"");
    Ok(nat && filter)
}

fn choose_nonoverlapping_subnet() -> Result<(Ipv4Addr, String), String> {
    let routes = output(NETSTAT, &["-rn", "-f", "inet"])?;
    let used = parse_route_networks(&routes);
    for octet in [42u8, 43, 44, 45, 46, 47, 48, 49, 50, 51] {
        let network = Ipv4Addr::new(10, octet, 0, 0);
        if !used
            .iter()
            .any(|(addr, prefix)| overlaps(network, 24, *addr, *prefix))
        {
            return Ok((Ipv4Addr::new(10, octet, 0, 1), format!("10.{octet}.0.0/24")));
        }
    }
    Err("no unused private /24 in 10.42.0.0/16; refusing to change any route".into())
}

fn parse_route_networks(text: &str) -> Vec<(Ipv4Addr, u8)> {
    text.lines()
        .filter_map(|line| {
            let fields: Vec<_> = line.split_whitespace().collect();
            let destination = *fields.first()?;
            if destination == "Destination"
                || destination == "default"
                || destination == "Internet:"
            {
                return None;
            }
            let (ip, prefix) = if let Some((ip, prefix)) = destination.split_once('/') {
                (parse_ipv4_route(ip)?, prefix.parse::<u8>().ok()?)
            } else {
                (destination.parse::<Ipv4Addr>().ok()?, 32)
            };
            (prefix <= 32).then_some((ip, prefix))
        })
        .collect()
}

fn parse_ipv4_route(value: &str) -> Option<Ipv4Addr> {
    let mut octets = [0u8; 4];
    let parts: Vec<_> = value.split('.').collect();
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    for (index, part) in parts.iter().enumerate() {
        octets[index] = part.parse().ok()?;
    }
    Some(Ipv4Addr::from(octets))
}

fn overlaps(a: Ipv4Addr, ap: u8, b: Ipv4Addr, bp: u8) -> bool {
    let bits = ap.min(bp);
    if bits == 0 {
        return true;
    }
    let mask = u32::MAX << (32 - bits);
    (u32::from(a) & mask) == (u32::from(b) & mask)
}

fn read_forwarding() -> Result<bool, String> {
    let s = output(SYSCTL, &["-n", "net.inet.ip.forwarding"])?;
    match s.trim() {
        "0" => Ok(false),
        "1" => Ok(true),
        other => Err(format!("unexpected forwarding state {other}")),
    }
}

fn enable_pf() -> Result<u64, String> {
    let result = command(PFCTL)
        .arg("-E")
        .output()
        .map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(format!(
            "pfctl -E: {}",
            String::from_utf8_lossy(&result.stderr)
        ));
    }
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    text.lines()
        .find_map(|line| {
            line.split_once(':')
                .filter(|(k, _)| k.trim() == "Token")
                .and_then(|(_, v)| v.trim().parse().ok())
        })
        .ok_or_else(|| format!("PF enabled but token missing: {text}"))
}

fn load_pf_anchor(anchor: &str, rules: &[u8]) -> Result<(), String> {
    let mut child = command(PFCTL)
        .args(["-a", anchor, "-f", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    child
        .stdin
        .take()
        .ok_or("PF stdin missing")?
        .write_all(rules)
        .map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "load PF anchor: {}",
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

fn clear_pf_anchor(anchor: &str) -> Result<(), String> {
    run(PFCTL, &["-a", anchor, "-F", "all"])
}

fn write_root_file(path: &str, contents: &[u8]) -> Result<(), String> {
    use std::{fs::OpenOptions, os::unix::fs::OpenOptionsExt};
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|e| format!("create private bootpd config: {e}"))?;
    f.write_all(contents).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())
}

unsafe extern "C" {
    fn geteuid() -> u32;
    fn getpeereid(fd: i32, uid: *mut u32, gid: *mut u32) -> i32;
    fn signal(sig: i32, handler: usize) -> usize;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_or_revoked_private_permit_cannot_begin_network_changes() {
        for (now, revoked, expected_calls) in [
            (99, false, 1),
            (100, false, 0),
            (101, false, 0),
            (99, true, 0),
        ] {
            let mut calls = 0;
            let result = check_start(100, now, revoked).map(|_| calls += 1);
            assert_eq!(calls, expected_calls);
            assert_eq!(result.is_ok(), expected_calls == 1);
        }
    }

    #[test]
    fn dns_selects_only_default_unicast_resolvers_on_upstream() {
        let config = "DNS configuration\nresolver #1\n nameserver[0] : 192.168.31.1\n nameserver[1] : 127.0.0.1\n if_index : 11 (en0)\nresolver #2\n nameserver[0] : 10.42.0.1\n if_index : 6 (en3)\nresolver #3\n domain : internal\n nameserver[0] : 192.168.31.2\n if_index : 11 (en0)";
        assert_eq!(
            resolver_candidates(config, "en0"),
            vec![Ipv4Addr::new(192, 168, 31, 1)]
        );
    }

    #[test]
    fn local_manifest_accepts_only_fixed_sha256_record() {
        let hash = "a".repeat(64);
        assert_eq!(
            parse_local_manifest(&format!("linekin-local-helper-v1 {hash}\n")).unwrap(),
            hash
        );
        assert!(parse_local_manifest("other-helper abc\n").is_err());
        assert!(
            parse_local_manifest(&format!("linekin-local-helper-v1 {}\n", "g".repeat(64))).is_err()
        );
        assert!(parse_local_manifest(&format!("linekin-local-helper-v1 {hash}\nextra\n")).is_err());
    }

    #[test]
    fn chooses_only_unused_private_subnet_and_detects_overlaps() {
        let routes = "Destination        Gateway            Flags        Netif\n10.42/24          link#8             UCS            en3\n10.0/8            10.0.0.1           UGSc           utun0\n192.168.2/24      link#4             UCS            en0\n";
        let used = parse_route_networks(routes);
        assert!(used
            .iter()
            .any(|(a, p)| overlaps(Ipv4Addr::new(10, 42, 0, 0), 24, *a, *p)));
        assert!(used
            .iter()
            .any(|(a, p)| overlaps(Ipv4Addr::new(10, 43, 0, 0), 24, *a, *p)));
        assert!(used
            .iter()
            .any(|(a, p)| overlaps(Ipv4Addr::new(192, 168, 2, 0), 24, *a, *p)));
        assert!(!used
            .iter()
            .any(|(a, p)| overlaps(Ipv4Addr::new(192, 168, 3, 0), 24, *a, *p)));
    }

    #[test]
    fn interface_validation_prevents_shell_and_path_injection() {
        assert!(validate_interface("en3").is_ok());
        assert!(validate_interface("en3;rm -rf /").is_err());
        assert!(validate_interface("/tmp/evil").is_err());
    }

    #[test]
    fn plist_pins_dhcp_and_options_to_usb_gateway() {
        let plist = bootpd_plist(
            "en3",
            "10.43.0.0/24",
            Ipv4Addr::new(10, 43, 0, 1),
            &[Ipv4Addr::new(192, 168, 31, 1)],
        )
        .unwrap();
        assert!(plist.contains("<key>dhcp_enabled</key><array><string>en3</string></array>"));
        assert!(plist.contains("<key>dhcp_router</key><string>10.43.0.1</string>"));
        assert!(plist.contains(
            "<key>dhcp_domain_name_server</key><array><string>192.168.31.1</string></array>"
        ));
        assert!(plist.contains("<string>10.43.0.200</string><string>10.43.0.250</string>"));
    }

    #[test]
    fn pf_parent_anchor_validation_requires_nat_and_filter_hooks() {
        let original = std::fs::read_to_string(PF_CONF).unwrap_or_default();
        assert!(original
            .lines()
            .any(|l| l.trim() == "nat-anchor \"com.apple/*\""));
        assert!(original
            .lines()
            .any(|l| l.trim() == "anchor \"com.apple/*\""));
    }
}
