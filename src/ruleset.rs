//! Versioned game rules: the numbers of play that aren't printed on a card.
//!
//! Every match records the ruleset version it was played under, so a replay
//! keeps its rules after they change. Published versions are never edited:
//! to change a rule, add a version to `data/rules.yaml` (the server stores
//! each one in its database the first time it sees it). The newest version
//! is what new matches are played under.
//!
//! A change in behaviour rather than a number gets a new field here, with a
//! `#[serde(default)]` that keeps what older versions did.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ruleset {
    pub version: u32,
    pub starting_supply: u16,
    /// Mixed-deck cards in the opening hand.
    pub starting_hand_size: usize,
    /// Hero-deck cards in the opening hand.
    pub starting_hero_hand: usize,
    pub max_hand_size: usize,
    /// Supply paid to draw a hero instead of a card at the end of a turn.
    pub hero_draw_cost: u16,
    /// Turns a player may leave the frontline empty before the commander
    /// has to come out.
    pub commander_grace_turns: u32,
    /// Only a hero of an officer rank ([`OFFICER_RANKS`]) may be commander.
    /// (Since version 2.)
    #[serde(default)]
    pub officer_commander: bool,
}

/// Elsőtiszt (first officer) and every rank above it.
pub const OFFICER_RANKS: [&str; 5] = [
    "Elsőtiszt",
    "Alparancsnok",
    "Lovagparancsnok",
    "Parancsnok",
    "Legenda",
];

impl Ruleset {
    /// The rules every match was played under before rules were versioned.
    pub const V1: Self = Self {
        version: 1,
        starting_supply: 10,
        starting_hand_size: 4,
        starting_hero_hand: 3,
        max_hand_size: 7,
        hero_draw_cost: 3,
        commander_grace_turns: 2,
        officer_commander: false,
    };

    /// Whether a hero of this rank may be the commander.
    pub fn can_command(&self, rank: &str) -> bool {
        !self.officer_commander || OFFICER_RANKS.contains(&rank)
    }

    /// Reads a rules file: a list of versions.
    pub fn parse_all(yaml: &str) -> Result<Vec<Self>, String> {
        let mut all: Vec<Self> =
            serde_yaml::from_str(yaml).map_err(|error| format!("invalid rules YAML: {error}"))?;
        all.sort_by_key(|rules| rules.version);
        if all.windows(2).any(|pair| pair[0].version == pair[1].version) {
            return Err("a ruleset version appears twice".into());
        }
        Ok(all)
    }

    /// The version a match recorded; 0 or unknown means [`Ruleset::V1`].
    pub fn find(all: &[Self], version: u32) -> Self {
        all.iter()
            .find(|rules| rules.version == version)
            .copied()
            .unwrap_or(Self::V1)
    }

    /// What new matches are played under.
    pub fn newest(all: &[Self]) -> Self {
        all.iter()
            .max_by_key(|rules| rules.version)
            .copied()
            .unwrap_or(Self::V1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bundled_first_version_is_the_original_rules() {
        let all = Ruleset::parse_all(include_str!("../data/rules.yaml")).unwrap();
        assert_eq!(Ruleset::find(&all, 1), Ruleset::V1);
        assert_eq!(Ruleset::find(&all, 0), Ruleset::V1);
        let newest = Ruleset::newest(&all);
        assert_eq!((newest.version, newest.starting_supply), (2, 15));
        assert!(newest.can_command("Elsőtiszt") && newest.can_command("Parancsnok"));
        assert!(!newest.can_command("Elsőosztály") && !newest.can_command(""));
        assert!(Ruleset::V1.can_command(""));
    }

    #[test]
    fn a_new_version_leaves_the_old_one_alone() {
        let all = [Ruleset::V1, Ruleset { version: 2, max_hand_size: 9, ..Ruleset::V1 }];
        assert_eq!(Ruleset::newest(&all).max_hand_size, 9);
        assert_eq!(Ruleset::find(&all, 1).max_hand_size, 7);
    }
}
