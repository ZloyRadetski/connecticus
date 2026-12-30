//! Turns a room name and password into EasyTier network credentials.

use argon2::{Algorithm, Argon2, Params, Version};

pub struct Credentials {
    pub network: String,
    pub secret: String,
    /// Names the network adapter and the log file of the room.
    pub id: String,
    /// Every room has its own addresses, so several can be on at once. All members
    /// arrive at the same subnet because it follows from the network name.
    pub subnet: String,
}

/// Both values depend on the password, so the relay never sees the room name and
/// nobody can occupy a room by joining it first with a wrong password.
pub fn credentials(prefix: &str, room: &str, password: &str) -> Credentials {
    let salt = format!("{prefix}{}", room.trim().to_lowercase());
    let params = Params::new(32 * 1024, 3, 1, Some(48)).expect("valid argon2 params");
    let mut out = [0u8; 48];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt.as_bytes(), &mut out)
        .expect("valid argon2 input");
    Credentials {
        network: format!("{prefix}{}", hex(&out[..16])),
        secret: hex(&out[16..]),
        id: hex(&out[..4]),
        // 10.64-10.127 keeps clear of the usual home and office networks.
        subnet: format!("10.{}.{}.0/24", 64 + out[4] % 64, out[5]),
    }
}

/// Eight characters without look-alikes such as 0/o and 1/l.
pub fn random_password() -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).expect("system randomness");
    bytes
        .iter()
        .map(|b| ALPHABET[(b % 32) as usize] as char)
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "cnct-0123456789ab-";

    #[test]
    fn same_room_ignores_case_and_spaces() {
        let (a, b) = (
            credentials(PREFIX, "Пятница", "secret"),
            credentials(PREFIX, " пятница ", "secret"),
        );
        assert_eq!(a.network, b.network);
        assert_eq!(a.secret, b.secret);
        assert_eq!((a.id, a.subnet), (b.id, b.subnet));
    }

    #[test]
    fn password_changes_network_and_secret() {
        let (a, b) = (
            credentials(PREFIX, "room", "secret1"),
            credentials(PREFIX, "room", "secret2"),
        );
        assert_ne!(a.network, b.network);
        assert_ne!(a.secret, b.secret);
        assert_ne!((a.id, a.subnet), (b.id, b.subnet));
        assert!(a.network.starts_with(PREFIX));
        assert!(!a.network.contains("room"));
    }

    #[test]
    fn random_passwords_differ() {
        assert_eq!(random_password().len(), 8);
        assert_ne!(random_password(), random_password());
    }
}
