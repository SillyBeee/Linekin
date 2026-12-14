use linekin_core::{
    pairing,
    sharing_session::{Config, SessionError, SessionRequestId, SharingHandle, SHARING_PORT},
    OwnerLock,
};
use link_core::{
    pairing::CertificatePin,
    sharing::{Role, Side},
};
use std::{
    collections::HashMap,
    env, io,
    io::{BufRead, IsTerminal, Write},
    net::{Ipv6Addr, SocketAddrV6},
    path::PathBuf,
    process::ExitCode,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::Duration,
};

mod automatic;
mod baseline;
mod help;

type Options<'a> = HashMap<&'a str, &'a str>;

fn options<'a>(args: &[&'a str], allowed: &[&str]) -> Result<Options<'a>, String> {
    let mut parsed = HashMap::new();
    let mut args = args.iter().copied();
    while let Some(argument) = args.next() {
        let flag = match argument {
            "-i" => "--interface",
            "-a" => "--peer",
            "-p" => "--pin",
            "-d" => "--data-dir",
            "-t" => "--timeout",
            flag => flag,
        };
        if !allowed.contains(&flag) {
            return Err(format!("unexpected argument {argument}"));
        }
        let value = if flag == "--json" {
            ""
        } else {
            args.next()
                .filter(|value| {
                    !value.is_empty()
                        && !value.starts_with("--")
                        && !matches!(*value, "-i" | "-a" | "-p" | "-d" | "-t")
                })
                .ok_or_else(|| format!("missing value for {flag}"))?
        };
        if parsed.insert(flag, value).is_some() {
            return Err(format!("duplicate option {flag}"));
        }
    }
    Ok(parsed)
}

fn required<'a>(options: &Options<'a>, flag: &str) -> Result<&'a str, String> {
    options
        .get(flag)
        .copied()
        .ok_or_else(|| format!("missing {flag}"))
}

fn data_dir(options: &Options<'_>) -> Result<PathBuf, String> {
    linekin_core::data_directory(options.get("--data-dir").map(PathBuf::from))
}

fn endpoint(value: &str, interface: &str) -> Result<Ipv6Addr, String> {
    let (address, zone) = value.rsplit_once('%').unwrap_or((value, interface));
    if zone != interface {
        return Err("IPv6 zone must match --interface".into());
    }
    let address: Ipv6Addr = address.parse().map_err(|_| "invalid IPv6 address")?;
    if !address.is_unicast_link_local() {
        return Err("expected an IPv6 link-local address".into());
    }
    Ok(address)
}

fn role(value: &str) -> Result<Role, String> {
    match value {
        "supplier" => Ok(Role::Supplier),
        "receiver" => Ok(Role::Receiver),
        _ => Err("expected supplier or receiver".into()),
    }
}

fn request_id(id: SessionRequestId) -> String {
    let side = match id.wire.origin {
        Side::Dialer => "d",
        Side::Listener => "l",
    };
    format!("{}:{side}:{}", id.generation, id.wire.sequence)
}

fn command(handle: &SharingHandle, line: &str) -> Result<String, String> {
    let fields: Vec<_> = line.split_whitespace().collect();
    match fields.as_slice() {
        ["status"] => {
            let status = handle.status().map_err(|error| error.to_string())?;
            let request = status
                .request
                .map(|(id, role)| format!("{} {role:?}", request_id(id)));
            Ok(format!(
                "connected={} mode={:?} request={request:?} awaitingApproval={} restoring={} lastError={:?} rollbackError={:?}",
                status.connected, status.mode, status.awaiting_approval, status.restoring,
                status.last_error, status.rollback_error,
            ))
        }
        ["request", requested] => {
            let id = handle
                .request(role(requested)?)
                .map_err(|error| error.to_string())?;
            Ok(format!("request={}", request_id(id)))
        }
        ["approve", id, requested, decision] => {
            let status = handle.status().map_err(|error| error.to_string())?;
            let (current, current_role) = status.request.ok_or("no pending request")?;
            if request_id(current) != *id || current_role != role(requested)? {
                return Err("stale request ID or role".into());
            }
            let approved = match *decision {
                "yes" => true,
                "no" => false,
                _ => return Err("expected yes or no".into()),
            };
            handle
                .approve(current, current_role, approved)
                .map_err(|error| error.to_string())?;
            Ok("approval sent".into())
        }
        ["cancel", id] => {
            let status = handle.status().map_err(|error| error.to_string())?;
            let (current, _) = status.request.ok_or("no pending request")?;
            if request_id(current) != *id {
                return Err("stale request ID".into());
            }
            handle.cancel(current).map_err(|error| error.to_string())?;
            Ok("cancel sent".into())
        }
        _ => Err("unknown session command".into()),
    }
}

static STOP: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn stop_signal(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
fn install_signal_handlers() -> io::Result<()> {
    for signal in [libc::SIGINT, libc::SIGTERM] {
        if unsafe { libc::signal(signal, stop_signal as *const () as libc::sighandler_t) }
            == libc::SIG_ERR
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(not(unix))]
fn install_signal_handlers() -> io::Result<()> {
    Ok(())
}

fn run_session(
    handle: &SharingHandle,
    service: bool,
    allowed: Option<Role>,
    language: help::Language,
) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "READY")
        .and_then(|_| stdout.flush())
        .map_err(|error| error.to_string())?;
    let interval = Duration::from_millis(250);
    if service {
        let mut previous = None;
        let mut connected = false;
        while !STOP.load(Ordering::Relaxed) {
            let status = handle.status().map_err(|error| error.to_string())?;
            if connected != status.connected {
                connected = status.connected;
                eprintln!("connected={connected}");
            }
            if status.disconnected && !status.restoring && status.rollback_error.is_none() {
                eprintln!("Connection interrupted");
                break;
            }
            if let Some((id, role)) = status.request.filter(|_| status.awaiting_approval) {
                if previous != Some(id) {
                    previous = Some(id);
                    let approve = allowed == Some(role);
                    let result = handle.approve(id, role, approve);
                    eprintln!(
                        "request={} role={role:?} approve={approve} result={result:?}",
                        request_id(id)
                    );
                }
            }
            thread::sleep(interval);
        }
    } else {
        let (sender, receiver) = mpsc::sync_channel(1);
        thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        while !STOP.load(Ordering::Relaxed) {
            let line = match receiver.recv_timeout(interval) {
                Ok(line) => line.map_err(|error| error.to_string())?,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let status = handle.status().map_err(|error| error.to_string())?;
                    if status.disconnected && !status.restoring && status.rollback_error.is_none() {
                        writeln!(stdout, "Connection interrupted")
                            .and_then(|_| stdout.flush())
                            .map_err(|error| error.to_string())?;
                        break;
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            if line.trim() == "stop" {
                break;
            }
            if line.trim() == "help" {
                writeln!(stdout, "{}", help::session(language))
                    .and_then(|_| stdout.flush())
                    .map_err(|error| error.to_string())?;
                continue;
            }
            match command(handle, &line) {
                Ok(value) => writeln!(stdout, "OK {value}"),
                Err(error) => writeln!(stdout, "ERR {error}"),
            }
            .and_then(|_| stdout.flush())
            .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

fn confirm_pairing(code: &str) -> io::Result<bool> {
    eprintln!("Safety code: {code}");
    eprint!("Compare both devices, then type the matching six-digit code: ");
    io::stderr().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(input.trim() == code)
}

fn peer_command(action: &str, args: &[&str], language: help::Language) -> Result<(), String> {
    let service = action == "serve";
    let session = action == "start" || service;
    if service && !cfg!(target_os = "linux") {
        return Err("session serve requires Linux".into());
    }
    let mut allowed = vec!["--interface", "--peer", "--pin", "--local", "--data-dir"];
    if service {
        allowed.push("--allow");
    }
    let opts = options(args, &allowed)?;
    let directory = data_dir(&opts)?;
    let interface = required(&opts, "--interface")?;
    if action == "start" && !opts.contains_key("--peer") && !opts.contains_key("--pin") {
        if !io::stdin().is_terminal() {
            return Err("automatic start requires an interactive terminal".into());
        }
        install_signal_handlers().map_err(|error| error.to_string())?;
        let _owner = OwnerLock::acquire(&directory)?;
        let local = opts
            .get("--local")
            .map(|value| endpoint(value, interface))
            .transpose()?;
        return automatic::run(&directory, interface, local, language);
    }
    let peer = endpoint(required(&opts, "--peer")?, interface)?;
    let pin: CertificatePin = required(&opts, "--pin")?
        .parse()
        .map_err(|error: io::Error| error.to_string())?;
    let local = opts
        .get("--local")
        .map(|value| endpoint(value, interface))
        .transpose()?;
    let allowed_role = opts.get("--allow").map(|value| role(value)).transpose()?;
    if session {
        install_signal_handlers().map_err(|error| error.to_string())?;
    }
    let _owner = OwnerLock::acquire(&directory)?;
    if action != "pair"
        && !linekin_core::trust::contains(&directory, pin).map_err(|error| error.to_string())?
    {
        return Err("peer pin is not trusted; run pair first".into());
    }
    let local = loop {
        if STOP.load(Ordering::Relaxed) {
            return Ok(());
        }
        match linekin_core::interface_address(interface, local, Duration::from_secs(1)) {
            Ok(local) => break local,
            Err(_) if service => continue,
            Err(error) => return Err(error),
        }
    };
    if local == peer {
        return Err("peer address equals the local address".into());
    }
    let index = linekin_core::interface_index(interface)?;
    if session {
        let mut baseline = baseline::Baseline::default();
        let result = (|| -> Result<(), String> {
            baseline.select(interface)?;
            let identity = Arc::new(linekin_core::production_identity(&directory)?);
            if identity.pin() == pin {
                return Err("peer pin equals local identity".into());
            }
            linekin_core::discovery::ensure_responder(interface, local, identity.pin())
                .map_err(|error| error.to_string())?;
            let handle = SharingHandle::start(Config {
                local_profile: Some(pairing::device_profile(interface)?),
                local: SocketAddrV6::new(local, 0, 0, index).into(),
                expected_peer: peer.into(),
                connect_to: (identity.pin().to_string() < pin.to_string())
                    .then(|| SocketAddrV6::new(peer, SHARING_PORT, 0, index).into()),
                interface: interface.to_owned(),
                identity,
                trusted_pin: pin,
                trace: None,
            })
            .map_err(|error| error.to_string())?;
            let result = run_session(&handle, service, allowed_role, language);
            loop {
                match handle.stop() {
                    Ok(()) => break,
                    Err(SessionError::Stopped) => {
                        return result.and(Err(
                            "sharing worker stopped before rollback could be verified".into(),
                        ));
                    }
                    Err(error) => {
                        eprintln!("rollback retry: {error}");
                        thread::sleep(Duration::from_secs(1));
                    }
                }
            }
            result
        })();
        baseline.clear();
        return result;
    }

    let peer = SocketAddrV6::new(peer, pairing::PAIRING_PORT, 0, index);
    let result = if action == "pair" {
        pairing::pair_first_use(
            &directory,
            interface,
            local,
            peer,
            pin,
            Duration::from_secs(60),
            confirm_pairing,
        )?
    } else {
        pairing::pair_trusted(&directory, interface, local, peer, pin)?
    };
    println!("{}\t{}", result.info.name, result.pin);
    Ok(())
}

fn print_json(value: &impl serde::Serialize) -> Result<(), String> {
    println!(
        "{}",
        serde_json::to_string(value).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn run(args: &[String]) -> Result<(), String> {
    let (language, args) = help::parse_args(args)?;
    if args.is_empty()
        || args
            .last()
            .is_some_and(|arg| matches!(*arg, "--help" | "-h"))
    {
        let command = if args.is_empty() {
            &args[..]
        } else {
            &args[..args.len() - 1]
        };
        let topic = help::topic(command).ok_or("unknown command; run linekin --help")?;
        println!("{}", help::render(topic, language));
        return Ok(());
    }
    match args.as_slice() {
        ["version" | "--version" | "-V"] => println!("linekin {}", env!("CARGO_PKG_VERSION")),
        ["info", rest @ ..] | ["device", "info", rest @ ..] => {
            let opts = options(rest, &["--json"])?;
            let details = linekin_core::hardware::collect_system_details();
            if opts.contains_key("--json") {
                return print_json(&details);
            }
            println!(
                "{} · {} · {}",
                details.hostname.as_deref().unwrap_or("unknown"),
                details.os,
                details.architecture
            );
        }
        ["usb", "inspect", "--json"] => return print_json(&linekin_core::usb_inspect()?),
        ["links", rest @ ..] | ["interface", "list", rest @ ..] => {
            let opts = options(rest, &["--json"])?;
            let links = linekin_core::interface_list()?;
            if opts.contains_key("--json") {
                return print_json(&links);
            }
            for link in links {
                println!(
                    "{}\t{}\t{}",
                    link.name,
                    if link.active { "active" } else { "inactive" },
                    link.addresses.join(",")
                );
            }
        }
        ["pin", rest @ ..] | ["identity", "pin", rest @ ..] => {
            let directory = data_dir(&options(rest, &["--data-dir"])?)?;
            let _owner = OwnerLock::acquire(&directory)?;
            println!("{}", linekin_core::local_pin(&directory)?);
        }
        ["peers", rest @ ..] | ["trust", "list", rest @ ..] => {
            let directory = data_dir(&options(rest, &["--data-dir"])?)?;
            for pin in linekin_core::trust::list(&directory).map_err(|error| error.to_string())? {
                println!("{pin}");
            }
        }
        ["forget", pin, rest @ ..] | ["trust", "revoke", pin, rest @ ..] => {
            let directory = data_dir(&options(rest, &["--data-dir"])?)?;
            let pin = pin.parse().map_err(|error: io::Error| error.to_string())?;
            let _owner = OwnerLock::acquire(&directory)?;
            linekin_core::trust::forget(&directory, pin).map_err(|error| error.to_string())?;
            println!("trust removed");
        }
        ["scan" | "discover", rest @ ..] => {
            let opts = options(rest, &["--interface", "--timeout", "--json", "--data-dir"])?;
            let directory = data_dir(&opts)?;
            let interface = required(&opts, "--interface")?;
            let timeout: u64 = opts
                .get("--timeout")
                .copied()
                .unwrap_or("5")
                .parse()
                .map_err(|_| "invalid timeout")?;
            if !(1..=300).contains(&timeout) {
                return Err("timeout must be between 1 and 300 seconds".into());
            }
            let _owner = OwnerLock::acquire(&directory)?;
            let local = linekin_core::interface_address(interface, None, Duration::ZERO)?;
            let peers = pairing::discover_peers(
                &directory,
                interface,
                local,
                Duration::from_secs(timeout),
            )?;
            if opts.contains_key("--json") {
                let peers: Vec<_> = peers
                    .iter()
                    .map(|peer| {
                        serde_json::json!({
                            "address": format!("{}%{interface}", peer.address.ip()),
                            "port": peer.address.port(),
                            "pin": peer.pin.to_string(),
                            "trusted": peer.trusted,
                        })
                    })
                    .collect();
                return print_json(&peers);
            }
            for peer in peers {
                println!(
                    "{}%{interface}\t{}\t{}",
                    peer.address.ip(),
                    peer.pin,
                    if peer.trusted { "trusted" } else { "untrusted" }
                );
            }
        }
        [action @ ("pair" | "connect" | "start" | "serve"), rest @ ..]
        | ["session", action @ ("start" | "serve"), rest @ ..] => {
            return peer_command(action, rest, language);
        }
        _ => return Err("unknown command; run linekin --help".into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("linekin: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{options, run};

    #[test]
    fn short_and_long_options_share_the_same_keys() {
        let allowed = ["--interface", "--peer", "--pin", "--data-dir", "--timeout"];
        let short = [
            "-i", "en4", "--peer", "fe80::2", "-p", "peer-pin", "-d", "/tmp/lk", "-t", "2",
        ];
        let long = [
            "--interface",
            "en4",
            "-a",
            "fe80::2",
            "--pin",
            "peer-pin",
            "--data-dir",
            "/tmp/lk",
            "--timeout",
            "2",
        ];
        assert_eq!(options(&short, &allowed), options(&long, &allowed));
        for flag in allowed {
            assert!(options(&long, &allowed).unwrap().contains_key(flag));
        }
    }

    #[test]
    fn mixed_duplicate_flags_and_missing_values_are_rejected() {
        for args in [
            ["-i", "en4", "--interface", "en3"],
            ["--interface", "en4", "-i", "en3"],
        ] {
            assert_eq!(
                options(&args, &["--interface"]).unwrap_err(),
                "duplicate option --interface"
            );
        }
        for args in [&["-i"][..], &["-i", "-t", "5"][..]] {
            assert_eq!(
                options(args, &["--interface", "--timeout"]).unwrap_err(),
                "missing value for --interface"
            );
        }
    }

    #[test]
    fn command_aliases_share_validation() {
        for (new, old, error) in [
            (
                "links --invalid",
                "interface list --invalid",
                "unexpected argument --invalid",
            ),
            (
                "info --invalid",
                "device info --invalid",
                "unexpected argument --invalid",
            ),
            (
                "pin -d",
                "identity pin --data-dir",
                "missing value for --data-dir",
            ),
            (
                "peers -d",
                "trust list --data-dir",
                "missing value for --data-dir",
            ),
            (
                "forget invalid",
                "trust revoke invalid",
                "expected a 64-digit hexadecimal SHA-256 certificate pin",
            ),
            ("scan -t 5", "discover --timeout 5", "missing --interface"),
            (
                "start -i en4",
                "session start --interface en4",
                "automatic start requires an interactive terminal",
            ),
            (
                "serve -i en4 -a",
                "session serve --interface en4 --peer",
                "missing value for --peer",
            ),
        ] {
            if !cfg!(target_os = "linux") && new.starts_with("serve ") {
                continue;
            }
            for command in [new, old] {
                let args = command
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                assert_eq!(run(&args).unwrap_err(), error, "{command}");
            }
        }
    }
}
