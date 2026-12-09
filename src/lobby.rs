//! The lobby. Hot-seat: each of the two players at this computer logs in
//! (or registers, or plays as a guest) and picks a deck. Online: one player
//! logs in, then opens a match and waits, joins someone else's, or resumes
//! one of their own.

use dioxus::prelude::*;
use gemknight::ruleset::Ruleset;
use gemknight::game::{DeckList, HeroDefinition, HeroId};
use rand::Rng;
use gemknight_api::{
    AuthResponse, Credentials, DeckId, MatchId, MatchInfo, MatchStatus, OpenMatch, SavedDeck,
    UserProfile, validate_password, validate_username,
};

use crate::online::Client;

/// Who sits in a seat.
#[derive(Clone, Debug, PartialEq)]
pub enum Account {
    Guest,
    /// The computer opponent ([`gemknight::bot`]).
    Bot,
    User {
        token: String,
        profile: UserProfile,
        /// The user's own decks from the server.
        decks: Vec<SavedDeck>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DeckChoice {
    Preset(usize),
    Custom(DeckId),
}

impl DeckChoice {
    fn key(self) -> String {
        match self {
            Self::Preset(index) => format!("p{index}"),
            Self::Custom(id) => format!("c{id}"),
        }
    }

    fn parse(key: &str) -> Option<Self> {
        let (kind, value) = key.split_at_checked(1)?;
        match kind {
            "p" => value.parse().ok().map(Self::Preset),
            "c" => value.parse().ok().map(Self::Custom),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Seat {
    pub account: Option<Account>,
    pub deck: Option<DeckChoice>,
}

impl Seat {
    fn name(&self, seat: usize) -> Option<String> {
        match self.account.as_ref()? {
            Account::Guest => Some(format!("Guest {}", seat + 1)),
            Account::Bot => Some("Bot".to_string()),
            Account::User { profile, .. } => Some(profile.username.clone()),
        }
    }

    fn user_id(&self) -> Option<i64> {
        match &self.account {
            Some(Account::User { profile, .. }) => Some(profile.id),
            _ => None,
        }
    }

    pub fn token(&self) -> Option<String> {
        match &self.account {
            Some(Account::User { token, .. }) => Some(token.clone()),
            _ => None,
        }
    }

    /// Decks this seat can choose: the presets, then the user's own. The bot
    /// has no decks of its own; it plays the presets or the `lent` decks of
    /// the player it faces.
    fn deck_options(&self, presets: &[DeckList], lent: &[SavedDeck]) -> Vec<(DeckChoice, String)> {
        let mut options: Vec<_> = presets
            .iter()
            .enumerate()
            .map(|(index, deck)| (DeckChoice::Preset(index), deck.name.clone()))
            .collect();
        let own = match &self.account {
            Some(Account::User { decks, .. }) => decks.as_slice(),
            Some(Account::Bot) => lent,
            _ => &[],
        };
        {
            options.extend(own.iter().map(|saved| {
                let invalid = if saved.validity.valid { "" } else { " ⚠ invalid" };
                (
                    DeckChoice::Custom(saved.id),
                    format!("★ {}{invalid}", saved.deck.name),
                )
            }));
        }
        options
    }

    fn deck_list(&self, presets: &[DeckList], lent: &[SavedDeck]) -> Option<DeckList> {
        match self.deck? {
            DeckChoice::Preset(index) => presets.get(index).cloned(),
            DeckChoice::Custom(id) => {
                let decks = match &self.account {
                    Some(Account::User { decks, .. }) => decks.as_slice(),
                    Some(Account::Bot) => lent,
                    _ => return None,
                };
                decks
                    .iter()
                    .find(|saved| saved.id == id)
                    .map(|saved| saved.deck.clone())
            }
        }
    }

    /// Updates the win/loss record after a reported match.
    pub fn refresh_profile(&mut self, updated: &UserProfile) {
        if let Some(Account::User { profile, .. }) = &mut self.account
            && profile.id == updated.id
        {
            *profile = updated.clone();
        }
    }
}

/// Everything a game needs from the lobby.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchSetup {
    pub names: [String; 2],
    pub decks: [DeckList; 2],
    /// Session tokens of logged-in seats; both are needed to record the result.
    pub tokens: [Option<String>; 2],
    /// Pinned so the game can be dealt identically again: by both tables of
    /// an online match, or by a demo viewer replaying a hot-seat one.
    pub seed: Option<u64>,
    /// Set when this computer plays one seat of an online match.
    pub online: Option<OnlineMatch>,
    /// The ruleset version to play under.
    pub rules_version: u32,
    /// The seat the computer plays, in a game against the bot.
    pub bot: Option<usize>,
}

/// This computer's place in an online match.
#[derive(Clone, Debug, PartialEq)]
pub struct OnlineMatch {
    pub id: MatchId,
    /// The seat this computer plays.
    pub seat: usize,
    pub token: String,
}

/// Where the demo library should take the viewer: straight to one match, or
/// to the list of a logged-in seat's finished matches to pick from.
#[derive(Clone, Debug, PartialEq)]
pub enum DemoNav {
    List(String),
    Viewer(String, MatchId),
}

impl MatchSetup {
    /// The game for a started online match, as the server describes it.
    fn from_online(info: &MatchInfo, token: &str) -> Result<Self, String> {
        let name = |seat: usize| info.players[seat].clone().unwrap_or_else(|| "?".into());
        let deck = |seat: usize| {
            info.decks[seat]
                .clone()
                .ok_or_else(|| "That match is still waiting for a second player.".to_string())
        };
        let mut tokens = [None, None];
        tokens[info.your_seat] = Some(token.to_string());
        Ok(Self {
            names: [name(0), name(1)],
            decks: [deck(0)?, deck(1)?],
            tokens,
            seed: Some(info.seed),
            rules_version: info.rules_version,
            bot: None,
            online: Some(OnlineMatch {
                id: info.id,
                seat: info.your_seat,
                token: token.to_string(),
            }),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum LobbyMode {
    #[default]
    HotSeat,
    Online,
}

/// Names a hero for a commander-picker dropdown, falling back to its id if
/// it isn't in the catalog list (shouldn't happen for a hero that is already
/// in the deck).
fn hero_name(heroes: &[HeroDefinition], id: HeroId) -> String {
    heroes
        .iter()
        .find(|hero| hero.id == id)
        .map(|hero| hero.name.clone())
        .unwrap_or_else(|| format!("#{id}"))
}

/// The deck's heroes the newest rules allow as commander.
fn commander_candidates(deck: &DeckList, heroes: &[HeroDefinition]) -> Vec<HeroId> {
    let rules = Ruleset::newest(&crate::rulesets());
    deck.hero_ids
        .iter()
        .copied()
        .filter(|&id| {
            heroes
                .iter()
                .any(|hero| hero.id == id && rules.can_command(&hero.rank))
        })
        .collect()
}

/// The player's pick if it may command, else the deck's default, else the
/// first hero that may.
fn commander_of(deck: &DeckList, pick: Option<HeroId>, heroes: &[HeroDefinition]) -> HeroId {
    let candidates = commander_candidates(deck, heroes);
    pick.into_iter()
        .chain([deck.commander])
        .find(|id| candidates.contains(id))
        .or_else(|| candidates.first().copied())
        .unwrap_or(deck.commander)
}

/// Settles the deck's commander for this match. Shared by the hot-seat and online
/// lobbies, so a commander is always chosen the same way: at match start,
/// never a requirement of the deckbuilder.
fn with_commander(mut deck: DeckList, pick: Option<HeroId>, heroes: &[HeroDefinition]) -> DeckList {
    deck.commander = commander_of(&deck, pick, heroes);
    deck
}

/// Builds the match from both seats, or says what is missing.
/// The saved decks the bot in seat `index` may borrow: those of the player
/// in the other seat.
fn lent_decks(seats: &[Seat; 2], index: usize) -> Vec<SavedDeck> {
    match (&seats[index].account, &seats[1 - index].account) {
        (Some(Account::Bot), Some(Account::User { decks, .. })) => decks.clone(),
        _ => Vec::new(),
    }
}

fn match_setup(seats: &[Seat; 2], presets: &[DeckList]) -> Result<MatchSetup, String> {
    let mut names = Vec::new();
    let mut decks = Vec::new();
    for (index, seat) in seats.iter().enumerate() {
        let name = seat
            .name(index)
            .ok_or_else(|| format!("Seat {} is empty.", index + 1))?;
        let deck = seat
            .deck_list(presets, &lent_decks(seats, index))
            .ok_or_else(|| format!("{name} hasn't picked a deck."))?;
        names.push(name);
        decks.push(deck);
    }
    if seats[0].user_id().is_some() && seats[0].user_id() == seats[1].user_id() {
        return Err("The same account can't take both seats.".into());
    }
    Ok(MatchSetup {
        names: names.try_into().expect("two seats"),
        decks: decks.try_into().expect("two seats"),
        tokens: [seats[0].token(), seats[1].token()],
        // Pinned (not just left to the engine's own entropy) so the game
        // can be replayed later as a demo from its move log.
        seed: Some(rand::rng().random()),
        online: None,
        rules_version: Ruleset::newest(&crate::rulesets()).version,
        bot: seats
            .iter()
            .position(|seat| seat.account == Some(Account::Bot)),
    })
}

#[component]
pub fn Lobby(
    seats: Signal<[Seat; 2]>,
    /// The account playing online (seat 0 is used; seat 1 stays empty).
    online_seats: Signal<[Seat; 2]>,
    mode: Signal<LobbyMode>,
    /// Fingerprint of this computer's rules data, to compare with the server.
    data_version: u64,
    presets: Vec<DeckList>,
    /// For naming commander candidates in the hot-seat picker below.
    heroes: Vec<HeroDefinition>,
    /// Checks the setup can become a game; returns why not.
    check: Callback<MatchSetup, Option<String>>,
    on_start: EventHandler<MatchSetup>,
    notice: Option<String>,
) -> Element {
    let client = use_context::<Client>();
    let mut error = use_signal(|| None::<String>);
    let current = seats();
    let ready = match_setup(&current, &presets);
    let both_seated = current.iter().all(|seat| seat.account.is_some());
    let recorded = current.iter().all(|seat| seat.token().is_some());
    let against_bot = current.iter().any(|seat| seat.account == Some(Account::Bot));
    let online = mode() == LobbyMode::Online;
    let mut mode = mode;
    // Hot-seat only: each seat's deck names a default commander, but the
    // match itself is where the player actually settles on one.
    let mut commander_picks = use_signal(|| [None::<HeroId>; 2]);
    let with_commander_picks = {
        let commander_picks = commander_picks();
        let heroes = heroes.clone();
        move |mut setup: MatchSetup| {
            for (index, deck) in setup.decks.iter_mut().enumerate() {
                *deck = with_commander(deck.clone(), commander_picks[index], &heroes);
            }
            setup
        }
    };

    rsx! {
        section { class: "lobby",
            div { class: "lobby-intro",
                h1 { "GEMAEVRA - CARD WARS" }
                p {
                    if online {
                        "Play someone on another computer: open a match, or join one."
                    } else {
                        "Two players, one table. Log in or register in each seat, pick a deck, and start."
                    }
                }
                p { class: "lobby-server", "Account server: {client.base()}" }
            }
            div { class: "lobby-modes",
                button {
                    class: if online { "seat-tab" } else { "seat-tab active" },
                    onclick: move |_| mode.set(LobbyMode::HotSeat),
                    "HOT-SEAT · ONE COMPUTER"
                }
                button {
                    class: if online { "seat-tab active" } else { "seat-tab" },
                    onclick: move |_| mode.set(LobbyMode::Online),
                    "ONLINE"
                }
            }
            if let Some(notice) = notice {
                p { class: "lobby-notice", "{notice}" }
            }
            if online {
                OnlineLobby {
                    seats: online_seats,
                    presets: presets.clone(),
                    heroes: heroes.clone(),
                    data_version,
                    check,
                    on_start,
                }
            } else {
            div { class: "lobby-seats",
                for index in 0..2usize {
                    SeatPanel {
                        key: "{index}",
                        index,
                        seats,
                        presets: presets.clone(),
                        label: format!("SEAT {}", index + 1),
                        allow_guest: true,
                        allow_bot: index == 1,
                    }
                }
            }
            if ready.is_ok() {
                div { class: "lobby-commanders",
                    for index in 0..2usize {
                        {
                            let deck = current[index]
                                .deck_list(&presets, &lent_decks(&current, index))
                                .filter(|deck| !deck.hero_ids.is_empty());
                            match deck {
                                Some(deck) => {
                                    let picked = commander_of(&deck, commander_picks()[index], &heroes);
                                    let candidates = commander_candidates(&deck, &heroes);
                                    rsx! {
                                        label { class: "seat-field lobby-commander-field", key: "{index}",
                                            span { "SEAT {index + 1} COMMANDER" }
                                            select {
                                                onchange: move |event| {
                                                    if let Ok(id) = event.value().parse::<HeroId>() {
                                                        commander_picks.write()[index] = Some(id);
                                                    }
                                                },
                                                for hero_id in candidates {
                                                    option {
                                                        key: "{hero_id}",
                                                        value: "{hero_id}",
                                                        selected: hero_id == picked,
                                                        "{hero_name(&heroes, hero_id)}"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                None => rsx! {},
                            }
                        }
                    }
                }
            }
            div { class: "lobby-start",
                if against_bot {
                    p { class: "lobby-note", "Games against the bot aren't recorded." }
                } else if both_seated && !recorded {
                    p { class: "lobby-note", "Guest games aren't recorded. Log in with both seats to save the result." }
                }
                button {
                    class: "lobby-start-button",
                    disabled: ready.is_err(),
                    title: ready.as_ref().err().cloned().unwrap_or_default(),
                    onclick: move |_| {
                        let Ok(setup) = match_setup(&seats.peek(), &presets).map(&with_commander_picks) else {
                            return;
                        };
                        match check(setup.clone()) {
                            Some(problem) => error.set(Some(problem)),
                            None => {
                                error.set(None);
                                on_start.call(setup);
                            }
                        }
                    },
                    "START GAME ›"
                }
                if let Err(missing) = &ready {
                    p { class: "lobby-note", "{missing}" }
                }
                if let Some(text) = error() {
                    p { class: "lobby-error", "{text}" }
                }
            }
            }
        }
    }
}

/// "Keep me logged in": the session token is kept in the browser's local
/// storage, one slot per seat panel. The server expires tokens by itself.
#[cfg(feature = "web")]
fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

fn saved_token(key: &str) -> Option<String> {
    #[cfg(feature = "web")]
    {
        return storage()?.get_item(key).ok()?.filter(|token| !token.is_empty());
    }
    #[cfg(not(feature = "web"))]
    {
        let _ = key;
        None
    }
}

fn save_token(key: &str, token: &str) {
    #[cfg(feature = "web")]
    if let Some(storage) = storage() {
        let _ = storage.set_item(key, token);
    }
    #[cfg(not(feature = "web"))]
    let _ = (key, token);
}

fn forget_token(key: &str) {
    #[cfg(feature = "web")]
    if let Some(storage) = storage() {
        let _ = storage.remove_item(key);
    }
    #[cfg(not(feature = "web"))]
    let _ = key;
}

#[derive(Clone, Copy, PartialEq)]
enum FormMode {
    Login,
    Register,
}

#[component]
fn SeatPanel(
    index: usize,
    seats: Signal<[Seat; 2]>,
    presets: Vec<DeckList>,
    label: String,
    allow_guest: bool,
    #[props(default)] allow_bot: bool,
) -> Element {
    let client = use_context::<Client>();
    let mut demo_nav = use_context::<Signal<Option<DemoNav>>>();
    let mut deck_nav = use_context::<Signal<Option<String>>>();
    let mut username = use_signal(String::new);
    let mut password = use_signal(String::new);
    let mut passkey = use_signal(String::new);
    let mut mode = use_signal(|| FormMode::Login);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let seat = seats.read()[index].clone();
    let storage_key = format!("gemknight-token-{}", label.to_lowercase().replace(' ', "-"));
    let mut keep = use_signal(|| false);

    // Restore a remembered login once, when the panel first appears.
    {
        let client = client.clone();
        let storage_key = storage_key.clone();
        use_hook(move || {
            let Some(token) = saved_token(&storage_key) else {
                return;
            };
            if seats.peek()[index].account.is_some() {
                return;
            }
            spawn(async move {
                match client.me(&token).await {
                    Ok(user) => {
                        if seats.peek()[index].account.is_some()
                            || seats.peek()[1 - index].user_id() == Some(user.id)
                        {
                            return;
                        }
                        let decks = client.decks(&token).await.unwrap_or_default();
                        keep.set(true);
                        let mut all = seats.write();
                        all[index].account = Some(Account::User {
                            token,
                            profile: user,
                            decks,
                        });
                        all[index].deck.get_or_insert(DeckChoice::Preset(index));
                    }
                    // Keep the token when the server merely can't be reached.
                    Err(problem) if problem.starts_with("Can't reach") => {}
                    Err(_) => forget_token(&storage_key),
                }
            });
        });
    }

    let submit = {
        let storage_key = storage_key.clone();
        let client = client.clone();
        move || {
            if *busy.peek() {
                return;
            }
            let credentials = Credentials {
                username: username.peek().trim().to_string(),
                password: password.peek().clone(),
                passkey: passkey.peek().clone(),
            };
            let registering = *mode.peek() == FormMode::Register;
            if registering {
                let check = validate_username(&credentials.username)
                    .and_then(|()| validate_password(&credentials.password));
                if let Err(problem) = check {
                    error.set(Some(problem));
                    return;
                }
            }
            let client = client.clone();
            let storage_key = storage_key.clone();
            busy.set(true);
            error.set(None);
            spawn(async move {
                let result = if registering {
                    client.register(&credentials).await
                } else {
                    client.login(&credentials).await
                };
                let outcome = match result {
                    Ok(AuthResponse { token, user }) => {
                        let taken = seats.peek()[1 - index].user_id() == Some(user.id);
                        if taken {
                            let _ = client.logout(&token).await;
                            Err(format!("{} is already in the other seat.", user.username))
                        } else {
                            if *keep.peek() {
                                save_token(&storage_key, &token);
                            } else {
                                forget_token(&storage_key);
                            }
                            // A deck list failure isn't fatal: presets still work.
                            let decks = client.decks(&token).await.unwrap_or_default();
                            Ok(Account::User {
                                token,
                                profile: user,
                                decks,
                            })
                        }
                    }
                    Err(problem) => Err(problem),
                };
                busy.set(false);
                match outcome {
                    Ok(account) => {
                        password.set(String::new());
                        passkey.set(String::new());
                        let mut all = seats.write();
                        all[index].account = Some(account);
                        all[index].deck.get_or_insert(DeckChoice::Preset(index));
                    }
                    Err(problem) => error.set(Some(problem)),
                }
            });
        }
    };

    let leave = {
        let client = client.clone();
        let storage_key = storage_key.clone();
        move |_| {
            forget_token(&storage_key);
            let token = seats.peek()[index].token();
            seats.write()[index] = Seat::default();
            // The bot can't keep playing a deck it borrowed from this seat.
            let mut all = seats.write();
            let other = &mut all[1 - index];
            if other.account == Some(Account::Bot) && matches!(other.deck, Some(DeckChoice::Custom(_))) {
                other.deck = Some(DeckChoice::Preset(1 - index));
            }
            drop(all);
            if let Some(token) = token {
                let client = client.clone();
                spawn(async move {
                    // Logging out only invalidates the token; nothing to show.
                    let _ = client.logout(&token).await;
                });
            }
        }
    };

    rsx! {
        article { class: "seat-panel",
            p { class: "seat-label", "{label}" }
            match seat.account.clone() {
                Some(account) => {
                    let options = seat.deck_options(&presets, &lent_decks(&seats.read(), index));
                    let selected = seat.deck.map(DeckChoice::key).unwrap_or_default();
                    let name = seat.name(index).unwrap_or_default();
                    rsx! {
                        h2 { class: "seat-name", "{name}" }
                        match account {
                            Account::User { profile, decks, .. } => rsx! {
                                p { class: "seat-record", "{profile.wins} WINS · {profile.losses} LOSSES" }
                                if decks.is_empty() {
                                    p { class: "seat-hint", "No decks of your own yet — the presets are ready to play." }
                                }
                            },
                            Account::Guest => rsx! {
                                p { class: "seat-record", "GUEST · NOTHING IS SAVED" }
                            },
                            Account::Bot => rsx! {
                                p { class: "seat-record", "COMPUTER OPPONENT" }
                            },
                        }
                        label { class: "seat-field",
                            span { "DECK" }
                            select {
                                value: "{selected}",
                                onchange: move |event| {
                                    if let Some(choice) = DeckChoice::parse(&event.value()) {
                                        seats.write()[index].deck = Some(choice);
                                    }
                                },
                                for (choice, label) in options {
                                    option { value: "{choice.key()}", selected: choice.key() == selected, "{label}" }
                                }
                            }
                        }
                        if let Some(token) = seat.token() {
                            button {
                                class: "seat-button seat-secondary",
                                onclick: {
                                    let token = token.clone();
                                    move |_| demo_nav.set(Some(DemoNav::List(token.clone())))
                                },
                                "MY DEMOS"
                            }
                            button {
                                class: "seat-button seat-secondary",
                                onclick: move |_| deck_nav.set(Some(token.clone())),
                                "MY DECKS"
                            }
                        }
                        button { class: "seat-button seat-secondary", onclick: leave,
                            if seat.account == Some(Account::Bot) { "REMOVE BOT" } else { "LOG OUT" }
                        }
                    }
                }
                None => {
                    let registering = mode() == FormMode::Register;
                    let mut submit_key = submit.clone();
                    let mut submit_passkey = submit.clone();
                    let mut submit_click = submit.clone();
                    rsx! {
                        div { class: "seat-tabs",
                            button {
                                class: if registering { "seat-tab" } else { "seat-tab active" },
                                onclick: move |_| { mode.set(FormMode::Login); error.set(None); },
                                "LOG IN"
                            }
                            button {
                                class: if registering { "seat-tab active" } else { "seat-tab" },
                                onclick: move |_| { mode.set(FormMode::Register); error.set(None); },
                                "REGISTER"
                            }
                        }
                        label { class: "seat-field",
                            span { "USERNAME" }
                            input {
                                r#type: "text",
                                autocomplete: "username",
                                value: "{username}",
                                oninput: move |event| username.set(event.value()),
                            }
                        }
                        label { class: "seat-field",
                            span { if registering { "PASSWORD · AT LEAST 8 CHARACTERS" } else { "PASSWORD" } }
                            input {
                                r#type: "password",
                                autocomplete: if registering { "new-password" } else { "current-password" },
                                value: "{password}",
                                oninput: move |event| password.set(event.value()),
                                onkeydown: move |event| {
                                    if event.key() == Key::Enter {
                                        submit_key();
                                    }
                                },
                            }
                        }
                        if registering {
                            label { class: "seat-field",
                                span { "REGISTRATION PASSKEY" }
                                input {
                                    r#type: "password",
                                    autocomplete: "off",
                                    value: "{passkey}",
                                    oninput: move |event| passkey.set(event.value()),
                                    onkeydown: move |event| {
                                        if event.key() == Key::Enter {
                                            submit_passkey();
                                        }
                                    },
                                }
                            }
                        }
                        label { class: "seat-keep",
                            input {
                                r#type: "checkbox",
                                checked: keep(),
                                onchange: move |event| keep.set(event.checked()),
                            }
                            span { "KEEP ME LOGGED IN" }
                        }
                        button {
                            class: "seat-button",
                            disabled: busy(),
                            onclick: move |_| submit_click(),
                            if busy() { "…" } else if registering { "CREATE ACCOUNT" } else { "LOG IN" }
                        }
                        if let Some(text) = error() {
                            p { class: "seat-error", "{text}" }
                        }
                        if allow_guest {
                            button {
                                class: "seat-button seat-secondary",
                                onclick: move |_| {
                                    let mut all = seats.write();
                                    all[index].account = Some(Account::Guest);
                                    all[index].deck.get_or_insert(DeckChoice::Preset(index));
                                },
                                "PLAY AS GUEST"
                            }
                        }
                        if allow_bot {
                            button {
                                class: "seat-button seat-secondary",
                                onclick: move |_| {
                                    let mut all = seats.write();
                                    all[index].account = Some(Account::Bot);
                                    all[index].deck.get_or_insert(DeckChoice::Preset(index));
                                },
                                "PLAY AGAINST THE BOT"
                            }
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Online
// ---------------------------------------------------------------------------

/// How often the online lobby refreshes the match lists.
const LOBBY_POLL: std::time::Duration = std::time::Duration::from_millis(1500);

#[component]
fn OnlineLobby(
    seats: Signal<[Seat; 2]>,
    presets: Vec<DeckList>,
    /// For naming commander candidates in the picker below.
    heroes: Vec<HeroDefinition>,
    data_version: u64,
    check: Callback<MatchSetup, Option<String>>,
    on_start: EventHandler<MatchSetup>,
) -> Element {
    let client = use_context::<Client>();
    let mut open = use_signal(Vec::<OpenMatch>::new);
    let mut mine = use_signal(Vec::<MatchInfo>::new);
    let mut error = use_signal(|| None::<String>);
    let mut busy = use_signal(|| false);
    let seat = seats.read()[0].clone();
    let token = seat.token();
    let deck = seat.deck_list(&presets, &[]);
    // The deck names a default commander, but as in the hot-seat lobby, the
    // player settles on one here, right before opening or joining a match.
    let mut commander_pick = use_signal(|| None::<HeroId>);

    // Starts the game for a match that is under way, after checking both
    // computers agree on the rules.
    let start = move |info: MatchInfo, token: String| {
        // A local copy keeps this closure `Fn`, so every button can share it.
        let mut error = error;
        if info.data_version != data_version {
            error.set(Some(
                "Your card files differ from the server's, so the two tables would drift apart. Update the game data first.".into(),
            ));
            return;
        }
        let setup = match MatchSetup::from_online(&info, &token) {
            Ok(setup) => setup,
            Err(problem) => {
                error.set(Some(problem));
                return;
            }
        };
        match check(setup.clone()) {
            Some(problem) => error.set(Some(problem)),
            None => on_start.call(setup),
        }
    };

    // Keep the lists fresh; when someone joins our open match, start it.
    let poll_client = client.clone();
    use_future(move || {
        let client = poll_client.clone();
        async move {
            loop {
                let token = seats.peek()[0].token();
                if let Some(token) = token {
                    let waiting_before: Vec<MatchId> = mine
                        .peek()
                        .iter()
                        .filter(|info| info.status == MatchStatus::Waiting)
                        .map(|info| info.id)
                        .collect();
                    match client.my_matches(&token).await {
                        Ok(matches) => {
                            let joined = matches.iter().find(|info| {
                                info.status == MatchStatus::Active && waiting_before.contains(&info.id)
                            });
                            if let Some(info) = joined.cloned() {
                                start(info, token.clone());
                                return;
                            }
                            mine.set(matches);
                        }
                        Err(problem) => error.set(Some(problem)),
                    }
                    match client.open_matches(&token).await {
                        Ok(list) => open.set(list),
                        Err(problem) => error.set(Some(problem)),
                    }
                }
                crate::sleep(LOBBY_POLL).await;
            }
        }
    });

    let waiting = mine()
        .into_iter()
        .find(|info| info.status == MatchStatus::Waiting);
    let resumable: Vec<MatchInfo> = mine()
        .into_iter()
        .filter(|info| info.status == MatchStatus::Active)
        .collect();
    let open_list = open();

    let create = {
        let client = client.clone();
        let token = token.clone();
        let deck = deck.clone();
        let heroes = heroes.clone();
        move |_| {
            let (Some(token), Some(deck)) = (token.clone(), deck.clone()) else {
                return;
            };
            let deck = with_commander(deck, commander_pick(), &heroes);
            let client = client.clone();
            busy.set(true);
            error.set(None);
            spawn(async move {
                match client.create_match(&token, &deck).await {
                    Ok(info) => mine.write().push(info),
                    Err(problem) => error.set(Some(problem)),
                }
                busy.set(false);
            });
        }
    };

    rsx! {
        div { class: "lobby-seats online-seats",
            SeatPanel {
                index: 0,
                seats,
                presets: presets.clone(),
                label: "YOUR ACCOUNT".to_string(),
                allow_guest: false,
            }
            if let Some(token) = token.clone() {
                article { class: "seat-panel match-panel",
                    p { class: "seat-label", "MATCHES" }
                    {
                        let ready_deck = deck.clone().filter(|deck| !deck.hero_ids.is_empty());
                        match ready_deck {
                            Some(deck) => {
                                let picked = commander_of(&deck, commander_pick(), &heroes);
                                let candidates = commander_candidates(&deck, &heroes);
                                rsx! {
                                    label { class: "seat-field lobby-commander-field",
                                        span { "YOUR COMMANDER" }
                                        select {
                                            onchange: move |event| {
                                                if let Ok(id) = event.value().parse::<HeroId>() {
                                                    commander_pick.set(Some(id));
                                                }
                                            },
                                            for hero_id in candidates {
                                                option {
                                                    key: "{hero_id}",
                                                    value: "{hero_id}",
                                                    selected: hero_id == picked,
                                                    "{hero_name(&heroes, hero_id)}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            None => rsx! {},
                        }
                    }
                    if let Some(room) = waiting {
                        div { class: "match-waiting",
                            p { class: "seat-name", "Waiting for an opponent…" }
                            p { class: "seat-hint", "Your match is open with {room.decks[0].as_ref().map(|d| d.name.clone()).unwrap_or_default()}. It starts as soon as someone joins." }
                            button {
                                class: "seat-button seat-secondary",
                                onclick: {
                                    let client = client.clone();
                                    let token = token.clone();
                                    move |_| {
                                        let client = client.clone();
                                        let token = token.clone();
                                        let id = room.id;
                                        spawn(async move {
                                            match client.cancel_match(&token, id).await {
                                                Ok(()) => mine.write().retain(|info| info.id != id),
                                                Err(problem) => error.set(Some(problem)),
                                            }
                                        });
                                    }
                                },
                                "CANCEL MATCH"
                            }
                        }
                    } else {
                        button {
                            class: "seat-button",
                            disabled: busy() || deck.is_none(),
                            onclick: create,
                            "OPEN A MATCH"
                        }
                    }
                    if !resumable.is_empty() {
                        p { class: "match-heading", "YOUR GAMES IN PROGRESS" }
                        for info in resumable {
                            div { key: "{info.id}", class: "match-row",
                                span { class: "match-name",
                                    "vs {info.players[1 - info.your_seat].clone().unwrap_or_default()}"
                                }
                                button {
                                    class: "seat-button match-button",
                                    onclick: {
                                        let token = token.clone();
                                        let info = info.clone();
                                        move |_| start(info.clone(), token.clone())
                                    },
                                    "RESUME"
                                }
                            }
                        }
                    }
                    p { class: "match-heading", "OPEN MATCHES" }
                    if open_list.is_empty() {
                        p { class: "seat-hint", "Nobody is waiting right now. Open a match and share your username." }
                    }
                    for room in open_list {
                        div { key: "{room.id}", class: "match-row",
                            span { class: "match-name", "{room.host}" }
                            span { class: "match-deck", "{room.deck}" }
                            button {
                                class: "seat-button match-button",
                                disabled: busy() || deck.is_none(),
                                onclick: {
                                    let client = client.clone();
                                    let token = token.clone();
                                    let deck = deck.clone();
                                    let heroes = heroes.clone();
                                    move |_| {
                                        let Some(deck) = deck.clone() else { return };
                                        let deck = with_commander(deck, commander_pick(), &heroes);
                                        let client = client.clone();
                                        let token = token.clone();
                                        let id = room.id;
                                        busy.set(true);
                                        error.set(None);
                                        spawn(async move {
                                            match client.join_match(&token, id, &deck).await {
                                                Ok(info) => start(info, token),
                                                Err(problem) => error.set(Some(problem)),
                                            }
                                            busy.set(false);
                                        });
                                    }
                                },
                                "JOIN"
                            }
                        }
                    }
                }
            }
        }
        if let Some(text) = error() {
            p { class: "lobby-error", "{text}" }
        }
    }
}
