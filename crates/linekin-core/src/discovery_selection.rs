//! Resolve ambiguous Apple NCM functions without claiming a TAP or moving
//! the process-wide discovery responder. Replies are hints, never TLS proof.
use crate::{interface_list, trust, InterfaceInfo};
use link_core::{
    discovery::{discover, DISCOVERY_PORT},
    pairing::CertificatePin,
};
use std::{
    net::{Ipv6Addr, SocketAddrV6},
    path::Path,
    time::Duration,
};
use usb_transport::Backend;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Candidate {
    name: String,
    index: u32,
    local: Ipv6Addr,
}

fn candidates(links: &[InterfaceInfo]) -> Option<Vec<Candidate>> {
    let taps: Vec<_> = links
        .iter()
        .filter(|l| l.userspace_tap && l.active)
        .collect();
    if taps.len() != 2 {
        return None;
    }
    taps.into_iter()
        .map(|link| {
            if link.backend != Some(Backend::AppleNcm) {
                return None;
            }
            let local = link
                .addresses
                .iter()
                .filter_map(|s| s.split(['/', '%']).next()?.parse::<Ipv6Addr>().ok())
                .find(Ipv6Addr::is_unicast_link_local)?;
            Some(Candidate {
                name: link.name.clone(),
                index: link.tap_index?,
                local,
            })
        })
        .collect()
}

fn unique<T: Eq>(answers: &[Vec<T>], trusted: &[T]) -> Option<usize> {
    let mut replies = answers
        .iter()
        .enumerate()
        .flat_map(|(i, pins)| pins.iter().map(move |p| (i, p)));
    let (i, pin) = replies.next()?;
    (replies.next().is_none() && trusted.contains(pin)).then_some(i)
}

/// Query both scopes concurrently using ephemeral ports, without publishing
/// either local identity. Only a single known announcement can break a tie.
pub fn trusted_apple_link(directory: &Path) -> Result<Option<(String, u32)>, String> {
    let trusted = trust::list(directory).map_err(|e| e.to_string())?;
    if trusted.is_empty() {
        return Ok(None);
    }
    let Some(links) = candidates(&interface_list()?) else {
        return Ok(None);
    };
    let answers = std::thread::scope(|scope| {
        let workers: Vec<_> = links
            .iter()
            .map(|link| {
                scope.spawn(move || {
                    let source = SocketAddrV6::new(link.local, 0, 0, link.index);
                    discover(source, DISCOVERY_PORT, Duration::from_millis(1600)).map(|peers| {
                        peers
                            .into_iter()
                            .map(|p| p.pin)
                            .collect::<Vec<CertificatePin>>()
                    })
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().ok()?.ok())
            .collect::<Option<Vec<_>>>()
    });
    let Some(i) = answers.and_then(|a| unique(&a, &trusted)) else {
        return Ok(None);
    };
    if candidates(&interface_list()?).as_ref() != Some(&links) {
        return Ok(None);
    }
    Ok(Some((links[i].name.clone(), links[i].index)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_exactly_one_known_reply_across_all_scopes() {
        assert_eq!(unique(&[vec![1], vec![]], &[1]), Some(0));
        assert_eq!(unique(&[vec![], vec![2]], &[1, 2]), Some(1));
        for replies in [
            [vec![], vec![]],
            [vec![3], vec![]],
            [vec![1], vec![1]],
            [vec![1], vec![2]],
            [vec![1, 2], vec![]],
            [vec![1], vec![3]],
        ] {
            assert_eq!(unique(&replies, &[1, 2]), None);
        }
    }
    #[test]
    fn requires_two_live_apple_generations() {
        let tap = |i: u32| InterfaceInfo {
            name: format!("lk-ncm{i}"),
            active: true,
            addresses: vec!["fe80::1/64".into()],
            userspace_tap: true,
            nm_managed: None,
            backend: Some(Backend::AppleNcm),
            link_state: Some(true),
            tap_index: Some(i + 10),
        };
        let mut links = [tap(0), tap(2)];
        let initial = candidates(&links).unwrap();
        links[0].tap_index = Some(32);
        assert_ne!(initial, candidates(&links).unwrap());
        links[0].backend = Some(Backend::UsbBulk);
        assert!(candidates(&links).is_none());
        links[0] = tap(0);
        links[1].active = false;
        assert!(candidates(&links).is_none());
    }
}
