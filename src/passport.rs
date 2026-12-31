//! Tells people apart by a key that every copy of the app makes for itself. Names repeat and
//! addresses change, and the key stays.
//!
//! Both sides use the same UDP port and both ask, so each firewall takes the packets of the
//! friend for answers to its own and lets them in.

use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr, UdpSocket},
    path::Path,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use crate::platform;

/// The public half of the key.
pub type Passport = [u8; 32];
type Nonce = [u8; 16];

pub const PORT: u16 = 11019;
const ASK: &[u8; 5] = b"cnpA1";
const PROOF: &[u8; 5] = b"cnpP1";
/// How long the desk may take to notice that it has to stop.
const WAIT: Duration = Duration::from_millis(200);
const ASK_STRANGERS: Duration = Duration::from_millis(500);
/// Known friends are asked as well: it keeps their way through the firewall open and notices
/// when somebody else takes the address.
const ASK_FRIENDS: Duration = Duration::from_secs(2);
/// A few lost packets are not a reason to forget a friend.
const VALID: Duration = Duration::from_secs(15);

/// The key of this computer. When it cannot be saved, the next launch gets another one.
pub fn key() -> SigningKey {
    load(&crate::data_dir().join("passport.key"))
}

fn load(path: &Path) -> SigningKey {
    let saved = fs::read(path);
    if let Ok(bytes) = &saved
        && let Ok(bytes) = bytes.as_slice().try_into()
    {
        return SigningKey::from_bytes(bytes);
    }
    let bytes = random();
    // A key that exists but cannot be read may work next time.
    if saved.is_ok() || saved.is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
        let temporary = path.with_extension("tmp");
        let written = platform::private_file(&temporary).and_then(|mut file| {
            file.write_all(&bytes)?;
            file.sync_all()
        });
        if written.is_ok() {
            let _ = fs::rename(temporary, path);
        }
    }
    SigningKey::from_bytes(&bytes)
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system gives random numbers");
    bytes
}

/// Both addresses are signed: an answer fetched from someone else names the wrong ones.
fn statement(nonce: &[u8], signer: Ipv4Addr, asker: Ipv4Addr) -> Vec<u8> {
    let title = b"connecticus passport 1".as_slice();
    [title, nonce, &signer.octets(), &asker.octets()].concat()
}

fn prove(key: &SigningKey, nonce: &[u8], me: Ipv4Addr, asker: Ipv4Addr) -> Vec<u8> {
    let sign = key.sign(&statement(nonce, me, asker));
    let passport = key.verifying_key();
    [PROOF, nonce, passport.as_bytes(), &sign.to_bytes()].concat()
}

/// The passport, if the packet from `from` answers `nonce`, which `me` has sent there.
fn check(packet: &[u8], nonce: &Nonce, from: Ipv4Addr, me: Ipv4Addr) -> Option<Passport> {
    let rest = packet.strip_prefix(PROOF)?.strip_prefix(nonce)?;
    let (passport, sign) = rest.split_at_checked(32)?;
    let passport = passport.try_into().ok()?;
    let sign = Signature::from_slice(sign).ok()?;
    let key = VerifyingKey::from_bytes(&passport).ok()?;
    key.verify_strict(&statement(nonce, from, me), &sign).ok()?;
    Some(passport)
}

struct Friend {
    /// The run of the core that has the address.
    id: String,
    nonce: Nonce,
    asked: Option<Instant>,
    proof: Option<(Passport, Instant)>,
}

impl Friend {
    fn passport(&self) -> Option<Passport> {
        let (passport, at) = self.proof?;
        (at.elapsed() < VALID).then_some(passport)
    }
}

type Friends = Arc<Mutex<HashMap<Ipv4Addr, Friend>>>;

/// Checks the passports of one room and shows the own one, until it is dropped.
pub struct Desk {
    pub me: Ipv4Addr,
    friends: Friends,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Desk {
    pub fn open(key: Arc<SigningKey>, me: Ipv4Addr) -> io::Result<Self> {
        let socket = UdpSocket::bind((me, PORT))?;
        socket.set_read_timeout(Some(WAIT))?;
        let (friends, stop) = (Friends::default(), Arc::new(AtomicBool::new(false)));
        let thread = thread::spawn({
            let (friends, stop) = (friends.clone(), stop.clone());
            move || {
                while !stop.load(Ordering::Relaxed) {
                    serve(&socket, &key, me, &friends);
                }
            }
        });
        Ok(Self {
            me,
            friends,
            stop,
            thread: Some(thread),
        })
    }

    /// Who is in the room now, by address and run. The others are forgotten.
    pub fn meet(&self, present: &[(Ipv4Addr, &str)]) {
        let mut friends = lock(&self.friends);
        friends.retain(|ip, friend| present.contains(&(*ip, &friend.id)));
        for (ip, id) in present {
            friends.entry(*ip).or_insert_with(|| Friend {
                id: (*id).into(),
                nonce: random(),
                asked: None,
                proof: None,
            });
        }
    }

    pub fn passport(&self, ip: Ipv4Addr) -> Option<Passport> {
        lock(&self.friends).get(&ip)?.passport()
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn lock(friends: &Friends) -> MutexGuard<'_, HashMap<Ipv4Addr, Friend>> {
    friends.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Asks whoever it is time to ask and handles one packet.
fn serve(socket: &UdpSocket, key: &SigningKey, me: Ipv4Addr, friends: &Friends) {
    for (ip, friend) in lock(friends).iter_mut() {
        let pause = if friend.passport().is_some() {
            ASK_FRIENDS
        } else {
            ASK_STRANGERS
        };
        if friend.asked.is_none_or(|asked| asked.elapsed() >= pause) {
            friend.asked = Some(Instant::now());
            let _ = socket.send_to(&[ASK.as_slice(), &friend.nonce].concat(), (*ip, PORT));
        }
    }
    let mut buffer = [0; 256];
    let (size, from) = match socket.recv_from(&mut buffer) {
        Ok((size, SocketAddr::V4(from))) => (size, from),
        Ok(_) => return,
        Err(error) => {
            // Windows reports a friend who could not be reached earlier right here. Without
            // the pause a broken socket would keep the processor busy.
            if !matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) {
                thread::sleep(Duration::from_millis(20));
            }
            return;
        }
    };
    let (packet, ip) = (&buffer[..size], *from.ip());
    let question = packet.strip_prefix(ASK);
    if let Some(nonce) = question.filter(|nonce| nonce.len() == size_of::<Nonce>()) {
        let _ = socket.send_to(&prove(key, nonce, me, ip), from);
    } else if let Some(friend) = lock(friends).get_mut(&ip)
        && let Some(passport) = check(packet, &friend.nonce, ip, me)
    {
        friend.nonce = random();
        friend.proof = Some((passport, Instant::now()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Ipv4Addr = Ipv4Addr::new(127, 0, 64, 1);
    const B: Ipv4Addr = Ipv4Addr::new(127, 0, 64, 2);
    const THIEF: Ipv4Addr = Ipv4Addr::new(127, 0, 64, 3);

    fn new_key() -> SigningKey {
        SigningKey::from_bytes(&random())
    }

    #[test]
    fn only_the_owner_of_the_passport_passes() {
        let (b, thief, nonce) = (new_key(), new_key(), random());
        let honest = prove(&b, &nonce, B, A);
        let passport = b.verifying_key().to_bytes();
        assert_eq!(check(&honest, &nonce, B, A), Some(passport));
        // An old answer, or the same answer from another address.
        assert_eq!(check(&honest, &random(), B, A), None);
        assert_eq!(check(&honest, &nonce, THIEF, A), None);
        // The thief passes the question on to B, and B signs the address of the thief.
        let relayed = prove(&b, &nonce, B, THIEF);
        assert_eq!(check(&relayed, &nonce, THIEF, A), None);
        // The passport of B over a signature of the thief.
        let mut forged = prove(&thief, &nonce, THIEF, A);
        forged[21..53].copy_from_slice(&passport);
        assert_eq!(check(&forged, &nonce, THIEF, A), None);
        for size in 0..honest.len() {
            assert_eq!(check(&honest[..size], &nonce, B, A), None);
        }
    }

    #[test]
    fn friends_learn_each_other() {
        let (a, b) = (Arc::new(new_key()), Arc::new(new_key()));
        let (at_a, at_b) = (
            Desk::open(a.clone(), A).unwrap(),
            Desk::open(b.clone(), B).unwrap(),
        );
        at_a.meet(&[(B, "1"), (THIEF, "2")]);
        at_b.meet(&[(A, "3")]);
        let started = Instant::now();
        while (at_a.passport(B).is_none() || at_b.passport(A).is_none())
            && started.elapsed() < Duration::from_secs(5)
        {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(at_a.passport(B), Some(b.verifying_key().to_bytes()));
        assert_eq!(at_b.passport(A), Some(a.verifying_key().to_bytes()));
        assert_eq!(at_a.passport(THIEF), None);
        // Another run took the address, so the check starts over.
        drop(at_b);
        at_a.meet(&[(B, "4")]);
        assert_eq!(at_a.passport(B), None);
    }

    #[test]
    fn the_key_stays_the_same() {
        let path = std::env::temp_dir().join(format!("connecticus-key-{}", std::process::id()));
        let key = load(&path);
        assert_eq!(load(&path), key);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Half a file is no key.
        fs::write(&path, [1; 7]).unwrap();
        let key = load(&path);
        assert_eq!(load(&path), key);
        fs::remove_file(&path).unwrap();
    }
}
