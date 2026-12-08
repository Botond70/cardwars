//! The deckbuilder: a logged-in account's page for creating, editing and
//! deleting custom decks, built from the card catalog and saved to the
//! server (`gemknight-server`'s `/api/decks`), ready to pick later in the
//! lobby next to the presets.

use std::collections::HashMap;

use dioxus::prelude::*;
use gemknight::ruleset::Ruleset;
use gemknight::game::{
    CardCatalog, CardId, DeckList, HeroDefinition, HeroId, MixedCard, MixedCardKind,
    catalog_from_yaml, deck_limit_violations,
};
use gemknight::portraits::portrait_uri;
use gemknight_api::{
    DeckId, HERO_DECK_MAX, LimitKind, LimitViolation, MIXED_DECK_SIZE, SPECIAL_DECK_MAX,
    STANDARD_CARD_LIMIT, STANDARD_HERO_LIMIT, SavedDeck, validate_deck_shape,
};

use crate::online::Client;
use crate::{Stat, card_effect_text, card_hero_ids, card_owners, role_label, taunt_description, trait_text};

/// A deck under construction: the same shape as [`DeckList`], but with card
/// copies tallied by id instead of repeated, so a stepper can adjust one at
/// a time.
#[derive(Clone, Debug, PartialEq)]
struct Draft {
    /// `Some` while editing an already-saved deck; `None` for a new one.
    id: Option<DeckId>,
    name: String,
    commander: Option<HeroId>,
    hero_ids: Vec<HeroId>,
    special_hero_ids: Vec<HeroId>,
    card_counts: HashMap<CardId, u32>,
    /// Told to the player: cards dropped on opening because they've left
    /// the game.
    retired: Option<String>,
}

impl Draft {
    fn new() -> Self {
        Self {
            id: None,
            name: String::new(),
            commander: None,
            hero_ids: Vec::new(),
            special_hero_ids: Vec::new(),
            card_counts: HashMap::new(),
            retired: None,
        }
    }

    /// Cards no longer in `catalog` are left out: they have no tile, so they
    /// could never be removed by hand and the deck could never be saved.
    fn from_saved(saved: &SavedDeck, catalog: &CardCatalog) -> Self {
        let retired = crate::retired_card_problem(&saved.deck);
        let mut card_counts = HashMap::new();
        for &id in saved
            .deck
            .card_ids
            .iter()
            .filter(|&&id| catalog.mixed_cards.iter().any(|card| card.catalog_id == id))
        {
            *card_counts.entry(id).or_insert(0) += 1;
        }
        Self {
            id: Some(saved.id),
            name: saved.deck.name.clone(),
            commander: Some(saved.deck.commander),
            hero_ids: saved.deck.hero_ids.clone(),
            special_hero_ids: saved.deck.special_hero_ids.clone(),
            card_counts,
            retired,
        }
    }

    fn card_total(&self) -> u32 {
        self.card_counts.values().sum()
    }

    fn card_ids(&self) -> Vec<CardId> {
        let mut card_ids = Vec::new();
        for (&id, &count) in &self.card_counts {
            card_ids.extend(std::iter::repeat_n(id, count as usize));
        }
        card_ids
    }

    /// The commander is chosen at the start of a match, so the deck only
    /// stores a default: the starred hero if there is one, otherwise the
    /// first hero in the deck. Shape problems (including an empty hero deck)
    /// are left for [`validate_deck_shape`] to describe.
    fn to_deck_list(&self, catalog: &CardCatalog) -> DeckList {
        DeckList {
            name: self.name.trim().to_string(),
            // Without an eligible hero the deck still saves; it just can't
            // start a match until one is added.
            commander: self
                .default_commander(catalog)
                .or_else(|| self.hero_ids.first().copied())
                .unwrap_or_default(),
            hero_ids: self.hero_ids.clone(),
            special_hero_ids: self.special_hero_ids.clone(),
            card_ids: self.card_ids(),
        }
    }

    fn default_commander(&self, catalog: &CardCatalog) -> Option<HeroId> {
        let eligible = |id: &HeroId| self.hero_ids.contains(id) && may_command(catalog, *id);
        self.commander
            .filter(eligible)
            .or_else(|| self.hero_ids.iter().copied().find(eligible))
    }
}

/// Whether the newest rules let this hero be commander.
fn may_command(catalog: &CardCatalog, id: HeroId) -> bool {
    let rules = Ruleset::newest(&crate::rulesets());
    catalog
        .heroes
        .iter()
        .any(|hero| hero.id == id && rules.can_command(&hero.rank))
}

/// What a click in the catalog grids/list selected.
#[derive(Clone, Copy, PartialEq)]
enum Selection {
    Hero(HeroId),
    Special(HeroId),
    Card(CardId),
}

/// What's currently popped up over the editor, if anything.
#[derive(Clone, Copy, PartialEq)]
enum Overlay {
    Menu(Selection),
    Artwork(HeroId),
    Preview(Selection),
}

/// Resolves a hero or special-hero id to its name from the catalog, for
/// [`card_effect_text`]/[`card_owners`] — the deckbuilder has no live
/// `Game` to ask instead. Equipment's `heroes` restriction can list a
/// special hero's id (e.g. Fortivar fits heroes `[6, 50]`, and 50 is Baron
/// Ciambron's Giganto form), so both catalogs are searched.
fn catalog_hero_name(catalog: &CardCatalog, id: HeroId) -> Option<String> {
    catalog
        .heroes
        .iter()
        .chain(catalog.special_heroes.iter())
        .find(|hero| hero.id == id)
        .map(|hero| hero.name.clone())
}

#[component]
pub fn DeckbuilderScreen(token: String, on_close: EventHandler<()>) -> Element {
    let client = use_context::<Client>();
    let catalog = use_hook(|| {
        catalog_from_yaml(&crate::read_data(gemknight::card_set::CardSet::CURRENT.cards_file()))
            .expect("bundled cards.yaml should be valid")
    });
    let mut decks = use_signal(|| None::<Result<Vec<SavedDeck>, String>>);
    let mut draft = use_signal(|| None::<Draft>);
    let mut busy = use_signal(|| false);
    let mut error = use_signal(|| None::<String>);

    use_future({
        let client = client.clone();
        let token = token.clone();
        move || {
            let client = client.clone();
            let token = token.clone();
            async move {
                decks.set(Some(client.decks(&token).await));
            }
        }
    });

    let save = {
        let catalog = catalog.clone();
        let client = client.clone();
        let token = token.clone();
        move |_: ()| {
            let Some(deck) = draft.peek().as_ref().map(|draft| draft.to_deck_list(&catalog)) else {
                return;
            };
            if let Err(problem) = validate_deck_shape(&deck) {
                error.set(Some(problem));
                return;
            }
            let id = draft.peek().as_ref().and_then(|draft| draft.id);
            let client = client.clone();
            let token = token.clone();
            busy.set(true);
            error.set(None);
            spawn(async move {
                let saved = match id {
                    Some(id) => client.update_deck(&token, id, &deck).await,
                    None => client.save_deck(&token, &deck).await,
                };
                busy.set(false);
                match saved {
                    Ok(_) => {
                        draft.set(None);
                        decks.set(Some(client.decks(&token).await));
                    }
                    Err(problem) => error.set(Some(problem)),
                }
            });
        }
    };

    let delete = {
        let client = client.clone();
        let token = token.clone();
        move |id: DeckId| {
            let client = client.clone();
            let token = token.clone();
            busy.set(true);
            error.set(None);
            spawn(async move {
                let result = client.delete_deck(&token, id).await;
                busy.set(false);
                match result {
                    Ok(()) => decks.set(Some(client.decks(&token).await)),
                    Err(problem) => error.set(Some(problem)),
                }
            });
        }
    };

    rsx! {
        main { class: "page-shell",
            crate::TopBar { div { class: "topbar-spacer" } }
            section { class: "lobby",
                div { class: "lobby-intro",
                    h1 { "DECKS" }
                    p { "Build your own decks from the full catalog, save them, then pick them from the lobby." }
                }
                if let Some(current) = draft() {
                    DeckEditor {
                        catalog: catalog.clone(),
                        draft: current,
                        on_change: move |updated| draft.set(Some(updated)),
                        on_cancel: move |_| {
                            draft.set(None);
                            error.set(None);
                        },
                        on_save: save,
                        busy: busy(),
                        error: error(),
                    }
                } else {
                    div { class: "deck-toolbar",
                        button { class: "seat-button seat-secondary", onclick: move |_| on_close.call(()), "‹ CLOSE" }
                        button {
                            class: "seat-button",
                            onclick: move |_| {
                                error.set(None);
                                draft.set(Some(Draft::new()));
                            },
                            "+ NEW DECK"
                        }
                    }
                    match decks() {
                        None => rsx! { p { class: "lobby-note", "Loading…" } },
                        Some(Err(problem)) => rsx! { p { class: "lobby-error", "{problem}" } },
                        Some(Ok(list)) if list.is_empty() => rsx! {
                            p { class: "lobby-note", "No decks of your own yet." }
                        },
                        Some(Ok(list)) => rsx! {
                            div { class: "deck-list",
                                for saved in list {
                                    {
                                        let edit_target = saved.clone();
                                        let edit_catalog = catalog.clone();
                                        let outdated = crate::retired_card_problem(&saved.deck).is_some();
                                        let delete_id = saved.id;
                                        let mut delete = delete.clone();
                                        rsx! {
                                            div { key: "{saved.id}", class: "deck-row",
                                                div { class: "deck-row-info",
                                                    span { class: "deck-row-name",
                                                        "{saved.deck.name}"
                                                        if !saved.validity.valid {
                                                            span { class: "deck-editor-warning", " ⚠ INVALID" }
                                                        }
                                                        if outdated {
                                                            span { class: "deck-editor-warning", " ⚠ HAS REMOVED CARDS" }
                                                        }
                                                    }
                                                    span { class: "deck-row-meta",
                                                        "{saved.deck.hero_ids.len()} heroes · {saved.deck.special_hero_ids.len()} special · {saved.deck.card_ids.len()} cards"
                                                    }
                                                }
                                                button {
                                                    class: "seat-button match-button",
                                                    onclick: move |_| {
                                                        error.set(None);
                                                        draft.set(Some(Draft::from_saved(&edit_target, &edit_catalog)));
                                                    },
                                                    "EDIT"
                                                }
                                                button {
                                                    class: "seat-button seat-secondary match-button",
                                                    disabled: busy(),
                                                    onclick: move |_| delete(delete_id),
                                                    "DELETE"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        },
                    }
                    if let Some(text) = error() {
                        p { class: "lobby-error", "{text}" }
                    }
                }
            }
        }
    }
}

#[component]
fn DeckEditor(
    catalog: CardCatalog,
    draft: Draft,
    on_change: EventHandler<Draft>,
    on_cancel: EventHandler<()>,
    on_save: EventHandler<()>,
    busy: bool,
    error: Option<String>,
) -> Element {
    let mut overlay = use_signal(|| None::<Overlay>);
    let mut card_search = use_signal(String::new);
    let mut only_deck_heroes = use_signal(|| true);
    let mut archetype_filter = use_signal(|| None::<String>);
    let toggle_hero = {
        let draft = draft.clone();
        move |id: HeroId| {
            let mut next = draft.clone();
            if let Some(pos) = next.hero_ids.iter().position(|&h| h == id) {
                next.hero_ids.remove(pos);
                if next.commander == Some(id) {
                    next.commander = None;
                }
            } else if next.hero_ids.len() < HERO_DECK_MAX {
                next.hero_ids.push(id);
            }
            on_change.call(next);
        }
    };
    let set_commander = {
        let draft = draft.clone();
        move |id: HeroId| {
            let mut next = draft.clone();
            next.commander = Some(id);
            on_change.call(next);
        }
    };
    let toggle_special = {
        let draft = draft.clone();
        move |id: HeroId| {
            let mut next = draft.clone();
            if let Some(pos) = next.special_hero_ids.iter().position(|&h| h == id) {
                next.special_hero_ids.remove(pos);
            } else if next.special_hero_ids.len() < SPECIAL_DECK_MAX {
                next.special_hero_ids.push(id);
            }
            on_change.call(next);
        }
    };
    let adjust_card = {
        let draft = draft.clone();
        let allowed: HashMap<CardId, u32> = catalog
            .mixed_cards
            .iter()
            .map(|card| (card.id, STANDARD_CARD_LIMIT.saturating_sub(card.limit)))
            .collect();
        move |id: CardId, delta: i32| {
            let mut next = draft.clone();
            let total = next.card_total();
            let count = next.card_counts.entry(id).or_insert(0);
            if delta < 0 {
                *count = count.saturating_sub(1);
            } else if total < MIXED_DECK_SIZE as u32
                && *count < allowed.get(&id).copied().unwrap_or(STANDARD_CARD_LIMIT)
            {
                *count += 1;
            }
            if *count == 0 {
                next.card_counts.remove(&id);
            }
            on_change.call(next);
        }
    };
    let set_name = {
        let draft = draft.clone();
        move |name: String| {
            let mut next = draft.clone();
            next.name = name;
            on_change.call(next);
        }
    };

    let card_total = draft.card_total();
    let archetypes: Vec<String> = {
        let mut found: Vec<String> = catalog
            .heroes
            .iter()
            .chain(catalog.special_heroes.iter())
            .map(|hero| hero.archetype.clone())
            .filter(|archetype| !archetype.is_empty())
            .collect();
        found.sort();
        found.dedup();
        found
    };
    let shows_archetype = |hero: &HeroDefinition| {
        archetype_filter()
            .as_ref()
            .is_none_or(|wanted| hero.archetype.is_empty() || hero.archetype == *wanted)
    };
    // Heroes already in the deck stay listed under another archetype's
    // filter, faded, so they can still be seen and removed.
    let hero_listed = |hero: &HeroDefinition, selected: bool| selected || shows_archetype(hero);
    let commander_name = draft
        .default_commander(&catalog)
        .and_then(|id| catalog.heroes.iter().find(|hero| hero.id == id))
        .map(|hero| hero.name.clone());
    let probe = DeckList {
        name: String::new(),
        commander: 0,
        hero_ids: draft.hero_ids.clone(),
        special_hero_ids: draft.special_hero_ids.clone(),
        card_ids: draft.card_ids(),
    };
    let violations = deck_limit_violations(&catalog, &probe);
    let overlay_view = match overlay() {
        None => None,
        Some(Overlay::Menu(selection)) => Some(rsx! {
            SelectionMenu {
                selection,
                catalog: catalog.clone(),
                draft: draft.clone(),
                on_toggle_hero: toggle_hero.clone(),
                on_toggle_special: toggle_special.clone(),
                on_set_commander: set_commander.clone(),
                on_dec: { let adjust_card = adjust_card.clone(); move |id| adjust_card(id, -1) },
                on_inc: { let adjust_card = adjust_card.clone(); move |id| adjust_card(id, 1) },
                on_view_art: move |id| overlay.set(Some(Overlay::Artwork(id))),
                on_view_card: move |selection| overlay.set(Some(Overlay::Preview(selection))),
                on_close: move |_| overlay.set(None),
            }
        }),
        Some(Overlay::Artwork(id)) => catalog
            .heroes
            .iter()
            .chain(catalog.special_heroes.iter())
            .find(|hero| hero.id == id)
            .cloned()
            .map(|hero| {
                rsx! {
                    ArtworkViewer { hero, on_close: move |_| overlay.set(None) }
                }
            }),
        Some(Overlay::Preview(Selection::Hero(id))) => catalog
            .heroes
            .iter()
            .find(|hero| hero.id == id)
            .cloned()
            .map(|hero| {
                rsx! {
                    HeroPreview {
                        hero,
                        is_commander: draft.default_commander(&catalog) == Some(id),
                        on_close: move |_| overlay.set(None),
                    }
                }
            }),
        Some(Overlay::Preview(Selection::Special(id))) => catalog
            .special_heroes
            .iter()
            .find(|hero| hero.id == id)
            .cloned()
            .map(|hero| {
                rsx! {
                    HeroPreview {
                        hero,
                        is_commander: false,
                        on_close: move |_| overlay.set(None),
                    }
                }
            }),
        Some(Overlay::Preview(Selection::Card(id))) => catalog
            .mixed_cards
            .iter()
            .find(|card| card.id == id)
            .cloned()
            .map(|card| {
                let effect = card_effect_text(&card.kind, |hero_id| catalog_hero_name(&catalog, hero_id));
                let owners = card_owners(&card.kind, |hero_id| catalog_hero_name(&catalog, hero_id));
                rsx! {
                    CardPreview { card, effect, owners, on_close: move |_| overlay.set(None) }
                }
            }),
    };
    let violation_text = |violation: &LimitViolation| {
        let name = match violation.kind {
            LimitKind::Card => catalog
                .mixed_cards
                .iter()
                .find(|card| card.catalog_id == violation.id)
                .map(|card| card.name.as_str()),
            LimitKind::Hero => catalog.heroes.iter().find(|hero| hero.id == violation.id).map(|hero| hero.name.as_str()),
            LimitKind::SpecialHero => catalog
                .special_heroes
                .iter()
                .find(|hero| hero.id == violation.id)
                .map(|hero| hero.name.as_str()),
        }
        .unwrap_or("Unknown");
        format!("{name} ×{} (max {})", violation.count, violation.allowed)
    };

    rsx! {
        div { class: "deck-editor",
            if let Some(notice) = draft.retired.clone() {
                p { class: "lobby-error", "{notice}" }
            }
            label { class: "seat-field deck-editor-name",
                span { "DECK NAME" }
                input {
                    r#type: "text",
                    value: "{draft.name}",
                    oninput: move |event| set_name(event.value()),
                }
            }

            div { class: "deck-archetype-filter",
                span { "ARCHETYPE" }
                button {
                    class: if archetype_filter().is_none() { "seat-button seat-secondary deck-filter-active" } else { "seat-button seat-secondary" },
                    onclick: move |_| archetype_filter.set(None),
                    "ALL"
                }
                for archetype in &archetypes {
                    {
                        let archetype = archetype.clone();
                        let active = archetype_filter().as_deref() == Some(archetype.as_str());
                        rsx! {
                            button {
                                key: "{archetype}",
                                class: if active { "seat-button seat-secondary deck-filter-active" } else { "seat-button seat-secondary" },
                                onclick: {
                                    let archetype = archetype.clone();
                                    move |_| archetype_filter.set(Some(archetype.clone()))
                                },
                                "{archetype}"
                            }
                        }
                    }
                }
            }

            h2 { class: "deck-editor-heading",
                "HEROES — {draft.hero_ids.len()}/{HERO_DECK_MAX}"
                if let Some(name) = &commander_name {
                    span { class: "deck-editor-commander", " · default commander: {name} (can be changed at match start)" }
                }
            }
            div { class: "pile-grid",
                for hero in catalog.heroes.iter().filter(|hero| hero_listed(hero, draft.hero_ids.contains(&hero.id))) {
                    {
                        let hero = hero.clone();
                        let id = hero.id;
                        let selected = draft.hero_ids.contains(&hero.id);
                        let off_archetype = !shows_archetype(&hero);
                        let is_commander = draft.default_commander(&catalog) == Some(hero.id);
                        rsx! {
                            HeroTile {
                                key: "{hero.id}",
                                hero,
                                selected,
                                off_archetype,
                                is_commander,
                                disabled: !selected && draft.hero_ids.len() >= HERO_DECK_MAX,
                                show_star: may_command(&catalog, id),
                                onclick: move |_| overlay.set(Some(Overlay::Menu(Selection::Hero(id)))),
                                onstar: set_commander.clone(),
                            }
                        }
                    }
                }
            }

            h2 { class: "deck-editor-heading", "SPECIAL HEROES — {draft.special_hero_ids.len()}/{SPECIAL_DECK_MAX}" }
            div { class: "pile-grid",
                for hero in catalog.special_heroes.iter().filter(|hero| hero_listed(hero, draft.special_hero_ids.contains(&hero.id))) {
                    {
                        let hero = hero.clone();
                        let id = hero.id;
                        let selected = draft.special_hero_ids.contains(&hero.id);
                        let off_archetype = !shows_archetype(&hero);
                        rsx! {
                            HeroTile {
                                key: "{hero.id}",
                                hero,
                                selected,
                                off_archetype,
                                is_commander: false,
                                disabled: !selected && draft.special_hero_ids.len() >= SPECIAL_DECK_MAX,
                                show_star: false,
                                onclick: move |_| overlay.set(Some(Overlay::Menu(Selection::Special(id)))),
                                onstar: move |_| {},
                            }
                        }
                    }
                }
            }

            h2 {
                class: "deck-editor-heading",
                "MIXED CARDS — "
                span {
                    class: if card_total == MIXED_DECK_SIZE as u32 { "" } else { "deck-editor-warning" },
                    "{card_total}/{MIXED_DECK_SIZE}"
                }
            }
            label { class: "seat-field deck-card-search",
                span { "SEARCH" }
                input {
                    r#type: "text",
                    placeholder: "Filter by name…",
                    value: "{card_search}",
                    oninput: move |event| card_search.set(event.value()),
                }
            }
            label { class: "seat-field deck-card-only-heroes",
                input {
                    r#type: "checkbox",
                    checked: only_deck_heroes(),
                    oninput: move |event| only_deck_heroes.set(event.checked()),
                }
                span { "Only cards for heroes already in this deck" }
            }
            div { class: "deck-card-rows",
                for card in catalog.mixed_cards.iter().filter(|card| {
                    let search = card_search.read();
                    let matches_search = search.is_empty() || card.name.to_lowercase().contains(&search.to_lowercase());
                    let matches_heroes = !only_deck_heroes() || {
                        let owners = card_hero_ids(&card.kind);
                        owners.is_empty()
                            || owners
                                .iter()
                                .any(|id| draft.hero_ids.contains(id) || draft.special_hero_ids.contains(id))
                    };
                    matches_search && matches_heroes
                }) {
                    {
                        let card = card.clone();
                        let id = card.id;
                        let count = draft.card_counts.get(&card.id).copied().unwrap_or(0);
                        let owners = card_owners(&card.kind, |hero_id| catalog_hero_name(&catalog, hero_id));
                        rsx! {
                            CardCountRow {
                                key: "{card.id}",
                                card,
                                count,
                                owners,
                                at_cap: card_total >= MIXED_DECK_SIZE as u32,
                                on_select: move |_| overlay.set(Some(Overlay::Menu(Selection::Card(id)))),
                                on_dec: {
                                    let adjust_card = adjust_card.clone();
                                    move |id| adjust_card(id, -1)
                                },
                                on_inc: {
                                    let adjust_card = adjust_card.clone();
                                    move |id| adjust_card(id, 1)
                                },
                            }
                        }
                    }
                }
            }

            if !violations.is_empty() {
                div { class: "lobby-error",
                    "⚠ Over the standard limit — this deck will still save, but can't be used online:"
                    for violation in &violations {
                        div { "{violation_text(violation)}" }
                    }
                }
            }

            div { class: "deck-editor-actions",
                button {
                    class: "seat-button",
                    disabled: busy,
                    onclick: move |_| on_save.call(()),
                    if busy { "SAVING…" } else { "SAVE DECK" }
                }
                button {
                    class: "seat-button seat-secondary",
                    disabled: busy,
                    onclick: move |_| on_cancel.call(()),
                    "CANCEL"
                }
            }
            if let Some(text) = error {
                p { class: "lobby-error", "{text}" }
            }
        }
        {overlay_view}
    }
}

#[component]
fn HeroTile(
    hero: HeroDefinition,
    selected: bool,
    /// In the deck but outside the archetype filter: shown faded.
    off_archetype: bool,
    is_commander: bool,
    disabled: bool,
    /// Only the main hero grid can name a commander.
    show_star: bool,
    onclick: EventHandler<HeroId>,
    onstar: EventHandler<HeroId>,
) -> Element {
    let id = hero.id;
    let banned = hero.limit >= STANDARD_HERO_LIMIT;
    let class = match (selected, off_archetype) {
        (true, true) => "pile-tile deck-tile-selected deck-tile-off-archetype",
        (true, false) => "pile-tile deck-tile-selected",
        _ => "pile-tile",
    };
    rsx! {
        article {
            class,
            title: if hero.race.is_empty() { hero.name.clone() } else { format!("{} — {}", hero.name, hero.race) },
            onclick: move |_| {
                if selected || !disabled {
                    onclick.call(id);
                }
            },
            if selected && show_star {
                button {
                    class: "pile-tile-count deck-commander-star",
                    title: "Make commander",
                    onclick: move |event| {
                        event.stop_propagation();
                        onstar.call(id);
                    },
                    if is_commander { "★" } else { "☆" }
                }
            }
            img { class: "pile-tile-portrait", src: portrait_uri(0, hero.id) }
            span { class: "pile-tile-name",
                "{hero.name}"
                if banned {
                    span { class: "deck-editor-warning", " · BANNED" }
                }
            }
            span { class: "deck-tile-stats", "{hero.attack}/{hero.defense}" }
            if !hero.archetype.is_empty() {
                span { class: "deck-tile-archetype", "{hero.archetype}" }
            }
        }
    }
}

#[component]
fn CardCountRow(
    card: MixedCard,
    count: u32,
    owners: Option<String>,
    at_cap: bool,
    on_select: EventHandler<CardId>,
    on_dec: EventHandler<CardId>,
    on_inc: EventHandler<CardId>,
) -> Element {
    let id = card.id;
    let kind = match &card.kind {
        MixedCardKind::Ability { genome_cost, .. } => format!("Ability · {genome_cost} genome"),
        MixedCardKind::Item { reaction: true, .. } => "Item · reaction".to_string(),
        MixedCardKind::Item { .. } => "Item".to_string(),
        MixedCardKind::Equipment { attack_bonus, defense_bonus, .. } => {
            format!("Equipment · {attack_bonus:+}/{defense_bonus:+}")
        }
    };
    let allowed = STANDARD_CARD_LIMIT.saturating_sub(card.limit);
    rsx! {
        div { class: if count > 0 { "deck-card-row deck-card-row-active" } else { "deck-card-row" },
            div {
                class: "deck-card-info",
                title: "Click for the full card preview and more",
                onclick: move |_| on_select.call(id),
                span { class: "deck-card-name",
                    "{card.name}"
                    if allowed == 0 {
                        span { class: "deck-editor-warning", " · BANNED" }
                    } else if allowed < STANDARD_CARD_LIMIT {
                        span { class: "deck-editor-warning", " · LIMIT {allowed}" }
                    }
                }
                span { class: "deck-card-kind", "{kind}" }
                if let Some(owners) = owners {
                    span { class: "deck-card-owners", "{owners}" }
                }
            }
            div { class: "deck-card-stepper",
                button {
                    class: "seat-button seat-secondary stepper-button",
                    disabled: count == 0,
                    onclick: move |_| on_dec.call(id),
                    "−"
                }
                span { class: "deck-card-count", "{count}" }
                button {
                    class: "seat-button seat-secondary stepper-button",
                    disabled: at_cap || count >= allowed,
                    onclick: move |_| on_inc.call(id),
                    "+"
                }
            }
        }
    }
}

/// The small popup a hero/special/card click opens: quick actions, plus
/// doors into the deeper artwork/full-card views. Reuses the toggle/
/// commander/stepper closures `DeckEditor` already built, so there's no
/// second copy of that logic.
#[component]
fn SelectionMenu(
    selection: Selection,
    catalog: CardCatalog,
    draft: Draft,
    on_toggle_hero: EventHandler<HeroId>,
    on_toggle_special: EventHandler<HeroId>,
    on_set_commander: EventHandler<HeroId>,
    on_dec: EventHandler<CardId>,
    on_inc: EventHandler<CardId>,
    on_view_art: EventHandler<HeroId>,
    on_view_card: EventHandler<Selection>,
    on_close: EventHandler<()>,
) -> Element {
    rsx! {
        div { class: "inspector-backdrop", onclick: move |_| on_close.call(()),
            div { class: "selection-menu", onclick: move |event| event.stop_propagation(),
                button {
                    class: "dock-close inspector-close",
                    aria_label: "Close",
                    onclick: move |_| on_close.call(()),
                    "×"
                }
                match selection {
                    Selection::Hero(id) => rsx! {
                        if let Some(hero) = catalog.heroes.iter().find(|hero| hero.id == id).cloned() {
                            {
                                let selected = draft.hero_ids.contains(&id);
                                let is_commander = draft.default_commander(&catalog) == Some(id);
                                rsx! {
                                    h3 { "{hero.name}" }
                                    div { class: "selection-menu-actions",
                                        button {
                                            class: "seat-button seat-secondary",
                                            onclick: move |_| on_view_art.call(id),
                                            "VIEW ARTWORK"
                                        }
                                        button {
                                            class: "seat-button seat-secondary",
                                            onclick: move |_| on_view_card.call(selection),
                                            "VIEW CARD"
                                        }
                                        if selected {
                                            button {
                                                class: "seat-button seat-secondary",
                                                disabled: is_commander || !may_command(&catalog, id),
                                                title: "A commander needs Elsőtiszt rank or higher",
                                                onclick: move |_| {
                                                    on_set_commander.call(id);
                                                    on_close.call(());
                                                },
                                                if is_commander { "COMMANDER" } else { "SET AS COMMANDER" }
                                            }
                                        }
                                        button {
                                            class: "seat-button",
                                            onclick: move |_| {
                                                on_toggle_hero.call(id);
                                                on_close.call(());
                                            },
                                            if selected { "REMOVE FROM DECK" } else { "ADD TO DECK" }
                                        }
                                    }
                                }
                            }
                        }
                    },
                    Selection::Special(id) => rsx! {
                        if let Some(hero) = catalog.special_heroes.iter().find(|hero| hero.id == id).cloned() {
                            {
                                let selected = draft.special_hero_ids.contains(&id);
                                rsx! {
                                    h3 { "{hero.name}" }
                                    div { class: "selection-menu-actions",
                                        button {
                                            class: "seat-button seat-secondary",
                                            onclick: move |_| on_view_art.call(id),
                                            "VIEW ARTWORK"
                                        }
                                        button {
                                            class: "seat-button seat-secondary",
                                            onclick: move |_| on_view_card.call(selection),
                                            "VIEW CARD"
                                        }
                                        button {
                                            class: "seat-button",
                                            onclick: move |_| {
                                                on_toggle_special.call(id);
                                                on_close.call(());
                                            },
                                            if selected { "REMOVE FROM DECK" } else { "ADD TO DECK" }
                                        }
                                    }
                                }
                            }
                        }
                    },
                    Selection::Card(id) => rsx! {
                        if let Some(card) = catalog.mixed_cards.iter().find(|card| card.id == id).cloned() {
                            {
                                let count = draft.card_counts.get(&id).copied().unwrap_or(0);
                                let at_cap = draft.card_total() >= MIXED_DECK_SIZE as u32
                                    || count >= STANDARD_CARD_LIMIT.saturating_sub(card.limit);
                                rsx! {
                                    h3 { "{card.name}" }
                                    div { class: "selection-menu-actions",
                                        button {
                                            class: "seat-button seat-secondary",
                                            onclick: move |_| on_view_card.call(selection),
                                            "VIEW CARD"
                                        }
                                        div { class: "deck-card-stepper",
                                            button {
                                                class: "seat-button seat-secondary stepper-button",
                                                disabled: count == 0,
                                                onclick: move |_| on_dec.call(id),
                                                "−"
                                            }
                                            span { class: "deck-card-count", "{count}" }
                                            button {
                                                class: "seat-button seat-secondary stepper-button",
                                                disabled: at_cap,
                                                onclick: move |_| on_inc.call(id),
                                                "+"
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
}

/// A hero's placeholder portrait, shown larger than the small tile/card
/// rendering of it.
#[component]
fn ArtworkViewer(hero: HeroDefinition, on_close: EventHandler<()>) -> Element {
    rsx! {
        div { class: "inspector-backdrop", onclick: move |_| on_close.call(()),
            div { class: "artwork-viewer", onclick: move |event| event.stop_propagation(),
                button {
                    class: "dock-close inspector-close",
                    aria_label: "Close",
                    onclick: move |_| on_close.call(()),
                    "×"
                }
                img { class: "artwork-viewer-image", src: portrait_uri(0, hero.id), alt: "" }
                p { class: "artwork-viewer-name", "{hero.name}" }
            }
        }
    }
}

/// The deckbuilder's "like in game" full-card zoom for a hero or special
/// hero — styled like the live board's `HeroInspector`, but built only from
/// the catalog's `HeroDefinition` (base stats, no live role/status/
/// equipment, which don't apply outside a match).
#[component]
fn HeroPreview(hero: HeroDefinition, is_commander: bool, on_close: EventHandler<()>) -> Element {
    let id = hero.id;
    let roles = hero.roles.iter().map(|role| role_label(*role)).collect::<Vec<_>>().join(" · ");
    let lineage = [&hero.race, &hero.class, &hero.rank]
        .into_iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(" · ");
    let traits: Vec<String> = hero.traits.iter().map(trait_text).collect();
    let taunt_text = hero.taunt.map(taunt_description);
    let banned = hero.limit >= STANDARD_HERO_LIMIT;

    rsx! {
        div { class: "inspector-backdrop", onclick: move |_| on_close.call(()),
            div { class: "inspector", onclick: move |event| event.stop_propagation(),
                article { class: if is_commander { "inspector-card inspector-commander" } else { "inspector-card" },
                    div { class: "inspector-card-topline",
                        span { "H-{id:03}" }
                        if is_commander { span { class: "commander-seal", "✦ COMMANDER" } }
                    }
                    img { class: "inspector-portrait", src: portrait_uri(0, id), alt: "", draggable: "false" }
                    h2 { "{hero.name}" }
                    div { class: "inspector-card-stats",
                        Stat { label: "ATK", value: hero.attack.to_string() }
                        Stat { label: "DEF", value: hero.defense.to_string() }
                        Stat { label: "GEN", value: hero.genome.to_string() }
                    }
                    if !hero.passive.is_empty() {
                        p { class: "inspector-card-passive", "{hero.passive}" }
                    }
                }
                section { class: "inspector-details",
                    button {
                        class: "dock-close inspector-close",
                        aria_label: "Close",
                        onclick: move |_| on_close.call(()),
                        "×"
                    }
                    if banned {
                        p { class: "inspector-eyebrow deck-editor-warning", "BANNED FROM DECKS" }
                    }
                    h1 { "{hero.name}" }
                    p { class: "inspector-roles", "{roles}" }
                    if !lineage.is_empty() {
                        p { class: "inspector-roles", "{lineage}" }
                    }
                    dl { class: "inspector-facts",
                        div { dt { "Attack" } dd { "{hero.attack}" } }
                        div { dt { "Defense" } dd { "{hero.defense}" } }
                        div { dt { "Genome" } dd { "{hero.genome}" } }
                        div { dt { "Upkeep" } dd { "{hero.upkeep_cost} supply" } }
                        div { dt { "Production" } dd { "{hero.supply_production} supply" } }
                        if let Some(taunt) = &taunt_text {
                            div { dt { "Taunt" } dd { "{taunt}" } }
                        }
                    }
                    if !hero.passive.is_empty() || !traits.is_empty() {
                        h3 { "PASSIVE" }
                        if !hero.passive.is_empty() {
                            p { class: "inspector-passive", "{hero.passive}" }
                        }
                        if !traits.is_empty() {
                            ul { class: "inspector-traits",
                                for text in &traits {
                                    li { "⚙ {text}" }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The deckbuilder's "like in game" full-card zoom for a mixed card —
/// styled like the live board's `CardInspector`. Read-only: adding/
/// removing copies stays on the [`SelectionMenu`] that opens this.
#[component]
fn CardPreview(
    card: MixedCard,
    effect: String,
    owners: Option<String>,
    on_close: EventHandler<()>,
) -> Element {
    let (kind, cost, accent) = match &card.kind {
        MixedCardKind::Ability { genome_cost, .. } => ("ABILITY", format!("{genome_cost} GEN"), "ability"),
        MixedCardKind::Item { .. } => ("ITEM", "FREE".to_string(), "item"),
        MixedCardKind::Equipment { .. } => ("EQUIPMENT", "ATTACH".to_string(), "equipment"),
    };
    let card_class = format!("inspector-card {accent}-card");
    let allowed = STANDARD_CARD_LIMIT.saturating_sub(card.limit);

    rsx! {
        div { class: "inspector-backdrop", onclick: move |_| on_close.call(()),
            div { class: "inspector inspector-card-only", onclick: move |event| event.stop_propagation(),
                article { class: "{card_class}",
                    button {
                        class: "dock-close inspector-close",
                        aria_label: "Close",
                        onclick: move |_| on_close.call(()),
                        "×"
                    }
                    div { class: "inspector-card-topline",
                        span { "C-{card.catalog_id}" }
                        span { "{cost}" }
                    }
                    h2 { "{card.name}" }
                    span { class: "inspector-card-kind",
                        "{kind}"
                        if allowed == 0 {
                            span { class: "deck-editor-warning", " · BANNED" }
                        } else if allowed < STANDARD_CARD_LIMIT {
                            span { class: "deck-editor-warning", " · LIMIT {allowed}" }
                        }
                    }
                    if let Some(owners) = owners {
                        p { class: "inspector-card-passive", "{owners}" }
                    }
                    if !card.text.is_empty() {
                        p { class: "inspector-card-passive", "{card.text}" }
                    }
                    p { class: "inspector-card-passive", "{effect}" }
                }
            }
        }
    }
}
