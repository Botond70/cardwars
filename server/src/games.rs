//! Online matches: open rooms, joining, the shared move log, and results.
//!
//! The server runs the same rules engine as the clients. Every posted move
//! is applied to the server's copy of the game first, so an illegal move,
//! a move out of turn, or a move from a stale table is refused before
//! anyone else sees it. When the engine declares a winner the result is
//! recorded like any other match.

use std::collections::hash_map::Entry;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use gemknight::card_set::{CardSet, GAME_VERSION};
use gemknight::game::{Game, Move};
use gemknight_api::{
    DeckChoiceBody, DeckList, MatchId, MatchInfo, MatchStatus, MatchUpdate, MoveAccepted, MovePost,
    OpenMatch, SeatMove, UserId,
};
use rand::Rng;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;

use crate::{ApiError, ApiResult, AppState, AuthUser, Rules, now};

/// Open rooms shown in the lobby list.
const OPEN_LIST_LIMIT: usize = 50;

fn parse_status(text: &str) -> MatchStatus {
    match text {
        "waiting" => MatchStatus::Waiting,
        "active" => MatchStatus::Active,
        _ => MatchStatus::Finished,
    }
}

/// One `games` row.
struct MatchRow {
    id: MatchId,
    status: MatchStatus,
    host: UserId,
    guest: Option<UserId>,
    names: [Option<String>; 2],
    decks: [Option<DeckList>; 2],
    seed: u64,
    winner: Option<usize>,
    forfeit: bool,
    /// Fingerprint of the data this match was dealt with — stored at
    /// creation (online) or reported (hot-seat) time, not the server's
    /// current one, so an old demo still flags itself after a data update.
    data_version: u64,
    /// The card set the match was dealt with; legacy for every match from
    /// before card sets existed.
    card_set: CardSet,
    game_version: String,
    rules_version: u32,
    /// The room's last update (unix seconds): when it finished, for a
    /// finished match.
    updated_at: i64,
}

impl MatchRow {
    fn seat_of(&self, user: UserId) -> Option<usize> {
        if self.host == user {
            Some(0)
        } else if self.guest == Some(user) {
            Some(1)
        } else {
            None
        }
    }

    fn info(&self, seat: usize) -> MatchInfo {
        MatchInfo {
            id: self.id,
            status: self.status,
            players: self.names.clone(),
            decks: self.decks.clone(),
            seed: self.seed,
            your_seat: seat,
            winner: self.winner,
            forfeit: self.forfeit,
            finished_at: self.updated_at,
            data_version: self.data_version,
            card_set: self.card_set.id().to_string(),
            game_version: self.game_version.clone(),
            rules_version: self.rules_version,
        }
    }

    fn both_decks(&self) -> Option<[DeckList; 2]> {
        Some([self.decks[0].clone()?, self.decks[1].clone()?])
    }
}

const MATCH_COLUMNS: &str = "g.id, g.status, g.host_id, g.guest_id, h.username, u.username,
     g.host_deck, g.guest_deck, g.seed, g.winner_seat, g.forfeit, g.data_version, g.updated_at,
     g.card_set, g.game_version, g.rules_version
     FROM games g JOIN users h ON h.id = g.host_id LEFT JOIN users u ON u.id = g.guest_id";

fn read_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<MatchRow> {
    let deck = |text: Option<String>| text.and_then(|text| serde_json::from_str(&text).ok());
    Ok(MatchRow {
        id: row.get(0)?,
        status: parse_status(&row.get::<_, String>(1)?),
        host: row.get(2)?,
        guest: row.get(3)?,
        names: [row.get(4)?, row.get(5)?],
        decks: [deck(row.get(6)?), deck(row.get(7)?)],
        // Stored as the same 64 bits in SQLite's signed integer.
        seed: row.get::<_, i64>(8)? as u64,
        winner: row.get::<_, Option<i64>>(9)?.map(|seat| seat as usize),
        forfeit: row.get(10)?,
        data_version: row.get::<_, i64>(11)? as u64,
        updated_at: row.get(12)?,
        card_set: CardSet::from_id(&row.get::<_, String>(13)?),
        game_version: row.get(14)?,
        rules_version: row.get(15)?,
    })
}

fn load_row(conn: &Connection, id: MatchId) -> ApiResult<MatchRow> {
    conn.query_row(
        &format!("SELECT {MATCH_COLUMNS} WHERE g.id = ?1"),
        [id],
        read_row,
    )
    .optional()?
    .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "No such match."))
}

/// The match, as seen by one of its players; outsiders get "not found".
fn load_for(conn: &Connection, id: MatchId, user: UserId) -> ApiResult<(MatchRow, usize)> {
    let row = load_row(conn, id)?;
    let seat = row
        .seat_of(user)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "No such match."))?;
    Ok((row, seat))
}

fn load_moves(conn: &Connection, id: MatchId, since: usize) -> ApiResult<Vec<SeatMove<Move>>> {
    let mut statement =
        conn.prepare("SELECT seat, data FROM game_moves WHERE game_id = ?1 AND idx >= ?2 ORDER BY idx")?;
    let rows = statement.query_map(params![id, since as i64], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut moves = Vec::new();
    for row in rows {
        let (seat, data) = row?;
        let mv = serde_json::from_str(&data).map_err(ApiError::internal)?;
        moves.push(SeatMove {
            seat: seat as usize,
            mv,
        });
    }
    Ok(moves)
}

fn move_count(conn: &Connection, id: MatchId) -> ApiResult<usize> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM game_moves WHERE game_id = ?1",
        [id],
        |row| row.get(0),
    )?;
    Ok(count as usize)
}

/// Deals the match's game and replays its log.
fn rebuild(conn: &Connection, rules: &Rules, row: &MatchRow) -> ApiResult<Game> {
    let decks = row
        .both_decks()
        .ok_or_else(|| ApiError::bad_request("That match hasn't started."))?;
    let mut game = rules
        .for_set(row.card_set)
        .build_game(decks, row.seed, rules.ruleset_for(row.rules_version))
        .map_err(ApiError::internal)?;
    for (index, entry) in load_moves(conn, row.id, 0)?.into_iter().enumerate() {
        game.apply_move(entry.seat, entry.mv).map_err(|error| {
            ApiError::internal(format!("match {} move {index} no longer applies: {error:?}", row.id))
        })?;
    }
    Ok(game)
}

/// Marks the match finished and adds it to both players' records.
fn finish(
    conn: &Connection,
    row: &MatchRow,
    winner: usize,
    forfeit: bool,
    turns: u32,
) -> ApiResult<()> {
    let guest = row
        .guest
        .ok_or_else(|| ApiError::bad_request("That match hasn't started."))?;
    let players = [row.host, guest];
    let deck_name = |seat: usize| {
        row.decks[seat]
            .as_ref()
            .map(|deck| deck.name.clone())
            .unwrap_or_default()
    };
    conn.execute(
        "UPDATE games SET status = 'finished', winner_seat = ?2, forfeit = ?3, updated_at = ?4
         WHERE id = ?1",
        params![row.id, winner as i64, forfeit, now()],
    )?;
    conn.execute(
        "INSERT INTO matches (player1_id, player2_id, winner_id, deck1, deck2, turns, finished_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            players[0],
            players[1],
            players[winner],
            deck_name(0),
            deck_name(1),
            turns,
            now()
        ],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `GET /api/games/open`: rooms waiting for a second player, newest first,
/// not counting the caller's own.
pub(crate) async fn list_open(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<OpenMatch>>> {
    let conn = state.db();
    let mut statement = conn.prepare(
        "SELECT g.id, h.username, g.host_deck, g.created_at
         FROM games g JOIN users h ON h.id = g.host_id
         WHERE g.status = 'waiting' AND g.host_id != ?1
         ORDER BY g.created_at DESC, g.id DESC LIMIT ?2",
    )?;
    let rows = statement.query_map(params![user.id, OPEN_LIST_LIMIT as i64], |row| {
        Ok((
            row.get::<_, MatchId>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, i64>(3)?,
        ))
    })?;
    let mut open = Vec::new();
    for row in rows {
        let (id, host, deck, created_at) = row?;
        let deck = serde_json::from_str::<DeckList>(&deck)
            .map(|deck| deck.name)
            .unwrap_or_default();
        open.push(OpenMatch {
            id,
            host,
            deck,
            created_at,
        });
    }
    Ok(Json(open))
}

/// `GET /api/games/mine`: the caller's unfinished matches, to resume.
pub(crate) async fn mine(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<MatchInfo>>> {
    let conn = state.db();
    let mut statement = conn.prepare(&format!(
        "SELECT {MATCH_COLUMNS}
         WHERE g.status != 'finished' AND (g.host_id = ?1 OR g.guest_id = ?1)
         ORDER BY g.updated_at DESC"
    ))?;
    let rows = statement.query_map([user.id], read_row)?;
    let mut matches = Vec::new();
    for row in rows {
        let row = row?;
        if let Some(seat) = row.seat_of(user.id) {
            matches.push(row.info(seat));
        }
    }
    Ok(Json(matches))
}

/// Finished matches to list on `/api/demos`: watched the same way whether
/// they were played online or reported from a hot-seat table.
const DEMO_LIST_LIMIT: usize = 100;

/// `GET /api/demos`: the caller's finished matches, newest first.
pub(crate) async fn demos(
    State(state): State<AppState>,
    user: AuthUser,
) -> ApiResult<Json<Vec<MatchInfo>>> {
    let conn = state.db();
    let mut statement = conn.prepare(&format!(
        "SELECT {MATCH_COLUMNS}
         WHERE g.status = 'finished' AND (g.host_id = ?1 OR g.guest_id = ?1)
         ORDER BY g.id DESC LIMIT ?2"
    ))?;
    let rows = statement.query_map(params![user.id, DEMO_LIST_LIMIT as i64], read_row)?;
    let mut matches = Vec::new();
    for row in rows {
        let row = row?;
        if let Some(seat) = row.seat_of(user.id) {
            matches.push(row.info(seat));
        }
    }
    Ok(Json(matches))
}

/// `POST /api/games`: opens a room with the caller's deck in seat 1.
pub(crate) async fn create(
    State(state): State<AppState>,
    user: AuthUser,
    Json(body): Json<DeckChoiceBody>,
) -> ApiResult<(StatusCode, Json<MatchInfo>)> {
    state
        .rules
        .validate_for_play(&body.deck)
        .and_then(|()| state.rules.check_commander(&body.deck, state.rules.ruleset()))
        .map_err(ApiError::bad_request)?;
    let conn = state.db();
    let waiting: i64 = conn.query_row(
        "SELECT COUNT(*) FROM games WHERE host_id = ?1 AND status = 'waiting'",
        [user.id],
        |row| row.get(0),
    )?;
    if waiting > 0 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "You already have an open match. Cancel it to open another.",
        ));
    }
    let seed: u64 = rand::rng().random();
    let deck = serde_json::to_string(&body.deck).map_err(ApiError::internal)?;
    conn.execute(
        "INSERT INTO games (host_id, status, seed, host_deck, data_version, card_set, game_version, rules_version, created_at, updated_at)
         VALUES (?1, 'waiting', ?2, ?3, ?4, ?6, ?7, ?8, ?5, ?5)",
        params![
            user.id,
            seed as i64,
            deck,
            state.rules.data_version as i64,
            now(),
            state.rules.card_set().id(),
            GAME_VERSION,
            state.rules.ruleset().version,
        ],
    )?;
    let row = load_row(&conn, conn.last_insert_rowid())?;
    Ok((StatusCode::CREATED, Json(row.info(0))))
}

/// `POST /api/games/{id}/join`: takes seat 2 and starts the match.
pub(crate) async fn join(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<MatchId>,
    Json(body): Json<DeckChoiceBody>,
) -> ApiResult<Json<MatchInfo>> {
    let mut games = state.games();
    let conn = state.db();
    let mut row = load_row(&conn, id)?;
    // The guest plays with the cards the room was opened with.
    let rules = state.rules.for_set(row.card_set);
    rules.validate_for_play(&body.deck).map_err(ApiError::bad_request)?;
    if row.status != MatchStatus::Waiting {
        return Err(ApiError::new(StatusCode::CONFLICT, "That match has already started."));
    }
    if row.host == user.id {
        return Err(ApiError::bad_request("You can't join your own match."));
    }
    let host_deck = row.decks[0]
        .clone()
        .ok_or_else(|| ApiError::internal(format!("match {id} lost its host deck")))?;
    let game = rules
        .build_game(
            [host_deck, body.deck.clone()],
            row.seed,
            state.rules.ruleset_for(row.rules_version),
        )
        .map_err(ApiError::bad_request)?;
    let deck = serde_json::to_string(&body.deck).map_err(ApiError::internal)?;
    let joined = conn.execute(
        "UPDATE games SET guest_id = ?2, guest_deck = ?3, status = 'active', updated_at = ?4
         WHERE id = ?1 AND status = 'waiting'",
        params![id, user.id, deck, now()],
    )?;
    if joined == 0 {
        return Err(ApiError::new(StatusCode::CONFLICT, "That match has already started."));
    }
    games.insert(id, game);
    row = load_row(&conn, id)?;
    Ok(Json(row.info(1)))
}

#[derive(Deserialize)]
pub(crate) struct Since {
    #[serde(default)]
    since: usize,
}

/// `GET /api/games/{id}?since=n`: the match and its moves from `n` on.
/// Clients poll this to see their opponent's moves.
pub(crate) async fn update(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<MatchId>,
    Query(Since { since }): Query<Since>,
) -> ApiResult<Json<MatchUpdate<Move>>> {
    let conn = state.db();
    let (row, seat) = load_for(&conn, id, user.id)?;
    Ok(Json(MatchUpdate {
        info: row.info(seat),
        moves: load_moves(&conn, id, since)?,
        total: move_count(&conn, id)?,
    }))
}

/// `POST /api/games/{id}/moves`: appends the caller's move to the log if
/// the engine accepts it.
pub(crate) async fn post_move(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<MatchId>,
    Json(post): Json<MovePost<Move>>,
) -> ApiResult<Json<MoveAccepted>> {
    let mut games = state.games();
    let conn = state.db();
    let (row, seat) = load_for(&conn, id, user.id)?;
    if row.status != MatchStatus::Active {
        return Err(ApiError::new(StatusCode::CONFLICT, "That match isn't being played."));
    }
    let total = move_count(&conn, id)?;
    if post.index != total {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Your table is behind the match; it will catch up.",
        ));
    }
    let game = match games.entry(id) {
        Entry::Occupied(cached) => cached.into_mut(),
        Entry::Vacant(slot) => slot.insert(rebuild(&conn, &state.rules, &row)?),
    };
    game.apply_move(seat, post.mv)
        .map_err(|error| ApiError::bad_request(format!("That move isn't allowed: {error:?}")))?;
    let data = serde_json::to_string(&post.mv).map_err(ApiError::internal)?;
    conn.execute(
        "INSERT INTO game_moves (game_id, idx, seat, data) VALUES (?1, ?2, ?3, ?4)",
        params![id, total as i64, seat as i64, data],
    )?;
    conn.execute("UPDATE games SET updated_at = ?2 WHERE id = ?1", params![id, now()])?;
    let winner = game.winner();
    let turns = game.turn();
    let status = if let Some(winner) = winner {
        finish(&conn, &row, winner, false, turns)?;
        games.remove(&id);
        MatchStatus::Finished
    } else {
        MatchStatus::Active
    };
    Ok(Json(MoveAccepted {
        total: total + 1,
        status,
        winner,
    }))
}

/// `POST /api/games/{id}/forfeit`: gives the match to the opponent.
pub(crate) async fn forfeit(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<MatchId>,
) -> ApiResult<Json<MatchInfo>> {
    let mut games = state.games();
    let conn = state.db();
    let (row, seat) = load_for(&conn, id, user.id)?;
    if row.status != MatchStatus::Active {
        return Err(ApiError::new(StatusCode::CONFLICT, "That match isn't being played."));
    }
    let turns = match games.remove(&id) {
        Some(game) => game.turn(),
        None => rebuild(&conn, &state.rules, &row).map_or(0, |game| game.turn()),
    };
    finish(&conn, &row, 1 - seat, true, turns)?;
    let row = load_row(&conn, id)?;
    Ok(Json(row.info(seat)))
}

/// `DELETE /api/games/{id}`: the host closes a room nobody has joined.
pub(crate) async fn cancel(
    State(state): State<AppState>,
    user: AuthUser,
    Path(id): Path<MatchId>,
) -> ApiResult<StatusCode> {
    let deleted = state.db().execute(
        "DELETE FROM games WHERE id = ?1 AND host_id = ?2 AND status = 'waiting'",
        params![id, user.id],
    )?;
    if deleted == 0 {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "Only an open match you created can be cancelled.",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}
