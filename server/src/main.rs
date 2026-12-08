//! Runs the Gemknight account server.
//!
//! Environment:
//! - `GEMKNIGHT_ADDR`  listen address (default `127.0.0.1:3000`)
//! - `GEMKNIGHT_DB`    SQLite file (default `gemknight.db`)
//! - `GEMKNIGHT_CARDS` card catalog (default `data/cards.yaml`)
//! - `GEMKNIGHT_ABILITIES` hero abilities (default `data/abilities.yaml`)
//! - `GEMKNIGHT_DECKS` preset decks (default `data/decks.yaml`)
//! - `GEMKNIGHT_RULES` versioned game rules (default `data/rules.yaml`)
//! - `GEMKNIGHT_CARDS_V14` / `GEMKNIGHT_DECKS_V14` the frozen v14 card set
//! - `GEMKNIGHT_CARDS_V10` / `GEMKNIGHT_DECKS_V10` the frozen v10 card set
//!   (default `data/cards_v10.yaml` / `data/decks_v10.yaml`)
//! - `GEMKNIGHT_CARDS_LEGACY` / `GEMKNIGHT_DECKS_LEGACY` the frozen legacy
//!   card set that matches from before v10 replay against (default
//!   `data/cards_legacy.yaml` / `data/decks_legacy.yaml`)
//! - `GEMKNIGHT_REGISTRATION` `open` (default) or `closed` to refuse new accounts
//!
//! The card and rules files are published into the database at startup, and
//! clients fetch them from `GET /api/data`.

use gemknight::card_set::{CardSet, GAME_VERSION};
use gemknight_api::CardSetData;
use gemknight_server::{
    AppState, Rules, open_db, publish_card_set, publish_rulesets, purge_expired_sessions, router,
};

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let addr = env_or("GEMKNIGHT_ADDR", "127.0.0.1:3000");
    let db_path = env_or("GEMKNIGHT_DB", "gemknight.db");
    let cards_path = env_or("GEMKNIGHT_CARDS", "data/cards.yaml");
    let abilities_path = env_or("GEMKNIGHT_ABILITIES", "data/abilities.yaml");
    let decks_path = env_or("GEMKNIGHT_DECKS", "data/decks.yaml");
    let rules_path = env_or("GEMKNIGHT_RULES", "data/rules.yaml");
    let v14_cards_path = env_or("GEMKNIGHT_CARDS_V14", "data/cards_v14.yaml");
    let v14_decks_path = env_or("GEMKNIGHT_DECKS_V14", "data/decks_v14.yaml");
    let v10_cards_path = env_or("GEMKNIGHT_CARDS_V10", "data/cards_v10.yaml");
    let v10_decks_path = env_or("GEMKNIGHT_DECKS_V10", "data/decks_v10.yaml");
    let legacy_cards_path = env_or("GEMKNIGHT_CARDS_LEGACY", "data/cards_legacy.yaml");
    let legacy_decks_path = env_or("GEMKNIGHT_DECKS_LEGACY", "data/decks_legacy.yaml");
    let registration_open = match env_or("GEMKNIGHT_REGISTRATION", "open").as_str() {
        "open" => true,
        "closed" => false,
        other => return Err(format!("GEMKNIGHT_REGISTRATION must be open or closed, not {other}").into()),
    };

    let read = |path: &str| {
        std::fs::read_to_string(path).map_err(|error| format!("could not read {path}: {error}"))
    };
    let abilities = read(&abilities_path)?;
    let db = open_db(&db_path)?;
    // The files are published to the database, and the database is what the
    // server plays with.
    let publish = |set: CardSet, cards: &str, decks: &str| -> Result<_, Box<dyn std::error::Error>> {
        Ok(publish_card_set(
            &db,
            CardSetData {
                id: set.id().to_string(),
                cards: read(cards)?,
                abilities: abilities.clone(),
                decks: read(decks)?,
            },
        )?)
    };
    let current = publish(CardSet::CURRENT, &cards_path, &decks_path)?;
    let older = [
        (CardSet::V14, publish(CardSet::V14, &v14_cards_path, &v14_decks_path)?),
        (CardSet::V10, publish(CardSet::V10, &v10_cards_path, &v10_decks_path)?),
        (CardSet::Legacy, publish(CardSet::Legacy, &legacy_cards_path, &legacy_decks_path)?),
    ];
    let mut rules = Rules::from_yaml(&current.cards, &current.abilities, &current.decks)?
        .with_rulesets(&publish_rulesets(&db, &read(&rules_path)?)?)?;
    for (set, files) in older {
        rules = rules.with_older_set(set, &files.cards, &files.abilities, &files.decks)?;
    }
    let purged = purge_expired_sessions(&db)?;
    if purged > 0 {
        println!("removed {purged} expired session(s)");
    }

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    println!(
        "Gemknight server {GAME_VERSION} listening on http://{addr} (database {db_path}, registration {}, cards {}, rules v{})",
        if registration_open { "open" } else { "closed" },
        rules.card_set(),
        rules.ruleset().version
    );
    let state = AppState::new(db, rules).with_registration(registration_open);
    axum::serve(listener, router(state)).await?;
    Ok(())
}
