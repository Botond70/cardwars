//! The lobby: each of the two hot-seat players logs in (or registers, or
//! plays as a guest) and picks a deck before the game starts.

use dioxus::prelude::*;
use gemknight::game::DeckList;
use gemknight_api::{
    AuthResponse, Credentials, DeckId, SavedDeck, UserProfile, validate_password,
    validate_username,
};

use crate::online::Client;

/// Who sits in a seat.
#[derive(Clone, Debug, PartialEq)]
pub enum Account {
    Guest,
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

    /// Decks this seat can choose: the presets, then the user's own.
    fn deck_options(&self, presets: &[DeckList]) -> Vec<(DeckChoice, String)> {
        let mut options: Vec<_> = presets
            .iter()
            .enumerate()
            .map(|(index, deck)| (DeckChoice::Preset(index), deck.name.clone()))
            .collect();
        if let Some(Account::User { decks, .. }) = &self.account {
            options.extend(
                decks
                    .iter()
                    .map(|saved| (DeckChoice::Custom(saved.id), format!("★ {}", saved.deck.name))),
            );
        }
        options
    }

    fn deck_list(&self, presets: &[DeckList]) -> Option<DeckList> {
        match self.deck? {
            DeckChoice::Preset(index) => presets.get(index).cloned(),
            DeckChoice::Custom(id) => match &self.account {
                Some(Account::User { decks, .. }) => decks
                    .iter()
                    .find(|saved| saved.id == id)
                    .map(|saved| saved.deck.clone()),
                _ => None,
            },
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
}

/// Builds the match from both seats, or says what is missing.
fn match_setup(seats: &[Seat; 2], presets: &[DeckList]) -> Result<MatchSetup, String> {
    let mut names = Vec::new();
    let mut decks = Vec::new();
    for (index, seat) in seats.iter().enumerate() {
        let name = seat
            .name(index)
            .ok_or_else(|| format!("Seat {} is empty.", index + 1))?;
        let deck = seat
            .deck_list(presets)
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
    })
}

#[component]
pub fn Lobby(
    seats: Signal<[Seat; 2]>,
    presets: Vec<DeckList>,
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

    rsx! {
        section { class: "lobby",
            div { class: "lobby-intro",
                h1 { "GEMKNIGHT" }
                p { "Two players, one table. Log in or register in each seat, pick a deck, and start." }
                p { class: "lobby-server", "Account server: {client.base()}" }
            }
            if let Some(notice) = notice {
                p { class: "lobby-notice", "{notice}" }
            }
            div { class: "lobby-seats",
                for index in 0..2usize {
                    SeatPanel { key: "{index}", index, seats, presets: presets.clone() }
                }
            }
            div { class: "lobby-start",
                if both_seated && !recorded {
                    p { class: "lobby-note", "Guest games aren't recorded. Log in with both seats to save the result." }
                }
                button {
                    class: "lobby-start-button",
                    disabled: ready.is_err(),
                    title: ready.as_ref().err().cloned().unwrap_or_default(),
                    onclick: move |_| {
                        let Ok(setup) = match_setup(&seats.peek(), &presets) else {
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

#[derive(Clone, Copy, PartialEq)]
enum FormMode {
    Login,
    Register,
}

#[component]
fn SeatPanel(index: usize, seats: Signal<[Seat; 2]>, presets: Vec<DeckList>) -> Element {
    let client = use_context::<Client>();
    let mut username = use_signal(String::new);
    let mut password = use_signal(String::new);
    let mut mode = use_signal(|| FormMode::Login);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);
    let seat = seats.read()[index].clone();

    let submit = {
        let client = client.clone();
        move || {
            if *busy.peek() {
                return;
            }
            let credentials = Credentials {
                username: username.peek().trim().to_string(),
                password: password.peek().clone(),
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
        move |_| {
            let token = seats.peek()[index].token();
            seats.write()[index] = Seat::default();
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
            p { class: "seat-label", "SEAT {index + 1}" }
            match seat.account.clone() {
                Some(account) => {
                    let options = seat.deck_options(&presets);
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
                        button { class: "seat-button seat-secondary", onclick: leave, "LOG OUT" }
                    }
                }
                None => {
                    let registering = mode() == FormMode::Register;
                    let mut submit_key = submit.clone();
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
                        button {
                            class: "seat-button",
                            disabled: busy(),
                            onclick: move |_| submit_click(),
                            if busy() { "…" } else if registering { "CREATE ACCOUNT" } else { "LOG IN" }
                        }
                        if let Some(text) = error() {
                            p { class: "seat-error", "{text}" }
                        }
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
                }
            }
        }
    }
}
