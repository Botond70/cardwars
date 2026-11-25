//! Runs the Gemknight account server.
//!
//! Environment:
//! - `GEMKNIGHT_ADDR`  listen address (default `127.0.0.1:3000`)
//! - `GEMKNIGHT_DB`    SQLite file (default `gemknight.db`)
//! - `GEMKNIGHT_CARDS` card catalog for deck checks (default `data/cards.yaml`)

use gemknight_server::{AppState, Catalog, open_db, purge_expired_sessions, router};

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let addr = env_or("GEMKNIGHT_ADDR", "127.0.0.1:3000");
    let db_path = env_or("GEMKNIGHT_DB", "gemknight.db");
    let cards_path = env_or("GEMKNIGHT_CARDS", "data/cards.yaml");

    let catalog = std::fs::read_to_string(&cards_path)
        .map_err(|error| format!("could not read {cards_path}: {error}"))
        .and_then(|yaml| Catalog::from_yaml(&yaml))?;
    let db = open_db(&db_path)?;
    let purged = purge_expired_sessions(&db)?;
    if purged > 0 {
        println!("removed {purged} expired session(s)");
    }

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    println!("Gemknight server listening on http://{addr} (database {db_path})");
    axum::serve(listener, router(AppState::new(db, catalog))).await?;
    Ok(())
}
