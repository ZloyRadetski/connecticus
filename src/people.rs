//! Whom this computer knows and whom it does not let in. Everybody decides for themselves:
//! nothing here is sent to the room.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use crate::passport::Passport;

/// Someone met for the first time stays new for this long.
const NEW: Duration = Duration::from_secs(24 * 60 * 60);
/// As long as a nick may be.
const LONGEST: usize = 24;

/// The window changes the list, and the running rooms read it.
#[derive(Clone, Default)]
pub struct Shared(Arc<Mutex<People>>);

impl Shared {
    pub fn new(people: People) -> Self {
        Self(Arc::new(Mutex::new(people)))
    }

    pub fn lock(&self) -> MutexGuard<'_, People> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    /// Unknown only for the banned ones whose app does not show it.
    pub passport: Option<Passport>,
    /// The banned ones keep the name they were banned with.
    pub name: String,
    /// Tells people with the same name apart. The first one is shown without a number.
    pub number: u32,
    pub banned: bool,
    /// In the white list. Only a passport gets there: a name would be easy to take.
    pub listed: bool,
    /// What this friend is called here, whatever the nick is. Empty if nobody has chosen.
    pub alias: String,
    /// When they were met, in seconds since 1970. 0 for those who are not news any more.
    pub since: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    Open,
    Banned,
    /// A new passport with the name of someone banned.
    Alike,
    /// There are bans, and this one has not shown a passport.
    Unproven,
    /// The room is only for the white list, and this one is not there.
    Stranger,
}

/// Somebody who has been in a room.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Met {
    pub passport: Passport,
    /// The last time, in seconds since 1970.
    pub at: u64,
}

/// In the order of acquaintance.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct People(pub Vec<Person>);

impl People {
    pub fn has_bans(&self) -> bool {
        self.banned().next().is_some()
    }

    pub fn banned(&self) -> impl Iterator<Item = &Person> {
        self.0.iter().filter(|person| person.banned)
    }

    pub fn verdict(&self, passport: Option<Passport>, name: &str) -> Verdict {
        let known = passport.and_then(|passport| self.find(passport));
        let alike = self.banned().any(|person| same(&person.name, name));
        match (passport, known) {
            (_, Some(person)) if person.banned => Verdict::Banned,
            (_, Some(_)) => Verdict::Open,
            (Some(_), None) if alike => Verdict::Alike,
            (Some(_), None) => Verdict::Open,
            (None, _) if alike => Verdict::Banned,
            (None, _) if self.has_bans() => Verdict::Unproven,
            (None, _) => Verdict::Open,
        }
    }

    /// The same for a room that may be only for the white list.
    pub fn verdict_in(&self, strict: bool, passport: Option<Passport>, name: &str) -> Verdict {
        match self.verdict(passport, name) {
            Verdict::Open if strict && passport.is_none() => Verdict::Unproven,
            Verdict::Open if strict && !self.is_listed(passport) => Verdict::Stranger,
            verdict => verdict,
        }
    }

    pub fn is_listed(&self, passport: Option<Passport>) -> bool {
        let person = passport.and_then(|passport| self.find(passport));
        person.is_some_and(|person| person.listed)
    }

    pub fn listed(&self) -> impl Iterator<Item = &Person> {
        self.0.iter().filter(|person| person.listed)
    }

    pub fn alias(&self, passport: Passport) -> &str {
        self.find(passport).map_or("", |person| &person.alias)
    }

    /// Gives a friend a name that only this computer shows. An empty one brings the nick back.
    pub fn call(
        &mut self,
        passport: Passport,
        name: &str,
        alias: &str,
    ) -> Result<(), &'static str> {
        let alias: String = alias.trim().chars().take(LONGEST).collect();
        let alias = alias.trim_end();
        let mut others = self.0.iter().filter(|p| p.passport != Some(passport));
        if !alias.is_empty() && others.any(|person| same(&person.alias, alias)) {
            return Err("Так вы уже назвали другого друга");
        }
        self.trust(passport, name);
        if let Some(index) = self.position(passport) {
            self.0[index].alias = alias.into();
            self.0[index].since = 0;
        }
        Ok(())
    }

    /// `now` is in seconds since 1970.
    pub fn is_new(&self, passport: Option<Passport>, now: u64) -> bool {
        let person = passport.and_then(|passport| self.find(passport));
        let person = person.filter(|person| person.since > 0);
        let age = person.and_then(|person| now.checked_sub(person.since));
        age.is_some_and(|age| age < NEW.as_secs())
    }

    /// Puts someone in the white list or takes them out.
    pub fn list(&mut self, passport: Passport, name: &str, listed: bool) {
        self.trust(passport, name);
        if let Some(index) = self.position(passport) {
            self.0[index].listed = listed && !self.0[index].banned;
            self.0[index].since = 0;
        }
    }

    /// Takes out the one at `index` in the white list.
    pub fn unlist_at(&mut self, index: usize) {
        let mut listed = self.0.iter_mut().filter(|person| person.listed);
        if let Some(person) = listed.nth(index) {
            person.listed = false;
        }
    }

    /// Remembers the people of one room who are let in, and gives numbers to those who share a
    /// name. Says whether anything has changed. `now` is in seconds since 1970.
    pub fn meet(&mut self, present: &[(Passport, &str)], now: u64) -> bool {
        let before = self.0.clone();
        let (mut settled, mut new) = (Vec::new(), Vec::new());
        for (passport, name) in present {
            if self.verdict(Some(*passport), name) == Verdict::Alike {
                continue;
            }
            let known = self.position(*passport);
            let index = known.unwrap_or_else(|| self.add(Some(*passport), name, false));
            let person = &mut self.0[index];
            let renamed = !person.banned && !same(&person.name, name);
            if !person.banned {
                person.name = (*name).into();
            }
            if known.is_none() {
                person.since = now;
            }
            if renamed || known.is_none() {
                person.number = 1;
            }
            if !person.alias.is_empty() {
                // Shown under the name chosen here, and nobody else gets that one.
            } else if renamed || known.is_none() {
                new.push(index);
            } else {
                settled.push(index);
            }
        }
        // Whoever has had the name longer keeps the number.
        settled.sort_unstable();
        let mut seen: Vec<usize> = Vec::new();
        for index in settled.into_iter().chain(new) {
            let person = &self.0[index];
            let taken = |other: &usize| {
                let other = &self.0[*other];
                other.number == person.number && same(&other.name, &person.name)
            };
            // Even while the friend with this alias is away, or anybody could pass for them.
            let posing = person.number == 1 && self.is_alias(&person.name);
            if !seen.contains(&index) && (posing || seen.iter().any(taken)) {
                self.0[index].number = self.free_number(index);
            }
            seen.push(index);
        }
        self.0 != before
    }

    pub fn ban(&mut self, passport: Option<Passport>, name: &str) {
        if let Some(index) = passport.and_then(|passport| self.position(passport)) {
            self.0[index].banned = true;
            self.0[index].listed = false;
            self.0[index].since = 0;
        } else if passport.is_some() || self.verdict(None, name) != Verdict::Banned {
            let index = self.add(passport, name, true);
            self.0[index].number = self.free_number(index);
        }
    }

    /// Someone who has not shown a passport was banned by the name.
    pub fn unban(&mut self, passport: Option<Passport>, name: &str) {
        if let Some(index) = passport.and_then(|passport| self.position(passport)) {
            self.0[index].banned = false;
        } else {
            self.forgive(|person| same(&person.name, name));
        }
    }

    /// Lifts the ban at `index` in the list of the banned.
    pub fn unban_at(&mut self, index: usize) {
        let chosen = self.banned().nth(index).cloned();
        if let Some(chosen) = chosen {
            self.forgive(|person| *person == chosen);
        }
    }

    fn forgive(&mut self, chosen: impl Fn(&Person) -> bool) {
        for person in &mut self.0 {
            person.banned = person.banned && !chosen(person);
        }
        // Without a passport and a ban there is nothing left to remember.
        self.0
            .retain(|person| person.banned || person.passport.is_some());
    }

    /// Somebody else with the name of a banned one.
    pub fn trust(&mut self, passport: Passport, name: &str) {
        if self.position(passport).is_none() {
            let index = self.add(Some(passport), name, false);
            self.0[index].number = self.free_number(index);
        }
    }

    /// The name chosen here, or the nick with the number, if there is one.
    pub fn label(&self, passport: Option<Passport>, name: &str) -> String {
        match passport.and_then(|passport| self.find(passport)) {
            Some(person) if !person.alias.is_empty() => person.alias.clone(),
            Some(person) if same(&person.name, name) => numbered(name, person.number),
            _ => name.into(),
        }
    }

    fn is_alias(&self, name: &str) -> bool {
        let mut people = self.0.iter();
        people.any(|person| !person.alias.is_empty() && same(&person.alias, name))
    }

    fn position(&self, passport: Passport) -> Option<usize> {
        let mut people = self.0.iter();
        people.position(|person| person.passport == Some(passport))
    }

    pub fn find(&self, passport: Passport) -> Option<&Person> {
        self.position(passport).map(|index| &self.0[index])
    }

    fn add(&mut self, passport: Option<Passport>, name: &str, banned: bool) -> usize {
        self.0.push(Person {
            passport,
            name: name.into(),
            number: 1,
            banned,
            listed: false,
            alias: String::new(),
            since: 0,
        });
        self.0.len() - 1
    }

    /// The smallest number that nobody else with this name has ever had.
    fn free_number(&self, index: usize) -> u32 {
        let name = &self.0[index].name;
        let others = self.0.iter().enumerate();
        let mut taken: Vec<u32> = others
            .filter(|(other, person)| *other != index && same(&person.name, name))
            .map(|(_, person)| person.number)
            .collect();
        if self.is_alias(name) {
            taken.push(1);
        }
        (1..)
            .find(|number| !taken.contains(number))
            .unwrap_or_default()
    }
}

impl Person {
    pub fn label(&self) -> String {
        if self.alias.is_empty() {
            numbered(&self.name, self.number)
        } else {
            self.alias.clone()
        }
    }
}

fn numbered(name: &str, number: u32) -> String {
    if number > 1 {
        format!("{name} ({number})")
    } else {
        name.into()
    }
}

/// "петя " would look like "Петя" to a person.
pub fn same(a: &str, b: &str) -> bool {
    let plain = |name: &str| name.trim().to_lowercase();
    plain(a) == plain(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PETYA: Passport = [1; 32];
    const OTHER: Passport = [2; 32];
    const VASYA: Passport = [3; 32];

    #[test]
    fn a_ban_follows_the_passport_and_the_name() {
        let mut people = People::default();
        assert_eq!(people.verdict(None, "Петя"), Verdict::Open);
        people.meet(&[(PETYA, "Петя"), (VASYA, "Вася")], 0);
        people.ban(Some(PETYA), "Петя");
        let verdict = |passport, name| people.verdict(passport, name);
        assert_eq!(verdict(Some(PETYA), "Петя"), Verdict::Banned);
        assert_eq!(verdict(Some(PETYA), "Коля"), Verdict::Banned);
        assert_eq!(verdict(Some(OTHER), " петя"), Verdict::Alike);
        assert_eq!(verdict(Some(OTHER), "Коля"), Verdict::Open);
        // A friend may take any name.
        assert_eq!(verdict(Some(VASYA), "Петя"), Verdict::Open);
        assert_eq!(verdict(None, "Вася"), Verdict::Unproven);
        assert_eq!(verdict(None, "Петя"), Verdict::Banned);
        people.unban(Some(PETYA), "Петя");
        assert!(!people.has_bans());
        assert_eq!(people.verdict(Some(OTHER), "Петя"), Verdict::Open);
    }

    #[test]
    fn the_white_list_lets_in_only_those_in_it() {
        let mut people = People::default();
        people.meet(&[(PETYA, "Петя"), (VASYA, "Вася")], 0);
        people.list(PETYA, "Петя", true);
        let verdict = |people: &People, passport, name| people.verdict_in(true, passport, name);
        assert_eq!(verdict(&people, Some(PETYA), "Коля"), Verdict::Open);
        assert_eq!(verdict(&people, Some(VASYA), "Вася"), Verdict::Stranger);
        // The name alone gives nothing.
        assert_eq!(verdict(&people, Some(OTHER), "Петя"), Verdict::Stranger);
        assert_eq!(verdict(&people, None, "Петя"), Verdict::Unproven);
        assert_eq!(people.verdict_in(false, None, "Петя"), Verdict::Open);
        // A ban is stronger, and lifting it does not bring the person back to the list.
        people.ban(Some(PETYA), "Петя");
        people.list(PETYA, "Петя", true);
        assert_eq!(verdict(&people, Some(PETYA), "Петя"), Verdict::Banned);
        people.unban(Some(PETYA), "Петя");
        assert_eq!(verdict(&people, Some(PETYA), "Петя"), Verdict::Stranger);
        people.list(PETYA, "Петя", true);
        people.list(VASYA, "Вася", true);
        people.unlist_at(0);
        let listed: Vec<_> = people.listed().map(Person::label).collect();
        assert_eq!(listed, ["Вася"]);
    }

    #[test]
    fn an_alias_belongs_to_the_passport() {
        let mut people = People::default();
        people.meet(&[(PETYA, "xXx"), (VASYA, "Вася")], 5);
        people.call(PETYA, "xXx", "  Петя ").unwrap();
        assert_eq!(people.label(Some(PETYA), "xXx"), "Петя");
        // Another nick changes nothing.
        people.meet(&[(PETYA, "Вася"), (VASYA, "Вася")], 5);
        assert_eq!(people.label(Some(PETYA), "Вася"), "Петя");
        assert_eq!(people.label(Some(VASYA), "Вася"), "Вася");
        // Nobody passes for them, even while they are away.
        people.meet(&[(OTHER, "петя")], 5);
        assert_eq!(people.label(Some(OTHER), "петя"), "петя (2)");
        assert!(!people.meet(&[(OTHER, "петя"), (PETYA, "Вася")], 6));
        assert!(people.call(OTHER, "петя", "ПЕТЯ").is_err());
        // A ban goes by the nick, and the list of the banned shows the alias.
        people.ban(Some(PETYA), "Вася");
        assert_eq!(people.banned().next().unwrap().label(), "Петя");
        people.unban(Some(PETYA), "Вася");
        people.call(PETYA, "Вася", " ").unwrap();
        assert_eq!(people.label(Some(PETYA), "xXx"), "xXx");
    }

    #[test]
    fn people_are_new_for_a_day_or_until_a_decision() {
        let mut people = People::default();
        let day = NEW.as_secs();
        people.meet(&[(PETYA, "Петя"), (VASYA, "Вася"), (OTHER, "Оля")], 7 * day);
        // Meeting again does not start it over.
        people.meet(&[(PETYA, "Коля")], 8 * day - 1);
        assert!(people.is_new(Some(PETYA), 8 * day - 1));
        assert!(!people.is_new(Some(PETYA), 8 * day));
        assert!(!people.is_new(None, 7 * day));
        people.call(VASYA, "Вася", "Василий").unwrap();
        people.list(OTHER, "Оля", true);
        assert!(!people.is_new(Some(VASYA), 7 * day));
        assert!(!people.is_new(Some(OTHER), 7 * day));
    }

    #[test]
    fn someone_with_the_name_of_a_banned_one_can_be_let_in() {
        let mut people = People::default();
        people.ban(Some(PETYA), "Петя");
        // Being in the room does not make anybody a friend by itself.
        assert!(!people.meet(&[(PETYA, "Петя"), (OTHER, "Петя")], 0));
        assert_eq!(people.verdict(Some(OTHER), "Петя"), Verdict::Alike);
        people.trust(OTHER, "Петя");
        assert_eq!(people.verdict(Some(OTHER), "Петя"), Verdict::Open);
        assert_eq!(people.verdict(Some(PETYA), "Петя"), Verdict::Banned);
        assert_eq!(people.label(Some(OTHER), "Петя"), "Петя (2)");
        // Or it was the banned one after all.
        people.ban(Some(OTHER), "Петя");
        let banned: Vec<_> = people.banned().map(Person::label).collect();
        assert_eq!(banned, ["Петя", "Петя (2)"]);
        people.unban_at(0);
        assert_eq!(people.verdict(Some(PETYA), "Петя"), Verdict::Open);
        assert_eq!(people.verdict(Some(OTHER), "Петя"), Verdict::Banned);
    }

    #[test]
    fn people_without_a_passport_are_banned_by_name() {
        let mut people = People::default();
        people.ban(None, "Петя");
        people.ban(None, "Петя");
        assert_eq!(people.0.len(), 1);
        assert_eq!(people.verdict(None, "Петя"), Verdict::Banned);
        assert_eq!(people.verdict(Some(PETYA), "Петя"), Verdict::Alike);
        people.unban(None, "Петя");
        assert_eq!(people, People::default());
    }

    #[test]
    fn numbers_stay_with_their_people() {
        let mut people = People::default();
        assert!(people.meet(&[(PETYA, "Петя")], 0));
        assert!(!people.meet(&[(PETYA, "Петя")], 0));
        // Not at the same time, so there is nobody to mix up.
        people.meet(&[(OTHER, "Петя")], 0);
        assert_eq!(people.label(Some(OTHER), "Петя"), "Петя");
        people.meet(&[(OTHER, "Петя"), (PETYA, "Петя")], 0);
        assert_eq!(people.label(Some(PETYA), "Петя"), "Петя");
        assert_eq!(people.label(Some(OTHER), "Петя"), "Петя (2)");
        people.meet(&[(OTHER, "Петя")], 0);
        assert_eq!(people.label(Some(OTHER), "Петя"), "Петя (2)");
        // The oldest acquaintance takes the name last.
        people.meet(&[(OTHER, "Вася"), (VASYA, "Вася")], 0);
        assert_eq!(people.label(Some(OTHER), "Вася"), "Вася");
        assert_eq!(people.label(Some(VASYA), "Вася"), "Вася (2)");
        people.meet(&[(PETYA, "Вася"), (OTHER, "Вася"), (VASYA, "Вася")], 0);
        assert_eq!(people.label(Some(OTHER), "Вася"), "Вася");
        assert_eq!(people.label(Some(PETYA), "Вася"), "Вася (3)");
    }
}
