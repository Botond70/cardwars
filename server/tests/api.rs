//! Drives the real router in memory: registration, login, sessions, decks
//! and match results.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use gemknight::game::{Move, data_fingerprint};
use gemknight_api::{
    AuthResponse, DeckList, DeckValidity, ErrorBody, LimitKind, LimitViolation, MatchInfo,
    MatchRecorded, MatchReport, MatchStatus, MatchUpdate, SavedDeck, SeatMove, UserProfile,
};
use gemknight_server::{AppState, Rules, open_memory_db, router};
use http_body_util::BodyExt;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tower::ServiceExt;

const CARDS: &str = include_str!("../../data/cards.yaml");
const ABILITIES: &str = include_str!("../../data/abilities.yaml");
const DECKS: &str = include_str!("../../data/decks.yaml");

fn app() -> Router {
    let rules = Rules::from_yaml(CARDS, ABILITIES, DECKS).unwrap();
    router(AppState::new(open_memory_db().unwrap(), rules))
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<impl Serialize>,
) -> (StatusCode, Vec<u8>) {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let body = match body {
        Some(body) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&body).unwrap())
        }
        None => Body::empty(),
    };
    let response = app.clone().oneshot(request.body(body).unwrap()).await.unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes().to_vec();
    (status, bytes)
}

fn parse<T: DeserializeOwned>(bytes: &[u8]) -> T {
    serde_json::from_slice(bytes).unwrap_or_else(|error| {
        panic!("{error}: {}", String::from_utf8_lossy(bytes))
    })
}

fn credentials(username: &str, password: &str) -> serde_json::Value {
    serde_json::json!({ "username": username, "password": password, "passkey": "Goober12" })
}

async fn register(app: &Router, username: &str) -> AuthResponse {
    let (status, body) = call(
        app,
        "POST",
        "/api/register",
        None,
        Some(credentials(username, "correct horse")),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    parse(&body)
}

const NO_BODY: Option<()> = None;

#[tokio::test]
async fn register_then_login_and_fetch_profile() {
    let app = app();
    let registered = register(&app, "Turul").await;
    assert_eq!(registered.user.username, "Turul");
    assert_eq!((registered.user.wins, registered.user.losses), (0, 0));

    let (status, body) = call(&app, "POST", "/api/login", None, Some(credentials("turul", "correct horse"))).await;
    assert_eq!(status, StatusCode::OK, "usernames are case-insensitive");
    let login: AuthResponse = parse(&body);
    assert_ne!(login.token, registered.token, "each login gets its own session");

    let (status, body) = call(&app, "GET", "/api/me", Some(&login.token), NO_BODY).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse::<UserProfile>(&body).id, registered.user.id);
}

#[tokio::test]
async fn registration_rules() {
    let app = app();
    register(&app, "Turul").await;
    let (status, body) = call(&app, "POST", "/api/register", None, Some(credentials("TURUL", "correct horse"))).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(parse::<ErrorBody>(&body).error, "That username is taken.");

    let (status, _) = call(&app, "POST", "/api/register", None, Some(credentials("ok_name", "short"))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&app, "POST", "/api/register", None, Some(credentials("bad name", "correct horse"))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn closed_registration_refuses_new_accounts() {
    let rules = Rules::from_yaml(CARDS, ABILITIES, DECKS).unwrap();
    let app = router(AppState::new(open_memory_db().unwrap(), rules).with_registration(false));
    let (status, body) = call(&app, "POST", "/api/register", None, Some(credentials("Turul", "correct horse"))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(parse::<ErrorBody>(&body).error.contains("Registration is closed"));
}

#[tokio::test]
async fn registration_needs_the_right_passkey() {
    let app = app();
    let (status, body) = call(
        &app,
        "POST",
        "/api/register",
        None,
        Some(serde_json::json!({ "username": "Turul", "password": "correct horse", "passkey": "wrong" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(parse::<ErrorBody>(&body).error.contains("passkey"));

    let (status, _) = call(
        &app,
        "POST",
        "/api/register",
        None,
        Some(serde_json::json!({ "username": "Turul", "password": "correct horse" })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a missing passkey defaults to empty, not accepted");
}

#[tokio::test]
async fn wrong_password_and_unknown_user_look_the_same() {
    let app = app();
    register(&app, "Turul").await;
    let (wrong_status, wrong_body) = call(&app, "POST", "/api/login", None, Some(credentials("Turul", "wrong password"))).await;
    let (unknown_status, unknown_body) = call(&app, "POST", "/api/login", None, Some(credentials("Nobody", "wrong password"))).await;
    assert_eq!(wrong_status, StatusCode::UNAUTHORIZED);
    assert_eq!(unknown_status, StatusCode::UNAUTHORIZED);
    assert_eq!(wrong_body, unknown_body);
}

#[tokio::test]
async fn logout_ends_the_session() {
    let app = app();
    let user = register(&app, "Turul").await;
    let (status, _) = call(&app, "POST", "/api/logout", Some(&user.token), NO_BODY).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, "GET", "/api/me", Some(&user.token), NO_BODY).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&app, "GET", "/api/me", Some("made-up"), NO_BODY).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&app, "GET", "/api/me", None, NO_BODY).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

fn knight_deck() -> DeckList {
    DeckList {
        name: "My knights".into(),
        commander: 1,
        hero_ids: vec![1, 2, 3, 4, 5],
        special_hero_ids: vec![50],
        card_ids: vec![2001; 40],
    }
}

#[tokio::test]
async fn custom_decks_are_private_and_checked() {
    let app = app();
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;

    let (status, body) = call(&app, "POST", "/api/decks", Some(&alice.token), Some(knight_deck())).await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    let saved: SavedDeck = parse(&body);
    assert_eq!(saved.deck, knight_deck());

    let (_, body) = call(&app, "GET", "/api/decks", Some(&alice.token), NO_BODY).await;
    assert_eq!(parse::<Vec<SavedDeck>>(&body), vec![saved.clone()]);
    let (_, body) = call(&app, "GET", "/api/decks", Some(&bob.token), NO_BODY).await;
    assert!(parse::<Vec<SavedDeck>>(&body).is_empty());

    let mut unknown = knight_deck();
    unknown.card_ids[0] = 9999;
    let (status, body) = call(&app, "POST", "/api/decks", Some(&alice.token), Some(unknown)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(parse::<ErrorBody>(&body).error, "Unknown card 9999.");

    let path = format!("/api/decks/{}", saved.id);
    let mut renamed = knight_deck();
    renamed.name = "My knights, reworked".into();
    let (status, _) = call(&app, "PUT", &path, Some(&bob.token), Some(renamed.clone())).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "bob can't update alice's deck");
    let (status, body) = call(&app, "PUT", &path, Some(&alice.token), Some(renamed.clone())).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse::<SavedDeck>(&body).deck, renamed);
    let (_, body) = call(&app, "GET", "/api/decks", Some(&alice.token), NO_BODY).await;
    // 40 copies of card 2001 is over the standard 3-copy limit.
    let validity = DeckValidity {
        valid: false,
        violations: vec![LimitViolation {
            kind: LimitKind::Card,
            id: 2001,
            count: 40,
            allowed: 3,
        }],
        data_version: data_fingerprint(&[CARDS, ABILITIES]),
    };
    assert_eq!(
        parse::<Vec<SavedDeck>>(&body),
        vec![SavedDeck { id: saved.id, deck: renamed, validity }]
    );

    let (status, _) = call(&app, "DELETE", &path, Some(&bob.token), NO_BODY).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "bob can't delete alice's deck");
    let (status, _) = call(&app, "DELETE", &path, Some(&alice.token), NO_BODY).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

fn fake_deck(name: &str) -> DeckList {
    DeckList {
        name: name.into(),
        commander: 1,
        hero_ids: vec![1, 2, 3, 4, 5],
        special_hero_ids: vec![],
        card_ids: vec![],
    }
}

#[tokio::test]
async fn match_results_need_both_players_and_update_records() {
    let app = app();
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let report = |tokens: [String; 2], winner| MatchReport::<Move> {
        tokens,
        winner,
        decks: ["Lovagrend".into(), "Lidércek".into()],
        turns: 12,
        seed: 42,
        full_decks: [fake_deck("Lovagrend"), fake_deck("Lidércek")],
        moves: vec![],
        data_version: 999,
        card_set: "v10".into(),
        game_version: "0.2.0".into(),
        rules_version: 1,
    };

    let (status, _) = call(&app, "POST", "/api/matches", None, Some(report([alice.token.clone(), "forged".into()], 0))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(&app, "POST", "/api/matches", None, Some(report([alice.token.clone(), alice.token.clone()], 0))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = call(&app, "POST", "/api/matches", None, Some(report([alice.token.clone(), bob.token.clone()], 1))).await;
    assert_eq!(status, StatusCode::CREATED);
    let recorded: MatchRecorded = parse(&body);
    assert_eq!((recorded.players[0].wins, recorded.players[0].losses), (0, 1));
    assert_eq!((recorded.players[1].wins, recorded.players[1].losses), (1, 0));

    let (_, body) = call(&app, "GET", "/api/me", Some(&bob.token), NO_BODY).await;
    assert_eq!(parse::<UserProfile>(&body).wins, 1);
}

#[tokio::test]
async fn hot_seat_matches_become_watchable_demos() {
    let app = app();
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let moves = vec![
        SeatMove { seat: 0, mv: Move::Advance },
        SeatMove { seat: 0, mv: Move::Advance },
        SeatMove { seat: 1, mv: Move::Advance },
    ];
    let report = MatchReport::<Move> {
        tokens: [alice.token.clone(), bob.token.clone()],
        winner: 0,
        decks: ["Lovagrend".into(), "Lidércek".into()],
        turns: 3,
        seed: 1234,
        full_decks: [fake_deck("Lovagrend"), fake_deck("Lidércek")],
        moves: moves.clone(),
        data_version: 777,
        // An older client that doesn't know about card sets.
        card_set: String::new(),
        game_version: String::new(),
        rules_version: 1,
    };
    let (status, body) = call(&app, "POST", "/api/matches", None, Some(report)).await;
    assert_eq!(status, StatusCode::CREATED);
    let recorded: MatchRecorded = parse(&body);

    let (status, body) = call(&app, "GET", "/api/demos", Some(&alice.token), NO_BODY).await;
    assert_eq!(status, StatusCode::OK);
    let demos: Vec<MatchInfo> = parse(&body);
    assert_eq!(demos.len(), 1);
    assert_eq!(demos[0].id, recorded.demo_id);
    assert_eq!(demos[0].status, MatchStatus::Finished);
    assert_eq!(demos[0].winner, Some(0));
    assert_eq!(demos[0].seed, 1234);
    assert_eq!(demos[0].forfeit, false, "hot-seat matches never forfeit");
    assert_eq!(
        demos[0].data_version, 777,
        "a demo keeps the data version it was recorded with, not the server's current one"
    );
    assert_eq!(
        demos[0].card_set, "legacy",
        "a report without a card set was played with the legacy cards"
    );

    let path = format!("/api/games/{}?since=0", recorded.demo_id);
    let (status, body) = call(&app, "GET", &path, Some(&bob.token), NO_BODY).await;
    assert_eq!(status, StatusCode::OK, "bob is seat 1 of his own reported match");
    let update: MatchUpdate<Move> = parse(&body);
    assert_eq!(update.total, moves.len());
    assert_eq!(update.moves, moves);
}

#[tokio::test]
async fn reported_matches_keep_their_card_set_and_game_version() {
    let app = app();
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let report = MatchReport::<Move> {
        tokens: [alice.token.clone(), bob.token.clone()],
        winner: 1,
        decks: ["Lovagrend".into(), "Lidércek".into()],
        turns: 1,
        seed: 7,
        full_decks: [fake_deck("Lovagrend"), fake_deck("Lidércek")],
        moves: vec![],
        data_version: 1,
        card_set: "v10".into(),
        game_version: "0.2.0".into(),
        rules_version: 1,
    };
    let (status, _) = call(&app, "POST", "/api/matches", None, Some(report)).await;
    assert_eq!(status, StatusCode::CREATED);
    let (_, body) = call(&app, "GET", "/api/demos", Some(&alice.token), NO_BODY).await;
    let demos: Vec<MatchInfo> = parse(&body);
    assert_eq!(demos[0].card_set, "v10");
    assert_eq!(demos[0].game_version, "0.2.0");
}
