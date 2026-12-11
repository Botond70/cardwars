use std::collections::HashMap;
use std::time::Duration;

#[cfg(feature = "desktop")]
use dioxus::desktop::{Config, WindowBuilder, use_window};
#[cfg(feature = "desktop")]
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;
use gemknight::game::{
    AbilityEffect, Action, AttackView, CardId, DeckList, DrawSource, Game, GameConfig, GameError,
    HeroDefinition, HeroFlags, HeroId, HeroStatus, HeroTrait, ItemEffect,
    MixedCard, MixedCardKind, Phase, PlayerId, Role, TauntDirection, ZONE_CAPACITY,
};
use gemknight::card_set::{CardSet, GAME_VERSION};
use gemknight::card_set::retired_cards;
use gemknight::ruleset::Ruleset;
use gemknight::game::{Move, catalog_from_yaml, deck_limit_violations, decks_from_yaml};
use gemknight::hero_abilities::Trigger;
use gemknight::portraits::portrait_uri;
use gemknight_api::{MatchId, MatchInfo, MatchReport, MatchStatus, MatchUpdate, SeatMove};
use rand::Rng;

mod deckbuilder;
mod dropdown;
mod lobby;
mod online;

use deckbuilder::DeckbuilderScreen;
use lobby::{Account, DemoNav, Lobby, LobbyMode, MatchSetup, OnlineMatch, Seat};
use online::Client;

const CSS: &str = include_str!("style.css");

const ZOOM_MIN: i32 = 50;
const ZOOM_MAX: i32 = 200;
const ZOOM_STEP: i32 = 5;
/// How long to wait before skipping a phase in which nothing can be done.
const AUTO_ADVANCE_DELAY: Duration = Duration::from_millis(300);
/// How long the bot waits before each move, so the player can follow it.
const BOT_DELAY: Duration = Duration::from_millis(900);

/// HTML drag-and-drop needs `dragover` to be cancelled for `drop` to fire.
/// Done once at document level so it works regardless of event timing.
const DND_SCRIPT: &str = r#"
if (!window.__gemknightDnd) {
  window.__gemknightDnd = true;
  document.addEventListener('dragover', (e) => e.preventDefault());
  document.addEventListener('drop', (e) => e.preventDefault());
}
"#;

#[cfg(feature = "web")]
fn main() {
    dioxus::launch(App);
}

#[cfg(feature = "desktop")]
fn main() {
    // On native Wayland, WebKitGTK sometimes stops repainting the page when
    // it shrinks (backing out of the deck editor left a blank window).
    // Running through XWayland avoids it. Set GDK_BACKEND to override.
    #[cfg(target_os = "linux")]
    if std::env::var_os("GDK_BACKEND").is_none() {
        // SAFETY: nothing else is running yet; GTK reads this at startup.
        unsafe { std::env::set_var("GDK_BACKEND", "x11") };
    }

    dioxus::LaunchBuilder::desktop()
        // The native file-drop handler swallows HTML drag events; we don't need it.
        .with_cfg(
            Config::new()
                .with_disable_drag_drop_handler(true)
                .with_menu(None)
                .with_window(
                    WindowBuilder::new()
                        .with_title("Gemaevra - Card Wars")
                        // The OS title bar is replaced by our own slim top bar.
                        .with_decorations(false)
                        .with_maximized(true),
                ),
        )
        .launch(App);
}

// ---------------------------------------------------------------------------
// Interaction model
// ---------------------------------------------------------------------------

/// Something the active player has picked up (by dragging or clicking).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    /// A hand card. Abilities first need a source hero, then maybe a target.
    Card {
        card: CardId,
        source: Option<HeroId>,
    },
    /// A hero from the hero hand, to be summoned onto the field.
    HandHero(HeroId),
    /// A hand hero dropped on the field that can take several roles;
    /// waiting for the player to pick one. Keeps the chosen slot.
    Placing { hero: HeroId, slot: Option<usize> },
    /// A hero on the field, about to attack an enemy.
    Hero(HeroId),
    /// A hero ability that needs a target (index into the hero's abilities).
    HeroAbility { hero: HeroId, ability: usize },
    /// The waiting commander, forced out and ready to pick a frontline slot.
    Commander,
    /// A field hero moving onto the frontline, ready to pick a slot.
    RoleChange { hero: HeroId, role: Role },
    /// A search item, waiting on a hero picked from the revealed deck.
    SearchHero { card: CardId },
    /// A two-target ability ([`AbilityEffect::Sacrifice`]) with its source
    /// and first target chosen; waiting for the second target.
    SecondTarget {
        card: CardId,
        source: HeroId,
        first: HeroId,
    },
    /// A two-target item ([`ItemEffect::Duel`]) with its first (own) target
    /// chosen; waiting for the second (enemy) target.
    ItemSecondTarget { card: CardId, first: HeroId },
    /// A hero's once-a-turn power, waiting for an enemy target.
    HeroPower { hero: HeroId },
}

/// A place something can be dropped on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Own(HeroId),
    Enemy(HeroId),
    /// The active player's field as a whole.
    Field,
    /// An empty slot on the active player's frontline.
    FrontSlot(usize),
    /// The active player's support zone.
    SupportZone,
}

/// What dropping a held thing on a spot does.
enum Step {
    Do(Action),
    /// An ability got its source hero and now waits for a target.
    ChooseTarget {
        card: CardId,
        source: HeroId,
    },
    /// A two-target ability got its first target and now waits for the
    /// second.
    ChooseSecondTarget {
        card: CardId,
        source: HeroId,
        first: HeroId,
    },
    /// A two-target item got its first (own) target and now waits for the
    /// second (enemy) target.
    ChooseSecondItemTarget { card: CardId, first: HeroId },
    /// A hand hero needs its role picked before it can be summoned.
    ChooseRole { hero: HeroId, slot: Option<usize> },
    /// A search item needs a hero picked out of the hero deck.
    ChooseHeroFromDeck { card: CardId },
}

fn resolve(game: &Game, player: PlayerId, held: Held, spot: Spot) -> Option<Step> {
    let step = match (held, spot) {
        (Held::HandHero(hero), Spot::Field) => role_step(game, player, hero, None, &Game::ROLES),
        (Held::HandHero(hero), Spot::FrontSlot(slot)) => role_step(
            game,
            player,
            hero,
            Some(slot),
            &[Role::Attacker, Role::Defender],
        ),
        (Held::HandHero(hero), Spot::SupportZone) => Step::Do(Action::Summon {
            hero,
            role: Role::Support,
            slot: None,
        }),
        (Held::Commander, Spot::Field) => Step::Do(Action::DeployCommander { slot: None }),
        (Held::Commander, Spot::FrontSlot(slot)) => {
            Step::Do(Action::DeployCommander { slot: Some(slot) })
        }
        (Held::RoleChange { hero, role }, Spot::Field) => {
            Step::Do(Action::ChangeRole { hero, role, slot: None })
        }
        (Held::RoleChange { hero, role }, Spot::FrontSlot(slot)) => {
            Step::Do(Action::ChangeRole { hero, role, slot: Some(slot) })
        }
        (Held::Hero(attacker), Spot::Enemy(target)) => {
            Step::Do(Action::Attack { attacker, target })
        }
        (Held::HeroPower { hero }, Spot::Enemy(target)) => {
            Step::Do(Action::HeroPower { hero, target })
        }
        (Held::HeroAbility { hero, ability }, Spot::Own(target) | Spot::Enemy(target)) => {
            Step::Do(Action::UseHeroAbility {
                hero,
                ability,
                target: Some(target),
            })
        }
        (
            Held::Card {
                card,
                source: Some(source),
            },
            spot,
        ) => {
            let target = match spot {
                Spot::Own(hero) | Spot::Enemy(hero) => Some(hero),
                _ => None,
            };
            match (target, card_ability_effect(game, player, card)) {
                (Some(first), Some(AbilityEffect::Sacrifice { .. })) => {
                    Step::ChooseSecondTarget { card, source, first }
                }
                _ => Step::Do(Action::PlayAbility {
                    card,
                    source,
                    target,
                    second_target: None,
                }),
            }
        }
        (Held::SecondTarget { card, source, first }, Spot::Own(second) | Spot::Enemy(second)) => {
            Step::Do(Action::PlayAbility {
                card,
                source,
                target: Some(first),
                second_target: Some(second),
            })
        }
        (Held::ItemSecondTarget { card, first }, Spot::Own(second) | Spot::Enemy(second)) => {
            Step::Do(Action::PlayItem {
                card,
                target: Some(first),
                second_target: Some(second),
            })
        }
        (Held::Card { card, source: None }, spot) => {
            let kind = game
                .hand_cards(player)?
                .into_iter()
                .find(|c| c.id == card)?
                .kind;
            // Empty slots and zones count as the field for cards.
            let spot = match spot {
                Spot::FrontSlot(_) | Spot::SupportZone => Spot::Field,
                other => other,
            };
            match (kind, spot) {
                (MixedCardKind::Equipment { .. }, Spot::Own(hero)) => {
                    Step::Do(Action::Equip { card, hero })
                }
                (
                    MixedCardKind::Item {
                        effect: ItemEffect::SearchHero { .. },
                        ..
                    },
                    Spot::Field,
                ) => Step::ChooseHeroFromDeck { card },
                (
                    MixedCardKind::Item {
                        effect: ItemEffect::Duel,
                        ..
                    },
                    Spot::Own(hero),
                ) => Step::ChooseSecondItemTarget { card, first: hero },
                (MixedCardKind::Item { .. }, Spot::Own(hero)) => Step::Do(Action::PlayItem {
                    card,
                    target: Some(hero),
                    second_target: None,
                }),
                (MixedCardKind::Item { .. }, Spot::Field) => Step::Do(Action::PlayItem {
                    card,
                    target: None,
                    second_target: None,
                }),
                (MixedCardKind::Ability { .. }, Spot::Own(source)) => {
                    let untargeted = Action::PlayAbility {
                        card,
                        source,
                        target: None,
                        second_target: None,
                    };
                    if game.can_perform(player, untargeted) {
                        Step::Do(untargeted)
                    } else {
                        Step::ChooseTarget { card, source }
                    }
                }
                // Dropping an untargeted ability on the board: pay with the
                // hero that has the most genome to spare.
                (MixedCardKind::Ability { .. }, Spot::Field) => {
                    let mut sources = field_ids(game, player);
                    sources.sort_by_key(|&hero| {
                        std::cmp::Reverse(game.hero_genome(player, hero).unwrap_or(0))
                    });
                    let action = sources.into_iter().find_map(|source| {
                        let action = Action::PlayAbility {
                            card,
                            source,
                            target: None,
                            second_target: None,
                        };
                        game.can_perform(player, action).then_some(action)
                    })?;
                    Step::Do(action)
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(step)
}

/// The effect of a card in `player`'s hand, if it's an ability card.
fn card_ability_effect(game: &Game, player: PlayerId, card: CardId) -> Option<AbilityEffect> {
    game.hand_cards(player)?.into_iter().find(|c| c.id == card).and_then(|c| match c.kind {
        MixedCardKind::Ability { effect, .. } => Some(effect),
        _ => None,
    })
}

/// Every field hero, friend or foe, as a droppable spot.
fn hero_spots(game: &Game, player: PlayerId) -> impl Iterator<Item = Spot> {
    field_ids(game, player)
        .into_iter()
        .map(Spot::Own)
        .chain(field_ids(game, 1 - player).into_iter().map(Spot::Enemy))
}

/// Summon straight away if only one of the `allowed` roles works.
fn role_step(
    game: &Game,
    player: PlayerId,
    hero: HeroId,
    slot: Option<usize>,
    allowed: &[Role],
) -> Step {
    let roles: Vec<Role> = summon_roles(game, player, hero, slot)
        .into_iter()
        .filter(|role| allowed.contains(role))
        .collect();
    match roles[..] {
        // Not summonable; the action fails validation and isn't offered.
        [] => Step::Do(Action::Summon {
            hero,
            role: allowed[0],
            slot,
        }),
        [role] => Step::Do(Action::Summon { hero, role, slot }),
        _ => Step::ChooseRole { hero, slot },
    }
}

fn step_is_valid(game: &Game, player: PlayerId, step: &Step) -> bool {
    match *step {
        Step::Do(action) => game.can_perform(player, action),
        Step::ChooseTarget { card, source } => hero_spots(game, player).any(|spot| {
            resolve(game, player, Held::Card { card, source: Some(source) }, spot)
                .is_some_and(|step| step_is_valid(game, player, &step))
        }),
        Step::ChooseSecondTarget { card, source, first } => hero_spots(game, player).any(|spot| {
            resolve(game, player, Held::SecondTarget { card, source, first }, spot)
                .is_some_and(|step| step_is_valid(game, player, &step))
        }),
        Step::ChooseSecondItemTarget { card, first } => hero_spots(game, player).any(|spot| {
            resolve(game, player, Held::ItemSecondTarget { card, first }, spot)
                .is_some_and(|step| step_is_valid(game, player, &step))
        }),
        Step::ChooseRole { .. } => true,
        Step::ChooseHeroFromDeck { card } => game
            .hero_deck(player)
            .unwrap_or_default()
            .into_iter()
            .any(|hero| {
                game.can_perform(
                    player,
                    Action::PlayItem {
                        card,
                        target: Some(hero.id),
                        second_target: None,
                    },
                )
            }),
    }
}

/// Roles a hand hero can be summoned into right now.
fn summon_roles(game: &Game, player: PlayerId, hero: HeroId, slot: Option<usize>) -> Vec<Role> {
    Game::ROLES
        .into_iter()
        .filter(|&role| game.can_perform(player, Action::Summon { hero, role, slot }))
        .collect()
}

fn valid_spots(game: &Game, player: PlayerId, held: Held) -> Vec<Spot> {
    field_ids(game, player)
        .into_iter()
        .map(Spot::Own)
        .chain(field_ids(game, 1 - player).into_iter().map(Spot::Enemy))
        .chain([Spot::Field, Spot::SupportZone])
        .chain((0..ZONE_CAPACITY).map(Spot::FrontSlot))
        .filter(|&spot| {
            resolve(game, player, held, spot).is_some_and(|step| step_is_valid(game, player, &step))
        })
        .collect()
}

fn field_ids(game: &Game, player: PlayerId) -> Vec<HeroId> {
    game.field(player)
        .unwrap_or_default()
        .into_iter()
        .map(|(id, _, _)| id)
        .collect()
}

/// Shared table state, provided as context so every component can act.
#[derive(Clone, Copy)]
struct Table {
    game: Signal<Game>,
    /// Players and decks, kept for rematches.
    setup: Signal<MatchSetup>,
    held: Signal<Option<Held>>,
    message: Signal<Option<String>>,
    drop_handled: Signal<bool>,
    /// Hot-seat: the hand stays face down after a turn change until the
    /// next player asks to see it.
    hand_hidden: Signal<bool>,
    /// The hero shown in the full-screen inspector: (owner, hero).
    inspect: Signal<Option<(PlayerId, HeroId)>>,
    /// The mixed card shown in the full-screen inspector, and whose deck it
    /// came from (for resolving hero-name restrictions).
    card_inspect: Signal<Option<(PlayerId, MixedCard)>>,
    /// The pile grid currently open: (owner, which pile).
    pile_open: Signal<Option<(PlayerId, PileKind)>>,
    /// The hero card whose ability buttons are revealed: (owner, hero).
    open_abilities: Signal<Option<(PlayerId, HeroId)>>,
    /// The hero card whose equipment-search picker is open: (owner, hero).
    equipment_search_open: Signal<Option<(PlayerId, HeroId)>>,
    /// The finished game's result was sent (or skipped).
    reported: Signal<bool>,
    report_status: Signal<Option<String>>,
    /// Online: this computer's seat in the match, if it is one.
    online: Signal<Option<OnlineMatch>>,
    client: Signal<Client>,
    /// How many entries of the match's move log this table has applied.
    applied: Signal<usize>,
    /// A move is on its way to the server; further input waits for it.
    sending: Signal<bool>,
    /// Hot-seat: every move applied so far, for the match report (online
    /// matches are logged by the server instead).
    move_log: Signal<Vec<SeatMove<Move>>>,
}

impl Table {
    /// Performs an action for whoever has to act (the defender while an
    /// attack waits for a response).
    fn act(self, action: Action) {
        if self.bot_to_move() {
            return;
        }
        if self.online.peek().is_some() {
            self.submit(Move::Act { action });
            return;
        }
        self.perform_locally(Move::Act { action });
    }

    fn advance(mut self) {
        self.held.set(None);
        if self.bot_to_move() {
            return;
        }
        if self.online.peek().is_some() {
            self.submit(Move::Advance);
            return;
        }
        self.perform_locally(Move::Advance);
    }

    /// Whether the decision in front of the table is the computer's, so the
    /// player's clicks must not make it.
    fn bot_to_move(self) -> bool {
        self.setup.peek().bot == Some(self.game.peek().acting_player())
    }

    /// Hot-seat: applies a move to the local game (the same way `submit`
    /// does for an online one) and appends it to the match's move log, so
    /// the game can be watched back later as a demo.
    fn perform_locally(mut self, mv: Move) {
        let (player, turn_before) = {
            let game = self.game.peek();
            (game.acting_player(), game.turn())
        };
        let result = self.game.write().apply_move(player, mv);
        match result {
            Ok(()) => {
                self.move_log.write().push(SeatMove { seat: player, mv });
                self.held.set(None);
                self.message.set(None);
            }
            Err(err) => self.message.set(Some(error_text(&err))),
        }
        self.hide_hand_on_new_turn(turn_before);
    }

    /// Online: checks the move on a copy of the table, sends it to the
    /// server, and applies it here once the server has logged it.
    fn submit(self, mv: Move) {
        let Some(online) = self.online.peek().clone() else {
            return;
        };
        let mut table = self;
        if *table.sending.peek() {
            return;
        }
        let mut probe = table.game.peek().clone();
        if let Err(err) = probe.apply_move(online.seat, mv) {
            table.message.set(Some(error_text(&err)));
            return;
        }
        let index = *table.applied.peek();
        let client = table.client.peek().clone();
        table.sending.set(true);
        spawn(async move {
            let result = client.post_move(&online.token, online.id, index, mv).await;
            table.sending.set(false);
            match result {
                Ok(_) => {
                    // The poller may have picked the move up already.
                    if *table.applied.peek() == index
                        && table.game.write().apply_move(online.seat, mv).is_ok()
                    {
                        *table.applied.write() += 1;
                    }
                    table.held.set(None);
                    table.message.set(None);
                }
                Err(problem) => table.message.set(Some(problem)),
            }
        });
    }

    /// Hot-seat: don't flash the next player's hand at the previous one.
    fn hide_hand_on_new_turn(mut self, turn_before: u32) {
        let shared_screen = self.online.peek().is_none() && self.setup.peek().bot.is_none();
        if shared_screen && self.game.peek().turn() != turn_before {
            self.hand_hidden.set(true);
        }
    }

    fn toggle(mut self, held: Held) {
        let next = if *self.held.peek() == Some(held) {
            None
        } else {
            Some(held)
        };
        self.held.set(next);
        self.message.set(None);
    }

    fn cancel(mut self) {
        self.held.set(None);
    }

    /// Throws away the current game and deals a fresh one with the same
    /// players and decks.
    fn restart(mut self) {
        if self.online.peek().is_none() {
            // A fresh deal needs a fresh seed, or "restart" would replay
            // the exact same cards every time.
            self.setup.write().seed = Some(rand::rng().random());
        }
        match new_game(&self.setup.peek()) {
            Ok(game) => self.game.set(game),
            Err(problem) => {
                self.message.set(Some(problem));
                return;
            }
        }
        self.move_log.write().clear();
        self.reported.set(false);
        self.report_status.set(None);
        self.held.set(None);
        self.message.set(None);
        self.hand_hidden.set(false);
        self.inspect.set(None);
        self.open_abilities.set(None);
    }

    fn inspect(mut self, owner: PlayerId, hero: HeroId) {
        self.inspect.set(Some((owner, hero)));
        self.message.set(None);
    }

    fn close_inspect(mut self) {
        self.inspect.set(None);
    }

    fn inspect_card(mut self, owner: PlayerId, card: MixedCard) {
        self.card_inspect.set(Some((owner, card)));
        self.message.set(None);
    }

    fn close_card_inspect(mut self) {
        self.card_inspect.set(None);
    }

    fn toggle_pile(mut self, owner: PlayerId, kind: PileKind) {
        let next = if *self.pile_open.peek() == Some((owner, kind)) {
            None
        } else {
            Some((owner, kind))
        };
        self.pile_open.set(next);
        self.message.set(None);
    }

    fn close_pile(mut self) {
        self.pile_open.set(None);
    }

    fn toggle_abilities(mut self, owner: PlayerId, hero: HeroId) {
        let next = if *self.open_abilities.peek() == Some((owner, hero)) {
            None
        } else {
            Some((owner, hero))
        };
        self.open_abilities.set(next);
    }

    fn toggle_equipment_search(mut self, owner: PlayerId, hero: HeroId) {
        let next = if *self.equipment_search_open.peek() == Some((owner, hero)) {
            None
        } else {
            Some((owner, hero))
        };
        self.equipment_search_open.set(next);
    }

    fn search_equipment(mut self, hero: HeroId, card: CardId) {
        self.equipment_search_open.set(None);
        self.act(Action::SearchEquipment { hero, card });
    }

    /// Uses a hero ability straight away, or picks it up to choose a target.
    fn use_hero_ability(mut self, hero: HeroId, ability: usize, needs_target: bool) {
        if needs_target {
            self.inspect.set(None);
            self.held.set(Some(Held::HeroAbility { hero, ability }));
            self.message.set(None);
        } else {
            self.act(Action::UseHeroAbility {
                hero,
                ability,
                target: None,
            });
        }
    }

    /// Use whatever is held on `spot`.
    fn target(mut self, spot: Spot) {
        let Some(held) = *self.held.peek() else {
            return;
        };
        let step = {
            let game = self.game.peek();
            resolve(&game, game.active_player(), held, spot)
        };
        match step {
            Some(Step::Do(action)) => self.act(action),
            Some(Step::ChooseTarget { card, source }) => {
                self.held.set(Some(Held::Card {
                    card,
                    source: Some(source),
                }));
                self.message.set(None);
            }
            Some(Step::ChooseSecondTarget { card, source, first }) => {
                self.held.set(Some(Held::SecondTarget { card, source, first }));
                self.message.set(None);
            }
            Some(Step::ChooseSecondItemTarget { card, first }) => {
                self.held.set(Some(Held::ItemSecondTarget { card, first }));
                self.message.set(None);
            }
            Some(Step::ChooseRole { hero, slot }) => {
                self.held.set(Some(Held::Placing { hero, slot }));
                self.message.set(None);
            }
            Some(Step::ChooseHeroFromDeck { card }) => {
                self.held.set(Some(Held::SearchHero { card }));
                self.message.set(None);
            }
            None => self.message.set(Some("That can't go there.".into())),
        }
    }

    fn start_drag(mut self, held: Held) {
        self.drop_handled.set(false);
        self.held.set(Some(held));
        self.message.set(None);
    }

    fn drop_on(mut self, spot: Spot) {
        self.drop_handled.set(true);
        self.target(spot);
    }

    fn end_drag(mut self) {
        // Dropped somewhere that isn't a target: put it back.
        if !*self.drop_handled.peek() {
            self.held.set(None);
        }
    }
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

/// Root: the lobby until a match is ready, then the table.
/// Fetches the server's card sets and rules before showing anything, so
/// this table deals what the server does. Without a server the copies built
/// into the app are used.
#[component]
fn App() -> Element {
    let client = use_context_provider(Client::from_env);
    let mut synced = use_signal(|| false);
    use_future(move || {
        let client = client.clone();
        async move {
            if let Ok(data) = client.game_data().await {
                apply_game_data(data);
            }
            synced.set(true);
        }
    });
    rsx! {
        if synced() {
            MainApp {}
        } else {
            style { {CSS} }
            p { class: "lobby-note", "Loading cards…" }
        }
    }
}

#[component]
fn MainApp() -> Element {
    let client = use_context::<Client>();
    let mut demo_nav = use_context_provider(|| Signal::new(None::<DemoNav>));
    let mut deck_nav = use_context_provider(|| Signal::new(None::<String>));
    let presets = use_hook(|| {
        decks_from_yaml(&read_data(CardSet::CURRENT.decks_file())).expect("bundled decks.yaml should be valid")
    });
    let heroes = use_hook(|| {
        catalog_from_yaml(&read_data(CardSet::CURRENT.cards_file()))
            .map(|catalog| catalog.heroes)
            .unwrap_or_default()
    });
    let data_version = use_hook(local_data_version);
    let seats = use_signal(|| [Seat::default(), Seat::default()]);
    let online_seats = use_signal(|| [Seat::default(), Seat::default()]);
    let mode = use_signal(LobbyMode::default);
    let mut current = use_signal(|| None::<MatchSetup>);
    // Bumped per match so every game starts with fresh table state.
    let mut match_number = use_signal(|| 0u32);
    let mut notice = use_signal(|| None::<String>);

    use_effect(|| {
        document::eval(DND_SCRIPT);
    });

    rsx! {
        document::Title { "Gemaevra - Card Wars" }
        style { {CSS} }
        if let Some(nav) = demo_nav() {
            DemoScreen { nav, on_close: move |_| demo_nav.set(None) }
        } else if let Some(token) = deck_nav() {
            DeckbuilderScreen {
                token: token.clone(),
                on_close: move |_| {
                    deck_nav.set(None);
                    let client = client.clone();
                    let token = token.clone();
                    spawn(async move {
                        let Ok(decks) = client.decks(&token).await else {
                            return;
                        };
                        for mut seats in [seats, online_seats] {
                            for seat in seats.write().iter_mut() {
                                if seat.token().as_deref() == Some(token.as_str())
                                    && let Some(Account::User { decks: saved, .. }) = &mut seat.account
                                {
                                    *saved = decks.clone();
                                }
                            }
                        }
                    });
                },
            }
        } else if let Some(setup) = current() {
            GameScreen {
                key: "{match_number}",
                setup,
                seats,
                on_leave: move |summary: Option<String>| {
                    notice.set(summary);
                    current.set(None);
                },
            }
        } else {
            main { class: "page-shell",
                TopBar { div { class: "topbar-spacer" } }
                Lobby {
                    seats,
                    online_seats,
                    mode,
                    data_version,
                    presets,
                    heroes,
                    notice: notice(),
                    check: move |setup: MatchSetup| new_game(&setup).err(),
                    on_start: move |setup: MatchSetup| {
                        notice.set(None);
                        match_number += 1;
                        current.set(Some(setup));
                    },
                }
            }
        }
    }
}

/// The custom title bar: drag to move the window, double-click to maximize.
/// `children` go between the wordmark and the window buttons.
#[cfg(feature = "web")]
#[component]
fn TopBar(children: Element) -> Element {
    rsx! {
        header {
            class: "topbar",
            span { class: "wordmark", "GEMAEVRA - CARD WARS" }
            {children}
        }
    }
}

#[cfg(feature = "desktop")]
#[component]
fn TopBar(children: Element) -> Element {
    let window = use_window();
    rsx! {
        header {
            class: "topbar",
            onmousedown: {
                let window = window.clone();
                move |event: MouseEvent| {
                    if event.trigger_button() == Some(MouseButton::Primary) {
                        window.drag();
                    }
                }
            },
            ondoubleclick: {
                let window = window.clone();
                move |_| window.toggle_maximized()
            },
            span { class: "wordmark", "GEMAEVRA - CARD WARS" }
            {children}
            div {
                class: "window-controls",
                onmousedown: move |event| event.stop_propagation(),
                ondoubleclick: move |event| event.stop_propagation(),
                button {
                    class: "window-button",
                    title: "Minimize",
                    onclick: {
                        let window = window.clone();
                        move |_| window.window.set_minimized(true)
                    },
                    "—"
                }
                button {
                    class: "window-button",
                    title: "Maximize",
                    onclick: {
                        let window = window.clone();
                        move |_| window.toggle_maximized()
                    },
                    "□"
                }
                button {
                    class: "window-button window-close",
                    title: "Close",
                    onclick: {
                        let window = window.clone();
                        move |_| window.close()
                    },
                    "✕"
                }
            }
        }
    }
}

/// The two players' display names, for components deep in the table.
#[derive(Clone, PartialEq)]
struct PlayerNames([String; 2]);

impl PlayerNames {
    fn of(&self, player: PlayerId) -> &str {
        &self.0[player.min(1)]
    }
}

/// Which "are you sure?" question the top bar is asking.
#[derive(Clone, Copy, PartialEq)]
enum Confirm {
    Restart,
    Leave,
    Forfeit,
}

/// How often an online table asks the server for the opponent's moves.
const MATCH_POLL: Duration = Duration::from_millis(500);

#[component]
fn GameScreen(
    setup: MatchSetup,
    seats: Signal<[Seat; 2]>,
    /// Back to the lobby, with an optional note to show there.
    on_leave: EventHandler<Option<String>>,
) -> Element {
    let setup_signal = use_signal(|| setup.clone());
    let game = use_signal(|| new_game(&setup).expect("the lobby checked this setup"));
    let names = use_context_provider(|| PlayerNames(setup.names.clone()));
    let client = use_context::<Client>();
    let mut demo_nav = use_context::<Signal<Option<DemoNav>>>();
    let online = setup.online.clone();
    let bot = setup.bot;
    // The one seat the person at this computer plays, online or against the
    // bot; `None` in hot-seat.
    let viewer = online
        .as_ref()
        .map(|online| online.seat)
        .or(bot.map(|seat| 1 - seat));
    let mut zoom = use_signal(|| 100);
    // Restarting or leaving asks once before throwing the game away.
    let mut confirm = use_signal(|| None::<Confirm>);
    let held = use_signal(|| None::<Held>);
    let message = use_signal(|| None::<String>);
    let drop_handled = use_signal(|| false);
    let hand_hidden = use_signal(|| false);
    let inspect = use_signal(|| None::<(PlayerId, HeroId)>);
    let card_inspect = use_signal(|| None::<(PlayerId, MixedCard)>);
    let pile_open = use_signal(|| None::<(PlayerId, PileKind)>);
    let open_abilities = use_signal(|| None::<(PlayerId, HeroId)>);
    let equipment_search_open = use_signal(|| None::<(PlayerId, HeroId)>);
    let reported = use_signal(|| false);
    let mut report_status = use_signal(|| None::<String>);
    let online_signal = use_signal(|| online.clone());
    let client_signal = use_signal(|| client.clone());
    let applied = use_signal(|| 0usize);
    let sending = use_signal(|| false);
    let move_log = use_signal(Vec::new);
    // Online: the server's view of the match (for forfeits) and sync trouble.
    let mut match_info = use_signal(|| None::<MatchInfo>);
    let mut sync_problem = use_signal(|| None::<String>);
    // The finished match's demo, once it's known to be watchable.
    let mut demo_ready = use_signal(|| None::<(String, MatchId)>);
    let table = use_context_provider(|| Table {
        game,
        setup: setup_signal,
        held,
        message,
        drop_handled,
        hand_hidden,
        inspect,
        card_inspect,
        pile_open,
        open_abilities,
        equipment_search_open,
        reported,
        report_status,
        online: online_signal,
        client: client_signal,
        applied,
        sending,
        move_log,
    });

    // Online: follow the match's move log. Moves this computer sent are
    // applied when the server accepts them; everything else arrives here.
    use_future(move || async move {
        let Some(online) = table.online.peek().clone() else {
            return;
        };
        let client = table.client.peek().clone();
        loop {
            let since = *table.applied.peek();
            match client.match_update(&online.token, online.id, since).await {
                Ok(update) => {
                    sync_problem.set(None);
                    // Skip whatever our own accepted moves already covered.
                    let skip = table.applied.peek().saturating_sub(since);
                    let mut game = table.game;
                    let mut applied = table.applied;
                    for entry in update.moves.into_iter().skip(skip) {
                        let result = game.write().apply_move(entry.seat, entry.mv);
                        if let Err(error) = result {
                            // Out of step: deal again and replay the whole log.
                            sync_problem.set(Some(format!("Resyncing the table ({error:?})…")));
                            if let Ok(fresh) = new_game(&table.setup.peek()) {
                                game.set(fresh);
                                applied.set(0);
                            }
                            break;
                        }
                        *applied.write() += 1;
                    }
                    let finished = update.info.status == MatchStatus::Finished;
                    match_info.set(Some(update.info));
                    if finished && *applied.peek() >= update.total {
                        demo_ready.set(Some((online.token.clone(), online.id)));
                        return;
                    }
                }
                Err(problem) => sync_problem.set(Some(problem)),
            }
            sleep(MATCH_POLL).await;
        }
    });

    // Skip phases where the acting player has nothing to do. The effect
    // re-runs whenever the game changes; the delayed task only advances if
    // the game is still in the same turn/phase it was scheduled for (so a
    // manual click in the meantime doesn't cause a double advance). Online,
    // only the computer whose turn it is advances.
    use_effect(move || {
        let snapshot = game.read();
        let scheduled_for = (snapshot.turn(), snapshot.phase());
        let ours = viewer.is_none_or(|seat| seat == snapshot.acting_player());
        let idle =
            ours && snapshot.phase() != Phase::GameOver && !snapshot.has_available_action();
        drop(snapshot);
        if idle {
            spawn(async move {
                sleep(AUTO_ADVANCE_DELAY).await;
                let unchanged = {
                    let current = table.game.peek();
                    (current.turn(), current.phase()) == scheduled_for
                        && !current.has_available_action()
                };
                if unchanged && !*table.sending.peek() {
                    table.advance();
                }
            });
        }
    });

    // The bot's side of the table: one move at a time, whenever it has a
    // decision to make.
    use_effect(move || {
        let Some(seat) = bot else {
            return;
        };
        let theirs = {
            let snapshot = game.read();
            snapshot.winner().is_none() && snapshot.acting_player() == seat
        };
        if !theirs {
            return;
        }
        let scheduled_at = table.move_log.peek().len();
        spawn(async move {
            sleep(BOT_DELAY).await;
            if table.move_log.peek().len() != scheduled_at {
                return;
            }
            let mv = gemknight::bot::choose_move(&table.game.peek(), seat);
            if let Some(mv) = mv {
                table.perform_locally(mv);
            }
        });
    });

    // Hot-seat: once a game ends, record it for both players (logged-in
    // seats only). Online matches are recorded by the server itself.
    let report_client = client.clone();
    use_effect(move || {
        let (winner, turns) = {
            let snapshot = game.read();
            (snapshot.winner(), snapshot.turn())
        };
        let Some(winner) = winner else {
            return;
        };
        let mut reported = table.reported;
        if *reported.peek() || table.online.peek().is_some() {
            return;
        }
        reported.set(true);
        let setup = table.setup.peek().clone();
        if setup.bot.is_some() {
            report_status.set(Some("Bot game · result not recorded".into()));
            return;
        }
        let [Some(first), Some(second)] = setup.tokens.clone() else {
            report_status.set(Some("Guest game · result not recorded".into()));
            return;
        };
        let report = MatchReport {
            tokens: [first.clone(), second],
            winner,
            decks: [setup.decks[0].name.clone(), setup.decks[1].name.clone()],
            turns,
            seed: setup.seed.expect("hot-seat games always deal with a seed"),
            full_decks: setup.decks.clone(),
            moves: table.move_log.peek().clone(),
            data_version: local_data_version(),
            card_set: CardSet::CURRENT.id().to_string(),
            game_version: GAME_VERSION.to_string(),
            rules_version: setup.rules_version,
        };
        let client = report_client.clone();
        report_status.set(Some("Saving result…".into()));
        spawn(async move {
            match client.report_match(&report).await {
                Ok(recorded) => {
                    let mut all = seats.write();
                    for profile in &recorded.players {
                        for seat in all.iter_mut() {
                            seat.refresh_profile(profile);
                        }
                    }
                    let [a, b] = &recorded.players;
                    report_status.set(Some(format!(
                        "Result saved · {} {}–{} · {} {}–{}",
                        a.username, a.wins, a.losses, b.username, b.wins, b.losses
                    )));
                    demo_ready.set(Some((first, recorded.demo_id)));
                }
                Err(problem) => {
                    report_status.set(Some(format!("Couldn't save the result: {problem}")))
                }
            }
        });
    });

    // Wraps `table.restart()` to also drop the previous game's stale replay
    // link, so a quick rematch can't offer the wrong demo.
    let restart_table = move || {
        demo_ready.set(None);
        table.restart();
    };

    let snapshot = game.read();
    let active_player = snapshot.active_player();
    let acting_player = snapshot.acting_player();
    // Hot-seat shows the active player at the bottom; online, always you.
    let bottom = viewer.unwrap_or(active_player);
    let top = 1 - bottom;
    let my_move = viewer.is_none_or(|seat| seat == acting_player) && !sending();
    let phase = snapshot.phase();
    let phase_label = phase_label(phase);
    let turn = snapshot.turn();
    let info = match_info();
    let forfeit_winner = info
        .as_ref()
        .filter(|info| info.forfeit)
        .and_then(|info| info.winner);
    let winner = snapshot.winner().or(forfeit_winner);
    let game_over = winner.is_some();
    let idle = !game_over && !snapshot.has_available_action();
    // Nothing stays picked up while the bot is moving.
    let held_now = held().filter(|_| bot.is_none() || my_move);
    let targets = held_now
        .map(|h| valid_spots(&snapshot, active_player, h))
        .unwrap_or_default();
    // The hero search has its own full-screen picker (like a pile viewer),
    // so it doesn't need the rail's hint/cancel treatment too.
    let hint = held_now
        .filter(|h| !matches!(h, Held::SearchHero { .. }))
        .map(|h| held_hint(&snapshot, active_player, h));
    let placing = match held_now {
        Some(Held::Placing { hero, slot }) => {
            let allowed: &[Role] = if slot.is_some() {
                &[Role::Attacker, Role::Defender]
            } else {
                &Game::ROLES
            };
            let roles = summon_roles(&snapshot, active_player, hero, slot)
                .into_iter()
                .filter(|role| allowed.contains(role))
                .collect::<Vec<_>>();
            Some((hero, slot, roles))
        }
        _ => None,
    };
    let searching = match held_now {
        Some(Held::SearchHero { card }) => Some((
            card,
            snapshot
                .hero_deck(active_player)
                .unwrap_or_default()
                .into_iter()
                .filter(|hero| {
                    snapshot.can_perform(
                        active_player,
                        Action::PlayItem {
                            card,
                            target: Some(hero.id),
                            second_target: None,
                        },
                    )
                })
                .collect::<Vec<_>>(),
        )),
        _ => None,
    };
    let ctx = ViewCtx::new(&snapshot, viewer);
    let response = snapshot
        .pending_attack()
        .map(|attack| response_view(&snapshot, attack));
    let upkeep = upkeep_panel(&snapshot, active_player);
    let upkeep_blocked = upkeep.as_ref().is_some_and(|u| u.owed > u.supply);
    let can_draw_hero = phase == Phase::End && snapshot.can_draw_hero(active_player);
    let dice = snapshot.opening_roll();
    let dice_note = (turn <= 2 && dice != [0, 0]).then(|| {
        let first = if turn == 1 {
            active_player
        } else {
            1 - active_player
        };
        format!(
            "🎲 {} ROLLED {} · {} ROLLED {} — {} STARTS",
            names.of(0),
            dice[0],
            names.of(1),
            dice[1],
            names.of(first)
        )
    });
    let bottom_view = player_view(&snapshot, bottom, &ctx);
    let top_view = player_view(&snapshot, top, &ctx);
    let inspected = inspect().and_then(|(owner, hero)| hero_view(&snapshot, owner, hero, &ctx));
    let inspected_card = card_inspect().map(|(owner, card)| CardView {
        effect: card_effect_text(&card.kind, |id| snapshot.hero_definition(owner, id).map(|d| d.name)),
        owners: card_owners(&card.kind, |id| snapshot.hero_definition(owner, id).map(|d| d.name)),
        playable: false,
        instant: None,
        card,
    });
    drop(snapshot);

    let zoom_value = zoom();
    let hand = bottom_view.hand.clone();
    let hero_hand = bottom_view.hero_hand.clone();
    let acting_label = match &response {
        Some(response) => format!("{} RESPONDS", names.of(response.defender)),
        None => names.of(active_player).to_string(),
    };
    let waiting_note = (!game_over && !my_move && viewer.is_some()).then(|| {
        if sending() {
            "SENDING…".to_string()
        } else {
            format!("WAITING FOR {}…", names.of(acting_player))
        }
    });
    let outcome_note = match (winner, forfeit_winner) {
        (Some(winner), Some(_)) => Some(format!("{} forfeited · {} wins", names.of(1 - winner), names.of(winner))),
        (Some(winner), None) => Some(format!("{} wins", names.of(winner))),
        _ => None,
    };
    let leave_summary = if online.is_some() {
        outcome_note.clone()
    } else {
        report_status()
    };
    let bottom_name = match viewer {
        Some(_) => format!("{} · YOU", names.of(bottom)),
        None => format!("{} · YOUR TURN", names.of(bottom)),
    };
    let top_name = match viewer {
        Some(_) if active_player == top => format!("{} · THEIR TURN", names.of(top)),
        _ => format!("{} · OPPONENT", names.of(top)),
    };
    let online_match = online.clone();
    let hero_draw_cost = table.game.read().rules().hero_draw_cost;

    rsx! {
        main {
            class: if held_now.is_some() { "page-shell holding" } else { "page-shell" },
            tabindex: "0",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    if table.inspect.peek().is_some() {
                        table.close_inspect();
                    } else if table.card_inspect.peek().is_some() {
                        table.close_card_inspect();
                    } else if table.pile_open.peek().is_some() {
                        table.close_pile();
                    } else if table.held.peek().is_some() {
                        table.cancel();
                    }
                }
            },
            TopBar {
                div {
                    class: "turn-marker",
                    onmousedown: move |event| event.stop_propagation(),
                    ondoubleclick: move |event| event.stop_propagation(),
                    span { class: "turn-marker-gem", "✦" }
                    span { "TURN {turn}" }
                    strong { "{phase_label}" }
                    span { "{acting_label}" }
                    if game_over {
                        // No phase buttons once it's over.
                    } else if !my_move {
                        if let Some(note) = waiting_note.clone() {
                            span { class: "waiting-note", "{note}" }
                        }
                    } else if phase == Phase::End {
                        button {
                            class: "advance-button",
                            onclick: move |_| table.act(Action::EndTurn { draw: DrawSource::Mixed }),
                            "END TURN · DRAW CARD ›"
                        }
                        if can_draw_hero {
                            button {
                                class: "advance-button",
                                title: "Draw from the hero deck instead",
                                onclick: move |_| table.act(Action::EndTurn { draw: DrawSource::Hero }),
                                "END TURN · DRAW HERO ({hero_draw_cost} SUP) ›"
                            }
                        }
                    } else {
                        button {
                            class: "advance-button",
                            disabled: response.is_some() || upkeep_blocked,
                            onclick: move |_| table.advance(),
                            if upkeep.is_some() { "PAY UPKEEP ›" } else { "NEXT PHASE ›" }
                        }
                    }
                    if let Some(outcome) = outcome_note.clone() {
                        span { class: "winner-note", "{outcome.to_uppercase()}" }
                        if let Some(status) = report_status() {
                            span { class: "report-note", "{status}" }
                        }
                        if let Some((token, id)) = demo_ready() {
                            button {
                                class: "advance-button",
                                onclick: move |_| demo_nav.set(Some(DemoNav::Viewer(token.clone(), id))),
                                "WATCH REPLAY ›"
                            }
                        }
                    } else if idle && my_move {
                        span { class: "auto-advance-note", "NO ACTIONS · SKIPPING" }
                    }
                    if let Some(problem) = sync_problem() {
                        span { class: "rail-error", "{problem}" }
                    }
                }
                div {
                    class: "restart-control",
                    onmousedown: move |event| event.stop_propagation(),
                    ondoubleclick: move |event| event.stop_propagation(),
                    match confirm() {
                        Some(question) => rsx! {
                            span { class: "restart-question",
                                match question {
                                    Confirm::Restart => "DISCARD THIS GAME?",
                                    Confirm::Leave => "LEAVE THIS GAME?",
                                    Confirm::Forfeit => "GIVE UP THIS MATCH?",
                                }
                            }
                            button {
                                class: "restart-button restart-confirm",
                                onclick: {
                                    let online_match = online_match.clone();
                                    let client = client.clone();
                                    let mut restart_table = restart_table.clone();
                                    move |_| {
                                        confirm.set(None);
                                        match question {
                                            Confirm::Restart => restart_table(),
                                            Confirm::Leave => on_leave.call(None),
                                            Confirm::Forfeit => {
                                                let Some(online) = online_match.clone() else { return };
                                                let client = client.clone();
                                                spawn(async move {
                                                    match client.forfeit_match(&online.token, online.id).await {
                                                        Ok(info) => match_info.set(Some(info)),
                                                        Err(problem) => table.message.clone().set(Some(problem)),
                                                    }
                                                });
                                            }
                                        }
                                    }
                                },
                                match question {
                                    Confirm::Restart => "NEW GAME",
                                    Confirm::Leave => "TO LOBBY",
                                    Confirm::Forfeit => "FORFEIT",
                                }
                            }
                            button {
                                class: "restart-button",
                                onclick: move |_| confirm.set(None),
                                "KEEP PLAYING"
                            }
                        },
                        None => rsx! {
                            if online_match.is_none() {
                                button {
                                    class: "restart-button",
                                    title: "Start a new game with the same players and decks",
                                    onclick: {
                                        let mut restart_table = restart_table.clone();
                                        move |_| {
                                            if game_over { restart_table() } else { confirm.set(Some(Confirm::Restart)) }
                                        }
                                    },
                                    if game_over { "↻ REMATCH" } else { "↻ RESTART" }
                                }
                            } else if !game_over {
                                button {
                                    class: "restart-button",
                                    title: "Give the match to your opponent",
                                    onclick: move |_| confirm.set(Some(Confirm::Forfeit)),
                                    "⚑ FORFEIT"
                                }
                            }
                            button {
                                class: "restart-button",
                                title: if online_match.is_some() && !game_over {
                                    "Back to the lobby; the match stays open and you can resume it"
                                } else {
                                    "Back to the lobby to change players or decks"
                                },
                                onclick: move |_| {
                                    // Online, leaving loses nothing: the match can be resumed.
                                    if game_over || online_match.is_some() {
                                        on_leave.call(leave_summary.clone())
                                    } else {
                                        confirm.set(Some(Confirm::Leave))
                                    }
                                },
                                "⌂ LOBBY"
                            }
                        },
                    }
                }
                div {
                    class: "zoom-control",
                    onmousedown: move |event| event.stop_propagation(),
                    ondoubleclick: move |event| event.stop_propagation(),
                    button {
                        class: "zoom-button",
                        aria_label: "Zoom out",
                        onclick: move |_| zoom.set((zoom() - ZOOM_STEP).max(ZOOM_MIN)),
                        "−"
                    }
                    input {
                        r#type: "range",
                        aria_label: "Table zoom",
                        min: "{ZOOM_MIN}",
                        max: "{ZOOM_MAX}",
                        step: "{ZOOM_STEP}",
                        value: "{zoom_value}",
                        oninput: move |event| {
                            if let Ok(value) = event.value().parse::<i32>() {
                                zoom.set(value.clamp(ZOOM_MIN, ZOOM_MAX));
                            }
                        },
                    }
                    button {
                        class: "zoom-button",
                        aria_label: "Zoom in",
                        onclick: move |_| zoom.set((zoom() + ZOOM_STEP).min(ZOOM_MAX)),
                        "+"
                    }
                    button {
                        class: "zoom-readout",
                        title: "Reset zoom",
                        onclick: move |_| zoom.set(100),
                        "{zoom_value}%"
                    }
                }
            }
            section {
                class: "table-layout",
                aria_label: "Two-player game table",
                style: "--zoom: {zoom_value as f64 / 100.0};",
                FieldRow {
                    key: "{top}",
                    owner: top,
                    view: top_view,
                    name: top_name,
                    active: false,
                    held: held_now,
                    targets: targets.clone(),
                }
                div { class: "center-rail",
                    if let Some(response) = response.clone() {
                        span { class: "response-title",
                            "⚔ {response.attacker} → {response.target} · {response.strength} VS {response.defense} DEF"
                            if response.unblockable { " · UNBLOCKABLE" }
                            if response.taunted { " · TAUNTED" }
                        }
                        if my_move {
                            span { class: "response-prompt", "{names.of(response.defender)}, RESPOND:" }
                            for (action, label) in response.options.clone() {
                                button {
                                    class: "chip-button response-button",
                                    onclick: move |_| table.act(action),
                                    "{label}"
                                }
                            }
                            button {
                                class: "chip-button response-pass",
                                onclick: move |_| table.act(Action::PassResponse),
                                "LET IT HIT"
                            }
                        } else {
                            span { class: "response-prompt", "WAITING FOR {names.of(response.defender)} TO RESPOND…" }
                        }
                    } else if let Some(upkeep) = upkeep.clone() {
                        if my_move {
                            span { class: "upkeep-title",
                                "SUPPLY SHORT · OWED {upkeep.owed} / HAVE {upkeep.supply} — PICK WHO GOES WITHOUT:"
                            }
                            for (hero, name, cost, withheld) in upkeep.heroes.clone() {
                                button {
                                    class: if withheld { "chip-button upkeep-hero withheld" } else { "chip-button upkeep-hero" },
                                    title: if withheld { "Goes without supply this turn (shortage penalty)" } else { "Paid this turn" },
                                    onclick: move |_| table.act(Action::WithholdSupply { hero }),
                                    if withheld { "✕ {name} (WITHHELD)" } else { "{name} · {cost} SUP" }
                                }
                            }
                        } else {
                            span { class: "upkeep-title", "{names.of(active_player)} IS SHORT OF SUPPLY…" }
                        }
                    } else if let Some(hint) = hint.clone() {
                        span { class: "action-hint", "{hint}" }
                        if let Some((hero, slot, roles)) = placing.clone() {
                            for role in roles {
                                button {
                                    class: "chip-button role-button {role_class(role)}",
                                    onclick: move |_| table.act(Action::Summon { hero, role, slot }),
                                    "{role_label(role)}"
                                }
                            }
                        }
                        button { class: "chip-button", onclick: move |_| table.cancel(), "CANCEL (ESC)" }
                    }
                    if let Some(text) = message() {
                        span { class: "rail-error", "{text}" }
                    }
                    if response.is_none() && upkeep.is_none() && hint.is_none() && message().is_none() {
                        if let Some(note) = dice_note.clone() {
                            span { class: "dice-note", "{note}" }
                        } else {
                            div { class: "rail-line" }
                        }
                    }
                }
                FieldRow {
                    key: "{bottom}",
                    owner: bottom,
                    view: bottom_view,
                    name: bottom_name,
                    active: my_move && bottom == active_player,
                    held: held_now,
                    targets,
                }
            }
            Dock { hand, hero_hand, hidden: hand_hidden(), held: held_now }
            if let Some(hero) = inspected {
                HeroInspector { hero }
            }
            if let Some(card) = inspected_card {
                CardInspector { card }
            }
            if let Some((card, heroes)) = searching.clone() {
                SearchHeroPicker { owner: active_player, card, heroes }
            }
        }
    }
}

/// This computer's rules data fingerprint for the current card set; online
/// opponents must match it.
fn local_data_version() -> u64 {
    set_data_version(CardSet::CURRENT)
}

/// The fingerprint of this build's files for a card set.
fn set_data_version(set: CardSet) -> u64 {
    CardSet::fingerprint(&read_data(set.cards_file()), &read_data(set.abilities_file()))
}

/// The card set a match was dealt with (legacy for one from before sets).
fn recorded_set(info: &MatchInfo) -> CardSet {
    CardSet::from_id(&info.card_set)
}

/// Whether this build replays the match exactly as it was played.
fn replays_exactly(info: &MatchInfo) -> bool {
    let set = recorded_set(info);
    set.replays_exactly(info.data_version, set_data_version(set))
}

/// A card set's bundled preset decks, exempt from the per-card copy limit —
/// they're curated content, not a player's own build.
fn bundled_presets(set: CardSet) -> Vec<DeckList> {
    decks_from_yaml(&read_data(set.decks_file())).unwrap_or_default()
}

/// Cards in `deck` over their copy limit under a card set's data, or none
/// if it matches one of that set's built-in presets.
fn deck_legality_problems(set: CardSet, deck: &DeckList) -> Vec<gemknight_api::LimitViolation> {
    if bundled_presets(set).contains(deck) {
        return Vec::new();
    }
    match catalog_from_yaml(&read_data(set.cards_file())) {
        Ok(catalog) => deck_limit_violations(&catalog, deck),
        Err(_) => Vec::new(),
    }
}

/// `YYYY-MM-DD HH:MM UTC`, for a unix timestamp. No date-formatting crate is
/// in use elsewhere in the project, so this is small, manual UTC calendar
/// math rather than a new dependency for one label.
fn format_timestamp(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let time_of_day = secs.rem_euclid(86_400);
    let (hour, minute) = (time_of_day / 3600, (time_of_day % 3600) / 60);

    // Howard Hinnant's days-from-civil algorithm, run in reverse.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// Data files as the server holds them, by file name; see
/// [`apply_game_data`].
static SERVER_DATA: std::sync::RwLock<Vec<(String, String)>> = std::sync::RwLock::new(Vec::new());

/// Plays with the server's card sets and rules from now on. A set this build
/// doesn't know or can't read is left on the bundled copy.
fn apply_game_data(data: gemknight_api::GameData) {
    let mut files = Vec::new();
    for entry in data.card_sets {
        let set = CardSet::from_id(&entry.id);
        if set.id() != entry.id || catalog_from_yaml(&entry.cards).is_err() {
            continue;
        }
        files.push((set.cards_file().to_string(), entry.cards));
        files.push((set.decks_file().to_string(), entry.decks));
        if set == CardSet::CURRENT {
            files.push((set.abilities_file().to_string(), entry.abilities));
        }
    }
    if Ruleset::parse_all(&data.rules).is_ok() {
        files.push(("rules.yaml".to_string(), data.rules));
    }
    if let Ok(mut stored) = SERVER_DATA.write() {
        *stored = files;
    }
}

/// A data file: the server's copy if it sent one, else this build's.
fn read_data(file: &str) -> String {
    let server = SERVER_DATA.read().ok().and_then(|files| {
        files
            .iter()
            .find(|(name, _)| name == file)
            .map(|(_, content)| content.clone())
    });
    server.unwrap_or_else(|| bundled_data(file))
}

/// Every ruleset version known to this table.
fn rulesets() -> Vec<Ruleset> {
    Ruleset::parse_all(&read_data("rules.yaml")).unwrap_or_default()
}

/// Why `deck` can't be dealt with today's cards, if it holds retired ones.
fn retired_card_problem(deck: &DeckList) -> Option<String> {
    let catalog = |set: CardSet| catalog_from_yaml(&read_data(set.cards_file())).ok();
    let older: Vec<_> = CardSet::ALL.into_iter().rev().filter_map(catalog).collect();
    let names: Vec<String> = retired_cards(deck, &catalog(CardSet::CURRENT)?, &older)
        .into_iter()
        .map(|(name, count)| format!("{name} ×{count}"))
        .collect();
    (!names.is_empty()).then(|| {
        format!(
            "{}: {} no longer in the game. Open the deck in the deck builder and replace them.",
            deck.name,
            names.join(", ")
        )
    })
}

/// Desktop reads the repository's `data/` at run time, so YAML edits apply
/// without a rebuild.
#[cfg(feature = "desktop")]
fn bundled_data(file: &str) -> String {
    let path = format!("{}/data/{file}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("could not read {path}: {error}"))
}

/// The browser has no file system, so the web build compiles `data/` in.
#[cfg(feature = "web")]
fn bundled_data(file: &str) -> String {
    match file {
        "cards.yaml" => include_str!("../data/cards.yaml"),
        "decks.yaml" => include_str!("../data/decks.yaml"),
        "cards_v14.yaml" => include_str!("../data/cards_v14.yaml"),
        "decks_v14.yaml" => include_str!("../data/decks_v14.yaml"),
        "rules.yaml" => include_str!("../data/rules.yaml"),
        "cards_v10.yaml" => include_str!("../data/cards_v10.yaml"),
        "decks_v10.yaml" => include_str!("../data/decks_v10.yaml"),
        "cards_legacy.yaml" => include_str!("../data/cards_legacy.yaml"),
        "decks_legacy.yaml" => include_str!("../data/decks_legacy.yaml"),
        "abilities.yaml" => include_str!("../data/abilities.yaml"),
        _ => panic!("no bundled data file {file}"),
    }
    .to_string()
}

/// Waits without blocking, on either platform.
async fn sleep(duration: Duration) {
    #[cfg(feature = "desktop")]
    tokio::time::sleep(duration).await;
    #[cfg(feature = "web")]
    gloo_timers::future::sleep(duration).await;
}

/// Deals a game for the chosen decks, or says why the decks don't work.
fn new_game(setup: &MatchSetup) -> Result<Game, String> {
    let mut decks = setup.decks.clone();
    // The bot plays whatever deck it is given, even one holding cards that
    // are no longer in the game: those are left out rather than refused.
    if let Some(bot) = setup.bot
        && let Ok(catalog) = catalog_from_yaml(&read_data(CardSet::CURRENT.cards_file()))
    {
        decks[bot].card_ids.retain(|id| {
            catalog.mixed_cards.iter().any(|card| card.catalog_id == *id)
        });
    }
    if let Some((_, problem)) = decks
        .iter()
        .enumerate()
        .filter(|(seat, _)| setup.bot != Some(*seat))
        .find_map(|(seat, deck)| retired_card_problem(deck).map(|problem| (seat, problem)))
    {
        return Err(problem);
    }
    let config = GameConfig::with_rules(
        Ruleset::find(&rulesets(), setup.rules_version),
        setup.seed,
    );
    let set = CardSet::CURRENT;
    let mut game = Game::from_decks(&read_data(set.cards_file()), decks, config)
        .map_err(|error| format!("Those decks can't be played: {error}"))?;
    game.load_hero_abilities_str(&read_data(set.abilities_file()))
        .map_err(|error| format!("Hero abilities failed to load: {error}"))?;
    Ok(game)
}

// ---------------------------------------------------------------------------
// Demo viewer
// ---------------------------------------------------------------------------

/// Auto-play speeds offered in the demo viewer: (milliseconds per move, label).
const DEMO_SPEEDS: [(u64, &str); 4] = [(1500, "0.5×"), (700, "1×"), (350, "2×"), (150, "4×")];

/// Hosts either the demo list or, once one is picked, its viewer.
#[component]
fn DemoScreen(nav: DemoNav, on_close: EventHandler<()>) -> Element {
    let token = match &nav {
        DemoNav::List(token) | DemoNav::Viewer(token, _) => token.clone(),
    };
    let mut selected = use_signal(|| match nav {
        DemoNav::Viewer(_, id) => Some(id),
        DemoNav::List(_) => None,
    });

    rsx! {
        main { class: "page-shell",
            TopBar { div { class: "topbar-spacer" } }
            if let Some(id) = selected() {
                DemoViewer {
                    key: "{id}",
                    token: token.clone(),
                    id,
                    on_back: move |_| selected.set(None),
                }
            } else {
                DemoList {
                    token: token.clone(),
                    on_open: move |id| selected.set(Some(id)),
                    on_close,
                }
            }
        }
    }
}

/// A logged-in seat's finished matches, newest first; click one to watch it.
#[component]
fn DemoList(token: String, on_open: EventHandler<MatchId>, on_close: EventHandler<()>) -> Element {
    let client = use_context::<Client>();
    let mut demos = use_signal(|| None::<Result<Vec<MatchInfo>, String>>);
    let mut info_open = use_signal(|| None::<MatchId>);
    use_future(move || {
        let client = client.clone();
        let token = token.clone();
        async move {
            demos.set(Some(client.demos(&token).await));
        }
    });

    rsx! {
        section { class: "lobby",
            div { class: "lobby-intro",
                h1 { "DEMOS" }
                p { "Finished matches you played, hot-seat or online." }
            }
            button { class: "seat-button seat-secondary", onclick: move |_| on_close.call(()), "‹ CLOSE" }
            match demos() {
                None => rsx! { p { class: "lobby-note", "Loading…" } },
                Some(Err(problem)) => rsx! { p { class: "lobby-error", "{problem}" } },
                Some(Ok(list)) if list.is_empty() => rsx! {
                    p { class: "lobby-note", "No finished matches yet." }
                },
                Some(Ok(list)) => rsx! {
                    div { class: "demo-list",
                        for info in list {
                            {
                                let id = info.id;
                                let opponent = info.players[1 - info.your_seat].clone().unwrap_or_else(|| "?".into());
                                let you = info.players[info.your_seat].clone().unwrap_or_else(|| "?".into());
                                let outcome = match info.winner {
                                    Some(seat) if seat == info.your_seat => "WON",
                                    Some(_) => "LOST",
                                    None => "?",
                                };
                                let stale = !replays_exactly(&info);
                                let set = recorded_set(&info);
                                let showing_info = info_open() == Some(id);
                                rsx! {
                                    div { key: "{id}", class: "demo-list-entry",
                                        div { class: "demo-list-row",
                                            button {
                                                class: "demo-list-open",
                                                onclick: move |_| on_open.call(id),
                                                span { "{you} vs {opponent}" }
                                                span { class: "demo-list-outcome",
                                                    "{outcome}"
                                                    if info.forfeit { " · FORFEIT" }
                                                    if set != CardSet::CURRENT { " · {set.id().to_uppercase()}" }
                                                    if stale { " ⚠" }
                                                }
                                            }
                                            button {
                                                class: "demo-list-info-button",
                                                title: "Preview decks and date",
                                                onclick: move |_| {
                                                    info_open.set(if showing_info { None } else { Some(id) });
                                                },
                                                "ⓘ"
                                            }
                                        }
                                        if showing_info {
                                            DemoInfoPanel { info: info.clone() }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

/// The small preview a demo-list row's "ⓘ" button opens: when the match was
/// played, and each side's deck.
#[component]
fn DemoInfoPanel(info: MatchInfo) -> Element {
    rsx! {
        div { class: "demo-info-panel",
            p { class: "demo-info-date", "Played {format_timestamp(info.finished_at)}" }
            p { class: "demo-info-date",
                "{recorded_set(&info).label()}"
                if !info.game_version.is_empty() { " · game v{info.game_version}" }
            }
            div { class: "demo-info-decks",
                for (name, deck) in info.players.iter().zip(info.decks.iter()) {
                    {
                        let player = name.clone().unwrap_or_else(|| "?".into());
                        match deck {
                            Some(deck) => rsx! {
                                div { class: "demo-info-deck",
                                    strong { "{player}: {deck.name}" }
                                    span {
                                        " — {deck.hero_ids.len()} heroes · {deck.special_hero_ids.len()} special · {deck.card_ids.len()} cards"
                                    }
                                }
                            },
                            None => rsx! {
                                div { class: "demo-info-deck", strong { "{player}: ?" } }
                            },
                        }
                    }
                }
            }
        }
    }
}

/// Fetches one match's full move log, then hands it to [`DemoPlayer`].
#[component]
fn DemoViewer(token: String, id: MatchId, on_back: EventHandler<()>) -> Element {
    let client = use_context::<Client>();
    let mut loaded = use_signal(|| None::<Result<MatchUpdate<Move>, String>>);
    use_future(move || {
        let client = client.clone();
        let token = token.clone();
        async move {
            loaded.set(Some(client.match_update(&token, id, 0).await));
        }
    });

    match loaded() {
        None => rsx! { p { class: "lobby-note", "Loading…" } },
        Some(Err(problem)) => rsx! {
            p { class: "lobby-error", "{problem}" }
            button { class: "seat-button seat-secondary", onclick: move |_| on_back.call(()), "‹ BACK" }
        },
        Some(Ok(update)) => rsx! { DemoPlayer { update, on_back } },
    }
}

/// Replays a match's move log against a freshly dealt game, with transport
/// controls: play/pause, step, speed, and a scrubber.
#[component]
fn DemoPlayer(update: MatchUpdate<Move>, on_back: EventHandler<()>) -> Element {
    let info = update.info;
    let moves = update.moves;
    let total = moves.len();
    let Some(decks) = info.decks[0].clone().zip(info.decks[1].clone()) else {
        return rsx! {
            p { class: "lobby-error", "This match never started; nothing to replay." }
            button { class: "seat-button seat-secondary", onclick: move |_| on_back.call(()), "‹ BACK" }
        };
    };
    let names = [
        info.players[0].clone().unwrap_or_else(|| "?".into()),
        info.players[1].clone().unwrap_or_else(|| "?".into()),
    ];
    let seed = info.seed;
    let moves_for_replay = moves.clone();
    let mut step = use_signal(|| 0usize);
    let mut playing = use_signal(|| false);
    let mut speed_ms = use_signal(|| 700u64);
    let pile_open = use_signal(|| None::<(PlayerId, PileKind)>);
    let inspected_hero = use_signal(|| None::<(PlayerId, HeroId)>);
    let inspected_card = use_signal(|| None::<(PlayerId, MixedCard)>);

    // Rebuilt against the cards it was dealt with, not today's.
    let card_set = recorded_set(&info);
    let stale_data = !replays_exactly(&info);
    let legality = [
        deck_legality_problems(card_set, &decks.0),
        deck_legality_problems(card_set, &decks.1),
    ];
    let outcome = info.winner.map(|winner| match info.forfeit {
        true => format!("{} forfeited · {} wins", names[1 - winner], names[winner]),
        false => format!("{} wins", names[winner]),
    });

    // Recomputed from scratch whenever `step` changes: simpler than
    // incremental undo, and cheap enough for a turn-based card game. Stops
    // at the first move the current rules no longer accept, rather than
    // silently drifting away from what was actually played.
    let mut diverged_at = None;
    let game = {
        let config = GameConfig::with_rules(
            Ruleset::find(&rulesets(), info.rules_version),
            Some(seed),
        );
        let mut game = Game::from_decks(&read_data(card_set.cards_file()), [decks.0.clone(), decks.1.clone()], config)
            .expect("a stored demo's decks should still build");
        let _ = game.load_hero_abilities_str(&read_data(card_set.abilities_file()));
        for (index, entry) in moves_for_replay.iter().take(step()).enumerate() {
            if let Err(error) = game.apply_move(entry.seat, entry.mv) {
                diverged_at.get_or_insert((index, format!("{error:?}")));
                break;
            }
        }
        game
    };

    // Auto-play: advance one step after a speed-dependent delay, as long as
    // playback hasn't been paused or run off the end in the meantime.
    use_effect(move || {
        if !playing() {
            return;
        }
        if step() >= total {
            playing.set(false);
            return;
        }
        let delay = speed_ms();
        spawn(async move {
            sleep(Duration::from_millis(delay)).await;
            if *playing.peek() && *step.peek() < total {
                step += 1;
            }
        });
    });

    let ctx = ViewCtx::new(&game, None);
    let view0 = player_view(&game, 0, &ctx);
    let view1 = player_view(&game, 1, &ctx);
    let phase_text = format!("{:?}", game.phase());
    let turn = game.turn();

    rsx! {
        div { class: "demo-viewer",
            if let Some(outcome) = &outcome {
                p { class: "demo-outcome", "{outcome}" }
            }
            if card_set != CardSet::CURRENT {
                p { class: "demo-note", "{card_set.label()}: replayed with the cards this match was played with." }
            }
            if stale_data {
                p { class: "demo-warning",
                    "⚠ Recorded with a different version of the game's data — the replay may not match what was actually played."
                }
            }
            if let Some((index, error)) = &diverged_at {
                p { class: "demo-warning",
                    "⚠ Replay diverged at move {index + 1}: the current rules no longer accept it ({error}). Later moves aren't shown."
                }
            }
            for (seat, violations) in legality.iter().enumerate() {
                if !violations.is_empty() {
                    p { class: "demo-warning",
                        "⚠ {names[seat]}'s deck isn't legal under the current limits: "
                        for violation in violations.iter() {
                            {
                                let noun = match violation.kind {
                                    gemknight_api::LimitKind::Card => "card",
                                    gemknight_api::LimitKind::Hero => "hero",
                                    gemknight_api::LimitKind::SpecialHero => "special hero",
                                };
                                rsx! { "{noun} {violation.id} ×{violation.count} (max {violation.allowed}) " }
                            }
                        }
                    }
                }
            }
            div { class: "demo-controls",
                button { class: "seat-button seat-secondary", onclick: move |_| on_back.call(()), "‹ BACK" }
                button {
                    class: "advance-button",
                    disabled: step() == 0,
                    onclick: move |_| {
                        playing.set(false);
                        step.set(step().saturating_sub(1));
                    },
                    "⏮ STEP"
                }
                button {
                    class: "advance-button",
                    disabled: total == 0,
                    onclick: move |_| playing.set(!playing()),
                    if playing() { "⏸ PAUSE" } else { "▶ PLAY" }
                }
                button {
                    class: "advance-button",
                    disabled: step() >= total,
                    onclick: move |_| {
                        playing.set(false);
                        step.set((step() + 1).min(total));
                    },
                    "STEP ⏭"
                }
                dropdown::Dropdown {
                    class: "demo-speed",
                    value: speed_ms().to_string(),
                    options: DEMO_SPEEDS
                        .iter()
                        .map(|(ms, label)| (ms.to_string(), label.to_string()))
                        .collect::<Vec<_>>(),
                    on_change: move |value: String| {
                        if let Ok(ms) = value.parse() {
                            speed_ms.set(ms);
                        }
                    },
                }
                input {
                    class: "demo-scrub",
                    r#type: "range",
                    min: "0",
                    max: "{total}",
                    value: "{step}",
                    oninput: move |event| {
                        playing.set(false);
                        if let Ok(value) = event.value().parse() {
                            step.set(value);
                        }
                    },
                }
                span { class: "demo-step-count", "MOVE {step()} / {total} · TURN {turn} · {phase_text}" }
            }
            div { class: "demo-board",
                DemoSide { owner: 0, name: names[0].clone(), view: view0, pile_open, inspected_hero, inspected_card }
                DemoSide { owner: 1, name: names[1].clone(), view: view1, pile_open, inspected_hero, inspected_card }
            }
            div { class: "demo-log",
                for (index, entry) in moves.iter().enumerate() {
                    button {
                        key: "{index}",
                        class: if index < step() { "demo-move done" } else { "demo-move" },
                        onclick: move |_| {
                            playing.set(false);
                            step.set(index + 1);
                        },
                        "{index + 1}. {names[entry.seat.min(1)]}: {entry.mv:?}"
                    }
                }
            }
            if let Some((owner, hero)) = inspected_hero() {
                if let Some(view) = hero_view(&game, owner, hero, &ctx) {
                    HeroInspector { hero: view }
                }
            }
            if let Some((owner, card)) = inspected_card() {
                CardInspector {
                    card: CardView {
                        effect: card_effect_text(&card.kind, |id| game.hero_definition(owner, id).map(|d| d.name)),
                        owners: card_owners(&card.kind, |id| game.hero_definition(owner, id).map(|d| d.name)),
                        playable: false,
                        instant: None,
                        card,
                    },
                }
            }
        }
    }
}

/// One side of the demo board: supply, frontline, support and the same
/// openable piles the live board uses. Read-only — no held state, no
/// click-to-act — but a finished match's piles are all fully revealed (not
/// split into owner-private/public like live play, since there's no fairness
/// to protect in a replay).
#[component]
fn DemoSide(
    owner: PlayerId,
    name: String,
    view: PlayerView,
    mut pile_open: Signal<Option<(PlayerId, PileKind)>>,
    mut inspected_hero: Signal<Option<(PlayerId, HeroId)>>,
    mut inspected_card: Signal<Option<(PlayerId, MixedCard)>>,
) -> Element {
    let is_open = |kind: PileKind| *pile_open.read() == Some((owner, kind));
    let mut toggle = move |kind: PileKind| {
        let next = if *pile_open.peek() == Some((owner, kind)) {
            None
        } else {
            Some((owner, kind))
        };
        pile_open.set(next);
    };
    let select = move |item: PileItem| match item {
        PileItem::Hero(hero) => inspected_hero.set(Some((owner, hero.id))),
        PileItem::Card(card) => inspected_card.set(Some((owner, card))),
    };

    rsx! {
        div { class: "demo-side",
            h3 { "{name}" }
            p { class: "demo-supply", "SUPPLY {view.supply}" }
            div { class: "demo-zone",
                span { class: "demo-zone-label", "FRONTLINE" }
                div { class: "demo-zone-row",
                    for slot in &view.frontline {
                        match slot {
                            Some(hero) => rsx! { DemoHero { hero: hero.clone() } },
                            None => rsx! { span { class: "demo-empty-slot", "—" } },
                        }
                    }
                }
            }
            if !view.support.is_empty() {
                div { class: "demo-zone",
                    span { class: "demo-zone-label", "SUPPORT" }
                    div { class: "demo-zone-row",
                        for hero in &view.support {
                            DemoHero { hero: hero.clone() }
                        }
                    }
                }
            }
            if let Some(commander) = &view.commander {
                div { class: "demo-zone",
                    span { class: "demo-zone-label", "COMMANDER (WAITING)" }
                    DemoHero { hero: commander.clone() }
                }
            }
            p { class: "demo-counts", "Hand {view.hand.len()} · Hero hand {view.hero_hand.len()}" }
            div { class: "demo-piles",
                Pile {
                    owner, label: "SPECIAL", pile: view.specials, revealed: true,
                    open: is_open(PileKind::Specials),
                    on_toggle: move |_| toggle(PileKind::Specials),
                    on_select: select,
                }
                Pile {
                    owner, label: "HERO DECK", pile: view.hero_deck, revealed: true,
                    open: is_open(PileKind::HeroDeck),
                    on_toggle: move |_| toggle(PileKind::HeroDeck),
                    on_select: select,
                }
                Pile {
                    owner, label: "DECK", pile: view.mixed_deck, revealed: true,
                    open: is_open(PileKind::MixedDeck),
                    on_toggle: move |_| toggle(PileKind::MixedDeck),
                    on_select: select,
                }
                Pile {
                    owner, label: "PURGATORY", pile: view.purgatory, revealed: true,
                    open: is_open(PileKind::Purgatory),
                    on_toggle: move |_| toggle(PileKind::Purgatory),
                    on_select: select,
                }
            }
        }
    }
}

#[component]
fn DemoHero(hero: HeroView) -> Element {
    let status = match hero.status {
        Some(HeroStatus::Down) | Some(HeroStatus::DownUntilPreparation) => " · DOWN",
        Some(HeroStatus::Purged) => " · PURGED",
        _ => "",
    };
    rsx! {
        div { class: "demo-hero",
            span { class: "demo-hero-name", "{hero.definition.name}{status}" }
            span { class: "demo-hero-stats", "{hero.attack}/{hero.defense}" }
        }
    }
}

// ---------------------------------------------------------------------------
// View models
// ---------------------------------------------------------------------------

/// Table-wide facts every hero view needs, computed once per render.
struct ViewCtx {
    pending: Option<AttackView>,
    /// Defenders that may taunt the pending attack.
    taunters: Vec<HeroId>,
}

impl ViewCtx {
    /// `viewer`: the seat this computer plays online (`None` in hot-seat).
    fn new(game: &Game, viewer: Option<PlayerId>) -> Self {
        let pending = game.pending_attack();
        let defending_here =
            pending.is_some_and(|attack| viewer.is_none_or(|seat| seat == attack.defender));
        let taunters = if defending_here {
            game.response_options()
                .into_iter()
                .filter_map(|action| match action {
                    Action::Taunt { hero } => Some(hero),
                    _ => None,
                })
                .collect()
        } else {
            Vec::new()
        };
        Self { pending, taunters }
    }
}

#[derive(Clone, PartialEq)]
struct AbilityView {
    /// Position in the hero's ability list, as used by the action.
    index: usize,
    name: String,
    kind: String,
    genome_cost: u8,
    /// The description as players read it.
    text: String,
    reaction: bool,
    on_field: bool,
    used: bool,
    usable: bool,
    needs_target: bool,
}

impl AbilityView {
    /// CSS state class and short label.
    fn state(&self) -> (&'static str, &'static str) {
        if !self.on_field {
            ("blocked", "NOT ON FIELD")
        } else if self.used {
            ("spent", "USED")
        } else if self.reaction {
            ("armed", "AUTO REACTION")
        } else if self.usable {
            ("ready", if self.needs_target { "USE ›" } else { "USE" })
        } else {
            ("blocked", "UNAVAILABLE")
        }
    }

    fn trigger_text(&self) -> &'static str {
        if self.reaction {
            "Reaction · fires on its own, once per round"
        } else {
            "Activated · once per turn, main or combat phase"
        }
    }
}

fn ability_views(game: &Game, player: PlayerId, definition: &HeroDefinition) -> Vec<AbilityView> {
    let on_field = game.hero_status(player, definition.id).is_some();
    let list = game.hero_ability_list(player, definition.id);
    definition
        .abilities
        .iter()
        .enumerate()
        .filter_map(|(index, id)| {
            let ability = game.hero_ability(id)?;
            Some(AbilityView {
                index,
                name: ability.name.clone(),
                kind: ability.kind.clone().unwrap_or_default(),
                genome_cost: ability.genome_cost,
                text: ability.text(&definition.name),
                reaction: matches!(ability.trigger, Trigger::Reaction(_)),
                on_field,
                used: list
                    .iter()
                    .any(|(listed, unused)| listed.id == *id && !unused),
                usable: on_field && game.can_use_hero_ability(player, definition.id, index),
                needs_target: ability.chosen_target().is_some(),
            })
        })
        .collect()
}

#[derive(Clone, PartialEq)]
struct HeroView {
    owner: PlayerId,
    commander: bool,
    definition: HeroDefinition,
    portrait: String,
    role: Option<Role>,
    status: Option<HeroStatus>,
    genome: Option<u8>,
    attack: u16,
    defense: u16,
    equipment: Option<String>,
    can_attack: bool,
    /// Roles this hero can legally switch to right now.
    role_options: Vec<Role>,
    abilities: Vec<AbilityView>,
    flags: HeroFlags,
    /// The pending attack is aimed at this hero.
    under_attack: bool,
    /// This defender may taunt the pending attack.
    taunt_ready: bool,
    /// `HeroTrait::SearchEquipmentPerTurn`'s fetchable equipment cards, by
    /// catalog id and name; `None` if the hero lacks the trait, `Some([])`
    /// if it's already used this turn or none remain.
    search_equipment: Option<Vec<(CardId, String)>>,
    /// The once-a-turn power's button label, and whether it can be used;
    /// `None` if the hero has none.
    power: Option<(&'static str, bool)>,
}

#[derive(Clone, PartialEq)]
struct HandHeroView {
    definition: HeroDefinition,
    portrait: String,
    /// Roles this hero can legally be summoned into right now.
    summon_roles: Vec<Role>,
}

#[derive(Clone, PartialEq)]
struct CardView {
    card: MixedCard,
    /// What the engine does with the card.
    effect: String,
    /// Heroes the card is limited to, if any.
    owners: Option<String>,
    playable: bool,
    /// Set when the card needs no choices and can be played straight away.
    instant: Option<Action>,
}

#[derive(Clone, PartialEq)]
struct PlayerView {
    /// The commander while it waits off the field.
    commander: Option<HeroView>,
    commander_deployable: bool,
    /// Frontline slots, left to right.
    frontline: Vec<Option<HeroView>>,
    support: Vec<HeroView>,
    hero_hand: Vec<HandHeroView>,
    hand: Vec<CardView>,
    supply: u16,
    /// Private piles: contents are only shown, and openable, for the
    /// owner's own view (see [`Pile`]). Sorted by name, since the real
    /// order stays hidden.
    specials: PileView,
    hero_deck: PileView,
    mixed_deck: PileView,
    /// The Purgatórium is public: both players can see what's in it.
    purgatory: PileView,
}

/// Which of a player's piles a [`Pile`]/[`PileViewer`] shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PileKind {
    Specials,
    HeroDeck,
    MixedDeck,
    Purgatory,
}

/// A hero or card sitting in a pile, grid-worthy.
#[derive(Clone, PartialEq)]
enum PileItem {
    Hero(HeroDefinition),
    Card(MixedCard),
}

impl PileItem {
    fn name(&self) -> &str {
        match self {
            PileItem::Hero(hero) => &hero.name,
            PileItem::Card(card) => &card.name,
        }
    }

    /// A stable identity for list keys: the hero id, or the card's catalog
    /// id (shared by every copy of it).
    fn id(&self) -> u32 {
        match self {
            PileItem::Hero(hero) => hero.id,
            PileItem::Card(card) => card.catalog_id,
        }
    }
}

/// One distinct hero/card in a pile, with how many copies of it are there.
#[derive(Clone, PartialEq)]
struct PileEntry {
    item: PileItem,
    count: usize,
}

/// A pile of cards or heroes nobody plays from directly: a grid of distinct
/// entries (each with a ×N count), revealed to whoever may see them. The
/// real order stays hidden — entries are sorted by name.
#[derive(Clone, PartialEq, Default)]
struct PileView {
    entries: Vec<PileEntry>,
}

impl PileView {
    fn count(&self) -> usize {
        self.entries.iter().map(|entry| entry.count).sum()
    }
}

fn hero_pile_view(heroes: Vec<HeroDefinition>) -> PileView {
    let mut counts: HashMap<HeroId, (HeroDefinition, usize)> = HashMap::new();
    for hero in heroes {
        let id = hero.id;
        counts.entry(id).or_insert_with(|| (hero, 0)).1 += 1;
    }
    let mut entries: Vec<PileEntry> = counts
        .into_values()
        .map(|(hero, count)| PileEntry {
            item: PileItem::Hero(hero),
            count,
        })
        .collect();
    entries.sort_by(|a, b| a.item.name().cmp(b.item.name()));
    PileView { entries }
}

/// Groups by `catalog_id`, since the mixed deck gives every physical copy
/// of a card its own instance id.
fn card_pile_view(cards: Vec<MixedCard>) -> PileView {
    let mut counts: HashMap<CardId, (MixedCard, usize)> = HashMap::new();
    for card in cards {
        let id = card.catalog_id;
        counts.entry(id).or_insert_with(|| (card, 0)).1 += 1;
    }
    let mut entries: Vec<PileEntry> = counts
        .into_values()
        .map(|(card, count)| PileEntry {
            item: PileItem::Card(card),
            count,
        })
        .collect();
    entries.sort_by(|a, b| a.item.name().cmp(b.item.name()));
    PileView { entries }
}

/// The pending attack, as the defender's response bar shows it.
#[derive(Clone, PartialEq)]
struct ResponseView {
    defender: PlayerId,
    attacker: String,
    target: String,
    strength: u16,
    defense: u16,
    unblockable: bool,
    taunted: bool,
    options: Vec<(Action, String)>,
}

fn response_view(game: &Game, attack: AttackView) -> ResponseView {
    let name = |player: PlayerId, hero: HeroId| {
        game.hero_definition(player, hero)
            .map(|definition| definition.name)
            .unwrap_or_default()
    };
    let defender = attack.defender;
    let hand = game.hand_cards(defender).unwrap_or_default();
    let card_name = |id: CardId| {
        hand.iter()
            .find(|card| card.id == id)
            .map(|card| card.name.clone())
            .unwrap_or_default()
    };
    let options = game
        .response_options()
        .into_iter()
        .map(|action| {
            let label = match action {
                Action::Taunt { hero } => format!("🛡 TAUNT · {}", name(defender, hero)),
                Action::PlayAbility { card, source, .. } => {
                    format!("✧ {} · {}", card_name(card), name(defender, source))
                }
                Action::PlayItem { card, .. } => format!("◇ {}", card_name(card)),
                other => format!("{other:?}"),
            };
            (action, label)
        })
        .collect();
    ResponseView {
        defender,
        attacker: name(attack.attacker_player, attack.attacker),
        target: name(defender, attack.target),
        strength: attack.strength,
        defense: game.hero_defense(defender, attack.target).unwrap_or(0),
        unblockable: attack.unblockable,
        taunted: attack.taunted,
        options,
    }
}

/// The supply-shortage choice: frontline heroes with upkeep, and whether
/// each is currently withheld.
#[derive(Clone, PartialEq)]
struct UpkeepPanel {
    owed: u16,
    supply: u16,
    heroes: Vec<(HeroId, String, u8, bool)>,
}

fn upkeep_panel(game: &Game, player: PlayerId) -> Option<UpkeepPanel> {
    let upkeep = game.upkeep(player)?;
    let heroes = game
        .field(player)?
        .into_iter()
        .filter(|(_, role, status)| role.is_frontline() && *status != HeroStatus::Purged)
        .filter_map(|(id, _, _)| {
            let definition = game.hero_definition(player, id)?;
            (definition.upkeep_cost > 0).then(|| {
                (
                    id,
                    definition.name,
                    definition.upkeep_cost,
                    upkeep.withheld.contains(&id),
                )
            })
        })
        .collect();
    Some(UpkeepPanel {
        owed: upkeep.owed,
        supply: upkeep.supply,
        heroes,
    })
}

fn hero_view(game: &Game, player: PlayerId, hero: HeroId, ctx: &ViewCtx) -> Option<HeroView> {
    let definition = game.hero_definition(player, hero)?;
    let role = game.hero_role(player, hero);
    let role_options = definition
        .roles
        .iter()
        .copied()
        .filter(|&role| {
            game.can_perform(
                player,
                Action::ChangeRole {
                    hero,
                    role,
                    slot: None,
                },
            )
        })
        .collect();
    let defending = ctx.pending.is_some_and(|attack| attack.defender == player);
    let search_equipment = definition
        .has_trait(|t| matches!(t, HeroTrait::SearchEquipmentPerTurn))
        .then(|| {
            if game.can_search_equipment(player, hero) {
                game.mixed_deck(player)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|card| matches!(card.kind, MixedCardKind::Equipment { .. }))
                    .map(|card| (card.catalog_id, card.name))
                    .collect()
            } else {
                Vec::new()
            }
        });
    Some(HeroView {
        owner: player,
        commander: game.commander_id(player) == Some(hero),
        abilities: ability_views(game, player, &definition),
        portrait: portrait_uri(player, hero),
        status: game.hero_status(player, hero),
        genome: game.hero_genome(player, hero),
        attack: game
            .hero_attack(player, hero)
            .unwrap_or(definition.attack as u16),
        defense: game
            .hero_defense(player, hero)
            .unwrap_or(definition.defense as u16),
        equipment: game.hero_equipment(player, hero).map(|card| card.name),
        can_attack: role.is_some() && game.can_hero_attack(player, hero),
        role_options,
        role,
        flags: game.hero_flags(player, hero).unwrap_or(HeroFlags {
            taunt: definition.taunt,
            ..HeroFlags::default()
        }),
        under_attack: defending && ctx.pending.is_some_and(|attack| attack.target == hero),
        taunt_ready: defending && ctx.taunters.contains(&hero),
        search_equipment,
        power: definition.traits.iter().find_map(|t| {
            let label = match t {
                HeroTrait::DisableEnemyPerTurn => "❄ HOLD ENEMY",
                HeroTrait::DownEnemyPerTurn => "⤓ DOWN ENEMY",
                _ => return None,
            };
            Some((label, role.is_some() && game.can_use_hero_power(player, hero)))
        }),
        definition,
    })
}

fn player_view(game: &Game, player: PlayerId, ctx: &ViewCtx) -> PlayerView {
    let commander_id = game.commander_id(player).unwrap_or_default();
    let mut frontline: Vec<Option<HeroView>> = vec![None; ZONE_CAPACITY];
    let mut support = Vec::new();
    for (id, role, _) in game.field(player).unwrap_or_default() {
        let Some(view) = hero_view(game, player, id, ctx) else {
            continue;
        };
        match view.flags.slot {
            Some(slot) if role.is_frontline() && slot < ZONE_CAPACITY => frontline[slot] = Some(view),
            _ => support.push(view),
        }
    }
    support.sort_by_key(|hero| hero.definition.id);
    let hand_hero_view = |definition: HeroDefinition| HandHeroView {
        portrait: portrait_uri(player, definition.id),
        summon_roles: summon_roles(game, player, definition.id, None),
        definition,
    };
    let hero_hand = game
        .hero_hand(player)
        .unwrap_or_default()
        .into_iter()
        .map(hand_hero_view)
        .collect();
    let playable = game.playable_cards(player);
    let hand = game
        .hand_cards(player)
        .unwrap_or_default()
        .into_iter()
        .map(|card| {
            let discard = Action::DiscardCard { card: card.id };
            let can_discard = game.can_perform(player, discard);
            let instant = if can_discard {
                Some(discard)
            } else {
                match card.kind {
                    MixedCardKind::Item { .. } => Some(Action::PlayItem {
                        card: card.id,
                        target: None,
                        second_target: None,
                    }),
                    _ => None,
                }
                .filter(|&action| game.can_perform(player, action))
            };
            CardView {
                effect: card_effect_text(&card.kind, |id| game.hero_definition(player, id).map(|d| d.name)),
                owners: card_owners(&card.kind, |id| game.hero_definition(player, id).map(|d| d.name)),
                playable: playable.contains(&card.id) || can_discard,
                instant,
                card,
            }
        })
        .collect();

    PlayerView {
        commander: if game.commander_deployed(player) {
            None
        } else {
            hero_view(game, player, commander_id, ctx)
        },
        commander_deployable: game.can_perform(player, Action::DeployCommander { slot: None }),
        frontline,
        support,
        hero_hand,
        hand,
        supply: game.supply(player).unwrap_or_default(),
        specials: hero_pile_view(game.special_hero_reserve(player).unwrap_or_default()),
        hero_deck: hero_pile_view(game.hero_deck(player).unwrap_or_default()),
        mixed_deck: card_pile_view(game.mixed_deck(player).unwrap_or_default()),
        purgatory: hero_pile_view(game.purgatory(player).unwrap_or_default()),
    }
}

// ---------------------------------------------------------------------------
// Components
// ---------------------------------------------------------------------------

/// One player's side of the table: the waiting commander, the frontline and
/// the support zone. Hands are deliberately not shown here (see [`Dock`]).
#[component]
fn FieldRow(
    owner: PlayerId,
    view: PlayerView,
    name: String,
    active: bool,
    held: Option<Held>,
    targets: Vec<Spot>,
) -> Element {
    let table = use_context::<Table>();
    let row_class = if active {
        "field-row active-player"
    } else {
        "field-row"
    };
    let select = move |item: PileItem| match item {
        PileItem::Hero(hero) => table.inspect(owner, hero.id),
        PileItem::Card(card) => table.inspect_card(owner, card),
    };
    let is_open = |kind: PileKind| *table.pile_open.read() == Some((owner, kind));

    rsx! {
        section { class: "{row_class}", aria_label: "{name} field",
            header { class: "player-heading",
                div { class: "player-identity",
                    span { class: "player-indicator" }
                    h2 { "{name}" }
                }
                div { class: "player-counters",
                    span { "SUPPLY " strong { "{view.supply}" } }
                    span { "HAND " strong { "{view.hand.len()}" } }
                    span { "HEROES " strong { "{view.hero_hand.len()}" } }
                    Pile {
                        owner, label: "SPECIAL", pile: view.specials, revealed: active,
                        open: is_open(PileKind::Specials),
                        on_toggle: move |_| table.toggle_pile(owner, PileKind::Specials),
                        on_select: select,
                    }
                    Pile {
                        owner, label: "HERO DECK", pile: view.hero_deck, revealed: active,
                        open: is_open(PileKind::HeroDeck),
                        on_toggle: move |_| table.toggle_pile(owner, PileKind::HeroDeck),
                        on_select: select,
                    }
                    Pile {
                        owner, label: "DECK", pile: view.mixed_deck, revealed: active,
                        open: is_open(PileKind::MixedDeck),
                        on_toggle: move |_| table.toggle_pile(owner, PileKind::MixedDeck),
                        on_select: select,
                    }
                    Pile {
                        owner, label: "PURGATORY", pile: view.purgatory, revealed: true,
                        open: is_open(PileKind::Purgatory),
                        on_toggle: move |_| table.toggle_pile(owner, PileKind::Purgatory),
                        on_select: select,
                    }
                }
            }
            div { class: "player-board",
                section { class: "commander-zone", aria_label: "{name} commander",
                    if let Some(hero) = view.commander {
                        HeroCard { hero, active, held, targets: targets.clone() }
                        span { class: "commander-note", "WAITING OFF FIELD" }
                    } else {
                        EmptySlot { label: "✦ Commander is on the frontline" }
                    }
                    if active && view.commander_deployable {
                        button {
                            class: "chip-button deploy-button",
                            onclick: move |_| table.toggle(Held::Commander),
                            "DEPLOY COMMANDER"
                        }
                    }
                }
                FieldZone {
                    frontline: view.frontline,
                    support: view.support,
                    active,
                    held,
                    targets: targets.clone(),
                }
            }
        }
    }
}

/// A pile nobody plays from directly: just a count, that opens into a
/// [`PileViewer`] grid when clicked — for the owner's own private piles, or
/// always for the public Purgatórium. Driven by `open`/`on_toggle` rather
/// than the live board's `Table` context, so a read-only viewer (the demo
/// player) can supply its own, lighter state instead.
#[component]
fn Pile(
    owner: PlayerId,
    label: &'static str,
    pile: PileView,
    revealed: bool,
    open: bool,
    on_toggle: EventHandler<()>,
    on_select: EventHandler<PileItem>,
) -> Element {
    let class = if revealed {
        "pile-counter revealed"
    } else {
        "pile-counter"
    };
    rsx! {
        span {
            class,
            title: if revealed { "Click to open" } else { "Hidden" },
            onclick: move |_| {
                if revealed {
                    on_toggle.call(());
                }
            },
            "{label} " strong { "{pile.count()}" }
        }
        if open {
            PileViewer { owner, label, pile, on_close: on_toggle, on_select }
        }
    }
}

/// A dimmed, scrollable grid of everything in one pile. Each tile shows a
/// ×N badge for extra copies, and opens the same full-screen zoom as a
/// field/hand card when clicked.
#[component]
fn PileViewer(
    owner: PlayerId,
    label: &'static str,
    pile: PileView,
    on_close: EventHandler<()>,
    on_select: EventHandler<PileItem>,
) -> Element {
    rsx! {
        div {
            class: "pile-viewer-backdrop",
            onclick: move |_| on_close.call(()),
            div { class: "pile-viewer", onclick: move |event| event.stop_propagation(),
                div { class: "pile-viewer-head",
                    h2 { "{label} · {pile.count()}" }
                    button {
                        class: "dock-close inspector-close",
                        aria_label: "Close",
                        onclick: move |_| on_close.call(()),
                        "×"
                    }
                }
                if pile.entries.is_empty() {
                    p { class: "pile-viewer-empty", "Empty." }
                } else {
                    div { class: "pile-grid",
                        for entry in pile.entries.clone() {
                            PileTile { key: "{entry.item.id()}", owner, entry, on_select }
                        }
                    }
                }
            }
        }
    }
}

/// One hero or card inside a [`PileViewer`]'s grid.
#[component]
fn PileTile(owner: PlayerId, entry: PileEntry, on_select: EventHandler<PileItem>) -> Element {
    rsx! {
        article {
            class: "pile-tile",
            onclick: move |_| on_select.call(entry.item.clone()),
            if entry.count > 1 {
                span { class: "pile-tile-count", "×{entry.count}" }
            }
            match &entry.item {
                PileItem::Hero(hero) => rsx! {
                    img {
                        class: "pile-tile-portrait",
                        src: "{portrait_uri(owner, hero.id)}",
                        alt: "",
                        draggable: "false",
                    }
                    strong { class: "pile-tile-name", "{hero.name}" }
                },
                PileItem::Card(card) => {
                    let symbol = match card.kind {
                        MixedCardKind::Ability { .. } => "✧",
                        MixedCardKind::Item { .. } => "◇",
                        MixedCardKind::Equipment { .. } => "⚔",
                    };
                    rsx! {
                        span { class: "pile-tile-symbol", "{symbol}" }
                        strong { class: "pile-tile-name", "{card.name}" }
                    }
                }
            }
        }
    }
}

/// A search item's hero-deck reveal: the same dimmed, scrollable grid as a
/// [`PileViewer`], but clicking a tile picks that hero instead of zooming.
#[component]
fn SearchHeroPicker(owner: PlayerId, card: CardId, heroes: Vec<HeroDefinition>) -> Element {
    let table = use_context::<Table>();
    rsx! {
        div {
            class: "pile-viewer-backdrop",
            onclick: move |_| table.cancel(),
            div { class: "pile-viewer", onclick: move |event| event.stop_propagation(),
                div { class: "pile-viewer-head",
                    h2 { "Search the hero deck" }
                    button {
                        class: "dock-close inspector-close",
                        aria_label: "Close",
                        onclick: move |_| table.cancel(),
                        "×"
                    }
                }
                if heroes.is_empty() {
                    p { class: "pile-viewer-empty", "No hero in the deck can be taken right now." }
                } else {
                    div { class: "pile-grid",
                        for hero in heroes {
                            article {
                                key: "{hero.id}",
                                class: "pile-tile",
                                onclick: move |_| {
                                    table.act(Action::PlayItem {
                                        card,
                                        target: Some(hero.id),
                                        second_target: None,
                                    });
                                },
                                img {
                                    class: "pile-tile-portrait",
                                    src: "{portrait_uri(owner, hero.id)}",
                                    alt: "",
                                    draggable: "false",
                                }
                                strong { class: "pile-tile-name", "{hero.name}" }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The active player's hands, fanned along the bottom edge: heroes on the
/// left, mixed cards in the middle. Cards peek out; pointing at the fan lifts
/// it and pointing at a card raises it upright. Everything tucks away while
/// something is held so the field underneath is free to drop on.
#[component]
fn Dock(
    hand: Vec<CardView>,
    hero_hand: Vec<HandHeroView>,
    hidden: bool,
    held: Option<Held>,
) -> Element {
    let table = use_context::<Table>();
    let playable = hand.iter().filter(|card| card.playable).count();
    let summonable = hero_hand
        .iter()
        .filter(|hero| !hero.summon_roles.is_empty())
        .count();
    let dock_class = if held.is_some() {
        "dock retracted"
    } else {
        "dock"
    };
    let hero_count = hero_hand.len();
    let card_count = hand.len();
    let hero_total = hero_hand.len();
    let max_hand_size = table.game.read().rules().max_hand_size;

    if hidden {
        return rsx! {
            div { class: "{dock_class}",
                button {
                    class: "hand-reveal",
                    onclick: move |_| table.hand_hidden.clone().set(false),
                    "SHOW HAND · {card_count} CARDS · {hero_count} HEROES"
                }
            }
        };
    }

    rsx! {
        div { class: "{dock_class}",
            div { class: "fan fan-heroes",
                span { class: "fan-label",
                    "HEROES {hero_count}"
                    if summonable > 0 { span { class: "fan-badge", "{summonable} READY" } }
                }
                if hero_hand.is_empty() {
                    span { class: "fan-empty", "No heroes in hand" }
                }
                for (index, hero) in hero_hand.into_iter().enumerate() {
                    div {
                        key: "{hero.definition.id}",
                        class: "fan-slot",
                        style: fan_style(index, hero_total),
                        HandHero { hero, active: true, held }
                    }
                }
            }
            div { class: "fan fan-hand",
                span { class: "fan-label",
                    "HAND {card_count}"
                    if playable > 0 { span { class: "fan-badge", "{playable} PLAYABLE" } }
                    if card_count > max_hand_size {
                        span { class: "fan-badge fan-badge-warning", "DISCARD TO {max_hand_size}" }
                    }
                }
                if hand.is_empty() {
                    span { class: "fan-empty", "No cards in hand" }
                }
                for (index, card) in hand.into_iter().enumerate() {
                    div {
                        key: "{card.card.id}",
                        class: "fan-slot",
                        style: fan_style(index, card_count),
                        HandCard { card, active: true, held }
                    }
                }
            }
        }
    }
}

/// Places card `index` of `count` on the fan's arc: its offset from the
/// middle (`--o`, in card steps) and how far the arc drops there (`--drop`).
/// Past seven cards the fan closes up instead of growing wider.
fn fan_style(index: usize, count: usize) -> String {
    let span = count.max(1) - 1;
    let squeeze = if span > 6 { 6.0 / span as f64 } else { 1.0 };
    let offset = (index as f64 - span as f64 / 2.0) * squeeze;
    format!("--o: {offset:.3}; --drop: {:.3};", offset * offset)
}

/// A player's heroes: five numbered frontline slots and the support zone.
/// Slot order matters: taunts and multi-target attacks reach neighbours.
#[component]
fn FieldZone(
    frontline: Vec<Option<HeroView>>,
    support: Vec<HeroView>,
    active: bool,
    held: Option<Held>,
    targets: Vec<Spot>,
) -> Element {
    let table = use_context::<Table>();
    let is_target = active && targets.contains(&Spot::Field);
    let support_target = active && targets.contains(&Spot::SupportZone);
    let front_count = frontline.iter().flatten().count();
    let support_count = support.len();
    let class_name = if is_target {
        "field-zone drop-target"
    } else {
        "field-zone"
    };
    let support_class = if support_target {
        "lane support-lane drop-target"
    } else {
        "lane support-lane"
    };

    rsx! {
        div {
            class: "{class_name}",
            ondragover: move |event| event.prevent_default(),
            ondrop: move |event| {
                event.prevent_default();
                if active {
                    table.drop_on(Spot::Field);
                }
            },
            onclick: move |_| {
                if active && held.is_some() {
                    table.target(Spot::Field);
                }
            },
            div { class: "lane front-lane",
                div { class: "lane-label",
                    span { class: "legend-dot role-attacker" }
                    span { class: "legend-dot role-defender" }
                    "FRONTLINE {front_count}/{ZONE_CAPACITY}"
                }
                div { class: "front-slots",
                    for (slot, entry) in frontline.into_iter().enumerate() {
                        div { key: "{slot}", class: "slot-cell",
                            if let Some(hero) = entry {
                                HeroCard { hero, active, held, targets: targets.clone() }
                            } else {
                                div {
                                    class: if active && targets.contains(&Spot::FrontSlot(slot)) { "empty-slot drop-target" } else { "empty-slot" },
                                    ondragover: move |event| event.prevent_default(),
                                    ondrop: move |event| {
                                        event.prevent_default();
                                        event.stop_propagation();
                                        if active {
                                            table.drop_on(Spot::FrontSlot(slot));
                                        }
                                    },
                                    onclick: move |event| {
                                        event.stop_propagation();
                                        if active && held.is_some() {
                                            table.target(Spot::FrontSlot(slot));
                                        }
                                    },
                                    span { class: "slot-number", "{slot + 1}" }
                                }
                            }
                        }
                    }
                }
            }
            div {
                class: "{support_class}",
                ondragover: move |event| event.prevent_default(),
                ondrop: move |event| {
                    event.prevent_default();
                    event.stop_propagation();
                    if active {
                        table.drop_on(Spot::SupportZone);
                    }
                },
                onclick: move |event| {
                    event.stop_propagation();
                    if active && held.is_some() {
                        table.target(Spot::SupportZone);
                    }
                },
                div { class: "lane-label",
                    span { class: "legend-dot role-support" }
                    "SUPPORT {support_count}/{ZONE_CAPACITY}"
                }
                div { class: "support-heroes",
                    if support.is_empty() {
                        span { class: "field-empty", if support_target { "DROP HERE" } else { "No support heroes" } }
                    }
                    for hero in support {
                        HeroCard { key: "{hero.definition.id}", hero, active, held, targets: targets.clone() }
                    }
                }
            }
        }
    }
}

#[component]
fn HeroCard(hero: HeroView, active: bool, held: Option<Held>, targets: Vec<Spot>) -> Element {
    let table = use_context::<Table>();
    let id = hero.definition.id;
    let commander = hero.commander;
    let on_field = hero.status.is_some();
    let spot = if active {
        Spot::Own(id)
    } else {
        Spot::Enemy(id)
    };
    let is_target = on_field && targets.contains(&spot);
    let is_held = held == Some(Held::Hero(id))
        || matches!(held, Some(Held::Card { source: Some(source), .. }) if source == id)
        || matches!(held, Some(Held::HeroAbility { hero, .. }) if hero == id)
        || matches!(held, Some(Held::HeroPower { hero }) if hero == id)
        || matches!(held, Some(Held::RoleChange { hero, .. }) if hero == id);
    let owner = hero.owner;
    let abilities_open = *table.open_abilities.read() == Some((owner, id));
    let equipment_search_open = *table.equipment_search_open.read() == Some((owner, id));
    let pickable = active && hero.can_attack;
    let taunt_ready = hero.taunt_ready;

    let mut classes = vec!["hero-card", hero.role.map(role_class).unwrap_or("")];
    if commander {
        classes.push("commander-card");
    }
    if is_target {
        classes.push(if active {
            "drop-target"
        } else {
            "attack-target"
        });
    }
    if is_held {
        classes.push("held");
    }
    if pickable {
        classes.push("pickable");
    }
    if hero.under_attack {
        classes.push("under-attack");
    }
    if taunt_ready {
        classes.push("taunt-ready");
    }
    match hero.status {
        Some(HeroStatus::Down | HeroStatus::DownUntilPreparation) => classes.push("is-down"),
        Some(HeroStatus::Purged) => classes.push("is-purged"),
        _ => {}
    }
    let class_name = classes.join(" ");
    let role_text = hero.role.map(role_label).unwrap_or("OFF FIELD");
    let status_text = hero.status.map(status_label).unwrap_or("WAITING");
    let genome_text = match hero.genome {
        Some(genome) => format!("{genome}/{}", hero.definition.genome),
        None => hero.definition.genome.to_string(),
    };
    let taunt = hero.flags.taunt.map(|direction| {
        let mut class = "taunt-badge".to_string();
        if hero.flags.taunt_used {
            class.push_str(" used");
        } else if hero.role.is_some() && hero.role != Some(Role::Defender) {
            class.push_str(" idle");
        }
        let title = if hero.flags.taunt_used {
            "Taunt used this round"
        } else {
            "Taunt: can pull an attack on the neighbour this arrow points at (defenders only, once per round)"
        };
        (class, taunt_arrow(direction), title)
    });
    let mut chips = Vec::new();
    if hero.flags.spent {
        chips.push(("SPENT", "Changed role this turn"));
    }
    if hero.flags.disabled {
        chips.push(("CAN'T ATTACK", "Disabled by an ability"));
    }
    if hero.flags.sealed {
        chips.push(("SEALED", "Down for good; can't be recovered"));
    }
    if hero.flags.protected {
        chips.push(("PROTECTED", "Can't be attacked this turn"));
    }

    rsx! {
        article {
            class: "{class_name}",
            draggable: if pickable { "true" } else { "false" },
            ondragstart: move |_| table.start_drag(Held::Hero(id)),
            ondragend: move |_| table.end_drag(),
            ondragover: move |event| event.prevent_default(),
            ondrop: move |event| {
                event.prevent_default();
                event.stop_propagation();
                if on_field {
                    table.drop_on(spot);
                }
            },
            onclick: move |event| {
                event.stop_propagation();
                if taunt_ready {
                    table.act(Action::Taunt { hero: id });
                } else if on_field && is_target {
                    table.target(spot);
                } else if held == Some(Held::Hero(id)) {
                    table.cancel();
                } else if on_field && held.is_some() {
                    table.target(spot);
                } else if held.is_none() {
                    table.inspect(owner, id);
                }
            },
            div { class: "hero-card-topline",
                span { class: "hero-card-id", "H-{id:03}" }
                if let Some((class, arrow, title)) = taunt {
                    span { class: "{class}", title: "{title}", "{arrow}" }
                }
                if commander { span { class: "commander-seal", "✦" } }
            }
            img { class: "hero-portrait", src: "{hero.portrait}", alt: "", draggable: "false" }
            h4 { "{hero.definition.name}" }
            div { class: "hero-card-meta",
                span { "{role_text}" }
                span { class: "hero-status", "{status_text}" }
            }
            div { class: "hero-stats",
                Stat { label: "ATK", value: hero.attack.to_string() }
                Stat { label: "DEF", value: hero.defense.to_string() }
                Stat { label: "GEN", value: genome_text }
            }
            if let Some(equipment) = hero.equipment {
                div { class: "hero-equipment", "⚔ {equipment}" }
            }
            if !chips.is_empty() {
                div { class: "hero-flags",
                    for (label, title) in chips {
                        span { class: "hero-flag", title: "{title}", "{label}" }
                    }
                }
            }
            if taunt_ready {
                div { class: "taunt-call", "CLICK TO TAUNT" }
            }
            if !hero.abilities.is_empty() {
                div { class: if abilities_open { "hero-abilities open" } else { "hero-abilities" },
                    button {
                        class: "chip-button abilities-button",
                        title: "Click to show ability buttons",
                        onclick: move |event| {
                            event.stop_propagation();
                            table.toggle_abilities(owner, id);
                        },
                        "✦ ABILITIES {hero.abilities.len()}"
                    }
                    if abilities_open {
                        div { class: "ability-buttons",
                            for ability in hero.abilities.clone() {
                                AbilityButton { key: "{ability.index}", hero: id, ability, compact: true }
                            }
                        }
                    } else {
                        div { class: "ability-popover",
                            for ability in hero.abilities.clone() {
                                div {
                                    key: "{ability.index}",
                                    class: "ability-popover-row ability-{ability.state().0}",
                                    div { class: "ability-popover-head",
                                        span { class: "ability-dot" }
                                        strong { "{ability.name}" }
                                        span { class: "ability-popover-cost", "{ability.genome_cost} GEN" }
                                        span { class: "ability-popover-state", "{ability.state().1}" }
                                    }
                                    p { "{ability.text}" }
                                }
                            }
                        }
                    }
                }
            }
            if active && (hero.can_attack || !hero.role_options.is_empty() || hero.search_equipment.is_some() || hero.power.is_some()) {
                div { class: "hero-actions",
                    if hero.can_attack {
                        button {
                            class: "chip-button attack-button",
                            onclick: move |event| {
                                event.stop_propagation();
                                table.toggle(Held::Hero(id));
                            },
                            "⚔ ATTACK"
                        }
                    }
                    if let Some((label, ready)) = hero.power {
                        button {
                            class: "chip-button search-equipment-button",
                            disabled: !ready,
                            title: "Once per turn: choose an enemy hero",
                            onclick: move |event| {
                                event.stop_propagation();
                                table.toggle(Held::HeroPower { hero: id });
                            },
                            "{label}"
                        }
                    }
                    if let Some(candidates) = hero.search_equipment.clone() {
                        button {
                            class: "chip-button search-equipment-button",
                            disabled: candidates.is_empty(),
                            title: if candidates.is_empty() {
                                "No equipment left to fetch, or already used this turn"
                            } else {
                                "Once per turn: fetch a chosen equipment card from your mixed deck"
                            },
                            onclick: move |event| {
                                event.stop_propagation();
                                table.toggle_equipment_search(owner, id);
                            },
                            "⚙ SEARCH EQUIPMENT"
                        }
                    }
                    for role in hero.role_options.clone() {
                        button {
                            class: "chip-button role-button {role_class(role)}",
                            title: if role.is_frontline() && hero.role != Some(role) && !hero.role.is_some_and(Role::is_frontline) {
                                "Change role to {role_label(role)} — then pick a frontline slot.".to_string()
                            } else {
                                "Change role to {role_label(role)} (spends this hero's turn)".to_string()
                            },
                            onclick: move |event| {
                                event.stop_propagation();
                                // Moving onto the frontline from the support zone: let
                                // the player choose which slot, instead of always
                                // taking the leftmost free one.
                                if role.is_frontline() && !hero.role.is_some_and(Role::is_frontline) {
                                    table.toggle(Held::RoleChange { hero: id, role });
                                } else {
                                    table.act(Action::ChangeRole { hero: id, role, slot: None });
                                }
                            },
                            "→ {role_short(role)}"
                        }
                    }
                }
            }
            if equipment_search_open {
                div {
                    class: "search-equipment-popover",
                    onclick: move |event| event.stop_propagation(),
                    if let Some(candidates) = hero.search_equipment.clone()
                        && !candidates.is_empty()
                    {
                        for (card, name) in candidates {
                            button {
                                key: "{card}",
                                class: "chip-button",
                                onclick: move |event| {
                                    event.stop_propagation();
                                    table.search_equipment(id, card);
                                },
                                "{name}"
                            }
                        }
                    } else {
                        p { "No equipment left to fetch." }
                    }
                }
            }
        }
    }
}

/// A button for one hero ability, colored by whether it can be used now.
/// Compact buttons (on hero cards) show the ability name; full ones (in the
/// inspector) show the state.
#[component]
fn AbilityButton(hero: HeroId, ability: AbilityView, compact: bool) -> Element {
    let table = use_context::<Table>();
    let (state, label) = ability.state();
    let index = ability.index;
    let needs_target = ability.needs_target;
    let title = format!("{} · {} genome — {}", label, ability.genome_cost, ability.text);
    rsx! {
        button {
            class: "ability-button ability-{state}",
            disabled: !ability.usable,
            title: "{title}",
            onclick: move |event| {
                event.stop_propagation();
                table.use_hero_ability(hero, index, needs_target);
            },
            if compact { "{ability.name} · {ability.genome_cost}" } else { "{label}" }
        }
    }
}

/// Full-screen view of one hero: the card enlarged on the left, every
/// detail and ability on the right.
#[component]
fn HeroInspector(hero: HeroView) -> Element {
    let table = use_context::<Table>();
    let names = use_context::<PlayerNames>();
    let id = hero.definition.id;
    let commander = hero.commander;
    let definition = hero.definition.clone();
    let role_class_name = hero.role.map(role_class).unwrap_or("");
    let role_text = hero.role.map(role_label).unwrap_or("OFF FIELD");
    let status_text = hero.status.map(status_label).unwrap_or("WAITING");
    let roles = definition
        .roles
        .iter()
        .map(|role| role_label(*role))
        .collect::<Vec<_>>()
        .join(" · ");
    let lineage = [&definition.race, &definition.class, &definition.rank]
        .into_iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" · ");
    let genome_text = match hero.genome {
        Some(genome) => format!("{genome}/{}", definition.genome),
        None => definition.genome.to_string(),
    };
    let stat_note = |current: u16, base: u8| {
        if current == base as u16 {
            String::new()
        } else {
            format!("base {base}")
        }
    };
    let attack_note = stat_note(hero.attack, definition.attack);
    let defense_note = stat_note(hero.defense, definition.defense);
    let traits: Vec<String> = definition.traits.iter().map(trait_text).collect();
    let taunt_text = definition.taunt.map(taunt_description);
    let mut card_classes = vec!["inspector-card", role_class_name];
    if commander {
        // Not `commander-card`: that class sizes the small field cards.
        card_classes.push("inspector-commander");
    }
    match hero.status {
        Some(HeroStatus::Down | HeroStatus::DownUntilPreparation) => card_classes.push("is-down"),
        Some(HeroStatus::Purged) => card_classes.push("is-purged"),
        _ => {}
    }
    let card_class = card_classes.join(" ");

    rsx! {
        div {
            class: "inspector-backdrop",
            onclick: move |_| table.close_inspect(),
            div { class: "inspector", onclick: move |event| event.stop_propagation(),
                article { class: "{card_class}",
                    div { class: "inspector-card-topline",
                        span { "H-{id:03}" }
                        if commander { span { class: "commander-seal", "✦ ANOINTED" } }
                    }
                    img { class: "inspector-portrait", src: "{hero.portrait}", alt: "", draggable: "false" }
                    h2 { "{definition.name}" }
                    div { class: "inspector-card-meta",
                        span { "{role_text}" }
                        span { class: "hero-status", "{status_text}" }
                    }
                    div { class: "inspector-card-stats",
                        Stat { label: "ATK", value: hero.attack.to_string() }
                        Stat { label: "DEF", value: hero.defense.to_string() }
                        Stat { label: "GEN", value: genome_text.clone() }
                    }
                    if let Some(equipment) = hero.equipment.clone() {
                        div { class: "hero-equipment", "⚔ {equipment}" }
                    }
                    if !definition.passive.is_empty() {
                        p { class: "inspector-card-passive", "{definition.passive}" }
                    }
                    if !hero.abilities.is_empty() {
                        ul { class: "inspector-card-abilities",
                            for ability in hero.abilities.clone() {
                                li { key: "{ability.index}",
                                    span { "✦ {ability.name}" }
                                    span { "{ability.genome_cost} GEN" }
                                }
                            }
                        }
                    }
                }
                section { class: "inspector-details",
                    button {
                        class: "dock-close inspector-close",
                        aria_label: "Close",
                        onclick: move |_| table.close_inspect(),
                        "×"
                    }
                    p { class: "inspector-eyebrow",
                        "{names.of(hero.owner)}"
                        if commander { " · COMMANDER" }
                    }
                    h1 { "{definition.name}" }
                    p { class: "inspector-roles", "{roles}" }
                    if !lineage.is_empty() {
                        p { class: "inspector-roles", "{lineage}" }
                    }
                    dl { class: "inspector-facts",
                        div { dt { "Attack" } dd { "{hero.attack}" small { "{attack_note}" } } }
                        div { dt { "Defense" } dd { "{hero.defense}" small { "{defense_note}" } } }
                        div { dt { "Genome" } dd { "{genome_text}" } }
                        div { dt { "Status" } dd { "{status_text}" } }
                        div { dt { "Upkeep" } dd { "{definition.upkeep_cost} supply" } }
                        div { dt { "Production" } dd { "{definition.supply_production} supply" } }
                        if let Some(taunt) = taunt_text {
                            div { dt { "Taunt" } dd { "{taunt}" } }
                        }
                        if let Some(slot) = hero.flags.slot {
                            div { dt { "Frontline slot" } dd { "{slot + 1}" } }
                        }
                        if let Some(equipment) = hero.equipment.clone() {
                            div { dt { "Equipment" } dd { "{equipment}" } }
                        }
                    }
                    if !definition.passive.is_empty() || !traits.is_empty() {
                        h3 { "PASSIVE" }
                        if !definition.passive.is_empty() {
                            p { class: "inspector-passive", "{definition.passive}" }
                        }
                        if traits.is_empty() {
                            p { class: "inspector-trait-note", "Not automated yet: apply it by hand." }
                        } else {
                            ul { class: "inspector-traits",
                                for text in traits {
                                    li { "⚙ {text}" }
                                }
                            }
                        }
                    }
                    h3 { "ABILITIES" }
                    if hero.abilities.is_empty() {
                        p { class: "inspector-empty", "This hero has no built-in abilities; its ability cards are in the mixed deck." }
                    }
                    for ability in hero.abilities.clone() {
                        div { key: "{ability.index}", class: "inspector-ability ability-{ability.state().0}",
                            div { class: "inspector-ability-head",
                                strong { "{ability.name}" }
                                if !ability.kind.is_empty() {
                                    span { class: "inspector-ability-kind", "{ability.kind}" }
                                }
                                span { class: "inspector-ability-cost", "{ability.genome_cost} GENOME" }
                            }
                            p { class: "inspector-ability-text", "{ability.text}" }
                            div { class: "inspector-ability-foot",
                                span { "{ability.trigger_text()}" }
                                AbilityButton { hero: id, ability: ability.clone(), compact: false }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// A full-screen, read-only zoom on one mixed card — reached by clicking a
/// tile in a [`PileViewer`].
#[component]
fn CardInspector(card: CardView) -> Element {
    let table = use_context::<Table>();
    let (kind, cost, accent) = match &card.card.kind {
        MixedCardKind::Ability { genome_cost, .. } => ("ABILITY", format!("{genome_cost} GEN"), "ability"),
        MixedCardKind::Item { .. } => ("ITEM", "FREE".to_string(), "item"),
        MixedCardKind::Equipment { .. } => ("EQUIPMENT", "ATTACH".to_string(), "equipment"),
    };
    let card_class = format!("inspector-card {accent}-card");

    rsx! {
        div {
            class: "inspector-backdrop",
            onclick: move |_| table.close_card_inspect(),
            div { class: "inspector inspector-card-only", onclick: move |event| event.stop_propagation(),
                article { class: "{card_class}",
                    button {
                        class: "dock-close inspector-close",
                        aria_label: "Close",
                        onclick: move |_| table.close_card_inspect(),
                        "×"
                    }
                    div { class: "inspector-card-topline",
                        span { "C-{card.card.catalog_id}" }
                        span { "{cost}" }
                    }
                    h2 { "{card.card.name}" }
                    span { class: "inspector-card-kind", "{kind}" }
                    if let Some(owners) = card.owners.clone() {
                        p { class: "inspector-card-passive", "{owners}" }
                    }
                    if !card.card.text.is_empty() {
                        p { class: "inspector-card-passive", "{card.card.text}" }
                    }
                    p { class: "inspector-card-passive", "{card.effect}" }
                }
            }
        }
    }
}

/// A hero in the hero hand (or the special roster, which can't be summoned
/// directly).
#[component]
fn HandHero(hero: HandHeroView, active: bool, held: Option<Held>) -> Element {
    let table = use_context::<Table>();
    let id = hero.definition.id;
    let summonable = active && !hero.summon_roles.is_empty();
    let mut roles = hero
        .definition
        .roles
        .iter()
        .map(|role| role_label(*role))
        .collect::<Vec<_>>()
        .join(" · ");
    if let Some(direction) = hero.definition.taunt {
        roles.push_str(&format!(" · TAUNT {}", taunt_arrow(direction)));
    }
    let role_text = roles;
    let mut classes = vec!["hand-hero"];
    if summonable {
        classes.push("pickable");
    }
    if held == Some(Held::HandHero(id)) {
        classes.push("held");
    }
    let class_name = classes.join(" ");

    rsx! {
        article {
            class: "{class_name}",
            draggable: if summonable { "true" } else { "false" },
            ondragstart: move |_| table.start_drag(Held::HandHero(id)),
            ondragend: move |_| table.end_drag(),
            onclick: move |_| {
                if summonable {
                    table.toggle(Held::HandHero(id));
                }
            },
            div { class: "hand-hero-top",
                span { "HERO" }
            }
            img {
                class: "hand-hero-portrait",
                src: "{hero.portrait}",
                alt: "",
                title: "View {hero.definition.name}",
                draggable: "false",
                onclick: move |event| {
                    // Preview instead of picking the hero up to summon.
                    event.stop_propagation();
                    let owner = table.game.peek().active_player();
                    table.inspect(owner, id);
                },
            }
            strong { class: "hand-hero-name", title: "{hero.definition.name}", "{hero.definition.name}" }
            span { class: "hand-hero-roles", "{role_text}" }
            div { class: "hand-hero-stats",
                Stat { label: "ATK", value: hero.definition.attack.to_string() }
                Stat { label: "DEF", value: hero.definition.defense.to_string() }
                Stat { label: "GEN", value: hero.definition.genome.to_string() }
            }
            if summonable {
                div { class: "hand-hero-actions",
                    for role in hero.summon_roles.clone() {
                        button {
                            class: "chip-button role-button {role_class(role)}",
                            title: "Summon as {role_label(role)}",
                            onclick: move |event| {
                                event.stop_propagation();
                                table.act(Action::Summon { hero: id, role, slot: None });
                            },
                            "+ {role_short(role)}"
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn HandCard(card: CardView, active: bool, held: Option<Held>) -> Element {
    let table = use_context::<Table>();
    let id = card.card.id;
    let reaction = card.card.is_reaction();
    let (kind, cost, accent, symbol, verb) = match &card.card.kind {
        MixedCardKind::Ability { genome_cost, .. } => (
            "ABILITY",
            format!("{genome_cost} GEN"),
            "ability",
            "✧",
            "ACTIVATE",
        ),
        MixedCardKind::Item { .. } => ("ITEM", "FREE".to_string(), "item", "◇", "USE"),
        MixedCardKind::Equipment { .. } => {
            ("EQUIPMENT", "ATTACH".to_string(), "equipment", "⚔", "EQUIP")
        }
    };
    let kind = if reaction {
        format!("{kind} · REACTION")
    } else {
        kind.to_string()
    };
    let instant = card.instant;
    let discarding = matches!(instant, Some(Action::DiscardCard { .. }));
    let verb = if discarding { "DISCARD" } else { verb };
    let playable = active && card.playable;
    let is_held = matches!(held, Some(Held::Card { card, .. }) if card == id)
        || matches!(held, Some(Held::SearchHero { card }) if card == id);
    let mut classes = vec!["hand-card".to_string(), format!("{accent}-card")];
    if playable {
        classes.push("playable".into());
    }
    if is_held {
        classes.push("held".into());
    }
    if discarding {
        classes.push("discard-ready".into());
    }
    let class_name = classes.join(" ");
    let held_card = Held::Card {
        card: id,
        source: None,
    };

    rsx! {
        article {
            class: "{class_name}",
            draggable: if playable { "true" } else { "false" },
            ondragstart: move |_| table.start_drag(held_card),
            ondragend: move |_| table.end_drag(),
            onclick: move |_| {
                if playable {
                    table.toggle(held_card);
                }
            },
            div { class: "mixed-card-top",
                span { class: "mixed-card-id", "C-{card.card.catalog_id}" }
                span { class: "mixed-card-cost", "{cost}" }
            }
            span { class: "mixed-card-symbol", "{symbol}" }
            strong { title: "{card.card.name}", "{card.card.name}" }
            if let Some(owners) = card.owners.clone() {
                span { class: "mixed-card-owners", title: "{owners}", "{owners}" }
            }
            if !card.card.text.is_empty() {
                p { class: "mixed-card-text", "{card.card.text}" }
            }
            p { class: "mixed-card-effect", "{card.effect}" }
            div { class: "mixed-card-footer",
                span { "{kind}" }
                if active {
                    button {
                        class: "chip-button play-button",
                        disabled: !playable,
                        onclick: move |event| {
                            event.stop_propagation();
                            match instant {
                                Some(action) => table.act(action),
                                None => table.toggle(held_card),
                            }
                        },
                        if is_held { "HOLDING" } else { "{verb}" }
                    }
                }
            }
        }
    }
}

#[component]
fn Stat(label: &'static str, value: String) -> Element {
    rsx! {
        div { class: "hero-stat",
            span { "{label}" }
            strong { "{value}" }
        }
    }
}

#[component]
fn EmptySlot(label: &'static str) -> Element {
    rsx! { div { class: "empty-commander", "{label}" } }
}

// ---------------------------------------------------------------------------
// Text helpers
// ---------------------------------------------------------------------------

/// "Only Kano Obshole" for cards limited to particular heroes.
/// `hero_name` resolves a hero id to its name, for whatever source has the
/// catalog — a live `Game` (see the call sites below) or, in the
/// deckbuilder, the bundled `CardCatalog` directly.
/// The heroes a card is restricted to; empty means archetype-independent
/// (any hero, or an item anyone can play).
fn card_hero_ids(kind: &MixedCardKind) -> &[HeroId] {
    match kind {
        MixedCardKind::Ability { heroes, .. } | MixedCardKind::Equipment { heroes, .. } => heroes,
        MixedCardKind::Item { .. } => &[],
    }
}

fn card_owners(kind: &MixedCardKind, hero_name: impl Fn(HeroId) -> Option<String>) -> Option<String> {
    let heroes = match kind {
        MixedCardKind::Ability { heroes, .. } | MixedCardKind::Equipment { heroes, .. } => heroes,
        MixedCardKind::Item { .. } => return None,
    };
    if heroes.is_empty() {
        return None;
    }
    let names: Vec<String> = heroes.iter().filter_map(|&hero| hero_name(hero)).collect();
    let first = names.first()?;
    Some(if names.len() > 1 {
        format!("ONLY {first} +{}", names.len() - 1)
    } else {
        format!("ONLY {first}")
    })
}

fn card_effect_text(kind: &MixedCardKind, hero_name: impl Fn(HeroId) -> Option<String>) -> String {
    match kind {
        MixedCardKind::Ability { effect, .. } => match effect {
            AbilityEffect::Attack {
                power,
                reaches_support,
                unblockable,
                extra_targets,
                all_targets,
                purge,
                discard_equipment,
                per_ally,
                weaken,
            } => {
                let mut text = format!("Combat: attack with +{power}");
                if let Some(scaling) = per_ally {
                    text.push_str(&format!(
                        ", +{} per other active {} ally (max +{})",
                        scaling.amount, scaling.race, scaling.max
                    ));
                }
                if *weaken > 0 {
                    text.push_str(&format!("; the target loses {weaken} DEF"));
                }
                if *all_targets {
                    text.push_str(", hitting every enemy hero");
                } else if *extra_targets > 0 {
                    text.push_str(&format!(" and {extra_targets} nearest frontline hero(es)"));
                }
                if *reaches_support {
                    text.push_str("; reaches the support zone");
                }
                if *unblockable {
                    text.push_str("; can't be blocked");
                }
                if *purge {
                    text.push_str("; downed heroes go to the Purgatórium");
                }
                if *discard_equipment {
                    text.push_str("; discards the equipment");
                }
                text.push('.');
                text
            }
            AbilityEffect::RestoreGenome { amount } => format!("Restore {amount} genome."),
            AbilityEffect::GenerateSupply { amount } => format!("Gain {amount} supply."),
            AbilityEffect::RecoverHero => "Support zone: stand a downed ally back up.".into(),
            AbilityEffect::SummonSpecial { hero, role } => {
                let name = hero_name(*hero).unwrap_or_else(|| format!("hero {hero}"));
                format!("Summon {name} as {}.", role_label(*role).to_lowercase())
            }
            AbilityEffect::Block { self_only } => {
                if *self_only {
                    "Reaction: dodge an attack on this hero.".into()
                } else {
                    "Reaction: block an attack.".into()
                }
            }
            AbilityEffect::Disable {
                permanent,
                extra_targets,
            } => {
                let who = if *extra_targets > 0 {
                    format!("An enemy hero and {extra_targets} neighbour(s)")
                } else {
                    "An enemy hero".into()
                };
                let when = if *permanent {
                    "for the rest of the duel"
                } else {
                    "on their next turn"
                };
                format!("{who} can't attack {when}.")
            }
            AbilityEffect::Seal => "Knock an enemy hero down for good.".into(),
            AbilityEffect::Buff { attack, defense } => {
                format!("This hero gets {attack:+} ATK, {defense:+} DEF this turn.")
            }
            AbilityEffect::ResurrectHero => {
                "Return your latest fallen hero from the Purgatórium to your hand.".into()
            }
            AbilityEffect::Sacrifice { race, count } => format!(
                "Sacrifice {count} other active {race} hero(es) from the frontline to the \
                 Purgatórium; this hero permanently gains their combined ATK and DEF."
            ),
            AbilityEffect::Fortify { defense } => {
                format!("Reaction: the attacked hero gets {defense:+} DEF this turn.")
            }
            AbilityEffect::ShieldHeart => {
                "Reaction: the attacked amber heart can't be attacked this turn.".into()
            }
            AbilityEffect::Manual => "Not automated: resolve the card text by hand.".into(),
        },
        MixedCardKind::Item { effect, .. } => match effect {
            ItemEffect::DrawCards { amount } => format!("Draw {amount} card(s)."),
            ItemEffect::RestoreGenome { amount } => {
                format!("Restore {amount} genome on a hero.")
            }
            ItemEffect::GenerateSupply { amount } => format!("Gain {amount} supply."),
            ItemEffect::RecoverHero => "Recover one of your downed heroes.".into(),
            ItemEffect::BuffClass {
                class,
                attack,
                defense,
            } => format!("Your {class} heroes get {attack:+} ATK, {defense:+} DEF this turn."),
            ItemEffect::LockAttacks => "Nobody can attack for the rest of this turn.".into(),
            ItemEffect::Protect { zones } => format!(
                "Pick a frontline hero: it and the zones next to it ({zones} in all) can't be attacked this turn."
            ),
            ItemEffect::SearchHero { cost } => {
                format!("Pay {cost} supply: take a hero from your hero deck.")
            }
            ItemEffect::Reinforce { cost, margin } => format!(
                "If the enemy frontline has {margin}+ more heroes, pay {cost} supply: a hero from your hero deck joins the frontline."
            ),
            ItemEffect::Duel => "Choose one of your heroes and one of the enemy's: from \
                 now on, they may only attack each other, until one of them goes down."
                .into(),
            ItemEffect::Manual => "Not automated: resolve the card text by hand.".into(),
        },
        MixedCardKind::Equipment {
            attack_bonus,
            defense_bonus,
            ..
        } => format!("Equip: {attack_bonus:+} ATK, {defense_bonus:+} DEF."),
    }
}

fn trait_text(t: &HeroTrait) -> String {
    match t {
        HeroTrait::Unavoidable => "Its attacks can't be dodged or blocked.".into(),
        HeroTrait::ReachesSupport => "May attack the support zone.".into(),
        HeroTrait::Guardian => "While it is on the frontline, enemies may only attack it.".into(),
        HeroTrait::KillBounty { supply } => {
            format!("As commander: +{supply} supply per enemy hero sent to the Purgatórium.")
        }
        HeroTrait::GenomeAura { amount } => {
            format!("Every turn, your heroes regain {amount} genome.")
        }
        HeroTrait::GrowthOnKill { attack, defense } => {
            format!("{attack:+} ATK / {defense:+} DEF for every hero it defeats.")
        }
        HeroTrait::RaceAttackAura { race, amount } => {
            format!("Your {race} heroes get {amount:+} ATK.")
        }
        HeroTrait::AloneDefense { amount } => {
            format!("{amount:+} DEF while alone on the frontline.")
        }
        HeroTrait::WithAlliesAttack { names, amount } => {
            format!("{amount:+} ATK while any of {} is on your side.", names.join(", "))
        }
        HeroTrait::WithAlliesDefense { names, amount } => {
            format!("{amount:+} DEF while any of {} is on your side.", names.join(", "))
        }
        HeroTrait::ClassDefenseAura { class, amount } => {
            format!("Your {class} heroes get {amount:+} DEF.")
        }
        HeroTrait::PerEnemyFrontline {
            attack,
            defense,
            min,
        } => format!(
            "With {min}+ enemy frontline heroes: {attack:+} ATK / {defense:+} DEF per hero."
        ),
        HeroTrait::SummonWith { heroes } => {
            format!("Brings {} special hero(es) with it.", heroes.len())
        }
        HeroTrait::GrowthOnAllyDown { names, attack, max } => {
            let cap = max.map(|max| format!(" At most {max:+} ATK.")).unwrap_or_default();
            format!(
                "{attack:+} ATK, permanently, whenever {} goes Down or to the Purgatórium.{cap}",
                names.join(", ")
            )
        }
        HeroTrait::SearchEquipmentPerTurn => {
            "Once per turn, fetch a chosen equipment card from the mixed deck into your hand.".into()
        }
        HeroTrait::DefenseVsNormal { amount } => format!("{amount:+} DEF against normal attacks."),
        HeroTrait::DefenseVsAbility { amount } => format!("{amount:+} DEF against ability attacks."),
        HeroTrait::WinsTies => "When its attack ties, only the target goes down.".into(),
        HeroTrait::WeakenTarget { defense } => {
            format!("Its target loses {defense} DEF until your next turn.")
        }
        HeroTrait::FirstStrike { attack } => {
            format!("{attack:+} ATK on its first normal attack after entering play or reviving.")
        }
        HeroTrait::ReviveDefense { amount } => {
            format!("{amount:+} DEF after reviving, until your next turn.")
        }
        HeroTrait::ReviveGrowth { attack, defense, times } => {
            format!("{attack:+} ATK / {defense:+} DEF per revival, up to {times} times.")
        }
        HeroTrait::OthersDefenseAura { race, amount } => {
            format!("Your other {race} heroes get {amount:+} DEF.")
        }
        HeroTrait::PerOtherRaceAttack { race, amount, max } => {
            format!("{amount:+} ATK per other active {race} ally, up to {max:+}.")
        }
        HeroTrait::HeartOnFirstDeath { .. } => {
            "The first time it falls, its amber heart brings it back.".into()
        }
        HeroTrait::AmberHeart { .. } => "If this heart is destroyed, its hero dies.".into(),
        HeroTrait::DisableEnemyPerTurn => {
            "Once per turn: an enemy hero can't attack on their next turn.".into()
        }
        HeroTrait::DownEnemyPerTurn => "Once per turn: down an enemy hero until the turn ends.".into(),
        HeroTrait::EvolvesAtTurnEnd { .. } => {
            "At the end of your turn, turns into its next form.".into()
        }
    }
}

fn taunt_arrow(direction: TauntDirection) -> &'static str {
    match direction {
        TauntDirection::Left => "◀",
        TauntDirection::Right => "▶",
        TauntDirection::Both => "◀▶",
    }
}

/// The arrow plus which neighbour(s) it pulls attacks from.
fn taunt_description(direction: TauntDirection) -> String {
    let side = match direction {
        TauntDirection::Left => "left neighbour",
        TauntDirection::Right => "right neighbour",
        TauntDirection::Both => "both neighbours",
    };
    format!("{} {side}", taunt_arrow(direction))
}

fn held_hint(game: &Game, player: PlayerId, held: Held) -> String {
    let hero_name = |hero: HeroId| {
        game.hero_definition(player, hero)
            .map(|definition| definition.name)
            .unwrap_or_default()
    };
    match held {
        Held::HandHero(hero) => format!(
            "Summoning {} — drop it on a frontline slot or the support zone.",
            hero_name(hero)
        ),
        Held::Placing { hero, slot } => match slot {
            Some(slot) => format!("Summon {} into slot {} as:", hero_name(hero), slot + 1),
            None => format!("Summon {} as:", hero_name(hero)),
        },
        Held::Hero(hero) => format!("{} — drop on an enemy hero to attack.", hero_name(hero)),
        Held::Commander => {
            "Deploying the commander — drop it on a frontline slot, or the field for the first free one."
                .into()
        }
        Held::SearchHero { .. } => "Searching the hero deck — pick a hero:".into(),
        Held::HeroPower { hero } => format!("{} — choose an enemy hero.", hero_name(hero)),
        Held::RoleChange { hero, role } => format!(
            "Moving {} to {} — drop it on a frontline slot, or the field for the first free one.",
            hero_name(hero),
            role_label(role)
        ),
        Held::HeroAbility { hero, ability } => {
            let name = game
                .hero_definition(player, hero)
                .and_then(|definition| definition.abilities.get(ability).cloned())
                .and_then(|id| game.hero_ability(&id).map(|ability| ability.name.clone()))
                .unwrap_or_default();
            format!("{name} from {} — choose a target.", hero_name(hero))
        }
        Held::Card { card, source } => {
            let card = game
                .hand_cards(player)
                .unwrap_or_default()
                .into_iter()
                .find(|c| c.id == card);
            let Some(card) = card else {
                return String::new();
            };
            match (&card.kind, source) {
                (_, Some(source)) => format!(
                    "{} from {} — choose a target.",
                    card.name,
                    hero_name(source)
                ),
                (MixedCardKind::Ability { .. }, None) => {
                    format!("{} — drop on the hero that should use it.", card.name)
                }
                (MixedCardKind::Equipment { .. }, None) => {
                    format!("{} — drop on a hero to equip.", card.name)
                }
                (MixedCardKind::Item { .. }, None) => {
                    format!("{} — drop on a hero or your field.", card.name)
                }
            }
        }
        Held::SecondTarget { card, first, .. } => {
            let name = game
                .hand_cards(player)
                .unwrap_or_default()
                .into_iter()
                .find(|c| c.id == card)
                .map(|card| card.name)
                .unwrap_or_default();
            format!(
                "{name} — sacrificing {}; choose a second hero.",
                hero_name(first)
            )
        }
        Held::ItemSecondTarget { card, first } => {
            let name = game
                .hand_cards(player)
                .unwrap_or_default()
                .into_iter()
                .find(|c| c.id == card)
                .map(|card| card.name)
                .unwrap_or_default();
            format!(
                "{name} — {} will duel; choose the enemy hero.",
                hero_name(first)
            )
        }
    }
}

fn error_text(err: &GameError) -> String {
    match err {
        GameError::WrongPlayer => "It's not that player's turn.".into(),
        GameError::WrongPhase => "That can't be done in this phase.".into(),
        GameError::InsufficientSupply => "Not enough supply.".into(),
        GameError::InsufficientGenome => "That hero doesn't have enough genome.".into(),
        GameError::ZoneFull(role) => {
            format!("The {} zone is full.", role_label(*role).to_lowercase())
        }
        GameError::InvalidSlot => "That frontline slot is taken.".into(),
        GameError::HeroUnavailable => "That hero can't do that right now.".into(),
        GameError::CannotAttack => "That hero can't attack right now.".into(),
        GameError::InvalidTarget => "That's not a valid target.".into(),
        GameError::InvalidRole => "That hero can't take that role.".into(),
        GameError::AlreadyChangedRole => "That hero already changed role this turn.".into(),
        GameError::HeroActed => {
            "That hero has used its turn (it acted, or it changed role).".into()
        }
        GameError::CommanderNotDeployable => {
            "The commander only deploys onto an empty field: when nothing else can be summoned, or from your third turn.".into()
        }
        GameError::CommanderMustBeDeployed => {
            "Deploy your commander before moving on: nothing else can be summoned, or your grace turns are up.".into()
        }
        GameError::GameFinished => "The game is over.".into(),
        GameError::InvalidCardType => "That card can't be used that way.".into(),
        GameError::AbilityAlreadyUsed => "That ability was already used this turn.".into(),
        GameError::AbilityNotActivatable => "Reactions fire on their own.".into(),
        GameError::WrongHero => "That card belongs to a different hero.".into(),
        GameError::NeedsSupport => "Only a hero in the support zone can do that.".into(),
        GameError::AwaitingResponse => "Waiting for the defender to respond.".into(),
        GameError::NoPendingAttack => "That card answers an attack; there is none.".into(),
        GameError::CannotTaunt => "That hero can't taunt this attack.".into(),
        GameError::Unblockable => "That attack can't be blocked.".into(),
        GameError::NothingToDraw => "There is nothing left to draw.".into(),
        GameError::HandOverLimit => {
            "Your hand is over the card limit — discard one first.".into()
        }
        GameError::HandWithinLimit => "Your hand isn't over the limit; there's nothing to discard.".into(),
        other => other.to_string(),
    }
}

fn phase_label(phase: Phase) -> &'static str {
    match phase {
        Phase::Preparation => "PREPARATION",
        Phase::Main => "MAIN PHASE",
        Phase::Combat => "COMBAT",
        Phase::End => "END PHASE",
        Phase::GameOver => "GAME OVER",
    }
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::Attacker => "ATTACKER",
        Role::Defender => "DEFENDER",
        Role::Support => "SUPPORT",
    }
}

/// CSS class carrying the role color (red / blue-purple / yellow).
fn role_class(role: Role) -> &'static str {
    match role {
        Role::Attacker => "role-attacker",
        Role::Defender => "role-defender",
        Role::Support => "role-support",
    }
}

fn role_short(role: Role) -> &'static str {
    match role {
        Role::Attacker => "ATK",
        Role::Defender => "DEF",
        Role::Support => "SUP",
    }
}

fn status_label(status: HeroStatus) -> &'static str {
    match status {
        HeroStatus::Active => "ACTIVE",
        HeroStatus::Down | HeroStatus::DownUntilPreparation => "DOWN",
        HeroStatus::Purged => "PURGED",
    }
}
