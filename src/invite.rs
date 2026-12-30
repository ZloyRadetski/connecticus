//! The `.connecticus` file: which server to use and, optionally, which room to join.

use std::{fs::File, io::Read, path::Path};

pub const EXTENSION: &str = "connecticus";
const DEFAULT_PORT: u16 = 11010;
/// Servers that accept everyone need no key. Long enough to be an Argon2 salt on its own.
const DEFAULT_KEY: &str = "connecticus-";
const MAX_SIZE: u64 = 4096;

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub address: String,
    key: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Invite {
    pub server: Server,
    pub room: String,
    pub password: String,
}

impl Server {
    /// The values end up in easytier-core arguments and may come from a stranger's file,
    /// so only plain host names, addresses and keys get through.
    pub fn new(address: &str, key: &str) -> Result<Self, &'static str> {
        let address = normal_address(address.trim())
            .ok_or("Адрес сервера должен быть вида 203.0.113.1:11010")?;
        let key = key.trim();
        let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        if !key.is_empty() && !((8..=64).contains(&key.len()) && key.chars().all(plain)) {
            return Err("Ключ сервера введён с ошибкой");
        }
        Ok(Self {
            address,
            key: key.into(),
        })
    }

    /// As the user entered it: empty when the server has no key.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Room networks start with this, and the server forwards only those.
    pub fn prefix(&self) -> &str {
        if self.key.is_empty() {
            DEFAULT_KEY
        } else {
            &self.key
        }
    }
}

fn normal_address(address: &str) -> Option<String> {
    let (host, port) = if let Some(rest) = address.strip_prefix('[') {
        let (host, port) = rest.split_once(']')?;
        host.parse::<std::net::Ipv6Addr>().ok()?;
        (format!("[{host}]"), port.strip_prefix(':'))
    } else {
        let (host, port) = match address.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (address, None),
        };
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
        let edge = |c: char| c.is_ascii_alphanumeric();
        if !host.chars().all(plain) || !host.starts_with(edge) || !host.ends_with(edge) {
            return None;
        }
        (host.to_owned(), port)
    };
    let port = match port {
        Some(port) => port.parse().ok().filter(|p| *p != 0)?,
        None => DEFAULT_PORT,
    };
    Some(format!("{host}:{port}"))
}

impl Invite {
    pub fn parse(text: &str) -> Result<Self, &'static str> {
        let value = |name: &str| {
            text.trim_start_matches('\u{feff}')
                .lines()
                .filter_map(|line| line.split_once('='))
                .find(|(key, _)| key.trim() == name)
                .map(|(_, value)| value.trim())
                .unwrap_or_default()
        };
        if value("server").is_empty() {
            return Err("Это не файл Connecticus");
        }
        Ok(Self {
            server: Server::new(value("server"), value("key"))?,
            room: value("room").into(),
            password: value("password").into(),
        })
    }

    pub fn to_text(&self) -> String {
        let mut text = format!(
            "# Откройте этот файл в Connecticus\nserver = {}\nkey = {}\n",
            self.server.address, self.server.key
        );
        if !self.room.is_empty() {
            text += &format!("room = {}\npassword = {}\n", self.room, self.password);
        }
        text
    }

    /// Same network, whatever address its server has at the moment.
    pub fn same_room(&self, other: &Self) -> bool {
        let key = |invite: &Self| {
            (
                invite.server.prefix().to_owned(),
                invite.room.trim().to_lowercase(),
                invite.password.clone(),
            )
        };
        key(self) == key(other)
    }

    /// "Пятница.connecticus", without characters that file systems reject.
    pub fn file_name(&self) -> String {
        let name: String = self
            .room
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '-' })
            .take(40)
            .collect();
        format!("{name}.{EXTENSION}")
    }
}

/// Reads a file the user chose, which may well be something else entirely.
pub fn read(path: &Path) -> Result<String, &'static str> {
    let mut text = String::new();
    File::open(path)
        .and_then(|file| file.take(MAX_SIZE).read_to_string(&mut text))
        .map_err(|_| "Не удалось прочитать файл")?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invite_survives_a_round_trip() {
        let invite = Invite {
            server: Server::new("203.0.113.1", "cnct-0123456789ab-").unwrap(),
            room: "Пятница = игры".into(),
            password: "a=b #1".into(),
        };
        assert_eq!(invite.server.address, "203.0.113.1:11010");
        assert_eq!(Invite::parse(&invite.to_text()), Ok(invite));
    }

    #[test]
    fn reads_files_edited_in_notepad() {
        let invite =
            Invite::parse("\u{feff}server=play.example.org:5000\r\nroom=Пятница\r\n").unwrap();
        assert_eq!(invite.server.address, "play.example.org:5000");
        assert_eq!(invite.server.prefix(), DEFAULT_KEY);
        assert_eq!((&*invite.room, &*invite.password), ("Пятница", ""));
    }

    #[test]
    fn rejects_values_that_are_not_a_server() {
        for address in [
            "",
            "a b",
            "host:0",
            "host:99999",
            "-x",
            "host/path",
            "a,b",
            "[::1",
            "tcp://host:1",
        ] {
            assert!(Server::new(address, "").is_err(), "{address}");
        }
        assert!(Server::new("[::1]:5", "").is_ok());
        for key in ["short", "cnct-*******", "cnct-0123456789AB"] {
            assert!(Server::new("host", key).is_err(), "{key}");
        }
        assert!(Invite::parse("hello").is_err());
    }
}
