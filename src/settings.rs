//! What the app remembers between launches. The file holds room passwords, so only
//! its owner can read it.

use std::{fs, io::Write, path::PathBuf};

use serde_json::{Value, json};

use crate::{
    ThemeChoice,
    invite::{Invite, Server},
    platform,
};

#[derive(Debug, PartialEq)]
pub struct Settings {
    pub nick: String,
    pub theme: ThemeChoice,
    pub power: bool,
    /// Tell when a friend comes online.
    pub notifications: bool,
    /// The person has read the advice about UPnP.
    pub upnp_seen: bool,
    /// Where rooms can be created, the last used one first. Every room remembers its own server.
    pub servers: Vec<Server>,
    pub rooms: Vec<(Invite, bool)>,
}

const THEMES: [(ThemeChoice, &str); 3] = [
    (ThemeChoice::System, "system"),
    (ThemeChoice::Light, "light"),
    (ThemeChoice::Dark, "dark"),
];

pub fn load() -> Settings {
    parse(&fs::read_to_string(path()).unwrap_or_default())
}

pub fn save(settings: &Settings) -> std::io::Result<()> {
    let temporary = path().with_extension("tmp");
    let mut file = platform::private_file(&temporary)?;
    file.write_all(to_text(settings).as_bytes())?;
    file.sync_all()?;
    drop(file);
    // Renaming means a crash never leaves half a file.
    fs::rename(temporary, path())
}

fn path() -> PathBuf {
    crate::data_dir().join("settings.json")
}

fn parse(text: &str) -> Settings {
    let json: Value = serde_json::from_str(text).unwrap_or_default();
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let server = |value: &Value| Server::new(&text(&value["server"]), &text(&value["key"])).ok();
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let mut servers: Vec<Server> = list(&json["servers"]).iter().filter_map(server).collect();
    // Up to version 0.3.0 there was one server for new rooms, and the rooms had their own.
    if json["servers"].is_null() {
        for known in list(&json["rooms"]).iter().chain([&json]).rev() {
            servers.extend(server(known).filter(|server| !servers.contains(server)));
        }
    }
    Settings {
        nick: text(&json["nick"]),
        theme: THEMES
            .iter()
            .find(|(_, name)| json["theme"] == *name)
            .map_or(ThemeChoice::System, |(theme, _)| *theme),
        power: json["power"].as_bool().unwrap_or(true),
        notifications: json["notifications"].as_bool().unwrap_or(true),
        upnp_seen: json["upnp_seen"].as_bool().unwrap_or(false),
        servers,
        rooms: list(&json["rooms"])
            .iter()
            .filter_map(|room| {
                let invite = Invite {
                    server: server(room)?,
                    room: text(&room["room"]),
                    password: text(&room["password"]),
                };
                Some((invite, room["on"].as_bool().unwrap_or(false)))
            })
            .collect(),
    }
}

fn to_text(settings: &Settings) -> String {
    let theme = THEMES
        .iter()
        .find(|(theme, _)| *theme == settings.theme)
        .map(|(_, name)| *name);
    let rooms: Vec<Value> = settings
        .rooms
        .iter()
        .map(|(invite, on)| {
            json!({
                "server": invite.server.address,
                "key": invite.server.key(),
                "room": invite.room,
                "password": invite.password,
                "on": on,
            })
        })
        .collect();
    let servers: Vec<Value> = settings
        .servers
        .iter()
        .map(|server| json!({ "server": server.address, "key": server.key() }))
        .collect();
    let json = json!({
        "nick": settings.nick,
        "theme": theme,
        "power": settings.power,
        "notifications": settings.notifications,
        "upnp_seen": settings.upnp_seen,
        "servers": servers,
        "rooms": rooms,
    });
    format!("{json:#}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        let server = Server::new("203.0.113.1", "cnct-0123456789ab-").unwrap();
        let room = |name: &str| Invite {
            server: Server::new("play.example.org", "").unwrap(),
            room: name.into(),
            password: "a \"b\" = c".into(),
        };
        let settings = Settings {
            nick: "Вася".into(),
            theme: ThemeChoice::Dark,
            power: false,
            notifications: false,
            upnp_seen: true,
            servers: vec![server, Server::new("play.example.org", "").unwrap()],
            rooms: vec![(room("Пятница"), true), (room("Суббота"), false)],
        };
        assert_eq!(parse(&to_text(&settings)), settings);
    }

    #[test]
    fn servers_of_old_versions_are_kept() {
        let settings = parse(
            r#"{"server":"a:1","key":null,"rooms":[
                {"server":"b:1","room":"x"},{"server":"a:1","room":"y"},{"server":"b:1","room":"z"}]}"#,
        );
        let server = |address| Server::new(address, "").unwrap();
        assert_eq!(settings.servers, [server("a:1"), server("b:1")]);
        // Without a server the old versions wrote null.
        assert!(parse(r#"{"server":null,"key":null}"#).servers.is_empty());
    }

    #[test]
    fn damaged_files_give_defaults() {
        for text in ["", "{", "[]", r#"{"rooms":[{"server":"a b"}],"theme":7}"#] {
            let settings = parse(text);
            assert!(settings.power && settings.rooms.is_empty() && settings.servers.is_empty());
            assert!(settings.notifications && !settings.upnp_seen);
            assert_eq!(settings.theme, ThemeChoice::System);
        }
    }
}
