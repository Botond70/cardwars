//! HTTP client for the Gemknight account server (`server/`).
//!
//! The server address comes from `GEMKNIGHT_SERVER`, by default
//! `http://127.0.0.1:3000`.

use gemknight_api::{
    AuthResponse, Credentials, ErrorBody, MatchRecorded, MatchReport, SavedDeck,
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
        let base = std::env::var("GEMKNIGHT_SERVER").unwrap_or_else(|_| DEFAULT_SERVER.into());
        Self {
            http: reqwest::Client::new(),
            base: base.trim_end_matches('/').to_string(),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    pub async fn register(&self, credentials: &Credentials) -> Result<AuthResponse, String> {
        self.json(self.http.post(self.url("/api/register")).json(credentials))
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

    pub async fn report_match(&self, report: &MatchReport) -> Result<MatchRecorded, String> {
        self.json(self.http.post(self.url("/api/matches")).json(report))
            .await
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
            if error.is_connect() || error.is_timeout() {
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
