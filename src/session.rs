//! Runs easytier-core for one room and reports what it sees.

use std::{
    fs::{self, File},
    io,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde_json::Value;

use crate::{firewall, invite::Invite, platform, room};

const TICK: Duration = Duration::from_millis(50);
/// Friends usually appear within this time after the start.
const SETTLING: Duration = Duration::from_secs(30);
const START_TIMEOUT: Duration = Duration::from_secs(20);
const KEPT_IDS: usize = 8;
/// What the core writes to its log when Windows refuses the network adapter. The core stays in
/// the room without an address and keeps trying.
const NO_ADAPTER: &str = "Failed to create adapter";

/// Nobody looks at a minimized window, so the rooms are asked less often.
pub static MINIMIZED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, PartialEq)]
pub struct Peer {
    pub name: String,
    pub ip: String,
    pub ping_ms: Option<u32>,
    /// Percent of lost packets. Behind the relay only the way to the relay is known.
    pub loss: u32,
    pub direct: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct Snapshot {
    pub my_ip: String,
    pub relay_online: bool,
    pub peers: Vec<Peer>,
    /// How the router of this computer treats connections, in the words of the core.
    pub nat: String,
    /// The firewall keeps friends out of the games here.
    pub blocked: bool,
    /// Why there is no address yet, if the reason is known.
    pub problem: String,
}

pub enum Event {
    Update(Snapshot),
    Failed(String),
}

pub struct Session {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    /// `previous` is the same room's last run. It is shut down first, so two cores never
    /// share the adapter.
    pub fn start(
        previous: Option<Session>,
        nick: String,
        invite: Invite,
        on_event: impl Fn(Event) + Send + 'static,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = thread::spawn(move || {
            drop(previous);
            if let Err(message) = run(&nick, &invite, &stopped, &on_event)
                && !stopped.load(Ordering::Relaxed)
            {
                on_event(Event::Failed(message));
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }

    /// Asks the core to stop without waiting; dropping the session waits.
    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    nick: &str,
    invite: &Invite,
    stop: &AtomicBool,
    on_event: &impl Fn(Event),
) -> Result<(), String> {
    let bin = bin_dir().ok_or("Рядом с программой нет easytier-core. Переустановите её.")?;
    let core = bin.join(platform::CORE);
    let no_tun = std::env::var_os("CONNECTICUS_NO_TUN").is_some();
    if !no_tun {
        platform::check_rights(&core)?;
    }

    let keys = room::credentials(invite.server.prefix(), &invite.room, &invite.password);
    let port = free_port().map_err(|e| format!("Не удалось открыть локальный порт: {e}"))?;
    let rpc = format!("127.0.0.1:{port}");
    let log_path = crate::data_dir().join(format!("room-{}.log", keys.id));
    let log =
        platform::private_file(&log_path).map_err(|e| format!("Не удалось создать журнал: {e}"))?;

    let relay = &invite.server.address;
    let mut command = platform::core_command(&core);
    command
        // Secrets go through the environment: arguments are visible to every local user.
        .env("ET_NETWORK_NAME", &keys.network)
        .env("ET_NETWORK_SECRET", &keys.secret)
        .args([
            "--hostname",
            nick,
            "--rpc-portal",
            &rpc,
            "--dhcp",
            &keys.subnet,
            "--dev-name",
            &format!("cnct-{}", keys.id),
        ])
        .args(["--listeners", "tcp://0.0.0.0:0", "udp://0.0.0.0:0"])
        .args([
            "--peers",
            &format!("tcp://{relay}"),
            &format!("udp://{relay}"),
        ])
        .args(["--console-log-level", "warn"])
        .arg("--state-dir")
        .arg(crate::data_dir())
        .current_dir(&bin);
    if no_tun {
        command.args(["--no-tun", "true"]);
    } else if cfg!(windows) {
        command.args(["--enable-udp-broadcast-relay", "true"]);
    }
    let mut child =
        spawn(command, log).map_err(|e| format!("Не удалось запустить easytier-core: {e}"))?;

    let result = watch(&mut child, &bin, &rpc, &log_path, stop, on_event);
    platform::stop(&mut child);
    result
}

fn spawn(mut command: Command, log: File) -> io::Result<Child> {
    let child = command.stdout(log.try_clone()?).stderr(log).spawn()?;
    platform::die_with_us(&child);
    Ok(child)
}

fn watch(
    child: &mut Child,
    bin: &Path,
    rpc: &str,
    log: &Path,
    stop: &AtomicBool,
    on_event: &impl Fn(Event),
) -> Result<(), String> {
    let started = Instant::now();
    let mut answered = false;
    let mut connected = false;
    let mut no_adapter = false;
    let mut asked: Option<Instant> = None;
    let ids = log.with_extension("ids");
    let saved = fs::read_to_string(&ids).unwrap_or_default();
    let mut mine: Vec<String> = saved.lines().map(Into::into).collect();
    while !stop.load(Ordering::Relaxed) {
        if child.try_wait().is_ok_and(|status| status.is_some()) {
            return Err(format!("Сеть остановилась. Подробности: {}", log.display()));
        }
        let pause = pause(
            connected && started.elapsed() > SETTLING,
            MINIMIZED.load(Ordering::Relaxed),
        );
        if asked.is_some_and(|asked| asked.elapsed() < pause) {
            thread::sleep(TICK);
            continue;
        }
        let known = mine.len();
        if let Some(mut snapshot) = query(bin, rpc, &mut mine) {
            if mine.len() > known {
                // Without the file an old run may show up as a friend for a minute, no more.
                let recent = &mine[mine.len().saturating_sub(KEPT_IDS)..];
                let _ = fs::write(&ids, recent.join("\n"));
            }
            answered = true;
            connected = !snapshot.my_ip.is_empty();
            if !connected {
                no_adapter = no_adapter || lacks_adapter(log);
                if no_adapter {
                    snapshot.problem =
                        "Windows не смогла создать сетевой адаптер. Перезагрузите компьютер."
                            .into();
                }
            }
            snapshot.blocked = connected && firewall::blocks(&snapshot.my_ip);
            on_event(Event::Update(snapshot));
        } else if !answered && started.elapsed() > START_TIMEOUT {
            return Err(format!(
                "Сеть не запустилась. Подробности: {}",
                log.display()
            ));
        }
        asked = Some(Instant::now());
    }
    Ok(())
}

fn lacks_adapter(log: &Path) -> bool {
    // The log may hold bytes that are not UTF-8: Windows describes errors in its own encoding.
    fs::read(log).is_ok_and(|text| String::from_utf8_lossy(&text).contains(NO_ADAPTER))
}

/// Time between two questions to the core.
fn pause(settled: bool, minimized: bool) -> Duration {
    Duration::from_millis(match (settled, minimized) {
        (false, _) => 1500,
        (true, false) => 5000,
        (true, true) => 15000,
    })
}

fn query(bin: &Path, rpc: &str, mine: &mut Vec<String>) -> Option<Snapshot> {
    let mut command = Command::new(bin.join(platform::CLI));
    platform::hide_console(&mut command);
    let out = command
        .args(["-p", rpc, "-o", "json", "peer"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| parse(&out.stdout, mine))?
}

/// `mine` collects the ids this computer had in the room, a new one for every run. The relay
/// remembers a finished run for a while, and it must not look like a friend.
fn parse(json: &[u8], mine: &mut Vec<String>) -> Option<Snapshot> {
    let rows: Vec<Value> = serde_json::from_slice(json).ok()?;
    for row in rows.iter().filter(|row| row["cost"] == "Local") {
        if let Some(id) = row["id"].as_str()
            && !mine.iter().any(|known| known == id)
        {
            mine.push(id.into());
        }
    }
    let loss = |row: &Value| {
        let text = row["loss_rate"].as_str().unwrap_or_default();
        text.trim_end_matches('%').parse::<f64>().unwrap_or(0.0)
    };
    let is_relay = |row: &Value| {
        let name = row["hostname"].as_str().unwrap_or_default();
        name.starts_with("PublicServer_")
    };
    let relay_loss = rows.iter().filter(|row| is_relay(row)).map(loss);
    let relay_loss = relay_loss.fold(0.0, f64::max);
    let mut snapshot = Snapshot::default();
    for row in &rows {
        let text = |key: &str| row[key].as_str().unwrap_or_default();
        let (ip, cost) = (text("ipv4"), text("cost"));
        if cost == "Local" {
            snapshot.my_ip = ip.into();
            snapshot.nat = text("nat_type").into();
        } else if is_relay(row) {
            snapshot.relay_online = true;
        } else if !ip.is_empty() && !mine.iter().any(|id| id == text("id")) {
            snapshot.peers.push(Peer {
                name: text("hostname").into(),
                ip: ip.into(),
                ping_ms: text("lat_ms")
                    .parse::<f64>()
                    .ok()
                    .map(|ms| ms.round().max(1.0) as u32),
                loss: if cost == "p2p" { loss(row) } else { relay_loss }.round() as u32,
                direct: cost == "p2p",
            });
        }
    }
    snapshot
        .peers
        .sort_by(|a, b| (&a.name, &a.ip).cmp(&(&b.name, &b.ip)));
    Some(snapshot)
}

fn free_port() -> io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

fn bin_dir() -> Option<PathBuf> {
    let dir = match std::env::var_os("CONNECTICUS_CORE_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => std::env::current_exe()
            .ok()?
            .canonicalize()
            .ok()?
            .parent()?
            .to_owned(),
    };
    dir.join(platform::CORE).is_file().then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_easytier_peer_list() {
        let json = r#"[
          {"ipv4":"10.126.126.1","hostname":"Я","cost":"Local","lat_ms":"-","loss_rate":"-","nat_type":"FullCone"},
          {"ipv4":"","hostname":"PublicServer_relay","cost":"p2p","lat_ms":"8.47","loss_rate":"3.0%"},
          {"ipv4":"10.126.126.3","hostname":"Петя","cost":"relay(2)","lat_ms":"16.00","loss_rate":"0.0%"},
          {"ipv4":"10.126.126.2","hostname":"Вася","cost":"p2p","lat_ms":"0.07","loss_rate":"1.0%"}
        ]"#;
        let peer = |name: &str, ip: &str, ping, loss, direct| Peer {
            name: name.into(),
            ip: ip.into(),
            ping_ms: Some(ping),
            loss,
            direct,
        };
        assert_eq!(
            parse(json.as_bytes(), &mut Vec::new()).unwrap(),
            Snapshot {
                my_ip: "10.126.126.1".into(),
                relay_online: true,
                peers: vec![
                    peer("Вася", "10.126.126.2", 1, 1, true),
                    peer("Петя", "10.126.126.3", 16, 3, false),
                ],
                nat: "FullCone".into(),
                blocked: false,
                problem: String::new(),
            }
        );
    }

    #[test]
    fn finds_the_adapter_error_in_the_log() {
        let log = std::env::temp_dir().join(format!("connecticus-log-{}", std::process::id()));
        fs::write(&log, b"WARN dns \xc7\xe0\n").unwrap();
        assert!(!lacks_adapter(&log));
        let line =
            b"\xc7\xe0\nERROR tun device error err=rust tun error Failed to create adapter\n";
        fs::write(&log, line).unwrap();
        assert!(lacks_adapter(&log));
        fs::remove_file(&log).unwrap();
        assert!(!lacks_adapter(&log));
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(parse(b"error: connection refused", &mut Vec::new()), None);
    }

    #[test]
    fn earlier_runs_are_not_friends() {
        let mut mine = Vec::new();
        parse(
            br#"[{"id":"1","ipv4":"10.64.0.1","cost":"Local"}]"#,
            &mut mine,
        );
        let json = r#"[
          {"id":"1","ipv4":"10.64.0.1","hostname":"Я","cost":"relay(2)"},
          {"id":"3","ipv4":"10.64.0.3","hostname":"Я","cost":"p2p"},
          {"id":"2","ipv4":"10.64.0.2","hostname":"Я","cost":"Local"}
        ]"#;
        let snapshot = parse(json.as_bytes(), &mut mine).unwrap();
        let ips: Vec<_> = snapshot.peers.iter().map(|peer| &peer.ip).collect();
        assert_eq!(ips, ["10.64.0.3"]);
        assert_eq!(mine, ["1", "2"]);
    }
}
