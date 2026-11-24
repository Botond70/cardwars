use std::cmp::Ordering;

use dioxus::prelude::*;
use gemknight::{Card, Deck, Rank, Suit};

const CSS: &str = include_str!("style.css");

fn main() {
    dioxus::LaunchBuilder::desktop().launch(App);
}

#[component]
fn App() -> Element {
    let mut deck = use_signal(shuffled_deck);
    let mut player_score = use_signal(|| 0u32);
    let mut rival_score = use_signal(|| 0u32);
    let mut ties = use_signal(|| 0u32);
    let mut rounds = use_signal(|| 0u32);
    let mut last_draw = use_signal(|| None::<(Card, Card)>);
    let cards_remaining = deck.read().remaining();

    let draw_cards = move |_| {
        let player_card = deck.write().draw();
        let rival_card = deck.write().draw();
        if let (Some(player_card), Some(rival_card)) = (player_card, rival_card) {
            match player_card.rank.strength().cmp(&rival_card.rank.strength()) {
                Ordering::Greater => player_score.set(player_score() + 1),
                Ordering::Less => rival_score.set(rival_score() + 1),
                Ordering::Equal => ties.set(ties() + 1),
            }
            rounds.set(rounds() + 1);
            last_draw.set(Some((player_card, rival_card)));
        }
    };

    let new_duel = move |_| {
        deck.set(shuffled_deck());
        player_score.set(0);
        rival_score.set(0);
        ties.set(0);
        rounds.set(0);
        last_draw.set(None);
    };

    let result = last_draw().map(|(player, rival)| {
        match player.rank.strength().cmp(&rival.rank.strength()) {
            Ordering::Greater => "You take the round",
            Ordering::Less => "The rival takes the round",
            Ordering::Equal => "A dead heat",
        }
    });
    let result_text = result.unwrap_or("Ready when you are");

    rsx! {
        document::Title { "Gemknight | High Card Duel" }
        style { {CSS} }
        main { class: "page-shell",
            header { class: "topbar",
                a { class: "wordmark", href: "#", "GEMKNIGHT" }
                div { class: "topbar-meta",
                    span { class: "status-dot" }
                    span { "DUEL TABLE" }
                    span { class: "meta-divider", "/" }
                    span { "ROUND {rounds}" }
                }
                button { class: "reset-button", onclick: new_duel, "New duel" }
            }

            section { class: "game-layout", aria_label: "High card duel game",
                div { class: "game-heading",
                    div {
                        p { class: "eyebrow", "THE FIRST TRIAL" }
                        h1 { "High card duel" }
                    }
                    div { class: "deck-counter", aria_label: "Cards remaining",
                        span { class: "deck-glyph", "♧" }
                        div {
                            strong { "{cards_remaining}" }
                            span { "CARDS LEFT" }
                        }
                    }
                }

                section { class: "score-strip", aria_label: "Current score",
                    div { class: "score-side player-score",
                        span { class: "score-label", "KNIGHT" }
                        strong { "{player_score}" }
                    }
                    div { class: "score-middle",
                        span { "SCORE" }
                        span { class: "score-separator", "—" }
                    }
                    div { class: "score-side rival-score",
                        span { class: "score-label", "RIVAL" }
                        strong { "{rival_score}" }
                    }
                }

                section { class: "duel-table", aria_label: "Cards drawn this round",
                    div { class: "duel-lane",
                        div { class: "duelist",
                            span { class: "duelist-name", "YOU" }
                            CardFace { card: last_draw().map(|draw| draw.0), label: "Your card" }
                        }
                        div { class: "versus", aria_hidden: "true",
                            span { class: "versus-line" }
                            span { "VS" }
                            span { class: "versus-line" }
                        }
                        div { class: "duelist",
                            span { class: "duelist-name", "THE RIVAL" }
                            CardFace { card: last_draw().map(|draw| draw.1), label: "Rival card" }
                        }
                    }
                    div { class: "table-footer",
                        span { class: "table-mark" }
                        span { "THE OLD ROAD · EST. 1482" }
                        span { class: "table-mark" }
                    }
                }

                div { class: "action-row",
                    div { class: "round-result", aria_live: "polite",
                        span { class: "result-kicker", "ROUND {rounds}" }
                        strong { "{result_text}" }
                    }
                    button {
                        class: "draw-button",
                        disabled: cards_remaining < 2,
                        onclick: draw_cards,
                        span { if cards_remaining < 2 { "RESHUFFLE TO CONTINUE" } else { "DRAW THE CARDS" } }
                        span { class: "draw-arrow", "→" }
                    }
                }

                footer { class: "game-footer",
                    div { class: "rounds-played", "{rounds} rounds played" }
                    div { class: "score-legend",
                        span { "TIES" }
                        strong { "{ties}" }
                    }
                    p { "Highest rank wins · suits do not break ties" }
                }
            }
        }
    }
}

fn shuffled_deck() -> Deck {
    let mut deck = Deck::standard();
    deck.shuffle();
    deck
}

#[component]
fn CardFace(card: Option<Card>, label: &'static str) -> Element {
    match card {
        Some(card) => {
            let rank = rank_label(card.rank);
            let suit = suit_symbol(card.suit);
            let color_class = if matches!(card.suit, Suit::Hearts | Suit::Diamonds) {
                "playing-card red-card"
            } else {
                "playing-card"
            };
            rsx! {
                article { class: "{color_class}", aria_label: "{label}: {rank} {suit}", role: "img",
                    div { class: "card-corner",
                        span { "{rank}" }
                        span { "{suit}" }
                    }
                    span { class: "card-center-suit", "{suit}" }
                    div { class: "card-corner card-corner-bottom",
                        span { "{rank}" }
                        span { "{suit}" }
                    }
                }
            }
        }
        None => rsx! {
            article { class: "playing-card card-back", aria_label: "{label}: no card drawn", role: "img",
                div { class: "card-back-frame",
                    span { class: "back-gem", "✦" }
                    span { class: "back-wordmark", "G" }
                    span { class: "back-caption", "GEMKNIGHT" }
                }
            }
        },
    }
}

fn rank_label(rank: Rank) -> &'static str {
    match rank {
        Rank::Two => "2",
        Rank::Three => "3",
        Rank::Four => "4",
        Rank::Five => "5",
        Rank::Six => "6",
        Rank::Seven => "7",
        Rank::Eight => "8",
        Rank::Nine => "9",
        Rank::Ten => "10",
        Rank::Jack => "J",
        Rank::Queen => "Q",
        Rank::King => "K",
        Rank::Ace => "A",
    }
}

fn suit_symbol(suit: Suit) -> &'static str {
    match suit {
        Suit::Clubs => "♣",
        Suit::Diamonds => "♦",
        Suit::Hearts => "♥",
        Suit::Spades => "♠",
    }
}