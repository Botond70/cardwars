//! HTTP client for the Gemknight account server (`server/`).
//!
//! Desktop: the server address comes from `GEMKNIGHT_SERVER` at run time,
//! otherwise `GEMKNIGHT_DESKTOP_SERVER` at build time (set in
//! `.cargo/config.toml`), otherwise `http://127.0.0.1:3000`.
//! Web: `GEMKNIGHT_SERVER` at build time, otherwise the page's own origin
//! (the web build expects `/api` on the host that serves it).

use gemknight::game::{DeckList, Move};
use gemknight_api::{
    AuthResponse, Credentials, DeckChoiceBody, DeckId, ErrorBody, GameData, MatchId, MatchInfo,
    MatchRecorded, MatchReport, MatchUpdate, MoveAccepted, MovePost, OpenMatch, SavedDeck,
    UserProfile,
};
use reqwest::{RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;

pub const DEFAULT_SERVER: &str = "http://127.0.0.1:3000";

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    base: String,
}

impl Client {
    pub fn from_env() -> Self {
        #[cfg(feature = "desktop")]
        let base = std::env::var("GEMKNIGHT_SERVER")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| option_env!("GEMKNIGHT_DESKTOP_SERVER").map(String::from))
            .unwrap_or_else(|| DEFAULT_SERVER.into());
        #[cfg(feature = "web")]
        let base = option_env!("GEMKNIGHT_SERVER")
            .map(String::from)
            .or_else(|| web_sys::window()?.location().origin().ok())
            .unwrap_or_else(|| DEFAULT_SERVER.into());
        // Routes already start with `/api`, so accept the address with or
        // without it (`https://host/api` and `https://host` both work).
        let base = base.trim().trim_end_matches('/');
        let base = base.strip_suffix("/api").unwrap_or(base);
        Self {
            http: reqwest::Client::new(),
            base: base.to_string(),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// The card sets and rules the server plays with.
    pub async fn game_data(&self) -> Result<GameData, String> {
        self.json(self.http.get(self.url("/api/data"))).await
    }

    pub async fn register(&self, credentials: &Credentials) -> Result<AuthResponse, String> {
        self.json(self.http.post(self.url("/api/register")).json(credentials))
            .await
    }

    pub async fn report_match(&self, report: &MatchReport<Move>) -> Result<MatchRecorded, String> {
        self.json(self.http.post(self.url("/api/matches")).json(report))
            .await
    }

    /// Finished matches the account played, hot-seat or online, newest
    /// first: the demo library.
    pub async fn demos(&self, token: &str) -> Result<Vec<MatchInfo>, String> {
        self.json(self.http.get(self.url("/api/demos")).bearer_auth(token))
            .await
    }

    /// The profile behind a saved session token (used to restore a login).
    pub async fn me(&self, token: &str) -> Result<UserProfile, String> {
        self.json(self.http.get(self.url("/api/me")).bearer_auth(token))
            .await
    }

    pub async fn login(&self, credentials: &Credentials) -> Result<AuthResponse, String> {
        self.json(self.http.post(self.url("/api/login")).json(credentials))
            .await
    }

    pub async fn logout(&self, token: &str) -> Result<(), String> {
        self.send(self.http.post(self.url("/api/logout")).bearer_auth(token))
            .await
            .map(drop)
    }

    pub async fn decks(&self, token: &str) -> Result<Vec<SavedDeck>, String> {
        self.json(self.http.get(self.url("/api/decks")).bearer_auth(token))
            .await
    }

    pub async fn save_deck(&self, token: &str, deck: &DeckList) -> Result<SavedDeck, String> {
        self.json(self.http.post(self.url("/api/decks")).bearer_auth(token).json(deck))
            .await
    }

    pub async fn update_deck(
        &self,
        token: &str,
        id: DeckId,
        deck: &DeckList,
    ) -> Result<SavedDeck, String> {
        let url = self.url(&format!("/api/decks/{id}"));
        self.json(self.http.put(url).bearer_auth(token).json(deck))
            .await
    }

    pub async fn delete_deck(&self, token: &str, id: DeckId) -> Result<(), String> {
        let url = self.url(&format!("/api/decks/{id}"));
        self.send(self.http.delete(url).bearer_auth(token))
            .await
            .map(drop)
    }

    // -- Online matches --------------------------------------------------

    pub async fn open_matches(&self, token: &str) -> Result<Vec<OpenMatch>, String> {
        self.json(self.http.get(self.url("/api/games/open")).bearer_auth(token))
            .await
    }

    pub async fn my_matches(&self, token: &str) -> Result<Vec<MatchInfo>, String> {
        self.json(self.http.get(self.url("/api/games/mine")).bearer_auth(token))
            .await
    }

    pub async fn create_match(&self, token: &str, deck: &DeckList) -> Result<MatchInfo, String> {
        let body = DeckChoiceBody { deck: deck.clone() };
        self.json(self.http.post(self.url("/api/games")).bearer_auth(token).json(&body))
            .await
    }

    pub async fn join_match(
        &self,
        token: &str,
        id: MatchId,
        deck: &DeckList,
    ) -> Result<MatchInfo, String> {
        let body = DeckChoiceBody { deck: deck.clone() };
        let url = self.url(&format!("/api/games/{id}/join"));
        self.json(self.http.post(url).bearer_auth(token).json(&body))
            .await
    }

    pub async fn match_update(
        &self,
        token: &str,
        id: MatchId,
        since: usize,
    ) -> Result<MatchUpdate<Move>, String> {
        let url = self.url(&format!("/api/games/{id}?since={since}"));
        self.json(self.http.get(url).bearer_auth(token)).await
    }

    pub async fn post_move(
        &self,
        token: &str,
        id: MatchId,
        index: usize,
        mv: Move,
    ) -> Result<MoveAccepted, String> {
        let url = self.url(&format!("/api/games/{id}/moves"));
        let body = MovePost { index, mv };
        self.json(self.http.post(url).bearer_auth(token).json(&body))
            .await
    }

    pub async fn forfeit_match(&self, token: &str, id: MatchId) -> Result<MatchInfo, String> {
        let url = self.url(&format!("/api/games/{id}/forfeit"));
        self.json(self.http.post(url).bearer_auth(token)).await
    }

    pub async fn cancel_match(&self, token: &str, id: MatchId) -> Result<(), String> {
        let url = self.url(&format!("/api/games/{id}"));
        self.send(self.http.delete(url).bearer_auth(token))
            .await
            .map(drop)
    }

    async fn json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, String> {
        self.send(request)
            .await?
            .json()
            .await
            .map_err(|error| format!("The server sent an unexpected reply ({error})."))
    }

    /// Sends the request and turns failures into a sentence for players.
    async fn send(&self, request: RequestBuilder) -> Result<Response, String> {
        let response = request.send().await.map_err(|error| {
            // Browsers report an unreachable server as a failed fetch.
            #[cfg(feature = "web")]
            let unreachable = error.is_request() || error.is_timeout();
            #[cfg(feature = "desktop")]
            let unreachable = error.is_connect() || error.is_timeout();
            if unreachable {
                format!("Can't reach the server at {}. Is it running?", self.base)
            } else {
                format!("Request failed: {error}")
            }
        })?;
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let message = response
            .json::<ErrorBody>()
            .await
            .map(|body| body.error)
            .unwrap_or_else(|_| match status {
                StatusCode::NOT_FOUND => "The server doesn't know that request.".into(),
                other => format!("The server answered {other}."),
            });
        Err(message)
    }
}
