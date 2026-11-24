use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use rand::seq::SliceRandom;
use serde::Deserialize;

use crate::hero_abilities::{
    self, Catalog, Condition, Duration, Effect, Event, HeroAbility, Stat, Target, Trigger,
};

pub type PlayerId = usize;
pub type HeroId = u32;
pub type CardId = u32;

pub const ZONE_CAPACITY: usize = 5;
pub const MIXED_DECK_SIZE: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Attacker,
    Defender,
    Support,
}

impl Role {
    pub const fn is_frontline(self) -> bool {
        !matches!(self, Self::Support)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeroStatus {
    Active,
    Down,
    DownUntilPreparation,
    Purged,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HeroDefinition {
    pub id: HeroId,
    pub name: String,
    pub roles: Vec<Role>,
    pub attack: u8,
    pub defense: u8,
    pub genome: u8,
    pub summon_cost: u8,
    pub upkeep_cost: u8,
    pub supply_production: u8,
    /// Ability ids from `abilities.yaml`.
    #[serde(default)]
    pub abilities: Vec<String>,
}

impl HeroDefinition {
    pub fn new(id: HeroId, name: impl Into<String>, roles: impl IntoIterator<Item = Role>) -> Self {
        Self {
            id,
            name: name.into(),
            roles: roles.into_iter().collect(),
            attack: 0,
            defense: 0,
            genome: 0,
            summon_cost: 0,
            upkeep_cost: 0,
            supply_production: 0,
            abilities: Vec::new(),
        }
    }

    pub fn with_stats(mut self, attack: u8, defense: u8, genome: u8) -> Self {
        self.attack = attack;
        self.defense = defense;
        self.genome = genome;
        self
    }

    pub fn with_supply(mut self, summon_cost: u8, upkeep_cost: u8, production: u8) -> Self {
        self.summon_cost = summon_cost;
        self.upkeep_cost = upkeep_cost;
        self.supply_production = production;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AbilityEffect {
    Attack { power: u8 },
    RestoreGenome { amount: u8 },
    GenerateSupply { amount: u8 },
    RecoverHero,
    SummonSpecial { hero: HeroId, role: Role },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemEffect {
    DrawCards { amount: u8 },
    RestoreGenome { amount: u8 },
    GenerateSupply { amount: u8 },
    RecoverHero,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MixedCardKind {
    Ability {
        genome_cost: u8,
        effect: AbilityEffect,
    },
    Item {
        effect: ItemEffect,
    },
    Equipment {
        attack_bonus: i8,
        defense_bonus: i8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixedCard {
    pub id: CardId,
    pub name: String,
    pub kind: MixedCardKind,
}

#[derive(Debug, Clone)]
pub struct PlayerSetup {
    pub heroes: Vec<HeroDefinition>,
    pub special_heroes: Vec<HeroDefinition>,
    pub mixed_deck: Vec<MixedCard>,
    pub commander: HeroId,
}

#[derive(Debug, Deserialize)]
struct CardCatalogFile {
    #[serde(default)]
    abilities: Vec<AbilityCardFile>,
    #[serde(default)]
    items: Vec<ItemCardFile>,
    #[serde(default)]
    equipment: Vec<EquipmentCardFile>,
    #[serde(default)]
    heroes: Vec<HeroDefinition>,
    #[serde(default)]
    special_heroes: Vec<HeroDefinition>,
}

#[derive(Debug, Deserialize)]
struct AbilityCardFile {
    id: CardId,
    name: String,
    genome_cost: u8,
    effect: AbilityEffect,
}

#[derive(Debug, Deserialize)]
struct ItemCardFile {
    id: CardId,
    name: String,
    effect: ItemEffect,
}

#[derive(Debug, Deserialize)]
struct EquipmentCardFile {
    id: CardId,
    name: String,
    attack_bonus: i8,
    defense_bonus: i8,
}

#[derive(Debug, Deserialize)]
struct DeckFile {
    players: Vec<PlayerDeckFile>,
}

#[derive(Debug, Deserialize)]
struct PlayerDeckFile {
    commander: HeroId,
    hero_ids: Vec<HeroId>,
    #[serde(default)]
    special_hero_ids: Vec<HeroId>,
    card_ids: Vec<CardId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameConfig {
    pub starting_supply: u16,
    pub starting_hand_size: usize,
}

impl Default for GameConfig {
    fn default() -> Self {
        Self {
            starting_supply: 10,
            starting_hand_size: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Preparation,
    Main,
    Combat,
    End,
    GameOver,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameEvent {
    TurnStarted {
        player: PlayerId,
        turn: u32,
    },
    PhaseChanged(Phase),
    HeroSummoned {
        player: PlayerId,
        hero: HeroId,
        role: Role,
    },
    RoleChanged {
        player: PlayerId,
        hero: HeroId,
        role: Role,
    },
    Attack {
        player: PlayerId,
        attacker: HeroId,
        target: HeroId,
        strength: u16,
    },
    HeroDown {
        player: PlayerId,
        hero: HeroId,
    },
    HeroRecovered {
        player: PlayerId,
        hero: HeroId,
    },
    HeroPurged {
        player: PlayerId,
        hero: HeroId,
    },
    SupplyShortage {
        player: PlayerId,
        hero: HeroId,
        stage: u8,
    },
    CardPlayed {
        player: PlayerId,
        card: CardId,
    },
    CardDrawn {
        player: PlayerId,
        card: CardId,
    },
    CommanderDeployed {
        player: PlayerId,
    },
    HeroAbilityUsed {
        player: PlayerId,
        hero: HeroId,
        ability: String,
    },
    AttackDodged {
        player: PlayerId,
        hero: HeroId,
        attacker: HeroId,
    },
    Damaged {
        player: PlayerId,
        hero: HeroId,
        amount: u16,
    },
    GameWon {
        player: PlayerId,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameError {
    InvalidSetup(String),
    GameFinished,
    WrongPlayer,
    WrongPhase,
    UnknownHero(HeroId),
    UnknownCard(CardId),
    InvalidRole,
    ZoneFull(Role),
    InsufficientSupply,
    InsufficientGenome,
    HeroUnavailable,
    CannotAttack,
    InvalidTarget,
    InvalidCardType,
    AlreadyChangedRole,
    CommanderNotDeployable,
    UnknownAbility(String),
    AbilityAlreadyUsed,
    /// Reactions fire on their own and can't be used directly.
    AbilityNotActivatable,
}

impl fmt::Display for GameError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for GameError {}

#[derive(Debug, Clone)]
struct EquipmentState {
    card_id: CardId,
    attack_bonus: i8,
    defense_bonus: i8,
}

#[derive(Debug, Clone)]
struct HeroInstance {
    definition: HeroDefinition,
    role: Role,
    status: HeroStatus,
    genome: u8,
    summoned_turn: Option<u32>,
    attacked: bool,
    genome_attack_used: bool,
    equipment_changed: bool,
    role_changed: bool,
    shortage_stage: u8,
    halved_by_shortage: bool,
    equipment: Option<EquipmentState>,
    /// Stat changes from abilities, with the last turn they apply in
    /// (`None` = permanent).
    modifiers: Vec<(Stat, i32, Option<u32>)>,
    /// Abilities used since this hero's owner last prepared.
    used_abilities: Vec<String>,
}

impl HeroInstance {
    fn new(definition: HeroDefinition, role: Role, turn: u32) -> Self {
        let genome = definition.genome;
        Self {
            definition,
            role,
            status: HeroStatus::Active,
            genome,
            summoned_turn: Some(turn),
            attacked: false,
            genome_attack_used: false,
            equipment_changed: false,
            role_changed: false,
            shortage_stage: 0,
            halved_by_shortage: false,
            equipment: None,
            modifiers: Vec::new(),
            used_abilities: Vec::new(),
        }
    }

    fn modifier(&self, stat: Stat) -> i16 {
        self.modifiers
            .iter()
            .filter(|(modified, _, _)| *modified == stat)
            .map(|(_, amount, _)| *amount as i16)
            .sum()
    }

    fn attack(&self) -> u16 {
        if self.status != HeroStatus::Active {
            return 0;
        }
        let mut value = self.definition.attack as i16 + self.modifier(Stat::Attack);
        if let Some(equipment) = &self.equipment {
            value += equipment.attack_bonus as i16;
        }
        if self.halved_by_shortage {
            value /= 2;
        }
        value.max(0) as u16
    }

    fn defense(&self) -> u16 {
        if self.status != HeroStatus::Active {
            return 0;
        }
        let mut value = self.definition.defense as i16 + self.modifier(Stat::Defense);
        if let Some(equipment) = &self.equipment {
            value += equipment.defense_bonus as i16;
        }
        if self.halved_by_shortage {
            value /= 2;
        }
        value.max(0) as u16
    }

    fn can_attack(&self, turn: u32) -> bool {
        self.status == HeroStatus::Active
            && self.role.is_frontline()
            && self.summoned_turn != Some(turn)
            && !self.attacked
            && !self.genome_attack_used
            && !self.equipment_changed
    }
}

#[derive(Debug, Clone)]
struct Player {
    hero_reserve: HashMap<HeroId, HeroDefinition>,
    special_reserve: HashMap<HeroId, HeroDefinition>,
    commander_id: HeroId,
    commander_deployed: bool,
    mixed_deck: VecDeque<MixedCard>,
    hand: Vec<MixedCard>,
    discard: Vec<MixedCard>,
    field: Vec<HeroInstance>,
    /// Purgatórium: heroes removed from play for good. They no longer
    /// occupy field slots.
    purgatory: Vec<HeroDefinition>,
    supply: u16,
}

impl Player {
    fn new(mut setup: PlayerSetup, config: GameConfig) -> Result<Self, GameError> {
        validate_setup(&setup)?;
        setup.mixed_deck.shuffle(&mut rand::rng());
        let mut player = Self {
            hero_reserve: setup
                .heroes
                .into_iter()
                .map(|hero| (hero.id, hero))
                .collect(),
            special_reserve: setup
                .special_heroes
                .into_iter()
                .map(|hero| (hero.id, hero))
                .collect(),
            commander_id: setup.commander,
            commander_deployed: false,
            mixed_deck: setup.mixed_deck.into(),
            hand: Vec::new(),
            discard: Vec::new(),
            purgatory: Vec::new(),
            field: Vec::new(),
            supply: config.starting_supply,
        };
        for _ in 0..config.starting_hand_size {
            player.draw_one();
        }
        Ok(player)
    }

    fn draw_one(&mut self) -> Option<CardId> {
        let card = self.mixed_deck.pop_front()?;
        let id = card.id;
        self.hand.push(card);
        Some(id)
    }

    fn hero(&self, id: HeroId) -> Option<&HeroInstance> {
        self.field.iter().find(|hero| hero.definition.id == id)
    }

    fn hero_mut(&mut self, id: HeroId) -> Option<&mut HeroInstance> {
        self.field.iter_mut().find(|hero| hero.definition.id == id)
    }

    fn zone_len(&self, role: Role) -> usize {
        self.field
            .iter()
            .filter(|hero| hero.role.is_frontline() == role.is_frontline())
            .count()
    }
}

#[derive(Debug, Clone)]
pub struct Game {
    players: [Player; 2],
    active_player: PlayerId,
    phase: Phase,
    turn: u32,
    winner: Option<PlayerId>,
    events: Vec<GameEvent>,
    hero_abilities: Arc<Catalog>,
}

impl Game {
    pub fn from_yaml_files(
        cards_path: impl AsRef<Path>,
        decks_path: impl AsRef<Path>,
        config: GameConfig,
    ) -> Result<Self, GameError> {
        let cards_path = cards_path.as_ref();
        let decks_path = decks_path.as_ref();
        let cards_yaml = fs::read_to_string(cards_path).map_err(|error| {
            GameError::InvalidSetup(format!("could not read {}: {error}", cards_path.display()))
        })?;
        let decks_yaml = fs::read_to_string(decks_path).map_err(|error| {
            GameError::InvalidSetup(format!("could not read {}: {error}", decks_path.display()))
        })?;
        Self::from_yaml_strs(&cards_yaml, &decks_yaml, config)
    }

    pub fn from_yaml_strs(
        cards_yaml: &str,
        decks_yaml: &str,
        config: GameConfig,
    ) -> Result<Self, GameError> {
        let card_file: CardCatalogFile = serde_yaml::from_str(cards_yaml)
            .map_err(|error| GameError::InvalidSetup(format!("invalid card YAML: {error}")))?;
        let deck_file: DeckFile = serde_yaml::from_str(decks_yaml)
            .map_err(|error| GameError::InvalidSetup(format!("invalid deck YAML: {error}")))?;

        let mut hero_ids = HashSet::new();
        let mut heroes_by_id = HashMap::new();
        let mut special_heroes_by_id = HashMap::new();
        for hero in card_file.heroes {
            insert_catalog_hero(&mut hero_ids, &mut heroes_by_id, hero)?;
        }
        for hero in card_file.special_heroes {
            insert_catalog_hero(&mut hero_ids, &mut special_heroes_by_id, hero)?;
        }

        let mut cards_by_id = HashMap::new();
        for card in card_file.abilities {
            insert_catalog_card(
                &mut cards_by_id,
                MixedCard {
                    id: card.id,
                    name: card.name,
                    kind: MixedCardKind::Ability {
                        genome_cost: card.genome_cost,
                        effect: card.effect,
                    },
                },
            )?;
        }
        for card in card_file.items {
            insert_catalog_card(
                &mut cards_by_id,
                MixedCard {
                    id: card.id,
                    name: card.name,
                    kind: MixedCardKind::Item {
                        effect: card.effect,
                    },
                },
            )?;
        }
        for card in card_file.equipment {
            insert_catalog_card(
                &mut cards_by_id,
                MixedCard {
                    id: card.id,
                    name: card.name,
                    kind: MixedCardKind::Equipment {
                        attack_bonus: card.attack_bonus,
                        defense_bonus: card.defense_bonus,
                    },
                },
            )?;
        }

        if deck_file.players.len() != 2 {
            return Err(GameError::InvalidSetup(
                "deck YAML must define exactly two players".into(),
            ));
        }
        let mut deck_files = deck_file.players.into_iter();
        let first = resolve_player_deck(
            deck_files.next().expect("two players were checked"),
            &cards_by_id,
            &heroes_by_id,
            &special_heroes_by_id,
        )?;
        let second = resolve_player_deck(
            deck_files.next().expect("two players were checked"),
            &cards_by_id,
            &heroes_by_id,
            &special_heroes_by_id,
        )?;
        Self::new([first, second], config)
    }

    pub fn new(setups: [PlayerSetup; 2], config: GameConfig) -> Result<Self, GameError> {
        let [first, second] = setups;
        let mut game = Self {
            players: [Player::new(first, config)?, Player::new(second, config)?],
            active_player: 0,
            phase: Phase::Preparation,
            turn: 1,
            winner: None,
            events: vec![GameEvent::TurnStarted { player: 0, turn: 1 }],
            hero_abilities: Arc::default(),
        };
        game.prepare_active_player();
        Ok(game)
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn active_player(&self) -> PlayerId {
        self.active_player
    }
    pub fn turn(&self) -> u32 {
        self.turn
    }
    pub fn winner(&self) -> Option<PlayerId> {
        self.winner
    }
    pub fn events(&self) -> &[GameEvent] {
        &self.events
    }
    pub fn supply(&self, player: PlayerId) -> Option<u16> {
        self.players.get(player).map(|p| p.supply)
    }
    pub fn hand(&self, player: PlayerId) -> Option<Vec<CardId>> {
        self.players
            .get(player)
            .map(|p| p.hand.iter().map(|c| c.id).collect())
    }
    pub fn hand_cards(&self, player: PlayerId) -> Option<Vec<MixedCard>> {
        self.players.get(player).map(|p| p.hand.clone())
    }
    pub fn deck_size(&self, player: PlayerId) -> Option<usize> {
        self.players.get(player).map(|p| p.mixed_deck.len())
    }
    pub fn commander_id(&self, player: PlayerId) -> Option<HeroId> {
        self.players.get(player).map(|p| p.commander_id)
    }
    pub fn hero_definition(&self, player: PlayerId, hero: HeroId) -> Option<HeroDefinition> {
        let player = self.players.get(player)?;
        player
            .hero(hero)
            .map(|instance| instance.definition.clone())
            .or_else(|| player.hero_reserve.get(&hero).cloned())
            .or_else(|| player.special_reserve.get(&hero).cloned())
    }
    pub fn hero_reserve(&self, player: PlayerId) -> Option<Vec<HeroDefinition>> {
        self.players.get(player).map(|state| {
            state
                .hero_reserve
                .values()
                .filter(|hero| hero.id != state.commander_id)
                .cloned()
                .collect()
        })
    }
    pub fn special_hero_reserve(&self, player: PlayerId) -> Option<Vec<HeroDefinition>> {
        self.players
            .get(player)
            .map(|state| state.special_reserve.values().cloned().collect())
    }
    /// Heroes in the player's Purgatórium, in the order they arrived.
    pub fn purgatory(&self, player: PlayerId) -> Option<Vec<HeroDefinition>> {
        self.players
            .get(player)
            .map(|state| state.purgatory.clone())
    }

    pub fn in_purgatory(&self, player: PlayerId, hero: HeroId) -> bool {
        self.players
            .get(player)
            .is_some_and(|state| state.purgatory.iter().any(|h| h.id == hero))
    }

    pub fn hero_status(&self, player: PlayerId, hero: HeroId) -> Option<HeroStatus> {
        self.players.get(player)?.hero(hero).map(|h| h.status)
    }
    pub fn hero_role(&self, player: PlayerId, hero: HeroId) -> Option<Role> {
        self.players.get(player)?.hero(hero).map(|h| h.role)
    }
    pub fn hero_genome(&self, player: PlayerId, hero: HeroId) -> Option<u8> {
        self.players.get(player)?.hero(hero).map(|h| h.genome)
    }
    pub fn field(&self, player: PlayerId) -> Option<Vec<(HeroId, Role, HeroStatus)>> {
        Some(
            self.players
                .get(player)?
                .field
                .iter()
                .map(|h| (h.definition.id, h.role, h.status))
                .collect(),
        )
    }

    pub fn advance_phase(&mut self) -> Result<(), GameError> {
        self.ensure_running()?;
        match self.phase {
            Phase::Preparation => {
                self.set_phase(Phase::Main);
                self.auto_deploy_commander();
            }
            Phase::Main => self.set_phase(Phase::Combat),
            Phase::Combat => {
                self.set_phase(Phase::End);
                self.auto_deploy_commander();
            }
            Phase::End => {
                let ending = self.turn;
                for hero in self.players.iter_mut().flat_map(|p| p.field.iter_mut()) {
                    hero.modifiers
                        .retain(|(_, _, last_turn)| last_turn.is_none_or(|last| last > ending));
                }
                let player = self.active_player;
                if let Some(card) = self.players[player].draw_one() {
                    self.events.push(GameEvent::CardDrawn { player, card });
                }
                self.active_player = 1 - self.active_player;
                self.turn += 1;
                self.phase = Phase::Preparation;
                self.events.push(GameEvent::TurnStarted {
                    player: self.active_player,
                    turn: self.turn,
                });
                self.events
                    .push(GameEvent::PhaseChanged(Phase::Preparation));
                self.prepare_active_player();
            }
            Phase::GameOver => return Err(GameError::GameFinished),
        }
        Ok(())
    }

    pub fn summon_hero(
        &mut self,
        player: PlayerId,
        hero_id: HeroId,
        role: Role,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main])?;
        let player_state = &mut self.players[player];
        if hero_id == player_state.commander_id {
            return Err(GameError::CommanderNotDeployable);
        }
        let definition = player_state
            .hero_reserve
            .get(&hero_id)
            .cloned()
            .ok_or(GameError::UnknownHero(hero_id))?;
        if !definition.roles.contains(&role) {
            return Err(GameError::InvalidRole);
        }
        if player_state.zone_len(role) >= ZONE_CAPACITY {
            return Err(GameError::ZoneFull(role));
        }
        let cost = if role.is_frontline() {
            definition.summon_cost
        } else {
            0
        };
        if player_state.supply < cost as u16 {
            return Err(GameError::InsufficientSupply);
        }
        player_state.supply -= cost as u16;
        player_state.hero_reserve.remove(&hero_id);
        player_state
            .field
            .push(HeroInstance::new(definition, role, self.turn));
        self.events.push(GameEvent::HeroSummoned {
            player,
            hero: hero_id,
            role,
        });
        Ok(())
    }

    pub fn change_role(
        &mut self,
        player: PlayerId,
        hero_id: HeroId,
        role: Role,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main])?;
        let player_state = &mut self.players[player];
        let hero = player_state
            .hero(hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        if hero.status != HeroStatus::Active {
            return Err(GameError::HeroUnavailable);
        }
        if !hero.definition.roles.contains(&role) {
            return Err(GameError::InvalidRole);
        }
        if hero.role_changed {
            return Err(GameError::AlreadyChangedRole);
        }
        if hero.role.is_frontline() != role.is_frontline()
            && player_state.zone_len(role) >= ZONE_CAPACITY
        {
            return Err(GameError::ZoneFull(role));
        }
        let cost = if role.is_frontline() && !hero.role.is_frontline() {
            hero.definition.summon_cost as u16
        } else {
            0
        };
        if player_state.supply < cost {
            return Err(GameError::InsufficientSupply);
        }
        player_state.supply -= cost;
        let hero = player_state
            .hero_mut(hero_id)
            .expect("hero was checked above");
        hero.role = role;
        hero.role_changed = true;
        self.events.push(GameEvent::RoleChanged {
            player,
            hero: hero_id,
            role,
        });
        Ok(())
    }

    pub fn deploy_commander(&mut self, player: PlayerId) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main])?;
        if !self.must_deploy_commander(player) {
            return Err(GameError::CommanderNotDeployable);
        }
        self.place_commander(player)
    }

    fn place_commander(&mut self, player: PlayerId) -> Result<(), GameError> {
        let player_state = &mut self.players[player];
        let cost = player_state
            .hero_reserve
            .get(&player_state.commander_id)
            .ok_or(GameError::CommanderNotDeployable)?
            .summon_cost as u16;
        if player_state.supply < cost {
            return Err(GameError::InsufficientSupply);
        }
        let definition = player_state
            .hero_reserve
            .remove(&player_state.commander_id)
            .expect("commander was checked above");
        player_state.supply -= cost;
        // Always the frontline (§12): its own frontline role if it has one.
        let role = definition
            .roles
            .iter()
            .copied()
            .find(|role| role.is_frontline())
            .unwrap_or(Role::Defender);
        player_state
            .field
            .push(HeroInstance::new(definition, role, self.turn));
        player_state.commander_deployed = true;
        self.events.push(GameEvent::CommanderDeployed { player });
        Ok(())
    }

    pub fn must_deploy_commander(&self, player: PlayerId) -> bool {
        let Some(state) = self.players.get(player) else {
            return false;
        };
        if state.commander_deployed || !state.field.is_empty() {
            return false;
        }
        let can_summon = state.hero_reserve.values().any(|hero| {
            hero.id != state.commander_id
                && hero.roles.iter().any(|role| {
                    state.zone_len(*role) < ZONE_CAPACITY
                        && (!role.is_frontline() || state.supply >= hero.summon_cost as u16)
                })
        });
        !can_summon
    }

    pub fn attack(
        &mut self,
        player: PlayerId,
        attacker_id: HeroId,
        target_id: HeroId,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Combat])?;
        self.resolve_attack(player, attacker_id, target_id, 0, false)
    }

    pub fn play_ability(
        &mut self,
        player: PlayerId,
        card_id: CardId,
        source_id: HeroId,
        target_id: Option<HeroId>,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main, Phase::Combat])?;
        let card_index = self.players[player]
            .hand
            .iter()
            .position(|card| card.id == card_id)
            .ok_or(GameError::UnknownCard(card_id))?;
        let card = self.players[player].hand[card_index].clone();
        let MixedCardKind::Ability {
            genome_cost,
            effect,
        } = card.kind.clone()
        else {
            return Err(GameError::InvalidCardType);
        };
        let source = self.players[player]
            .hero(source_id)
            .ok_or(GameError::UnknownHero(source_id))?;
        if source.status != HeroStatus::Active {
            return Err(GameError::HeroUnavailable);
        }
        if source.genome < genome_cost {
            return Err(GameError::InsufficientGenome);
        }
        if let AbilityEffect::Attack { .. } = effect {
            if self.phase != Phase::Combat
                || !source.role.is_frontline()
                || !source.can_attack(self.turn)
            {
                return Err(GameError::CannotAttack);
            }
            if target_id.is_none() {
                return Err(GameError::InvalidTarget);
            }
        }
        if matches!(effect, AbilityEffect::RecoverHero) && target_id.is_none() {
            return Err(GameError::InvalidTarget);
        }
        if let AbilityEffect::SummonSpecial { hero, role } = effect {
            let Some(definition) = self.players[player].special_reserve.get(&hero) else {
                return Err(GameError::UnknownHero(hero));
            };
            if !definition.roles.contains(&role) {
                return Err(GameError::InvalidRole);
            }
            if self.players[player].zone_len(role) >= ZONE_CAPACITY {
                return Err(GameError::ZoneFull(role));
            }
            let cost = if role.is_frontline() {
                definition.summon_cost as u16
            } else {
                0
            };
            if self.players[player].supply < cost {
                return Err(GameError::InsufficientSupply);
            }
        }
        if matches!(effect, AbilityEffect::RestoreGenome { .. }) {
            let target = target_id.unwrap_or(source_id);
            let hero = self.players[player]
                .hero(target)
                .ok_or(GameError::UnknownHero(target))?;
            if hero.status != HeroStatus::Active {
                return Err(GameError::HeroUnavailable);
            }
        }
        if matches!(effect, AbilityEffect::RecoverHero) {
            let target = target_id.expect("target was checked");
            let hero = self.players[player]
                .hero(target)
                .ok_or(GameError::UnknownHero(target))?;
            if hero.status != HeroStatus::Down && hero.status != HeroStatus::DownUntilPreparation {
                return Err(GameError::HeroUnavailable);
            }
        }
        if let AbilityEffect::Attack { .. } = effect {
            let target = self.players[1 - player]
                .hero(target_id.expect("target was checked"))
                .ok_or(GameError::InvalidTarget)?;
            if target.status == HeroStatus::Purged {
                return Err(GameError::InvalidTarget);
            }
        }
        self.players[player]
            .hero_mut(source_id)
            .expect("source was checked")
            .genome -= genome_cost;
        let card = self.players[player].hand.remove(card_index);
        self.players[player].discard.push(card);
        self.events.push(GameEvent::CardPlayed {
            player,
            card: card_id,
        });
        match effect {
            AbilityEffect::Attack { power } => {
                self.resolve_attack(
                    player,
                    source_id,
                    target_id.expect("attack target was checked"),
                    power,
                    true,
                )?;
            }
            AbilityEffect::RestoreGenome { amount } => {
                let target = target_id.unwrap_or(source_id);
                self.restore_genome(player, target, amount)?;
            }
            AbilityEffect::GenerateSupply { amount } => {
                self.players[player].supply += amount as u16
            }
            AbilityEffect::RecoverHero => {
                let target = target_id.ok_or(GameError::InvalidTarget)?;
                self.recover_hero(player, target)?;
            }
            AbilityEffect::SummonSpecial { hero, role } => {
                let player_state = &mut self.players[player];
                let definition = player_state
                    .special_reserve
                    .remove(&hero)
                    .ok_or(GameError::UnknownHero(hero))?;
                let cost = if role.is_frontline() {
                    definition.summon_cost as u16
                } else {
                    0
                };
                player_state.supply -= cost;
                player_state
                    .field
                    .push(HeroInstance::new(definition, role, self.turn));
                self.events
                    .push(GameEvent::HeroSummoned { player, hero, role });
            }
        }
        Ok(())
    }

    pub fn play_item(
        &mut self,
        player: PlayerId,
        card_id: CardId,
        target_id: Option<HeroId>,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main])?;
        let card_index = self.players[player]
            .hand
            .iter()
            .position(|card| card.id == card_id)
            .ok_or(GameError::UnknownCard(card_id))?;
        let card = self.players[player].hand[card_index].clone();
        let MixedCardKind::Item { effect } = card.kind.clone() else {
            return Err(GameError::InvalidCardType);
        };
        if matches!(
            effect,
            ItemEffect::RestoreGenome { .. } | ItemEffect::RecoverHero
        ) && target_id.is_none()
        {
            return Err(GameError::InvalidTarget);
        }
        if let Some(target) = target_id
            && matches!(
                effect,
                ItemEffect::RestoreGenome { .. } | ItemEffect::RecoverHero
            )
        {
            let hero = self.players[player]
                .hero(target)
                .ok_or(GameError::UnknownHero(target))?;
            if matches!(effect, ItemEffect::RestoreGenome { .. })
                && hero.status != HeroStatus::Active
            {
                return Err(GameError::HeroUnavailable);
            }
        }
        if let ItemEffect::RecoverHero = effect {
            let target = target_id.expect("target was checked");
            let hero = self.players[player]
                .hero(target)
                .expect("target was checked");
            if hero.status != HeroStatus::Down && hero.status != HeroStatus::DownUntilPreparation {
                return Err(GameError::HeroUnavailable);
            }
        }
        let card = self.players[player].hand.remove(card_index);
        self.players[player].discard.push(card);
        self.events.push(GameEvent::CardPlayed {
            player,
            card: card_id,
        });
        match effect {
            ItemEffect::DrawCards { amount } => {
                for _ in 0..amount {
                    if let Some(drawn) = self.players[player].draw_one() {
                        self.events.push(GameEvent::CardDrawn {
                            player,
                            card: drawn,
                        });
                    }
                }
            }
            ItemEffect::RestoreGenome { amount } => {
                self.restore_genome(player, target_id.expect("target was checked"), amount)?
            }
            ItemEffect::GenerateSupply { amount } => self.players[player].supply += amount as u16,
            ItemEffect::RecoverHero => {
                self.recover_hero(player, target_id.expect("target was checked"))?
            }
        }
        Ok(())
    }

    pub fn equip(
        &mut self,
        player: PlayerId,
        card_id: CardId,
        hero_id: HeroId,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main])?;
        let card_index = self.players[player]
            .hand
            .iter()
            .position(|card| card.id == card_id)
            .ok_or(GameError::UnknownCard(card_id))?;
        let card = self.players[player].hand[card_index].clone();
        let MixedCardKind::Equipment {
            attack_bonus,
            defense_bonus,
        } = card.kind
        else {
            return Err(GameError::InvalidCardType);
        };
        let hero = self.players[player]
            .hero(hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        if hero.status != HeroStatus::Active {
            return Err(GameError::HeroUnavailable);
        }
        let card = self.players[player].hand.remove(card_index);
        let card_id = card.id;
        let old_equipment_id = self.players[player]
            .hero(hero_id)
            .and_then(|hero| hero.equipment.as_ref())
            .map(|equipment| equipment.card_id);
        if let Some(old_id) = old_equipment_id
            && let Some(index) = self.players[player]
                .discard
                .iter()
                .position(|discarded| discarded.id == old_id)
        {
            let old_card = self.players[player].discard.remove(index);
            self.players[player].mixed_deck.push_back(old_card);
            let mut deck: Vec<_> = self.players[player].mixed_deck.drain(..).collect();
            deck.shuffle(&mut rand::rng());
            self.players[player].mixed_deck = deck.into();
        }
        self.players[player].discard.push(card);
        let hero = self.players[player]
            .hero_mut(hero_id)
            .expect("hero was checked");
        hero.equipment = Some(EquipmentState {
            card_id,
            attack_bonus,
            defense_bonus,
        });
        hero.equipment_changed = true;
        self.events.push(GameEvent::CardPlayed {
            player,
            card: card_id,
        });
        Ok(())
    }

    fn resolve_attack(
        &mut self,
        player: PlayerId,
        attacker_id: HeroId,
        target_id: HeroId,
        bonus: u8,
        genome_attack: bool,
    ) -> Result<(), GameError> {
        let attacker = self.players[player]
            .hero(attacker_id)
            .ok_or(GameError::UnknownHero(attacker_id))?;
        if !attacker.can_attack(self.turn) {
            return Err(GameError::CannotAttack);
        }
        let strength = attacker.attack() + bonus as u16;
        let opponent = 1 - player;
        let target = self.players[opponent]
            .hero(target_id)
            .ok_or(GameError::InvalidTarget)?;
        let defense = target.defense();
        let status = target.status;
        self.players[player]
            .hero_mut(attacker_id)
            .expect("attacker was checked")
            .attacked = true;
        if genome_attack {
            self.players[player]
                .hero_mut(attacker_id)
                .expect("attacker was checked")
                .genome_attack_used = true;
        }
        self.events.push(GameEvent::Attack {
            player,
            attacker: attacker_id,
            target: target_id,
            strength,
        });
        if status == HeroStatus::Active && self.react_to_attack(opponent, target_id, attacker_id)? {
            return Ok(());
        }
        match status {
            HeroStatus::Down | HeroStatus::DownUntilPreparation => {
                self.purge_hero(opponent, target_id)
            }
            HeroStatus::Purged => Err(GameError::InvalidTarget),
            HeroStatus::Active if strength > defense => {
                self.set_hero_down(opponent, target_id, HeroStatus::Down)
            }
            HeroStatus::Active if strength == defense => {
                self.set_hero_down(opponent, target_id, HeroStatus::DownUntilPreparation)?;
                self.set_hero_down(player, attacker_id, HeroStatus::DownUntilPreparation)
            }
            HeroStatus::Active => Ok(()),
        }
    }

    fn set_hero_down(
        &mut self,
        player: PlayerId,
        hero_id: HeroId,
        status: HeroStatus,
    ) -> Result<(), GameError> {
        let hero = self.players[player]
            .hero_mut(hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        hero.status = status;
        self.events.push(GameEvent::HeroDown {
            player,
            hero: hero_id,
        });
        Ok(())
    }

    fn purge_hero(&mut self, player: PlayerId, hero_id: HeroId) -> Result<(), GameError> {
        let hero = self.players[player]
            .hero_mut(hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        hero.status = HeroStatus::Purged;
        self.events.push(GameEvent::HeroPurged {
            player,
            hero: hero_id,
        });
        self.sweep_purgatory(player);
        Ok(())
    }

    /// Moves every purged hero off the field into the Purgatórium, and ends
    /// the game if one of them is the commander (rulebook §1, §12).
    fn sweep_purgatory(&mut self, player: PlayerId) {
        let state = &mut self.players[player];
        let (purged, remaining): (Vec<_>, Vec<_>) = std::mem::take(&mut state.field)
            .into_iter()
            .partition(|hero| hero.status == HeroStatus::Purged);
        state.field = remaining;
        let commander_lost = purged
            .iter()
            .any(|hero| hero.definition.id == state.commander_id);
        state
            .purgatory
            .extend(purged.into_iter().map(|hero| hero.definition));
        if commander_lost && self.phase != Phase::GameOver {
            self.winner = Some(1 - player);
            self.phase = Phase::GameOver;
            self.events.push(GameEvent::GameWon { player: 1 - player });
            self.events.push(GameEvent::PhaseChanged(Phase::GameOver));
        }
    }

    /// Rulebook §12: with no hero on the field and none summonable, the
    /// commander must be placed on the frontline. Applied automatically.
    fn auto_deploy_commander(&mut self) {
        let player = self.active_player;
        if self.phase != Phase::GameOver && self.must_deploy_commander(player) {
            let _ = self.place_commander(player);
        }
    }

    fn restore_genome(
        &mut self,
        player: PlayerId,
        hero_id: HeroId,
        amount: u8,
    ) -> Result<(), GameError> {
        let hero = self.players[player]
            .hero_mut(hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        if hero.status != HeroStatus::Active {
            return Err(GameError::HeroUnavailable);
        }
        hero.genome = hero
            .genome
            .saturating_add(amount)
            .min(hero.definition.genome);
        Ok(())
    }

    fn recover_hero(&mut self, player: PlayerId, hero_id: HeroId) -> Result<(), GameError> {
        let hero = self.players[player]
            .hero_mut(hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        if hero.status != HeroStatus::Down && hero.status != HeroStatus::DownUntilPreparation {
            return Err(GameError::HeroUnavailable);
        }
        hero.status = HeroStatus::Active;
        self.events.push(GameEvent::HeroRecovered {
            player,
            hero: hero_id,
        });
        Ok(())
    }

    fn prepare_active_player(&mut self) {
        let player_id = self.active_player;
        let player = &mut self.players[player_id];
        for hero in &mut player.field {
            if hero.status == HeroStatus::DownUntilPreparation {
                hero.status = HeroStatus::Active;
            }
            hero.attacked = false;
            hero.genome_attack_used = false;
            hero.equipment_changed = false;
            hero.role_changed = false;
            hero.summoned_turn = None;
            hero.used_abilities.clear();
        }
        // Support heroes produce; the commander produces once, on or off the
        // field (rulebook §9, §12).
        let commander_id = player.commander_id;
        let production: u16 = player
            .field
            .iter()
            .filter(|hero| !hero.role.is_frontline() && hero.definition.id != commander_id)
            .map(|hero| hero.definition.supply_production as u16)
            .sum::<u16>()
            + player
                .field
                .iter()
                .find(|hero| hero.definition.id == player.commander_id)
                .map_or_else(
                    || {
                        player
                            .hero_reserve
                            .get(&player.commander_id)
                            .map_or(0, |hero| hero.supply_production as u16)
                    },
                    |hero| hero.definition.supply_production as u16,
                );
        player.supply = player.supply.saturating_add(production);
        for hero in player
            .field
            .iter_mut()
            .filter(|hero| hero.role.is_frontline() && hero.status != HeroStatus::Purged)
        {
            let cost = hero.definition.upkeep_cost as u16;
            if player.supply >= cost {
                player.supply -= cost;
                hero.shortage_stage = 0;
                hero.halved_by_shortage = false;
            } else {
                hero.shortage_stage = hero.shortage_stage.saturating_add(1);
                match hero.shortage_stage {
                    1 => hero.halved_by_shortage = true,
                    2 => hero.status = HeroStatus::Down,
                    _ => hero.status = HeroStatus::Purged,
                }
                self.events.push(GameEvent::SupplyShortage {
                    player: player_id,
                    hero: hero.definition.id,
                    stage: hero.shortage_stage,
                });
                if hero.status == HeroStatus::Purged {
                    self.events.push(GameEvent::HeroPurged {
                        player: player_id,
                        hero: hero.definition.id,
                    });
                }
            }
        }
        self.sweep_purgatory(player_id);
    }

    // -----------------------------------------------------------------------
    // Hero abilities
    // -----------------------------------------------------------------------

    /// Loads and compiles `abilities.yaml`, then checks every hero's
    /// ability references against it.
    pub fn load_hero_abilities(&mut self, path: impl AsRef<Path>) -> Result<(), GameError> {
        let catalog = hero_abilities::load_catalog(path).map_err(GameError::InvalidSetup)?;
        self.set_hero_abilities(catalog)
    }

    pub fn set_hero_abilities(&mut self, catalog: Catalog) -> Result<(), GameError> {
        for state in &self.players {
            let heroes = state
                .hero_reserve
                .values()
                .chain(state.special_reserve.values())
                .chain(state.field.iter().map(|hero| &hero.definition));
            for hero in heroes {
                for id in &hero.abilities {
                    let Some(ability) = catalog.get(id) else {
                        return Err(GameError::InvalidSetup(format!(
                            "hero {} has unknown ability `{id}`",
                            hero.name
                        )));
                    };
                    // Free abilities are fine even on a hero with no genome.
                    if ability.genome_cost > 0 && ability.genome_cost >= hero.genome {
                        return Err(GameError::InvalidSetup(format!(
                            "ability `{id}` costs {} genome, which must be less than {}'s max genome ({})",
                            ability.genome_cost, hero.name, hero.genome
                        )));
                    }
                }
            }
        }
        self.hero_abilities = Arc::new(catalog);
        Ok(())
    }

    pub fn hero_ability(&self, id: &str) -> Option<&HeroAbility> {
        self.hero_abilities.get(id)
    }

    /// The abilities of a hero on the field, in order, with whether each is
    /// still available this turn.
    pub fn hero_ability_list(&self, player: PlayerId, hero: HeroId) -> Vec<(HeroAbility, bool)> {
        let Some(instance) = self.players.get(player).and_then(|state| state.hero(hero)) else {
            return Vec::new();
        };
        instance
            .definition
            .abilities
            .iter()
            .filter_map(|id| {
                let ability = self.hero_abilities.get(id)?.clone();
                let unused = !instance.used_abilities.contains(id);
                Some((ability, unused))
            })
            .collect()
    }

    /// Uses an activated hero ability on the active player's turn. Each
    /// ability can be used once per turn per hero; there is no extra cost.
    pub fn use_hero_ability(
        &mut self,
        player: PlayerId,
        hero_id: HeroId,
        index: usize,
        target_id: Option<HeroId>,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main, Phase::Combat])?;
        let hero = self.players[player]
            .hero(hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        if hero.status != HeroStatus::Active {
            return Err(GameError::HeroUnavailable);
        }
        let id = hero
            .definition
            .abilities
            .get(index)
            .cloned()
            .ok_or_else(|| GameError::UnknownAbility(format!("#{index}")))?;
        let ability = self
            .hero_abilities
            .get(&id)
            .cloned()
            .ok_or_else(|| GameError::UnknownAbility(id.clone()))?;
        if ability.trigger != Trigger::Activated {
            return Err(GameError::AbilityNotActivatable);
        }
        if hero.used_abilities.contains(&id) {
            return Err(GameError::AbilityAlreadyUsed);
        }
        if hero.genome < ability.genome_cost {
            return Err(GameError::InsufficientGenome);
        }

        // Validate the chosen target before changing anything.
        let target = match (ability.chosen_target(), target_id) {
            (None, None) => None,
            (None, Some(_)) | (Some(_), None) => return Err(GameError::InvalidTarget),
            (Some(Target::Opponent), Some(target)) => {
                let enemy = self.players[1 - player]
                    .hero(target)
                    .ok_or(GameError::InvalidTarget)?;
                if enemy.status == HeroStatus::Purged {
                    return Err(GameError::InvalidTarget);
                }
                Some((1 - player, target))
            }
            (Some(Target::Ally), Some(target)) => {
                let ally = self.players[player]
                    .hero(target)
                    .ok_or(GameError::InvalidTarget)?;
                let needs_down = ability
                    .steps
                    .iter()
                    .any(|step| matches!(step.effect, Effect::Revive { .. }));
                if needs_down
                    && !matches!(
                        ally.status,
                        HeroStatus::Down | HeroStatus::DownUntilPreparation
                    )
                {
                    return Err(GameError::HeroUnavailable);
                }
                Some((player, target))
            }
            (Some(Target::AttackingOpponent), Some(_)) => return Err(GameError::InvalidTarget),
        };

        let hero = self.players[player]
            .hero_mut(hero_id)
            .expect("hero was checked");
        hero.genome -= ability.genome_cost;
        hero.used_abilities.push(id.clone());
        self.events.push(GameEvent::HeroAbilityUsed {
            player,
            hero: hero_id,
            ability: id,
        });
        for step in &ability.steps {
            // Conditions only arise in reactions; activated abilities have none.
            if step.condition.is_some() {
                continue;
            }
            self.apply_effect(player, hero_id, step.effect, target)?;
        }
        Ok(())
    }

    /// Runs the first unused attack reaction of the attacked hero. Returns
    /// whether the attack was dodged.
    fn react_to_attack(
        &mut self,
        defender: PlayerId,
        defender_id: HeroId,
        attacker_id: HeroId,
    ) -> Result<bool, GameError> {
        let Some(hero) = self.players[defender].hero(defender_id) else {
            return Ok(false);
        };
        let reaction = hero.definition.abilities.iter().find_map(|id| {
            let ability = self.hero_abilities.get(id)?;
            (ability.trigger == Trigger::Reaction(Event::Attack)
                && !hero.used_abilities.contains(id)
                && hero.genome >= ability.genome_cost)
            .then(|| ability.clone())
        });
        let Some(ability) = reaction else {
            return Ok(false);
        };
        let hero = self.players[defender]
            .hero_mut(defender_id)
            .expect("hero was checked");
        hero.genome -= ability.genome_cost;
        hero.used_abilities.push(ability.id.clone());
        self.events.push(GameEvent::HeroAbilityUsed {
            player: defender,
            hero: defender_id,
            ability: ability.id.clone(),
        });
        let attacker = Some((1 - defender, attacker_id));
        let mut dodged = false;
        for step in &ability.steps {
            if step.condition == Some(Condition::DodgeSucceeded) && !dodged {
                continue;
            }
            if let Effect::Dodge { .. } = step.effect {
                dodged = true;
                self.events.push(GameEvent::AttackDodged {
                    player: defender,
                    hero: defender_id,
                    attacker: attacker_id,
                });
                continue;
            }
            self.apply_effect(defender, defender_id, step.effect, attacker)?;
            if self.phase == Phase::GameOver {
                break;
            }
        }
        Ok(dodged)
    }

    /// Applies one effect. `target` is the resolved (player, hero) for
    /// effects that need one.
    fn apply_effect(
        &mut self,
        player: PlayerId,
        source_id: HeroId,
        effect: Effect,
        target: Option<(PlayerId, HeroId)>,
    ) -> Result<(), GameError> {
        match effect {
            Effect::Modify {
                stat,
                amount,
                duration,
            } => {
                // Turns alternate, so the opponent's next turn is the next
                // turn number if it's currently this player's turn.
                let opponents_next = if self.active_player == player {
                    self.turn + 1
                } else {
                    self.turn + 2
                };
                let last_turn = match duration {
                    Duration::Instant | Duration::EndOfTurn => Some(self.turn),
                    Duration::EndOfOpponentsNextTurn => Some(opponents_next),
                    Duration::Permanent => None,
                };
                self.players[player]
                    .hero_mut(source_id)
                    .ok_or(GameError::UnknownHero(source_id))?
                    .modifiers
                    .push((stat, amount, last_turn));
                Ok(())
            }
            Effect::Damage { amount, .. } => {
                let (victim_player, victim) = target.ok_or(GameError::InvalidTarget)?;
                self.apply_damage(victim_player, victim, amount)
            }
            Effect::Revive { .. } => {
                let (owner, hero) = target.ok_or(GameError::InvalidTarget)?;
                self.recover_hero(owner, hero)
            }
            Effect::Draw { amount } => {
                for _ in 0..amount {
                    if let Some(card) = self.players[player].draw_one() {
                        self.events.push(GameEvent::CardDrawn { player, card });
                    }
                }
                Ok(())
            }
            // Handled by the reaction itself.
            Effect::Dodge { .. } => Ok(()),
        }
    }

    /// Ability damage works like an attack of that strength against the
    /// target's defense: more downs it, equal downs it until its owner's next
    /// preparation, less does nothing. A downed hero is purged.
    fn apply_damage(&mut self, player: PlayerId, hero_id: HeroId, amount: u16) -> Result<(), GameError> {
        let hero = self.players[player]
            .hero(hero_id)
            .ok_or(GameError::InvalidTarget)?;
        let status = hero.status;
        let defense = hero.defense();
        self.events.push(GameEvent::Damaged {
            player,
            hero: hero_id,
            amount,
        });
        match status {
            HeroStatus::Down | HeroStatus::DownUntilPreparation => self.purge_hero(player, hero_id),
            HeroStatus::Purged => Err(GameError::InvalidTarget),
            HeroStatus::Active if amount > defense => {
                self.set_hero_down(player, hero_id, HeroStatus::Down)
            }
            HeroStatus::Active if amount == defense => {
                self.set_hero_down(player, hero_id, HeroStatus::DownUntilPreparation)
            }
            HeroStatus::Active => Ok(()),
        }
    }

    fn ensure_running(&self) -> Result<(), GameError> {
        if self.phase == Phase::GameOver {
            Err(GameError::GameFinished)
        } else {
            Ok(())
        }
    }

    fn ensure_action(&self, player: PlayerId, phases: &[Phase]) -> Result<(), GameError> {
        self.ensure_running()?;
        if player > 1 {
            return Err(GameError::WrongPlayer);
        }
        if player != self.active_player {
            return Err(GameError::WrongPlayer);
        }
        if !phases.contains(&self.phase) {
            return Err(GameError::WrongPhase);
        }
        Ok(())
    }

    fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
        self.events.push(GameEvent::PhaseChanged(phase));
    }
}

/// A single player decision, as issued by a UI or AI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Summon {
        hero: HeroId,
        role: Role,
    },
    ChangeRole {
        hero: HeroId,
        role: Role,
    },
    DeployCommander,
    Attack {
        attacker: HeroId,
        target: HeroId,
    },
    PlayAbility {
        card: CardId,
        source: HeroId,
        target: Option<HeroId>,
    },
    PlayItem {
        card: CardId,
        target: Option<HeroId>,
    },
    Equip {
        card: CardId,
        hero: HeroId,
    },
    /// Use the hero's `ability`-th ability (index into its `abilities` list).
    UseHeroAbility {
        hero: HeroId,
        ability: usize,
        target: Option<HeroId>,
    },
}

/// Uniform action dispatch plus availability queries. Availability checks
/// dry-run the real action on a cloned game, so the answers always match the
/// rules enforced by the action methods above.
impl Game {
    pub const ROLES: [Role; 3] = [Role::Attacker, Role::Defender, Role::Support];

    pub fn perform(&mut self, player: PlayerId, action: Action) -> Result<(), GameError> {
        match action {
            Action::Summon { hero, role } => self.summon_hero(player, hero, role),
            Action::ChangeRole { hero, role } => self.change_role(player, hero, role),
            Action::DeployCommander => self.deploy_commander(player),
            Action::Attack { attacker, target } => self.attack(player, attacker, target),
            Action::PlayAbility {
                card,
                source,
                target,
            } => self.play_ability(player, card, source, target),
            Action::PlayItem { card, target } => self.play_item(player, card, target),
            Action::Equip { card, hero } => self.equip(player, card, hero),
            Action::UseHeroAbility {
                hero,
                ability,
                target,
            } => self.use_hero_ability(player, hero, ability, target),
        }
    }

    /// Whether `action` would succeed right now, without changing the game.
    pub fn can_perform(&self, player: PlayerId, action: Action) -> bool {
        if let Action::ChangeRole { hero, role } = action
            && self.hero_role(player, hero) == Some(role)
        {
            // Technically legal but a no-op; never offer it.
            return false;
        }
        self.clone().perform(player, action).is_ok()
    }

    fn field_ids(&self, player: PlayerId) -> Vec<HeroId> {
        self.players
            .get(player)
            .map(|state| state.field.iter().map(|hero| hero.definition.id).collect())
            .unwrap_or_default()
    }

    /// Every action that could use the given hand card.
    fn card_actions(&self, player: PlayerId, card_id: CardId) -> Vec<Action> {
        let Some(card) = self
            .players
            .get(player)
            .and_then(|state| state.hand.iter().find(|card| card.id == card_id))
        else {
            return Vec::new();
        };
        let own = self.field_ids(player);
        let targets: Vec<Option<HeroId>> = std::iter::once(None)
            .chain(own.iter().copied().map(Some))
            .chain(self.field_ids(1 - player).into_iter().map(Some))
            .collect();
        match card.kind {
            MixedCardKind::Ability { .. } => own
                .iter()
                .flat_map(|&source| {
                    targets.iter().map(move |&target| Action::PlayAbility {
                        card: card_id,
                        source,
                        target,
                    })
                })
                .collect(),
            MixedCardKind::Item { .. } => targets
                .iter()
                .map(|&target| Action::PlayItem {
                    card: card_id,
                    target,
                })
                .collect(),
            MixedCardKind::Equipment { .. } => own
                .iter()
                .map(|&hero| Action::Equip {
                    card: card_id,
                    hero,
                })
                .collect(),
        }
    }

    /// Whether the card in `player`'s hand can be played right now with at
    /// least one choice of source hero and target.
    pub fn can_play_card(&self, player: PlayerId, card_id: CardId) -> bool {
        if self
            .ensure_action(player, &[Phase::Main, Phase::Combat])
            .is_err()
        {
            return false;
        }
        self.card_actions(player, card_id)
            .into_iter()
            .any(|action| self.can_perform(player, action))
    }

    /// Ids of every card in `player`'s hand that can currently be played.
    pub fn playable_cards(&self, player: PlayerId) -> Vec<CardId> {
        let Some(state) = self.players.get(player) else {
            return Vec::new();
        };
        state
            .hand
            .iter()
            .map(|card| card.id)
            .filter(|&id| self.can_play_card(player, id))
            .collect()
    }

    /// Whether `hero` can attack at least one enemy hero right now.
    pub fn can_hero_attack(&self, player: PlayerId, hero: HeroId) -> bool {
        self.field_ids(1 - player).into_iter().any(|target| {
            self.can_perform(
                player,
                Action::Attack {
                    attacker: hero,
                    target,
                },
            )
        })
    }

    /// Whether the hero's `index`-th ability can be used right now, with at
    /// least one choice of target.
    pub fn can_use_hero_ability(&self, player: PlayerId, hero: HeroId, index: usize) -> bool {
        // Cheap checks first; the full dry run clones the game per target.
        if self.ensure_action(player, &[Phase::Main, Phase::Combat]).is_err() {
            return false;
        }
        let Some(instance) = self.players[player].hero(hero) else {
            return false;
        };
        let Some(ability) = instance
            .definition
            .abilities
            .get(index)
            .and_then(|id| self.hero_abilities.get(id))
        else {
            return false;
        };
        if ability.trigger != Trigger::Activated
            || instance.used_abilities.contains(&ability.id)
            || instance.genome < ability.genome_cost
        {
            return false;
        }
        std::iter::once(None)
            .chain(
                self.field_ids(player)
                    .into_iter()
                    .chain(self.field_ids(1 - player))
                    .map(Some),
            )
            .any(|target| {
                self.can_perform(
                    player,
                    Action::UseHeroAbility {
                        hero,
                        ability: index,
                        target,
                    },
                )
            })
    }

    fn any_hero_ability_usable(&self, player: PlayerId) -> bool {
        self.players[player].field.iter().any(|hero| {
            (0..hero.definition.abilities.len())
                .any(|index| self.can_use_hero_ability(player, hero.definition.id, index))
        })
    }

    /// Whether the active player has any legal action in the current phase.
    pub fn has_available_action(&self) -> bool {
        let player = self.active_player;
        if self.ensure_running().is_err() {
            return false;
        }
        if !self.playable_cards(player).is_empty() || self.any_hero_ability_usable(player) {
            return true;
        }
        let state = &self.players[player];
        match self.phase {
            Phase::Main => {
                self.can_perform(player, Action::DeployCommander)
                    || state.hero_reserve.keys().any(|&hero| {
                        Self::ROLES
                            .iter()
                            .any(|&role| self.can_perform(player, Action::Summon { hero, role }))
                    })
                    || state.field.iter().any(|hero| {
                        Self::ROLES.iter().any(|&role| {
                            self.can_perform(
                                player,
                                Action::ChangeRole {
                                    hero: hero.definition.id,
                                    role,
                                },
                            )
                        })
                    })
            }
            Phase::Combat => self
                .field_ids(player)
                .into_iter()
                .any(|hero| self.can_hero_attack(player, hero)),
            Phase::Preparation | Phase::End | Phase::GameOver => false,
        }
    }

    /// Effective attack, including equipment and shortage penalties.
    pub fn hero_attack(&self, player: PlayerId, hero: HeroId) -> Option<u16> {
        self.players.get(player)?.hero(hero).map(|h| h.attack())
    }

    /// Effective defense, including equipment and shortage penalties.
    pub fn hero_defense(&self, player: PlayerId, hero: HeroId) -> Option<u16> {
        self.players.get(player)?.hero(hero).map(|h| h.defense())
    }

    /// The equipment card currently attached to a hero on the field.
    pub fn hero_equipment(&self, player: PlayerId, hero: HeroId) -> Option<MixedCard> {
        let state = self.players.get(player)?;
        let card_id = state.hero(hero)?.equipment.as_ref()?.card_id;
        state
            .discard
            .iter()
            .find(|card| card.id == card_id)
            .cloned()
    }
}

fn insert_catalog_card(
    cards: &mut HashMap<CardId, MixedCard>,
    card: MixedCard,
) -> Result<(), GameError> {
    let id = card.id;
    if cards.insert(id, card).is_some() {
        return Err(GameError::InvalidSetup(format!(
            "card catalog contains duplicate id {id}"
        )));
    }
    Ok(())
}

fn resolve_player_deck(
    deck: PlayerDeckFile,
    cards_by_id: &HashMap<CardId, MixedCard>,
    heroes_by_id: &HashMap<HeroId, HeroDefinition>,
    special_heroes_by_id: &HashMap<HeroId, HeroDefinition>,
) -> Result<PlayerSetup, GameError> {
    let heroes = resolve_hero_ids(deck.hero_ids, heroes_by_id, "hero")?;
    if !heroes.iter().any(|hero| hero.id == deck.commander) {
        return Err(GameError::InvalidSetup(format!(
            "commander id {} must be included in hero_ids",
            deck.commander
        )));
    }
    let special_heroes =
        resolve_hero_ids(deck.special_hero_ids, special_heroes_by_id, "special hero")?;

    let mut mixed_deck = Vec::with_capacity(deck.card_ids.len());
    let mut card_ids: VecDeque<_> = deck.card_ids.into();
    while let Some(card_id) = card_ids.pop_front() {
        let card = cards_by_id.get(&card_id).cloned().ok_or_else(|| {
            GameError::InvalidSetup(format!("deck references unknown card id {card_id}"))
        })?;
        mixed_deck.push(card);
    }
    Ok(PlayerSetup {
        heroes,
        special_heroes,
        mixed_deck,
        commander: deck.commander,
    })
}

fn insert_catalog_hero(
    ids: &mut HashSet<HeroId>,
    catalog: &mut HashMap<HeroId, HeroDefinition>,
    hero: HeroDefinition,
) -> Result<(), GameError> {
    let id = hero.id;
    if !ids.insert(id) {
        return Err(GameError::InvalidSetup(format!(
            "hero catalog contains duplicate id {id}"
        )));
    }
    catalog.insert(id, hero);
    Ok(())
}

fn resolve_hero_ids(
    hero_ids: Vec<HeroId>,
    catalog: &HashMap<HeroId, HeroDefinition>,
    category: &str,
) -> Result<Vec<HeroDefinition>, GameError> {
    let mut heroes = Vec::with_capacity(hero_ids.len());
    let mut hero_ids: VecDeque<_> = hero_ids.into();
    while let Some(hero_id) = hero_ids.pop_front() {
        let hero = catalog.get(&hero_id).cloned().ok_or_else(|| {
            GameError::InvalidSetup(format!("deck references unknown {category} id {hero_id}"))
        })?;
        heroes.push(hero);
    }
    Ok(heroes)
}

fn validate_setup(setup: &PlayerSetup) -> Result<(), GameError> {
    if !(5..=15).contains(&setup.heroes.len()) {
        return Err(GameError::InvalidSetup(
            "hero deck must contain 5 to 15 heroes".into(),
        ));
    }
    if setup.special_heroes.len() > 15 {
        return Err(GameError::InvalidSetup(
            "special hero deck may contain at most 15 heroes".into(),
        ));
    }
    if setup.mixed_deck.len() != MIXED_DECK_SIZE {
        return Err(GameError::InvalidSetup(
            "mixed deck must contain exactly 40 cards".into(),
        ));
    }
    let mut hero_ids = HashSet::new();
    let mut hero_names = HashSet::new();
    for hero in setup.heroes.iter().chain(&setup.special_heroes) {
        if !hero_ids.insert(hero.id) || !hero_names.insert(hero.name.to_lowercase()) {
            return Err(GameError::InvalidSetup(
                "hero ids and names must be unique".into(),
            ));
        }
        if hero.roles.is_empty() {
            return Err(GameError::InvalidSetup(format!(
                "hero {} has no available role",
                hero.name
            )));
        }
    }
    if !setup.heroes.iter().any(|hero| hero.id == setup.commander) {
        return Err(GameError::InvalidSetup(
            "commander must be selected from the regular hero deck".into(),
        ));
    }
    let mut card_ids = HashSet::new();
    if setup
        .mixed_deck
        .iter()
        .any(|card| !card_ids.insert(card.id))
    {
        return Err(GameError::InvalidSetup(
            "mixed card ids must be unique".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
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

    fn mixed_cards() -> Vec<MixedCard> {
        (0..MIXED_DECK_SIZE as u32)
            .map(|id| MixedCard {
                id,
                name: format!("Card {id}"),
                kind: MixedCardKind::Item {
                    effect: ItemEffect::GenerateSupply { amount: 1 },
                },
            })
            .collect()
    }

    fn start_game() -> Game {
        Game::new(
            [
                setup(0, mixed_cards()),
                setup(
                    1,
                    mixed_cards()
                        .into_iter()
                        .map(|mut card| {
                            card.id += 100;
                            card
                        })
                        .collect(),
                ),
            ],
            GameConfig::default(),
        )
        .unwrap()
    }

    fn to_main(game: &mut Game) {
        game.advance_phase().unwrap();
    }

    fn to_combat(game: &mut Game) {
        game.advance_phase().unwrap();
        game.advance_phase().unwrap();
    }

    #[test]
    fn availability_queries_follow_phase_rules() {
        let mut game = Game::new(
            [
                setup(0, mixed_cards()),
                setup(
                    1,
                    mixed_cards()
                        .into_iter()
                        .map(|mut card| {
                            card.id += 100;
                            card
                        })
                        .collect(),
                ),
            ],
            GameConfig {
                starting_hand_size: 3,
                ..GameConfig::default()
            },
        )
        .unwrap();
        // Preparation: nothing to do, nothing playable.
        assert!(!game.has_available_action());
        assert!(game.playable_cards(0).is_empty());

        // Main: supply items are playable, and only for the active player.
        to_main(&mut game);
        assert!(game.has_available_action());
        assert_eq!(game.playable_cards(0).len(), 3);
        assert!(game.playable_cards(1).is_empty());

        // Combat with no heroes able to attack and only item cards: idle.
        game.advance_phase().unwrap();
        assert!(!game.has_available_action());
        assert!(game.playable_cards(0).is_empty());

        // Queries must not mutate the game.
        assert_eq!(game.hand(0).unwrap().len(), 3);
    }

    fn add_combatants(game: &mut Game) {
        for (player, player_state) in game.players.iter_mut().enumerate() {
            let hero_id = player as u32 * 100 + 1;
            let definition = player_state.hero_reserve.remove(&hero_id).unwrap();
            player_state
                .field
                .push(HeroInstance::new(definition, Role::Attacker, 0));
        }
    }

    // -- Hero abilities ----------------------------------------------------

    /// A game where player 0's hero 1 and player 1's hero 101 are on the
    /// field as attackers (3 atk / 2 def), with the bundled ability catalog.
    fn ability_game(own: &[&str], enemy: &[&str]) -> Game {
        let mut game = start_game();
        game.set_hero_abilities(
            hero_abilities::parse_catalog(include_str!("../data/abilities.yaml")).unwrap(),
        )
        .unwrap();
        game.players[0].hero_reserve.get_mut(&1).unwrap().abilities =
            own.iter().map(|id| id.to_string()).collect();
        game.players[1].hero_reserve.get_mut(&101).unwrap().abilities =
            enemy.iter().map(|id| id.to_string()).collect();
        add_combatants(&mut game);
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
        game.players[0].hero_reserve.get_mut(&1).unwrap().abilities = vec!["shield".into()];
        game.players[0].hero_reserve.get_mut(&1).unwrap().genome = 1;
        let error = game
            .set_hero_abilities(
                hero_abilities::parse_catalog(include_str!("../data/abilities.yaml")).unwrap(),
            )
            .unwrap_err();
        assert!(matches!(error, GameError::InvalidSetup(message) if message.contains("max genome")));
    }

    #[test]
    fn unknown_ability_reference_is_rejected() {
        let mut game = start_game();
        game.players[0].hero_reserve.get_mut(&1).unwrap().abilities = vec!["nope".into()];
        let error = game.set_hero_abilities(Catalog::new()).unwrap_err();
        assert!(matches!(error, GameError::InvalidSetup(message) if message.contains("nope")));
    }

    fn end_turn(game: &mut Game) {
        while game.phase() != Phase::End {
            game.advance_phase().unwrap();
        }
        game.advance_phase().unwrap();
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
    fn revive_brings_a_downed_ally_back() {
        let mut game = ability_game(&["revive"], &[]);
        game.players[0].field.push(HeroInstance::new(
            hero(2, Role::Attacker, 3, 2),
            Role::Attacker,
            0,
        ));
        to_main(&mut game);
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
        game.players[0].field.push(HeroInstance::new(
            hero(2, Role::Attacker, 3, 2),
            Role::Attacker,
            0,
        ));
        to_combat(&mut game);
        game.attack(0, 1, 101).unwrap();
        assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Active));
        assert!(game.events().iter().any(|event| matches!(
            event,
            GameEvent::AttackDodged { hero: 101, attacker: 1, .. }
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

    #[test]
    fn bundled_game_loads_hero_abilities() {
        let root = env!("CARGO_MANIFEST_DIR");
        let mut game = Game::from_yaml_files(
            format!("{root}/data/cards.yaml"),
            format!("{root}/data/decks.yaml"),
            GameConfig::default(),
        )
        .unwrap();
        game.load_hero_abilities(format!("{root}/data/abilities.yaml"))
            .unwrap();
    }

    #[test]
    fn setup_enforces_rulebook_deck_sizes() {
        let mut invalid = setup(0, mixed_cards());
        invalid.mixed_deck.pop();
        let error =
            Game::new([invalid, setup(1, mixed_cards())], GameConfig::default()).unwrap_err();
        assert!(matches!(error, GameError::InvalidSetup(_)));
    }

    #[test]
    fn yaml_files_load_two_complete_decks_from_all_card_piles() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut game = Game::from_yaml_files(
            root.join("data/cards.yaml"),
            root.join("data/decks.yaml"),
            GameConfig {
                starting_hand_size: 5,
                ..GameConfig::default()
            },
        )
        .unwrap();

        let expected_commanders = [1, 101];
        let expected_special_heroes = [6, 106];
        for player in 0..2 {
            assert_eq!(game.hand(player).unwrap().len(), 5);
            assert_eq!(game.deck_size(player), Some(35));
            assert_eq!(game.players[player].hero_reserve.len(), 5);
            assert_eq!(game.players[player].special_reserve.len(), 1);
            assert_eq!(
                game.players[player].commander_id,
                expected_commanders[player]
            );
            assert!(
                game.players[player]
                    .hero_reserve
                    .contains_key(&game.players[player].commander_id)
            );
            assert!(
                game.players[player]
                    .special_reserve
                    .contains_key(&expected_special_heroes[player])
            );

            let player_state = &mut game.players[player];
            let mut cards = player_state.mixed_deck.drain(..).collect::<Vec<_>>();
            cards.append(&mut player_state.hand);
            assert_eq!(cards.len(), MIXED_DECK_SIZE);
            assert_eq!(
                cards
                    .iter()
                    .filter(|card| matches!(card.kind, MixedCardKind::Ability { .. }))
                    .count(),
                14
            );
            assert_eq!(
                cards
                    .iter()
                    .filter(|card| matches!(card.kind, MixedCardKind::Item { .. }))
                    .count(),
                13
            );
            assert_eq!(
                cards
                    .iter()
                    .filter(|card| matches!(card.kind, MixedCardKind::Equipment { .. }))
                    .count(),
                13
            );
        }
    }

    #[test]
    fn yaml_deck_rejects_card_ids_missing_from_catalog() {
        let cards_yaml = "heroes: [{id: 1, name: First, roles: [defender], attack: 1, defense: 1, genome: 1, summon_cost: 0, upkeep_cost: 0, supply_production: 0}, {id: 2, name: Second, roles: [defender], attack: 1, defense: 1, genome: 1, summon_cost: 0, upkeep_cost: 0, supply_production: 0}]";
        let decks_yaml = "players: [{commander: 1, hero_ids: [1], card_ids: [999]}, {commander: 2, hero_ids: [2], card_ids: []}]";

        let error =
            Game::from_yaml_strs(cards_yaml, decks_yaml, GameConfig::default()).unwrap_err();
        assert!(
            matches!(&error, GameError::InvalidSetup(message) if message.contains("unknown card id 999")),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn yaml_deck_requires_commander_to_be_in_hero_roster() {
        let cards_yaml = "heroes: [{id: 1, name: First, roles: [defender], attack: 1, defense: 1, genome: 1, summon_cost: 0, upkeep_cost: 0, supply_production: 0}, {id: 2, name: Second, roles: [defender], attack: 1, defense: 1, genome: 1, summon_cost: 0, upkeep_cost: 0, supply_production: 0}]";
        let decks_yaml = "players: [{commander: 1, hero_ids: [], card_ids: []}, {commander: 2, hero_ids: [2], card_ids: []}]";

        let error =
            Game::from_yaml_strs(cards_yaml, decks_yaml, GameConfig::default()).unwrap_err();
        assert!(matches!(
                error,
                GameError::InvalidSetup(message) if message.contains("commander id 1 must be included in hero_ids")
        ));
    }

    #[test]
    fn phases_advance_and_end_turn_draws_then_switches_player() {
        let mut game = start_game();
        assert_eq!(game.phase(), Phase::Preparation);
        assert_eq!(game.active_player(), 0);
        to_combat(&mut game);
        game.advance_phase().unwrap();
        game.advance_phase().unwrap();
        assert_eq!(game.active_player(), 1);
        assert_eq!(game.turn(), 2);
        assert_eq!(game.phase(), Phase::Preparation);
        assert_eq!(game.hand(0).unwrap().len(), 1);
    }

    #[test]
    fn summoned_heroes_cannot_attack_until_a_later_turn() {
        let mut game = start_game();
        to_main(&mut game);
        game.summon_hero(0, 1, Role::Attacker).unwrap();
        game.advance_phase().unwrap();
        assert_eq!(game.attack(0, 1, 100), Err(GameError::CannotAttack));
    }

    #[test]
    fn stronger_attack_downs_target_and_next_attack_purges_it() {
        let mut game = start_game();
        add_combatants(&mut game);
        to_combat(&mut game);
        game.attack(0, 1, 101).unwrap();
        assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
        game.players[0].field.push(HeroInstance::new(
            hero(2, Role::Attacker, 3, 2),
            Role::Attacker,
            0,
        ));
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
        game.players[0].field.push(HeroInstance::new(
            hero(2, Role::Attacker, 3, 2),
            Role::Attacker,
            0,
        ));
        game.attack(0, 2, 101).unwrap();
        assert!(game.field(1).unwrap().iter().all(|(id, _, _)| *id != 101));
        assert_eq!(game.players[1].zone_len(Role::Attacker), 0);
    }

    #[test]
    fn commander_is_forced_onto_the_frontline_when_nothing_can_be_summoned() {
        let mut game = start_game();
        // Empty every summonable hero except the commander.
        game.players[0].hero_reserve.retain(|&id, _| id == 0);
        game.advance_phase().unwrap();
        assert_eq!(game.phase(), Phase::Main);
        let role = game.hero_role(0, 0).expect("commander deployed");
        assert!(role.is_frontline());
    }

    #[test]
    fn commander_production_counts_once() {
        let mut game = start_game();
        let mut commander = game.players[0].hero_reserve.remove(&0).unwrap();
        commander.supply_production = 3;
        commander.roles = vec![Role::Support];
        game.players[0]
            .field
            .push(HeroInstance::new(commander, Role::Support, 0));
        game.players[0].supply = 0;
        game.prepare_active_player();
        assert_eq!(game.supply(0), Some(3));
    }

    #[test]
    fn equal_attack_downs_both_heroes_temporarily() {
        let mut game = start_game();
        add_combatants(&mut game);
        to_combat(&mut game);
        game.players[1].hero_mut(101).unwrap().definition.defense = 3;
        game.attack(0, 1, 101).unwrap();
        assert_eq!(
            game.hero_status(0, 1),
            Some(HeroStatus::DownUntilPreparation)
        );
        assert_eq!(
            game.hero_status(1, 101),
            Some(HeroStatus::DownUntilPreparation)
        );
    }

    #[test]
    fn genome_attack_uses_genome_and_prevents_normal_attack() {
        let mut game = start_game();
        let ability = MixedCard {
            id: 500,
            name: "Ability".into(),
            kind: MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::Attack { power: 2 },
            },
        };
        game.players[0].hand.push(ability);
        add_combatants(&mut game);
        to_combat(&mut game);
        game.players[1].hero_mut(101).unwrap().definition.defense = 4;
        game.play_ability(0, 500, 1, Some(101)).unwrap();
        assert_eq!(game.hero_genome(0, 1), Some(2));
        assert_eq!(game.attack(0, 1, 101), Err(GameError::CannotAttack));
        assert_eq!(game.hero_status(1, 101), Some(HeroStatus::Down));
    }

    #[test]
    fn second_attack_on_commander_ends_game() {
        let mut game = start_game();
        to_main(&mut game);
        let attacker = game.players[0].hero_reserve.remove(&1).unwrap();
        game.players[0]
            .field
            .push(HeroInstance::new(attacker, Role::Attacker, 0));
        let commander = game.players[1].hero_reserve.remove(&100).unwrap();
        game.players[1]
            .field
            .push(HeroInstance::new(commander, Role::Defender, 0));
        game.players[1].commander_deployed = true;
        game.advance_phase().unwrap();
        game.attack(0, 1, 100).unwrap();
        game.players[0].field.push(HeroInstance::new(
            hero(2, Role::Attacker, 3, 2),
            Role::Attacker,
            0,
        ));
        game.attack(0, 2, 100).unwrap();
        assert_eq!(game.winner(), Some(0));
        assert_eq!(game.phase(), Phase::GameOver);
    }

    #[test]
    fn supply_shortage_halves_then_downs_then_purges_frontline_heroes() {
        let mut game = start_game();
        let mut frontline = hero(1, Role::Attacker, 4, 4).with_supply(0, 1, 0);
        frontline.genome = 3;
        game.players[0].hero_reserve.remove(&1);
        game.players[0]
            .field
            .push(HeroInstance::new(frontline, Role::Attacker, 0));
        game.players[0].supply = 0;

        game.prepare_active_player();
        assert_eq!(game.players[0].field[0].attack(), 2);
        game.prepare_active_player();
        assert_eq!(game.hero_status(0, 1), Some(HeroStatus::Down));
        game.prepare_active_player();
        assert_eq!(game.hero_status(0, 1), None);
        assert!(game.in_purgatory(0, 1));
    }

    #[test]
    fn special_hero_can_only_enter_play_through_ability_effect() {
        let mut first = setup(0, mixed_cards());
        first.special_heroes = vec![hero(50, Role::Support, 0, 1)];
        let mut game = Game::new(
            [
                first,
                setup(
                    1,
                    mixed_cards()
                        .into_iter()
                        .map(|mut card| {
                            card.id += 100;
                            card
                        })
                        .collect(),
                ),
            ],
            GameConfig::default(),
        )
        .unwrap();
        game.players[0].hand.push(MixedCard {
            id: 700,
            name: "Ability".into(),
            kind: MixedCardKind::Ability {
                genome_cost: 1,
                effect: AbilityEffect::SummonSpecial {
                    hero: 50,
                    role: Role::Support,
                },
            },
        });
        to_main(&mut game);
        game.summon_hero(0, 1, Role::Attacker).unwrap();
        game.play_ability(0, 700, 1, None).unwrap();
        assert_eq!(game.hero_role(0, 50), Some(Role::Support));
        assert_eq!(game.hero_genome(0, 1), Some(2));
        assert_eq!(
            game.summon_hero(0, 50, Role::Support),
            Err(GameError::UnknownHero(50))
        );
    }

    #[test]
    fn commander_requires_forced_deployment_when_no_affordable_hero_remains() {
        let mut game = start_game();
        for hero_id in 1..5 {
            let hero = game.players[0].hero_reserve.get_mut(&hero_id).unwrap();
            hero.summon_cost = 2;
        }
        game.players[0].supply = 0;
        // Entering the main phase places the commander automatically (§12).
        to_main(&mut game);

        assert_eq!(game.hero_role(0, 0), Some(Role::Defender));
        assert!(!game.must_deploy_commander(0));
        assert_eq!(
            game.summon_hero(0, 0, Role::Defender),
            Err(GameError::CommanderNotDeployable)
        );
        assert_eq!(
            game.deploy_commander(0),
            Err(GameError::CommanderNotDeployable)
        );
    }
}
