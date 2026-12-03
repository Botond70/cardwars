# Changelog

The game and its card data are versioned separately: the **game version**
is the crate version (`Cargo.toml`), and the **card set** is the card data a
match is dealt with (`src/card_set.rs`). Every match records both.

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
