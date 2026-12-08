//! Versioning for the card data and the game itself.
//!
//! The cards come in *sets*. Every match records the set it was dealt
//! with, so replays always rebuild against the cards that were actually
//! played, even after a newer set replaces them. A match recorded before
//! sets existed has no set on record and counts as [`CardSet::Legacy`].
//!
//! The game itself is versioned by [`GAME_VERSION`] (the crate version),
//! which is recorded next to the card set.
//!
//! Adding a new set: freeze the current files as `<file>_<old set>.yaml`,
//! add a variant here, point [`CardSet::CURRENT`] at it, and list it in
//! [`CardSet::ALL`]. See `CHANGELOG.md`.

use crate::game::{CardCatalog, DeckList, data_fingerprint};

/// This build's version of the game (engine, rules and UI), recorded with
/// every match alongside its [`CardSet`].
pub const GAME_VERSION: &str = env!("CARGO_PKG_VERSION");

/// A version of the card data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardSet {
    /// The cards from before v10 (from the v2 sheet, with later fixes).
    /// Frozen; every match recorded before v10 went live uses these.
    Legacy,
    /// GemKnight_kartyak_no_archetype_v10.xlsx. Frozen.
    V10,
    /// GemKnight_kartyak_no_archetype_v14.xlsx. Frozen.
    V14,
    /// GemKnight_kartyak_no_archetype_v28.xlsx.
    V28,
}

impl CardSet {
    /// What new matches are dealt with.
    pub const CURRENT: Self = Self::V28;

    /// Oldest first.
    pub const ALL: [Self; 4] = [Self::Legacy, Self::V10, Self::V14, Self::V28];

    /// The stable id stored with each match (`games.card_set`).
    pub const fn id(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::V10 => "v10",
            Self::V14 => "v14",
            Self::V28 => "v28",
        }
    }

    /// The set a stored id names. Anything else — including no id at all,
    /// as on every match recorded before sets existed — is legacy.
    pub fn from_id(id: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|set| set.id() == id)
            .unwrap_or(Self::Legacy)
    }

    /// A short label for the UI.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Legacy => "Legacy cards",
            Self::V10 => "Cards v10",
            Self::V14 => "Cards v14",
            Self::V28 => "Cards v28",
        }
    }

    /// The set's card catalog, as a file name under `data/`.
    pub const fn cards_file(self) -> &'static str {
        match self {
            Self::Legacy => "cards_legacy.yaml",
            Self::V10 => "cards_v10.yaml",
            Self::V14 => "cards_v14.yaml",
            Self::V28 => "cards.yaml",
        }
    }

    /// The set's preset decks, as a file name under `data/`.
    pub const fn decks_file(self) -> &'static str {
        match self {
            Self::Legacy => "decks_legacy.yaml",
            Self::V10 => "decks_v10.yaml",
            Self::V14 => "decks_v14.yaml",
            Self::V28 => "decks.yaml",
        }
    }

    /// The hero abilities, as a file name under `data/`. All sets share
    /// one file so far; give a set its own copy if they ever differ.
    pub const fn abilities_file(self) -> &'static str {
        "abilities.yaml"
    }

    /// The set's data fingerprint (see [`data_fingerprint`]), given its
    /// files' contents.
    pub fn fingerprint(cards_yaml: &str, abilities_yaml: &str) -> u64 {
        data_fingerprint(&[cards_yaml, abilities_yaml])
    }

    /// Fingerprints that matches were recorded with for this set before
    /// its files took their current form, that still replay exactly. The
    /// legacy set's names gained `_legacy` suffixes when it was frozen,
    /// which changed its fingerprint but not how it plays.
    pub const fn known_fingerprints(self) -> &'static [u64] {
        match self {
            // cards.yaml + abilities.yaml as of commit d7d4add, the last
            // build before v10.
            Self::Legacy => &[7_171_639_164_274_991_370],
            Self::V10 | Self::V14 | Self::V28 => &[],
        }
    }

    /// Whether a match recorded with `recorded` replays exactly on this
    /// set, whose files now fingerprint as `current`.
    pub fn replays_exactly(self, recorded: u64, current: u64) -> bool {
        recorded == current || self.known_fingerprints().contains(&recorded)
    }
}

/// The mixed cards in `deck` that `current` no longer has, each with its
/// copy count, named from the first of `older` that knows it.
pub fn retired_cards(
    deck: &DeckList,
    current: &CardCatalog,
    older: &[CardCatalog],
) -> Vec<(String, usize)> {
    let mut missing: Vec<(u32, usize)> = Vec::new();
    for &id in &deck.card_ids {
        if current.mixed_cards.iter().any(|card| card.catalog_id == id) {
            continue;
        }
        match missing.iter_mut().find(|(known, _)| *known == id) {
            Some((_, count)) => *count += 1,
            None => missing.push((id, 1)),
        }
    }
    missing
        .into_iter()
        .map(|(id, count)| {
            let name = older
                .iter()
                .flat_map(|catalog| &catalog.mixed_cards)
                .find(|card| card.catalog_id == id)
                .map(|card| card.name.trim_end_matches("_legacy").to_string())
                .unwrap_or_else(|| format!("card {id}"));
            (name, count)
        })
        .collect()
}

impl Default for CardSet {
    fn default() -> Self {
        Self::CURRENT
    }
}

impl std::fmt::Display for CardSet {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_and_unknown_ids_are_legacy() {
        for set in CardSet::ALL {
            assert_eq!(CardSet::from_id(set.id()), set);
        }
        assert_eq!(CardSet::from_id(""), CardSet::Legacy);
        assert_eq!(CardSet::from_id("v9"), CardSet::Legacy);
    }

    #[test]
    fn current_set_is_the_newest() {
        assert_eq!(CardSet::CURRENT, *CardSet::ALL.last().unwrap());
    }
}
