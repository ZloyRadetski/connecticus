//! Decides which friends are news. A short break in the connection is not.

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// Whoever is in the room right after joining was there already.
const ARRIVAL: Duration = Duration::from_secs(20);
/// Someone who comes back this soon has not really left.
const BREAK: Duration = Duration::from_secs(5 * 60);
/// Updates come far more often, so after such a silence the computer has been asleep.
const ASLEEP: Duration = Duration::from_secs(2 * 60);

#[derive(Default)]
pub struct Friends {
    joined: Option<Instant>,
    updated: Option<Instant>,
    /// When each friend was seen last. By the key, because names change.
    seen: HashMap<String, Instant>,
}

impl Friends {
    /// Takes the key and the name of everybody in the room and gives back the names of those
    /// who have just come.
    pub fn news(
        &mut self,
        online: bool,
        present: &[(String, String)],
        now: Instant,
    ) -> Vec<String> {
        let last = self.updated.replace(now);
        if !online || last.is_some_and(|last| now.duration_since(last) > ASLEEP) {
            self.joined = None;
        }
        if !online {
            return Vec::new();
        }
        let joined = *self.joined.get_or_insert(now);
        self.seen
            .retain(|_, last| now.duration_since(*last) < BREAK);
        let mut news = Vec::new();
        for (key, name) in present {
            let known = self.seen.insert(key.clone(), now).is_some();
            if !known && now.duration_since(joined) >= ARRIVAL {
                news.push(name.clone());
            }
        }
        news
    }
}

/// "Петя в сети", "Петя и Вася в сети", "Петя, Вася и ещё 2 в сети".
pub fn sentence(names: &[String]) -> String {
    let who = match names {
        [] => return String::new(),
        [one] => one.clone(),
        [one, two] => format!("{one} и {two}"),
        [one, two, rest @ ..] => format!("{one}, {two} и ещё {}", rest.len()),
    };
    format!("{who} в сети")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_arrivals_are_news() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let room = |names: &[&str]| -> Vec<_> {
            let pair = |name: &&str| (name.to_string(), name.to_string());
            names.iter().map(pair).collect()
        };
        let mut friends = Friends::default();
        assert!(friends.news(false, &room(&[]), at(0)).is_empty());
        assert!(friends.news(true, &room(&["Петя"]), at(5)).is_empty());
        assert_eq!(
            friends.news(true, &room(&["Вася", "Петя"]), at(60)),
            ["Вася"]
        );
        assert!(
            friends
                .news(true, &room(&["Вася", "Петя"]), at(65))
                .is_empty()
        );
        // Вася drops out for a minute, and then for good.
        assert!(friends.news(true, &room(&["Петя"]), at(70)).is_empty());
        assert!(
            friends
                .news(true, &room(&["Вася", "Петя"]), at(130))
                .is_empty()
        );
        for seconds in (140..=500).step_by(60) {
            assert!(friends.news(true, &room(&["Петя"]), at(seconds)).is_empty());
        }
        assert_eq!(
            friends.news(true, &room(&["Вася", "Петя"]), at(505)),
            ["Вася"]
        );
        // Nobody has come while the computer was asleep.
        assert!(
            friends
                .news(true, &room(&["Петя", "Оля"]), at(5000))
                .is_empty()
        );
        assert_eq!(friends.news(true, &room(&["Вася"]), at(5030)), ["Вася"]);
        // Joining again is silent.
        assert!(friends.news(false, &room(&[]), at(5031)).is_empty());
        assert!(friends.news(true, &room(&["Лёха"]), at(5032)).is_empty());
        // A new name is not a new friend.
        let renamed = [("Лёха".to_string(), "Алексей".to_string())];
        assert!(friends.news(true, &renamed, at(5060)).is_empty());
    }

    #[test]
    fn names_make_a_sentence() {
        let say =
            |names: &[&str]| sentence(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
        assert_eq!(say(&["Петя"]), "Петя в сети");
        assert_eq!(say(&["Петя", "Вася"]), "Петя и Вася в сети");
        assert_eq!(say(&["а", "б", "в", "г"]), "а, б и ещё 2 в сети");
    }
}
