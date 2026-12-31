//! Tells a shaky connection from a good one by the last few answers of the core.

use std::{collections::VecDeque, time::Instant};

const SAMPLES: usize = 8;
/// One lost packet in a hundred happens to everyone.
const BAD_LOSS: u32 = 2;
/// A ping this much above the usual one is a jump, and a few of them are felt in a game.
const JUMP_MS: u32 = 50;
const BAD_JUMPS: usize = 3;

#[derive(Debug, PartialEq)]
pub enum Problem {
    /// In percent.
    Loss(u32),
    /// The lowest and the highest ping.
    Jumps(u32, u32),
}

/// What is remembered about one friend.
pub struct Quality {
    pub since: Instant,
    pings: VecDeque<u32>,
    pub loss: u32,
}

impl Quality {
    pub fn new() -> Self {
        Self {
            since: Instant::now(),
            pings: VecDeque::new(),
            loss: 0,
        }
    }

    pub fn add(&mut self, ping_ms: Option<u32>, loss: u32) {
        self.loss = loss;
        self.pings.extend(ping_ms);
        while self.pings.len() > SAMPLES {
            self.pings.pop_front();
        }
    }

    /// What is wrong, or nothing.
    pub fn problem(&self) -> Option<Problem> {
        if self.loss >= BAD_LOSS {
            return Some(Problem::Loss(self.loss));
        }
        let (low, high) = (self.pings.iter().min()?, self.pings.iter().max()?);
        let jumps = self.pings.iter().filter(|ms| **ms > low + JUMP_MS).count();
        // When most answers are slow, the ping is just high.
        (BAD_JUMPS..=SAMPLES - BAD_JUMPS)
            .contains(&jumps)
            .then_some(Problem::Jumps(*low, *high))
    }

    pub fn ping(&self) -> Option<u32> {
        let mut pings: Vec<u32> = self.pings.iter().copied().collect();
        pings.sort_unstable();
        pings.get(pings.len() / 2).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problem(pings: &[u32], loss: u32) -> Option<Problem> {
        let mut quality = Quality::new();
        for ping in pings {
            quality.add(Some(*ping), loss);
        }
        quality.problem()
    }

    #[test]
    fn only_shaky_connections_are_a_problem() {
        assert_eq!(problem(&[], 0), None);
        assert_eq!(problem(&[10, 12, 46, 11, 9, 10], 1), None);
        assert_eq!(problem(&[10, 90, 11, 12, 10, 9, 10, 11], 0), None);
        assert_eq!(problem(&[200; 8], 0), None);
        assert_eq!(problem(&[10], 4), Some(Problem::Loss(4)));
        assert_eq!(
            problem(&[10, 90, 11, 120, 10, 95, 12, 11], 0),
            Some(Problem::Jumps(10, 120))
        );
        // The route changed once and stayed so.
        assert_eq!(problem(&[10, 10, 90, 90, 90, 90, 90, 90], 0), None);
    }

    #[test]
    fn old_answers_are_forgotten() {
        assert_eq!(problem(&[10, 90, 90, 90, 9, 9, 9, 9, 9, 9, 9, 9], 0), None);
    }
}
