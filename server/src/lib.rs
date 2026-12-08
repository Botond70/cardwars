//! Gemknight account server: registration, login sessions, per-user custom
//! decks and hot-seat match results, stored in SQLite.
//!
//! Routes (JSON bodies; `🔒` needs `Authorization: Bearer <token>`):
//!
//! | Method | Path               |    | Body → Response                      |
//! |--------|--------------------|----|--------------------------------------|
//! | POST   | `/api/register`    |    | `Credentials` (+ passkey) → 201 `AuthResponse` |
//! | POST   | `/api/login`       |    | `Credentials` → `AuthResponse`       |
//! | POST   | `/api/logout`      | 🔒 | → 204                                |
//! | GET    | `/api/me`          | 🔒 | → `UserProfile`                      |
//! | GET    | `/api/decks`       | 🔒 | → `[SavedDeck]`                      |
//! | POST   | `/api/decks`       | 🔒 | `DeckList` → 201 `SavedDeck`         |
//! | PUT    | `/api/decks/{id}`  | 🔒 | `DeckList` → `SavedDeck`             |
//! | DELETE | `/api/decks/{id}`  | 🔒 | → 204                                |
//! | POST   | `/api/matches`     |    | `MatchReport<Move>` → 201 `MatchRecorded` |
//!
//! Online matches (all 🔒; see [`games`] and `gemknight_api`):
//!
//! | Method | Path                       | Body → Response                         |
//! |--------|----------------------------|-----------------------------------------|
//! | GET    | `/api/games/open`          | → `[OpenMatch]`                         |
//! | GET    | `/api/games/mine`          | → `[MatchInfo]` (unfinished)            |
//! | GET    | `/api/demos`               | → `[MatchInfo]` (finished, newest first) |
//! | POST   | `/api/games`               | `DeckChoiceBody` → 201 `MatchInfo`      |
//! | POST   | `/api/games/{id}/join`     | `DeckChoiceBody` → `MatchInfo`          |
//! | GET    | `/api/games/{id}?since=n`  | → `MatchUpdate<Move>`                   |
//! | POST   | `/api/games/{id}/moves`    | `MovePost<Move>` → `MoveAccepted`       |
//! | POST   | `/api/games/{id}/forfeit`  | → `MatchInfo`                           |
//! | DELETE | `/api/games/{id}`          | → 204 (host, before anyone joins)       |
//!
//! Every finished match — hot-seat or online — ends up as a `games` row
//! with a full `game_moves` log, so `/api/demos` and `/api/games/{id}` work
//! the same way for both: that's what the demo viewer plays back.
//!
//! Passwords are stored as argon2id hashes; session tokens are random and
//! only their SHA-256 hash is stored.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use gemknight_api::{
    AuthResponse, Credentials, DeckId, DeckList, ErrorBody, MatchRecorded, MatchReport, SavedDeck,
    UserId, UserProfile, validate_deck_shape, validate_password, validate_username,
};
use gemknight::card_set::{CardSet, retired_cards};
use gemknight::ruleset::Ruleset;
use gemknight_api::{CardSetData, GameData};
use gemknight::game::{Game, GameConfig, Move, catalog_from_yaml, data_fingerprint};
use gemknight::hero_abilities;
use gemknight_api::MatchId;
use rand::Rng;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Shared with whoever is allowed to self-register; anyone else's
/// `POST /api/register` is refused regardless of the registration switch.
const REGISTRATION_PASSKEY: &str = "Goober12";

/// How long a login stays valid.
pub const SESSION_SECONDS: i64 = 30 * 24 * 60 * 60;
/// Custom decks one user may keep.
pub const MAX_DECKS_PER_USER: i64 = 50;

mod games;

// ---------------------------------------------------------------------------
// State, database and catalog
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct AppState {
    db: Arc<Mutex<Connection>>,
    rules: Arc<Rules>,
    /// Live online games, rebuilt from their move log when missing. Lock
    /// order: `games` before `db`, never the other way round.
    games: Arc<Mutex<HashMap<MatchId, Game>>>,
    /// Whether `POST /api/register` creates accounts.
    registration_open: bool,
}

impl AppState {
    pub fn new(db: Connection, rules: Rules) -> Self {
        Self {
            db: Arc::new(Mutex::new(db)),
            rules: Arc::new(rules),
            games: Arc::default(),
            registration_open: true,
        }
    }

    /// Opens or closes sign-ups; existing accounts can always log in.
    pub fn with_registration(mut self, open: bool) -> Self {
        self.registration_open = open;
        self
    }

    pub(crate) fn db(&self) -> MutexGuard<'_, Connection> {
        // A panic mid-query leaves nothing half-written that matters here.
        self.db.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn games(&self) -> MutexGuard<'_, HashMap<MatchId, Game>> {
        self.games.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The game rules the server needs: card ids for checking decks, and the
/// full card and ability data for running online games. Holds the current
/// card set, plus any older ones (see [`Rules::with_older_set`]) that
/// matches recorded with them are rebuilt against.
pub struct Rules {
    set: CardSet,
    catalog: Catalog,
    cards_yaml: String,
    abilities: hero_abilities::Catalog,
    /// See [`gemknight::game::data_fingerprint`].
    data_version: u64,
    /// The built-in decks, exempt from the per-card copy limit (they're
    /// curated content, not a player's own build).
    presets: Vec<DeckList>,
    older: HashMap<CardSet, Rules>,
    /// This set's files, as served to clients.
    files: CardSetData,
    /// Every ruleset version; only the current set's copy is used.
    rulesets: Vec<Ruleset>,
}

impl Rules {
    /// Rules for the current card set ([`CardSet::CURRENT`]).
    pub fn from_yaml(cards_yaml: &str, abilities_yaml: &str, decks_yaml: &str) -> Result<Self, String> {
        Self::for_card_set(CardSet::CURRENT, cards_yaml, abilities_yaml, decks_yaml)
    }

    fn for_card_set(
        set: CardSet,
        cards_yaml: &str,
        abilities_yaml: &str,
        decks_yaml: &str,
    ) -> Result<Self, String> {
        let presets = gemknight::game::decks_from_yaml(decks_yaml)
            .map_err(|error| format!("invalid {set} deck YAML: {error:?}"))?;
        Ok(Self {
            set,
            catalog: Catalog::from_yaml(cards_yaml).map_err(|error| format!("{set} cards: {error}"))?,
            cards_yaml: cards_yaml.to_string(),
            abilities: hero_abilities::parse_catalog(abilities_yaml)?,
            data_version: CardSet::fingerprint(cards_yaml, abilities_yaml),
            presets,
            older: HashMap::new(),
            files: CardSetData {
                id: set.id().to_string(),
                cards: cards_yaml.to_string(),
                abilities: abilities_yaml.to_string(),
                decks: decks_yaml.to_string(),
            },
            rulesets: vec![Ruleset::V1],
        })
    }

    /// Also keeps an older card set, so matches recorded with it still
    /// rebuild and replay against the cards they were actually played with.
    pub fn with_older_set(
        mut self,
        set: CardSet,
        cards_yaml: &str,
        abilities_yaml: &str,
        decks_yaml: &str,
    ) -> Result<Self, String> {
        if set == self.set {
            return Err(format!("{set} is already the current card set"));
        }
        let rules = Self::for_card_set(set, cards_yaml, abilities_yaml, decks_yaml)?;
        self.older.insert(set, rules);
        Ok(self)
    }

    /// Replaces the ruleset versions (the default is just version 1).
    pub fn with_rulesets(mut self, rules_yaml: &str) -> Result<Self, String> {
        self.rulesets = Ruleset::parse_all(rules_yaml)?;
        Ok(self)
    }

    /// The rules new matches are played under.
    pub fn ruleset(&self) -> Ruleset {
        Ruleset::newest(&self.rulesets)
    }

    /// The rules a match recorded.
    pub(crate) fn ruleset_for(&self, version: u32) -> Ruleset {
        Ruleset::find(&self.rulesets, version)
    }

    /// Everything clients need to deal the same games.
    pub(crate) fn game_data(&self) -> GameData {
        GameData {
            card_sets: std::iter::once(&self.files)
                .chain(self.older.values().map(|rules| &rules.files))
                .cloned()
                .collect(),
            rules: serde_json::to_string(&self.rulesets).expect("rulesets serialize"),
        }
    }

    /// The card set new matches are dealt with.
    pub fn card_set(&self) -> CardSet {
        self.set
    }

    /// The rules for `set`. A set this server wasn't given falls back to
    /// the current one, as every match did before card sets existed.
    pub(crate) fn for_set(&self, set: CardSet) -> &Rules {
        if set == self.set {
            self
        } else {
            self.older.get(&set).unwrap_or(self)
        }
    }

    /// Checks a deck's shape and that it names only real cards.
    pub(crate) fn check_deck(&self, deck: &DeckList) -> Result<(), String> {
        validate_deck_shape(deck)?;
        self.catalog
            .check(deck)
            .map_err(|error| self.retired_card_problem(deck).unwrap_or(error))
    }

    /// Refuses a commander the ruleset doesn't allow, before a room opens.
    pub(crate) fn check_commander(&self, deck: &DeckList, ruleset: Ruleset) -> Result<(), String> {
        let catalog = catalog_from_yaml(&self.files.cards).map_err(|error| error.to_string())?;
        match catalog.heroes.iter().find(|hero| hero.id == deck.commander) {
            Some(hero) if !ruleset.can_command(&hero.rank) => Err(format!(
                "{} can't be commander: it takes Elsőtiszt rank or higher.",
                hero.name
            )),
            _ => Ok(()),
        }
    }

    /// Names the cards in `deck` that an older set had and this one dropped.
    fn retired_card_problem(&self, deck: &DeckList) -> Option<String> {
        let catalog = |rules: &Rules| catalog_from_yaml(&rules.files.cards).ok();
        let older: Vec<_> = CardSet::ALL
            .into_iter()
            .rev()
            .filter_map(|set| self.older.get(&set).and_then(catalog))
            .collect();
        let names: Vec<String> = retired_cards(deck, &catalog(self)?, &older)
            .into_iter()
            // Ids no set ever had keep the plain "unknown card" answer.
            .filter(|(name, _)| !name.starts_with("card "))
            .map(|(name, count)| format!("{name} ×{count}"))
            .collect();
        (!names.is_empty()).then(|| {
            format!(
                "No longer in the game: {}. Edit this deck in the deck builder to replace them.",
                names.join(", ")
            )
        })
    }

    /// Cards, heroes and special heroes over their copy limit, or none for
    /// a preset deck (always exempt) or one with no violations.
    fn limit_violations_for(&self, deck: &DeckList) -> Vec<gemknight_api::LimitViolation> {
        if self.presets.contains(deck) {
            return Vec::new();
        }
        self.catalog.deck_limit_violations(deck)
    }

    /// Whether `deck` is legal to play, always checked fresh against the
    /// current card data so it can never report a stale answer.
    pub(crate) fn deck_validity(&self, deck: &DeckList) -> gemknight_api::DeckValidity {
        let violations = self.limit_violations_for(deck);
        gemknight_api::DeckValidity {
            valid: violations.is_empty(),
            violations,
            data_version: self.data_version,
        }
    }

    /// The multiplayer gate: a deck must pass [`Rules::check_deck`] and
    /// carry no copy-limit violations to host or join an online match.
    pub(crate) fn validate_for_play(&self, deck: &DeckList) -> Result<(), String> {
        self.check_deck(deck)?;
        let violations = self.limit_violations_for(deck);
        if violations.is_empty() {
            return Ok(());
        }
        let text: Vec<String> = violations
            .iter()
            .map(|violation| {
                let noun = match violation.kind {
                    gemknight_api::LimitKind::Card => "card",
                    gemknight_api::LimitKind::Hero => "hero",
                    gemknight_api::LimitKind::SpecialHero => "special hero",
                };
                format!(
                    "{noun} {} ({}/{} allowed)",
                    violation.id, violation.count, violation.allowed
                )
            })
            .collect();
        Err(format!(
            "This deck isn't legal to play online: {}.",
            text.join(", ")
        ))
    }

    /// Deals a game exactly as both clients will.
    pub(crate) fn build_game(
        &self,
        decks: [DeckList; 2],
        seed: u64,
        ruleset: Ruleset,
    ) -> Result<Game, String> {
        let config = GameConfig::with_rules(ruleset, Some(seed));
        let mut game = Game::from_decks(&self.cards_yaml, decks, config)
            .map_err(|error| format!("Those decks can't be played together: {error}"))?;
        game.set_hero_abilities(self.abilities.clone())
            .map_err(|error| format!("Hero abilities don't fit: {error}"))?;
        Ok(game)
    }
}

/// Opens (or creates) the database and brings its schema up to date.
pub fn open_db(path: &str) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    migrate(&conn)?;
    Ok(conn)
}

pub fn open_memory_db() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    migrate(&conn)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS users (
             id INTEGER PRIMARY KEY,
             username TEXT NOT NULL UNIQUE COLLATE NOCASE,
             password_hash TEXT NOT NULL,
             created_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS sessions (
             token_hash TEXT PRIMARY KEY,
             user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
             expires_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS decks (
             id INTEGER PRIMARY KEY,
             user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
             name TEXT NOT NULL,
             data TEXT NOT NULL,
             created_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS matches (
             id INTEGER PRIMARY KEY,
             player1_id INTEGER NOT NULL REFERENCES users(id),
             player2_id INTEGER NOT NULL REFERENCES users(id),
             winner_id INTEGER NOT NULL REFERENCES users(id),
             deck1 TEXT NOT NULL,
             deck2 TEXT NOT NULL,
             turns INTEGER NOT NULL,
             finished_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS matches_player1 ON matches(player1_id);
         CREATE INDEX IF NOT EXISTS matches_player2 ON matches(player2_id);
         CREATE TABLE IF NOT EXISTS games (
             id INTEGER PRIMARY KEY,
             host_id INTEGER NOT NULL REFERENCES users(id),
             guest_id INTEGER REFERENCES users(id),
             status TEXT NOT NULL,
             seed INTEGER NOT NULL,
             host_deck TEXT NOT NULL,
             guest_deck TEXT,
             winner_seat INTEGER,
             forfeit INTEGER NOT NULL DEFAULT 0,
             data_version INTEGER NOT NULL DEFAULT 0,
             card_set TEXT NOT NULL DEFAULT 'legacy',
             game_version TEXT NOT NULL DEFAULT '',
             created_at INTEGER NOT NULL,
             updated_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS games_status ON games(status);
         CREATE TABLE IF NOT EXISTS card_sets (
             id TEXT PRIMARY KEY,
             cards TEXT NOT NULL,
             abilities TEXT NOT NULL,
             decks TEXT NOT NULL,
             source_version INTEGER NOT NULL,
             published_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS rulesets (
             version INTEGER PRIMARY KEY,
             data TEXT NOT NULL,
             published_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS game_moves (
             game_id INTEGER NOT NULL REFERENCES games(id) ON DELETE CASCADE,
             idx INTEGER NOT NULL,
             seat INTEGER NOT NULL,
             data TEXT NOT NULL,
             PRIMARY KEY (game_id, idx)
         );",
    )?;
    // A database from before demos tracked their data version: `games`
    // exists but lacks the column `CREATE TABLE IF NOT EXISTS` just added
    // for new ones.
    let has_data_version: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('games') WHERE name = 'data_version'",
        [],
        |row| row.get(0),
    )?;
    if !has_data_version {
        conn.execute_batch(
            "ALTER TABLE games ADD COLUMN data_version INTEGER NOT NULL DEFAULT 0;",
        )?;
    }
    // A database from before card sets: every match already in it was
    // played with the legacy cards, which the column's default says.
    let has_card_set: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('games') WHERE name = 'card_set'",
        [],
        |row| row.get(0),
    )?;
    if !has_card_set {
        conn.execute_batch(
            "ALTER TABLE games ADD COLUMN card_set TEXT NOT NULL DEFAULT 'legacy';
             ALTER TABLE games ADD COLUMN game_version TEXT NOT NULL DEFAULT '';",
        )?;
    }
    // Every match from before rules were versioned was played under 1.
    let has_rules_version: bool = conn.query_row(
        "SELECT COUNT(*) > 0 FROM pragma_table_info('games') WHERE name = 'rules_version'",
        [],
        |row| row.get(0),
    )?;
    if !has_rules_version {
        conn.execute_batch("ALTER TABLE games ADD COLUMN rules_version INTEGER NOT NULL DEFAULT 1;")?;
    }
    Ok(())
}

/// Stores a card set's files in the database and returns what the database
/// now holds, which is what the server plays with. A row is replaced only
/// when the files it was published from have changed since, so edits made
/// to the database itself survive restarts.
pub fn publish_card_set(conn: &Connection, files: CardSetData) -> rusqlite::Result<CardSetData> {
    let source = data_fingerprint(&[&files.cards, &files.abilities, &files.decks]) as i64;
    conn.execute(
        "INSERT INTO card_sets (id, cards, abilities, decks, source_version, published_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (id) DO UPDATE SET cards = ?2, abilities = ?3, decks = ?4,
             source_version = ?5, published_at = ?6
         WHERE source_version != ?5",
        params![files.id, files.cards, files.abilities, files.decks, source, now()],
    )?;
    conn.query_row(
        "SELECT cards, abilities, decks FROM card_sets WHERE id = ?1",
        [&files.id],
        |row| {
            Ok(CardSetData {
                id: files.id.clone(),
                cards: row.get(0)?,
                abilities: row.get(1)?,
                decks: row.get(2)?,
            })
        },
    )
}

/// Adds ruleset versions the database hasn't seen (published ones never
/// change) and returns every stored version as a rules file.
pub fn publish_rulesets(conn: &Connection, rules_yaml: &str) -> Result<String, String> {
    let failed = |error: rusqlite::Error| format!("rulesets: {error}");
    for rules in Ruleset::parse_all(rules_yaml)? {
        let data = serde_json::to_string(&rules).map_err(|error| error.to_string())?;
        conn.execute(
            "INSERT OR IGNORE INTO rulesets (version, data, published_at) VALUES (?1, ?2, ?3)",
            params![rules.version, data, now()],
        )
        .map_err(failed)?;
    }
    let mut query = conn
        .prepare("SELECT data FROM rulesets ORDER BY version")
        .map_err(failed)?;
    let rows = query
        .query_map([], |row| row.get::<_, String>(0))
        .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
        .map_err(failed)?;
    Ok(format!("[{}]", rows.join(",")))
}

/// `GET /api/data`: the card sets and rules clients should deal with.
async fn game_data(State(state): State<AppState>) -> Json<GameData> {
    Json(state.rules.game_data())
}

/// Removes expired sessions; returns how many.
pub fn purge_expired_sessions(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", [now()])
}

/// The ids in `cards.yaml`, so custom decks can only name real cards.
#[derive(Debug, Default)]
pub struct Catalog {
    heroes: HashSet<u32>,
    special_heroes: HashSet<u32>,
    cards: HashSet<u32>,
    /// Mixed card id -> its `limit` field.
    limits: HashMap<u32, u32>,
    /// Hero id -> its `limit` field.
    hero_limits: HashMap<u32, u32>,
    /// Special hero id -> its `limit` field.
    special_limits: HashMap<u32, u32>,
}

#[derive(Deserialize)]
struct CatalogFile {
    #[serde(default)]
    abilities: Vec<IdLimit>,
    #[serde(default)]
    items: Vec<IdLimit>,
    #[serde(default)]
    equipment: Vec<IdLimit>,
    #[serde(default)]
    heroes: Vec<IdLimit>,
    #[serde(default)]
    special_heroes: Vec<IdLimit>,
}

#[derive(Deserialize)]
struct IdLimit {
    id: u32,
    #[serde(default)]
    limit: u32,
}

impl Catalog {
    pub fn from_yaml(yaml: &str) -> Result<Self, String> {
        let file: CatalogFile =
            serde_yaml::from_str(yaml).map_err(|error| format!("invalid card YAML: {error}"))?;
        let mixed_cards: Vec<&IdLimit> = file
            .abilities
            .iter()
            .chain(file.items.iter())
            .chain(file.equipment.iter())
            .collect();
        Ok(Self {
            heroes: file.heroes.iter().map(|entry| entry.id).collect(),
            special_heroes: file.special_heroes.iter().map(|entry| entry.id).collect(),
            cards: mixed_cards.iter().map(|entry| entry.id).collect(),
            limits: mixed_cards
                .iter()
                .map(|entry| (entry.id, entry.limit))
                .collect(),
            hero_limits: file.heroes.iter().map(|entry| (entry.id, entry.limit)).collect(),
            special_limits: file
                .special_heroes
                .iter()
                .map(|entry| (entry.id, entry.limit))
                .collect(),
        })
    }

    fn check(&self, deck: &DeckList) -> Result<(), String> {
        if let Some(id) = deck.hero_ids.iter().find(|id| !self.heroes.contains(id)) {
            return Err(format!("Unknown hero {id}."));
        }
        if let Some(id) = deck
            .special_hero_ids
            .iter()
            .find(|id| !self.special_heroes.contains(id))
        {
            return Err(format!("Unknown special hero {id}."));
        }
        if let Some(id) = deck.card_ids.iter().find(|id| !self.cards.contains(id)) {
            return Err(format!("Unknown card {id}."));
        }
        Ok(())
    }

    fn deck_limit_violations(&self, deck: &DeckList) -> Vec<gemknight_api::LimitViolation> {
        let mut violations = gemknight_api::deck_limit_violations(&self.limits, deck);
        violations.extend(gemknight_api::hero_limit_violations(
            &self.hero_limits,
            &deck.hero_ids,
            gemknight_api::LimitKind::Hero,
        ));
        violations.extend(gemknight_api::hero_limit_violations(
            &self.special_limits,
            &deck.special_hero_ids,
            gemknight_api::LimitKind::SpecialHero,
        ));
        violations
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    pub(crate) fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    pub(crate) fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    pub(crate) fn unauthorized() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "Please log in again.")
    }

    pub(crate) fn internal(error: impl std::fmt::Display) -> Self {
        eprintln!("internal error: {error}");
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "Something went wrong on the server.")
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(error: rusqlite::Error) -> Self {
        Self::internal(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(ErrorBody {
                error: self.message,
            }),
        )
            .into_response()
    }
}

pub(crate) type ApiResult<T> = Result<T, ApiError>;

// ---------------------------------------------------------------------------
// Passwords and sessions
// ---------------------------------------------------------------------------

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

fn hash_password(password: &str) -> Result<String, String> {
    let salt_bytes: [u8; 16] = rand::rng().random();
    let salt = SaltString::encode_b64(&salt_bytes).map_err(|error| error.to_string())?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| error.to_string())
}

fn verify_password(password: &str, stored: &str) -> bool {
    PasswordHash::new(stored).is_ok_and(|parsed| {
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    })
}

/// Checked against when the username doesn't exist, so a failed login takes
/// as long either way and doesn't reveal which usernames are taken.
fn dummy_hash() -> &'static str {
    static HASH: OnceLock<String> = OnceLock::new();
    HASH.get_or_init(|| hash_password("not a real password").expect("hashing works"))
}

/// Argon2 is deliberately slow; keep it off the async workers.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(ApiError::internal)
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn token_hash(token: &str) -> String {
    to_hex(&Sha256::digest(token.as_bytes()))
}

fn create_session(conn: &Connection, user: UserId) -> rusqlite::Result<String> {
    let bytes: [u8; 32] = rand::rng().random();
    let token = to_hex(&bytes);
    conn.execute(
        "INSERT INTO sessions (token_hash, user_id, expires_at) VALUES (?1, ?2, ?3)",
        params![token_hash(&token), user, now() + SESSION_SECONDS],
    )?;
    Ok(token)
}

fn session_user(conn: &Connection, token: &str) -> rusqlite::Result<Option<UserId>> {
    conn.query_row(
        "SELECT user_id FROM sessions WHERE token_hash = ?1 AND expires_at > ?2",
        params![token_hash(token), now()],
        |row| row.get(0),
    )
    .optional()
}

pub(crate) fn profile(conn: &Connection, user: UserId) -> rusqlite::Result<UserProfile> {
    conn.query_row(
        "SELECT u.id, u.username,
                (SELECT COUNT(*) FROM matches WHERE winner_id = u.id),
                (SELECT COUNT(*) FROM matches
                  WHERE (player1_id = u.id OR player2_id = u.id) AND winner_id != u.id)
         FROM users u WHERE u.id = ?1",
        [user],
        |row| {
            Ok(UserProfile {
                id: row.get(0)?,
                username: row.get(1)?,
                wins: row.get(2)?,
                losses: row.get(3)?,
            })
        },
    )
}

/// The logged-in user of an authenticated request.
pub struct AuthUser {
    pub id: UserId,
    token: String,
}

fn bearer(parts: &Parts) -> Option<&str> {
    parts
        .headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> ApiResult<Self> {
        let token = bearer(parts).ok_or_else(ApiError::unauthorized)?.to_string();
        let id = session_user(&state.db(), &token)?.ok_or_else(ApiError::unauthorized)?;
        Ok(Self { id, token })
    }
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/api/data", get(game_data))
        .route("/api/register", post(register))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/me", get(me))
        .route("/api/decks", get(list_decks).post(create_deck))
        .route("/api/decks/{id}", put(update_deck).delete(delete_deck))
        .route("/api/matches", post(report_match))
        .route("/api/games", post(games::create))
        .route("/api/games/open", get(games::list_open))
        .route("/api/games/mine", get(games::mine))
        .route("/api/demos", get(games::demos))
        .route("/api/games/{id}", get(games::update).delete(games::cancel))
        .route("/api/games/{id}/join", post(games::join))
        .route("/api/games/{id}/moves", post(games::post_move))
        .route("/api/games/{id}/forfeit", post(games::forfeit))
        .with_state(state)
}

async fn register(
    State(state): State<AppState>,
    Json(credentials): Json<Credentials>,
) -> ApiResult<(StatusCode, Json<AuthResponse>)> {
    if !state.registration_open {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Registration is closed on this server. Log in or play as a guest.",
        ));
    }
    if credentials.passkey != REGISTRATION_PASSKEY {
        return Err(ApiError::new(StatusCode::FORBIDDEN, "Wrong registration passkey."));
    }
    let username = credentials.username.trim().to_string();
    validate_username(&username).map_err(ApiError::bad_request)?;
    validate_password(&credentials.password).map_err(ApiError::bad_request)?;
    let password = credentials.password;
    let hash = blocking(move || hash_password(&password))
        .await?
        .map_err(ApiError::internal)?;

    let conn = state.db();
    let inserted = conn.execute(
        "INSERT INTO users (username, password_hash, created_at) VALUES (?1, ?2, ?3)",
        params![username, hash, now()],
    );
    match inserted {
        Err(rusqlite::Error::SqliteFailure(error, _))
            if error.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            return Err(ApiError::new(StatusCode::CONFLICT, "That username is taken."));
        }
        other => {
            other?;
        }
    }
    let user = conn.last_insert_rowid();
    let token = create_session(&conn, user)?;
    let user = profile(&conn, user)?;
    Ok((StatusCode::CREATED, Json(AuthResponse { token, user })))
}

async fn login(
    State(state): State<AppState>,
    Json(credentials): Json<Credentials>,
) -> ApiResult<Json<AuthResponse>> {
    let found: Option<(UserId, String)> = state
        .db()
        .query_row(
            "SELECT id, password_hash FROM users WHERE username = ?1",
            [credentials.username.trim()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let stored = found
        .as_ref()
        .map_or_else(|| dummy_hash().to_string(), |(_, hash)| hash.clone());
    let password = credentials.password;
    let matches = blocking(move || verify_password(&password, &stored)).await?;
    let Some((user, _)) = found.filter(|_| matches) else {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "Wrong username or password.",
        ));
    };
    let conn = state.db();
    let token = create_session(&conn, user)?;
    let user = profile(&conn, user)?;
    Ok(Json(AuthResponse { token, user }))
}

async fn logout(State(state): State<AppState>, user: AuthUser) -> ApiResult<StatusCode> {
    state.db().execute(
        "DELETE FROM sessions WHERE token_hash = ?1",
        [token_hash(&user.token)],
    )?;
    Ok(StatusCode::NO_CONTENT)
}

async fn me(State(state): State<AppState>, user: AuthUser) -> ApiResult<Json<UserProfile>> {
    Ok(Json(profile(&state.db(), user.id)?))
}

async fn list_decks(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<SavedDeck>>> {
    let conn = state.db();
    let mut statement =
        conn.prepare("SELECT id, data FROM decks WHERE user_id = ?1 ORDER BY id")?;
    let rows = statement.query_map([user.id], |row| {
        Ok((row.get::<_, DeckId>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut decks = Vec::new();
    for row in rows {
        let (id, data) = row?;
        let deck: DeckList = serde_json::from_str(&data).map_err(ApiError::internal)?;
        let validity = state.rules.deck_validity(&deck);
        decks.push(SavedDeck { id, deck, validity });
    }
    Ok(Json(decks))
}

async fn create_deck(
    State(state): State<AppState>,
    user: AuthUser,
    Json(mut deck): Json<DeckList>,
) -> ApiResult<(StatusCode, Json<SavedDeck>)> {
    deck.name = deck.name.trim().to_string();
    validate_deck_shape(&deck).map_err(ApiError::bad_request)?;
    state.rules.check_deck(&deck).map_err(ApiError::bad_request)?;
    let conn = state.db();
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM decks WHERE user_id = ?1",
        [user.id],
        |row| row.get(0),
    )?;
    if count >= MAX_DECKS_PER_USER {
        return Err(ApiError::bad_request(format!(
            "You can keep at most {MAX_DECKS_PER_USER} decks."
        )));
    }
    let data = serde_json::to_string(&deck).map_err(ApiError::internal)?;
    conn.execute(
        "INSERT INTO decks (user_id, name, data, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![user.id, deck.name, data, now()],
    )?;
    let id = conn.last_insert_rowid();
    let validity = state.rules.deck_validity(&deck);
    Ok((StatusCode::CREATED, Json(SavedDeck { id, deck, validity })))
}

async fn update_deck(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<DeckId>,
    Json(mut deck): Json<DeckList>,
) -> ApiResult<Json<SavedDeck>> {
    deck.name = deck.name.trim().to_string();
    validate_deck_shape(&deck).map_err(ApiError::bad_request)?;
    state.rules.check_deck(&deck).map_err(ApiError::bad_request)?;
    let data = serde_json::to_string(&deck).map_err(ApiError::internal)?;
    let conn = state.db();
    let updated = conn.execute(
        "UPDATE decks SET name = ?1, data = ?2 WHERE id = ?3 AND user_id = ?4",
        params![deck.name, data, id, user.id],
    )?;
    if updated == 0 {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "No such deck."));
    }
    let validity = state.rules.deck_validity(&deck);
    Ok(Json(SavedDeck { id, deck, validity }))
}

async fn delete_deck(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<DeckId>,
) -> ApiResult<StatusCode> {
    let deleted = state.db().execute(
        "DELETE FROM decks WHERE id = ?1 AND user_id = ?2",
        params![id, user.id],
    )?;
    if deleted == 0 {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "No such deck."));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn report_match(
    State(state): State<AppState>,
    Json(report): Json<MatchReport<Move>>,
) -> ApiResult<(StatusCode, Json<MatchRecorded>)> {
    if report.winner > 1 {
        return Err(ApiError::bad_request("The winner must be seat 0 or 1."));
    }
    let conn = state.db();
    let mut players = [0; 2];
    for (seat, token) in report.tokens.iter().enumerate() {
        players[seat] = session_user(&conn, token)?.ok_or_else(ApiError::unauthorized)?;
    }
    if players[0] == players[1] {
        return Err(ApiError::bad_request("A player can't play against themselves."));
    }
    let deck_name = |name: &str| name.trim().chars().take(gemknight_api::DECK_NAME_MAX).collect::<String>();
    conn.execute(
        "INSERT INTO matches (player1_id, player2_id, winner_id, deck1, deck2, turns, finished_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            players[0],
            players[1],
            players[report.winner],
            deck_name(&report.decks[0]),
            deck_name(&report.decks[1]),
            report.turns,
            now()
        ],
    )?;
    let id = conn.last_insert_rowid();
    let demo_id = store_demo(&conn, players, &report)?;
    let recorded = MatchRecorded {
        id,
        players: [profile(&conn, players[0])?, profile(&conn, players[1])?],
        demo_id,
    };
    Ok((StatusCode::CREATED, Json(recorded)))
}

/// Stores a finished hot-seat game as a `games` row (status already
/// `finished`) with its full move log, so it can be watched back exactly
/// like a finished online match, through the same `games` endpoints.
fn store_demo(conn: &Connection, players: [UserId; 2], report: &MatchReport<Move>) -> ApiResult<MatchId> {
    let host_deck = serde_json::to_string(&report.full_decks[0]).map_err(ApiError::internal)?;
    let guest_deck = serde_json::to_string(&report.full_decks[1]).map_err(ApiError::internal)?;
    let when = now();
    conn.execute(
        "INSERT INTO games
             (host_id, guest_id, status, seed, host_deck, guest_deck, winner_seat, forfeit, data_version,
              card_set, game_version, rules_version, created_at, updated_at)
         VALUES (?1, ?2, 'finished', ?3, ?4, ?5, ?6, 0, ?7, ?9, ?10, ?11, ?8, ?8)",
        params![
            players[0],
            players[1],
            report.seed as i64,
            host_deck,
            guest_deck,
            report.winner as i64,
            report.data_version as i64,
            when,
            // An unknown or missing set is stored as legacy.
            CardSet::from_id(&report.card_set).id(),
            report.game_version.chars().take(32).collect::<String>(),
            report.rules_version.max(1),
        ],
    )?;
    let id = conn.last_insert_rowid();
    for (index, entry) in report.moves.iter().enumerate() {
        let data = serde_json::to_string(&entry.mv).map_err(ApiError::internal)?;
        conn.execute(
            "INSERT INTO game_moves (game_id, idx, seat, data) VALUES (?1, ?2, ?3, ?4)",
            params![id, index as i64, entry.seat as i64, data],
        )?;
    }
    Ok(id)
}

#[cfg(test)]
mod card_set_tests {
    use super::*;

    const CARDS: &str = include_str!("../../data/cards.yaml");
    const CARDS_V10: &str = include_str!("../../data/cards_v10.yaml");
    const DECKS_V10: &str = include_str!("../../data/decks_v10.yaml");
    const CARDS_V14: &str = include_str!("../../data/cards_v14.yaml");
    const DECKS_V14: &str = include_str!("../../data/decks_v14.yaml");
    const CARDS_LEGACY: &str = include_str!("../../data/cards_legacy.yaml");
    const ABILITIES: &str = include_str!("../../data/abilities.yaml");
    const DECKS: &str = include_str!("../../data/decks.yaml");
    const DECKS_LEGACY: &str = include_str!("../../data/decks_legacy.yaml");

    fn rules() -> Rules {
        Rules::from_yaml(CARDS, ABILITIES, DECKS)
            .unwrap()
            .with_older_set(CardSet::V14, CARDS_V14, ABILITIES, DECKS_V14)
            .unwrap()
            .with_older_set(CardSet::V10, CARDS_V10, ABILITIES, DECKS_V10)
            .unwrap()
            .with_older_set(CardSet::Legacy, CARDS_LEGACY, ABILITIES, DECKS_LEGACY)
            .unwrap()
    }

    #[test]
    fn the_database_keeps_card_sets_and_rules() {
        let conn = open_memory_db().unwrap();
        let files = |cards: &str| CardSetData {
            id: "v28".into(),
            cards: cards.into(),
            abilities: "a".into(),
            decks: "d".into(),
        };
        publish_card_set(&conn, files("one")).unwrap();
        conn.execute("UPDATE card_sets SET cards = 'edited'", []).unwrap();
        // Unchanged files don't overwrite an edit made in the database.
        assert_eq!(publish_card_set(&conn, files("one")).unwrap().cards, "edited");
        assert_eq!(publish_card_set(&conn, files("two")).unwrap().cards, "two");

        let rules = include_str!("../../data/rules.yaml");
        publish_rulesets(&conn, rules).unwrap();
        // A published version never changes.
        let stored = publish_rulesets(&conn, &rules.replace("max_hand_size: 7", "max_hand_size: 9")).unwrap();
        assert_eq!(Ruleset::parse_all(&stored).unwrap(), Ruleset::parse_all(rules).unwrap());
    }

    #[test]
    fn matches_from_before_card_sets_are_legacy() {
        let conn = Connection::open_in_memory().unwrap();
        // The `games` table as it was before card sets.
        conn.execute_batch(
            "CREATE TABLE games (
                 id INTEGER PRIMARY KEY, host_id INTEGER NOT NULL, guest_id INTEGER,
                 status TEXT NOT NULL, seed INTEGER NOT NULL, host_deck TEXT NOT NULL,
                 guest_deck TEXT, winner_seat INTEGER, forfeit INTEGER NOT NULL DEFAULT 0,
                 data_version INTEGER NOT NULL DEFAULT 0,
                 created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             INSERT INTO games (host_id, status, seed, host_deck, created_at, updated_at)
                 VALUES (1, 'finished', 1, '{}', 0, 0);",
        )
        .unwrap();
        migrate(&conn).unwrap();
        let (set, version): (String, String) = conn
            .query_row("SELECT card_set, game_version FROM games", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(CardSet::from_id(&set), CardSet::Legacy);
        assert_eq!(version, "");
        // Migrating again is a no-op.
        migrate(&conn).unwrap();
    }

    #[test]
    fn each_card_set_deals_its_own_cards() {
        let rules = rules();
        assert_eq!(rules.card_set(), CardSet::V28);
        let legacy = rules.for_set(CardSet::Legacy);
        let current = rules.for_set(CardSet::V28);
        assert_eq!(rules.for_set(CardSet::V10).card_set(), CardSet::V10);
        assert_eq!(legacy.card_set(), CardSet::Legacy);
        assert_eq!(current.card_set(), CardSet::V28);

        let decks = |yaml| -> [DeckList; 2] {
            gemknight::game::decks_from_yaml(yaml).unwrap().try_into().unwrap()
        };
        let old = legacy.build_game(decks(DECKS_LEGACY), 5, Ruleset::V1).unwrap();
        let new = current.build_game(decks(DECKS), 5, Ruleset::V1).unwrap();
        // Leo Gulae (101) changed in v10; the legacy copy keeps its old
        // stats under a `_legacy` name.
        let old_leo = old.hero_definition(1, 101).unwrap();
        let new_leo = new.hero_definition(1, 101).unwrap();
        assert_eq!((old_leo.name.as_str(), old_leo.attack, old_leo.defense), ("Leo Gulae_legacy", 26, 16));
        assert_eq!((new_leo.name.as_str(), new_leo.attack, new_leo.defense), ("Leo Gulae", 30, 22));
    }

    #[test]
    fn legacy_decks_with_retired_cards_still_build_for_replays() {
        // The legacy Lidércek preset uses cards v10 dropped (2105, 2106,
        // 4010): the legacy set still knows them, v10 doesn't.
        let rules = rules();
        let preset = gemknight::game::decks_from_yaml(DECKS_LEGACY).unwrap();
        assert!(rules.for_set(CardSet::Legacy).check_deck(&preset[1]).is_ok());
        assert!(rules.for_set(CardSet::V10).check_deck(&preset[1]).is_err());
        let error = rules.check_deck(&preset[1]).unwrap_err();
        assert!(error.contains("Karmok Csapása ×"), "{error}");
    }

    #[test]
    fn an_unloaded_set_falls_back_to_the_current_one() {
        let rules = Rules::from_yaml(CARDS, ABILITIES, DECKS).unwrap();
        assert_eq!(rules.for_set(CardSet::Legacy).card_set(), CardSet::V28);
    }

    #[test]
    fn the_legacy_set_replays_matches_recorded_before_it_was_frozen() {
        let rules = rules();
        let legacy = rules.for_set(CardSet::Legacy);
        // The fingerprint the last pre-v10 build recorded.
        assert!(CardSet::Legacy.replays_exactly(7_171_639_164_274_991_370, legacy.data_version));
        assert!(CardSet::Legacy.replays_exactly(legacy.data_version, legacy.data_version));
        assert!(!CardSet::V28.replays_exactly(7_171_639_164_274_991_370, rules.data_version));
    }
}
