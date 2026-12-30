//! The list of rooms: which ones are on, and what the window shows about each.

use std::{
    rc::Rc,
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};

use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::{
    App, PeerRow, RoomRow, ThemeChoice,
    invite::{Invite, Server},
    session::{Event, Peer, Session},
    settings::{self, Settings},
};

struct Room {
    invite: Invite,
    on: bool,
    /// Number of the current run, 0 while the room is off. Late news from an earlier run
    /// carries another number and is dropped.
    run: u64,
    /// Kept after stopping: the next start or the exit waits for the core to finish.
    session: Option<Session>,
    peers: Rc<VecModel<PeerRow>>,
}

pub struct Rooms {
    ui: slint::Weak<App>,
    pub nick: String,
    pub theme: ThemeChoice,
    pub server: Option<Server>,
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
            server: settings.server,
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
        rooms
    }

    pub fn save(&self) {
        let saved = settings::save(&Settings {
            nick: self.nick.clone(),
            theme: self.theme,
            power: self.power,
            server: self.server.clone(),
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
        self.save();
    }

    fn push(&mut self, invite: Invite, on: bool, session: Option<Session>) {
        let peers: Rc<VecModel<PeerRow>> = Rc::default();
        self.rows.push(RoomRow {
            name: (&invite.room).into(),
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
        });
    }

    pub fn remove(&mut self, index: usize) {
        self.stop(index);
        self.rows.remove(index);
        self.removed.push(self.rooms.remove(index));
        self.show_connected();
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
                    sync(&self.rooms[index].peers, snapshot.peers);
                    self.show(index, |row| {
                        row.my_ip = snapshot.my_ip.into();
                        row.relay_online = snapshot.relay_online;
                    });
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

    fn clear(&self, index: usize, error: String) {
        self.rooms[index].peers.set_vec(Vec::new());
        self.show(index, |row| {
            row.my_ip = Default::default();
            row.relay_online = false;
            row.error = error.into();
        });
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

/// The letter in the circle beside a name.
fn initial(name: &str) -> String {
    let letter = name.chars().find(|c| c.is_alphanumeric());
    letter.map_or("?".into(), |c| c.to_uppercase().collect())
}

/// Changes only the lines that differ, so the one under the mouse is not rebuilt.
fn sync(rows: &VecModel<PeerRow>, peers: Vec<Peer>) {
    let count = peers.len();
    for (index, peer) in peers.into_iter().enumerate() {
        let row = PeerRow {
            initial: initial(&peer.name).into(),
            name: peer.name.into(),
            ip: peer.ip.into(),
            ping: peer
                .ping_ms
                .map(|ms| format!("{ms} мс"))
                .unwrap_or_default()
                .into(),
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
            direct: true,
        };
        let rows = VecModel::default();
        let shown = |rows: &VecModel<PeerRow>| -> Vec<String> {
            rows.iter()
                .map(|row| format!("{} {}", row.name, row.ping))
                .collect()
        };
        sync(&rows, vec![peer("а", 1), peer("б", 2), peer("в", 3)]);
        assert_eq!(shown(&rows), ["а 1 мс", "б 2 мс", "в 3 мс"]);
        sync(&rows, vec![peer("б", 5)]);
        assert_eq!(shown(&rows), ["б 5 мс"]);
    }

    #[test]
    fn circles_show_the_first_letter() {
        for (name, letter) in [("лёха", "Л"), ("_max", "M"), ("7up", "7"), ("", "?")] {
            assert_eq!(initial(name), letter);
        }
    }
}
