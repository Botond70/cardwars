# Gemknight

A native desktop prototype built with Rust and Dioxus. The card model lives in the library, separate from the UI.

## Run

Install the Dioxus CLI, then launch the desktop app with:

```sh
dx serve --platform desktop
```

You can also compile and launch it with `cargo run`.

## Test

```sh
cargo test
```

## Rules engine

`game::Game` models the rulebook's two-player turn and phase cycle, 5-15 hero decks, 40-card mixed decks, optional special-hero decks, commanders, frontline/support capacity, supply production and upkeep penalties, genome costs, temporary and persistent knockdowns, purging, equipment, and commander defeat. Card effects and hero definitions are data-driven.

The engine exposes validated actions (`summon_hero`, `change_role`, `deploy_commander`, `attack`, `play_ability`, `play_item`, and `equip`) and a `GameEvent` history for replay or UI presentation. The default initial hand is empty because the rulebook does not specify a hand size; set `GameConfig::starting_hand_size` when that rule is decided.

## YAML cards and decks

`data/cards.yaml` defines ability, item, equipment, hero, and special hero cards. Commanders are not a separate card type: each deck lists its commander in `hero_ids` and uses `commander` to designate which listed hero is anointed. `data/decks.yaml` also lists the mixed deck using `card_ids` and the special roster using `special_hero_ids`. Every ID is resolved against the catalog before the game starts. The example mixed decks each contain 40 unique cards. Special-summon abilities are player-specific so they point to a hero in that player's special reserve.

Load the shipped files with `Game::from_yaml_files("data/cards.yaml", "data/decks.yaml", config)`. The loader also accepts YAML strings through `Game::from_yaml_strs`, useful for tests and generated content. YAML parse errors, duplicate catalog IDs, and unknown deck references are returned as `GameError::InvalidSetup`.

Card effects use tagged mappings. Hero definitions are catalog entries, and deck files select them by ID:

```yaml
abilities:
	- id: 1001
		name: Quick Strike
		genome_cost: 1
		effect: { type: attack, power: 2 }
items:
	- id: 1015
		name: Supply Cache
		effect: { type: generate_supply, amount: 3 }
equipment:
	- id: 1028
		name: Ironblade
		attack_bonus: 2
		defense_bonus: 0
heroes:
	- id: 1
		name: Arden
		roles: [defender]
		attack: 2
		defense: 4
		genome: 2
		summon_cost: 0
		upkeep_cost: 1
		supply_production: 1

# In decks.yaml, the commander is also listed among the hero IDs.
players:
	- commander: 1
		hero_ids: [1, 2, 3, 4, 5]
		special_hero_ids: [6]
		card_ids: [1001, 1002, 1003]
```

The rulebook does not define whether an empty mixed deck reshuffles, which phases each item may be played in, or whether supply shortage consumes any partial remaining supply. The current model stops drawing at an empty deck, permits items in the main phase, and leaves supply unchanged when a hero cannot be fully maintained.