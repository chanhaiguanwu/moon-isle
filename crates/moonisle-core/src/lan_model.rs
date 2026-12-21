//! Pure data and state transitions for LocalSend-style LAN transfers.
//!
//! Socket ownership and file I/O live in moonisle-win32; this module keeps
//! discovery packets and transfer state deterministic and easy to test.

use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// JSON payload broadcast to announce a reachable MoonIsle peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveryAnnouncement {
    pub name: String,
    pub port: u16,
    pub version: String,
}

impl DiscoveryAnnouncement {
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        serde_json::from_slice(bytes)
    }
}

/// A peer seen on the LAN. last_seen is refreshed whenever its announcement
/// is received; callers can use is_expired to prune old entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredDevice {
    pub addr: SocketAddr,
    pub name: String,
    pub port: u16,
    pub version: String,
    pub last_seen: Instant,
}

impl DiscoveredDevice {
    pub fn from_announcement(
        addr: SocketAddr,
        announcement: DiscoveryAnnouncement,
        now: Instant,
    ) -> Self {
        Self {
            addr,
            name: announcement.name,
            port: announcement.port,
            version: announcement.version,
            last_seen: now,
        }
    }

    pub fn is_expired(&self, now: Instant, timeout: Duration) -> bool {
        now.saturating_duration_since(self.last_seen) >= timeout
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransferState {
    Idle,
    Offered {
        sender: String,
        file_name: String,
        file_size: u64,
    },
    Receiving {
        sender: String,
        file_name: String,
        file_size: u64,
        received: u64,
    },
    Done {
        sender: String,
        file_name: String,
        file_size: u64,
    },
    Failed { reason: String },
}

/// Validated transitions for one incoming transfer. Invalid transitions return
/// false and leave the previous state intact.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TransferMachine {
    pub state: TransferState,
}

impl Default for TransferState {
    fn default() -> Self {
        Self::Idle
    }
}

impl TransferMachine {
    pub fn offer(&mut self, sender: impl Into<String>, file_name: impl Into<String>, file_size: u64) -> bool {
        if !matches!(self.state, TransferState::Idle | TransferState::Done { .. } | TransferState::Failed { .. }) {
            return false;
        }
        self.state = TransferState::Offered {
            sender: sender.into(),
            file_name: file_name.into(),
            file_size,
        };
        true
    }

    pub fn accept(&mut self) -> bool {
        let TransferState::Offered { sender, file_name, file_size } = &self.state else {
            return false;
        };
        self.state = TransferState::Receiving {
            sender: sender.clone(),
            file_name: file_name.clone(),
            file_size: *file_size,
            received: 0,
        };
        true
    }

    pub fn reject(&mut self) -> bool {
        if !matches!(self.state, TransferState::Offered { .. }) {
            return false;
        }
        self.state = TransferState::Idle;
        true
    }

    pub fn set_received(&mut self, received: u64) -> bool {
        let TransferState::Receiving { sender, file_name, file_size, received: current } = &self.state else {
            return false;
        };
        let next = received.min(*file_size);
        if next < *current {
            return false;
        }
        self.state = TransferState::Receiving {
            sender: sender.clone(),
            file_name: file_name.clone(),
            file_size: *file_size,
            received: next,
        };
        true
    }

    pub fn complete(&mut self) -> bool {
        let TransferState::Receiving { sender, file_name, file_size, received } = &self.state else {
            return false;
        };
        if *received < *file_size {
            return false;
        }
        self.state = TransferState::Done {
            sender: sender.clone(),
            file_name: file_name.clone(),
            file_size: *file_size,
        };
        true
    }

    pub fn fail(&mut self, reason: impl Into<String>) -> bool {
        if matches!(self.state, TransferState::Idle | TransferState::Done { .. }) {
            return false;
        }
        self.state = TransferState::Failed { reason: reason.into() };
        true
    }

    pub fn reset(&mut self) {
        self.state = TransferState::Idle;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn announcement_round_trips_as_json() {
        let announcement = DiscoveryAnnouncement {
            name: "Laptop".into(),
            port: 53317,
            version: "1.0".into(),
        };
        let bytes = announcement.encode().unwrap();
        assert_eq!(DiscoveryAnnouncement::decode(&bytes).unwrap(), announcement);
        assert!(DiscoveryAnnouncement::decode(br#"{"name":"Laptop"}"#).is_err());
    }

    #[test]
    fn device_expires_at_timeout_boundary() {
        let now = Instant::now();
        let device = DiscoveredDevice::from_announcement(
            "127.0.0.1:53317".parse().unwrap(),
            DiscoveryAnnouncement { name: "Peer".into(), port: 53317, version: "1".into() },
            now,
        );
        assert!(!device.is_expired(now + Duration::from_secs(4), Duration::from_secs(5)));
        assert!(device.is_expired(now + Duration::from_secs(5), Duration::from_secs(5)));
    }

    #[test]
    fn transfer_moves_through_offer_receive_and_done() {
        let mut transfer = TransferMachine::default();
        assert!(transfer.offer("Alex", "photo.png", 8));
        assert!(!transfer.offer("Other", "x", 1));
        assert!(transfer.accept());
        assert!(transfer.set_received(5));
        assert!(!transfer.complete());
        assert!(transfer.set_received(8));
        assert!(transfer.complete());
        assert_eq!(transfer.state, TransferState::Done {
            sender: "Alex".into(), file_name: "photo.png".into(), file_size: 8,
        });
    }

    #[test]
    fn reject_and_failure_are_terminal_until_next_offer() {
        let mut transfer = TransferMachine::default();
        assert!(!transfer.reject());
        assert!(transfer.offer("Alex", "photo.png", 1));
        assert!(transfer.reject());
        assert_eq!(transfer.state, TransferState::Idle);
        assert!(transfer.offer("Alex", "photo.png", 1));
        assert!(transfer.accept());
        assert!(transfer.fail("disk full"));
        assert_eq!(transfer.state, TransferState::Failed { reason: "disk full".into() });
        assert!(transfer.offer("Alex", "again.png", 1));
    }
}
