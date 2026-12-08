use super::*;

fn hero(id: HeroId, role: Role, attack: u8, defense: u8) -> HeroDefinition {
    HeroDefinition::new(id, format!("Hero {id}"), [role]).with_stats(attack, defense, 3)
}

fn setup(player: u32, mixed_cards: Vec<MixedCard>) -> PlayerSetup {
    let heroes = (0..5)
        .map(|index| {
            let id = player * 100 + index;
            hero(
                id,
                if index == 0 {
                    Role::Defender
                } else {
                    Role::Attacker
                },
                3,
                2,
            )
        })
        .collect::<Vec<_>>();
    PlayerSetup {
        commander: player * 100,
        heroes,
        special_heroes: vec![],
        mixed_deck: mixed_cards,
    }
}

fn card(id: CardId, kind: MixedCardKind) -> MixedCard {
    MixedCard {
        id,
        catalog_id: id,
        name: format!("Card {id}"),
        text: String::new(),
        kind,
        limit: 0,
    }
}

fn mixed_cards() -> Vec<MixedCard> {
    (0..MIXED_DECK_SIZE as u32)
        .map(|id| {
            card(
                id,
                MixedCardKind::Item {
                    effect: ItemEffect::GenerateSupply { amount: 1 },
                    reaction: false,
                },
            )
        })
        .collect()
}

/// Player 0 starts, every hero starts in hand, no mixed cards in hand.
fn config() -> GameConfig {
    GameConfig {
        starting_supply: 10,
        starting_hand_size: 0,
        starting_hero_hand: 15,
        first_player: Some(0),
        seed: None,
        rules: crate::ruleset::Ruleset::V1,
    }
}

fn start_with(config: GameConfig) -> Game {
    Game::new([setup(0, mixed_cards()), setup(1, mixed_cards())], config).unwrap()
}

fn start_game() -> Game {
    start_with(config())
}

/// Advances one phase, deploying the commander by hand first if the
/// engine refuses to move on without it.
fn advance(game: &mut Game) {
    if let Err(GameError::CommanderMustBeDeployed) = game.advance_phase() {
        let player = game.active_player();
        game.deploy_commander(player, None).unwrap();
        game.advance_phase().unwrap();
    }
}

fn to_main(game: &mut Game) {
    advance(game);
}

fn to_combat(game: &mut Game) {
    advance(game);
    advance(game);
}

fn end_turn(game: &mut Game) {
    while game.phase() != Phase::End {
        advance(game);
    }
    advance(game);
}

/// Removes a hero from wherever it waits (hand, deck or commander seat).
fn take_hero(game: &mut Game, player: PlayerId, id: HeroId) -> HeroDefinition {
    let state = &mut game.players[player];
    if let Some(index) = state.hero_hand.iter().position(|h| h.id == id) {
        return state.hero_hand.remove(index);
    }
    if let Some(index) = state.hero_deck.iter().position(|h| h.id == id) {
        return state.hero_deck.remove(index);
    }
    if state.commander.as_ref().is_some_and(|h| h.id == id) {
        return state.commander.take().unwrap();
    }
    panic!("hero {id} is not waiting to be played");
}

/// Puts a hero straight onto the field, ready to act.
fn place(game: &mut Game, player: PlayerId, definition: HeroDefinition, role: Role, slot: usize) {
    game.players[player]
        .field
        .push(HeroInstance::new(definition, role, slot, 0));
}

fn place_from_hand(game: &mut Game, player: PlayerId, id: HeroId, role: Role, slot: usize) {
    let definition = take_hero(game, player, id);
    place(game, player, definition, role, slot);
}

/// Hero 1 for player 0 and hero 101 for player 1, as attackers in slot 0.
fn add_combatants(game: &mut Game) {
    place_from_hand(game, 0, 1, Role::Attacker, 0);
    place_from_hand(game, 1, 101, Role::Attacker, 0);
}

fn hand_card(game: &mut Game, player: PlayerId, card: MixedCard) {
    game.players[player].hand.push(card);
}

// -- Setup, dice and hands -------------------------------------------------

#[test]
fn dice_decide_who_starts() {
    for _ in 0..20 {
        let game = start_with(GameConfig {
            first_player: None,
            ..config()
        });
        let [first, second] = game.opening_roll();
        assert_ne!(first, second, "ties are rerolled");
        let expected = if first > second { 0 } else { 1 };
        assert_eq!(game.active_player(), expected);
        assert!(matches!(
            game.events()[0],
            GameEvent::DiceRolled { first, .. } if first == expected
        ));
    }
}

#[test]
fn opening_hand_is_three_heroes_and_four_mixed_cards() {
    let game = start_with(GameConfig::default());
    for player in 0..2 {
        assert_eq!(game.hero_hand(player).unwrap().len(), 3);
        assert_eq!(game.hand(player).unwrap().len(), 4);
        // Five heroes minus the commander minus three in hand.
        assert_eq!(game.hero_deck_size(player), Some(1));
        assert!(
            game.hero_hand(player)
                .unwrap()
                .iter()
                .all(|hero| Some(hero.id) != game.commander_id(player)),
            "the commander never sits in the hero deck or hand"
        );
    }
}

#[test]
fn availability_queries_follow_phase_rules() {
    let mut game = start_with(GameConfig {
        starting_hand_size: 3,
        starting_hero_hand: 0,
        ..config()
    });
    // Preparation: nothing to do, nothing playable.
    assert!(!game.has_available_action());
    assert!(game.playable_cards(0).is_empty());

    // Main: supply items are playable, and only for the active player.
    to_main(&mut game);
    assert!(game.has_available_action());
    assert_eq!(game.playable_cards(0).len(), 3);
    assert!(game.playable_cards(1).is_empty());

    // Nothing can be summoned, so the commander must be deployed by hand
    // before the turn can move on.
    assert_eq!(game.advance_phase(), Err(GameError::CommanderMustBeDeployed));
    game.deploy_commander(0, None).unwrap();

    // Combat with no heroes able to attack and only item cards: idle.
    game.advance_phase().unwrap();
    assert!(!game.has_available_action());
    assert!(game.playable_cards(0).is_empty());

    // Queries must not mutate the game.
    assert_eq!(game.hand(0).unwrap().len(), 3);
}

#[test]
fn setup_enforces_rulebook_deck_sizes() {
    let mut invalid = setup(0, mixed_cards());
    invalid.mixed_deck.pop();
    let error = Game::new([invalid, setup(1, mixed_cards())], config()).unwrap_err();
    assert!(matches!(error, GameError::InvalidSetup(_)));
}

#[test]
fn phases_advance_and_end_turn_draws_then_switches_player() {
    let mut game = start_game();
    assert_eq!(game.phase(), Phase::Preparation);
    assert_eq!(game.active_player(), 0);
    end_turn(&mut game);
    assert_eq!(game.active_player(), 1);
    assert_eq!(game.turn(), 2);
    assert_eq!(game.phase(), Phase::Preparation);
    assert_eq!(game.hand(0).unwrap().len(), 1);
}

#[test]
fn end_of_turn_hero_draw_costs_three_supply() {
    let mut game = start_with(GameConfig {
        starting_hero_hand: 0,
        ..config()
    });
    while game.phase() != Phase::End {
        advance(&mut game);
    }
    assert!(game.has_available_action(), "the draw choice waits for the player");
    let supply = game.supply(0).unwrap();
    game.end_turn(0, DrawSource::Hero).unwrap();
    assert_eq!(game.supply(0), Some(supply - HERO_DRAW_COST));
    assert_eq!(game.hero_hand(0).unwrap().len(), 1);
    assert_eq!(game.hand(0).unwrap().len(), 0, "no mixed card on a hero draw");
    assert_eq!(game.active_player(), 1);
}

#[test]
fn hero_draw_needs_supply() {
    let mut game = start_with(GameConfig {
        starting_hero_hand: 0,
        ..config()
    });
    while game.phase() != Phase::End {
        advance(&mut game);
    }
    game.players[0].supply = HERO_DRAW_COST - 1;
    assert!(!game.has_available_action(), "nothing to choose: skip with a mixed draw");
    assert_eq!(
        game.end_turn(0, DrawSource::Hero),
        Err(GameError::InsufficientSupply)
    );
}

// -- Summoning and slots ---------------------------------------------------

#[test]
fn summoned_heroes_cannot_attack_until_a_later_turn() {
    let mut game = start_game();
    place_from_hand(&mut game, 1, 101, Role::Attacker, 0);
    to_main(&mut game);
    game.summon_hero(0, 1, Role::Attacker, None).unwrap();
    game.advance_phase().unwrap();
    assert_eq!(game.attack(0, 1, 101), Err(GameError::CannotAttack));
}

#[test]
fn summons_fill_slots_left_to_right_or_where_asked() {
    let mut game = start_game();
    to_main(&mut game);
    game.summon_hero(0, 1, Role::Attacker, Some(3)).unwrap();
    game.summon_hero(0, 2, Role::Attacker, None).unwrap();
    assert_eq!(game.hero_slot(0, 1), Some(3));
    assert_eq!(game.hero_slot(0, 2), Some(0));
    assert_eq!(
        game.summon_hero(0, 3, Role::Attacker, Some(3)),
        Err(GameError::InvalidSlot)
    );
}

#[test]
fn summoning_to_the_frontline_costs_no_supply() {
    let mut game = start_game();
    game.players[0].supply = 0;
    to_main(&mut game);
    game.summon_hero(0, 1, Role::Attacker, None).unwrap();
    assert_eq!(game.supply(0), Some(0));
}

// -- Combat ----------------------------------------------------------------

#[test]
fn stronger_attack_downs_target_and_next_attack_purges_it() {
    let mut game = start_game();
    add_combatants(&mut game);
    to_combat(&mut game);
    game.attack(0, 1, 101).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
    place(&mut game, 0, hero(2, Role::Attacker, 3, 2), Role::Attacker, 1);
    game.attack(0, 2, 101).unwrap();
    assert_eq!(game.hero_status(1, 101), None);
    assert!(game.in_purgatory(1, 101));
}

#[test]
fn purgatory_frees_the_field_slot() {
    let mut game = start_game();
    add_combatants(&mut game);
    to_combat(&mut game);
    game.attack(0, 1, 101).unwrap();
    place(&mut game, 0, hero(2, Role::Attacker, 3, 2), Role::Attacker, 1);
    game.attack(0, 2, 101).unwrap();
    assert!(game.field(1).unwrap().iter().all(|(id, _, _)| *id != 101));
    assert_eq!(game.players[1].zone_len(Role::Attacker), 0);
    assert!(game.players[1].slot_free(0));
}

#[test]
fn equal_attack_downs_both_heroes_temporarily() {
    let mut game = start_game();
    add_combatants(&mut game);
    to_combat(&mut game);
    game.players[1].hero_mut(101).unwrap().definition.defense = 3;
    game.attack(0, 1, 101).unwrap();
    assert_eq!(game.hero_status(0, 1), Some(HeroStatus::DownUntilPreparation));
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::DownUntilPreparation));
}

#[test]
fn genome_attack_uses_genome_and_prevents_normal_attack() {
    let mut game = start_game();
    hand_card(
        &mut game,
        0,
        card(
            500,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::attack(2),
                heroes: vec![],
            },
        ),
    );
    add_combatants(&mut game);
    to_combat(&mut game);
    game.players[1].hero_mut(101).unwrap().definition.defense = 4;
    game.play_ability(0, 500, 1, Some(101), None).unwrap();
    assert_eq!(game.hero_genome(0, 1), Some(2));
    assert_eq!(game.attack(0, 1, 101), Err(GameError::CannotAttack));
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
}

#[test]
fn ability_cards_only_work_for_their_hero() {
    let mut game = start_game();
    hand_card(
        &mut game,
        0,
        card(
            500,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::attack(2),
                heroes: vec![2],
            },
        ),
    );
    add_combatants(&mut game);
    to_combat(&mut game);
    assert_eq!(
        game.play_ability(0, 500, 1, Some(101), None),
        Err(GameError::WrongHero)
    );
}

#[test]
fn second_attack_on_commander_ends_game() {
    let mut game = start_game();
    to_main(&mut game);
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    place_from_hand(&mut game, 1, 100, Role::Defender, 0);
    game.advance_phase().unwrap();
    game.attack(0, 1, 100).unwrap();
    place(&mut game, 0, hero(2, Role::Attacker, 3, 2), Role::Attacker, 1);
    game.attack(0, 2, 100).unwrap();
    assert_eq!(game.winner(), Some(0));
    assert_eq!(game.phase(), Phase::GameOver);
}

// Rule 2: the support zone is out of reach while the frontline is held.
#[test]
fn support_zone_needs_reach_while_the_frontline_is_held() {
    let mut game = start_game();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    place_from_hand(&mut game, 1, 101, Role::Attacker, 0);
    place(&mut game, 1, hero(150, Role::Support, 1, 1), Role::Support, 0);
    hand_card(
        &mut game,
        0,
        card(
            500,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::Attack {
                    power: 0,
                    reaches_support: true,
                    unblockable: false,
                    extra_targets: 0,
                    all_targets: false,
                    purge: false,
                    discard_equipment: false,
                    per_ally: None,
                    weaken: 0,
                },
                heroes: vec![],
            },
        ),
    );
    to_combat(&mut game);
    assert_eq!(game.attack(0, 1, 150), Err(GameError::InvalidTarget));
    game.play_ability(0, 500, 1, Some(150), None).unwrap();
    assert_eq!(game.hero_status(1, 150), Some(HeroStatus::Down));
}

#[test]
fn support_zone_is_open_once_the_frontline_is_empty() {
    let mut game = start_game();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    place(&mut game, 1, hero(150, Role::Support, 1, 1), Role::Support, 0);
    to_combat(&mut game);
    game.attack(0, 1, 150).unwrap();
    assert_eq!(game.hero_status(1, 150), Some(HeroStatus::Down));
}

#[test]
fn reaches_support_trait_lets_a_hero_hit_the_support_zone() {
    let mut game = start_game();
    let mut velox = take_hero(&mut game, 0, 1);
    velox.traits = vec![HeroTrait::ReachesSupport];
    place(&mut game, 0, velox, Role::Attacker, 0);
    place_from_hand(&mut game, 1, 101, Role::Attacker, 0);
    place(&mut game, 1, hero(150, Role::Support, 1, 1), Role::Support, 0);
    to_combat(&mut game);
    game.attack(0, 1, 150).unwrap();
    assert_eq!(game.hero_status(1, 150), Some(HeroStatus::Down));
}

#[test]
fn guardian_must_be_attacked_first() {
    let mut game = start_game();
    add_combatants(&mut game);
    let mut guardian = hero(160, Role::Defender, 1, 9);
    guardian.traits = vec![HeroTrait::Guardian];
    place(&mut game, 1, guardian, Role::Defender, 1);
    to_combat(&mut game);
    assert_eq!(game.attack(0, 1, 101), Err(GameError::InvalidTarget));
    game.attack(0, 1, 160).unwrap();
}

#[test]
fn extra_targets_hit_the_nearest_frontline_neighbours() {
    let mut game = start_game();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    for (id, slot) in [(101, 0), (102, 1), (103, 2), (104, 4)] {
        place_from_hand(&mut game, 1, id, Role::Attacker, slot);
    }
    hand_card(
        &mut game,
        0,
        card(
            500,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::Attack {
                    power: 0,
                    reaches_support: false,
                    unblockable: false,
                    extra_targets: 2,
                    all_targets: false,
                    purge: false,
                    discard_equipment: false,
                    per_ally: None,
                    weaken: 0,
                },
                heroes: vec![],
            },
        ),
    );
    to_combat(&mut game);
    game.play_ability(0, 500, 1, Some(102), None).unwrap();
    for id in [101, 102, 103] {
        assert_eq!(game.hero_status(1, id), Some(HeroStatus::Down), "hero {id}");
    }
    assert_eq!(game.hero_status(1, 104), Some(HeroStatus::Active));
}

// -- Rule 1: taunt ------------------------------------------------------------

/// Player 0's attacker 1 vs player 1's attacker 101 in slot 1, with a
/// defender (taunt arrow `direction`) in `slot`.
fn taunt_game(direction: TauntDirection, slot: usize) -> Game {
    let mut game = start_game();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    place_from_hand(&mut game, 1, 101, Role::Attacker, 1);
    let mut defender = take_hero(&mut game, 1, 100);
    defender.defense = 9;
    defender.taunt = Some(direction);
    place(&mut game, 1, defender, Role::Defender, slot);
    to_combat(&mut game);
    game
}

#[test]
fn taunt_pulls_the_attack_onto_the_defender() {
    // Defender right of the target, pointing left at it.
    let mut game = taunt_game(TauntDirection::Left, 2);
    game.attack(0, 1, 101).unwrap();
    assert_eq!(game.acting_player(), 1, "the defender gets to answer");
    assert_eq!(game.response_options(), vec![Action::Taunt { hero: 100 }]);
    assert_eq!(game.advance_phase(), Err(GameError::AwaitingResponse));
    assert_eq!(game.attack(0, 1, 101), Err(GameError::AwaitingResponse));
    game.taunt(1, 100).unwrap();
    assert!(game.pending_attack().is_none());
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Active));
    assert_eq!(game.hero_status(1, 100), Some(HeroStatus::Active), "3 atk < 9 def");
}

#[test]
fn taunt_only_reaches_the_side_its_arrow_points_to() {
    // Defender right of the target but pointing right: no taunt, so the
    // attack lands at once without asking.
    let mut game = taunt_game(TauntDirection::Right, 2);
    game.attack(0, 1, 101).unwrap();
    assert!(game.pending_attack().is_none());
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));

    // Pointing right from the left of the target works.
    let mut game = taunt_game(TauntDirection::Right, 0);
    game.attack(0, 1, 101).unwrap();
    assert_eq!(game.response_options(), vec![Action::Taunt { hero: 100 }]);

    // Two slots away is not adjacent.
    let mut game = taunt_game(TauntDirection::Both, 3);
    game.attack(0, 1, 101).unwrap();
    assert!(game.pending_attack().is_none());
}

#[test]
fn defender_may_let_the_attack_through() {
    let mut game = taunt_game(TauntDirection::Both, 2);
    game.attack(0, 1, 101).unwrap();
    assert_eq!(game.pass_response(0), Err(GameError::WrongPlayer));
    game.pass_response(1).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
}

#[test]
fn taunt_is_once_per_round() {
    let mut game = taunt_game(TauntDirection::Both, 2);
    place(&mut game, 0, hero(2, Role::Attacker, 3, 2), Role::Attacker, 1);
    game.attack(0, 1, 101).unwrap();
    game.taunt(1, 100).unwrap();
    game.attack(0, 2, 101).unwrap();
    assert!(game.pending_attack().is_none(), "no second taunt this round");
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
    // Refreshed at its owner's preparation.
    end_turn(&mut game);
    assert!(!game.hero_flags(1, 100).unwrap().taunt_used);
}

#[test]
fn only_active_defenders_taunt() {
    let mut game = taunt_game(TauntDirection::Both, 2);
    game.players[1].hero_mut(100).unwrap().role = Role::Attacker;
    game.attack(0, 1, 101).unwrap();
    assert!(game.pending_attack().is_none());
}

// -- Rule 8: reactions ------------------------------------------------------

#[test]
fn reaction_item_answers_an_attack_on_the_opponents_turn() {
    let mut game = start_game();
    add_combatants(&mut game);
    hand_card(
        &mut game,
        1,
        card(
            900,
            MixedCardKind::Item {
                effect: ItemEffect::LockAttacks,
                reaction: true,
            },
        ),
    );
    to_combat(&mut game);
    game.attack(0, 1, 101).unwrap();
    assert_eq!(
        game.response_options(),
        vec![Action::PlayItem {
            card: 900,
            target: Some(101),
            second_target: None
        }]
    );
    game.play_item(1, 900, Some(101), None).unwrap();
    assert!(game.pending_attack().is_none());
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Active));
    assert!(game.attacks_locked());
    assert!(
        game.events()
            .iter()
            .any(|event| matches!(event, GameEvent::AttackCancelled { target: 101, .. }))
    );
}

#[test]
fn ordinary_items_cannot_be_played_in_response() {
    let mut game = start_game();
    add_combatants(&mut game);
    hand_card(
        &mut game,
        1,
        card(
            900,
            MixedCardKind::Item {
                effect: ItemEffect::GenerateSupply { amount: 1 },
                reaction: false,
            },
        ),
    );
    to_combat(&mut game);
    game.attack(0, 1, 101).unwrap();
    assert!(game.pending_attack().is_none(), "nothing to answer with");
}

#[test]
fn barricade_protects_two_zones() {
    let mut game = start_game();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    place(&mut game, 0, hero(2, Role::Attacker, 3, 2), Role::Attacker, 1);
    place_from_hand(&mut game, 1, 101, Role::Attacker, 3);
    place_from_hand(&mut game, 1, 102, Role::Attacker, 4);
    hand_card(
        &mut game,
        1,
        card(
            900,
            MixedCardKind::Item {
                effect: ItemEffect::Protect { zones: 2 },
                reaction: true,
            },
        ),
    );
    to_combat(&mut game);
    game.attack(0, 1, 102).unwrap();
    game.play_item(1, 900, Some(102), None).unwrap();
    assert_eq!(game.hero_status(1, 102), Some(HeroStatus::Active));
    // The barricade covers slots 3 and 4.
    assert_eq!(game.attack(0, 2, 101), Err(GameError::InvalidTarget));
}

#[test]
fn block_card_cancels_an_attack_unless_unblockable() {
    let block = |id| {
        card(
            id,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::Block { self_only: true },
                heroes: vec![],
            },
        )
    };
    let mut game = start_game();
    add_combatants(&mut game);
    hand_card(&mut game, 1, block(900));
    to_combat(&mut game);
    game.attack(0, 1, 101).unwrap();
    game.play_ability(1, 900, 101, None, None).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Active));
    assert_eq!(game.hero_genome(1, 101), Some(2));

    let mut game = start_game();
    let mut leo = take_hero(&mut game, 0, 1);
    leo.traits = vec![HeroTrait::Unavoidable];
    place(&mut game, 0, leo, Role::Attacker, 0);
    place_from_hand(&mut game, 1, 101, Role::Attacker, 0);
    hand_card(&mut game, 1, block(900));
    to_combat(&mut game);
    game.attack(0, 1, 101).unwrap();
    assert!(game.pending_attack().is_none(), "an unavoidable attack can't be blocked");
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
}

#[test]
fn block_cards_are_reactions_only() {
    let mut game = start_game();
    add_combatants(&mut game);
    hand_card(
        &mut game,
        0,
        card(
            900,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::Block { self_only: false },
                heroes: vec![],
            },
        ),
    );
    to_main(&mut game);
    assert_eq!(
        game.play_ability(0, 900, 1, None, None),
        Err(GameError::NoPendingAttack)
    );
    assert!(game.playable_cards(0).is_empty());
}

// -- Rule 3: role change spends the hero --------------------------------------

#[test]
fn changing_role_spends_the_hero_for_the_turn() {
    let mut game = start_game();
    let mut flexible = take_hero(&mut game, 0, 1);
    flexible.roles = vec![Role::Attacker, Role::Defender];
    place(&mut game, 0, flexible, Role::Attacker, 0);
    place_from_hand(&mut game, 1, 101, Role::Attacker, 0);
    to_main(&mut game);
    game.change_role(0, 1, Role::Defender, None).unwrap();
    assert!(game.hero_flags(0, 1).unwrap().spent);
    game.advance_phase().unwrap();
    assert_eq!(game.attack(0, 1, 101), Err(GameError::CannotAttack));
}

#[test]
fn a_hero_that_acted_cannot_change_role() {
    let mut game = start_game();
    let mut flexible = take_hero(&mut game, 0, 1);
    flexible.roles = vec![Role::Attacker, Role::Support];
    place(&mut game, 0, flexible, Role::Attacker, 0);
    game.players[0].hero_mut(1).unwrap().acted = true;
    to_main(&mut game);
    assert_eq!(
        game.change_role(0, 1, Role::Support, None),
        Err(GameError::HeroActed)
    );
}

#[test]
fn moving_to_the_frontline_takes_a_slot() {
    let mut game = start_game();
    let mut flexible = take_hero(&mut game, 0, 1);
    flexible.roles = vec![Role::Attacker, Role::Support];
    place(&mut game, 0, flexible, Role::Support, 0);
    place(&mut game, 0, hero(2, Role::Attacker, 3, 2), Role::Attacker, 0);
    to_main(&mut game);
    game.change_role(0, 1, Role::Attacker, None).unwrap();
    assert_eq!(game.hero_slot(0, 1), Some(1));
}

// -- Rules 4 and 5: downed supports, recovery ----------------------------------

#[test]
fn downed_support_heroes_produce_nothing() {
    let mut game = start_game();
    let mut producer = hero(150, Role::Support, 0, 1);
    producer.supply_production = 3;
    place(&mut game, 0, producer, Role::Support, 0);
    game.players[0].supply = 0;
    game.prepare_active_player();
    assert_eq!(game.supply(0), Some(3));
    game.players[0].hero_mut(150).unwrap().status = HeroStatus::Down;
    game.players[0].supply = 0;
    game.prepare_active_player();
    assert_eq!(game.supply(0), Some(0));
}

#[test]
fn downed_heroes_lose_their_traits() {
    let mut game = start_game();
    let mut healer = hero(150, Role::Support, 0, 1);
    healer.traits = vec![HeroTrait::GenomeAura { amount: 1 }];
    place(&mut game, 0, healer, Role::Support, 0);
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    game.players[0].hero_mut(1).unwrap().genome = 0;
    game.prepare_active_player();
    assert_eq!(game.hero_genome(0, 1), Some(1));
    game.players[0].hero_mut(150).unwrap().status = HeroStatus::Down;
    game.prepare_active_player();
    assert_eq!(game.hero_genome(0, 1), Some(1), "a downed healer heals nobody");
}

#[test]
fn recovery_abilities_need_a_support_hero() {
    let mut game = start_game();
    let mut medic = take_hero(&mut game, 0, 1);
    medic.roles = vec![Role::Attacker, Role::Support];
    place(&mut game, 0, medic, Role::Attacker, 0);
    place(&mut game, 0, hero(2, Role::Attacker, 3, 2), Role::Attacker, 1);
    game.players[0].hero_mut(2).unwrap().status = HeroStatus::Down;
    hand_card(
        &mut game,
        0,
        card(
            500,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::RecoverHero,
                heroes: vec![],
            },
        ),
    );
    to_main(&mut game);
    assert_eq!(
        game.play_ability(0, 500, 1, Some(2), None),
        Err(GameError::NeedsSupport)
    );
    game.players[0].hero_mut(1).unwrap().role = Role::Support;
    game.play_ability(0, 500, 1, Some(2), None).unwrap();
    assert_eq!(game.hero_status(0, 2), Some(HeroStatus::Active));
}

#[test]
fn sealed_heroes_cannot_be_recovered() {
    let mut game = start_game();
    add_combatants(&mut game);
    hand_card(
        &mut game,
        0,
        card(
            500,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::Seal,
                heroes: vec![],
            },
        ),
    );
    hand_card(
        &mut game,
        1,
        card(
            600,
            MixedCardKind::Item {
                effect: ItemEffect::RecoverHero,
                reaction: false,
            },
        ),
    );
    to_main(&mut game);
    game.play_ability(0, 500, 1, Some(101), None).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
    end_turn(&mut game);
    to_main(&mut game);
    assert_eq!(
        game.play_item(1, 600, Some(101), None),
        Err(GameError::HeroUnavailable)
    );
}

#[test]
fn sacrifice_purges_two_chosen_allies_and_buffs_the_source() {
    let mut game = start_game();
    let mut source = hero(1, Role::Attacker, 3, 2);
    source.race = "Lidérc".into();
    place(&mut game, 0, source, Role::Attacker, 0);
    let mut first = hero(2, Role::Attacker, 4, 1);
    first.race = "Lidérc".into();
    place(&mut game, 0, first, Role::Attacker, 1);
    let mut second = hero(3, Role::Attacker, 2, 3);
    second.race = "Lidérc".into();
    place(&mut game, 0, second, Role::Attacker, 2);
    // Neither a valid sacrifice: a different race, and an enemy hero.
    place(&mut game, 0, hero(4, Role::Attacker, 9, 9), Role::Attacker, 3);
    let mut enemy = hero(101, Role::Attacker, 9, 9);
    enemy.race = "Lidérc".into();
    place(&mut game, 1, enemy, Role::Attacker, 0);
    hand_card(
        &mut game,
        0,
        card(
            500,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::Sacrifice {
                    race: "Lidérc".into(),
                    count: 2,
                },
                heroes: vec![],
            },
        ),
    );
    to_main(&mut game);

    assert_eq!(
        game.play_ability(0, 500, 1, Some(2), None),
        Err(GameError::InvalidTarget),
        "needs two targets"
    );
    assert_eq!(
        game.play_ability(0, 500, 1, Some(1), Some(2)),
        Err(GameError::InvalidTarget),
        "the source can't sacrifice itself"
    );
    assert_eq!(
        game.play_ability(0, 500, 1, Some(2), Some(4)),
        Err(GameError::InvalidTarget),
        "both targets must be the named race"
    );
    assert_eq!(
        game.play_ability(0, 500, 1, Some(2), Some(101)),
        Err(GameError::UnknownHero(101)),
        "targets must be the activator's own heroes"
    );

    game.play_ability(0, 500, 1, Some(2), Some(3)).unwrap();
    assert!(game.in_purgatory(0, 2));
    assert!(game.in_purgatory(0, 3));
    assert_eq!(game.hero_attack(0, 1), Some(3 + 4 + 2));
    assert_eq!(game.hero_defense(0, 1), Some(2 + 1 + 3));
}

#[test]
fn duel_item_locks_a_pair_of_heroes_until_one_of_them_falls() {
    let mut game = start_game();
    place(&mut game, 0, hero(1, Role::Attacker, 5, 5), Role::Attacker, 0);
    place(&mut game, 0, hero(2, Role::Attacker, 10, 10), Role::Attacker, 1);
    place(&mut game, 1, hero(101, Role::Attacker, 1, 1), Role::Attacker, 0);
    place(&mut game, 1, hero(102, Role::Attacker, 1, 1), Role::Attacker, 1);
    hand_card(
        &mut game,
        0,
        card(
            900,
            MixedCardKind::Item {
                effect: ItemEffect::Duel,
                reaction: false,
            },
        ),
    );
    to_main(&mut game);

    assert_eq!(
        game.play_item(0, 900, None, Some(101)),
        Err(GameError::InvalidTarget),
        "needs an own hero too"
    );
    assert_eq!(
        game.play_item(0, 900, Some(1), None),
        Err(GameError::InvalidTarget),
        "needs an enemy hero too"
    );
    assert_eq!(
        game.play_item(0, 900, Some(1), Some(2)),
        Err(GameError::UnknownHero(2)),
        "the second target must be an enemy hero"
    );
    assert_eq!(
        game.play_item(0, 900, Some(101), Some(101)),
        Err(GameError::UnknownHero(101)),
        "the first target must be an own hero"
    );

    game.play_item(0, 900, Some(1), Some(101)).unwrap();
    advance(&mut game);

    assert!(
        !game.can_perform(0, Action::Attack { attacker: 1, target: 102 }),
        "the duel-locked hero can't attack anyone but its partner"
    );
    assert!(
        game.can_perform(0, Action::Attack { attacker: 1, target: 101 }),
        "the duel-locked hero can still attack its partner"
    );
    assert!(
        game.can_perform(0, Action::Attack { attacker: 2, target: 101 }),
        "a hero outside the duel isn't restricted from attacking a locked hero"
    );

    // Down the locked enemy hero with the uninvolved attacker, so the
    // duel-locked hero (1) never acts and its lock-based restriction can
    // still be observed afterwards.
    game.attack(0, 2, 101).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));

    assert!(
        game.can_perform(0, Action::Attack { attacker: 1, target: 102 }),
        "the duel lifted once its partner went down"
    );
}

// -- Rule 6: supply shortage -------------------------------------------------

#[test]
fn short_supply_lets_the_player_choose_who_goes_without() {
    let mut game = start_game();
    for (id, slot) in [(1, 0), (2, 1)] {
        let mut hungry = take_hero(&mut game, 0, id);
        hungry.upkeep_cost = 2;
        place(&mut game, 0, hungry, Role::Attacker, slot);
    }
    game.players[0].supply = 3;
    game.prepare_active_player();
    assert_eq!(
        game.upkeep(0),
        Some(UpkeepView {
            due: 4,
            supply: 3,
            withheld: vec![],
            owed: 4
        })
    );
    assert!(game.has_available_action(), "the choice blocks auto-advance");
    assert_eq!(game.advance_phase(), Err(GameError::InsufficientSupply));

    game.withhold_supply(0, 2).unwrap();
    assert_eq!(game.upkeep(0).unwrap().owed, 2);
    game.advance_phase().unwrap();
    assert_eq!(game.phase(), Phase::Main);
    assert_eq!(game.supply(0), Some(1), "only hero 1 was paid");
    assert!(!game.players[0].hero(1).unwrap().halved_by_shortage);
    assert!(game.players[0].hero(2).unwrap().halved_by_shortage);
}

fn supply_card(id: CardId) -> MixedCard {
    card(
        id,
        MixedCardKind::Item {
            effect: ItemEffect::GenerateSupply { amount: 1 },
            reaction: false,
        },
    )
}

#[test]
fn hand_over_the_limit_blocks_other_actions_until_discarded() {
    let mut game = start_game();
    to_main(&mut game);
    for id in 0..8 {
        hand_card(&mut game, 0, supply_card(id));
    }
    assert_eq!(game.hand(0).unwrap().len(), 8);
    assert!(game.has_available_action(), "the forced discard blocks auto-advance");
    assert_eq!(
        game.summon_hero(0, 1, Role::Attacker, None),
        Err(GameError::HandOverLimit)
    );
    game.discard_excess_card(0, 0).unwrap();
    assert_eq!(game.hand(0).unwrap().len(), 7);
    assert!(game.summon_hero(0, 1, Role::Attacker, None).is_ok());
}

#[test]
fn end_of_turn_draw_pauses_for_a_forced_discard_then_resumes() {
    let mut game = start_game();
    for id in 0..7 {
        hand_card(&mut game, 0, supply_card(id));
    }
    to_combat(&mut game); // Preparation -> Main -> Combat
    game.advance_phase().unwrap(); // Combat -> End
    assert_eq!(game.phase(), Phase::End);

    // The end-of-turn draw pushes the hand to 8: the turn can't pass yet.
    game.advance_phase().unwrap();
    assert_eq!(game.hand(0).unwrap().len(), 8);
    assert_eq!(game.phase(), Phase::End);
    assert_eq!(game.active_player(), 0);
    assert_eq!(game.advance_phase(), Err(GameError::HandOverLimit));

    game.discard_excess_card(0, 0).unwrap();
    assert_eq!(game.hand(0).unwrap().len(), 7);
    game.advance_phase().unwrap();
    assert_eq!(game.active_player(), 1, "the turn passes once resolved");
    assert_eq!(game.hand(0).unwrap().len(), 7, "no second draw was taken");
}

#[test]
fn search_hero_picks_a_chosen_hero_instead_of_drawing_blind() {
    let mut game = start_with(GameConfig {
        starting_hero_hand: 0,
        ..config()
    });
    to_main(&mut game);
    hand_card(
        &mut game,
        0,
        card(
            900,
            MixedCardKind::Item {
                effect: ItemEffect::SearchHero { cost: 2 },
                reaction: false,
            },
        ),
    );
    game.players[0].supply = 5;
    assert!(game.players[0].hero_deck.iter().any(|h| h.id == 3), "hero 3 starts in the deck");
    assert_eq!(
        game.play_item(0, 900, None, None),
        Err(GameError::InvalidTarget),
        "a search must name which hero"
    );
    game.play_item(0, 900, Some(3), None).unwrap();
    assert!(game.hero_hand(0).unwrap().iter().any(|h| h.id == 3));
    assert!(!game.players[0].hero_deck.iter().any(|h| h.id == 3));
    assert_eq!(game.supply(0), Some(3));
}

#[test]
fn withholding_is_only_for_a_shortage() {
    let mut game = start_game();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    assert_eq!(game.withhold_supply(0, 1), Err(GameError::WrongPhase));
}

#[test]
fn unpaid_heroes_are_halved_then_downed_then_exempt() {
    let mut game = start_game();
    let mut frontline = take_hero(&mut game, 0, 1).with_supply(1, 0);
    frontline.attack = 4;
    place(&mut game, 0, frontline, Role::Attacker, 0);
    for expected in [Some(HeroStatus::Active), Some(HeroStatus::Down)] {
        game.players[0].supply = 0;
        game.prepare_active_player();
        game.withhold_supply(0, 1).unwrap();
        game.settle_upkeep().unwrap();
        assert_eq!(game.hero_status(0, 1), expected);
    }
    // Once down, the hero owes no more upkeep: preparation no longer
    // stalls on it, and it stays down instead of being purged by further
    // shortage.
    game.players[0].supply = 0;
    game.prepare_active_player();
    assert_eq!(game.withhold_supply(0, 1), Err(GameError::WrongPhase));
    assert_eq!(game.hero_status(0, 1), Some(HeroStatus::Down));
    assert!(!game.in_purgatory(0, 1));
}

// -- Rule 7 and §12: the commander ----------------------------------------------

#[test]
fn commander_is_forced_onto_the_frontline_when_nothing_can_be_summoned() {
    let mut game = start_with(GameConfig {
        starting_hero_hand: 0,
        ..config()
    });
    game.advance_phase().unwrap();
    assert_eq!(game.phase(), Phase::Main);
    // Nothing is auto-placed; the player still gets to choose where.
    assert!(!game.commander_deployed(0));
    assert_eq!(game.advance_phase(), Err(GameError::CommanderMustBeDeployed));
    game.deploy_commander(0, Some(2)).unwrap();
    assert!(game.hero_role(0, 0).unwrap().is_frontline());
    assert_eq!(game.hero_slot(0, 0), Some(2));
}

#[test]
fn commander_must_deploy_after_two_turns_with_an_empty_field() {
    let mut game = start_game();
    // Player 0 holds back heroes on turns 1 and 3 (their own turns 1 and 2).
    for _ in 0..2 {
        end_turn(&mut game);
        assert!(!game.commander_deployed(0));
        end_turn(&mut game);
    }
    // Own turn 3: leaving the main phase with an empty field needs it.
    assert_eq!(game.turns_taken(0), Some(3));
    to_main(&mut game);
    assert!(game.must_deploy_commander(0), "may also be deployed by hand now");
    assert_eq!(game.advance_phase(), Err(GameError::CommanderMustBeDeployed));
    game.deploy_commander(0, None).unwrap();
    assert!(game.commander_deployed(0));
    assert!(game.hero_role(0, 0).unwrap().is_frontline());
}

#[test]
fn summoning_a_hero_avoids_the_forced_commander() {
    let mut game = start_game();
    for _ in 0..2 {
        end_turn(&mut game);
        end_turn(&mut game);
    }
    to_main(&mut game);
    game.summon_hero(0, 1, Role::Attacker, None).unwrap();
    game.advance_phase().unwrap();
    assert!(!game.commander_deployed(0));
}

#[test]
fn commander_deploys_once_frontline_is_empty_even_with_a_full_support_zone() {
    let mut game = start_with(GameConfig {
        starting_hero_hand: 0,
        ..config()
    });
    place(&mut game, 0, hero(999, Role::Support, 1, 1), Role::Support, 0);
    to_main(&mut game);
    assert!(game.must_deploy_commander(0), "the support zone doesn't matter");
    game.deploy_commander(0, None).unwrap();
    assert!(game.commander_deployed(0));
}

#[test]
fn commander_deploy_lets_the_player_pick_a_slot() {
    let mut game = start_game();
    for _ in 0..2 {
        end_turn(&mut game);
        end_turn(&mut game);
    }
    to_main(&mut game);
    assert!(game.must_deploy_commander(0), "may also be deployed by hand now");
    game.deploy_commander(0, Some(3)).unwrap();
    assert!(game.commander_deployed(0));
    assert_eq!(game.hero_slot(0, 0), Some(3));
}

#[test]
fn commander_deploys_without_touching_supply() {
    let mut game = start_with(GameConfig {
        starting_hero_hand: 0,
        ..config()
    });
    game.players[0].supply = 2;
    to_main(&mut game);
    game.deploy_commander(0, None).unwrap();
    assert!(game.commander_deployed(0));
    assert_eq!(game.supply(0), Some(2));
}

#[test]
fn commander_production_counts_once() {
    let mut game = start_game();
    let mut commander = take_hero(&mut game, 0, 0);
    commander.supply_production = 3;
    commander.roles = vec![Role::Support];
    place(&mut game, 0, commander, Role::Support, 0);
    game.players[0].supply = 0;
    game.prepare_active_player();
    assert_eq!(game.supply(0), Some(3));
}

#[test]
fn commander_produces_while_off_the_field() {
    let mut game = start_game();
    game.players[0].commander.as_mut().unwrap().supply_production = 5;
    game.players[0].supply = 0;
    game.prepare_active_player();
    assert_eq!(game.supply(0), Some(5));
}

#[test]
fn commander_does_not_produce_on_the_frontline() {
    let mut game = start_game();
    let mut commander = take_hero(&mut game, 0, 0);
    commander.supply_production = 5;
    place(&mut game, 0, commander, Role::Attacker, 0);
    game.players[0].supply = 0;
    game.prepare_active_player();
    assert_eq!(game.supply(0), Some(0));
}

// -- Traits ----------------------------------------------------------------

#[test]
fn growth_and_bounty_reward_defeats() {
    let mut game = start_game();
    let mut wraith = take_hero(&mut game, 0, 1);
    wraith.traits = vec![HeroTrait::GrowthOnKill {
        attack: 2,
        defense: 2,
    }];
    place(&mut game, 0, wraith, Role::Attacker, 0);
    game.players[0].commander.as_mut().unwrap().traits = vec![HeroTrait::KillBounty { supply: 5 }];
    place_from_hand(&mut game, 1, 101, Role::Attacker, 0);
    game.players[1].hero_mut(101).unwrap().status = HeroStatus::Down;
    to_combat(&mut game);
    let supply = game.supply(0).unwrap();
    game.attack(0, 1, 101).unwrap();
    assert!(game.in_purgatory(1, 101));
    assert_eq!(game.supply(0), Some(supply + 5));
    assert_eq!(game.hero_attack(0, 1), Some(5));
    assert_eq!(game.hero_defense(0, 1), Some(4));
}

#[test]
fn growth_on_kill_does_not_trigger_on_a_mere_down_only_on_purge() {
    let mut game = start_game();
    let mut wraith = take_hero(&mut game, 0, 1);
    wraith.traits = vec![HeroTrait::GrowthOnKill {
        attack: 2,
        defense: 2,
    }];
    place(&mut game, 0, wraith, Role::Attacker, 0);
    place_from_hand(&mut game, 0, 2, Role::Attacker, 1);
    place_from_hand(&mut game, 1, 101, Role::Attacker, 0);
    to_combat(&mut game);

    // A different attacker knocks the target Down (not purged): the
    // trait-holder didn't land the hit, so it shouldn't grow either way,
    // but this also pins down that merely-Down alone grants no growth.
    game.attack(0, 2, 101).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
    assert_eq!(game.hero_attack(0, 1), Some(3));
    assert_eq!(game.hero_defense(0, 1), Some(2));

    // The trait-holder finishes off the already-Down target, purging it:
    // growth applies now.
    game.attack(0, 1, 101).unwrap();
    assert!(game.in_purgatory(1, 101));
    assert_eq!(game.hero_attack(0, 1), Some(5));
    assert_eq!(game.hero_defense(0, 1), Some(4));
}

#[test]
fn growth_on_ally_down_triggers_when_a_named_ally_goes_down_or_is_purged() {
    let mut game = start_game();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    place_from_hand(&mut game, 0, 2, Role::Attacker, 1);
    let mut rose = take_hero(&mut game, 1, 101);
    rose.traits = vec![HeroTrait::GrowthOnAllyDown {
        names: vec!["Tristan".into()],
        attack: 6,
        max: None,
    }];
    place(&mut game, 1, rose, Role::Attacker, 0);
    let mut tristan = take_hero(&mut game, 1, 102);
    tristan.name = "Tristan".into();
    place(&mut game, 1, tristan, Role::Attacker, 1);
    to_combat(&mut game);

    game.attack(0, 1, 102).unwrap();
    assert_eq!(game.hero_status(1, 102), Some(HeroStatus::Down));
    assert_eq!(game.hero_attack(1, 101), Some(9), "+6 when the ally first goes Down");

    game.attack(0, 2, 102).unwrap();
    assert!(game.in_purgatory(1, 102));
    assert_eq!(game.hero_attack(1, 101), Some(15), "another +6 when the ally is purged");
}

#[test]
fn growth_on_ally_down_stops_at_its_cap() {
    let mut game = start_game();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    place_from_hand(&mut game, 0, 2, Role::Attacker, 1);
    let mut rose = take_hero(&mut game, 1, 101);
    rose.traits = vec![HeroTrait::GrowthOnAllyDown {
        names: vec!["Tristan".into()],
        attack: 6,
        max: Some(6),
    }];
    place(&mut game, 1, rose, Role::Attacker, 0);
    let mut tristan = take_hero(&mut game, 1, 102);
    tristan.name = "Tristan".into();
    place(&mut game, 1, tristan, Role::Attacker, 1);
    to_combat(&mut game);

    game.attack(0, 1, 102).unwrap();
    assert_eq!(game.hero_status(1, 102), Some(HeroStatus::Down));
    assert_eq!(game.hero_attack(1, 101), Some(9), "+6 when the ally first goes Down");

    game.attack(0, 2, 102).unwrap();
    assert!(game.in_purgatory(1, 102));
    assert_eq!(game.hero_attack(1, 101), Some(9), "capped at +6");
}

#[test]
fn search_equipment_per_turn_fetches_a_chosen_equipment_card_once_per_turn() {
    let equipment = card(
        3001,
        MixedCardKind::Equipment {
            attack_bonus: 4,
            defense_bonus: 0,
            heroes: vec![],
        },
    );
    let mut deck = mixed_cards();
    deck[0] = equipment.clone();
    let mut first = setup(0, deck);
    let mut tristan = first.heroes[1].clone();
    tristan.traits = vec![HeroTrait::SearchEquipmentPerTurn];
    first.heroes[1] = tristan;
    let mut game = Game::new([first, setup(1, mixed_cards())], config()).unwrap();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    to_main(&mut game);

    assert!(game.players[0].hand.iter().all(|c| c.id != 3001));
    game.perform(
        0,
        Action::SearchEquipment {
            hero: 1,
            card: 3001,
        },
    )
    .unwrap();
    assert!(game.players[0].hand.iter().any(|c| c.id == 3001));

    let other = card(
        3002,
        MixedCardKind::Equipment {
            attack_bonus: 0,
            defense_bonus: 2,
            heroes: vec![],
        },
    );
    game.players[0].mixed_deck.push_back(other);
    assert_eq!(
        game.perform(0, Action::SearchEquipment { hero: 1, card: 3002 }),
        Err(GameError::AbilityAlreadyUsed),
    );
}

#[test]
fn table_traits_adjust_stats() {
    let mut game = start_game();
    let mut george = take_hero(&mut game, 0, 1);
    george.traits = vec![HeroTrait::AloneDefense { amount: 5 }];
    place(&mut game, 0, george, Role::Attacker, 0);
    assert_eq!(game.hero_defense(0, 1), Some(7));
    place(&mut game, 0, hero(2, Role::Attacker, 3, 2), Role::Attacker, 1);
    assert_eq!(game.hero_defense(0, 1), Some(2));

    let mut skorvax = hero(3, Role::Attacker, 3, 2);
    skorvax.race = "Lidérc".into();
    skorvax.traits = vec![HeroTrait::RaceAttackAura {
        race: "Lidérc".into(),
        amount: 4,
    }];
    place(&mut game, 0, skorvax, Role::Attacker, 2);
    assert_eq!(game.hero_attack(0, 3), Some(7), "the aura includes itself");
    assert_eq!(game.hero_attack(0, 2), Some(3), "other races are unaffected");
}

#[test]
fn v10_defense_traits_adjust_stats() {
    let mut game = start_game();
    let mut burt = take_hero(&mut game, 0, 1);
    burt.class = "Lovag".into();
    burt.traits = vec![HeroTrait::WithAlliesDefense {
        names: vec!["Rosemarry Rodonit".into()],
        amount: 10,
    }];
    let base = burt.defense as u16;
    place(&mut game, 0, burt, Role::Defender, 0);
    assert_eq!(game.hero_defense(0, 1), Some(base));

    let mut rosemarry = hero(2, Role::Attacker, 3, 2);
    rosemarry.name = "Rosemarry Rodonit".into();
    place(&mut game, 0, rosemarry, Role::Attacker, 1);
    assert_eq!(game.hero_defense(0, 1), Some(base + 10));

    let mut baron = hero(3, Role::Attacker, 3, 4);
    baron.class = "Lovag".into();
    baron.traits = vec![HeroTrait::ClassDefenseAura {
        class: "Lovag".into(),
        amount: 6,
    }];
    place(&mut game, 0, baron, Role::Attacker, 2);
    assert_eq!(game.hero_defense(0, 3), Some(10), "the aura includes itself");
    assert_eq!(game.hero_defense(0, 1), Some(base + 16), "other Lovag heroes gain it");
    assert_eq!(game.hero_defense(0, 2), Some(2), "other classes are unaffected");
}

#[test]
fn every_card_set_and_its_presets_load() {
    use crate::card_set::CardSet;
    let read = |file: &str| {
        std::fs::read_to_string(format!("{}/data/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap()
    };
    for set in CardSet::ALL {
        let mut game = Game::from_yaml_strs(&read(set.cards_file()), &read(set.decks_file()), config())
            .unwrap_or_else(|error| panic!("{set}: {error:?}"));
        game.load_hero_abilities_str(&read(set.abilities_file()))
            .unwrap_or_else(|error| panic!("{set}: {error:?}"));
        let catalog = catalog_from_yaml(&read(set.cards_file())).unwrap();
        let names: Vec<&str> = catalog
            .heroes
            .iter()
            .chain(&catalog.special_heroes)
            .map(|hero| hero.name.as_str())
            .collect();
        let legacy_names = names.iter().filter(|name| name.ends_with("_legacy")).count();
        match set {
            CardSet::Legacy => assert!(legacy_names > 0, "changed cards carry a _legacy suffix"),
            _ => assert_eq!(legacy_names, 0, "{set} has no _legacy cards"),
        }
    }
}

#[test]
fn summon_with_brings_companions() {
    let mut first = setup(0, mixed_cards());
    let mut giant = hero(50, Role::Attacker, 9, 9);
    giant.traits = vec![HeroTrait::SummonWith {
        heroes: vec![51, 52],
    }];
    first.special_heroes = vec![
        giant,
        hero(51, Role::Attacker, 2, 2),
        hero(52, Role::Attacker, 2, 2),
    ];
    let mut game = Game::new([first, setup(1, mixed_cards())], config()).unwrap();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 2);
    hand_card(
        &mut game,
        0,
        card(
            700,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::SummonSpecial {
                    hero: 50,
                    role: Role::Attacker,
                },
                heroes: vec![],
            },
        ),
    );
    to_main(&mut game);
    game.play_ability(0, 700, 1, None, None).unwrap();
    assert!(game.hero_role(0, 1).is_none(), "the activator was replaced");
    assert!(game.in_purgatory(0, 1));
    for id in [50, 51, 52] {
        assert!(game.hero_role(0, id).is_some(), "special {id} is on the field");
    }
    // 50 takes over 1's old slot; the companions fill in the slots 1 left behind.
    assert_eq!(game.hero_slot(0, 50), Some(2));
    assert_eq!(game.hero_slot(0, 51), Some(0));
    assert_eq!(game.hero_slot(0, 52), Some(1));
}

#[test]
fn special_hero_can_only_enter_play_through_ability_effect() {
    let mut first = setup(0, mixed_cards());
    first.special_heroes = vec![hero(50, Role::Support, 0, 1)];
    let mut game = Game::new([first, setup(1, mixed_cards())], config()).unwrap();
    hand_card(
        &mut game,
        0,
        card(
            700,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::SummonSpecial {
                    hero: 50,
                    role: Role::Support,
                },
                heroes: vec![],
            },
        ),
    );
    to_main(&mut game);
    game.summon_hero(0, 1, Role::Attacker, None).unwrap();
    game.play_ability(0, 700, 1, None, None).unwrap();
    assert_eq!(game.hero_role(0, 50), Some(Role::Support));
    // The activator (1) is replaced by the special form it summoned.
    assert_eq!(game.hero_genome(0, 1), None);
    assert!(game.in_purgatory(0, 1));
    assert_eq!(
        game.summon_hero(0, 50, Role::Support, None),
        Err(GameError::UnknownHero(50))
    );
}

/// Mirrors Leo Gulae / Léo Gulae Uns: the commander's own card transforms
/// it into its special form. That must not be read as the commander being
/// lost (sent to the Purgatórium), or the player would instantly lose for
/// using their own ability.
#[test]
fn summon_special_transforms_the_commander_without_ending_the_game() {
    let mut first = setup(0, mixed_cards());
    first.special_heroes = vec![hero(50, Role::Attacker, 9, 9)];
    let mut game = Game::new([first, setup(1, mixed_cards())], config()).unwrap();
    let commander = take_hero(&mut game, 0, 0);
    place(&mut game, 0, commander, Role::Attacker, 0);
    hand_card(
        &mut game,
        0,
        card(
            700,
            MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::SummonSpecial {
                    hero: 50,
                    role: Role::Attacker,
                },
                heroes: vec![],
            },
        ),
    );
    to_main(&mut game);
    game.play_ability(0, 700, 0, None, None).unwrap();
    assert_eq!(
        game.commander_id(0),
        Some(50),
        "commander identity carries over to the new form"
    );
    assert!(game.in_purgatory(0, 0), "the old form is retired to the Purgatórium");
    assert_ne!(
        game.phase(),
        Phase::GameOver,
        "transforming the commander is not losing it"
    );
    assert_eq!(game.hero_role(0, 50), Some(Role::Attacker));
}

#[test]
fn equipment_only_fits_its_heroes() {
    let mut game = start_game();
    place_from_hand(&mut game, 0, 1, Role::Attacker, 0);
    hand_card(
        &mut game,
        0,
        card(
            800,
            MixedCardKind::Equipment {
                attack_bonus: 4,
                defense_bonus: 0,
                heroes: vec![2],
            },
        ),
    );
    to_main(&mut game);
    assert_eq!(game.equip(0, 800, 1), Err(GameError::WrongHero));
}

// -- Hero abilities --------------------------------------------------------

/// A game where player 0's hero 1 and player 1's hero 101 are on the
/// field as attackers (3 atk / 2 def), with the bundled ability catalog.
fn ability_game(own: &[&str], enemy: &[&str]) -> Game {
    let mut game = start_game();
    game.set_hero_abilities(
        hero_abilities::parse_catalog(include_str!("../../data/abilities.yaml")).unwrap(),
    )
    .unwrap();
    let mut mine = take_hero(&mut game, 0, 1);
    mine.abilities = own.iter().map(|id| id.to_string()).collect();
    place(&mut game, 0, mine, Role::Attacker, 0);
    let mut theirs = take_hero(&mut game, 1, 101);
    theirs.abilities = enemy.iter().map(|id| id.to_string()).collect();
    place(&mut game, 1, theirs, Role::Attacker, 0);
    game
}

#[test]
fn abilities_spend_genome_and_need_enough_of_it() {
    let mut game = ability_game(&["shield"], &[]);
    to_main(&mut game);
    game.players[0].hero_mut(1).unwrap().genome = 0;
    assert!(!game.can_use_hero_ability(0, 1, 0));
    assert_eq!(
        game.use_hero_ability(0, 1, 0, None),
        Err(GameError::InsufficientGenome)
    );
    game.players[0].hero_mut(1).unwrap().genome = 2;
    game.use_hero_ability(0, 1, 0, None).unwrap();
    assert_eq!(game.hero_genome(0, 1), Some(1));
}

#[test]
fn reaction_without_genome_does_not_fire() {
    let mut game = ability_game(&[], &["graze"]);
    game.players[1].hero_mut(101).unwrap().genome = 0;
    to_combat(&mut game);
    game.attack(0, 1, 101).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
}

#[test]
fn ability_cost_must_be_below_hero_max_genome() {
    let mut game = start_game();
    let hero = game.players[0]
        .hero_hand
        .iter_mut()
        .find(|h| h.id == 1)
        .unwrap();
    hero.abilities = vec!["shield".into()];
    hero.genome = 1;
    let error = game
        .set_hero_abilities(
            hero_abilities::parse_catalog(include_str!("../../data/abilities.yaml")).unwrap(),
        )
        .unwrap_err();
    assert!(matches!(error, GameError::InvalidSetup(message) if message.contains("max genome")));
}

#[test]
fn unknown_ability_reference_is_rejected() {
    let mut game = start_game();
    game.players[0]
        .hero_hand
        .iter_mut()
        .find(|h| h.id == 1)
        .unwrap()
        .abilities = vec!["nope".into()];
    let error = game.set_hero_abilities(Catalog::new()).unwrap_err();
    assert!(matches!(error, GameError::InvalidSetup(message) if message.contains("nope")));
}

#[test]
fn shield_lasts_through_the_opponents_next_turn_and_is_once_per_turn() {
    let mut game = ability_game(&["shield"], &[]);
    to_main(&mut game);
    game.use_hero_ability(0, 1, 0, None).unwrap();
    assert_eq!(game.hero_defense(0, 1), Some(5));
    assert_eq!(
        game.use_hero_ability(0, 1, 0, None),
        Err(GameError::AbilityAlreadyUsed)
    );
    end_turn(&mut game);
    assert_eq!(game.active_player(), 1);
    assert_eq!(game.hero_defense(0, 1), Some(5), "still up on the opponent's turn");
    end_turn(&mut game);
    assert_eq!(game.active_player(), 0);
    assert_eq!(game.hero_defense(0, 1), Some(2), "gone once their turn ended");
}

#[test]
fn end_of_turn_buffs_expire_when_the_turn_ends() {
    let mut game = ability_game(&[], &[]);
    game.set_phase(Phase::Main);
    game.apply_effect(
        0,
        1,
        Effect::Modify {
            stat: Stat::Attack,
            amount: 2,
            duration: Duration::EndOfTurn,
        },
        None,
    )
    .unwrap();
    assert_eq!(game.hero_attack(0, 1), Some(5));
    end_turn(&mut game);
    assert_eq!(game.hero_attack(0, 1), Some(3));
}

#[test]
fn second_player_can_use_abilities_on_their_turn() {
    let mut game = ability_game(&[], &["shield"]);
    game.active_player = 1;
    game.phase = Phase::Main;
    game.use_hero_ability(1, 101, 0, None).unwrap();
    assert_eq!(game.hero_defense(1, 101), Some(5));
}

#[test]
fn hammer_downs_a_weaker_target_and_needs_one() {
    let mut game = ability_game(&["hammer"], &[]);
    to_main(&mut game);
    assert_eq!(
        game.use_hero_ability(0, 1, 0, None),
        Err(GameError::InvalidTarget)
    );
    assert_eq!(
        game.use_hero_ability(0, 1, 0, Some(1)),
        Err(GameError::InvalidTarget),
        "own heroes are not opponents"
    );
    game.use_hero_ability(0, 1, 0, Some(101)).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
}

#[test]
fn revive_brings_a_downed_ally_back_from_the_support_zone() {
    let mut game = ability_game(&["revive"], &[]);
    place(&mut game, 0, hero(2, Role::Attacker, 3, 2), Role::Attacker, 1);
    to_main(&mut game);
    game.players[0].hero_mut(2).unwrap().status = HeroStatus::Down;
    assert_eq!(
        game.use_hero_ability(0, 1, 0, Some(2)),
        Err(GameError::NeedsSupport),
        "a frontline hero can't revive"
    );
    game.players[0].hero_mut(1).unwrap().role = Role::Support;
    game.players[0].hero_mut(2).unwrap().status = HeroStatus::Active;
    assert_eq!(
        game.use_hero_ability(0, 1, 0, Some(2)),
        Err(GameError::HeroUnavailable),
        "only downed heroes can be revived"
    );
    game.players[0].hero_mut(2).unwrap().status = HeroStatus::Down;
    game.use_hero_ability(0, 1, 0, Some(2)).unwrap();
    assert_eq!(game.hero_status(0, 2), Some(HeroStatus::Active));
}

#[test]
fn hero_abilities_are_spent_by_a_role_change() {
    let mut game = ability_game(&["shield"], &[]);
    game.players[0].hero_mut(1).unwrap().definition.roles = vec![Role::Attacker, Role::Defender];
    to_main(&mut game);
    game.change_role(0, 1, Role::Defender, None).unwrap();
    assert_eq!(
        game.use_hero_ability(0, 1, 0, None),
        Err(GameError::HeroActed)
    );
}

#[test]
fn reactions_cannot_be_activated() {
    let mut game = ability_game(&["graze"], &[]);
    to_main(&mut game);
    assert_eq!(
        game.use_hero_ability(0, 1, 0, None),
        Err(GameError::AbilityNotActivatable)
    );
}

#[test]
fn graze_dodges_one_attack_per_turn() {
    let mut game = ability_game(&[], &["graze"]);
    place(&mut game, 0, hero(2, Role::Attacker, 3, 2), Role::Attacker, 1);
    to_combat(&mut game);
    game.attack(0, 1, 101).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Active));
    assert!(game.events().iter().any(|event| matches!(
        event,
        GameEvent::AttackDodged {
            hero: 101,
            attacker: 1,
            ..
        }
    )));
    // The reaction is spent: the second attack lands.
    game.attack(0, 2, 101).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
}

#[test]
fn counter_dodges_and_strikes_back() {
    let mut game = ability_game(&[], &["counter"]);
    game.players[0].hero_mut(1).unwrap().definition.defense = 1;
    to_combat(&mut game);
    game.attack(0, 1, 101).unwrap();
    assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Active));
    // 2 damage against defense 1 downs the attacker.
    assert_eq!(game.hero_status(0, 1), Some(HeroStatus::Down));
}

// -- Bundled data ----------------------------------------------------------

fn bundled(config: GameConfig) -> Game {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut game = Game::from_yaml_files(
        root.join("data/cards.yaml"),
        root.join("data/decks.yaml"),
        config,
    )
    .unwrap();
    game.load_hero_abilities(root.join("data/abilities.yaml"))
        .unwrap();
    game
}

#[test]
fn bundled_decks_load_with_the_sample_cards() {
    let game = bundled(GameConfig {
        first_player: Some(0),
        ..GameConfig::default()
    });
    let expected_commanders = [1, 101];
    for player in 0..2 {
        assert_eq!(game.hand(player).unwrap().len(), 4);
        assert_eq!(game.deck_size(player), Some(MIXED_DECK_SIZE - 4));
        assert_eq!(game.hero_hand(player).unwrap().len(), 3);
        assert_eq!(game.commander_id(player), Some(expected_commanders[player]));
        assert!(!game.commander_deployed(player));
        let state = &game.players[player];
        let ids: HashSet<_> = state
            .hand
            .iter()
            .chain(&state.mixed_deck)
            .map(|card| card.id)
            .collect();
        assert_eq!(ids.len(), MIXED_DECK_SIZE, "copies get their own ids");
    }
}

#[test]
fn bundled_cards_reference_real_heroes() {
    let game = bundled(GameConfig {
        first_player: Some(0),
        ..GameConfig::default()
    });
    for player in 0..2 {
        let state = &game.players[player];
        for card in state.hand.iter().chain(&state.mixed_deck) {
            let heroes = match &card.kind {
                MixedCardKind::Ability { heroes, .. } | MixedCardKind::Equipment { heroes, .. } => {
                    heroes
                }
                MixedCardKind::Item { .. } => continue,
            };
            for id in heroes {
                // Specials too: their cards may name a special form.
                assert!(
                    game.hero_definition(player, *id).is_some()
                        || game.hero_definition(1 - player, *id).is_some(),
                    "{} names unknown hero {id}",
                    card.name
                );
            }
        }
    }
}

#[test]
fn catalog_from_yaml_browses_the_bundled_cards() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cards_yaml = std::fs::read_to_string(root.join("data/cards.yaml")).unwrap();
    let catalog = catalog_from_yaml(&cards_yaml).unwrap();

    assert!(!catalog.heroes.is_empty());
    assert!(!catalog.special_heroes.is_empty());
    assert_eq!(
        catalog.mixed_cards.len(),
        catalog
            .mixed_cards
            .iter()
            .map(|card| card.id)
            .collect::<std::collections::HashSet<_>>()
            .len(),
        "every mixed card keeps a distinct id"
    );
    let duel = catalog
        .mixed_cards
        .iter()
        .find(|card| card.id == 4004)
        .expect("Triagenoid is in the bundled items");
    assert!(matches!(
        duel.kind,
        MixedCardKind::Item { effect: ItemEffect::Duel, .. }
    ));
}

#[test]
fn yaml_deck_rejects_card_ids_missing_from_catalog() {
    let cards_yaml = "heroes: [{id: 1, name: First, roles: [defender], attack: 1, defense: 1, genome: 1, upkeep_cost: 0, supply_production: 0}, {id: 2, name: Second, roles: [defender], attack: 1, defense: 1, genome: 1, upkeep_cost: 0, supply_production: 0}]";
    let decks_yaml = "players: [{commander: 1, hero_ids: [1], card_ids: [999]}, {commander: 2, hero_ids: [2], card_ids: []}]";

    let error = Game::from_yaml_strs(cards_yaml, decks_yaml, config()).unwrap_err();
    assert!(
        matches!(&error, GameError::InvalidSetup(message) if message.contains("unknown card id 999")),
        "unexpected error: {error:?}"
    );
}

#[test]
fn yaml_deck_requires_commander_to_be_in_hero_roster() {
    let cards_yaml = "heroes: [{id: 1, name: First, roles: [defender], attack: 1, defense: 1, genome: 1, upkeep_cost: 0, supply_production: 0}, {id: 2, name: Second, roles: [defender], attack: 1, defense: 1, genome: 1, upkeep_cost: 0, supply_production: 0}]";
    let decks_yaml = "players: [{commander: 1, hero_ids: [], card_ids: []}, {commander: 2, hero_ids: [2], card_ids: []}]";

    let error = Game::from_yaml_strs(cards_yaml, decks_yaml, config()).unwrap_err();
    assert!(matches!(
            error,
            GameError::InvalidSetup(message) if message.contains("commander id 1 must be included in hero_ids")
    ));
}

// -- Online play: seeds and move logs ----------------------------------------

fn seeded(seed: u64) -> Game {
    bundled(GameConfig {
        seed: Some(seed),
        ..GameConfig::default()
    })
}

/// Everything a player could see, to compare two games.
fn fingerprint(game: &Game) -> String {
    format!(
        "{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}",
        game.events(),
        [game.hand(0), game.hand(1)],
        [game.hero_hand(0), game.hero_hand(1)],
        [game.field(0), game.field(1)],
        [game.supply(0), game.supply(1)],
        game.phase(),
        game.active_player(),
    )
}

/// Plays a few turns with whatever is legal, logging every move.
fn play_some_moves(game: &mut Game, turns: u32) -> Vec<(PlayerId, Move)> {
    let mut log = Vec::new();
    while game.turn() <= turns && game.winner().is_none() {
        let seat = game.acting_player();
        let hand = if game.phase() == Phase::Main {
            game.hero_hand(seat).unwrap_or_default()
        } else {
            Vec::new()
        };
        let summon = hand
            .into_iter()
            .flat_map(|hero| {
                Game::ROLES.map(|role| Move::Act {
                    action: Action::Summon {
                        hero: hero.id,
                        role,
                        slot: None,
                    },
                })
            })
            .find(|&mv| game.clone().apply_move(seat, mv).is_ok());
        let attack = (game.phase() == Phase::Combat)
            .then(|| {
                let mine = game.field(seat).unwrap_or_default();
                let theirs = game.field(1 - seat).unwrap_or_default();
                mine.iter()
                    .flat_map(|(attacker, ..)| {
                        theirs.iter().map(move |(target, ..)| Move::Act {
                            action: Action::Attack {
                                attacker: *attacker,
                                target: *target,
                            },
                        })
                    })
                    .find(|&mv| game.clone().apply_move(seat, mv).is_ok())
            })
            .flatten();
        let pass = game
            .pending_attack()
            .map(|_| Move::Act {
                action: Action::PassResponse,
            });
        let discard = game.hand(seat).filter(|hand| hand.len() > MAX_HAND_SIZE).map(|hand| {
            Move::Act {
                action: Action::DiscardCard { card: hand[0] },
            }
        });
        let deploy = (matches!(game.phase(), Phase::Main | Phase::Combat)
            && game.must_deploy_commander(seat))
        .then_some(Move::Act {
            action: Action::DeployCommander { slot: None },
        });
        let mv = pass.or(discard).or(summon).or(attack).or(deploy).unwrap_or(Move::Advance);
        game.apply_move(seat, mv).unwrap();
        log.push((seat, mv));
    }
    log
}

#[test]
fn same_seed_deals_the_same_game() {
    assert_eq!(fingerprint(&seeded(7)), fingerprint(&seeded(7)));
    assert_ne!(
        fingerprint(&seeded(7)),
        fingerprint(&seeded(8)),
        "different seeds should (almost surely) deal differently"
    );
}

#[test]
fn replaying_a_move_log_rebuilds_the_same_table() {
    let mut original = seeded(42);
    let log = play_some_moves(&mut original, 8);
    assert!(log.len() > 10, "the scripted game should make real moves");
    let mut replay = seeded(42);
    for &(seat, mv) in &log {
        replay.apply_move(seat, mv).unwrap();
    }
    assert_eq!(fingerprint(&replay), fingerprint(&original));
}

#[test]
fn moves_from_the_wrong_seat_are_refused_and_change_nothing() {
    let mut game = seeded(3);
    let idle = 1 - game.acting_player();
    let before = fingerprint(&game);
    assert_eq!(game.apply_move(idle, Move::Advance), Err(GameError::WrongPlayer));
    assert_eq!(fingerprint(&game), before);
}

#[test]
fn moves_survive_json() {
    let moves = [
        Move::Advance,
        Move::Act {
            action: Action::Summon {
                hero: 3,
                role: Role::Defender,
                slot: Some(2),
            },
        },
        Move::Act {
            action: Action::EndTurn {
                draw: DrawSource::Hero,
            },
        },
    ];
    for mv in moves {
        let json = serde_json::to_string(&mv).unwrap();
        assert_eq!(serde_json::from_str::<Move>(&json).unwrap(), mv, "{json}");
    }
}

// -- Card set v28, against the real card file -----------------------------

const V28: &str = include_str!("../../data/cards.yaml");

fn v28(id: HeroId) -> HeroDefinition {
    let catalog = catalog_from_yaml(V28).unwrap();
    catalog
        .heroes
        .into_iter()
        .chain(catalog.special_heroes)
        .find(|hero| hero.id == id)
        .unwrap()
}

fn v28_card(id: CardId, copy: CardId) -> MixedCard {
    let mut card = catalog_from_yaml(V28)
        .unwrap()
        .mixed_cards
        .into_iter()
        .find(|card| card.catalog_id == id)
        .unwrap();
    card.id = copy;
    card
}

/// A game in player 0's combat phase with the given v28 heroes in play.
fn table(mine: &[HeroId], theirs: &[HeroId]) -> Game {
    let mut game = start_game();
    for (player, ids) in [mine, theirs].into_iter().enumerate() {
        for (slot, &id) in ids.iter().enumerate() {
            place(&mut game, player, v28(id), v28(id).roles[0], slot);
        }
        for hero in &mut game.players[player].field {
            hero.summoned_turn = None;
        }
    }
    to_combat(&mut game);
    game
}

fn reserve(game: &mut Game, player: PlayerId, id: HeroId) {
    game.players[player].special_reserve.insert(id, v28(id));
}

fn settle(game: &mut Game) {
    if game.pending_attack().is_some() {
        game.pass_response(1).unwrap();
    }
}

#[test]
fn an_amber_heart_brings_its_hero_back_once_and_takes_it_when_destroyed() {
    let mut game = table(&[], &[201]);
    game.players[1].commander_id = 201;
    reserve(&mut game, 1, 250);
    game.purge_hero(1, 201).unwrap();
    assert_eq!(game.winner(), None);
    assert_eq!(game.hero_status(1, 201), Some(HeroStatus::Active));
    assert_eq!(game.hero_role(1, 250), Some(Role::Support));
    game.purge_hero(1, 250).unwrap();
    assert!(game.in_purgatory(1, 201));
    assert_eq!(game.winner(), Some(0));
}

#[test]
fn without_its_heart_in_the_special_deck_a_hero_just_dies() {
    let mut game = table(&[], &[202]);
    game.purge_hero(1, 202).unwrap();
    assert!(game.in_purgatory(1, 202));
}

#[test]
fn quercor_and_ulmor_resist_one_kind_of_attack_each() {
    let mut game = table(&[203], &[202, 208]);
    // Fraxion's 20 against Quercor's 22+6 does nothing...
    game.attack(0, 203, 202).unwrap();
    settle(&mut game);
    assert_eq!(game.hero_status(1, 202), Some(HeroStatus::Active));
    // ...and Radix Impalement's 26 against Ulmor's 20+6 only ties.
    let mut game = table(&[203], &[208]);
    hand_card(&mut game, 0, v28_card(2205, 900));
    game.play_ability(0, 900, 203, Some(208), None).unwrap();
    settle(&mut game);
    assert_eq!(game.hero_status(1, 208), Some(HeroStatus::DownUntilPreparation));
    // Fraxion wins ties: it stays up.
    assert_eq!(game.hero_status(0, 203), Some(HeroStatus::Active));
}

#[test]
fn taxurion_weakens_its_target_without_stacking() {
    let mut game = table(&[206], &[207]);
    game.attack(0, 206, 207).unwrap();
    settle(&mut game);
    assert_eq!(game.hero_defense(1, 207), Some(20));
    game.weaken(1, 207, &[(206, 4)]);
    assert_eq!(game.hero_defense(1, 207), Some(20));
}

#[test]
fn arbmortus_auras_count_other_allies_only() {
    let game = table(&[207, 209, 203], &[]);
    assert_eq!(game.hero_attack(0, 209), Some(26));
    assert_eq!(game.hero_defense(0, 209), Some(18));
    assert_eq!(game.hero_defense(0, 207), Some(24));
}

#[test]
fn betularis_salixor_and_populath_react_to_arriving_and_reviving() {
    let mut game = table(&[205], &[203]);
    game.attack(0, 205, 203).unwrap();
    // 14 + 6 beats Fraxion's 12.
    assert_eq!(game.events().iter().rev().find_map(|event| match event {
        GameEvent::Attack { strength, .. } => Some(*strength),
        _ => None,
    }), Some(20));

    let mut game = table(&[204, 210], &[]);
    for id in [204, 210] {
        game.set_hero_down(0, id, HeroStatus::Down).unwrap();
        game.recover_hero(0, id).unwrap();
    }
    assert_eq!(game.hero_defense(0, 204), Some(22));
    assert_eq!(game.hero_attack(0, 210), Some(14));
}

#[test]
fn furor_silvae_scales_with_allies_and_purges() {
    let mut game = table(&[203, 207, 209], &[206]);
    hand_card(&mut game, 0, v28_card(2201, 900));
    game.play_ability(0, 900, 203, Some(206), None).unwrap();
    settle(&mut game);
    assert!(game.in_purgatory(1, 206));
}

#[test]
fn arbmortus_reactions_protect_the_attacked() {
    // Burt's 10 would lose to 12+6 anyway; the card's bonus is what's checked.
    let mut game = table(&[10], &[203]);
    hand_card(&mut game, 1, v28_card(2202, 900));
    game.attack(0, 10, 203).unwrap();
    game.play_ability(1, 900, 203, None, None).unwrap();
    assert_eq!(game.hero_defense(1, 203), Some(18));

    let mut game = table(&[1], &[251, 203]);
    game.players[1].field.retain(|hero| hero.id() != 203);
    place(&mut game, 1, v28(207), Role::Support, 0);
    hand_card(&mut game, 1, v28_card(2203, 901));
    game.attack(0, 1, 251).unwrap();
    game.play_ability(1, 901, 207, None, None).unwrap();
    assert_eq!(game.hero_status(1, 251), Some(HeroStatus::Active));
    assert!(game.pending_attack().is_none());
}

#[test]
fn paul_and_lydia_hold_and_down_enemies_once_a_turn() {
    let mut game = table(&[15, 16], &[2, 3]);
    game.use_hero_power(0, 15, 2).unwrap();
    assert!(game.use_hero_power(0, 15, 3).is_err());
    game.use_hero_power(0, 16, 3).unwrap();
    assert_eq!(game.hero_status(1, 3), Some(HeroStatus::Down));
    end_turn(&mut game);
    assert_eq!(game.hero_status(1, 3), Some(HeroStatus::Active));
    assert!(game.hero_flags(1, 2).unwrap().disabled);
}

#[test]
fn leo_gulae_grows_one_form_per_turn_end() {
    let mut game = table(&[150], &[]);
    game.players[0].commander_id = 150;
    reserve(&mut game, 0, 151);
    reserve(&mut game, 0, 152);
    end_turn(&mut game);
    assert_eq!(game.hero_status(0, 151), Some(HeroStatus::Active));
    assert_eq!(game.hero_status(0, 152), None);
    assert_eq!(game.commander_id(0), Some(151));
    assert_eq!(game.winner(), None);
}

/// Random legal moves with whole v28 decks, to shake out panics.
#[test]
fn random_arbmortus_games_run_cleanly() {
    use rand::Rng;
    let catalog = catalog_from_yaml(V28).unwrap();
    let cards: Vec<CardId> = [2201, 2202, 2203, 2204, 2205, 2206, 4003, 4005, 4009, 4004]
        .into_iter()
        .flat_map(|id| [id; 4])
        .collect();
    let arbmortus = DeckList {
        name: "Arbmortus".into(),
        commander: 201,
        hero_ids: (201..=210).collect(),
        special_hero_ids: (250..=259).collect(),
        card_ids: cards,
    };
    let preset = decks_from_yaml(include_str!("../../data/decks.yaml")).unwrap();
    assert!(!catalog.heroes.is_empty());
    for seed in 0..6 {
        let other = if seed % 3 == 0 { arbmortus.clone() } else { preset[seed % 2].clone() };
        let config = GameConfig::with_rules(crate::ruleset::Ruleset::V1, Some(seed as u64));
        let mut game = Game::from_decks(V28, [arbmortus.clone(), other], config).unwrap();
        let mut rng = StdRng::seed_from_u64(seed as u64);
        for _ in 0..250 {
            if game.winner().is_some() {
                break;
            }
            let player = game.acting_player();
            let mut options = game.response_options();
            if game.pending_attack().is_some() {
                options.push(Action::PassResponse);
            } else {
                let own = game.field_ids(player);
                let enemy = game.field_ids(1 - player);
                for &hero in &own {
                    options.push(Action::WithholdSupply { hero });
                    for &target in &enemy {
                        options.push(Action::Attack { attacker: hero, target });
                        options.push(Action::HeroPower { hero, target });
                    }
                }
                for hero in game.hero_hand(player).unwrap() {
                    for role in Game::ROLES {
                        options.push(Action::Summon { hero: hero.id, role, slot: None });
                    }
                }
                for card in game.hand(player).unwrap() {
                    options.extend(game.card_actions(player, card));
                    options.push(Action::DiscardCard { card });
                }
                options.push(Action::DeployCommander { slot: None });
            }
            options.retain(|&action| game.can_perform(player, action));
            if options.is_empty() || rng.random_range(0..5) == 0 {
                if game.advance_phase().is_ok() {
                    continue;
                }
            }
            if !options.is_empty() {
                let pick = options[rng.random_range(0..options.len())];
                game.perform(player, pick).unwrap();
            }
        }
    }
}

#[test]
fn version_two_rules_start_richer_and_want_an_officer_in_command() {
    let all = crate::ruleset::Ruleset::parse_all(include_str!("../../data/rules.yaml")).unwrap();
    let config = GameConfig::with_rules(crate::ruleset::Ruleset::find(&all, 2), Some(1));
    let decks: [DeckList; 2] = decks_from_yaml(include_str!("../../data/decks.yaml"))
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(config.starting_supply, 15);
    assert!(Game::from_decks(V28, decks.clone(), config).is_ok());
    let mut private = decks;
    // Kano Obshole is only Másodosztály.
    private[0].commander = 2;
    let error = Game::from_decks(V28, private.clone(), config).unwrap_err();
    assert!(format!("{error:?}").contains("can't be commander"));
    assert!(Game::from_decks(V28, private, GameConfig::default()).is_ok());
}
