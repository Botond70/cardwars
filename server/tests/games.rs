//! Online matches end to end: open a room, join it, play moves in turn,
//! and finish by forfeit.

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use gemknight::game::{Game, GameConfig, Move, decks_from_yaml};
use gemknight_api::{
    AuthResponse, DeckChoiceBody, DeckList, ErrorBody, MatchInfo, MatchStatus, MatchUpdate,
    MoveAccepted, MovePost, OpenMatch, UserProfile,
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
    router(AppState::new(
        open_memory_db().unwrap(),
        Rules::from_yaml(CARDS, ABILITIES, DECKS).unwrap(),
    ))
}

fn presets() -> Vec<DeckList> {
    decks_from_yaml(DECKS).unwrap()
}

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    body: Option<impl Serialize>,
) -> (StatusCode, Vec<u8>) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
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
    serde_json::from_slice(bytes)
        .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(bytes)))
}

const NO_BODY: Option<()> = None;

async fn register(app: &Router, username: &str) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::post("/api/register")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::to_vec(&serde_json::json!({
                        "username": username,
                        "password": "correct horse",
                        "passkey": "Goober12"
                    }))
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    parse::<AuthResponse>(&bytes).token
}

/// Alice opens a match with the knights; Bob joins with the wraiths.
async fn started(app: &Router) -> (String, String, MatchInfo) {
    let alice = register(app, "alice").await;
    let bob = register(app, "bob").await;
    let decks = presets();
    let (status, body) = call(
        app,
        "POST",
        "/api/games",
        &alice,
        Some(DeckChoiceBody {
            deck: decks[0].clone(),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));
    let created: MatchInfo = parse(&body);
    let path = format!("/api/games/{}/join", created.id);
    let (status, body) = call(
        app,
        "POST",
        &path,
        &bob,
        Some(DeckChoiceBody {
            deck: decks[1].clone(),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    (alice, bob, parse(&body))
}

/// The game exactly as a client would deal it from the match info.
fn client_game(info: &MatchInfo) -> Game {
    let decks = [info.decks[0].clone().unwrap(), info.decks[1].clone().unwrap()];
    let mut game = Game::from_decks(
        CARDS,
        decks,
        GameConfig {
            seed: Some(info.seed),
            ..GameConfig::default()
        },
    )
    .unwrap();
    game.set_hero_abilities(gemknight::hero_abilities::parse_catalog(ABILITIES).unwrap())
        .unwrap();
    game
}

#[tokio::test]
async fn open_rooms_are_listed_for_others_and_joining_starts_the_match() {
    let app = app();
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let decks = presets();
    let deck = DeckChoiceBody {
        deck: decks[0].clone(),
    };
    let (_, body) = call(&app, "POST", "/api/games", &alice, Some(deck.clone())).await;
    let created: MatchInfo = parse(&body);
    assert_eq!(created.status, MatchStatus::Waiting);
    assert_eq!(created.your_seat, 0);

    let (status, _) = call(&app, "POST", "/api/games", &alice, Some(deck)).await;
    assert_eq!(status, StatusCode::CONFLICT, "one open room per player");

    let (_, body) = call(&app, "GET", "/api/games/open", &alice, NO_BODY).await;
    assert!(parse::<Vec<OpenMatch>>(&body).is_empty(), "your own room isn't offered to you");
    let (_, body) = call(&app, "GET", "/api/games/open", &bob, NO_BODY).await;
    let open: Vec<OpenMatch> = parse(&body);
    assert_eq!(open.len(), 1);
    assert_eq!((open[0].host.as_str(), open[0].deck.as_str()), ("alice", "Lovagrend"));

    let path = format!("/api/games/{}/join", created.id);
    let (status, _) = call(&app, "POST", &path, &alice, Some(DeckChoiceBody { deck: decks[1].clone() })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "no joining your own room");
    let (_, body) = call(&app, "POST", &path, &bob, Some(DeckChoiceBody { deck: decks[1].clone() })).await;
    let joined: MatchInfo = parse(&body);
    assert_eq!(joined.status, MatchStatus::Active);
    assert_eq!(joined.your_seat, 1);
    assert_eq!(joined.seed, created.seed);
    assert_eq!(joined.players, [Some("alice".into()), Some("bob".into())]);

    let (_, body) = call(&app, "GET", "/api/games/open", &bob, NO_BODY).await;
    assert!(parse::<Vec<OpenMatch>>(&body).is_empty(), "a started match leaves the list");
    let carol = register(&app, "carol").await;
    let (status, _) = call(&app, "GET", &format!("/api/games/{}", created.id), &carol, NO_BODY).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "outsiders can't watch");
}

#[tokio::test]
async fn moves_are_checked_logged_and_replayable() {
    let app = app();
    let (alice, bob, info) = started(&app).await;
    let tokens = [alice, bob];
    let moves_path = format!("/api/games/{}/moves", info.id);
    let mut table = client_game(&info);

    // The player not on turn is refused.
    let idle = 1 - table.acting_player();
    let (status, body) = call(&app, "POST", &moves_path, &tokens[idle], Some(MovePost { index: 0, mv: Move::Advance })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(parse::<ErrorBody>(&body).error.contains("isn't allowed"));

    // Whoever acts advances a few phases; each move lands in the log.
    for index in 0..4 {
        let seat = table.acting_player();
        let (status, body) = call(&app, "POST", &moves_path, &tokens[seat], Some(MovePost { index, mv: Move::Advance })).await;
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        assert_eq!(parse::<MoveAccepted>(&body).total, index + 1);
        table.apply_move(seat, Move::Advance).unwrap();
    }

    // A move made on a stale table is refused.
    let seat = table.acting_player();
    let (status, _) = call(&app, "POST", &moves_path, &tokens[seat], Some(MovePost { index: 1, mv: Move::Advance })).await;
    assert_eq!(status, StatusCode::CONFLICT);

    // The other player catches up from the log and sees the same table.
    let (_, body) = call(&app, "GET", &format!("/api/games/{}?since=0", info.id), &tokens[1 - seat], NO_BODY).await;
    let update: MatchUpdate<Move> = parse(&body);
    assert_eq!(update.total, 4);
    let mut replay = client_game(&update.info);
    for entry in &update.moves {
        replay.apply_move(entry.seat, entry.mv).unwrap();
    }
    assert_eq!(replay.events(), table.events());

    let (_, body) = call(&app, "GET", &format!("/api/games/{}?since=3", info.id), &tokens[0], NO_BODY).await;
    assert_eq!(parse::<MatchUpdate<Move>>(&body).moves.len(), 1);
}

#[tokio::test]
async fn forfeit_ends_the_match_and_counts_as_a_loss() {
    let app = app();
    let (alice, bob, info) = started(&app).await;
    let path = format!("/api/games/{}/forfeit", info.id);
    let (status, body) = call(&app, "POST", &path, &bob, NO_BODY).await;
    assert_eq!(status, StatusCode::OK);
    let finished: MatchInfo = parse(&body);
    assert_eq!(finished.status, MatchStatus::Finished);
    assert_eq!(finished.winner, Some(0));
    assert!(finished.forfeit);

    let (_, body) = call(&app, "GET", "/api/me", &alice, NO_BODY).await;
    assert_eq!(parse::<UserProfile>(&body).wins, 1);
    let (_, body) = call(&app, "GET", "/api/me", &bob, NO_BODY).await;
    assert_eq!(parse::<UserProfile>(&body).losses, 1);

    let moves = format!("/api/games/{}/moves", info.id);
    let (status, _) = call(&app, "POST", &moves, &alice, Some(MovePost { index: 0, mv: Move::Advance })).await;
    assert_eq!(status, StatusCode::CONFLICT, "no moves after the end");
    let (_, body) = call(&app, "GET", "/api/games/mine", &alice, NO_BODY).await;
    assert!(parse::<Vec<MatchInfo>>(&body).is_empty(), "finished matches aren't resumable");
}

#[tokio::test]
async fn hosts_can_cancel_rooms_nobody_joined() {
    let app = app();
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let deck = DeckChoiceBody {
        deck: presets()[0].clone(),
    };
    let (_, body) = call(&app, "POST", "/api/games", &alice, Some(deck)).await;
    let created: MatchInfo = parse(&body);
    let path = format!("/api/games/{}", created.id);
    let (_, body) = call(&app, "GET", "/api/games/mine", &alice, NO_BODY).await;
    assert_eq!(parse::<Vec<MatchInfo>>(&body).len(), 1, "waiting rooms are resumable");
    let (status, _) = call(&app, "DELETE", &path, &bob, NO_BODY).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = call(&app, "DELETE", &path, &alice, NO_BODY).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = call(&app, "GET", "/api/games/open", &bob, NO_BODY).await;
    assert!(parse::<Vec<OpenMatch>>(&body).is_empty());
}

#[tokio::test]
async fn over_limit_decks_are_refused_unless_they_are_a_preset() {
    let app = app();
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;

    // The Lidércek preset itself is within the standard 3-copy limit, so it
    // hosts fine on its own legitimate merits.
    let preset = presets()[1].clone();
    let (status, body) = call(
        &app,
        "POST",
        "/api/games",
        &alice,
        Some(DeckChoiceBody { deck: preset.clone() }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{}", String::from_utf8_lossy(&body));

    // A deck that isn't a preset and pushes a card over the limit (here:
    // one more copy of 2101, one fewer of 4003 to keep the shape valid) is
    // refused even though its total card count still checks out.
    let mut over_limit = preset;
    over_limit.name = "My own wraiths".into();
    let first_4003 = over_limit.card_ids.iter().position(|&id| id == 4003).unwrap();
    over_limit.card_ids[first_4003] = 2101;
    let (status, body) = call(
        &app,
        "POST",
        "/api/games",
        &bob,
        Some(DeckChoiceBody { deck: over_limit }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{}", String::from_utf8_lossy(&body));
    assert!(parse::<ErrorBody>(&body).error.contains("2101"));
}
