# Changelog

The game and its card data are versioned separately: the **game version**
is the crate version (`Cargo.toml`), and the **card set** is the card data a
match is dealt with (`src/card_set.rs`). The **ruleset** (`data/rules.yaml`)
versions the numbers of play. Every match records all three.

## Unreleased

- **Play against a bot**: seat 2 in the hot-seat lobby can be taken by the
  computer. It looks one move ahead (`src/bot.rs`). Bot games aren't recorded.
  The bot can also play the saved decks (★) of the player in the other seat,
  even invalid ones: cards that are no longer in the game are left out.

## Game 0.4.0 · card set v28 · rules 2

- **Rules version 2**: players start with 15 supply (was 10), and only a hero
  of Elsőtiszt rank or higher can be commander. Matches played under
  version 1 replay as before.
- The deck builder no longer lets a card go past its copy limit.
- New card set **v28**, from `GemKnight_kartyak_no_archetype_v28.xlsx`:
  heroes Luna and Lana Smaragon, Paul Cryolite, Lydia Chrysabel and
  Kereskedő; equipment Velora, Silen and Smaragd páncél; Latin names for
  Kano's abilities; new descriptions. Mirravelis and Opál páncél are left
  out until Chery Opalot has a hero card.
- **Arbmortus** now works: every hero passive, the amber hearts and all six
  ability cards.
- Léo Gulae's forms turn into the next one at the end of their owner's turn.
- Card rules are written in the ability markup (`script:`, see
  `src/card_script.rs`).
- Game rules are versioned. Card sets and rulesets are stored in the
  server's database and served to clients (`GET /api/data`).
- Decks holding removed cards (such as Karmok Csapása, "unknown card 2106")
  now say which, and can be repaired in the deck builder.
- v14 is frozen (`data/cards_v14.yaml`, `data/decks_v14.yaml`).

How unclear card texts are read:

- A hero is "destroyed" when it goes to the Purgatórium, so an amber heart
  has to be downed and then hit again.
- "Revival" is coming back from Down by a card or ability, from the
  Purgatórium, or by an amber heart.
- Léo's next form replaces the current one.

## Game 0.3.0 · card set v14

- New card set **v14**, from `GemKnight_kartyak_no_archetype_v14.xlsx`. It
  is used for all new matches. Card stats, ids and preset decks are the
  same as in v10.
- Rose Rubillion's growth from downed allies now stops at +6 ATK.
- Hero passive texts are reworded as on the sheet. Obvious typos are
  corrected. William Amethorn's brightness bonus now states a maximum
  (+12 ATK, +3 Genom), and Moris Jadelion's a maximum of +20/+20.
  Arbmortus Cedrath's text no longer says its bonus can't stack. William's
  and Cedrath's passives are still applied by hand.
- v10 is frozen (`data/cards_v10.yaml`, `data/decks_v10.yaml`). Matches
  recorded with it replay as before. The demo list marks them V10.

## Game 0.2.0 · card set v10

- New card set **v10**, from `GemKnight_kartyak_no_archetype_v10.xlsx`. It
  replaces the old cards for all new matches.
  - New faction **Arbmortus**: 10 heroes, including the commander
    Arbmortus Queen, 10 Borostyánszív special heroes and 6 ability cards.
    Most of their effects are shown on the card and applied by hand for
    now. Radix Impalement is enforced as a +6 attack.
  - New hero Rosemarry Rodonit (+10 ATK with Burt Rodonit).
  - Burt Rodovit is now **Burt Rodonit** (+10 DEF with Rosemarry Rodonit).
  - George Citrinion is now **George Achatellus**.
  - Baron Ciambron gains "every Lovag hero gets +6 DEF while he is in play".
  - Stronger Lidércek: Leo Gulae 30/22, Lidérc 10/8, Noctigemis 12/8,
    Vorare 8/6, Tenax 10/14, Velox 10/8, and the Léo Gulae forms Uns 36/22,
    Deux 36/28, Trois 46/38, Quatre 60/52.
  - New item Nyílzápor (applied by hand).
  - Removed: Árnyékfátyol (2105), Karmok Csapása (2106) and Lélekfalás
    (4010). The Lidércek preset uses other cards instead.
  - Battlefields (Csataterek) are listed in `cards.yaml`. The engine doesn't
    use them yet.
- The old cards are frozen as the **legacy** card set
  (`data/cards_legacy.yaml`, `data/decks_legacy.yaml`). Cards that v10
  changed carry a `_legacy` suffix on their name there.
- Matches record their card set and game version. Replays and resumed
  online matches rebuild with the set they were played with. Every match
  from before this release is legacy.
- Engine: new hero traits `with_allies_defense` and `class_defense_aura`.
  The legacy cards don't use them, so legacy replays play exactly as before.
- The demo list marks legacy replays. The demo viewer says which card set
  it replays with.

## Game 0.1.0 · legacy card set

Everything before card sets existed.
