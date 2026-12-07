//! macOS supplier transaction design and no-side-effect plan validation.
//!
//! Runtime evidence (macOS 27.2.1, Apple Silicon): `/sbin/pfctl` is present,
//! `/usr/libexec/bootpd` supports `-D -i <interface> -f <plist>`, and
//! `/usr/libexec/InternetSharing` is a launchd Mach service (`com.apple.NetworkSharing`).
//! Its executable contains `netrbStartService`/`netrbCreateNetwork` XPC entry points,
//! but no exported API or CLI contract; `sharing(8)` only manages file shares.
//! The supported UI persists `com.apple.nat`; current post-test prefs have NAT disabled,
//! `SharingDevices=[]`, primary upstream `en0`. Thus do not mutate these undocumented
//! preferences or call the private XPC protocol. A reversible one-shot root helper can
//! instead own an isolated PF anchor, `bootpd`, temporary USB IPv4, and forwarding.
//!
//! This module deliberately plans and validates that transaction only. It performs no
//! network, PF, launchd, or privileged operations. The caller must capture a full
//! interface snapshot before applying, journal each successful operation, and rollback
//! in reverse order. For one administrator authorization, run a bundled helper for the
//! whole sharing session (rather than requesting authorization for each shell command).

use std::net::Ipv4Addr;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InterfaceSnapshot {
    pub interface: String,
    /// Preserve whether IPv4 was DHCP, manual, or absent and all prior address/DNS/router data.
    pub opaque_networksetup_state: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Apply {
    SetUsbAddress {
        address: Ipv4Addr,
        prefix: u8,
    },
    StartDhcpServer {
        interface: String,
        start: Ipv4Addr,
        end: Ipv4Addr,
    },
    EnableIpv4Forwarding,
    LoadPrivatePfAnchor {
        upstream: String,
        usb_subnet: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Undo {
    ClearPrivatePfAnchor,
    RestoreIpv4Forwarding { was_enabled: bool },
    StopDhcpServer { interface: String },
    RestoreInterface(InterfaceSnapshot),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SupplierPlan {
    pub usb: String,
    pub upstream: String,
    pub gateway: Ipv4Addr,
    pub prefix: u8,
    pub lease_start: Ipv4Addr,
    pub lease_end: Ipv4Addr,
    pub apply: Vec<Apply>,
    pub rollback: Vec<Undo>,
}

use std::{
    ffi::{c_char, c_int, c_void, CStr, CString},
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    time::Duration,
};

#[cfg(target_os = "macos")]
#[repr(C)]
struct AuthorizationItem {
    name: *const c_char,
    value_length: usize,
    value: *mut c_void,
    flags: u32,
}
#[cfg(target_os = "macos")]
#[repr(C)]
struct AuthorizationRights {
    count: u32,
    items: *mut AuthorizationItem,
}
#[cfg(target_os = "macos")]
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

#[cfg(target_os = "macos")]
#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn AuthorizationCreate(
        rights: *const AuthorizationRights,
        environment: *const c_void,
        flags: u32,
        authorization: *mut *mut c_void,
    ) -> i32;
    fn AuthorizationCopyRights(
        authorization: *mut c_void,
        rights: *const AuthorizationRights,
        environment: *const c_void,
        flags: u32,
        authorized_rights: *mut *mut AuthorizationRights,
    ) -> i32;
    fn AuthorizationExecuteWithPrivileges(
        authorization: *mut c_void,
        path: *const c_char,
        flags: u32,
        arguments: *mut *mut c_char,
        communication_pipe: *mut *mut c_void,
    ) -> i32;
    fn AuthorizationFree(authorization: *mut c_void, flags: u32) -> i32;
}
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn fileno(file: *mut c_void) -> c_int;
    fn fgets(buffer: *mut c_char, size: c_int, file: *mut c_void) -> *mut c_char;
    fn fclose(file: *mut c_void) -> c_int;
    fn poll(fds: *mut PollFd, count: usize, timeout_ms: c_int) -> c_int;
    fn getpeereid(fd: c_int, uid: *mut u32, gid: *mut u32) -> c_int;
}

#[cfg(target_os = "macos")]
const HELPER_RELATIVE_PATH: &str = "Library/LaunchServices/linekin-supplier-helper";

#[cfg(target_os = "macos")]
include!(concat!(env!("OUT_DIR"), "/supplier_helper_integrity.rs"));

#[cfg(target_os = "macos")]
fn file_sha256(path: &Path) -> Result<String, String> {
    let output = std::process::Command::new("/usr/bin/shasum")
        .args([
            "-a",
            "256",
            path.to_str().ok_or("helper path is not UTF-8")?,
        ])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("cannot calculate helper SHA-256".into());
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase())
}

#[cfg(target_os = "macos")]
fn verify_expected_hash(path: &Path) -> Result<(), String> {
    let expected = EMBEDDED_SUPPLIER_HELPER_SHA256.ok_or(
        "this app build has no embedded supplier-helper hash; rebuild the macOS app package",
    )?;
    if file_sha256(path)? != expected.to_ascii_lowercase() {
        return Err("bundled helper has changed since this app was built".into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn protected_helper_path() -> Result<PathBuf, String> {
    let hash = EMBEDDED_SUPPLIER_HELPER_SHA256.ok_or(
        "this app build has no embedded supplier-helper hash; rebuild the macOS app package",
    )?;
    Ok(Path::new("/Library/Application Support/Linekin")
        .join(format!("supplier-{}", hash.to_ascii_lowercase())))
}

#[cfg(target_os = "macos")]
fn verify_protected_helper(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    let expected_path = protected_helper_path()?;
    if path != expected_path {
        return Err("unexpected privileged helper path".into());
    }
    let mut component = Some(path);
    while let Some(current) = component {
        let metadata = std::fs::symlink_metadata(current).map_err(|e| e.to_string())?;
        if metadata.file_type().is_symlink() || metadata.uid() != 0 || metadata.mode() & 0o022 != 0
        {
            return Err(format!(
                "privileged helper path is not root-owned and immutable: {}",
                current.display()
            ));
        }
        if current == Path::new("/") {
            break;
        }
        component = current.parent();
    }
    let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.mode() & 0o111 == 0 {
        return Err("installed helper is not a regular executable".into());
    }
    verify_expected_hash(path)
}

#[cfg(target_os = "macos")]
pub fn supplier_availability() -> Result<PathBuf, String> {
    let installed = protected_helper_path()?;
    match std::fs::symlink_metadata(&installed) {
        Ok(_) => {
            verify_protected_helper(&installed)?;
            return Ok(installed);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.to_string()),
    }
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let contents = executable
        .parent()
        .and_then(Path::parent)
        .ok_or("Linekin executable is not inside an app bundle")?;
    let helper = contents.join(HELPER_RELATIVE_PATH);
    verify_expected_hash(&helper)?;
    Ok(helper)
}

#[cfg(target_os = "macos")]
const INSTALL_AND_SERVE: &str = r##"set -eu
umask 077
fail() { printf 'ERROR %s\n' "$1"; exit 1; }
[ "$(/usr/bin/id -u)" = 0 ] || fail 'authorization did not yield root privileges'
source=$1; digest=$2; usb=$3; upstream=$4; uid=$5
case "$digest" in ''|*[!0-9a-f]*) fail 'invalid embedded digest';; esac
[ "${#digest}" = 64 ] || fail 'invalid embedded digest length'
rootdir() {
  [ -d "$1" ] && [ ! -L "$1" ] && [ "$(/usr/bin/stat -f %u "$1")" = 0 ] &&
    [ $((0$(/usr/bin/stat -f %Lp "$1") & 022)) -eq 0 ] &&
    /bin/ls -lde "$1" | /usr/bin/awk 'NR > 1 { bad=1 } END { exit (NR != 1 || bad) }'
}
base='/Library/Application Support/Linekin'
for parent in / /Library '/Library/Application Support'; do rootdir "$parent" || fail 'unsafe system directory'; done
[ -d "$base" ] || /bin/mkdir -m 755 "$base" || fail 'cannot create protected Linekin directory'
rootdir "$base" || fail 'unsafe Linekin directory'
helper="$base/supplier-$digest"
verify() {
  [ -f "$1" ] && [ ! -L "$1" ] && [ "$(/usr/bin/stat -f '%u:%Lp' "$1")" = '0:755' ] &&
    hash=$(/usr/bin/shasum -a 256 < "$1") && [ "${hash%% *}" = "$digest" ]
}
if [ ! -e "$helper" ] && [ ! -L "$helper" ]; then
  stage=$(/usr/bin/mktemp -d "$base/.supplier.XXXXXXXX") || fail 'cannot create private staging directory'
  trap '/bin/rm -f "$stage/helper"; /bin/rmdir "$stage"' EXIT
  /bin/cat "$source" > "$stage/helper" || fail 'cannot stage bundled helper'
  /bin/chmod 755 "$stage/helper" || fail 'cannot set staged helper permissions'
  verify "$stage/helper" || fail 'staged helper hash or ownership mismatch'
  /bin/ln "$stage/helper" "$helper" || [ -f "$helper" ] || fail 'cannot publish protected helper'
  /bin/rm -f "$stage/helper" && /bin/rmdir "$stage" || fail 'cannot clean staging directory'
  trap - EXIT
fi
verify "$helper" || fail 'installed helper hash or ownership mismatch'
case "$6" in serve|renew) ;; *) fail 'invalid helper operation';; esac
exec "$helper" "$6" "$usb" "$upstream" "$uid"
"##;

#[cfg(target_os = "macos")]
pub fn default_upstream_interface() -> Result<String, String> {
    let output = std::process::Command::new("/sbin/route")
        .args(["-n", "get", "default"])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err("cannot determine default upstream interface".into());
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("interface:")
                .map(str::trim)
                .map(str::to_owned)
        })
        .filter(|name| valid_interface(name))
        .ok_or_else(|| "default upstream interface is unavailable".into())
}

#[cfg(target_os = "macos")]
pub struct SupplierSession {
    stream: UnixStream,
    communication_pipe: *mut c_void,
    authorization: *mut c_void,
    helper_path: PathBuf,
    gateway: Ipv4Addr,
    subnet: String,
    stopped: bool,
}
#[cfg(target_os = "macos")]
unsafe impl Send for SupplierSession {}

#[cfg(target_os = "macos")]
impl SupplierSession {
    pub fn gateway(&self) -> Ipv4Addr {
        self.gateway
    }
    pub fn subnet(&self) -> &str {
        &self.subnet
    }
    pub fn helper_path(&self) -> &Path {
        &self.helper_path
    }

    pub fn stop(&mut self) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        self.stream
            .write_all(b"STOP\n")
            .map_err(|e| e.to_string())?;
        self.stream.flush().map_err(|e| e.to_string())?;
        let mut line = String::new();
        BufReader::new(&mut self.stream)
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        if line.trim() != "STOPPED" {
            return Err(format!(
                "supplier rollback did not complete: {}",
                line.trim()
            ));
        }
        self.stopped = true;
        unsafe {
            if !self.communication_pipe.is_null() {
                fclose(self.communication_pipe);
                self.communication_pipe = std::ptr::null_mut();
            }
            if !self.authorization.is_null() {
                AuthorizationFree(self.authorization, 0);
                self.authorization = std::ptr::null_mut();
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
impl Drop for SupplierSession {
    fn drop(&mut self) {
        let _ = self.stop();
        unsafe {
            if !self.communication_pipe.is_null() {
                fclose(self.communication_pipe);
            }
            if !self.authorization.is_null() {
                AuthorizationFree(self.authorization, 0);
            }
        }
    }
}

/// The broker owns the potentially blocking Security.framework call and the private
/// privileged pipe. No external form of an AuthorizationRef is passed to the app.
#[cfg(target_os = "macos")]
pub fn run_authorization_broker(usb: &str, upstream: &str, renew: bool) -> Result<(), String> {
    use std::io::Read;
    // If the GUI crashes while Security.framework is blocked, its stdin writer
    // disappears. Observe HUP without consuming the grant/stop bytes.
    std::thread::spawn(|| {
        let mut fd = PollFd {
            fd: 0,
            events: 0,
            revents: 0,
        };
        loop {
            if unsafe { poll(&mut fd, 1, -1) } > 0 {
                std::process::exit(1);
            }
        }
    });
    let mut session = start_usb_supplier(usb, upstream, renew)?;
    let mut output = std::io::stdout().lock();
    output
        .write_all(b"P")
        .and_then(|_| output.flush())
        .map_err(|e| e.to_string())?;
    let mut input = std::io::stdin().lock();
    let mut permit = [0; 8];
    input.read_exact(&mut permit).map_err(|e| e.to_string())?;
    let deadline = u64::from_be_bytes(permit);
    if boot_nanos() >= deadline {
        session.stopped = true; // No private pipe grant was sent.
        output
            .write_all(b"D")
            .and_then(|_| output.flush())
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    let line = format!("{deadline}\n");
    // Use the bidirectional descriptor directly; stdio buffered only the prepared response.
    use std::os::fd::{AsFd, BorrowedFd};
    let fd = unsafe { BorrowedFd::borrow_raw(fileno(session.communication_pipe)) };
    let mut writer =
        std::fs::File::from(fd.as_fd().try_clone_to_owned().map_err(|e| e.to_string())?);
    writer
        .write_all(line.as_bytes())
        .map_err(|e| e.to_string())?;
    drop(input);
    let mut control = session.stream.try_clone().map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        let mut cmd = [0];
        let mut input = std::io::stdin().lock();
        while matches!(input.read(&mut cmd), Ok(1)) && cmd == *b"S" {
            if control.write_all(b"STOP\n").is_err() {
                break;
            }
        }
    });
    // Keep ownership until the helper confirms rollback, also when STOP races startup.
    session
        .stream
        .set_read_timeout(None)
        .map_err(|e| e.to_string())?;
    let mut responses = BufReader::new(&session.stream);
    loop {
        let mut response = String::new();
        if responses
            .read_line(&mut response)
            .map_err(|e| e.to_string())?
            == 0
        {
            return Err("supplier control closed before rollback acknowledgement".into());
        }
        let (event, done) = match response.trim() {
            "STARTED" => (b'A', false),
            "FAILED_CLEAN" | "STOPPED" => (b'D', true),
            line if line.starts_with("ROLLBACK_ERROR ") => (b'E', false),
            _ => return Err("invalid supplier control response".into()),
        };
        output
            .write_all(&[event])
            .and_then(|_| output.flush())
            .map_err(|e| e.to_string())?;
        if done {
            session.stopped = true;
            return Ok(());
        }
    }
}

#[cfg(target_os = "macos")]
fn boot_nanos() -> u64 {
    unsafe extern "C" {
        fn clock_gettime_nsec_np(clock: i32) -> u64;
    }
    unsafe { clock_gettime_nsec_np(4) } // CLOCK_MONOTONIC_RAW, shared with helper
}

#[cfg(target_os = "macos")]
pub struct SupplierBroker {
    child: std::process::Child,
    events: std::sync::mpsc::Receiver<u8>,
    auth_deadline: std::time::Instant,
    committed: bool,
    stopping: bool,
    rollback_acknowledged: bool,
    stopped: bool,
}
#[cfg(target_os = "macos")]
impl SupplierBroker {
    pub fn spawn(usb: &str, upstream: &str) -> Result<Self, String> {
        let mut cmd =
            std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
        cmd.args(["--supplier-authorization-broker", usb, upstream]);
        Self::launch(cmd)
    }
    pub fn renew(usb: &str) -> Result<Self, String> {
        let mut cmd =
            std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
        cmd.args(["--receiver-renew-broker", usb]);
        Self::launch(cmd)
    }
    fn launch(mut cmd: std::process::Command) -> Result<Self, String> {
        use std::{io::Read, process::Stdio};
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut output = child.stdout.take().expect("piped broker stdout");
        let (tx, events) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut byte = [0];
            while output.read_exact(&mut byte).is_ok() && tx.send(byte[0]).is_ok() {}
        });
        Ok(Self {
            child,
            events,
            auth_deadline: std::time::Instant::now() + Duration::from_secs(60),
            committed: false,
            stopping: false,
            rollback_acknowledged: false,
            stopped: false,
        })
    }
    pub fn poll(&mut self, deadline: std::time::Instant) -> Result<bool, String> {
        use std::sync::mpsc::TryRecvError;
        let deadline = deadline.min(self.auth_deadline);
        if std::time::Instant::now() >= deadline {
            return Err("supplier authorization deadline expired".into());
        }
        match self.events.try_recv() {
            Ok(b'P') if !self.committed => {
                let stamp = boot_nanos();
                let remaining = deadline
                    .checked_duration_since(std::time::Instant::now())
                    .ok_or("supplier request expired")?;
                // Limit the lifetime of a grant even if the worker was suspended before sending.
                let limit = stamp
                    .checked_add(
                        u64::try_from(remaining.as_nanos())
                            .map_err(|_| "supplier deadline overflow")?,
                    )
                    .ok_or("supplier deadline overflow")?;
                self.child
                    .stdin
                    .as_mut()
                    .ok_or("broker closed")?
                    .write_all(&limit.to_be_bytes())
                    .map_err(|e| e.to_string())?;
                self.committed = true;
                Ok(false)
            }
            Ok(b'A') if self.committed => Ok(true),
            Ok(b'D') if self.committed => {
                self.child.wait().map_err(|e| e.to_string())?;
                self.stopped = true;
                Err("supplier startup rolled back".into())
            }
            Err(TryRecvError::Empty) => Ok(false),
            _ => Err("supplier authorization or startup failed".into()),
        }
    }
    pub fn stop(&mut self) -> Result<(), String> {
        if self.stopped {
            return Ok(());
        }
        if !self.committed {
            if self.child.try_wait().map_err(|e| e.to_string())?.is_none() {
                self.child.kill().map_err(|e| e.to_string())?;
            }
            self.child.wait().map_err(|e| e.to_string())?;
            self.stopped = true;
            return Ok(());
        }

        if !self.rollback_acknowledged {
            if !self.stopping {
                let result = self
                    .child
                    .stdin
                    .as_mut()
                    .ok_or("broker closed")?
                    .write_all(b"S");
                match result {
                    Ok(()) => self.stopping = true,
                    Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => {
                        // The broker may have written D immediately before exiting.
                        // Keep draining events rather than losing that cleanup ack.
                        self.stopping = true;
                    }
                    Err(error) => return Err(error.to_string()),
                }
            }
            let end = std::time::Instant::now() + Duration::from_secs(3);
            loop {
                match self
                    .events
                    .recv_timeout(end.saturating_duration_since(std::time::Instant::now()))
                {
                    Ok(b'A') => continue,
                    Ok(b'D') => {
                        self.rollback_acknowledged = true;
                        break;
                    }
                    Ok(b'E') => {
                        self.stopping = false;
                        return Err("supplier rollback failed".into());
                    }
                    Ok(_) => return Err("unexpected supplier broker event during stop".into()),
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                        let status = self.child.try_wait().map_err(|e| e.to_string())?;
                        return Err(match status {
                            Some(status) => format!(
                                "supplier broker exited before rollback acknowledgement: {status}"
                            ),
                            None => "supplier broker closed events before rollback acknowledgement"
                                .into(),
                        });
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                        return Err("supplier rollback not yet confirmed".into())
                    }
                }
            }
        }

        let end = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(status) = self.child.try_wait().map_err(|e| e.to_string())? {
                if !status.success() {
                    return Err(format!(
                        "supplier broker exited unsuccessfully after rollback acknowledgement: {status}"
                    ));
                }
                self.stopped = true;
                return Ok(());
            }
            if std::time::Instant::now() >= end {
                return Err("supplier broker did not exit after rollback acknowledgement".into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
#[cfg(target_os = "macos")]
impl Drop for SupplierBroker {
    fn drop(&mut self) {
        self.child.stdin.take();
        if !self.stopped {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Ask once for the exact execute right. A fixed shell program passes all values as positional arguments, copies to a root-only staging directory, verifies bytes under root, and execs only the matching helper.
#[cfg(target_os = "macos")]
fn start_usb_supplier(usb: &str, upstream: &str, renew: bool) -> Result<SupplierSession, String> {
    if !valid_interface(usb) || (!renew && (!valid_interface(upstream) || usb == upstream)) {
        return Err("USB and upstream interfaces must be distinct valid names".into());
    }
    let helper = supplier_availability()?;
    let helper_c = CString::new("/usr/bin/env").unwrap();
    let source = helper.to_str().ok_or("helper path is not UTF-8")?;
    let hash = EMBEDDED_SUPPLIER_HELPER_SHA256.ok_or("missing embedded supplier helper digest")?;
    let uid_text = unsafe { geteuid() }.to_string();
    let mut argv = [
        "-i",
        "PATH=/usr/bin:/bin:/usr/sbin:/sbin",
        "LC_ALL=C",
        "/bin/sh",
        "-p",
        "-c",
        INSTALL_AND_SERVE,
        "linekin-supplier",
        source,
        hash,
        usb,
        upstream,
        &uid_text,
        if renew { "renew" } else { "serve" },
    ]
    .into_iter()
    .map(CString::new)
    .collect::<Result<Vec<_>, _>>()
    .map_err(|e| e.to_string())?;
    let right_name = CString::new("system.privilege.admin").unwrap();
    let mut item = AuthorizationItem {
        name: right_name.as_ptr(),
        value_length: 0,
        value: std::ptr::null_mut(),
        flags: 0,
    };
    let rights = AuthorizationRights {
        count: 1,
        items: &mut item,
    };
    let mut authorization = std::ptr::null_mut();
    let mut status =
        unsafe { AuthorizationCreate(std::ptr::null(), std::ptr::null(), 0, &mut authorization) };
    if status != 0 {
        return Err(format!("AuthorizationCreate failed: {status}"));
    }
    // InteractionAllowed + ExtendRights + PreAuthorize: the system presents one
    // administrator prompt for this session; no shell or arbitrary command runs.
    status = unsafe {
        AuthorizationCopyRights(
            authorization,
            &rights,
            std::ptr::null(),
            0b111,
            std::ptr::null_mut(),
        )
    };
    if status != 0 {
        unsafe {
            AuthorizationFree(authorization, 0);
        }
        return Err(format!(
            "administrator authorization was not granted: {status}"
        ));
    }
    let mut argv_ptrs: Vec<*mut c_char> =
        argv.iter_mut().map(|s| s.as_ptr() as *mut c_char).collect();
    argv_ptrs.push(std::ptr::null_mut());
    let mut pipe = std::ptr::null_mut();
    status = unsafe {
        AuthorizationExecuteWithPrivileges(
            authorization,
            helper_c.as_ptr(),
            0,
            argv_ptrs.as_mut_ptr(),
            &mut pipe,
        )
    };
    if status != 0 || pipe.is_null() {
        if !pipe.is_null() {
            unsafe {
                fclose(pipe);
            }
        }
        unsafe {
            AuthorizationFree(authorization, 0);
        }
        return Err(format!("macOS rejected the deprecated AuthorizationExecuteWithPrivileges launch (status {status}); this authorization path is not verified on this OS and sharing was not started"));
    }
    let ready = read_helper_line(pipe, Duration::from_secs(45));
    let ready = match ready {
        Ok(line) => line,
        Err(error) => {
            unsafe {
                fclose(pipe);
                AuthorizationFree(authorization, 0);
            }
            return Err(error);
        }
    };
    let fields: Vec<_> = ready.split_whitespace().collect();
    if fields.len() != 5 || fields[0] != "PREPARED" {
        unsafe {
            fclose(pipe);
            AuthorizationFree(authorization, 0);
        }
        return Err(format!("helper did not report ready: {ready}"));
    }
    let gateway = match fields[1].parse::<Ipv4Addr>() {
        Ok(gateway) => gateway,
        Err(e) => {
            unsafe {
                fclose(pipe);
                AuthorizationFree(authorization, 0);
            }
            return Err(e.to_string());
        }
    };
    let subnet = fields[2].to_string();
    if fields[3] != usb
        || !fields[4].starts_with("/var/run/linekin-supplier-")
        || !fields[4].ends_with(".sock")
    {
        unsafe {
            fclose(pipe);
            AuthorizationFree(authorization, 0);
        }
        return Err("helper returned an invalid control socket".into());
    }
    let stream = match UnixStream::connect(fields[4]) {
        Ok(stream) => stream,
        Err(e) => {
            unsafe {
                fclose(pipe);
                AuthorizationFree(authorization, 0);
            }
            return Err(e.to_string());
        }
    };
    let mut peer_uid = u32::MAX;
    let mut peer_gid = u32::MAX;
    let peer_result = unsafe {
        getpeereid(
            std::os::fd::AsRawFd::as_raw_fd(&stream),
            &mut peer_uid,
            &mut peer_gid,
        )
    };
    if peer_result != 0 || peer_uid != 0 {
        unsafe {
            fclose(pipe);
            AuthorizationFree(authorization, 0);
        }
        return Err("supplier control socket is not owned by root".into());
    }
    if let Err(e) = stream.set_read_timeout(Some(Duration::from_secs(3))) {
        unsafe {
            fclose(pipe);
            AuthorizationFree(authorization, 0);
        }
        return Err(e.to_string());
    }
    Ok(SupplierSession {
        stream,
        communication_pipe: pipe,
        authorization,
        helper_path: protected_helper_path()?,
        gateway,
        subnet,
        stopped: false,
    })
}

#[cfg(target_os = "macos")]
fn read_helper_line(pipe: *mut c_void, timeout: Duration) -> Result<String, String> {
    let fd = unsafe { fileno(pipe) };
    if fd < 0 {
        return Err("helper communication pipe has no file descriptor".into());
    }
    let mut pollfd = PollFd {
        fd,
        events: 1,
        revents: 0,
    };
    let ready = unsafe {
        poll(
            &mut pollfd,
            1,
            timeout.as_millis().min(i32::MAX as u128) as i32,
        )
    };
    if ready <= 0 {
        return Err("helper startup timed out or its authorization pipe closed".into());
    }
    let mut buffer = [0i8; 1024];
    let result = unsafe { fgets(buffer.as_mut_ptr(), buffer.len() as i32, pipe) };
    if result.is_null() {
        return Err("helper exited before reporting status".into());
    }
    Ok(unsafe { CStr::from_ptr(buffer.as_ptr()) }
        .to_string_lossy()
        .trim()
        .to_owned())
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn geteuid() -> u32;
}

impl SupplierPlan {
    pub fn new(
        usb: &str,
        upstream: &str,
        usb_snapshot: InterfaceSnapshot,
        forwarding_was_enabled: bool,
    ) -> Result<Self, String> {
        if !valid_interface(usb) || !valid_interface(upstream) || usb == upstream {
            return Err("USB and upstream must be distinct, concrete interfaces".into());
        }
        if usb_snapshot.interface != usb {
            return Err("snapshot must belong to the selected USB interface".into());
        }
        let gateway = Ipv4Addr::new(10, 42, 0, 1);
        let lease_start = Ipv4Addr::new(10, 42, 0, 200);
        let lease_end = Ipv4Addr::new(10, 42, 0, 250);
        let subnet = "10.42.0.0/24".to_string();
        let apply = vec![
            Apply::SetUsbAddress {
                address: gateway,
                prefix: 24,
            },
            Apply::StartDhcpServer {
                interface: usb.into(),
                start: lease_start,
                end: lease_end,
            },
            Apply::EnableIpv4Forwarding,
            Apply::LoadPrivatePfAnchor {
                upstream: upstream.into(),
                usb_subnet: subnet,
            },
        ];
        // Runtime code must fill forwarding_was_enabled from sysctl and must retain
        // pfctl -E's token; clearing the anchor alone must never disable other PF users.
        let rollback = vec![
            Undo::ClearPrivatePfAnchor,
            Undo::RestoreIpv4Forwarding {
                was_enabled: forwarding_was_enabled,
            },
            Undo::StopDhcpServer {
                interface: usb.into(),
            },
            Undo::RestoreInterface(usb_snapshot),
        ];
        Ok(Self {
            usb: usb.into(),
            upstream: upstream.into(),
            gateway,
            prefix: 24,
            lease_start,
            lease_end,
            apply,
            rollback,
        })
    }
}

fn valid_interface(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-')
}

/// A prefix of successful operations is safely reversible by the suffix of
/// `rollback` corresponding to completed Apply operations. The returned order
/// is already the required teardown order; the adapter must preserve the PF
/// enable token and terminate only the child it started.
pub fn rollback_for_completed(plan: &SupplierPlan, completed: usize) -> Vec<Undo> {
    let count = completed.min(plan.rollback.len());
    plan.rollback[plan.rollback.len() - count..].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(iface: &str) -> InterfaceSnapshot {
        InterfaceSnapshot {
            interface: iface.into(),
            opaque_networksetup_state: "DHCP; DNS=preserve; router=preserve".into(),
        }
    }

    #[test]
    fn plan_is_usb_scoped_private_and_reversible() {
        let p = SupplierPlan::new("en3", "en0", snapshot("en3"), false).unwrap();
        assert_eq!(p.gateway, Ipv4Addr::new(10, 42, 0, 1));
        assert_eq!(p.lease_start, Ipv4Addr::new(10, 42, 0, 200));
        assert_eq!(p.lease_end, Ipv4Addr::new(10, 42, 0, 250));
        assert!(matches!(p.apply[0], Apply::SetUsbAddress { .. }));
        assert!(matches!(p.apply[1], Apply::StartDhcpServer { .. }));
        assert!(matches!(p.apply[3], Apply::LoadPrivatePfAnchor { .. }));
        assert_eq!(rollback_for_completed(&p, 0), Vec::<Undo>::new());
        assert_eq!(
            rollback_for_completed(&p, 1),
            vec![Undo::RestoreInterface(snapshot("en3"))]
        );
        assert_eq!(
            rollback_for_completed(&p, 2),
            vec![
                Undo::StopDhcpServer {
                    interface: "en3".into()
                },
                Undo::RestoreInterface(snapshot("en3"))
            ]
        );
        assert_eq!(rollback_for_completed(&p, 4), p.rollback.clone());
    }

    #[test]
    fn never_touches_upstream_or_accepts_injected_interface_names() {
        assert!(SupplierPlan::new("en0", "en0", snapshot("en0"), false).is_err());
        assert!(SupplierPlan::new(
            "en3;pfctl -F all",
            "en0",
            snapshot("en3;pfctl -F all"),
            false
        )
        .is_err());
        assert!(SupplierPlan::new("en3", "en0", snapshot("en4"), false).is_err());
    }

    #[test]
    fn rollback_preserves_preexisting_forwarding_state() {
        let off = SupplierPlan::new("en3", "en0", snapshot("en3"), false).unwrap();
        let on = SupplierPlan::new("en3", "en0", snapshot("en3"), true).unwrap();
        assert!(off
            .rollback
            .contains(&Undo::RestoreIpv4Forwarding { was_enabled: false }));
        assert!(on
            .rollback
            .contains(&Undo::RestoreIpv4Forwarding { was_enabled: true }));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn blocked_authorization_can_be_stopped_and_reaped_without_a_grant() {
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", "exec /bin/cat >/dev/null"]);
        let mut broker = SupplierBroker::launch(cmd).unwrap();
        let end = std::time::Instant::now() + Duration::from_secs(2);
        assert!(!broker.poll(end).unwrap());
        broker.stop().unwrap();
        assert!(broker.child.try_wait().unwrap().is_some());
        assert!(!broker.committed);
        assert!(std::time::Instant::now() < end);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stop_consumes_queued_cleanup_ack_after_broken_pipe_and_confirms_exit() {
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", "printf D; exit 0"]);
        let mut broker = SupplierBroker::launch(cmd).unwrap();
        broker.committed = true;
        while broker.child.try_wait().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }

        broker.stop().unwrap();
        assert!(broker.rollback_acknowledged);
        assert!(broker.stopped);
        assert!(broker.child.try_wait().unwrap().unwrap().success());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stop_does_not_report_success_when_broker_crashes_without_cleanup_ack() {
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", "exit 23"]);
        let mut broker = SupplierBroker::launch(cmd).unwrap();
        broker.committed = true;
        let status = loop {
            if let Some(status) = broker.child.try_wait().unwrap() {
                break status;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(!status.success());

        let error = broker.stop().unwrap_err();
        assert!(error.contains("exited before rollback acknowledgement"));
        assert!(!broker.rollback_acknowledged);
        assert!(!broker.stopped);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stop_requires_successful_broker_exit_even_after_cleanup_ack() {
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", "printf D; exit 23"]);
        let mut broker = SupplierBroker::launch(cmd).unwrap();
        broker.committed = true;
        let status = loop {
            if let Some(status) = broker.child.try_wait().unwrap() {
                break status;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(!status.success());

        let error = broker.stop().unwrap_err();
        assert!(error.contains("exited unsuccessfully after rollback acknowledgement"));
        assert!(broker.rollback_acknowledged);
        assert!(!broker.stopped);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn late_prepared_broker_never_receives_start_permit() {
        let mut cmd = std::process::Command::new("/bin/sh");
        cmd.args(["-c", "printf P; exec /bin/cat >/dev/null"]);
        let mut broker = SupplierBroker::launch(cmd).unwrap();
        assert_eq!(
            broker.events.recv_timeout(Duration::from_secs(2)).unwrap(),
            b'P'
        );
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(b'P').unwrap();
        broker.events = rx;
        assert!(broker.poll(std::time::Instant::now()).is_err());
        assert!(!broker.committed);
        assert_eq!(broker.events.try_recv().unwrap(), b'P');
        broker.stop().unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stop_terminates_control_line_and_waits_for_ack() {
        let (stream, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let helper = std::thread::spawn(move || {
            let mut command = String::new();
            BufReader::new(&peer).read_line(&mut command).unwrap();
            assert_eq!(command, "STOP\n");
            writeln!(peer, "STOPPED").unwrap();
        });
        let mut session = SupplierSession {
            stream,
            communication_pipe: std::ptr::null_mut(),
            authorization: std::ptr::null_mut(),
            helper_path: PathBuf::new(),
            gateway: Ipv4Addr::LOCALHOST,
            subnet: String::new(),
            stopped: false,
        };
        session.stop().unwrap();
        helper.join().unwrap();
        assert!(session.stopped);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn production_installer_rejects_nonroot_before_installing() {
        if unsafe { geteuid() } == 0 {
            return;
        }
        let output = std::process::Command::new("/bin/sh")
            .args(["-p", "-c", INSTALL_AND_SERVE])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains("did not yield root privileges"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn root_digest_check_rejects_different_bytes_without_privileges() {
        let verify = INSTALL_AND_SERVE
            .split_once("verify() {")
            .unwrap()
            .1
            .split_once("\n}")
            .unwrap()
            .0;
        let script = format!("digest=$1; verify() {{{verify}\n}}; verify \"$2\"");
        let path = Path::new("/bin/ls");
        let run = |hash: &str| {
            std::process::Command::new("/bin/sh")
                .args(["-c", &script, "test", hash, path.to_str().unwrap()])
                .status()
                .unwrap()
                .success()
        };
        assert!(run(&file_sha256(path).unwrap()));
        assert!(!run(&"0".repeat(64)));
    }
}
