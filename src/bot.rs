//! A simple computer opponent.
//!
//! The bot looks one move ahead: it tries every legal action on a copy of the
//! game, scores the board that results, and takes the best one. When nothing
//! improves its position it moves on to the next phase. It scores only what a
//! player at the table can see, plus its own hand: of the opponent's cards it
//! counts how many there are, never which.

use crate::game::{
    Action, DrawSource, Game, HeroId, HeroStatus, Move, Phase, PlayerId, Role,
};

/// An action has to improve the score by this much to be worth taking. Every
/// accepted action raises the score, so the bot can't go round in circles.
const WORTH_DOING: f32 = 0.5;

/// How many turns of upkeep the bot wants to be able to pay for. A frontline
/// that can't be fed goes down and stays down.
const TURNS_PROVISIONED: f32 = 7.0;

/// Supply the bot keeps back before it pays for a hero draw.
const SUPPLY_RESERVE: u16 = 5;

/// The next move for `seat`, or `None` if it has nothing to decide (the game
/// is over, or the other player has to act).
pub fn choose_move(game: &Game, seat: PlayerId) -> Option<Move> {
    if game.winner().is_some() || game.acting_player() != seat {
        return None;
    }
    if game.pending_attack().is_some() {
        return Some(act(respond(game, seat)));
    }
    if let Some(action) = discard(game, seat) {
        return Some(act(action));
    }
    Some(match game.phase() {
        Phase::Preparation => withhold(game, seat).map_or(Move::Advance, act),
        Phase::Main | Phase::Combat => match best_action(game, seat) {
            Some(action) => act(action),
            None => deploy_if_forced(game, seat).map_or(Move::Advance, act),
        },
        Phase::End => act(end_turn(game, seat)),
        Phase::GameOver => return None,
    })
}

fn act(action: Action) -> Move {
    Move::Act { action }
}

/// Answers an attack: whichever taunt or reaction leaves the best board, or
/// nothing if none of them beats just taking the hit.
fn respond(game: &Game, seat: PlayerId) -> Action {
    let value = |action| outcome(game, seat, action).map(|after| score(&after, seat));
    let mut best = (Action::PassResponse, value(Action::PassResponse));
    for action in game.response_options() {
        if let Some(worth) = value(action)
            && best.1.is_none_or(|current| worth > current)
        {
            best = (action, Some(worth));
        }
    }
    best.0
}

/// The game after `action`, with any attack it leaves pending allowed to land.
fn outcome(game: &Game, seat: PlayerId, action: Action) -> Option<Game> {
    let mut after = game.clone();
    after.perform(seat, action).ok()?;
    if let Some(attack) = after.pending_attack() {
        after.perform(attack.defender, Action::PassResponse).ok()?;
    }
    Some(after)
}

/// The action of the player's own turn that improves the board the most.
fn best_action(game: &Game, seat: PlayerId) -> Option<Action> {
    let now = score(game, seat);
    let mut best: Option<(Action, f32)> = None;
    for action in candidates(game, seat) {
        let Some(after) = outcome(game, seat, action) else {
            continue;
        };
        let worth = score(&after, seat);
        if worth > now + WORTH_DOING && best.is_none_or(|(_, current)| worth > current) {
            best = Some((action, worth));
        }
    }
    best.map(|(action, _)| action)
}

fn field_ids(game: &Game, player: PlayerId) -> Vec<HeroId> {
    game.field(player)
        .unwrap_or_default()
        .into_iter()
        .map(|(id, _, _)| id)
        .collect()
}

/// Everything worth trying in the main or combat phase. Not all of it is
/// legal; [`outcome`] drops what isn't.
fn candidates(game: &Game, seat: PlayerId) -> Vec<Action> {
    let own = field_ids(game, seat);
    let enemy = field_ids(game, 1 - seat);
    let mut actions = vec![Action::DeployCommander { slot: None }];
    for hero in game.hero_hand(seat).unwrap_or_default() {
        for role in Game::ROLES {
            actions.push(Action::Summon {
                hero: hero.id,
                role,
                slot: None,
            });
        }
    }
    for card in game.hand(seat).unwrap_or_default() {
        actions.extend(game.card_actions(seat, card));
    }
    for &hero in &own {
        for role in Game::ROLES {
            if game.hero_role(seat, hero) != Some(role) {
                actions.push(Action::ChangeRole {
                    hero,
                    role,
                    slot: None,
                });
            }
        }
        for &target in &enemy {
            actions.push(Action::Attack {
                attacker: hero,
                target,
            });
            actions.push(Action::HeroPower { hero, target });
        }
        for (ability, (_, usable)) in game.hero_ability_list(seat, hero).into_iter().enumerate() {
            if !usable {
                continue;
            }
            let targets = own.iter().chain(&enemy).copied().map(Some);
            for target in std::iter::once(None).chain(targets) {
                actions.push(Action::UseHeroAbility {
                    hero,
                    ability,
                    target,
                });
            }
        }
        if game.can_search_equipment(seat, hero) {
            for card in game.mixed_deck(seat).unwrap_or_default() {
                actions.push(Action::SearchEquipment {
                    hero,
                    card: card.id,
                });
            }
        }
    }
    actions
}

/// How good the position is for `seat`: its side minus the other one.
fn score(game: &Game, seat: PlayerId) -> f32 {
    match game.winner() {
        Some(winner) if winner == seat => 1_000_000.0,
        Some(_) => -1_000_000.0,
        None => side(game, seat) - side(game, 1 - seat),
    }
}

fn side(game: &Game, player: PlayerId) -> f32 {
    let commander = game.commander_id(player);
    let mut total = 0.0;
    for (id, role, status) in game.field(player).unwrap_or_default() {
        let mut worth = hero_worth(game, player, id, role, status);
        if commander == Some(id) {
            // Losing the commander loses the game.
            worth *= 2.0;
        }
        total += worth;
    }
    let cards = game.hand(player).unwrap_or_default().len();
    total += cards.min(game.rules().max_hand_size) as f32 * 1.5;
    total += game.hero_hand(player).unwrap_or_default().len() as f32 * 3.0;
    total += game.supply(player).unwrap_or_default().min(20) as f32 * 0.4;
    // Dear enough that stacking heroes into one by sacrifice rarely pays.
    total -= game.purgatory(player).unwrap_or_default().len() as f32 * 22.0;
    total -= supply_shortfall(game, player) * 3.0;
    total
}

/// Supply that will be missing over the next few turns if the board stays
/// as it is.
fn supply_shortfall(game: &Game, player: PlayerId) -> f32 {
    let commander = game.commander_id(player);
    let definition = |id| game.hero_definition(player, id);
    let mut upkeep = 0.0;
    let mut income = 0.0;
    for (id, role, status) in game.field(player).unwrap_or_default() {
        let Some(hero) = definition(id).filter(|_| status == HeroStatus::Active) else {
            continue;
        };
        if role.is_frontline() {
            upkeep += f32::from(hero.upkeep_cost);
        } else if commander != Some(id) {
            income += f32::from(hero.supply_production);
        }
    }
    // The commander produces wherever it is.
    if let Some(hero) = commander.and_then(definition) {
        income += f32::from(hero.supply_production);
    }
    let supply = f32::from(game.supply(player).unwrap_or_default());
    ((upkeep - income) * TURNS_PROVISIONED - supply).max(0.0)
}

fn hero_worth(game: &Game, player: PlayerId, id: HeroId, role: Role, status: HeroStatus) -> f32 {
    let attack = f32::from(game.hero_attack(player, id).unwrap_or_default());
    let defense = f32::from(game.hero_defense(player, id).unwrap_or_default());
    let production = game
        .hero_definition(player, id)
        .map_or(0.0, |hero| f32::from(hero.supply_production));
    let stats = attack + defense + f32::from(game.hero_genome(player, id).unwrap_or_default()) * 0.3;
    // What the hero contributes from where it stands.
    let fit = match role {
        Role::Attacker => attack * 0.5,
        Role::Defender => defense * 0.5,
        Role::Support => production * 1.5,
    };
    let mut worth = match status {
        HeroStatus::Active => 12.0 + stats + fit,
        HeroStatus::Down | HeroStatus::DownUntilPreparation => 5.0 + stats * 0.4,
        HeroStatus::Purged => 0.0,
    };
    if let Some(flags) = game.hero_flags(player, id) {
        if flags.disabled {
            worth -= 4.0;
        }
        if flags.sealed {
            worth -= 3.0;
        }
        if flags.protected {
            worth += 2.0;
        }
    }
    if game.hero_equipment(player, id).is_some() {
        worth += 2.0;
    }
    worth
}

/// Over the hand limit: throw out a card it holds the most copies of.
fn discard(game: &Game, seat: PlayerId) -> Option<Action> {
    let hand = game.hand_cards(seat)?;
    if hand.len() <= game.rules().max_hand_size {
        return None;
    }
    let copies = |wanted: u32| hand.iter().filter(|card| card.catalog_id == wanted).count();
    hand.iter()
        .max_by_key(|card| (copies(card.catalog_id), !card.is_reaction()))
        .map(|card| Action::DiscardCard { card: card.id })
}

/// Short of supply in preparation: the next hero to go without, cheapest
/// loss first. `None` once the rest can be paid.
fn withhold(game: &Game, seat: PlayerId) -> Option<Action> {
    let upkeep = game.upkeep(seat)?;
    if upkeep.owed <= upkeep.supply {
        return None;
    }
    game.field(seat)?
        .into_iter()
        .filter(|&(id, role, status)| {
            role.is_frontline()
                && status == HeroStatus::Active
                && !upkeep.withheld.contains(&id)
                && game
                    .hero_definition(seat, id)
                    .is_some_and(|hero| hero.upkeep_cost > 0)
        })
        .min_by(|a, b| {
            let worth = |&(id, role, status): &(HeroId, Role, HeroStatus)| {
                let commander = game.commander_id(seat) == Some(id);
                hero_worth(game, seat, id, role, status) + if commander { 100.0 } else { 0.0 }
            };
            worth(a).total_cmp(&worth(b))
        })
        .map(|(hero, _, _)| Action::WithholdSupply { hero })
}

/// The rules won't let the turn move on with the commander held back.
fn deploy_if_forced(game: &Game, seat: PlayerId) -> Option<Action> {
    game.must_deploy_commander(seat)
        .then_some(Action::DeployCommander { slot: None })
}

/// Draws a hero when it has none left to play and can spare the supply.
fn end_turn(game: &Game, seat: PlayerId) -> Action {
    let out_of_heroes = game.hero_hand(seat).unwrap_or_default().is_empty();
    let affordable =
        game.supply(seat).unwrap_or_default() >= game.rules().hero_draw_cost + SUPPLY_RESERVE;
    let draw = if out_of_heroes && affordable && game.can_draw_hero(seat) {
        DrawSource::Hero
    } else {
        DrawSource::Mixed
    };
    Action::EndTurn { draw }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::{DeckList, GameConfig, decks_from_yaml};
    use crate::ruleset::Ruleset;

    fn deal(seed: u64) -> Game {
        let rules = Ruleset::parse_all(include_str!("../data/rules.yaml")).unwrap();
        let config = GameConfig::with_rules(Ruleset::newest(&rules), Some(seed));
        let decks: [DeckList; 2] = decks_from_yaml(include_str!("../data/decks.yaml"))
            .unwrap()
            .try_into()
            .unwrap();
        let mut game =
            Game::from_decks(include_str!("../data/cards.yaml"), decks, config).unwrap();
        game.load_hero_abilities_str(include_str!("../data/abilities.yaml"))
            .unwrap();
        game
    }

    /// Plays until someone wins or `turns` have passed. Every move the bot
    /// chooses has to be legal. `passive` never does anything but advance.
    fn play(mut game: Game, turns: u32, passive: Option<PlayerId>) -> Game {
        let mut moves = 0;
        while game.winner().is_none() && game.turn() <= turns {
            let seat = game.acting_player();
            let mut mv = choose_move(&game, seat).expect("the acting player has a move");
            if passive == Some(seat) {
                if game.pending_attack().is_some() {
                    mv = act(Action::PassResponse);
                } else if game.advance_phase().is_ok() {
                    continue;
                }
            }
            game.apply_move(seat, mv)
                .unwrap_or_else(|error| panic!("turn {}: {mv:?}: {error:?}", game.turn()));
            moves += 1;
            assert!(moves < 2_000, "stuck on turn {}", game.turn());
        }
        game
    }

    #[test]
    fn only_the_acting_player_gets_a_move() {
        let game = deal(1);
        assert!(choose_move(&game, 1 - game.acting_player()).is_none());
        assert!(choose_move(&game, game.acting_player()).is_some());
    }

    #[test]
    fn bots_play_each_other_legally() {
        for seed in 1..=4 {
            play(deal(seed), 30, None);
        }
    }

    #[test]
    fn beats_an_opponent_who_does_nothing() {
        // The bot takes the first deck here. With the second, whose heroes
        // produce no supply, it can starve before it finishes the job.
        for seed in 1..=3 {
            let game = play(deal(seed), 60, Some(1));
            assert_eq!(game.winner(), Some(0), "turn {}", game.turn());
        }
    }
}
