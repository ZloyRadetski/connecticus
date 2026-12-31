//! The list of rooms: which ones are on, and what the window shows about each.

use std::{
    cmp::Reverse,
    collections::HashMap,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

use ed25519_dalek::SigningKey;
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use crate::{
    Access, App, Hint, PeerRow, RoomRow, ServerRow, ThemeChoice,
    ago::ago,
    friends::{self, Friends},
    invite::{Invite, Server},
    passport::{self, Passport},
    people::{self, Met, People, Person, Shared, Verdict},
    platform,
    quality::{Problem, Quality},
    session::{Doorman, Event, Peer, Session, Snapshot},
    settings::{self, SavedRoom, Settings},
};

/// The core needs this long to give up or succeed in reaching a friend directly.
const REACHING: Duration = Duration::from_secs(60);
/// Below this a direct connection would not feel any better.
const SLOW_MS: u32 = 60;
/// A passport takes a moment. After this time the friend has an app that does not show it.
const PROVING: Duration = Duration::from_secs(10);
/// How often the times of the friends are written down, in seconds. The computer may be turned
/// off without a warning.
const RECORDING: u64 = 5 * 60;

struct Room {
    invite: Invite,
    on: bool,
    /// The person made this room only for the white list.
    whitelist: bool,
    /// The same, or all rooms are. The running session reads it.
    strict: Arc<AtomicBool>,
    /// Number of the current run, 0 while the room is off. Late news from an earlier run
    /// carries another number and is dropped.
    run: u64,
    /// Kept after stopping: the next start or the exit waits for the core to finish.
    session: Option<Session>,
    peers: Rc<VecModel<PeerRow>>,
    /// The same friends as the core sees them.
    seen: Vec<Peer>,
    /// Those who have been here, with or without them.
    met: Vec<Met>,
    /// The person has folded up those who are away.
    folded: bool,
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
    key: Arc<SigningKey>,
    people: Shared,
    /// Every room is only for the white list.
    whitelist: bool,
    /// Whose name is being chosen, and their nick. They may leave meanwhile.
    naming: Option<(Passport, String)>,
    /// Removed rooms may still be stopping, and the same room can come back meanwhile.
    removed: Vec<Room>,
    /// When the times of the friends were written down, in seconds since 1970.
    recorded: u64,
    /// When all the lines were last brought up to date.
    shown: Instant,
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
            key: Arc::new(passport::key()),
            people: Shared::new(settings.people),
            whitelist: settings.whitelist,
            naming: None,
            removed: Vec::new(),
            recorded: 0,
            shown: Instant::now(),
            rows: Rc::default(),
            runs: 0,
            sender,
            receiver,
        };
        for room in settings.rooms {
            rooms.push(room, None);
        }
        ui.set_rooms(ModelRc::from(rooms.rows.clone()));
        ui.set_power(rooms.power);
        rooms.show_servers();
        rooms.show_lists();
        rooms.show_whitelist();
        rooms.show_all_peers();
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
                .map(|room| SavedRoom {
                    invite: room.invite.clone(),
                    on: room.on,
                    whitelist: room.whitelist,
                    met: room.met.clone(),
                    folded: room.folded,
                })
                .collect(),
            people: self.people.lock().clone(),
            whitelist: self.whitelist,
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
            let room = SavedRoom {
                invite,
                on: true,
                whitelist: false,
                met: Vec::new(),
                folded: false,
            };
            self.push(room, session);
        }
        // Someone who joins a room wants to be connected. Starts the new room as well.
        self.set_power(true);
        self.show_servers();
        self.save();
    }

    fn push(&mut self, room: SavedRoom, session: Option<Session>) {
        let SavedRoom {
            invite,
            on,
            whitelist,
            met,
            folded,
        } = room;
        let peers: Rc<VecModel<PeerRow>> = Rc::default();
        self.rows.push(RoomRow {
            name: (&invite.room).into(),
            server: (&invite.server.address).into(),
            on,
            whitelist,
            folded,
            peers: ModelRc::from(peers.clone()),
            ..Default::default()
        });
        self.rooms.push(Room {
            invite,
            on,
            whitelist,
            strict: Arc::new(AtomicBool::new(whitelist || self.whitelist)),
            run: 0,
            session,
            peers,
            seen: Vec::new(),
            met,
            folded,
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
            Doorman {
                key: self.key.clone(),
                people: self.people.clone(),
                strict: room.strict.clone(),
            },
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
        self.save();
        self.rooms
            .iter_mut()
            .chain(&mut self.removed)
            .filter_map(|room| room.session.take())
            .collect()
    }

    pub fn read_events(&mut self) {
        // "5 минут назад" gets old, also in the rooms that are off.
        if self.shown.elapsed() >= Duration::from_secs(60) {
            self.shown = Instant::now();
            self.show_all_peers();
        }
        while let Ok((run, event)) = self.receiver.try_recv() {
            let Some(index) = self.rooms.iter().position(|room| room.run == run) else {
                continue;
            };
            match event {
                Event::Update(snapshot) => {
                    let met = self.meet(&snapshot.peers);
                    let news = self.rooms[index].learn(&snapshot, &self.people.lock());
                    if self.notifications && !news.is_empty() {
                        let room = format!("Комната «{}»", self.rooms[index].invite.room);
                        // The system may answer slowly.
                        thread::spawn(move || platform::notify(&friends::sentence(&news), &room));
                    }
                    let now = now();
                    let changed = self.rooms[index].remember(&snapshot.peers, now, &self.people);
                    self.rooms[index].seen = snapshot.peers;
                    if met || changed || now.abs_diff(self.recorded) >= RECORDING {
                        self.recorded = now;
                        self.save();
                    }
                    if met {
                        // The new number of a friend shows in every room.
                        self.show_all_peers();
                    } else {
                        self.show_peers(index);
                    }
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

    /// Remembers the friends who have shown their passports. Says whether anybody is new.
    fn meet(&self, peers: &[Peer]) -> bool {
        let present = peers.iter();
        let present = present.filter_map(|peer| Some((peer.passport?, peer.name.as_str())));
        let present: Vec<_> = present.collect();
        self.people.lock().meet(&present, now())
    }

    fn show_peers(&self, index: usize) {
        let (room, people) = (&self.rooms[index], self.people.lock());
        sync(
            &room.peers,
            &room.seen,
            &room.qualities,
            &people,
            room.is_strict(),
            &room.met,
            now(),
        );
        let count = |access| {
            let peers = room.peers.iter();
            peers.filter(|peer| peer.access == access).count() as i32
        };
        self.show(index, |row| {
            row.friends = count(Access::Open);
            row.away = count(Access::Away);
        });
    }

    fn show_all_peers(&self) {
        for index in 0..self.rooms.len() {
            self.show_peers(index);
        }
    }

    /// The banned and the white list on their pages.
    fn show_lists(&self) {
        let people = self.people.lock();
        let names = |list: &mut dyn Iterator<Item = &Person>| {
            let names = list.map(|person| person.label().into());
            ModelRc::from(Rc::new(VecModel::from(
                names.collect::<Vec<slint::SharedString>>(),
            )))
        };
        let ui = self.ui.unwrap();
        ui.set_banned(names(&mut people.banned()));
        ui.set_listed(names(&mut people.listed()));
    }

    /// Whom each room is for. The running rooms notice it.
    fn show_whitelist(&self) {
        self.ui.unwrap().set_whitelist(self.whitelist);
        for (index, room) in self.rooms.iter().enumerate() {
            let strict = self.whitelist || room.whitelist;
            room.strict.store(strict, Ordering::Relaxed);
            self.show(index, |row| row.whitelist = room.whitelist);
        }
    }

    pub fn toggle_whitelist(&mut self) {
        self.whitelist = !self.whitelist;
        self.show_whitelist();
        self.judged();
    }

    pub fn toggle_room_whitelist(&mut self, index: usize) {
        if let Some(room) = self.rooms.get_mut(index) {
            room.whitelist = !room.whitelist;
            self.show_whitelist();
            self.judged();
        }
    }

    /// The passport and the nick of the friend in this line. `id` is the address, or the
    /// passport of someone who is away.
    fn person(&self, index: usize, id: &str) -> Option<(Option<Passport>, String)> {
        let seen = &self.rooms.get(index)?.seen;
        if let Some(peer) = seen.iter().find(|peer| peer.ip == id) {
            return Some((peer.passport, peer.name.clone()));
        }
        let passport = settings::from_hex(id)?;
        let name = self.people.lock().find(passport)?.name.clone();
        Some((Some(passport), name))
    }

    /// Changes what is thought of the friend in this line. The running rooms notice it.
    fn judge(
        &mut self,
        index: usize,
        id: &str,
        change: impl FnOnce(&mut People, Option<Passport>, &str),
    ) {
        if let Some((passport, name)) = self.person(index, id) {
            change(&mut self.people.lock(), passport, &name);
            self.judged();
        }
    }

    /// Takes someone who is away out of the room until they come again.
    pub fn forget(&mut self, index: usize, id: &str) {
        if let (Some(room), Some(passport)) = (self.rooms.get_mut(index), settings::from_hex(id)) {
            room.met.retain(|met| met.passport != passport);
            self.save();
            self.show_peers(index);
        }
    }

    pub fn fold_away(&mut self, index: usize) {
        if let Some(room) = self.rooms.get_mut(index) {
            room.folded = !room.folded;
            let folded = room.folded;
            self.show(index, |row| row.folded = folded);
            self.save();
        }
    }

    fn judged(&mut self) {
        self.save();
        self.show_lists();
        self.show_all_peers();
        self.show_hints();
    }

    pub fn ban(&mut self, index: usize, id: &str) {
        self.judge(index, id, People::ban);
    }

    pub fn unban(&mut self, index: usize, id: &str) {
        self.judge(index, id, People::unban);
    }

    /// Lets in somebody who only has the name of a banned one.
    pub fn trust(&mut self, index: usize, id: &str) {
        self.judge(index, id, |people, passport, name| {
            if let Some(passport) = passport {
                people.trust(passport, name);
            }
        });
    }

    /// `index` is the place in the list of the banned.
    pub fn unban_at(&mut self, index: usize) {
        self.people.lock().unban_at(index);
        self.judged();
    }

    /// Puts a friend in the white list or takes them out.
    pub fn list(&mut self, index: usize, id: &str, listed: bool) {
        self.judge(index, id, |people, passport, name| {
            if let Some(passport) = passport {
                people.list(passport, name, listed);
            }
        });
    }

    /// `index` is the place in the white list.
    pub fn unlist_at(&mut self, index: usize) {
        self.people.lock().unlist_at(index);
        self.judged();
    }

    /// Fills the page where a friend gets a name. Says whether there is anybody to name.
    pub fn load_friend(&mut self, index: usize, id: &str) -> bool {
        let friend = self.person(index, id);
        self.naming = friend.and_then(|(passport, name)| Some((passport?, name)));
        if let Some((passport, nick)) = &self.naming {
            let ui = self.ui.unwrap();
            ui.set_friend_nick(nick.into());
            ui.set_friend_alias(self.people.lock().alias(*passport).into());
        }
        self.naming.is_some()
    }

    pub fn save_friend(&mut self, alias: &str) -> Result<(), &'static str> {
        if let Some((passport, nick)) = &self.naming {
            self.people.lock().call(*passport, nick, alias)?;
            self.judged();
        }
        Ok(())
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
                format!("Только белый список: {}", yes(room.is_strict())),
                format!("Связь с сервером: {}", yes(row.relay_online)),
                format!("NAT: {}", known(&room.nat)),
                format!("Ошибка: {}", known(&row.error)),
            ];
            let here = room.peers.iter().filter(|peer| peer.access != Access::Away);
            lines.extend(here.map(|peer| {
                let access = match peer.access {
                    Access::Open | Access::Away => "",
                    Access::Banned => ", заблокирован",
                    Access::Alike => ", похож на заблокированного",
                    Access::Unproven => ", без паспорта",
                    Access::Stranger => ", не в белом списке",
                };
                let quality = room.qualities.get(peer.ip.as_str());
                let ping = quality.and_then(Quality::ping);
                format!(
                    "Друг: {}, {}, пинг {}, потери {}%, {}{access}",
                    // The names chosen here are nobody else's business.
                    peer.nick,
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
        room.seen.clear();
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
        self.show_peers(index);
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
    fn is_strict(&self) -> bool {
        self.strict.load(Ordering::Relaxed)
    }

    /// Writes down who is here now. Says whether anybody has come or gone.
    fn remember(&mut self, peers: &[Peer], now: u64, people: &Shared) -> bool {
        let people = people.lock();
        let passports = |peers: &[Peer]| -> Vec<Passport> {
            // Someone who looks like a banned one is not known here yet.
            let known = peers.iter().filter_map(|peer| peer.passport);
            known
                .filter(|passport| people.find(*passport).is_some())
                .collect()
        };
        let (before, present) = (passports(&self.seen), passports(peers));
        for passport in &present {
            match self.met.iter_mut().find(|met| met.passport == *passport) {
                Some(met) => met.at = now,
                None => self.met.push(Met {
                    passport: *passport,
                    at: now,
                }),
            }
        }
        let missing = |some: &[Passport], all: &[Passport]| some.iter().any(|p| !all.contains(p));
        missing(&before, &present) || missing(&present, &before)
    }

    /// Remembers what the core says and gives back the friends who have just come.
    fn learn(&mut self, snapshot: &Snapshot, people: &People) -> Vec<String> {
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
        let strict = self.is_strict();
        let open =
            |peer: &&Peer| people.verdict_in(strict, peer.passport, &peer.name) == Verdict::Open;
        let peers: Vec<&Peer> = peers.iter().filter(open).collect();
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
        // The number of a namesake is known only with the passport.
        let settled = |peer: &&&Peer| {
            peer.passport.is_some() || self.qualities[&peer.ip].since.elapsed() > PROVING
        };
        let present = peers.iter().filter(settled).map(|peer| {
            let key = peer.passport.map(|passport| format!("{passport:?}"));
            let key = key.unwrap_or_else(|| peer.name.clone());
            (key, people.label(peer.passport, &peer.name))
        });
        let present: Vec<_> = present.collect();
        // Without the relay and friends it is this computer that has lost the network.
        let online =
            !snapshot.my_ip.is_empty() && (snapshot.relay_online || !snapshot.peers.is_empty());
        self.friends.news(online, &present, Instant::now())
    }
}

/// In seconds since 1970.
fn now() -> u64 {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    now.unwrap_or_default().as_secs()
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
pub fn initial(name: &str) -> String {
    let letter = name.chars().find(|c| c.is_alphanumeric());
    letter.map_or("?".into(), |c| c.to_uppercase().collect())
}

fn access(verdict: Verdict) -> Access {
    match verdict {
        Verdict::Open => Access::Open,
        Verdict::Banned => Access::Banned,
        Verdict::Alike => Access::Alike,
        Verdict::Unproven => Access::Unproven,
        Verdict::Stranger => Access::Stranger,
    }
}

/// What is said about a friend who is not let in.
fn refusal(peer: &Peer, verdict: Verdict, quality: Option<&Quality>) -> Option<&'static str> {
    let waited = quality.is_some_and(|quality| quality.since.elapsed() > PROVING);
    Some(match verdict {
        Verdict::Open => return None,
        // The core has the last word.
        Verdict::Banned if !peer.closed => "Блокируем…",
        Verdict::Banned => "Заблокирован",
        Verdict::Alike => "Похож на заблокированного",
        Verdict::Stranger if !peer.closed => "Закрываем доступ…",
        Verdict::Stranger => "Не в белом списке",
        Verdict::Unproven if waited => "Старая версия программы",
        Verdict::Unproven => "Проверяем…",
    })
}

/// Changes only the lines that differ, so the one under the mouse is not rebuilt.
fn sync(
    rows: &VecModel<PeerRow>,
    peers: &[Peer],
    qualities: &HashMap<String, Quality>,
    people: &People,
    strict: bool,
    met: &[Met],
    now: u64,
) {
    let mut peers: Vec<_> = peers
        .iter()
        .map(|peer| (people.verdict_in(strict, peer.passport, &peer.name), peer))
        .collect();
    // Friends first. Among the others, those the person may still have to decide about.
    peers.sort_by_key(|(verdict, _)| match verdict {
        Verdict::Open => 0,
        Verdict::Alike => 1,
        _ => 2,
    });
    let line = |(verdict, peer): (Verdict, &Peer)| {
        let quality = qualities.get(&peer.ip);
        let refusal = refusal(peer, verdict, quality);
        let problem = quality.and_then(Quality::problem);
        let ping = peer.ping_ms.map_or("—".into(), |ms| format!("{ms} мс"));
        let shaky = refusal.is_none() && problem.is_some();
        let (ping, note) = match problem {
            _ if refusal.is_some() => Default::default(),
            Some(Problem::Loss(loss)) => (ping, format!("потери {loss}%")),
            Some(Problem::Jumps(low, high)) => (format!("{low}–{high} мс"), "нестабильно".into()),
            // A direct connection is what everybody expects.
            None if peer.direct => (ping, String::new()),
            None => (ping, "сервер".into()),
        };
        PeerRow {
            initial: initial(&peer.name).into(),
            name: people.label(peer.passport, &peer.name).into(),
            ip: (&peer.ip).into(),
            shaky,
            ping: ping.into(),
            direct: peer.direct,
            note: note.into(),
            refusal: refusal.unwrap_or_default().into(),
            access: access(verdict),
            proven: peer.passport.is_some(),
            listed: people.is_listed(peer.passport),
            nick: (&peer.name).into(),
            fresh: people.is_new(peer.passport, now),
        }
    };
    let open = peers.partition_point(|(verdict, _)| *verdict == Verdict::Open);
    let closed = peers.split_off(open);
    let here = |met: &Met| {
        let mut peers = peers.iter().chain(&closed);
        let name = people.find(met.passport).map(|person| &person.name);
        peers.any(|(_, peer)| match peer.passport {
            Some(passport) => passport == met.passport,
            // Perhaps this one is just about to show the passport.
            None => {
                let quality = qualities.get(&peer.ip);
                let waited = quality.is_some_and(|quality| quality.since.elapsed() > PROVING);
                !waited && name.is_some_and(|name| people::same(name, &peer.name))
            }
        })
    };
    let mut away: Vec<&Met> = met.iter().filter(|met| !here(met)).collect();
    away.sort_by_key(|met| Reverse(met.at));
    let away = away.into_iter().filter_map(|met| {
        let person = people.find(met.passport)?;
        (!person.banned).then(|| PeerRow {
            initial: initial(&person.name).into(),
            name: person.label().into(),
            ip: settings::to_hex(met.passport).into(),
            refusal: ago(met.at, now).into(),
            access: Access::Away,
            proven: true,
            listed: person.listed,
            nick: (&person.name).into(),
            ..Default::default()
        })
    });
    let away: Vec<PeerRow> = away.collect();
    let lines = peers.into_iter().map(line).chain(away);
    let lines: Vec<PeerRow> = lines.chain(closed.into_iter().map(line)).collect();
    let count = lines.len();
    for (index, row) in lines.into_iter().enumerate() {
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
            ..Default::default()
        };
        let mut people = People::default();
        let rows = VecModel::default();
        let shown = |rows: &VecModel<PeerRow>| -> Vec<String> {
            rows.iter()
                .map(|row| {
                    let words = [row.name, row.ping, row.note, row.refusal];
                    let words = words.iter().filter(|word| !word.is_empty());
                    words
                        .map(|word| word.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .collect()
        };
        let mut qualities = HashMap::new();
        sync(
            &rows,
            &[peer("а", 1), peer("б", 2)],
            &qualities,
            &people,
            false,
            &[],
            0,
        );
        assert_eq!(shown(&rows), ["а 1 мс", "б 2 мс"]);
        sync(&rows, &[peer("б", 5)], &qualities, &people, false, &[], 0);
        assert_eq!(shown(&rows), ["б 5 мс"]);
        let mut quality = Quality::new();
        quality.add(Some(5), 4);
        qualities.insert("10.64.0.1".into(), quality);
        sync(&rows, &[peer("б", 5)], &qualities, &people, false, &[], 0);
        assert_eq!(shown(&rows), ["б 5 мс потери 4%"]);
        let mut far = peer("б", 48);
        far.direct = false;
        sync(&rows, &[far], &HashMap::new(), &people, false, &[], 0);
        assert_eq!(shown(&rows), ["б 48 мс сервер"]);
        let mut quality = Quality::new();
        for ping in [10, 90, 11, 120, 10, 95, 12, 11] {
            quality.add(Some(ping), 0);
        }
        qualities.insert("10.64.0.1".into(), quality);
        sync(&rows, &[peer("б", 11)], &qualities, &people, false, &[], 0);
        assert_eq!(shown(&rows), ["б 10–120 мс нестабильно"]);
        people.ban(None, "а");
        let mut peers = vec![peer("а", 1), peer("б", 2)];
        sync(&rows, &peers, &HashMap::new(), &people, false, &[], 0);
        assert_eq!(shown(&rows), ["а Блокируем…", "б Проверяем…"]);
        peers[0].closed = true;
        peers[1].passport = Some([1; 32]);
        sync(&rows, &peers, &HashMap::new(), &people, false, &[], 0);
        assert_eq!(shown(&rows), ["б 2 мс", "а Заблокирован"]);
        sync(&rows, &peers, &HashMap::new(), &people, true, &[], 0);
        assert_eq!(shown(&rows), ["а Заблокирован", "б Закрываем доступ…"]);
        peers[1].closed = true;
        sync(&rows, &peers, &HashMap::new(), &people, true, &[], 0);
        assert_eq!(shown(&rows), ["а Заблокирован", "б Не в белом списке"]);
        people.list([1; 32], "б", true);
        sync(&rows, &peers, &HashMap::new(), &people, true, &[], 0);
        assert_eq!(shown(&rows), ["б 2 мс", "а Заблокирован"]);
        people.meet(&[([2; 32], "в")], 100);
        people.call([1; 32], "б", "Боря").unwrap();
        peers[0] = peer("в", 3);
        peers[0].passport = Some([2; 32]);
        sync(&rows, &peers, &HashMap::new(), &people, false, &[], 100);
        assert_eq!(shown(&rows), ["в 3 мс", "Боря 2 мс"]);
        let marks: Vec<_> = rows.iter().map(|row| (row.nick, row.fresh)).collect();
        assert_eq!(marks, [("в".into(), true), ("б".into(), false)]);
    }

    #[test]
    fn those_who_are_away_stay_in_the_list() {
        let peer = |id: u8, name: &str| Peer {
            name: name.into(),
            ip: format!("10.64.0.{id}"),
            passport: Some([id; 32]),
            closed: true,
            ..Default::default()
        };
        let met = |id: u8, at| Met {
            passport: [id; 32],
            at,
        };
        let shown = |rows: &VecModel<PeerRow>| -> Vec<(String, Access)> {
            let rows = rows.iter();
            rows.map(|row| (row.name.into(), row.access)).collect()
        };
        let mut people = People::default();
        let names = ["", "Аня", "Костя", "Лена", "Петя"];
        for id in 1..=4 {
            people.meet(&[([id; 32], names[id as usize])], 0);
        }
        people.ban(Some([4; 32]), "Петя");
        let rows = VecModel::default();
        // Nobody knows the passport 9.
        let seen = [met(1, 5), met(2, 50), met(3, 70), met(4, 5), met(9, 5)];
        let mut peers = vec![peer(4, "Петя"), peer(5, "петя"), peer(1, "Аня")];
        let none = HashMap::new();
        sync(&rows, &peers, &none, &people, false, &seen, 100);
        let named = |name: &str, access| (name.to_owned(), access);
        let expected = [
            named("Аня", Access::Open),
            named("Лена", Access::Away),
            named("Костя", Access::Away),
            named("петя", Access::Alike),
            named("Петя", Access::Banned),
        ];
        assert_eq!(shown(&rows), expected);
        assert_eq!(rows.row_data(1).unwrap().refusal, "Только что");
        // Костя is back and is about to show the passport.
        peers[1] = peer(2, "Костя");
        peers[1].passport = None;
        sync(&rows, &peers, &none, &people, false, &seen, 100);
        assert!(!shown(&rows).contains(&named("Костя", Access::Away)));
        // Everybody has left.
        sync(&rows, &[], &none, &people, false, &seen, 100);
        let names: Vec<_> = rows.iter().map(|row| row.name).collect();
        assert_eq!(names, ["Лена", "Костя", "Аня"]);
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
