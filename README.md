# Gemaevra - Card Wars

A native desktop prototype built with Rust and Dioxus. The card model lives in the library, separate from the UI.

(The crate, binaries and `GEMKNIGHT_*` environment variables below keep their original `gemknight` name; only the game's own title changed.)

## Run

Install the Dioxus CLI, then launch the desktop app with:

```sh
dx serve --platform desktop
```

You can also compile and launch it with `cargo run`.

To install it for your user (release build, binary in `~/.cargo/bin`, plus an app-menu launcher):

```sh
scripts/install-desktop.sh
```

This also enables a systemd user unit that reinstalls the game whenever `target/release/gemknight` changes, so later `cargo build --release` runs update the installed copy. `scripts/install-desktop.sh --uninstall` removes it all. The installed game still reads `data/` from this repository.

### Web

The same app also builds for the browser (needs `rustup target add wasm32-unknown-unknown` and `cargo install dioxus-cli@0.7.10 --locked`):

```sh
dx serve --platform web --no-default-features --features web           # dev server, forwards /api to 127.0.0.1:3000
dx bundle --platform web --release --no-default-features --features web # static files in target/dx/gemknight/release/web/public
```

The web build compiles `data/*.yaml` in and talks to `/api` on the origin that serves it, so host the static files and the account server on the same address (or set `GEMKNIGHT_SERVER` when building). It has no window controls; everything else matches the desktop app.

## Accounts server

Players log in from the lobby, so start the account server first (from the repository root):

```sh
cargo run -p gemknight-server
```

It listens on `127.0.0.1:3000` and keeps users, sessions, custom decks and match results in `gemknight.db`. Set `GEMKNIGHT_ADDR`, `GEMKNIGHT_DB` or `GEMKNIGHT_CARDS` to change the address, database file or card catalog, and `GEMKNIGHT_REGISTRATION=closed` to stop new sign-ups (existing accounts still log in). The desktop game finds the server through `GEMKNIGHT_DESKTOP_SERVER` in `.cargo/config.toml` (set at build time; currently the hosted `https://cardwars.turulmadar.space`, switch it to `http://127.0.0.1:3000` for a local server). Setting `GEMKNIGHT_SERVER` when launching the game overrides it.

In the lobby each seat logs in, registers or plays as a guest, then picks a deck: the presets from `data/decks.yaml`, or the player's own decks saved on the server (`POST /api/decks`; there is no deck editor yet). When a game between two logged-in players ends, the result is recorded for both and their win/loss records update. Guest games aren't recorded.

### Playing against the bot

In the hot-seat lobby, choose **Play against the bot** in seat 2 and pick
its deck. The bot (`src/bot.rs`) tries every legal action on a copy of the
game and takes the one that leaves the best board; it doesn't plan further
ahead, and it never looks at your hand. Bot games aren't recorded.

### Online matches

Switch the lobby to **Online** to play someone on another computer. Log in, pick a deck, then **Open a match** and wait, or **Join** one from the open list. Your unfinished matches are listed under *games in progress*, so leaving with **⌂ Lobby** loses nothing; **⚑ Forfeit** gives the match away.

How it works: both computers deal the same game from the two decks and the match's seed (`GameConfig::seed`), then apply the same ordered move log (`game::Move`). The server runs the rules engine too, so it refuses illegal or out-of-turn moves and records the result when the game ends. Clients poll for the opponent's moves twice a second. Both players and the server need identical `cards.yaml` and `abilities.yaml`; the lobby refuses to start a match if they differ. New matches always use the current card set.

Each client holds the full game, so a modified client could read the opponent's hand. That's acceptable between friends; a public server would need to send each player only what they may see.

The workspace has three crates: `gemknight` (the game), `server/` (the account server) and `api/` (request/response types and validation shared by both). The server's routes are listed in `server/src/lib.rs`.

## Test

```sh
cargo test
```

## Rules engine

`game::Game` models the rulebook's two-player turn and phase cycle, 5-15 hero decks, 40-card mixed decks, optional special-hero decks, commanders, frontline/support capacity, supply production and upkeep penalties, genome costs, temporary and persistent knockdowns, purging, equipment, and commander defeat. Card effects and hero definitions are data-driven.

The engine exposes validated actions (`summon_hero`, `change_role`, `deploy_commander`, `attack`, `play_ability`, `play_item`, `equip`, `taunt`, `pass_response`, `withhold_supply`, `end_turn`) and a `GameEvent` history for replay or UI presentation.

Rules beyond the compact rulebook:

- A dice roll decides who starts. The opening hand is 3 cards from the shuffled hero deck and 4 from the mixed deck; the commander waits off the field. At the end of a turn the player draws a mixed card, or pays 3 supply to draw a hero instead.
- The frontline has 5 numbered slots. A defender's taunt arrow (`taunt: left | right | both`) lets it pull an attack aimed at the neighbour on that side onto itself, once per round.
- Declaring an attack opens a response window when the defender has an answer: a taunt, or a reaction card (`reaction: true` items, `block` abilities). The game waits (`Game::acting_player`) until they answer or pass.
- Support-zone heroes can only be attacked by heroes or cards that reach the support zone, unless the enemy frontline is empty.
- Changing role spends the hero for the turn; a hero that already acted can't change role.
- Downed heroes produce nothing and their traits switch off. Revival comes only from support-zone heroes or items.
- When supply can't cover upkeep, the player picks which frontline heroes go without; only those take the shortage penalty.
- From a player's third turn, ending the main phase with an empty field deploys the commander.
- Items cost nothing.

## YAML cards and decks

`data/cards.yaml` defines ability, item, equipment, hero, and special hero cards. Commanders are not a separate card type: each deck lists its commander in `hero_ids` and uses `commander` to designate which listed hero is anointed. `data/decks.yaml` also lists the mixed deck using `card_ids` and the special roster using `special_hero_ids`. Every ID is resolved against the catalog before the game starts. The example mixed decks each contain 40 unique cards. Special-summon abilities are player-specific so they point to a hero in that player's special reserve.

Load the shipped files with `Game::from_yaml_files("data/cards.yaml", "data/decks.yaml", config)`. The loader also accepts YAML strings through `Game::from_yaml_strs`, useful for tests and generated content. YAML parse errors, duplicate catalog IDs, and unknown deck references are returned as `GameError::InvalidSetup`.

### Versions

Two things are versioned (see `CHANGELOG.md` and `src/card_set.rs`):

- **Game version**: the crate version in `Cargo.toml` (`card_set::GAME_VERSION`), currently 0.4.0.
- **Card set**: which card data a match is dealt with. The current set is **v28** (`data/cards.yaml`, `data/decks.yaml`). Older sets are frozen: **v14** (`data/cards_v14.yaml`, `data/decks_v14.yaml`), **v10** (`data/cards_v10.yaml`, `data/decks_v10.yaml`) and **legacy** (`data/cards_legacy.yaml`, `data/decks_legacy.yaml`). Cards that v10 changed keep their ids in the legacy set but carry a `_legacy` suffix on their name there. All sets share `data/abilities.yaml`.

Every match records its card set and game version (`games.card_set`, `games.game_version`). Replays and resumed online matches always rebuild against the recorded set. Any match recorded before card sets existed, or with an unknown set, counts as legacy. Never edit a frozen set: that changes how old replays play.

To release a new card set: copy the current files to `<file>_<old set id>.yaml`, add a `CardSet` variant with its files, point `CardSet::CURRENT` at the new set, add the files to the web build's `read_data` in `src/main.rs` and to the server's older sets in `server/src/main.rs`, bump the game version, and note it in `CHANGELOG.md`. The server takes the frozen files from `GEMKNIGHT_CARDS_V14` / `GEMKNIGHT_DECKS_V14`, `GEMKNIGHT_CARDS_V10` / `GEMKNIGHT_DECKS_V10` and `GEMKNIGHT_CARDS_LEGACY` / `GEMKNIGHT_DECKS_LEGACY` (default: the files named above).

**Rules** are versioned in `data/rules.yaml` (`src/ruleset.rs`). A published version never changes; add a new one and new matches use it.

**Database:** at startup the server publishes the card and rules files into its database (`card_sets`, `rulesets`) and plays from there; clients fetch the same data from `GET /api/data`. A card set row is overwritten only when its source files change.

**Card rules** in the current set are written as `script` sentences in the ability markup, which read as text and compile to rules (`src/card_script.rs`), for example `|attr_card_name| |gains| |attr_def:{+6} defense| |condition:against normal attacks|.`

Older sets give card effects as tagged mappings. Hero definitions are catalog entries, and deck files select them by ID:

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
		upkeep_cost: 1
		supply_production: 1

# In decks.yaml, the commander is also listed among the hero IDs.
players:
	- commander: 1
		hero_ids: [1, 2, 3, 4, 5]
		special_hero_ids: [6]
		card_ids: [1001, 1002, 1003]
```

Cards can be limited to particular heroes with `heroes: [ids]`, and a deck lists a card id several times for several copies. Hero `traits` are passives the engine enforces; `passive` and card `text` hold the printed wording, and `type: manual` effects are left for the players to resolve. The rulebook does not define whether an empty mixed deck reshuffles; the current model stops drawing at an empty deck.