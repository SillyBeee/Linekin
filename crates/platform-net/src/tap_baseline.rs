//! A selected TAP's IPv4LL profile lives underneath temporary sharing profiles.
use super::*;

#[derive(Default)]
pub struct TapBaseline {
    lease: Option<Lease>,
}

struct Lease {
    interface: String,
    index: u32,
    restore_unmanaged: bool,
    originally_managed: bool,
    detached: bool,
    session: Option<NetworkSession>,
    ready: bool,
}

impl TapBaseline {
    pub fn matches(&self, name: &str, index: u32) -> bool {
        self.lease
            .as_ref()
            .is_some_and(|l| l.ready && l.interface == name && l.index == index)
    }

    pub fn clear(&mut self, nm: &LinuxNetworkManager) -> Result<(), NetworkError> {
        self.clear_with(nm, wait_for_original_addresses)
    }

    fn clear_with(
        &mut self,
        nm: &LinuxNetworkManager,
        verify_addresses: fn(&NetworkSession) -> Result<(), NetworkError>,
    ) -> Result<(), NetworkError> {
        let Some(lease) = self.lease.as_mut() else {
            return Ok(());
        };
        lease.ready = false;
        if let Some(session) = lease.session.as_mut() {
            if !lease.detached
                && session.owns_profile
                && !session.uuid.is_empty()
                && session.check_device().is_ok()
                && nm.active(&lease.interface)?.as_ref() == Some(&session.uuid)
            {
                // Deactivating this Jammy profile would flush both address families.
                // Reuse our UUID to remove IPv4 first, let NM recreate the exact
                // EUI-64 link-local, then detach NM before deleting the profile.
                let activate = [
                    "connection",
                    "up",
                    "uuid",
                    &session.uuid,
                    "ifname",
                    &lease.interface,
                ];
                (nm.run)(&[
                    "connection",
                    "modify",
                    "--temporary",
                    "uuid",
                    &session.uuid,
                    "ipv4.method",
                    "disabled",
                    "ipv4.may-fail",
                    "yes",
                    "ipv6.method",
                    "link-local",
                    "ipv6.addr-gen-mode",
                    "eui64",
                    "ipv6.never-default",
                    "yes",
                    "ipv6.may-fail",
                    "no",
                ])?;
                session.check_device()?;
                if nm.active(&lease.interface)?.as_ref() != Some(&session.uuid) {
                    return Err(NetworkError::Conflict(lease.interface.clone()));
                }
                (nm.run)(&activate)?;
                verify_addresses(session)?;
                if nm.active(&lease.interface)?.as_ref() != Some(&session.uuid) {
                    return Err(NetworkError::Conflict(lease.interface.clone()));
                }
                session.check_device()?;
                (nm.run)(&["device", "set", &lease.interface, "managed", "no"])?;
                lease.detached = true;
            }
            if lease.detached && session.check_device().is_ok() {
                wait_until_unmanaged(nm, session)?;
                verify_addresses(session)?;
                lease.restore_unmanaged = false;
            }
            match session.rollback() {
                // The old UUID is gone. Another profile or interface owns this name now.
                Err(NetworkError::Conflict(_)) if !session.owns_profile => {
                    self.lease = None;
                    return Ok(());
                }
                result => result?,
            }
        }
        if lease.restore_unmanaged
            && (nm.resolve_device)(&lease.interface).ok() == Some(Device::Tap(lease.index))
            && nm.active(&lease.interface)?.is_none()
        {
            (nm.run)(&["device", "set", &lease.interface, "managed", "no"])?;
        }
        if lease.originally_managed
            && lease.detached
            && (nm.resolve_device)(&lease.interface).ok() == Some(Device::Tap(lease.index))
            && nm.active(&lease.interface)?.is_none()
        {
            (nm.run)(&["device", "set", &lease.interface, "managed", "yes"])?;
        }
        self.lease = None;
        Ok(())
    }

    /// Run only after selection. A healthy user-managed profile remains the baseline.
    pub fn select(
        &mut self,
        nm: &LinuxNetworkManager,
        name: &str,
        index: u32,
    ) -> Result<(), NetworkError> {
        linux_only()?;
        let expected = Device::Tap(index);
        if (nm.resolve_device)(name)? != expected {
            return Err(NetworkError::Conflict(name.into()));
        }
        if self.matches(name, index) {
            return Ok(());
        }
        self.clear(nm)?;
        let addresses = kernel_addresses(name)?;
        if nm.active(name)?.is_some()
            || addresses.iter().any(|a| {
                a.split('/')
                    .next()
                    .is_some_and(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok())
            })
        {
            return Ok(());
        }
        let ipv6 = link_local_address(addresses.join("\n"))
            .ok_or_else(|| NetworkError::Unavailable(format!("{name} 等待 IPv6 链路本地地址")))?;
        let state = (nm.run)(&["-g", "GENERAL.STATE", "device", "show", name])?;
        let unmanaged = match state.split_whitespace().next() {
            Some("10") => true,
            Some("30") => false,
            _ => return Err(NetworkError::Unavailable(name.into())),
        };
        // Only claim a configuration we can reproduce exactly on release.
        let mac = fs::read_to_string(PathBuf::from("/sys/class/net").join(name).join("address"))?;
        if addresses.len() != 1 || !eui64_matches(&mac, &ipv6) {
            return Err(NetworkError::Unavailable(format!(
                "{name} 的现有 IPv6 配置需保留"
            )));
        }
        self.lease = Some(Lease {
            interface: name.into(),
            index,
            restore_unmanaged: false,
            originally_managed: !unmanaged,
            detached: false,
            session: None,
            ready: false,
        });
        let lease = self.lease.as_mut().unwrap();
        let result = (|| {
            if (nm.resolve_device)(name)? != expected {
                return Err(NetworkError::Conflict(name.into()));
            }
            if unmanaged {
                (nm.run)(&["device", "set", name, "managed", "yes"])?;
                lease.restore_unmanaged = true;
                wait_for_managed(nm, name, &expected, std::time::Duration::from_millis(100))?;
            }
            let mut session = nm.begin(name)?;
            session.external_ipv6 = true;
            if session.device != expected
                || session.original.is_some()
                || session.link_local != ipv6
            {
                return Err(NetworkError::Conflict(name.into()));
            }
            lease.session.insert(session).apply(NetworkMode::Direct)?;
            lease.ready = true;
            Ok(())
        })();
        if let Err(apply) = result {
            return match self.clear(nm) {
                Ok(()) => Err(apply),
                Err(rollback) => Err(NetworkError::ApplyAndRollback {
                    apply: Box::new(apply),
                    rollback: Box::new(rollback),
                }),
            };
        }
        Ok(())
    }
}

fn wait_for_original_addresses(session: &NetworkSession) -> Result<(), NetworkError> {
    for _ in 0..30 {
        session.check_device()?;
        if kernel_addresses(&session.interface)? == [session.link_local.as_str()] {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(NetworkError::Unavailable(format!(
        "{} 等待恢复原 IPv6 {}",
        session.interface, session.link_local
    )))
}

fn wait_until_unmanaged(
    nm: &LinuxNetworkManager,
    session: &NetworkSession,
) -> Result<(), NetworkError> {
    for _ in 0..30 {
        session.check_device()?;
        if (nm.run)(&["-g", "GENERAL.STATE", "device", "show", &session.interface])?
            .split_whitespace()
            .next()
            == Some("10")
        {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(NetworkError::Unavailable(format!(
        "{} 等待交还接口",
        session.interface
    )))
}

fn wait_for_managed(
    nm: &LinuxNetworkManager,
    name: &str,
    expected: &Device,
    interval: std::time::Duration,
) -> Result<(), NetworkError> {
    for attempt in 0..=30 {
        if &(nm.resolve_device)(name)? != expected {
            return Err(NetworkError::Conflict(name.into()));
        }
        let state = (nm.run)(&["-g", "GENERAL.STATE", "device", "show", name])?;
        match state.split_whitespace().next() {
            Some("30") => return Ok(()),
            Some("10" | "20") if attempt < 30 => std::thread::sleep(interval),
            _ => {
                return Err(NetworkError::Unavailable(format!(
                    "{name} 切换托管状态后为 {}",
                    state.trim()
                )))
            }
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    const TAP: &str = "lk-ncm0";

    fn baseline() -> TapBaseline {
        TapBaseline {
            lease: Some(Lease {
                interface: TAP.into(),
                index: 17,
                restore_unmanaged: true,
                originally_managed: false,
                detached: false,
                session: None,
                ready: true,
            }),
        }
    }

    #[test]
    fn waits_for_asynchronous_managed_transition() {
        std::thread_local! { static STATES: std::cell::RefCell<Vec<&'static str>> = const { std::cell::RefCell::new(Vec::new()) }; }
        STATES.with_borrow_mut(|s| s.extend(["30", "20", "10"]));
        let nm = LinuxNetworkManager {
            run: |_| Ok(STATES.with_borrow_mut(|s| s.pop().unwrap().into())),
            resolve_device: |_| Ok(Device::Tap(17)),
        };
        wait_for_managed(&nm, TAP, &Device::Tap(17), std::time::Duration::ZERO).unwrap();
        assert!(STATES.with_borrow(|s| s.is_empty()));
    }

    #[test]
    fn detach_preserves_only_original_ipv6_before_profile_deletion() {
        std::thread_local! { static EVENTS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) }; }
        let nm = LinuxNetworkManager {
            resolve_device: |_| Ok(Device::Tap(17)),
            run: |args| {
                EVENTS.with_borrow_mut(|events| {
                    let detached = events.iter().any(|e| e == "device set lk-ncm0 managed no");
                    events.push(args.join(" "));
                    Ok(match args {
                        ["-t", .., "--active"] if !detached => "own:lk-ncm0",
                        ["-g", "GENERAL.STATE", ..] => "10",
                        ["-g", "UUID", ..] => "own",
                        _ => "",
                    }
                    .into())
                })
            },
        };
        let mut baseline = baseline();
        baseline.lease.as_mut().unwrap().session = Some(NetworkSession {
            manager: nm,
            interface: TAP.into(),
            device: Device::Tap(17),
            tap_eui64: true,
            external_ipv6: true,
            original: None,
            link_local: "fe80::42/64".into(),
            name: "test".into(),
            uuid: "own".into(),
            owns_profile: true,
            mode: Some(NetworkMode::Direct),
        });
        baseline
            .clear_with(&nm, |_| {
                EVENTS.with_borrow_mut(|events| events.push("verify IPv6 only".into()));
                Ok(())
            })
            .unwrap();
        let steps = EVENTS.with_borrow(|events| {
            events
                .iter()
                .filter(|e| !e.starts_with('-'))
                .cloned()
                .collect::<Vec<_>>()
        });
        assert!(steps[0].contains("ipv4.method disabled"));
        assert!(steps[0].contains("ipv6.method link-local"));
        assert_eq!(
            steps[1..],
            [
                "connection up uuid own ifname lk-ncm0",
                "verify IPv6 only",
                "device set lk-ncm0 managed no",
                "verify IPv6 only",
                "connection delete uuid own"
            ]
        );
    }

    #[test]
    fn matches_only_selected_tap_generation() {
        let baseline = baseline();
        assert!(baseline.matches(TAP, 17));
        assert!(!baseline.matches(TAP, 18));
        assert!(!baseline.matches("lk-ncm2", 17));
    }

    #[test]
    fn cleanup_of_replaced_tap_does_not_change_its_network_settings() {
        let nm = LinuxNetworkManager {
            run: |_| panic!("must not change a replacement"),
            resolve_device: |_| Ok(Device::Tap(18)),
        };
        let mut baseline = baseline();
        baseline.clear(&nm).unwrap();
        assert!(baseline.lease.is_none());
    }

    #[test]
    fn external_profile_keeps_management_when_baseline_is_released() {
        let nm = LinuxNetworkManager {
            run: |args| {
                assert_eq!(
                    args,
                    [
                        "-t",
                        "-e",
                        "no",
                        "-f",
                        "UUID,DEVICE",
                        "connection",
                        "show",
                        "--active"
                    ]
                );
                Ok("external:lk-ncm0".into())
            },
            resolve_device: |_| Ok(Device::Tap(17)),
        };
        let mut baseline = baseline();
        baseline.clear(&nm).unwrap();
        assert!(baseline.lease.is_none());
    }

    #[test]
    fn cleanup_failure_retains_ownership_for_retry() {
        let nm = LinuxNetworkManager {
            run: |args| {
                if args.first() == Some(&"device") {
                    Err(NetworkError::Unavailable(TAP.into()))
                } else {
                    Ok(String::new())
                }
            },
            resolve_device: |_| Ok(Device::Tap(17)),
        };
        let mut baseline = baseline();
        assert!(baseline.clear(&nm).is_err());
        assert!(baseline.lease.unwrap().restore_unmanaged);
    }
}
