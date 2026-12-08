//! Request and response types shared by the Gemknight game client and the
//! account server, plus the validation rules both sides apply.
//!
//! Authenticated requests carry `Authorization: Bearer <token>`, where the
//! token comes from [`AuthResponse`].

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

pub type HeroId = u32;
pub type CardId = u32;
pub type UserId = i64;
pub type DeckId = i64;

pub const USERNAME_MIN: usize = 3;
pub const USERNAME_MAX: usize = 24;
pub const PASSWORD_MIN: usize = 8;
pub const PASSWORD_MAX: usize = 128;
pub const DECK_NAME_MAX: usize = 40;

/// Mixed-deck size and hero-deck bounds from the rulebook.
pub const MIXED_DECK_SIZE: usize = 40;
pub const HERO_DECK_MIN: usize = 5;
pub const HERO_DECK_MAX: usize = 15;
pub const SPECIAL_DECK_MAX: usize = 15;

/// Copies of a mixed card allowed in a deck when its `limit` field is 0.
/// A card's `limit` field subtracts from this (a value equal to or above it
/// bans the card outright); see [`deck_limit_violations`].
pub const STANDARD_CARD_LIMIT: u32 = 3;

/// Copies of a hero or special hero allowed in a deck when its `limit`
/// field is 0 — a deck never runs two of the same hero. A `limit` of 1 (or
/// more) bans it outright, the same way a mixed card's `limit` does; see
/// [`hero_limit_violations`].
pub const STANDARD_HERO_LIMIT: u32 = 1;

/// Body of `POST /api/register` and `POST /api/login`. `passkey` is only
/// checked on registration; login ignores it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credentials {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub passkey: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfile {
    pub id: UserId,
    pub username: String,
    pub wins: u32,
    pub losses: u32,
}

/// Returned by register and login.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthResponse {
    pub token: String,
    pub user: UserProfile,
}

/// A deck as the game loads it: the hero deck (commander included), the
/// optional special-hero deck, and the 40-card mixed deck. A card id may
/// repeat for several copies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckList {
    #[serde(default)]
    pub name: String,
    pub commander: HeroId,
    pub hero_ids: Vec<HeroId>,
    #[serde(default)]
    pub special_hero_ids: Vec<HeroId>,
    pub card_ids: Vec<CardId>,
}

/// A custom deck stored on the server for one user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDeck {
    pub id: DeckId,
    pub deck: DeckList,
    /// Always recomputed against the current card data when this is sent,
    /// never read back from storage — so it can never go stale.
    pub validity: DeckValidity,
}

/// What kind of thing a [`LimitViolation`] is over its limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitKind {
    Card,
    Hero,
    SpecialHero,
}

/// A mixed card, hero or special hero over its copy limit in a deck.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitViolation {
    pub kind: LimitKind,
    pub id: u32,
    /// Copies actually in the deck.
    pub count: u32,
    /// Copies its `limit` field allows (0 if it's banned outright).
    pub allowed: u32,
}

/// Whether a deck is legal to play, and what it was checked against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckValidity {
    pub valid: bool,
    /// Cards, heroes and special heroes over their copy limit; empty when
    /// `valid`.
    pub violations: Vec<LimitViolation>,
    /// Fingerprint of the card data this was checked against; see
    /// `gemknight::game::data_fingerprint`.
    pub data_version: u64,
}

/// Tallies `ids` and reports every one of them over its limit: more copies
/// than `standard` minus whatever `limits` says for that id (an id missing
/// from `limits` is treated as unrestricted).
fn tally_violations(
    limits: &HashMap<u32, u32>,
    ids: &[u32],
    standard: u32,
    kind: LimitKind,
) -> Vec<LimitViolation> {
    let mut counts: HashMap<u32, u32> = HashMap::new();
    for &id in ids {
        *counts.entry(id).or_default() += 1;
    }
    let mut violations: Vec<_> = counts
        .into_iter()
        .filter_map(|(id, count)| {
            let limit = limits.get(&id).copied().unwrap_or(0);
            let allowed = standard.saturating_sub(limit);
            (count > allowed).then(|| LimitViolation {
                kind,
                id,
                count,
                allowed,
            })
        })
        .collect();
    violations.sort_by_key(|violation| violation.id);
    violations
}

/// Cards in `deck` over their copy limit. `limits` maps a mixed card's
/// catalog id to its `limit` field.
pub fn deck_limit_violations(limits: &HashMap<CardId, u32>, deck: &DeckList) -> Vec<LimitViolation> {
    tally_violations(limits, &deck.card_ids, STANDARD_CARD_LIMIT, LimitKind::Card)
}

/// Heroes or special heroes over their copy limit — under the standard
/// limit of 1, this means either a hero appearing twice, or one banned
/// outright by its `limit` field. `limits` maps a hero's id to its `limit`
/// field, and `kind` says whether `ids` are a deck's `hero_ids` or
/// `special_hero_ids` (the two are checked separately, so a hero and a
/// special hero may share an id without colliding).
pub fn hero_limit_violations(
    limits: &HashMap<HeroId, u32>,
    ids: &[HeroId],
    kind: LimitKind,
) -> Vec<LimitViolation> {
    tally_violations(limits, ids, STANDARD_HERO_LIMIT, kind)
}

/// Body of `POST /api/matches`: a finished hot-seat game. Both players'
/// session tokens are required, so neither can record a result alone. The
/// move log (plus the seed and full decks it was dealt with) lets the match
/// be watched back later as a demo, the same way an online match already
/// can be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchReport<M> {
    /// Session tokens of seat 1 and seat 2.
    pub tokens: [String; 2],
    /// Winning seat (0 or 1).
    pub winner: usize,
    /// Names of the decks each seat played.
    pub decks: [String; 2],
    pub turns: u32,
    /// Dealt the game that was actually played; needed to replay it.
    pub seed: u64,
    pub full_decks: [DeckList; 2],
    pub moves: Vec<SeatMove<M>>,
    /// Fingerprint of the card/ability data the reporting client played
    /// with. Stored alongside the match so a demo watched later — maybe
    /// after the game's data has changed — can be checked against it.
    pub data_version: u64,
    /// Id of the card set the game was dealt with (`gemknight::card_set`).
    /// Missing (an older client) means the legacy set.
    #[serde(default)]
    pub card_set: String,
    /// The reporting client's game version.
    #[serde(default)]
    pub game_version: String,
    /// The ruleset version played under; 0 (an older client) means 1.
    #[serde(default)]
    pub rules_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchRecorded {
    pub id: i64,
    pub players: [UserProfile; 2],
    /// The `games` row this match was also stored as, watchable with the
    /// same `GET /api/games/{id}` a live match uses.
    pub demo_id: MatchId,
}

// ---------------------------------------------------------------------------
// Online matches
// ---------------------------------------------------------------------------
//
// A match is a room on the server. Its host creates it with a deck (seat 0)
// and waits; another player joins with theirs (seat 1) and the match starts.
// Both clients build the same game from the two decks and the match seed,
// then apply the same ordered move log. The server keeps that log, refuses
// illegal or out-of-turn moves, and records the result when the game ends.
//
// Move types are generic (`M`) so this crate needn't know the game's moves;
// the game and the server both use `gemknight::game::Move`.

pub type MatchId = i64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchStatus {
    /// Created, waiting for a second player.
    Waiting,
    Active,
    Finished,
}

/// An open match in the lobby list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenMatch {
    pub id: MatchId,
    pub host: String,
    pub deck: String,
    pub created_at: i64,
}

/// One card set's files, as the server's database holds them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardSetData {
    pub id: String,
    pub cards: String,
    pub abilities: String,
    pub decks: String,
}

/// `GET /api/data`: every card set and ruleset the server plays with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameData {
    pub card_sets: Vec<CardSetData>,
    /// A rules file (`data/rules.yaml` format) with every version.
    pub rules: String,
}

/// Body of `POST /api/games` (create) and `POST /api/games/{id}/join`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckChoiceBody {
    pub deck: DeckList,
}

/// A match as one of its players sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchInfo {
    pub id: MatchId,
    pub status: MatchStatus,
    /// Usernames by seat; seat 1 is empty while waiting.
    pub players: [Option<String>; 2],
    pub decks: [Option<DeckList>; 2],
    /// Seeds the game's shuffles and dice, identical for both players.
    pub seed: u64,
    /// The caller's seat.
    pub your_seat: usize,
    pub winner: Option<usize>,
    /// The match ended because the loser gave up.
    pub forfeit: bool,
    /// When the match finished (unix seconds); the room's creation time for
    /// one still waiting or active.
    pub finished_at: i64,
    /// Fingerprint of the card/ability data this match was dealt with.
    /// Live matches compare it against the player's own build so two
    /// tables with different card files don't drift apart; a finished
    /// demo keeps whatever value it was recorded with, so it still reads
    /// right after the game's data changes.
    pub data_version: u64,
    /// Id of the card set the match was dealt with, which a replay must
    /// rebuild it against (`gemknight::card_set`). Empty (an older server)
    /// means the legacy set, as does every match from before sets existed.
    #[serde(default)]
    pub card_set: String,
    /// The game version that recorded the match; empty if it predates
    /// game versions.
    #[serde(default)]
    pub game_version: String,
    /// The ruleset version the match is played under; 0 (an older server)
    /// means 1.
    #[serde(default)]
    pub rules_version: u32,
}

/// `GET /api/games/{id}?since=n`: the match and every move from `since` on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatchUpdate<M> {
    pub info: MatchInfo,
    pub moves: Vec<SeatMove<M>>,
    /// Length of the whole log.
    pub total: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeatMove<M> {
    pub seat: usize,
    #[serde(rename = "move")]
    pub mv: M,
}

/// Body of `POST /api/games/{id}/moves`. `index` must equal the current log
/// length, so a move made on a stale table is refused rather than misplaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovePost<M> {
    pub index: usize,
    #[serde(rename = "move")]
    pub mv: M,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveAccepted {
    /// The new log length.
    pub total: usize,
    pub status: MatchStatus,
    pub winner: Option<usize>,
}

/// Body of every error response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
}

/// 3–24 letters, digits, `_` or `-`.
pub fn validate_username(username: &str) -> Result<(), String> {
    let length = username.chars().count();
    if !(USERNAME_MIN..=USERNAME_MAX).contains(&length) {
        return Err(format!(
            "Username must be {USERNAME_MIN}–{USERNAME_MAX} characters."
        ));
    }
    if !username
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
    {
        return Err("Username may only contain letters, digits, _ and -.".into());
    }
    Ok(())
}

pub fn validate_password(password: &str) -> Result<(), String> {
    let length = password.chars().count();
    if length < PASSWORD_MIN {
        return Err(format!("Password must be at least {PASSWORD_MIN} characters."));
    }
    if length > PASSWORD_MAX {
        return Err(format!("Password must be at most {PASSWORD_MAX} characters."));
    }
    Ok(())
}

/// Shape checks that need no card catalog. The server also checks every id
/// against the catalog, and the game engine checks the rest when it loads.
pub fn validate_deck_shape(deck: &DeckList) -> Result<(), String> {
    let name = deck.name.trim();
    if name.is_empty() || name.chars().count() > DECK_NAME_MAX {
        return Err(format!("Deck name must be 1–{DECK_NAME_MAX} characters."));
    }
    if !(HERO_DECK_MIN..=HERO_DECK_MAX).contains(&deck.hero_ids.len()) {
        return Err(format!(
            "A hero deck holds {HERO_DECK_MIN}–{HERO_DECK_MAX} heroes."
        ));
    }
    let mut heroes = deck.hero_ids.clone();
    heroes.sort_unstable();
    heroes.dedup();
    if heroes.len() != deck.hero_ids.len() {
        return Err("Each hero may appear in the hero deck only once.".into());
    }
    if !deck.hero_ids.contains(&deck.commander) {
        return Err("The commander must be one of the deck's heroes.".into());
    }
    if deck.special_hero_ids.len() > SPECIAL_DECK_MAX {
        return Err(format!(
            "A special-hero deck holds at most {SPECIAL_DECK_MAX} heroes."
        ));
    }
    if deck.card_ids.len() != MIXED_DECK_SIZE {
        return Err(format!("A mixed deck holds exactly {MIXED_DECK_SIZE} cards."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
        assert!(validate_username("Turul_1").is_ok());
        assert!(validate_username("Lidérc").is_ok());
        assert!(validate_username("ab").is_err());
        assert!(validate_username("has space").is_err());
        assert!(validate_username(&"x".repeat(25)).is_err());
    }

    #[test]
    fn passwords() {
        assert!(validate_password("12345678").is_ok());
        assert!(validate_password("short").is_err());
    }

    #[test]
    fn deck_shape() {
        let deck = DeckList {
            name: "Test".into(),
            commander: 1,
            hero_ids: vec![1, 2, 3, 4, 5],
            special_hero_ids: vec![],
            card_ids: vec![7; MIXED_DECK_SIZE],
        };
        assert!(validate_deck_shape(&deck).is_ok());
        let mut bad = deck.clone();
        bad.commander = 9;
        assert!(validate_deck_shape(&bad).is_err());
        let mut bad = deck.clone();
        bad.hero_ids.push(1);
        assert!(validate_deck_shape(&bad).is_err());
        let mut bad = deck;
        bad.card_ids.pop();
        assert!(validate_deck_shape(&bad).is_err());
    }

    #[test]
    fn card_limit_violations() {
        let mut deck = DeckList {
            name: "Test".into(),
            commander: 1,
            hero_ids: vec![1],
            special_hero_ids: vec![],
            card_ids: vec![7, 7, 7, 8, 8, 8, 8, 8],
        };
        let limits = HashMap::from([(8, 1)]); // allowed = STANDARD_CARD_LIMIT(3) - 1 = 2
        assert_eq!(
            deck_limit_violations(&limits, &deck),
            vec![LimitViolation {
                kind: LimitKind::Card,
                id: 8,
                count: 5,
                allowed: 2,
            }]
        );

        // Unrestricted card right at the standard limit is fine.
        deck.card_ids = vec![7; STANDARD_CARD_LIMIT as usize];
        assert!(deck_limit_violations(&limits, &deck).is_empty());

        // A card whose `limit` meets or exceeds the standard limit is banned.
        let banned = HashMap::from([(9, STANDARD_CARD_LIMIT)]);
        deck.card_ids = vec![9];
        assert_eq!(
            deck_limit_violations(&banned, &deck),
            vec![LimitViolation {
                kind: LimitKind::Card,
                id: 9,
                count: 1,
                allowed: 0,
            }]
        );
    }

    #[test]
    fn hero_limit_violations_checks() {
        // A hero appearing twice is over the standard one-copy limit.
        let limits = HashMap::new();
        assert_eq!(
            hero_limit_violations(&limits, &[1, 1, 2], LimitKind::Hero),
            vec![LimitViolation {
                kind: LimitKind::Hero,
                id: 1,
                count: 2,
                allowed: 1,
            }]
        );

        // A single copy is fine without a `limit`...
        assert!(hero_limit_violations(&limits, &[1], LimitKind::Hero).is_empty());
        // ...but not once its `limit` meets the standard limit of 1.
        let banned = HashMap::from([(1, STANDARD_HERO_LIMIT)]);
        assert_eq!(
            hero_limit_violations(&banned, &[1], LimitKind::Hero),
            vec![LimitViolation {
                kind: LimitKind::Hero,
                id: 1,
                count: 1,
                allowed: 0,
            }]
        );

        // Hero and special-hero ids are tallied separately.
        assert_eq!(
            hero_limit_violations(&banned, &[1], LimitKind::SpecialHero)[0].kind,
            LimitKind::SpecialHero
        );
    }
}
