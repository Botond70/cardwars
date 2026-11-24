use std::time::Duration;

use dioxus::desktop::{Config, WindowBuilder, use_window};
use dioxus::html::input_data::MouseButton;
use dioxus::prelude::*;
use gemknight::game::{
    AbilityEffect, Action, CardId, Game, GameConfig, GameError, HeroDefinition, HeroId, HeroStatus,
    ItemEffect, MixedCard, MixedCardKind, Phase, PlayerId, Role, ZONE_CAPACITY,
};
use gemknight::hero_abilities::Trigger;
use gemknight::portraits::portrait_uri;

const CSS: &str = include_str!("style.css");

const ZOOM_MIN: i32 = 50;
const ZOOM_MAX: i32 = 200;
const ZOOM_STEP: i32 = 5;
/// How long to wait before skipping a phase in which nothing can be done.
const AUTO_ADVANCE_DELAY: Duration = Duration::from_millis(300);

/// HTML drag-and-drop needs `dragover` to be cancelled for `drop` to fire.
/// Done once at document level so it works regardless of event timing.
const DND_SCRIPT: &str = r#"
if (!window.__gemknightDnd) {
  window.__gemknightDnd = true;
  document.addEventListener('dragover', (e) => e.preventDefault());
  document.addEventListener('drop', (e) => e.preventDefault());
}
"#;

fn main() {
    dioxus::LaunchBuilder::desktop()
        // The native file-drop handler swallows HTML drag events; we don't need it.
        .with_cfg(
            Config::new()
                .with_disable_drag_drop_handler(true)
                .with_menu(None)
                .with_window(
                    WindowBuilder::new()
                        .with_title("Gemknight")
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
    /// A hero from the reserve, to be summoned onto the field.
    Reserve(HeroId),
    /// A reserve hero dropped on the field that can take several roles;
    /// waiting for the player to pick one.
    Placing(HeroId),
    /// A hero on the field, about to attack an enemy.
    Hero(HeroId),
    /// A hero ability that needs a target (index into the hero's abilities).
    HeroAbility { hero: HeroId, ability: usize },
}

/// A place something can be dropped on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Spot {
    Own(HeroId),
    Enemy(HeroId),
    /// The active player's field as a whole.
    Field,
}

/// What dropping a held thing on a spot does.
enum Step {
    Do(Action),
    /// An ability got its source hero and now waits for a target.
    ChooseTarget {
        card: CardId,
        source: HeroId,
    },
    /// A reserve hero needs its role picked before it can be summoned.
    ChooseRole(HeroId),
}

fn resolve(game: &Game, player: PlayerId, held: Held, spot: Spot) -> Option<Step> {
    let step = match (held, spot) {
        (Held::Reserve(hero), Spot::Field) => match summon_roles(game, player, hero)[..] {
            [] => Step::Do(Action::Summon {
                hero,
                role: Role::Attacker,
            }),
            [role] => Step::Do(Action::Summon { hero, role }),
            _ => Step::ChooseRole(hero),
        },
        (Held::Hero(attacker), Spot::Enemy(target)) => {
            Step::Do(Action::Attack { attacker, target })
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
        ) => Step::Do(Action::PlayAbility {
            card,
            source,
            target: match spot {
                Spot::Own(hero) | Spot::Enemy(hero) => Some(hero),
                Spot::Field => None,
            },
        }),
        (Held::Card { card, source: None }, spot) => {
            let kind = game
                .hand_cards(player)?
                .into_iter()
                .find(|c| c.id == card)?
                .kind;
            match (kind, spot) {
                (MixedCardKind::Equipment { .. }, Spot::Own(hero)) => {
                    Step::Do(Action::Equip { card, hero })
                }
                (MixedCardKind::Item { .. }, Spot::Own(hero)) => Step::Do(Action::PlayItem {
                    card,
                    target: Some(hero),
                }),
                (MixedCardKind::Item { .. }, Spot::Field) => {
                    Step::Do(Action::PlayItem { card, target: None })
                }
                (MixedCardKind::Ability { .. }, Spot::Own(source)) => {
                    let untargeted = Action::PlayAbility {
                        card,
                        source,
                        target: None,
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

fn step_is_valid(game: &Game, player: PlayerId, step: &Step) -> bool {
    match *step {
        Step::Do(action) => game.can_perform(player, action),
        Step::ChooseTarget { card, source } => field_ids(game, player)
            .into_iter()
            .chain(field_ids(game, 1 - player))
            .any(|target| {
                game.can_perform(
                    player,
                    Action::PlayAbility {
                        card,
                        source,
                        target: Some(target),
                    },
                )
            }),
        Step::ChooseRole(_) => true,
    }
}

/// Roles a reserve (or special reserve) hero can be summoned into right now.
fn summon_roles(game: &Game, player: PlayerId, hero: HeroId) -> Vec<Role> {
    Game::ROLES
        .into_iter()
        .filter(|&role| game.can_perform(player, Action::Summon { hero, role }))
        .collect()
}

fn valid_spots(game: &Game, player: PlayerId, held: Held) -> Vec<Spot> {
    field_ids(game, player)
        .into_iter()
        .map(Spot::Own)
        .chain(field_ids(game, 1 - player).into_iter().map(Spot::Enemy))
        .chain(std::iter::once(Spot::Field))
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
    held: Signal<Option<Held>>,
    message: Signal<Option<String>>,
    drop_handled: Signal<bool>,
    dock: Signal<Option<DockTab>>,
    /// The hero shown in the full-screen inspector: (owner, hero).
    inspect: Signal<Option<(PlayerId, HeroId)>>,
    /// The hero card whose ability buttons are revealed: (owner, hero).
    open_abilities: Signal<Option<(PlayerId, HeroId)>>,
}

/// Which overlay drawer is open over the fields.
#[derive(Clone, Copy, Debug, PartialEq)]
enum DockTab {
    Hand,
    Reserve,
}

impl Table {
    fn act(mut self, action: Action) {
        let player = self.game.peek().active_player();
        let result = self.game.write().perform(player, action);
        match result {
            Ok(()) => {
                self.held.set(None);
                self.message.set(None);
            }
            Err(err) => self.message.set(Some(error_text(&err))),
        }
    }

    fn advance(mut self) {
        self.held.set(None);
        let turn_before = self.game.peek().turn();
        let result = self.game.write().advance_phase();
        self.message.set(result.err().map(|err| error_text(&err)));
        // Hot-seat: don't flash the next player's hand at the previous one.
        if self.game.peek().turn() != turn_before {
            self.dock.set(None);
        }
    }

    fn toggle_dock(mut self, tab: DockTab) {
        let next = if *self.dock.peek() == Some(tab) {
            None
        } else {
            Some(tab)
        };
        self.dock.set(next);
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

    /// Throws away the current game and deals a fresh one.
    fn restart(mut self) {
        self.game.set(load_game());
        self.held.set(None);
        self.message.set(None);
        self.dock.set(None);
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

    fn toggle_abilities(mut self, owner: PlayerId, hero: HeroId) {
        let next = if *self.open_abilities.peek() == Some((owner, hero)) {
            None
        } else {
            Some((owner, hero))
        };
        self.open_abilities.set(next);
    }

    /// Uses a hero ability straight away, or picks it up to choose a target.
    fn use_hero_ability(mut self, hero: HeroId, ability: usize, needs_target: bool) {
        if needs_target {
            self.inspect.set(None);
            self.dock.set(None);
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
            Some(Step::ChooseRole(hero)) => {
                self.held.set(Some(Held::Placing(hero)));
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

#[component]
fn App() -> Element {
    let game = use_signal(load_game);
    let mut zoom = use_signal(|| 100);
    // Restarting asks once before throwing the game away.
    let mut confirm_restart = use_signal(|| false);
    let held = use_signal(|| None::<Held>);
    let message = use_signal(|| None::<String>);
    let drop_handled = use_signal(|| false);
    let dock = use_signal(|| None::<DockTab>);
    let inspect = use_signal(|| None::<(PlayerId, HeroId)>);
    let open_abilities = use_signal(|| None::<(PlayerId, HeroId)>);
    let window = use_window();
    let table = use_context_provider(|| Table {
        game,
        held,
        message,
        drop_handled,
        dock,
        inspect,
        open_abilities,
    });

    use_effect(|| {
        document::eval(DND_SCRIPT);
    });

    // Skip phases where the active player has nothing to do. The effect re-runs
    // whenever the game changes; the delayed task only advances if the game is
    // still in the same turn/phase it was scheduled for (so a manual click in
    // the meantime doesn't cause a double advance).
    use_effect(move || {
        let snapshot = game.read();
        let scheduled_for = (snapshot.turn(), snapshot.phase());
        let idle = snapshot.phase() != Phase::GameOver && !snapshot.has_available_action();
        drop(snapshot);
        if idle {
            spawn(async move {
                tokio::time::sleep(AUTO_ADVANCE_DELAY).await;
                let unchanged = {
                    let current = table.game.peek();
                    (current.turn(), current.phase()) == scheduled_for
                };
                if unchanged {
                    table.advance();
                }
            });
        }
    });

    let snapshot = game.read();
    let active_player = snapshot.active_player();
    let opponent = 1 - active_player;
    let phase = snapshot.phase();
    let phase_label = phase_label(phase);
    let turn = snapshot.turn();
    let game_over = phase == Phase::GameOver;
    let idle = !game_over && !snapshot.has_available_action();
    let held_now = held();
    let targets = held_now
        .map(|h| valid_spots(&snapshot, active_player, h))
        .unwrap_or_default();
    let hint = held_now.map(|h| held_hint(&snapshot, active_player, h));
    let placing = match held_now {
        Some(Held::Placing(hero)) => Some((hero, summon_roles(&snapshot, active_player, hero))),
        _ => None,
    };
    let active_view = player_view(&snapshot, active_player);
    let opponent_view = player_view(&snapshot, opponent);
    let winner = snapshot.winner();
    let inspected = inspect().and_then(|(owner, hero)| {
        let view = hero_view(&snapshot, owner, hero)?;
        let commander = snapshot.commander_id(owner) == Some(hero);
        Some((view, commander))
    });
    drop(snapshot);

    let zoom_value = zoom();
    let advance_label = if phase == Phase::End {
        "END TURN"
    } else {
        "NEXT PHASE"
    };
    let hand = active_view.hand.clone();
    let reserve = active_view.reserve.clone();

    rsx! {
        document::Title { "Gemknight" }
        style { {CSS} }
        main {
            class: if held_now.is_some() { "page-shell holding" } else { "page-shell" },
            tabindex: "0",
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    if table.inspect.peek().is_some() {
                        table.close_inspect();
                    } else if table.held.peek().is_some() {
                        table.cancel();
                    } else {
                        table.dock.clone().set(None);
                    }
                }
            },
            header {
                class: "topbar",
                // Acts as the window title bar: drag to move, double-click to maximize.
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
                span { class: "wordmark", "GEMKNIGHT" }
                div {
                    class: "turn-marker",
                    onmousedown: move |event| event.stop_propagation(),
                    ondoubleclick: move |event| event.stop_propagation(),
                    span { class: "turn-marker-gem", "✦" }
                    span { "TURN {turn}" }
                    strong { "{phase_label}" }
                    span { "PLAYER {active_player + 1}" }
                    button {
                        class: "advance-button",
                        disabled: game_over,
                        onclick: move |_| table.advance(),
                        "{advance_label} ›"
                    }
                    if let Some(winner) = winner {
                        span { class: "winner-note", "PLAYER {winner + 1} WINS" }
                    } else if idle {
                        span { class: "auto-advance-note", "NO ACTIONS · SKIPPING" }
                    }
                }
                div {
                    class: "restart-control",
                    onmousedown: move |event| event.stop_propagation(),
                    ondoubleclick: move |event| event.stop_propagation(),
                    if confirm_restart() {
                        span { class: "restart-question", "DISCARD THIS GAME?" }
                        button {
                            class: "restart-button restart-confirm",
                            onclick: move |_| {
                                confirm_restart.set(false);
                                table.restart();
                            },
                            "NEW GAME"
                        }
                        button {
                            class: "restart-button",
                            onclick: move |_| confirm_restart.set(false),
                            "KEEP PLAYING"
                        }
                    } else {
                        button {
                            class: "restart-button",
                            title: "Start a new game",
                            onclick: move |_| confirm_restart.set(true),
                            "↻ RESTART"
                        }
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
            section {
                class: "table-layout",
                aria_label: "Two-player game table",
                style: "zoom: {zoom_value}%;",
                FieldRow {
                    key: "{opponent}",
                    view: opponent_view,
                    name: format!("PLAYER {} · OPPONENT", opponent + 1),
                    active: false,
                    held: held_now,
                    targets: targets.clone(),
                }
                div { class: "center-rail",
                    if let Some(hint) = hint.clone() {
                        span { class: "action-hint", "{hint}" }
                        if let Some((hero, roles)) = placing {
                            for role in roles {
                                button {
                                    class: "chip-button role-button {role_class(role)}",
                                    onclick: move |_| table.act(Action::Summon { hero, role }),
                                    "{role_label(role)}"
                                }
                            }
                        }
                        button { class: "chip-button", onclick: move |_| table.cancel(), "CANCEL (ESC)" }
                    }
                    if let Some(text) = message() {
                        span { class: "rail-error", "{text}" }
                    }
                    if hint.is_none() && message().is_none() {
                        div { class: "rail-line" }
                    }
                }
                FieldRow {
                    key: "{active_player}",
                    view: active_view,
                    name: format!("PLAYER {} · YOUR TURN", active_player + 1),
                    active: true,
                    held: held_now,
                    targets,
                }
            }
            Dock { hand, reserve, open: dock(), held: held_now }
            if let Some((hero, commander)) = inspected {
                HeroInspector { hero, commander }
            }
        }
    }
}

fn load_game() -> Game {
    let root = env!("CARGO_MANIFEST_DIR");
    let mut game = Game::from_yaml_files(
        format!("{root}/data/cards.yaml"),
        format!("{root}/data/decks.yaml"),
        GameConfig {
            starting_hand_size: 5,
            ..GameConfig::default()
        },
    )
    .expect("bundled card catalog and decks should be valid");
    game.load_hero_abilities(format!("{root}/data/abilities.yaml"))
        .expect("bundled hero abilities should be valid");
    game
}

// ---------------------------------------------------------------------------
// View models
// ---------------------------------------------------------------------------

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
}

#[derive(Clone, PartialEq)]
struct ReserveView {
    definition: HeroDefinition,
    portrait: String,
    special: bool,
    /// Roles this hero can legally be summoned into right now.
    summon_roles: Vec<Role>,
}

#[derive(Clone, PartialEq)]
struct CardView {
    card: MixedCard,
    effect: String,
    playable: bool,
    /// Set when the card needs no choices and can be played straight away.
    instant: Option<Action>,
}

#[derive(Clone, PartialEq)]
struct PlayerView {
    commander: Option<HeroView>,
    commander_deployable: bool,
    /// Non-commander heroes, grouped attacker → defender → support.
    field: Vec<HeroView>,
    frontline: usize,
    support: usize,
    reserve: Vec<ReserveView>,
    hand: Vec<CardView>,
    supply: u16,
    deck_size: usize,
    purgatory: usize,
}

fn hero_view(game: &Game, player: PlayerId, hero: HeroId) -> Option<HeroView> {
    let definition = game.hero_definition(player, hero)?;
    let role = game.hero_role(player, hero);
    let role_options = definition
        .roles
        .iter()
        .copied()
        .filter(|&role| game.can_perform(player, Action::ChangeRole { hero, role }))
        .collect();
    Some(HeroView {
        owner: player,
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
        definition,
    })
}

fn player_view(game: &Game, player: PlayerId) -> PlayerView {
    let commander_id = game.commander_id(player).unwrap_or_default();
    let field = game.field(player).unwrap_or_default();
    let frontline = field
        .iter()
        .filter(|(_, role, _)| role.is_frontline())
        .count();
    let support = field.len() - frontline;
    let mut field: Vec<HeroView> = field
        .iter()
        .filter(|(id, _, _)| *id != commander_id)
        .filter_map(|(id, _, _)| hero_view(game, player, *id))
        .collect();
    field.sort_by_key(|hero| hero.role.map(role_order));
    let reserve_view = |definition: HeroDefinition, special: bool| ReserveView {
        portrait: portrait_uri(player, definition.id),
        summon_roles: summon_roles(game, player, definition.id),
        special,
        definition,
    };
    let reserve = game
        .hero_reserve(player)
        .unwrap_or_default()
        .into_iter()
        .map(|hero| reserve_view(hero, false))
        .chain(
            game.special_hero_reserve(player)
                .unwrap_or_default()
                .into_iter()
                .map(|hero| reserve_view(hero, true)),
        )
        .collect();
    let playable = game.playable_cards(player);
    let hand = game
        .hand_cards(player)
        .unwrap_or_default()
        .into_iter()
        .map(|card| {
            let instant = match card.kind {
                MixedCardKind::Item { .. } => Some(Action::PlayItem {
                    card: card.id,
                    target: None,
                }),
                _ => None,
            }
            .filter(|&action| game.can_perform(player, action));
            CardView {
                effect: card_effect_text(game, player, &card.kind),
                playable: playable.contains(&card.id),
                instant,
                card,
            }
        })
        .collect();

    PlayerView {
        commander: hero_view(game, player, commander_id),
        commander_deployable: game.can_perform(player, Action::DeployCommander),
        field,
        frontline,
        support,
        reserve,
        hand,
        supply: game.supply(player).unwrap_or_default(),
        deck_size: game.deck_size(player).unwrap_or_default(),
        purgatory: game.purgatory(player).map_or(0, |heroes| heroes.len()),
    }
}

// ---------------------------------------------------------------------------
// Components
// ---------------------------------------------------------------------------

/// One player's side of the table: commander plus the shared hero field.
/// Hands and reserves are deliberately not shown here (see [`Dock`]).
#[component]
fn FieldRow(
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
                    span { "RESERVE " strong { "{view.reserve.len()}" } }
                    span { "DECK " strong { "{view.deck_size}" } }
                    span { title: "Purgatórium", "PURGATORY " strong { "{view.purgatory}" } }
                }
            }
            div { class: "player-board",
                section { class: "commander-zone", aria_label: "{name} commander",
                    if let Some(hero) = view.commander {
                        HeroCard { hero, commander: true, active, held, targets: targets.clone() }
                    } else {
                        EmptySlot { label: "Commander unavailable" }
                    }
                    if active && view.commander_deployable {
                        button {
                            class: "chip-button deploy-button",
                            onclick: move |_| table.act(Action::DeployCommander),
                            "DEPLOY COMMANDER"
                        }
                    }
                }
                FieldZone {
                    heroes: view.field,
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

/// Dismissible drawers over the bottom of the table holding the active
/// player's hand and hero reserve. They tuck away while something is held so
/// the field underneath is free to drop on.
#[component]
fn Dock(
    hand: Vec<CardView>,
    reserve: Vec<ReserveView>,
    open: Option<DockTab>,
    held: Option<Held>,
) -> Element {
    let table = use_context::<Table>();
    let playable = hand.iter().filter(|card| card.playable).count();
    let summonable = reserve
        .iter()
        .filter(|hero| !hero.summon_roles.is_empty())
        .count();
    let dock_class = if held.is_some() {
        "dock retracted"
    } else {
        "dock"
    };
    let tab_class = |tab: DockTab| {
        if open == Some(tab) {
            "dock-tab open"
        } else {
            "dock-tab"
        }
    };

    rsx! {
        div { class: "{dock_class}",
            div { class: "dock-tabs",
                button {
                    class: tab_class(DockTab::Hand),
                    onclick: move |_| table.toggle_dock(DockTab::Hand),
                    "HAND {hand.len()}"
                    if playable > 0 { span { class: "dock-badge", "{playable} PLAYABLE" } }
                }
                button {
                    class: tab_class(DockTab::Reserve),
                    onclick: move |_| table.toggle_dock(DockTab::Reserve),
                    "RESERVE {reserve.len()}"
                    if summonable > 0 { span { class: "dock-badge", "{summonable} READY" } }
                }
            }
            if let Some(tab) = open {
                div { class: "dock-panel",
                    button {
                        class: "dock-close",
                        aria_label: "Close",
                        onclick: move |_| table.dock.clone().set(None),
                        "×"
                    }
                    match tab {
                        DockTab::Hand => rsx! {
                            if hand.is_empty() {
                                div { class: "empty-hand", "No cards in hand" }
                            } else {
                                div { class: "hand-list",
                                    for card in hand {
                                        HandCard { key: "{card.card.id}", card, active: true, held }
                                    }
                                }
                            }
                        },
                        DockTab::Reserve => rsx! {
                            if reserve.is_empty() {
                                div { class: "empty-hand", "Reserve is empty" }
                            } else {
                                div { class: "reserve-list",
                                    for hero in reserve {
                                        ReserveHero { key: "{hero.definition.id}", hero, active: true, held }
                                    }
                                }
                            }
                        },
                    }
                }
            }
        }
    }
}

/// All of a player's non-commander heroes in one area. Roles are shown by
/// the colored corner on each card rather than by separate lanes.
#[component]
fn FieldZone(
    heroes: Vec<HeroView>,
    frontline: usize,
    support: usize,
    active: bool,
    held: Option<Held>,
    targets: Vec<Spot>,
) -> Element {
    let table = use_context::<Table>();
    let is_target = active && targets.contains(&Spot::Field);
    let class_name = if is_target {
        "field-zone drop-target"
    } else {
        "field-zone"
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
            div { class: "field-heading",
                span { "FIELD" }
                span { class: "field-capacity",
                    span { class: "legend-dot role-attacker" }
                    span { class: "legend-dot role-defender" }
                    "FRONT {frontline}/{ZONE_CAPACITY}"
                }
                span { class: "field-capacity",
                    span { class: "legend-dot role-support" }
                    "SUPPORT {support}/{ZONE_CAPACITY}"
                }
            }
            if heroes.is_empty() {
                div { class: "field-empty",
                    if is_target { "DROP HERE" } else { "No heroes deployed" }
                }
            } else {
                div { class: "hero-field",
                    for hero in heroes {
                        HeroCard { key: "{hero.definition.id}", hero, commander: false, active, held, targets: targets.clone() }
                    }
                }
            }
        }
    }
}

#[component]
fn HeroCard(
    hero: HeroView,
    commander: bool,
    active: bool,
    held: Option<Held>,
    targets: Vec<Spot>,
) -> Element {
    let table = use_context::<Table>();
    let id = hero.definition.id;
    let on_field = hero.status.is_some();
    let spot = if active {
        Spot::Own(id)
    } else {
        Spot::Enemy(id)
    };
    let is_target = on_field && targets.contains(&spot);
    let is_held = held == Some(Held::Hero(id))
        || matches!(held, Some(Held::Card { source: Some(source), .. }) if source == id)
        || matches!(held, Some(Held::HeroAbility { hero, .. }) if hero == id);
    let owner = hero.owner;
    let abilities_open = *table.open_abilities.read() == Some((owner, id));
    let pickable = active && hero.can_attack;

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
    match hero.status {
        Some(HeroStatus::Down | HeroStatus::DownUntilPreparation) => classes.push("is-down"),
        Some(HeroStatus::Purged) => classes.push("is-purged"),
        _ => {}
    }
    let class_name = classes.join(" ");
    let role_text = hero.role.map(role_label).unwrap_or("NOT DEPLOYED");
    let status_text = hero.status.map(status_label).unwrap_or("RESERVE");
    let genome_text = match hero.genome {
        Some(genome) => format!("{genome}/{}", hero.definition.genome),
        None => hero.definition.genome.to_string(),
    };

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
                if on_field && is_target {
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
                if commander { span { class: "commander-seal", "✦ ANOINTED" } }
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
            if active && (hero.can_attack || !hero.role_options.is_empty()) {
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
                    for role in hero.role_options.clone() {
                        button {
                            class: "chip-button role-button {role_class(role)}",
                            title: "Change role to {role_label(role)}",
                            onclick: move |event| {
                                event.stop_propagation();
                                table.act(Action::ChangeRole { hero: id, role });
                            },
                            "→ {role_short(role)}"
                        }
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
fn HeroInspector(hero: HeroView, commander: bool) -> Element {
    let table = use_context::<Table>();
    let id = hero.definition.id;
    let definition = hero.definition.clone();
    let role_class_name = hero.role.map(role_class).unwrap_or("");
    let role_text = hero.role.map(role_label).unwrap_or("NOT DEPLOYED");
    let status_text = hero.status.map(status_label).unwrap_or("RESERVE");
    let roles = definition
        .roles
        .iter()
        .map(|role| role_label(*role))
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
                        "PLAYER {hero.owner + 1}"
                        if commander { " · COMMANDER" }
                    }
                    h1 { "{definition.name}" }
                    p { class: "inspector-roles", "{roles}" }
                    dl { class: "inspector-facts",
                        div { dt { "Attack" } dd { "{hero.attack}" small { "{attack_note}" } } }
                        div { dt { "Defense" } dd { "{hero.defense}" small { "{defense_note}" } } }
                        div { dt { "Genome" } dd { "{genome_text}" } }
                        div { dt { "Status" } dd { "{status_text}" } }
                        div { dt { "Summon cost" } dd { "{definition.summon_cost} supply" } }
                        div { dt { "Upkeep" } dd { "{definition.upkeep_cost} supply" } }
                        div { dt { "Production" } dd { "{definition.supply_production} supply" } }
                        if let Some(equipment) = hero.equipment.clone() {
                            div { dt { "Equipment" } dd { "{equipment}" } }
                        }
                    }
                    h3 { "ABILITIES" }
                    if hero.abilities.is_empty() {
                        p { class: "inspector-empty", "This hero has no abilities." }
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

#[component]
fn ReserveHero(hero: ReserveView, active: bool, held: Option<Held>) -> Element {
    let table = use_context::<Table>();
    let id = hero.definition.id;
    let summonable = active && !hero.summon_roles.is_empty();
    let roles = hero
        .definition
        .roles
        .iter()
        .map(|role| role_label(*role))
        .collect::<Vec<_>>()
        .join(" · ");
    let role_text = if hero.special {
        format!("SPECIAL · {roles}")
    } else {
        roles
    };
    let mut classes = vec!["reserve-hero"];
    if summonable {
        classes.push("pickable");
    }
    if held == Some(Held::Reserve(id)) {
        classes.push("held");
    }
    let class_name = classes.join(" ");

    rsx! {
        div {
            class: "{class_name}",
            draggable: if summonable { "true" } else { "false" },
            ondragstart: move |_| table.start_drag(Held::Reserve(id)),
            ondragend: move |_| table.end_drag(),
            onclick: move |_| {
                if summonable {
                    table.toggle(Held::Reserve(id));
                }
            },
            img {
                class: "reserve-portrait",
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
            div { class: "reserve-text",
                span { class: "reserve-name", "{hero.definition.name}" }
                span { class: "reserve-role", "{role_text}" }
                span { class: "reserve-stats",
                    "ATK {hero.definition.attack} · DEF {hero.definition.defense} · GEN {hero.definition.genome}"
                }
            }
            div { class: "reserve-side",
                span { class: "reserve-cost", "{hero.definition.summon_cost} SUP" }
                if summonable {
                    div { class: "reserve-actions",
                        for role in hero.summon_roles.clone() {
                            button {
                                class: "chip-button role-button {role_class(role)}",
                                title: "Summon as {role_label(role)}",
                                onclick: move |event| {
                                    event.stop_propagation();
                                    table.act(Action::Summon { hero: id, role });
                                },
                                "+ {role_short(role)}"
                            }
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
    let playable = active && card.playable;
    let is_held = matches!(held, Some(Held::Card { card, .. }) if card == id);
    let mut classes = vec!["hand-card".to_string(), format!("{accent}-card")];
    if playable {
        classes.push("playable".into());
    }
    if is_held {
        classes.push("held".into());
    }
    let class_name = classes.join(" ");
    let instant = card.instant;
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
                span { class: "mixed-card-id", "C-{id}" }
                span { class: "mixed-card-cost", "{cost}" }
            }
            span { class: "mixed-card-symbol", "{symbol}" }
            strong { "{card.card.name}" }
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

fn card_effect_text(game: &Game, player: PlayerId, kind: &MixedCardKind) -> String {
    match kind {
        MixedCardKind::Ability { effect, .. } => match effect {
            AbilityEffect::Attack { power } => {
                format!("Combat: the source hero attacks with +{power} power.")
            }
            AbilityEffect::RestoreGenome { amount } => format!("Restore {amount} genome."),
            AbilityEffect::GenerateSupply { amount } => format!("Gain {amount} supply."),
            AbilityEffect::RecoverHero => "Recover one of your downed heroes.".into(),
            AbilityEffect::SummonSpecial { hero, role } => {
                let name = game
                    .hero_definition(player, *hero)
                    .map(|definition| definition.name)
                    .unwrap_or_else(|| format!("hero {hero}"));
                format!("Summon {name} as {}.", role_label(*role).to_lowercase())
            }
        },
        MixedCardKind::Item { effect } => match effect {
            ItemEffect::DrawCards { amount } => format!("Draw {amount} card(s)."),
            ItemEffect::RestoreGenome { amount } => {
                format!("Restore {amount} genome on a hero.")
            }
            ItemEffect::GenerateSupply { amount } => format!("Gain {amount} supply."),
            ItemEffect::RecoverHero => "Recover one of your downed heroes.".into(),
        },
        MixedCardKind::Equipment {
            attack_bonus,
            defense_bonus,
        } => format!("Equip: {attack_bonus:+} ATK, {defense_bonus:+} DEF."),
    }
}

fn held_hint(game: &Game, player: PlayerId, held: Held) -> String {
    let hero_name = |hero: HeroId| {
        game.hero_definition(player, hero)
            .map(|definition| definition.name)
            .unwrap_or_default()
    };
    match held {
        Held::Reserve(hero) => format!("Summoning {} — drop it on your field.", hero_name(hero)),
        Held::Placing(hero) => format!("Summon {} as:", hero_name(hero)),
        Held::Hero(hero) => format!("{} — drop on an enemy hero to attack.", hero_name(hero)),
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
        GameError::HeroUnavailable => "That hero can't do that right now.".into(),
        GameError::CannotAttack => "That hero can't attack right now.".into(),
        GameError::InvalidTarget => "That's not a valid target.".into(),
        GameError::InvalidRole => "That hero can't take that role.".into(),
        GameError::AlreadyChangedRole => "That hero already changed role this turn.".into(),
        GameError::CommanderNotDeployable => {
            "The commander can only deploy when no other hero can be summoned.".into()
        }
        GameError::GameFinished => "The game is over.".into(),
        GameError::InvalidCardType => "That card can't be used that way.".into(),
        GameError::AbilityAlreadyUsed => "That ability was already used this turn.".into(),
        GameError::AbilityNotActivatable => "Reactions fire on their own.".into(),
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

fn role_order(role: Role) -> u8 {
    match role {
        Role::Attacker => 0,
        Role::Defender => 1,
        Role::Support => 2,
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
