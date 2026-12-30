//! The list of rooms: which ones are on, and what the window shows about each.

use std::{
    collections::HashMap,
    rc::Rc,
    sync::mpsc::{Receiver, Sender, channel},
    thread,
    time::{Duration, Instant},
};

use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::{
    App, Hint, PeerRow, RoomRow, ServerRow, ThemeChoice,
    friends::{self, Friends},
    invite::{Invite, Server},
    platform,
    quality::Quality,
    session::{Event, Peer, Session, Snapshot},
    settings::{self, Settings},
};

/// The core needs this long to give up or succeed in reaching a friend directly.
const REACHING: Duration = Duration::from_secs(60);
/// Below this a direct connection would not feel any better.
const SLOW_MS: u32 = 60;

struct Room {
    invite: Invite,
    on: bool,
    /// Number of the current run, 0 while the room is off. Late news from an earlier run
    /// carries another number and is dropped.
    run: u64,
    /// Kept after stopping: the next start or the exit waits for the core to finish.
    session: Option<Session>,
    peers: Rc<VecModel<PeerRow>>,
    friends: Friends,
    /// By address, because names may repeat.
    qualities: HashMap<String, Quality>,
    nat: String,
    blocked: bool,
    /// The address of the friend the advice about UPnP is for. It stays the same while the
    /// quality jumps, or the card would jump as well.
    slow: Option<String>,
}

pub struct Rooms {
    ui: slint::Weak<App>,
    pub nick: String,
    pub theme: ThemeChoice,
    pub notifications: bool,
    upnp_seen: bool,
    /// Until the next launch.
    firewall_seen: bool,
    /// Where rooms can be created, the last used one first.
    servers: Vec<Server>,
    power: bool,
    rooms: Vec<Room>,
    /// Removed rooms may still be stopping, and the same room can come back meanwhile.
    removed: Vec<Room>,
    rows: Rc<VecModel<RoomRow>>,
    runs: u64,
    sender: Sender<(u64, Event)>,
    receiver: Receiver<(u64, Event)>,
}

impl Rooms {
    pub fn new(ui: &App, settings: Settings) -> Self {
        let (sender, receiver) = channel();
        let mut rooms = Self {
            ui: ui.as_weak(),
            nick: settings.nick,
            theme: settings.theme,
            notifications: settings.notifications,
            upnp_seen: settings.upnp_seen,
            firewall_seen: false,
            servers: settings.servers,
            power: settings.power,
            rooms: Vec::new(),
            removed: Vec::new(),
            rows: Rc::default(),
            runs: 0,
            sender,
            receiver,
        };
        for (invite, on) in settings.rooms {
            rooms.push(invite, on, None);
        }
        ui.set_rooms(ModelRc::from(rooms.rows.clone()));
        ui.set_power(rooms.power);
        rooms.show_servers();
        rooms
    }

    pub fn save(&self) {
        let saved = settings::save(&Settings {
            nick: self.nick.clone(),
            theme: self.theme,
            power: self.power,
            notifications: self.notifications,
            upnp_seen: self.upnp_seen,
            servers: self.servers.clone(),
            rooms: self
                .rooms
                .iter()
                .map(|room| (room.invite.clone(), room.on))
                .collect(),
        });
        if saved.is_err() {
            self.ui
                .unwrap()
                .invoke_fail("Не удалось сохранить настройки".into());
        }
    }

    pub fn invite(&self, index: usize) -> Option<&Invite> {
        self.rooms.get(index).map(|room| &room.invite)
    }

    pub fn server(&self, index: usize) -> Option<&Server> {
        self.servers.get(index)
    }

    /// Changes the server at `index`, or adds one, and says where it is now.
    pub fn save_server(&mut self, index: Option<usize>, server: Server) -> usize {
        let index = put(&mut self.servers, index, server);
        self.show_servers();
        self.save();
        index
    }

    /// Rooms that live there stay.
    pub fn remove_server(&mut self, index: usize) {
        if index < self.servers.len() {
            self.servers.remove(index);
            self.show_servers();
            self.save();
        }
    }

    /// The next room will probably go to the same server.
    pub fn prefer_server(&mut self, server: &Server) {
        self.servers.retain(|known| known != server);
        self.servers.insert(0, server.clone());
        self.show_servers();
    }

    fn show_servers(&self) {
        let rows: Vec<ServerRow> = self
            .servers
            .iter()
            .map(|server| {
                let rooms = self.rooms.iter().map(|room| &room.invite);
                let names: Vec<&str> = rooms
                    .filter(|invite| invite.server == *server)
                    .map(|invite| invite.room.as_str())
                    .collect();
                ServerRow {
                    address: (&server.address).into(),
                    rooms: names.join(", ").into(),
                }
            })
            .collect();
        let ui = self.ui.unwrap();
        // The choice for the next room starts over: the old index may mean another server.
        ui.set_server(0);
        ui.set_servers(ModelRc::from(Rc::new(VecModel::from(rows))));
    }

    /// Starts every room that is switched on and not running yet.
    pub fn resume(&mut self) {
        for index in 0..self.rooms.len() {
            if self.power && self.rooms[index].on && self.rooms[index].run == 0 {
                self.start(index);
            }
        }
    }

    pub fn toggle_power(&mut self) {
        self.set_power(!self.power);
        self.save();
    }

    fn set_power(&mut self, power: bool) {
        self.power = power;
        self.ui.unwrap().set_power(power);
        if power {
            self.resume();
        } else {
            self.stop_all();
        }
    }

    /// While the power is off every room looks off, so turning one on means exactly that one.
    pub fn toggle(&mut self, index: usize) {
        if self.power {
            let on = !self.rooms[index].on;
            self.switch(index, on);
        } else {
            for room in 0..self.rooms.len() {
                self.switch(room, room == index);
            }
            self.set_power(true);
        }
        self.save();
    }

    fn switch(&mut self, index: usize, on: bool) {
        self.rooms[index].on = on;
        if on && self.power {
            self.start(index);
        } else {
            self.stop(index);
        }
    }

    /// Joins a room; one that is already in the list is switched on instead.
    pub fn add(&mut self, invite: Invite) {
        let known = |room: &Room| room.invite.same_room(&invite);
        if let Some(index) = self.rooms.iter().position(known) {
            let room = &mut self.rooms[index];
            let moved = room.invite.server != invite.server;
            room.invite.server = invite.server;
            let address = (&room.invite.server.address).into();
            self.show(index, |row| row.server = address);
            let room = &self.rooms[index];
            if moved || room.run == 0 {
                self.switch(index, true);
            }
        } else {
            let old = self.removed.iter().position(known);
            let session = old.and_then(|old| self.removed.remove(old).session);
            self.push(invite, true, session);
        }
        // Someone who joins a room wants to be connected. Starts the new room as well.
        self.set_power(true);
        self.show_servers();
        self.save();
    }

    fn push(&mut self, invite: Invite, on: bool, session: Option<Session>) {
        let peers: Rc<VecModel<PeerRow>> = Rc::default();
        self.rows.push(RoomRow {
            name: (&invite.room).into(),
            server: (&invite.server.address).into(),
            on,
            peers: ModelRc::from(peers.clone()),
            ..Default::default()
        });
        self.rooms.push(Room {
            invite,
            on,
            run: 0,
            session,
            peers,
            friends: Friends::default(),
            qualities: HashMap::new(),
            nat: String::new(),
            blocked: false,
            slow: None,
        });
    }

    pub fn remove(&mut self, index: usize) {
        self.stop(index);
        self.rows.remove(index);
        self.removed.push(self.rooms.remove(index));
        self.show_connected();
        self.show_servers();
        self.save();
    }

    /// Friends learn the new name when the rooms connect again.
    pub fn rename(&mut self, nick: String) {
        if nick != self.nick {
            self.nick = nick;
            self.stop_all();
            self.resume();
            self.save();
        }
    }

    fn start(&mut self, index: usize) {
        self.runs += 1;
        let run = self.runs;
        let (sender, ui) = (self.sender.clone(), self.ui.clone());
        let room = &mut self.rooms[index];
        room.run = run;
        room.session = Some(Session::start(
            room.session.take(),
            self.nick.clone(),
            room.invite.clone(),
            move |event| {
                let _ = sender.send((run, event));
                let _ = ui.upgrade_in_event_loop(|ui| ui.invoke_events_ready());
            },
        ));
        self.clear(index, String::new());
    }

    fn stop(&mut self, index: usize) {
        let room = &mut self.rooms[index];
        room.run = 0;
        if let Some(session) = &room.session {
            session.request_stop();
        }
        self.clear(index, String::new());
    }

    pub fn stop_all(&mut self) {
        for index in 0..self.rooms.len() {
            self.stop(index);
        }
    }

    /// Stops everything and hands the cores over to be waited for.
    pub fn take_sessions(&mut self) -> Vec<Session> {
        self.stop_all();
        self.rooms
            .iter_mut()
            .chain(&mut self.removed)
            .filter_map(|room| room.session.take())
            .collect()
    }

    pub fn read_events(&mut self) {
        while let Ok((run, event)) = self.receiver.try_recv() {
            let Some(index) = self.rooms.iter().position(|room| room.run == run) else {
                continue;
            };
            match event {
                Event::Update(snapshot) => {
                    let news = self.rooms[index].learn(&snapshot);
                    if self.notifications && !news.is_empty() {
                        let room = format!("Комната «{}»", self.rooms[index].invite.room);
                        // The system may answer slowly.
                        thread::spawn(move || platform::notify(&friends::sentence(&news), &room));
                    }
                    let room = &self.rooms[index];
                    sync(&room.peers, snapshot.peers, &room.qualities);
                    self.show(index, |row| {
                        row.my_ip = snapshot.my_ip.into();
                        row.relay_online = snapshot.relay_online;
                        row.error = snapshot.problem.into();
                    });
                    self.show_hints();
                }
                Event::Failed(message) => {
                    let room = &mut self.rooms[index];
                    room.on = false;
                    room.run = 0;
                    self.clear(index, message);
                }
            }
        }
    }

    /// The firewall comes first: it breaks games, and a slow connection only spoils them.
    fn show_hints(&self) {
        // One rule opens all rooms, so one card is enough to ask.
        let blocked = self.rooms.iter().position(|room| room.blocked);
        let blocked = blocked.filter(|_| !self.firewall_seen);
        for (index, room) in self.rooms.iter().enumerate() {
            let slow = room.slow.as_ref().filter(|_| !self.upnp_seen);
            let slow = slow.and_then(|ip| room.peers.iter().find(|peer| peer.ip == ip.as_str()));
            let (hint, name) = match slow {
                _ if blocked == Some(index) => (Hint::Firewall, Default::default()),
                Some(peer) => (Hint::Upnp, peer.name),
                None => (Hint::None, Default::default()),
            };
            self.show(index, |row| {
                row.hint = hint;
                row.slow_friend = name;
            });
        }
    }

    pub fn hide_firewall_hint(&mut self) {
        self.firewall_seen = true;
        self.show_hints();
    }

    pub fn hide_upnp_hint(&mut self) {
        self.upnp_seen = true;
        self.show_hints();
        self.save();
    }

    /// What the report says about each room besides its log.
    pub fn describe(&self) -> Vec<(Invite, Vec<String>)> {
        let describe = |(room, row): (&Room, RoomRow)| {
            let known = |text: &str| if text.is_empty() { "нет" } else { text }.to_owned();
            let yes = |yes: bool| if yes { "да" } else { "нет" };
            let mut lines = vec![
                format!("Включена: {}", yes(self.power && room.on)),
                format!("Адрес: {}", known(&row.my_ip)),
                format!("Связь с сервером: {}", yes(row.relay_online)),
                format!("NAT: {}", known(&room.nat)),
                format!("Ошибка: {}", known(&row.error)),
            ];
            lines.extend(room.peers.iter().map(|peer| {
                let quality = room.qualities.get(peer.ip.as_str());
                let ping = quality.and_then(Quality::ping);
                format!(
                    "Друг: {}, {}, пинг {}, потери {}%, {}",
                    peer.name,
                    peer.ip,
                    ping.map_or("неизвестен".into(), |ms| format!("{ms} мс")),
                    quality.map_or(0, |quality| quality.loss),
                    way(peer.direct),
                )
            }));
            (room.invite.clone(), lines)
        };
        self.rooms
            .iter()
            .zip(self.rows.iter())
            .map(describe)
            .collect()
    }

    fn clear(&mut self, index: usize, error: String) {
        let room = &mut self.rooms[index];
        room.peers.set_vec(Vec::new());
        room.friends = Friends::default();
        room.qualities.clear();
        room.nat.clear();
        room.blocked = false;
        room.slow = None;
        self.show(index, |row| {
            row.my_ip = Default::default();
            row.relay_online = false;
            row.error = error.into();
        });
        self.show_hints();
    }

    fn show(&self, index: usize, change: impl FnOnce(&mut RoomRow)) {
        if let Some(old) = self.rows.row_data(index) {
            let mut row = old.clone();
            row.on = self.rooms[index].on;
            change(&mut row);
            if row != old {
                self.rows.set_row_data(index, row);
            }
        }
        self.show_connected();
    }

    fn show_connected(&self) {
        let connected = self.rows.iter().any(|row| !row.my_ip.is_empty());
        self.ui.unwrap().set_connected(connected);
    }
}

impl Room {
    /// Remembers what the core says and gives back the friends who have just come.
    fn learn(&mut self, snapshot: &Snapshot) -> Vec<String> {
        self.nat.clone_from(&snapshot.nat);
        self.blocked = snapshot.blocked;
        let peers = &snapshot.peers;
        self.qualities
            .retain(|ip, _| peers.iter().any(|peer| peer.ip == *ip));
        for peer in peers {
            let quality = self.qualities.entry(peer.ip.clone());
            let quality = quality.or_insert_with(Quality::new);
            quality.add(peer.ping_ms, peer.loss);
        }
        let relayed = |ip: &str| peers.iter().any(|peer| !peer.direct && peer.ip == ip);
        self.slow = self.slow.take().filter(|ip| relayed(ip)).or_else(|| {
            let slow = peers.iter().find(|peer| {
                let quality = &self.qualities[&peer.ip];
                !peer.direct
                    && quality.since.elapsed() > REACHING
                    && (quality.problem().is_some() || quality.ping() >= Some(SLOW_MS))
            });
            slow.map(|peer| peer.ip.clone())
        });
        let names: Vec<&str> = peers.iter().map(|peer| peer.name.as_str()).collect();
        // Without the relay and friends it is this computer that has lost the network.
        let online = !snapshot.my_ip.is_empty() && (snapshot.relay_online || !peers.is_empty());
        self.friends.news(online, &names, Instant::now())
    }
}

fn way(direct: bool) -> &'static str {
    if direct {
        "напрямую"
    } else {
        "через сервер"
    }
}

/// Puts the server at `index` or at the end. One that is already in the list stays single.
fn put(servers: &mut Vec<Server>, index: Option<usize>, server: Server) -> usize {
    let known = servers.iter().position(|known| *known == server);
    match (index.filter(|index| *index < servers.len()), known) {
        (Some(index), Some(known)) if index != known => {
            servers.remove(index);
            if known > index { known - 1 } else { known }
        }
        (_, Some(known)) => known,
        (Some(index), None) => {
            servers[index] = server;
            index
        }
        (None, None) => {
            servers.push(server);
            servers.len() - 1
        }
    }
}

/// The letter in the circle beside a name.
fn initial(name: &str) -> String {
    let letter = name.chars().find(|c| c.is_alphanumeric());
    letter.map_or("?".into(), |c| c.to_uppercase().collect())
}

/// Changes only the lines that differ, so the one under the mouse is not rebuilt.
fn sync(rows: &VecModel<PeerRow>, peers: Vec<Peer>, qualities: &HashMap<String, Quality>) {
    let count = peers.len();
    for (index, peer) in peers.into_iter().enumerate() {
        let problem = qualities.get(&peer.ip).and_then(Quality::problem);
        let ping = peer.ping_ms.map(|ms| format!("{ms} мс, "));
        let detail = ping.unwrap_or_default() + way(peer.direct);
        let row = PeerRow {
            initial: initial(&peer.name).into(),
            name: peer.name.into(),
            ip: peer.ip.into(),
            shaky: problem.is_some(),
            detail: problem.unwrap_or(detail).into(),
            direct: peer.direct,
        };
        match rows.row_data(index) {
            None => rows.push(row),
            Some(old) if old != row => rows.set_row_data(index, row),
            Some(_) => {}
        }
    }
    while rows.row_count() > count {
        rows.remove(rows.row_count() - 1);
    }
}

/// Waits for all cores at once instead of one after another.
pub fn wait(sessions: Vec<Session>) {
    let threads: Vec<_> = sessions
        .into_iter()
        .map(|session| thread::spawn(move || drop(session)))
        .collect();
    for thread in threads {
        let _ = thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_lines_follow_the_snapshot() {
        let peer = |name: &str, ping| Peer {
            name: name.into(),
            ip: "10.64.0.1".into(),
            ping_ms: Some(ping),
            loss: 0,
            direct: true,
        };
        let rows = VecModel::default();
        let shown = |rows: &VecModel<PeerRow>| -> Vec<String> {
            rows.iter()
                .map(|row| format!("{} {}", row.name, row.detail))
                .collect()
        };
        let mut qualities = HashMap::new();
        sync(&rows, vec![peer("а", 1), peer("б", 2)], &qualities);
        assert_eq!(shown(&rows), ["а 1 мс, напрямую", "б 2 мс, напрямую"]);
        sync(&rows, vec![peer("б", 5)], &qualities);
        assert_eq!(shown(&rows), ["б 5 мс, напрямую"]);
        let mut quality = Quality::new();
        quality.add(Some(5), 4);
        qualities.insert("10.64.0.1".into(), quality);
        sync(&rows, vec![peer("б", 5)], &qualities);
        assert_eq!(shown(&rows), ["б Нестабильно, потери 4%"]);
    }

    #[test]
    fn servers_do_not_repeat() {
        let server = |host: &str| Server::new(host, "").unwrap();
        let mut servers = vec![server("a"), server("b")];
        assert_eq!(put(&mut servers, None, server("c")), 2);
        assert_eq!(put(&mut servers, None, server("b")), 1);
        assert_eq!(put(&mut servers, Some(1), server("d")), 1);
        assert_eq!(servers, [server("a"), server("d"), server("c")]);
        // Editing one into a copy of another leaves the other.
        assert_eq!(put(&mut servers, Some(0), server("c")), 1);
        assert_eq!(servers, [server("d"), server("c")]);
        assert_eq!(put(&mut servers, Some(1), server("d")), 0);
        assert_eq!(servers, [server("d")]);
    }

    #[test]
    fn circles_show_the_first_letter() {
        for (name, letter) in [("лёха", "Л"), ("_max", "M"), ("7up", "7"), ("", "?")] {
            assert_eq!(initial(name), letter);
        }
    }
}
