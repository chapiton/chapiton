//! Which release is the right one for a book. Nothing here reads the network or
//! the database.

use super::Wanted;
use crate::services::prowlarr::Release;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The only one that is taken without a person.
    Good,
    Doubtful,
    Wrong,
}

#[derive(Debug)]
pub struct Ranked {
    pub release: Release,
    pub verdict: Verdict,
    /// Words that the page turns into sentences.
    pub reasons: Vec<&'static str>,
}

/// From the best to the worst.
pub fn rank(_book: &Wanted, _releases: Vec<Release>) -> Vec<Ranked> {
    todo!("agent/choose")
}
