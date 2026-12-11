use super::*;
use std::path::Path;

type Input = Arc<Mutex<mpsc::Receiver<io::Result<String>>>>;

fn read_line(input: &Input) -> Result<Option<String>, String> {
    loop {
        if STOP.load(Ordering::Relaxed) {
            return Ok(None);
        }
        match input
            .lock()
            .map_err(|e| e.to_string())?
            .recv_timeout(Duration::from_millis(250))
        {
            Ok(Ok(line)) => return Ok(Some(line)),
            Ok(Err(error)) => return Err(error.to_string()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
        }
    }
}

fn select(candidates: &[pairing::PeerCandidate]) -> Option<usize> {
    let trusted: Vec<_> = candidates
        .iter()
        .enumerate()
        .filter(|(_, peer)| peer.trusted)
        .collect();
    if trusted.len() == 1 {
        Some(trusted[0].0)
    } else {
        None
    }
}

fn stop(handle: &SharingHandle) -> Result<(), String> {
    loop {
        match handle.stop() {
            Ok(()) => return Ok(()),
            Err(SessionError::Stopped) => {
                return Err("sharing worker stopped before rollback could be verified".into())
            }
            Err(error) => {
                eprintln!("rollback retry: {error}");
                thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

pub fn run(
    directory: &Path,
    interface: &str,
    local_address: Option<Ipv6Addr>,
    language: help::Language,
) -> Result<(), String> {
    let mut baseline = baseline::Baseline::default();
    let result = run_with_baseline(directory, interface, local_address, language, &mut baseline);
    baseline.clear();
    result
}

fn run_with_baseline(
    directory: &Path,
    interface: &str,
    local_address: Option<Ipv6Addr>,
    language: help::Language,
    baseline: &mut baseline::Baseline,
) -> Result<(), String> {
    let (sender, receiver) = mpsc::sync_channel(1);
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let input = Arc::new(Mutex::new(receiver));
    let mut preferred = None;
    loop {
        if STOP.load(Ordering::Relaxed) {
            return Ok(());
        }
        match input.lock().map_err(|error| error.to_string())?.try_recv() {
            Ok(Ok(line)) if line.trim() == "stop" => return Ok(()),
            Ok(Ok(_)) => eprintln!("Waiting for a peer; type stop to exit"),
            Ok(Err(error)) => return Err(error.to_string()),
            Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let local =
            match linekin_core::interface_address(interface, local_address, Duration::from_secs(1))
            {
                Ok(ip) => ip,
                Err(error) => {
                    eprintln!("Waiting for {interface}: {error}");
                    thread::sleep(Duration::from_secs(1));
                    continue;
                }
            };
        if let Err(error) = baseline.select(interface) {
            eprintln!("IPv4 baseline unavailable: {error}");
            thread::sleep(Duration::from_secs(1));
            continue;
        }
        let candidates =
            match pairing::discover_peers(directory, interface, local, Duration::from_secs(3)) {
                Ok(peers) => peers,
                Err(error) => {
                    eprintln!("Discovery failed: {error}");
                    thread::sleep(Duration::from_secs(1));
                    continue;
                }
            };
        let selected = if let Some(pin) = preferred {
            candidates
                .iter()
                .find(|peer| peer.trusted && peer.pin == pin)
                .cloned()
        } else if let Some(index) = select(&candidates) {
            Some(candidates[index].clone())
        } else if candidates.is_empty() {
            eprintln!("Waiting for a peer on {interface}...");
            None
        } else {
            eprintln!("Select a peer (number), or type stop:");
            for (index, peer) in candidates.iter().enumerate() {
                eprintln!(
                    "  {}  {}%{}  {}  {}",
                    index + 1,
                    peer.address.ip(),
                    interface,
                    peer.pin,
                    if peer.trusted { "trusted" } else { "new" }
                );
            }
            match read_line(&input)? {
                None => return Ok(()),
                Some(line) if line.trim() == "stop" => return Ok(()),
                Some(line) => match line
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|n| candidates.get(n))
                {
                    Some(peer) => Some(peer.clone()),
                    None => {
                        eprintln!("Invalid selection");
                        None
                    }
                },
            }
        };
        let Some(peer) = selected else { continue };
        let pairing_result = if peer.trusted {
            pairing::pair_trusted(directory, interface, local, peer.address, peer.pin)
        } else {
            let input = input.clone();
            pairing::pair_first_use(
                directory,
                interface,
                local,
                peer.address,
                peer.pin,
                Duration::from_secs(60),
                move |code| {
                    eprintln!("Safety code: {code}");
                    eprint!("Compare both devices, then type the matching six-digit code: ");
                    io::stderr().flush()?;
                    Ok(read_line(&input)
                        .map_err(io::Error::other)?
                        .is_some_and(|line| line.trim() == code))
                },
            )
        };
        match pairing_result {
            Ok(profile) => eprintln!("Connected to {} ({})", profile.info.name, profile.pin),
            Err(error) => {
                eprintln!("Pairing failed: {error}");
                thread::sleep(Duration::from_secs(1));
                continue;
            }
        }
        preferred = Some(peer.pin);
        let index = linekin_core::interface_index(interface)?;
        let identity = Arc::new(linekin_core::production_identity(directory)?);
        let config = Config {
            local_profile: Some(pairing::device_profile(interface)?),
            local: SocketAddrV6::new(local, 0, 0, index).into(),
            expected_peer: (*peer.address.ip()).into(),
            connect_to: (identity.pin().to_string() < peer.pin.to_string())
                .then(|| SocketAddrV6::new(*peer.address.ip(), SHARING_PORT, 0, index).into()),
            interface: interface.into(),
            identity,
            trusted_pin: peer.pin,
            trace: None,
        };
        let handle = match SharingHandle::start(config) {
            Ok(handle) => handle,
            Err(error) => {
                eprintln!("Session failed: {error}");
                continue;
            }
        };
        println!("READY");
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut connected = false;
        let mut disconnected_since = None;
        loop {
            if STOP.load(Ordering::Relaxed) {
                stop(&handle)?;
                return Ok(());
            }
            let status = handle.status().map_err(|e| e.to_string())?;
            if status.connected {
                if !connected {
                    eprintln!("Session connected");
                }
                connected = true;
                disconnected_since = None;
            } else {
                let since = disconnected_since.get_or_insert_with(std::time::Instant::now);
                if status.disconnected && !status.restoring && status.rollback_error.is_none() {
                    eprintln!("Connection interrupted");
                    stop(&handle)?;
                    return Ok(());
                }
                if !connected
                    && status.last_connected_at.is_none()
                    && since.elapsed() >= Duration::from_secs(15)
                    && !status.restoring
                    && status.rollback_error.is_none()
                {
                    eprintln!("Disconnected; rediscovering trusted peer");
                    stop(&handle)?;
                    break;
                }
            }
            match input
                .lock()
                .map_err(|e| e.to_string())?
                .recv_timeout(Duration::from_millis(250))
            {
                Ok(Ok(line)) if line.trim() == "stop" => {
                    stop(&handle)?;
                    return Ok(());
                }
                Ok(Ok(line)) if line.trim() == "help" => println!("{}", help::session(language)),
                Ok(Ok(line)) => match command(&handle, &line) {
                    Ok(value) => println!("OK {value}"),
                    Err(error) => println!("ERR {error}"),
                },
                Ok(Err(error)) => {
                    stop(&handle)?;
                    return Err(error.to_string());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    stop(&handle)?;
                    return Ok(());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            io::stdout().flush().map_err(|e| e.to_string())?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn peer(trusted: bool) -> pairing::PeerCandidate {
        let pin = link_core::pairing::PairingIdentity::generate()
            .unwrap()
            .pin();
        pairing::PeerCandidate {
            address: SocketAddrV6::new("fe80::1".parse().unwrap(), 42791, 0, 1),
            pin,
            trusted,
        }
    }
    #[test]
    fn selects_only_a_unique_trusted_peer() {
        assert_eq!(select(&[]), None);
        assert_eq!(select(&[peer(false)]), None);
        assert_eq!(select(&[peer(false), peer(true)]), Some(1));
        assert_eq!(select(&[peer(true), peer(true)]), None);
    }
}
