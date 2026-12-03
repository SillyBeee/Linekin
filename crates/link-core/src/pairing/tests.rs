use super::*;

const LOOPBACK: SocketAddr = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);
const TIMEOUT: Duration = Duration::from_secs(3);

fn info(name: &str) -> DeviceInfo {
    DeviceInfo {
        name: name.into(),
        platform: "test OS".into(),
    }
}

fn identities() -> (PairingIdentity, PairingIdentity) {
    (
        PairingIdentity::generate().unwrap(),
        PairingIdentity::generate().unwrap(),
    )
}

#[test]
fn pin_round_trips_and_rejects_short_or_invalid_input() {
    let (identity, other) = identities();
    let pin = identity.pin();
    assert_ne!(pin, other.pin());
    assert_eq!(pin.to_string().len(), 64);
    assert_eq!(pin.to_string().parse::<CertificatePin>().unwrap(), pin);
    assert_eq!(
        pin.to_string()
            .to_uppercase()
            .parse::<CertificatePin>()
            .unwrap(),
        pin
    );
    assert!(pin.to_string()[..63].parse::<CertificatePin>().is_err());
    assert!("x".repeat(64).parse::<CertificatePin>().is_err());
}

#[test]
fn both_pinned_peers_exchange_device_info() {
    let (client, server) = identities();
    let (client_pin, server_pin) = (client.pin(), server.pin());
    let listener = PairingListener::bind(LOOPBACK, LOOPBACK.ip()).unwrap();
    let addr = listener.local_addr();
    let server_thread =
        thread::spawn(move || listener.accept(TIMEOUT, &server, client_pin, &info("接收端")));
    let authenticated_server = pair_connect(
        LOOPBACK,
        addr,
        TIMEOUT,
        &client,
        server_pin,
        &info("sender"),
    )
    .unwrap();
    let authenticated_client = server_thread.join().unwrap().unwrap();
    assert_eq!(
        authenticated_server,
        AuthenticatedPeer {
            pin: server_pin,
            info: info("接收端"),
            endpoint: addr
        }
    );
    assert_eq!(authenticated_client.pin, client_pin);
    assert_eq!(authenticated_client.info, info("sender"));
    assert_eq!(authenticated_client.endpoint.ip(), LOOPBACK.ip());
}

#[test]
fn incorrect_pin_on_either_side_prevents_pairing() {
    for client_checks_wrong_pin in [true, false] {
        let (client, server) = identities();
        let wrong = PairingIdentity::generate().unwrap().pin();
        let expected_server = if client_checks_wrong_pin {
            wrong
        } else {
            server.pin()
        };
        let expected_client = if client_checks_wrong_pin {
            client.pin()
        } else {
            wrong
        };
        let listener = PairingListener::bind(LOOPBACK, LOOPBACK.ip()).unwrap();
        let addr = listener.local_addr();
        let server_thread = thread::spawn(move || {
            listener.accept(TIMEOUT, &server, expected_client, &info("receiver"))
        });
        let client_result = pair_connect(
            LOOPBACK,
            addr,
            TIMEOUT,
            &client,
            expected_server,
            &info("sender"),
        );
        let server_result = server_thread.join().unwrap();
        let checker = if client_checks_wrong_pin {
            &client_result
        } else {
            &server_result
        };
        assert_eq!(
            checker.as_ref().unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(client_result.is_err());
        assert!(server_result.is_err());
    }
}

#[test]
fn listener_drops_connections_from_other_peer_ips() {
    let (client, server) = identities();
    let listener = PairingListener::bind(LOOPBACK, "127.0.0.2".parse().unwrap()).unwrap();
    let _unscoped = TcpStream::connect(listener.local_addr()).unwrap();
    let err = listener
        .accept(
            Duration::from_millis(100),
            &server,
            client.pin(),
            &info("receiver"),
        )
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn listener_times_out_waiting_for_a_tls_handshake() {
    let (client, server) = identities();
    let listener = PairingListener::bind(LOOPBACK, LOOPBACK.ip()).unwrap();
    let _silent_client = TcpStream::connect(listener.local_addr()).unwrap();
    let err = listener
        .accept(
            Duration::from_millis(100),
            &server,
            client.pin(),
            &info("receiver"),
        )
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn dialer_times_out_waiting_for_tls_even_after_tcp_connects() {
    let (client, server) = identities();
    let listener = TcpListener::bind(LOOPBACK).unwrap();
    let addr = listener.local_addr().unwrap();
    let (finished, wait) = std::sync::mpsc::channel();
    let silent_server = thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        wait.recv_timeout(TIMEOUT).unwrap();
    });
    let result = pair_connect(
        LOOPBACK,
        addr,
        Duration::from_millis(100),
        &client,
        server.pin(),
        &info("sender"),
    );
    finished.send(()).unwrap();
    silent_server.join().unwrap();
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
}

#[test]
fn invalid_scope_and_metadata_are_rejected() {
    for addr in ["0.0.0.0:0", "[::]:0", "[fe80::1]:0", "[::ffff:127.0.0.1]:0"] {
        assert!(PairingListener::bind(addr.parse().unwrap(), LOOPBACK.ip()).is_err());
    }
    assert!(!peer_matches(
        "[fe80::1%2]:1".parse().unwrap(),
        "fe80::2".parse().unwrap(),
        "[fe80::2%3]:1".parse().unwrap()
    ));
    assert!(peer_matches(
        "[fe80::1%2]:1".parse().unwrap(),
        "fe80::2".parse().unwrap(),
        "[fe80::2%2]:1".parse().unwrap()
    ));
    for bad_frame in [
        &[0, 0][..],
        &[1, 1],
        &[0, 1, 0xff],
        &[0, 1, b'\n'],
        &[0, 2, b'a'],
    ] {
        assert!(read_info(&mut &bad_frame[..]).is_err());
    }
    let (client, server) = identities();
    let addr = SocketAddr::new(LOOPBACK.ip(), 9);
    for err in [
        pair_connect(
            LOOPBACK,
            addr,
            Duration::ZERO,
            &client,
            server.pin(),
            &info("sender"),
        ),
        pair_connect(
            LOOPBACK,
            addr,
            TIMEOUT,
            &client,
            client.pin(),
            &info("sender"),
        ),
        pair_connect(
            LOOPBACK,
            addr,
            TIMEOUT,
            &client,
            server.pin(),
            &info(&"x".repeat(257)),
        ),
    ] {
        assert_eq!(err.unwrap_err().kind(), io::ErrorKind::InvalidInput);
    }
}
