//! Runs the Gemknight account server.
//!
//! Environment:
//! - `GEMKNIGHT_ADDR`  listen address (default `127.0.0.1:3000`)
//! - `GEMKNIGHT_DB`    SQLite file (default `gemknight.db`)
//! - `GEMKNIGHT_CARDS` card catalog (default `data/cards.yaml`)
//! - `GEMKNIGHT_ABILITIES` hero abilities (default `data/abilities.yaml`)
//! - `GEMKNIGHT_DECKS` preset decks (default `data/decks.yaml`)
//! - `GEMKNIGHT_REGISTRATION` `open` (default) or `closed` to refuse new accounts
//!
//! Online players' clients must use the same card and ability files.

use gemknight_server::{AppState, Rules, open_db, purge_expired_sessions, router};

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
    let registration_open = match env_or("GEMKNIGHT_REGISTRATION", "open").as_str() {
        "open" => true,
        "closed" => false,
        other => return Err(format!("GEMKNIGHT_REGISTRATION must be open or closed, not {other}").into()),
    };

    let read = |path: &str| {
        std::fs::read_to_string(path).map_err(|error| format!("could not read {path}: {error}"))
    };
    let rules = Rules::from_yaml(&read(&cards_path)?, &read(&abilities_path)?, &read(&decks_path)?)?;
    let db = open_db(&db_path)?;
    let purged = purge_expired_sessions(&db)?;
    if purged > 0 {
        println!("removed {purged} expired session(s)");
    }

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    println!(
        "Gemknight server listening on http://{addr} (database {db_path}, registration {})",
        if registration_open { "open" } else { "closed" }
    );
    let state = AppState::new(db, rules).with_registration(registration_open);
    axum::serve(listener, router(state)).await?;
    Ok(())
}
