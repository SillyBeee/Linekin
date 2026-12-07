//! Authenticated peer pairing and local connection modes.

pub mod discovery;
pub mod pairing;
mod pairing_tls;
pub mod sharing;
pub mod sharing_transport;

#[derive(Debug, Default, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Disconnected,
    Pairing,
    Paired(Mode),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Direct,
    LocalShares,
    PeerShares,
}

impl Connection {
    pub fn begin_pairing(&mut self) -> bool {
        if *self != Self::Disconnected {
            return false;
        }
        *self = Self::Pairing;
        true
    }

    /// Call after the pairing transport confirms the peer's identity.
    pub fn confirm_pairing(&mut self) -> bool {
        if *self != Self::Pairing {
            return false;
        }
        *self = Self::Paired(Mode::Direct);
        true
    }

    /// Record a mode after the platform backend successfully applies it.
    pub fn record_mode(&mut self, mode: Mode) -> bool {
        let Self::Paired(current) = self else {
            return false;
        };
        *current = mode;
        true
    }

    pub fn disconnect(&mut self) {
        *self = Self::Disconnected;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_changes_require_confirmed_pairing() {
        let mut connection = Connection::default();
        assert!(!connection.confirm_pairing());
        assert!(!connection.record_mode(Mode::LocalShares));
        assert!(connection.begin_pairing());
        assert!(!connection.record_mode(Mode::PeerShares));
        assert!(connection.confirm_pairing());
        assert_eq!(connection, Connection::Paired(Mode::Direct));
        assert!(connection.record_mode(Mode::LocalShares));
        assert!(connection.record_mode(Mode::PeerShares));
        connection.disconnect();
        assert_eq!(connection, Connection::Disconnected);
    }
}
