//! What the app remembers between launches. The file holds room passwords, so only
//! its owner can read it.

use std::{fs, io::Write, path::PathBuf};

use serde_json::{Value, json};

use crate::{
    ThemeChoice,
    invite::{Invite, Server},
    passport::Passport,
    people::{Met, People, Person},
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
    pub rooms: Vec<SavedRoom>,
    pub people: People,
    /// Every room is only for the white list.
    pub whitelist: bool,
}

#[derive(Debug, PartialEq)]
pub struct SavedRoom {
    pub invite: Invite,
    pub on: bool,
    /// This room is only for the white list.
    pub whitelist: bool,
    /// Those who have been there.
    pub met: Vec<Met>,
    /// The person has folded up those who are away.
    pub folded: bool,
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
                Some(SavedRoom {
                    invite,
                    on: room["on"].as_bool().unwrap_or(false),
                    whitelist: room["whitelist"].as_bool().unwrap_or(false),
                    met: list(&room["met"]).iter().filter_map(met).collect(),
                    folded: room["folded"].as_bool().unwrap_or(false),
                })
            })
            .collect(),
        people: People(list(&json["people"]).iter().filter_map(person).collect()),
        whitelist: json["whitelist"].as_bool().unwrap_or(false),
    }
}

fn person(value: &Value) -> Option<Person> {
    let person = Person {
        passport: value["passport"].as_str().and_then(from_hex),
        name: value["name"].as_str()?.into(),
        number: value["number"].as_u64()?.try_into().ok()?,
        banned: value["banned"].as_bool()?,
        listed: value["listed"].as_bool().unwrap_or(false),
        alias: value["alias"].as_str().unwrap_or_default().into(),
        since: value["since"].as_u64().unwrap_or(0),
    };
    // Someone who is not banned is known by the passport only.
    (person.banned || person.passport.is_some()).then_some(person)
}

fn met(value: &Value) -> Option<Met> {
    Some(Met {
        passport: from_hex(value["passport"].as_str()?)?,
        at: value["at"].as_u64()?,
    })
}

pub fn to_hex(passport: Passport) -> String {
    passport.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn from_hex(text: &str) -> Option<Passport> {
    let digits = text.as_bytes().chunks(2);
    let bytes = digits.map(|two| u8::from_str_radix(str::from_utf8(two).ok()?, 16).ok());
    bytes.collect::<Option<Vec<u8>>>()?.try_into().ok()
}

fn to_text(settings: &Settings) -> String {
    let theme = THEMES
        .iter()
        .find(|(theme, _)| *theme == settings.theme)
        .map(|(_, name)| *name);
    let rooms: Vec<Value> = settings
        .rooms
        .iter()
        .map(|room| {
            let invite = &room.invite;
            let met = room.met.iter();
            let met = met.map(|met| json!({ "passport": to_hex(met.passport), "at": met.at }));
            let met: Vec<Value> = met.collect();
            json!({
                "server": invite.server.address,
                "key": invite.server.key(),
                "room": invite.room,
                "password": invite.password,
                "on": room.on,
                "whitelist": room.whitelist,
                "met": met,
                "folded": room.folded,
            })
        })
        .collect();
    let servers: Vec<Value> = settings
        .servers
        .iter()
        .map(|server| json!({ "server": server.address, "key": server.key() }))
        .collect();
    let people: Vec<Value> = settings
        .people
        .0
        .iter()
        .map(|person| {
            json!({
                "passport": person.passport.map(to_hex),
                "name": person.name,
                "number": person.number,
                "banned": person.banned,
                "listed": person.listed,
                "alias": person.alias,
                "since": person.since,
            })
        })
        .collect();
    let json = json!({
        "nick": settings.nick,
        "theme": theme,
        "power": settings.power,
        "notifications": settings.notifications,
        "upnp_seen": settings.upnp_seen,
        "servers": servers,
        "rooms": rooms,
        "people": people,
        "whitelist": settings.whitelist,
    });
    format!("{json:#}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        let server = Server::new("203.0.113.1", "cnct-0123456789ab-").unwrap();
        let room = |name: &str, on| SavedRoom {
            invite: Invite {
                server: Server::new("play.example.org", "").unwrap(),
                room: name.into(),
                password: "a \"b\" = c".into(),
            },
            on,
            whitelist: !on,
            met: vec![Met {
                passport: [0x0b; 32],
                at: 1_767_139_200,
            }],
            folded: on,
        };
        let person = |passport, number, banned| Person {
            passport,
            name: "Петя".into(),
            number,
            banned,
            listed: !banned,
            alias: if banned { "" } else { "Петька" }.into(),
            since: number.into(),
        };
        let settings = Settings {
            nick: "Вася".into(),
            theme: ThemeChoice::Dark,
            power: false,
            notifications: false,
            upnp_seen: true,
            servers: vec![server, Server::new("play.example.org", "").unwrap()],
            rooms: vec![room("Пятница", true), room("Суббота", false)],
            people: People(vec![
                person(Some([0xa7; 32]), 2, false),
                person(Some([9; 32]), 1, true),
                person(None, 1, true),
            ]),
            whitelist: true,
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
        let people = r#"{"people":[{"passport":"7","name":"a","number":1,"banned":false},7]}"#;
        let rooms = r#"{"rooms":[{"server":"a b"}],"theme":7}"#;
        for text in ["", "{", "[]", rooms, people] {
            let settings = parse(text);
            assert!(settings.power && settings.rooms.is_empty() && settings.servers.is_empty());
            assert!(settings.notifications && !settings.upnp_seen && !settings.whitelist);
            assert_eq!(settings.people, People::default());
            assert_eq!(settings.theme, ThemeChoice::System);
        }
    }
}
