#![cfg_attr(windows, windows_subsystem = "windows")]

mod ago;
mod firewall;
mod friends;
mod guard;
mod invite;
mod passport;
mod people;
mod platform;
mod quality;
mod report;
mod room;
mod rooms;
mod search;
mod session;
mod settings;
mod update;

use std::{
    cell::RefCell,
    fs::{self, File, TryLockError},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::atomic::Ordering,
    thread,
    time::Duration,
};

use invite::{Invite, Server};
use rooms::Rooms;
use session::Session;
use slint::{ComponentHandle, Model, ModelRc, Timer, TimerMode};

slint::include_modules!();

const MIN_PASSWORD: usize = 6;
/// The argument the system starts the app with at login: no window, only the tray icon.
pub const IN_TRAY: &str = "--tray";

type Shared = Rc<RefCell<Rooms>>;

fn main() -> Result<(), slint::PlatformError> {
    let _ = fs::create_dir_all(data_dir());
    let argument = std::env::args_os().nth(1);
    let mut in_tray = argument.as_deref().is_some_and(|a| a == IN_TRAY);
    // Opening a file while the app is running hands the file over to the running window.
    let opened = argument.filter(|_| !in_tray).map(|path| {
        // An unreadable file becomes a text that the window will reject with a message.
        invite::read(Path::new(&path)).unwrap_or_default()
    });
    let Ok(lock) = lock() else {
        if !in_tray {
            hand_over(opened);
        }
        return Ok(());
    };
    let lock = Rc::new(RefCell::new(lock));
    platform::register_file_type();
    // Without a tray icon there would be no way to reach a hidden window.
    in_tray = in_tray && platform::wait_for_tray();

    let ui = App::new()?;
    let _ = slint::set_xdg_app_id("connecticus");
    ui.set_version(env!("CARGO_PKG_VERSION").into());

    let mut settings = settings::load();
    if settings.nick.is_empty() {
        settings.nick = user_name();
    }
    ui.set_nick((&settings.nick).into());
    ui.set_initial(rooms::initial(&settings.nick).into());
    ui.set_theme(settings.theme);
    ui.set_notifications(settings.notifications);
    ui.invoke_apply_theme(settings.theme);
    let rooms: Shared = Rc::new(RefCell::new(Rooms::new(&ui, settings)));
    wire_rooms(&ui, &rooms);
    wire_bans(&ui, &rooms);
    wire_whitelist(&ui, &rooms);
    wire_friend(&ui, &rooms);
    wire_search(&ui);
    wire_hints(&ui, &rooms);
    wire_settings(&ui, &rooms);
    rooms.borrow_mut().resume();

    let release: Rc<RefCell<Option<update::Release>>> = Rc::default();
    watch_updates(&ui);
    ui.on_update_found({
        let (weak, release) = (ui.as_weak(), release.clone());
        move |version, sha256| {
            *release.borrow_mut() = Some(update::Release::new(&version, &sha256));
            weak.unwrap().set_update_version(version);
        }
    });
    ui.on_update({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move || {
            let Some(release) = release.borrow().clone() else {
                return;
            };
            let ui = weak.unwrap();
            ui.set_update_progress(-1.0);
            ui.set_updating(true);
            install_update(&ui, release, rooms.borrow_mut().take_sessions());
        }
    });
    ui.on_update_failed({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move |message| {
            let ui = weak.unwrap();
            ui.set_updating(false);
            ui.invoke_fail(message);
            rooms.borrow_mut().resume();
        }
    });
    ui.on_restart(move |program| {
        // The new copy takes the lock over, so it has to be free by now.
        lock.take();
        let _ = Command::new(program.as_str()).spawn();
        let _ = slint::quit_event_loop();
    });

    let inbox = Timer::default();
    inbox.start(TimerMode::Repeated, Duration::from_millis(500), {
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move || {
            let ui = weak.unwrap();
            let unseen = ui.window().is_minimized() || !ui.window().is_visible();
            session::MINIMIZED.store(unseen, Ordering::Relaxed);
            if ui.get_updating() {
                return;
            }
            if let Ok(text) = fs::read_to_string(inbox_file()) {
                let _ = fs::remove_file(inbox_file());
                show_window(&ui);
                if text != SHOW_WINDOW {
                    open(&ui, &rooms, &text);
                }
            }
        }
    });
    if let Some(text) = opened {
        open(&ui, &rooms, &text);
    }

    // Closing the window hides it, and the tray icon keeps the event loop alive. Desktops
    // without a tray do not show the icon, and there closing the window ends the app.
    let tray = Tray::new().ok();
    if let Some(tray) = &tray {
        tray.set_power(ui.get_power());
        let weak = ui.as_weak();
        tray.on_open(move || {
            show_window(&weak.unwrap());
        });
        let weak = ui.as_weak();
        tray.on_toggle(move || {
            let ui = weak.unwrap();
            if !ui.get_updating() {
                ui.invoke_toggle_power();
            }
        });
        tray.on_quit(|| {
            let _ = slint::quit_event_loop();
        });
        let (weak, tray_weak) = (ui.as_weak(), tray.as_weak());
        ui.on_state_changed(move || {
            if let (Some(ui), Some(tray)) = (weak.upgrade(), tray_weak.upgrade()) {
                tray.set_connected(ui.get_connected());
                tray.set_power(ui.get_power());
            }
        });
        let _ = tray.show();
    }

    let result = if in_tray {
        slint::run_event_loop()
    } else {
        ui.run()
    };
    rooms.borrow_mut().rename(nick(&ui));
    let sessions = rooms.borrow_mut().take_sessions();
    rooms::wait(sessions);
    result
}

/// Brings the window back from the tray or the taskbar.
fn show_window(ui: &App) {
    if !ui.window().is_visible() {
        ui.invoke_restore_min_size();
    }
    ui.window().set_minimized(false);
    let _ = ui.show();
}

fn wire_rooms(ui: &App, rooms: &Shared) {
    ui.on_toggle_power({
        let rooms = rooms.clone();
        move || rooms.borrow_mut().toggle_power()
    });
    ui.on_toggle_room({
        let rooms = rooms.clone();
        move |index| rooms.borrow_mut().toggle(index as usize)
    });
    ui.on_remove_room({
        let rooms = rooms.clone();
        move |index| rooms.borrow_mut().remove(index as usize)
    });
    ui.on_events_ready({
        let rooms = rooms.clone();
        move || rooms.borrow_mut().read_events()
    });
    ui.on_add_room({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move |create| {
            let ui = weak.unwrap();
            let server = rooms.borrow().server(ui.get_server() as usize).cloned();
            match new_room(&ui, server, create) {
                Ok(invite) => {
                    rooms.borrow_mut().prefer_server(&invite.server);
                    ui.set_room("".into());
                    ui.set_password("".into());
                    join(&ui, &rooms, invite);
                }
                Err(message) => ui.invoke_fail(message.into()),
            }
        }
    });
    ui.on_open_file({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move || choose_file(weak.unwrap(), rooms.clone())
    });
    ui.on_save_file({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move |index| {
            if let Some(invite) = rooms.borrow().invite(index as usize) {
                save_file(weak.unwrap(), invite.clone());
            }
        }
    });
    ui.on_invite_text({
        let rooms = rooms.clone();
        move |index| {
            let rooms = rooms.borrow();
            let text = rooms.invite(index as usize).map(|invite| {
                format!(
                    "Connecticus\nКомната: {}\nПароль: {}",
                    invite.room, invite.password
                )
            });
            text.unwrap_or_default().into()
        }
    });
}

fn wire_bans(ui: &App, rooms: &Shared) {
    ui.on_ban({
        let rooms = rooms.clone();
        move |index, ip| rooms.borrow_mut().ban(index as usize, &ip)
    });
    ui.on_unban({
        let rooms = rooms.clone();
        move |index, ip| rooms.borrow_mut().unban(index as usize, &ip)
    });
    ui.on_trust({
        let rooms = rooms.clone();
        move |index, ip| rooms.borrow_mut().trust(index as usize, &ip)
    });
    ui.on_unban_at({
        let rooms = rooms.clone();
        move |index| rooms.borrow_mut().unban_at(index as usize)
    });
}

fn wire_whitelist(ui: &App, rooms: &Shared) {
    ui.on_toggle_whitelist({
        let rooms = rooms.clone();
        move || rooms.borrow_mut().toggle_whitelist()
    });
    ui.on_toggle_room_whitelist({
        let rooms = rooms.clone();
        move |index| rooms.borrow_mut().toggle_room_whitelist(index as usize)
    });
    ui.on_list({
        let rooms = rooms.clone();
        move |index, ip, listed| rooms.borrow_mut().list(index as usize, &ip, listed)
    });
    ui.on_unlist_at({
        let rooms = rooms.clone();
        move |index| rooms.borrow_mut().unlist_at(index as usize)
    });
}

fn wire_friend(ui: &App, rooms: &Shared) {
    ui.on_load_friend({
        let rooms = rooms.clone();
        move |index, ip| rooms.borrow_mut().load_friend(index as usize, &ip)
    });
    ui.on_forget({
        let rooms = rooms.clone();
        move |index, id| rooms.borrow_mut().forget(index as usize, &id)
    });
    ui.on_fold_away({
        let rooms = rooms.clone();
        move |index| rooms.borrow_mut().fold_away(index as usize)
    });
    ui.on_save_friend({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move || {
            let ui = weak.unwrap();
            let saved = rooms.borrow_mut().save_friend(&ui.get_friend_alias());
            match saved {
                Ok(()) => ui.invoke_go_home(),
                Err(message) => ui.invoke_fail(message.into()),
            }
        }
    });
}

fn wire_search(ui: &App) {
    ui.on_cut(|name, query| {
        let part = search::find(&name, &query).unwrap_or(0..0);
        Cut {
            before: name[..part.start].into(),
            hit: name[part.clone()].into(),
            after: name[part.end..].into(),
        }
    });
    ui.on_has_friend(|peers, query| has_friend(&peers, &query));
    ui.on_finds(|rooms, query| {
        let found = |room: RoomRow| {
            search::find(&room.name, &query).is_some() || has_friend(&room.peers, &query)
        };
        query.trim().is_empty() || rows(&rooms).any(found)
    });
}

fn has_friend(peers: &ModelRc<PeerRow>, query: &str) -> bool {
    rows(peers).any(|peer| search::find(&peer.name, query).is_some())
}

/// The window asks again when any of the rows changes.
fn rows<T: 'static>(model: &ModelRc<T>) -> impl Iterator<Item = T> {
    model.model_tracker().track_row_count_changes();
    (0..model.row_count()).filter_map(|row| {
        model.model_tracker().track_row_data_changes(row);
        model.row_data(row)
    })
}

fn wire_hints(ui: &App, rooms: &Shared) {
    ui.on_open_firewall({
        let weak = ui.as_weak();
        move || {
            let weak = weak.clone();
            weak.unwrap().set_opening_firewall(true);
            // The system asks for a password meanwhile.
            thread::spawn(move || {
                let result = firewall::open();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_opening_firewall(false);
                    match result {
                        Ok(true) => {
                            ui.invoke_hide_firewall_hint();
                            ui.invoke_say("Доступ открыт. Друзья могут зайти в вашу игру.".into());
                        }
                        Ok(false) => {}
                        Err(message) => ui.invoke_fail(message.into()),
                    }
                });
            });
        }
    });
    ui.on_hide_firewall_hint({
        let rooms = rooms.clone();
        move || rooms.borrow_mut().hide_firewall_hint()
    });
    ui.on_hide_upnp_hint({
        let rooms = rooms.clone();
        move || rooms.borrow_mut().hide_upnp_hint()
    });
    ui.on_save_report({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move || save_report(weak.unwrap(), rooms.clone())
    });
}

fn wire_settings(ui: &App, rooms: &Shared) {
    ui.on_toggle_notifications({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move || {
            let mut rooms = rooms.borrow_mut();
            rooms.notifications = !rooms.notifications;
            weak.unwrap().set_notifications(rooms.notifications);
            rooms.save();
        }
    });
    ui.on_nick_edited({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move || rooms.borrow_mut().rename(nick(&weak.unwrap()))
    });
    ui.on_choose_theme({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move |theme| {
            let ui = weak.unwrap();
            ui.set_theme(theme);
            ui.invoke_apply_theme(theme);
            let mut rooms = rooms.borrow_mut();
            rooms.theme = theme;
            rooms.save();
        }
    });
    // The system knows whether it starts the app, so the settings file does not repeat it.
    let weak = ui.as_weak();
    thread::spawn(move || {
        let on = platform::autostart();
        let _ = weak.upgrade_in_event_loop(move |ui| ui.set_autostart(on));
    });
    ui.on_toggle_autostart({
        let weak = ui.as_weak();
        move || {
            let ui = weak.unwrap();
            let on = !ui.get_autostart();
            match platform::set_autostart(on) {
                Ok(()) => ui.set_autostart(on),
                Err(_) => ui.invoke_fail("Не удалось изменить автозапуск".into()),
            }
        }
    });
    ui.on_load_server({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move |index| {
            let (ui, rooms) = (weak.unwrap(), rooms.borrow());
            let server = usize::try_from(index).ok().and_then(|i| rooms.server(i));
            let (address, key) = server.map_or(("", ""), |s| (&s.address, s.key()));
            ui.set_server_address(address.into());
            ui.set_server_key(key.into());
        }
    });
    ui.on_save_server({
        let (weak, rooms) = (ui.as_weak(), rooms.clone());
        move |index| {
            let ui = weak.unwrap();
            match Server::new(&ui.get_server_address(), &ui.get_server_key()) {
                Ok(server) => {
                    let index = usize::try_from(index).ok();
                    let index = rooms.borrow_mut().save_server(index, server);
                    ui.invoke_server_saved(index as i32);
                }
                Err(message) => ui.invoke_fail(message.into()),
            }
        }
    });
    ui.on_remove_server({
        let rooms = rooms.clone();
        move |index| rooms.borrow_mut().remove_server(index as usize)
    });
}

/// The name from the settings field, tidied up.
fn nick(ui: &App) -> String {
    let mut nick: String = ui.get_nick().trim().chars().take(24).collect();
    if nick.is_empty() {
        nick = user_name();
    }
    ui.set_nick((&nick).into());
    ui.set_initial(rooms::initial(&nick).into());
    nick
}

fn new_room(ui: &App, server: Option<Server>, create: bool) -> Result<Invite, &'static str> {
    let server = server.ok_or("Сначала укажите сервер")?;
    let room = ui.get_room().trim().to_owned();
    if room.is_empty() {
        return Err("Введите название комнаты");
    }
    let mut password = ui.get_password().trim().to_owned();
    if create && password.is_empty() {
        password = room::random_password();
    }
    if password.chars().count() < MIN_PASSWORD {
        return Err("Пароль должен быть не короче 6 символов");
    }
    Ok(Invite {
        server,
        room,
        password,
    })
}

fn join(ui: &App, rooms: &Shared, invite: Invite) {
    let mut rooms = rooms.borrow_mut();
    rooms.rename(nick(ui));
    rooms.add(invite);
    ui.invoke_go_home();
}

/// Applies a `.connecticus` file: joins its room, or takes its server for new rooms.
fn open(ui: &App, rooms: &Shared, text: &str) {
    match Invite::parse(text) {
        Err(message) => ui.invoke_fail(message.into()),
        Ok(invite) if invite.room.is_empty() => {
            {
                let mut rooms = rooms.borrow_mut();
                rooms.prefer_server(&invite.server);
                rooms.save();
            }
            ui.invoke_go_home();
            ui.invoke_say("Сервер сохранён".into());
        }
        Ok(invite) if invite.password.is_empty() => {
            ui.invoke_fail("В файле нет пароля комнаты".into());
        }
        Ok(invite) => {
            // A friend's server joins the list, but one's own stays first.
            rooms.borrow_mut().save_server(None, invite.server.clone());
            join(ui, rooms, invite);
        }
    }
}

fn dialog(ui: &App) -> rfd::AsyncFileDialog {
    rfd::AsyncFileDialog::new()
        .set_parent(&ui.window().window_handle())
        .add_filter("Connecticus", &[invite::EXTENSION])
}

fn choose_file(ui: App, rooms: Shared) {
    let _ = slint::spawn_local(async move {
        if let Some(file) = dialog(&ui).pick_file().await {
            match invite::read(file.path()) {
                Ok(text) => open(&ui, &rooms, &text),
                Err(message) => ui.invoke_fail(message.into()),
            }
        }
    });
}

fn save_file(ui: App, invite: Invite) {
    let _ = slint::spawn_local(async move {
        let dialog = dialog(&ui).set_file_name(invite.file_name());
        if let Some(file) = dialog.save_file().await {
            match fs::write(file.path(), invite.to_text()) {
                Ok(()) => ui.invoke_say("Файл сохранён. Отправьте его другу.".into()),
                Err(_) => ui.invoke_fail("Не удалось сохранить файл".into()),
            }
        }
    });
}

fn save_report(ui: App, rooms: Shared) {
    let _ = slint::spawn_local(async move {
        let dialog = rfd::AsyncFileDialog::new()
            .set_parent(&ui.window().window_handle())
            .add_filter("Текст", &["txt"])
            .set_file_name("connecticus-report.txt");
        let Some(file) = dialog.save_file().await else {
            return;
        };
        let (facts, weak) = (rooms.borrow().describe(), ui.as_weak());
        thread::spawn(move || {
            let saved = fs::write(file.path(), report::text(facts));
            let _ = weak.upgrade_in_event_loop(move |ui| match saved {
                Ok(()) => ui.invoke_say("Отчёт сохранён. Отправьте его тому, кто помогает.".into()),
                Err(_) => ui.invoke_fail("Не удалось сохранить отчёт".into()),
            });
        });
    });
}

fn watch_updates(ui: &App) {
    let weak = ui.as_weak();
    thread::spawn(move || {
        let mut found = update::check();
        update::clean_up();
        // The app can stay in the tray for weeks.
        let release = loop {
            if let Some(release) = found {
                break release;
            }
            thread::sleep(Duration::from_secs(6 * 60 * 60));
            found = update::check();
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.invoke_update_found(release.version.into(), release.sha256.into());
        });
    });
}

fn install_update(ui: &App, release: update::Release, sessions: Vec<Session>) {
    let weak = ui.as_weak();
    thread::spawn(move || {
        // Their core files are about to be replaced.
        rooms::wait(sessions);
        let progress = |share| {
            let _ = weak.upgrade_in_event_loop(move |ui| ui.set_update_progress(share));
        };
        let result = update::install(&release, progress);
        let _ = weak.upgrade_in_event_loop(move |ui| match result {
            Ok(program) => ui.invoke_restart(program.to_string_lossy().as_ref().into()),
            Err(message) => ui.invoke_update_failed(message.into()),
        });
    });
}

/// Held while the app runs. `Err` means another copy already holds it.
/// A folder that cannot be written to is no reason not to start.
fn lock() -> Result<Option<File>, ()> {
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(data_dir().join("lock"));
    let Ok(file) = file else { return Ok(None) };
    if let Err(TryLockError::WouldBlock) = file.try_lock() {
        return Err(());
    }
    let _ = fs::remove_file(inbox_file());
    Ok(Some(file))
}

const SHOW_WINDOW: &str = "show";

fn hand_over(opened: Option<String>) {
    let temporary = data_dir().join("open.tmp");
    let text = opened.as_deref().unwrap_or(SHOW_WINDOW);
    let written =
        platform::private_file(&temporary).and_then(|mut file| file.write_all(text.as_bytes()));
    if written.is_ok() {
        // Renaming keeps the running copy from reading half a file.
        let _ = fs::rename(temporary, inbox_file());
    }
}

fn inbox_file() -> PathBuf {
    data_dir().join("open.txt")
}

fn user_name() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_default()
}

pub fn data_dir() -> PathBuf {
    let var = |key| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else {
        var("XDG_STATE_HOME").or_else(|| Some(var("HOME")?.join(".local/state")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("connecticus")
}
