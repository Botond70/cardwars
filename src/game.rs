use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::Arc;

pub use gemknight_api::DeckList;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use serde::{Deserialize, Serialize};

use crate::card_script;
use crate::ruleset::Ruleset;
use crate::hero_abilities::{
    self, Catalog, Condition, Duration, Effect, Event, HeroAbility, Stat, Target, Trigger,
};

pub type PlayerId = usize;
pub type HeroId = u32;
pub type CardId = u32;

/// Heroes per zone. The frontline is also this many numbered slots, which
/// decides who stands next to whom for taunts and multi-target attacks.
pub const ZONE_CAPACITY: usize = 5;
pub const MIXED_DECK_SIZE: usize = 40;
/// Supply paid to draw from the hero deck instead of the mixed deck at the
/// end of a turn.
pub const HERO_DRAW_COST: u16 = 3;
/// A player may keep the field empty on purpose for this many of their own
/// turns. After that, ending the main phase with no hero on the field
/// deploys the commander.
pub const COMMANDER_GRACE_TURNS: u32 = 2;
/// Most cards a mixed hand may hold. Going over it (by a draw, or an
/// effect) forces a discard down to this many before anything else.
pub const MAX_HAND_SIZE: usize = 7;
/// Sentinel pushed to `used_abilities` for `HeroTrait::SearchEquipmentPerTurn`,
/// which isn't a `hero_abilities.yaml` ability but reuses the same
/// once-per-turn bookkeeping.
const SEARCH_EQUIPMENT: &str = "search_equipment";
/// Marks a hero's once-a-turn enemy-targeting power as used.
const HERO_POWER: &str = "hero_power";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

/// The taunt arrow printed on a defender card: which neighbour's attacks
/// the defender may pull onto itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TauntDirection {
    Left,
    Right,
    Both,
}

impl TauntDirection {
    pub const fn covers_left(self) -> bool {
        matches!(self, Self::Left | Self::Both)
    }
    pub const fn covers_right(self) -> bool {
        matches!(self, Self::Right | Self::Both)
    }
}

/// Passive hero abilities the engine enforces. Card text that has no trait
/// yet lives in [`HeroDefinition::passive`] for players to apply by hand.
/// Traits only work while the hero is active (a downed hero's abilities
/// switch off).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HeroTrait {
    /// Its attacks can't be dodged or blocked.
    Unavoidable,
    /// It may attack support-zone heroes while the enemy frontline is held.
    ReachesSupport,
    /// While it stands active on the frontline, enemies may only attack it.
    Guardian,
    /// Commander: its player gains supply for every enemy hero they send to
    /// the Purgatórium.
    KillBounty { supply: u8 },
    /// Each of its owner's preparation phases, every friendly hero regains
    /// this much genome.
    GenomeAura { amount: u8 },
    /// Permanently grows each time its attack downs or purges a hero.
    GrowthOnKill {
        #[serde(default)]
        attack: i8,
        #[serde(default)]
        defense: i8,
    },
    /// Friendly heroes of the race (itself included) gain attack.
    RaceAttackAura { race: String, amount: i8 },
    /// Extra defense while it is the only hero on its frontline.
    AloneDefense { amount: i8 },
    /// Extra attack while any of the named heroes is on its side.
    WithAlliesAttack { names: Vec<String>, amount: i8 },
    /// Extra defense while any of the named heroes is on its side.
    /// (Card set v10.)
    WithAlliesDefense { names: Vec<String>, amount: i8 },
    /// While it stands active, friendly heroes of the class (itself
    /// included) gain defense. (Card set v10.)
    ClassDefenseAura { class: String, amount: i8 },
    /// Permanently gains attack every time a named ally goes Down or is
    /// purged to the Purgatórium.
    GrowthOnAllyDown {
        names: Vec<String>,
        attack: i8,
        /// The most attack this can ever add; no cap if absent (sets before
        /// v14).
        #[serde(default)]
        max: Option<i8>,
    },
    /// Once each of its owner's turns, may fetch a chosen equipment card
    /// from the mixed deck straight into the hand, at no cost.
    SearchEquipmentPerTurn,
    /// Per enemy frontline hero, once there are at least `min` of them.
    PerEnemyFrontline {
        #[serde(default)]
        attack: i8,
        #[serde(default)]
        defense: i8,
        min: u8,
    },
    /// When it enters play, these special heroes enter with it.
    SummonWith { heroes: Vec<HeroId> },
    // -- Card set v28 ---------------------------------------------------------
    /// Extra defense against normal attacks.
    DefenseVsNormal { amount: i8 },
    /// Extra defense against ability-card attacks.
    DefenseVsAbility { amount: i8 },
    /// When its attack ties, only the target goes down.
    WinsTies,
    /// Its attacks lower the target's defense until the attacker's next
    /// preparation. Doesn't stack.
    WeakenTarget { defense: i8 },
    /// Extra attack on its first normal attack after entering play or
    /// being revived.
    FirstStrike { attack: i8 },
    /// Extra defense, from being revived until its owner's next preparation.
    ReviveDefense { amount: i8 },
    /// Permanent stats per revival, counting at most `times` revivals.
    ReviveGrowth { attack: i8, defense: i8, times: u8 },
    /// While it stands active, *other* friendly heroes of the race gain
    /// defense.
    OthersDefenseAura { race: String, amount: i8 },
    /// Attack for each other active friendly hero of the race.
    PerOtherRaceAttack { race: String, amount: i8, max: i8 },
    /// The first time it would go to the Purgatórium, the heart is summoned
    /// from the special deck and brings it straight back.
    HeartOnFirstDeath { heart: HeroId },
    /// If this goes to the Purgatórium, hero `of` dies with it.
    AmberHeart { of: HeroId },
    /// Once a turn: an enemy hero can't attack on their next turn.
    DisableEnemyPerTurn,
    /// Once a turn: an enemy hero is down until the turn ends.
    DownEnemyPerTurn,
    /// At the end of its owner's turn, turns into this special hero.
    EvolvesAtTurnEnd { into: HeroId },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HeroDefinition {
    pub id: HeroId,
    pub name: String,
    pub roles: Vec<Role>,
    pub attack: u8,
    pub defense: u8,
    pub genome: u8,
    pub upkeep_cost: u8,
    pub supply_production: u8,
    /// Ability ids from `abilities.yaml`.
    #[serde(default)]
    pub abilities: Vec<String>,
    #[serde(default)]
    pub race: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub rank: String,
    /// The faction/synergy group it belongs to, e.g. "Lovagrend" or
    /// "Lidércek". Empty means archetype-independent.
    #[serde(default)]
    pub archetype: String,
    /// The taunt arrow; only matters while the hero is a defender.
    #[serde(default)]
    pub taunt: Option<TauntDirection>,
    #[serde(default)]
    pub traits: Vec<HeroTrait>,
    /// Passive rules in the ability markup (see [`crate::card_script`]);
    /// compiled into `traits` when the cards are loaded.
    #[serde(default)]
    pub script: Vec<String>,
    /// Passive ability text as printed on the card.
    #[serde(default)]
    pub passive: String,
    /// How restricted this hero is in a deck: 0 means the standard
    /// one-copy limit applies; see [`gemknight_api::hero_limit_violations`].
    #[serde(default)]
    pub limit: u32,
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
            upkeep_cost: 0,
            supply_production: 0,
            abilities: Vec::new(),
            race: String::new(),
            class: String::new(),
            rank: String::new(),
            archetype: String::new(),
            taunt: None,
            traits: Vec::new(),
            script: Vec::new(),
            passive: String::new(),
            limit: 0,
        }
    }

    pub fn with_stats(mut self, attack: u8, defense: u8, genome: u8) -> Self {
        self.attack = attack;
        self.defense = defense;
        self.genome = genome;
        self
    }

    pub fn with_supply(mut self, upkeep_cost: u8, production: u8) -> Self {
        self.upkeep_cost = upkeep_cost;
        self.supply_production = production;
        self
    }

    pub fn has_trait(&self, wanted: impl Fn(&HeroTrait) -> bool) -> bool {
        self.traits.iter().any(wanted)
    }

    pub fn is_unavoidable(&self) -> bool {
        self.has_trait(|t| matches!(t, HeroTrait::Unavoidable))
    }

    fn first_frontline_role(&self) -> Option<Role> {
        self.roles.iter().copied().find(|role| role.is_frontline())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AbilityEffect {
    /// A genome attack: the source hero attacks with `power` extra strength.
    Attack {
        power: u8,
        /// May target support-zone heroes even while the frontline is held.
        #[serde(default)]
        reaches_support: bool,
        /// Can't be dodged or blocked.
        #[serde(default)]
        unblockable: bool,
        /// Also hits this many frontline heroes nearest the target.
        #[serde(default)]
        extra_targets: u8,
        /// Hits every enemy hero, support zone included.
        #[serde(default)]
        all_targets: bool,
        /// A hero this downs goes straight to the Purgatórium.
        #[serde(default)]
        purge: bool,
        /// The source hero's equipment is discarded afterwards.
        #[serde(default)]
        discard_equipment: bool,
        /// Extra power for the source's other active allies of a race.
        #[serde(default)]
        per_ally: Option<PerAlly>,
        /// Lowers the target's defense until the attacker's next
        /// preparation. Doesn't stack with itself.
        #[serde(default)]
        weaken: u8,
    },
    RestoreGenome {
        amount: u8,
    },
    GenerateSupply {
        amount: u8,
    },
    /// Stands a downed friendly hero back up. Only a support-zone hero can
    /// be the source.
    RecoverHero,
    SummonSpecial {
        hero: HeroId,
        role: Role,
    },
    /// Reaction: cancels the attack being declared. `self_only` limits it to
    /// attacks on the source hero.
    Block {
        #[serde(default)]
        self_only: bool,
    },
    /// The target (and `extra_targets` neighbours) can't attack through
    /// their owner's next turn, or for the rest of the game.
    Disable {
        #[serde(default)]
        permanent: bool,
        #[serde(default)]
        extra_targets: u8,
    },
    /// Knocks an enemy hero down for good: it can never be recovered.
    Seal,
    /// The source hero gains stats until the end of the turn.
    Buff {
        #[serde(default)]
        attack: i8,
        #[serde(default)]
        defense: i8,
    },
    /// Returns the most recently fallen hero from the Purgatórium to the
    /// hero hand.
    ResurrectHero,
    /// Sends `count` of the source's other active frontline heroes of
    /// `race` to the Purgatórium; the source permanently gains their
    /// combined attack and defense. The targets are chosen by the player
    /// (one per `Action::PlayAbility` target field; `count` is capped at 2).
    Sacrifice {
        race: String,
        count: u8,
    },
    /// Reaction: the attacked source hero gains defense for this turn.
    Fortify { defense: i8 },
    /// Reaction: the attacked amber heart can't be attacked this turn.
    ShieldHeart,
    /// No automated effect; the players resolve the card text themselves.
    Manual,
}

/// Attack power that scales with allies.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PerAlly {
    pub race: String,
    pub amount: u8,
    pub max: u8,
}

impl AbilityEffect {
    /// A plain genome attack with no extras.
    pub fn attack(power: u8) -> Self {
        Self::Attack {
            power,
            reaches_support: false,
            unblockable: false,
            extra_targets: 0,
            all_targets: false,
            purge: false,
            discard_equipment: false,
            per_ally: None,
            weaken: 0,
        }
    }

    /// Played by the defending player in answer to an attack.
    pub fn is_reaction(&self) -> bool {
        matches!(self, Self::Block { .. } | Self::Fortify { .. } | Self::ShieldHeart)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemEffect {
    DrawCards {
        amount: u8,
    },
    RestoreGenome {
        amount: u8,
    },
    GenerateSupply {
        amount: u8,
    },
    RecoverHero,
    /// Friendly heroes of a class gain stats until the end of the turn.
    BuffClass {
        class: String,
        #[serde(default)]
        attack: i8,
        #[serde(default)]
        defense: i8,
    },
    /// Nobody may attack for the rest of the turn.
    LockAttacks,
    /// `zones` adjacent frontline slots, starting at the target hero, can't
    /// be attacked for the rest of the turn.
    Protect {
        zones: u8,
    },
    /// Pay supply to take a hero from the hero deck into the hand.
    SearchHero {
        cost: u8,
    },
    /// If the opponent has at least `margin` more frontline heroes, pay
    /// supply to put a hero from the hero deck straight onto the frontline.
    Reinforce {
        cost: u8,
        margin: u8,
    },
    /// Locks a chosen own hero (`target`) and a chosen enemy hero
    /// (`second_target`) into a duel: from then on, each may only attack
    /// the other. The lock lifts the moment either of them goes down, is
    /// sealed or is purged.
    Duel,
    /// No automated effect; the players resolve the card text themselves.
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MixedCardKind {
    Ability {
        genome_cost: u8,
        effect: AbilityEffect,
        /// Heroes that may use the card; empty means any hero.
        heroes: Vec<HeroId>,
    },
    Item {
        effect: ItemEffect,
        /// Also playable in answer to an opponent's attack.
        reaction: bool,
    },
    Equipment {
        attack_bonus: i8,
        defense_bonus: i8,
        /// Heroes that may wear it; empty means any hero.
        heroes: Vec<HeroId>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixedCard {
    /// Unique within its owner's cards, so copies can be told apart.
    pub id: CardId,
    /// The catalog entry this card is a copy of.
    pub catalog_id: CardId,
    pub name: String,
    /// Card text as printed.
    pub text: String,
    pub kind: MixedCardKind,
    /// How restricted this card is in a deck: 0 means the standard limit
    /// applies; see [`gemknight_api::deck_limit_violations`].
    pub limit: u32,
}

impl MixedCard {
    pub fn is_reaction(&self) -> bool {
        match &self.kind {
            MixedCardKind::Ability { effect, .. } => effect.is_reaction(),
            MixedCardKind::Item { reaction, .. } => *reaction,
            MixedCardKind::Equipment { .. } => false,
        }
    }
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
    #[serde(default)]
    text: String,
    genome_cost: u8,
    /// Given directly, or written as `script`.
    #[serde(default)]
    effect: Option<AbilityEffect>,
    #[serde(default)]
    script: Option<String>,
    #[serde(default)]
    heroes: Vec<HeroId>,
    #[serde(default)]
    limit: u32,
}

#[derive(Debug, Deserialize)]
struct ItemCardFile {
    id: CardId,
    name: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    effect: Option<ItemEffect>,
    #[serde(default)]
    script: Option<String>,
    #[serde(default)]
    reaction: bool,
    #[serde(default)]
    limit: u32,
}

#[derive(Debug, Deserialize)]
struct EquipmentCardFile {
    id: CardId,
    name: String,
    #[serde(default)]
    text: String,
    attack_bonus: i8,
    defense_bonus: i8,
    #[serde(default)]
    heroes: Vec<HeroId>,
    #[serde(default)]
    limit: u32,
}

/// Reads a card file, compiling every card `script` into its rules.
fn parse_card_file(cards_yaml: &str) -> Result<CardCatalogFile, GameError> {
    let mut file: CardCatalogFile = serde_yaml::from_str(cards_yaml)
        .map_err(|error| GameError::InvalidSetup(format!("invalid card YAML: {error}")))?;
    let names: HashMap<String, HeroId> = file
        .heroes
        .iter()
        .chain(&file.special_heroes)
        .map(|hero| (hero.name.clone(), hero.id))
        .collect();
    let lookup = |name: &str| names.get(name).copied();
    let invalid = |name: &str, problem: String| GameError::InvalidSetup(format!("{name}: {problem}"));
    for hero in file.heroes.iter_mut().chain(&mut file.special_heroes) {
        let compiled = card_script::hero_traits(&hero.script, &lookup)
            .map_err(|problem| invalid(&hero.name, problem))?;
        hero.traits.extend(compiled);
    }
    for card in &mut file.abilities {
        card.effect = Some(match (card.effect.take(), &card.script) {
            (Some(effect), None) => effect,
            (None, Some(script)) => card_script::ability_effect(script, &lookup)
                .map_err(|problem| invalid(&card.name, problem))?,
            _ => return Err(invalid(&card.name, "needs either `effect` or `script`".into())),
        });
    }
    for card in &mut file.items {
        card.effect = Some(match (card.effect.take(), &card.script) {
            (Some(effect), None) => effect,
            (None, Some(script)) => {
                let (effect, reaction) = card_script::item_effect(script)
                    .map_err(|problem| invalid(&card.name, problem))?;
                card.reaction = reaction;
                effect
            }
            _ => return Err(invalid(&card.name, "needs either `effect` or `script`".into())),
        });
    }
    Ok(file)
}

/// `decks.yaml`: the preset decks. Each entry is a [`DeckList`]; repeat a
/// card id to put several copies in a deck.
#[derive(Debug, Deserialize)]
struct DeckFile {
    players: Vec<DeckList>,
}

/// The preset decks listed in a `decks.yaml`, in file order.
pub fn decks_from_yaml(decks_yaml: &str) -> Result<Vec<DeckList>, GameError> {
    serde_yaml::from_str::<DeckFile>(decks_yaml)
        .map(|file| file.players)
        .map_err(|error| GameError::InvalidSetup(format!("invalid deck YAML: {error}")))
}

/// Cards, heroes and special heroes in `deck` over their copy limit, per
/// `catalog`'s `limit` fields. Doesn't build a game, so it's safe to call
/// on a deck that might not be legal to play.
pub fn deck_limit_violations(
    catalog: &CardCatalog,
    deck: &DeckList,
) -> Vec<gemknight_api::LimitViolation> {
    let card_limits: HashMap<CardId, u32> = catalog
        .mixed_cards
        .iter()
        .map(|card| (card.catalog_id, card.limit))
        .collect();
    let hero_limits: HashMap<HeroId, u32> =
        catalog.heroes.iter().map(|hero| (hero.id, hero.limit)).collect();
    let special_limits: HashMap<HeroId, u32> = catalog
        .special_heroes
        .iter()
        .map(|hero| (hero.id, hero.limit))
        .collect();
    let mut violations = gemknight_api::deck_limit_violations(&card_limits, deck);
    violations.extend(gemknight_api::hero_limit_violations(
        &hero_limits,
        &deck.hero_ids,
        gemknight_api::LimitKind::Hero,
    ));
    violations.extend(gemknight_api::hero_limit_violations(
        &special_limits,
        &deck.special_hero_ids,
        gemknight_api::LimitKind::SpecialHero,
    ));
    violations
}

/// Every hero, special hero and mixed card a `cards.yaml` defines, for
/// browsing (a deckbuilder, a card browser) without building a game.
#[derive(Debug, Clone, PartialEq)]
pub struct CardCatalog {
    pub heroes: Vec<HeroDefinition>,
    pub special_heroes: Vec<HeroDefinition>,
    pub mixed_cards: Vec<MixedCard>,
}

/// Parses a `cards.yaml` into its browsable catalog. Doesn't check for
/// duplicate ids; building a game from the same file still catches those.
pub fn catalog_from_yaml(cards_yaml: &str) -> Result<CardCatalog, GameError> {
    let card_file = parse_card_file(cards_yaml)?;
    let mixed_cards = card_file
        .abilities
        .into_iter()
        .map(|card| MixedCard {
            id: card.id,
            catalog_id: card.id,
            name: card.name,
            text: card.text,
            kind: MixedCardKind::Ability {
                genome_cost: card.genome_cost,
                effect: card.effect.expect("compiled on load"),
                heroes: card.heroes,
            },
            limit: card.limit,
        })
        .chain(card_file.items.into_iter().map(|card| MixedCard {
            id: card.id,
            catalog_id: card.id,
            name: card.name,
            text: card.text,
            kind: MixedCardKind::Item {
                effect: card.effect.expect("compiled on load"),
                reaction: card.reaction,
            },
            limit: card.limit,
        }))
        .chain(card_file.equipment.into_iter().map(|card| MixedCard {
            id: card.id,
            catalog_id: card.id,
            name: card.name,
            text: card.text,
            kind: MixedCardKind::Equipment {
                attack_bonus: card.attack_bonus,
                defense_bonus: card.defense_bonus,
                heroes: card.heroes,
            },
            limit: card.limit,
        }))
        .collect();
    Ok(CardCatalog {
        heroes: card_file.heroes,
        special_heroes: card_file.special_heroes,
        mixed_cards,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameConfig {
    pub starting_supply: u16,
    /// Mixed-deck cards in the opening hand.
    pub starting_hand_size: usize,
    /// Hero-deck cards in the opening hand.
    pub starting_hero_hand: usize,
    /// Who takes the first turn; `None` rolls dice for it.
    pub first_player: Option<PlayerId>,
    /// Seeds every shuffle and dice roll. Two games built from the same
    /// decks and seed, fed the same moves, stay identical — that is how
    /// online play keeps both players' tables in step. `None` is random.
    pub seed: Option<u64>,
    /// The versioned rules played under; the `starting_*` fields above
    /// override its opening numbers.
    pub rules: Ruleset,
}

impl GameConfig {
    /// A seeded game under a ruleset.
    pub fn with_rules(rules: Ruleset, seed: Option<u64>) -> Self {
        Self {
            starting_supply: rules.starting_supply,
            starting_hand_size: rules.starting_hand_size,
            starting_hero_hand: rules.starting_hero_hand,
            first_player: None,
            seed,
            rules,
        }
    }
}

impl Default for GameConfig {
    fn default() -> Self {
        Self::with_rules(Ruleset::V1, None)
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

/// Which deck the end-of-turn draw comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DrawSource {
    Mixed,
    /// Costs [`HERO_DRAW_COST`] supply.
    Hero,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GameEvent {
    /// Opening dice (reroll on a tie); the higher roll goes first.
    DiceRolled {
        rolls: [u8; 2],
        first: PlayerId,
    },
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
    /// An attack was announced; the defender may now respond.
    AttackDeclared {
        player: PlayerId,
        attacker: HeroId,
        target: HeroId,
    },
    /// A defender pulled an attack aimed at `from` onto itself.
    Taunted {
        player: PlayerId,
        hero: HeroId,
        from: HeroId,
    },
    /// A declared attack was called off by a response.
    AttackCancelled {
        player: PlayerId,
        target: HeroId,
    },
    /// An attack hit; `strength` is compared to the target's defense.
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
    /// A hero came back from the Purgatórium into the hero hand.
    HeroReturned {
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
    /// A card over the [`MAX_HAND_SIZE`] limit was discarded.
    CardDiscarded {
        player: PlayerId,
        card: CardId,
    },
    HeroDrawn {
        player: PlayerId,
        hero: HeroId,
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
    /// That frontline slot doesn't exist or is taken.
    InvalidSlot,
    InsufficientSupply,
    InsufficientGenome,
    HeroUnavailable,
    CannotAttack,
    InvalidTarget,
    InvalidCardType,
    AlreadyChangedRole,
    /// The hero already acted this turn, or used its turn to change role.
    HeroActed,
    CommanderNotDeployable,
    /// The frontline's been empty too long (or nothing can be summoned);
    /// the turn can't move on until the commander is deployed by hand.
    CommanderMustBeDeployed,
    UnknownAbility(String),
    AbilityAlreadyUsed,
    /// Reactions fire on their own and can't be used directly.
    AbilityNotActivatable,
    /// The card belongs to a different hero.
    WrongHero,
    /// Only a support-zone hero can do that.
    NeedsSupport,
    /// An attack is waiting for the defender's response.
    AwaitingResponse,
    NoPendingAttack,
    CannotTaunt,
    /// The attack can't be dodged or blocked.
    Unblockable,
    NothingToDraw,
    /// The hand holds more than [`MAX_HAND_SIZE`] cards; discard down to it
    /// before doing anything else.
    HandOverLimit,
    /// Tried to discard for the hand limit when it wasn't over.
    HandWithinLimit,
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
    /// Frontline slot (0 = leftmost). Ignored in the support zone.
    slot: usize,
    summoned_turn: Option<u32>,
    attacked: bool,
    genome_attack_used: bool,
    equipment_changed: bool,
    /// Changing role spends the hero for the turn.
    role_changed: bool,
    /// Attacked or used an ability this turn; it can no longer change role.
    acted: bool,
    /// Taunted since its owner's last preparation.
    taunted: bool,
    /// Knocked down for good; it can't be recovered.
    sealed: bool,
    /// Can't attack through this turn number.
    disabled_until: Option<u32>,
    /// Can't be attacked during this turn number.
    protected_turn: Option<u32>,
    shortage_stage: u8,
    halved_by_shortage: bool,
    equipment: Option<EquipmentState>,
    /// Stat changes from abilities, with the last turn they apply in
    /// (`None` = permanent).
    modifiers: Vec<(Stat, i32, Option<u32>)>,
    /// Attack gained so far from `GrowthOnAllyDown`, for its cap.
    ally_down_gain: i32,
    /// Abilities used since this hero's owner last prepared.
    used_abilities: Vec<String>,
    /// Hasn't attacked normally since entering play or being revived.
    fresh: bool,
    /// Defense-lowering effects on it: their source and last turn.
    weakened: Vec<(u32, u32)>,
    /// Down only until this turn ends.
    stunned_turn: Option<u32>,
}

impl HeroInstance {
    fn new(definition: HeroDefinition, role: Role, slot: usize, turn: u32) -> Self {
        let genome = definition.genome;
        Self {
            definition,
            role,
            status: HeroStatus::Active,
            genome,
            slot,
            summoned_turn: Some(turn),
            attacked: false,
            genome_attack_used: false,
            equipment_changed: false,
            role_changed: false,
            acted: false,
            taunted: false,
            sealed: false,
            disabled_until: None,
            protected_turn: None,
            shortage_stage: 0,
            halved_by_shortage: false,
            equipment: None,
            modifiers: Vec::new(),
            ally_down_gain: 0,
            used_abilities: Vec::new(),
            fresh: true,
            weakened: Vec::new(),
            stunned_turn: None,
        }
    }

    fn id(&self) -> HeroId {
        self.definition.id
    }

    fn modifier(&self, stat: Stat) -> i16 {
        self.modifiers
            .iter()
            .filter(|(modified, _, _)| *modified == stat)
            .map(|(_, amount, _)| *amount as i16)
            .sum()
    }

    /// Attack from the card, modifiers, equipment and shortage. Traits that
    /// depend on the rest of the table are added by [`Game::attack_of`].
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

    fn is_down(&self) -> bool {
        matches!(
            self.status,
            HeroStatus::Down | HeroStatus::DownUntilPreparation
        )
    }

    fn can_attack(&self, turn: u32) -> bool {
        self.status == HeroStatus::Active
            && self.role.is_frontline()
            && self.summoned_turn != Some(turn)
            && !self.attacked
            && !self.genome_attack_used
            && !self.equipment_changed
            && !self.role_changed
            && self.disabled_until.is_none_or(|last| last < turn)
    }
}

#[derive(Debug, Clone)]
struct Player {
    /// Heroes whose amber heart has already been spent.
    hearts_used: HashSet<HeroId>,
    /// How many times each hero has been revived.
    revivals: HashMap<HeroId, u8>,
    /// Brought back to the hero hand; their revival effects apply when
    /// they are summoned again.
    returned: HashSet<HeroId>,
    /// Shuffled; the last element is the top card.
    hero_deck: Vec<HeroDefinition>,
    hero_hand: Vec<HeroDefinition>,
    special_reserve: HashMap<HeroId, HeroDefinition>,
    commander_id: HeroId,
    /// The commander while it waits off the field.
    commander: Option<HeroDefinition>,
    mixed_deck: VecDeque<MixedCard>,
    hand: Vec<MixedCard>,
    discard: Vec<MixedCard>,
    field: Vec<HeroInstance>,
    /// Purgatórium: heroes removed from play for good. They no longer
    /// occupy field slots.
    purgatory: Vec<HeroDefinition>,
    supply: u16,
    /// Own turns started so far, the current one included.
    turns_taken: u32,
    /// Upkeep couldn't be paid in full; the player must pick which heroes
    /// go without before leaving the preparation phase.
    upkeep_pending: bool,
    /// Heroes picked to go without supply this preparation.
    withheld: Vec<HeroId>,
    /// The end-of-turn draw already happened and pushed the hand over
    /// [`MAX_HAND_SIZE`]; the turn can't pass until it's discarded down.
    hand_discard_pending: bool,
}

impl Player {
    fn new(setup: PlayerSetup, config: GameConfig, rng: &mut StdRng) -> Result<Self, GameError> {
        validate_setup(&setup)?;
        let PlayerSetup {
            heroes,
            special_heroes,
            mut mixed_deck,
            commander,
        } = setup;
        mixed_deck.shuffle(rng);
        let (commanders, mut hero_deck): (Vec<_>, Vec<_>) =
            heroes.into_iter().partition(|hero| hero.id == commander);
        hero_deck.shuffle(rng);
        let mut player = Self {
            hearts_used: HashSet::new(),
            revivals: HashMap::new(),
            returned: HashSet::new(),
            hero_deck,
            hero_hand: Vec::new(),
            special_reserve: special_heroes
                .into_iter()
                .map(|hero| (hero.id, hero))
                .collect(),
            commander_id: commander,
            commander: commanders.into_iter().next(),
            mixed_deck: mixed_deck.into(),
            hand: Vec::new(),
            discard: Vec::new(),
            purgatory: Vec::new(),
            field: Vec::new(),
            supply: config.starting_supply,
            turns_taken: 0,
            upkeep_pending: false,
            withheld: Vec::new(),
            hand_discard_pending: false,
        };
        for _ in 0..config.starting_hero_hand {
            player.draw_hero();
        }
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

    fn draw_hero(&mut self) -> Option<HeroId> {
        let hero = self.hero_deck.pop()?;
        let id = hero.id;
        self.hero_hand.push(hero);
        Some(id)
    }

    fn hero(&self, id: HeroId) -> Option<&HeroInstance> {
        self.field.iter().find(|hero| hero.id() == id)
    }

    fn hero_mut(&mut self, id: HeroId) -> Option<&mut HeroInstance> {
        self.field.iter_mut().find(|hero| hero.id() == id)
    }

    fn zone_len(&self, role: Role) -> usize {
        self.field
            .iter()
            .filter(|hero| hero.role.is_frontline() == role.is_frontline())
            .count()
    }

    fn frontline(&self) -> impl Iterator<Item = &HeroInstance> {
        self.field.iter().filter(|hero| hero.role.is_frontline())
    }

    fn frontline_count(&self) -> usize {
        self.frontline().count()
    }

    fn slot_free(&self, slot: usize) -> bool {
        slot < ZONE_CAPACITY && !self.frontline().any(|hero| hero.slot == slot)
    }

    fn free_slot(&self) -> Option<usize> {
        (0..ZONE_CAPACITY).find(|&slot| self.slot_free(slot))
    }

    /// The requested frontline slot, or the leftmost free one.
    fn pick_slot(&self, wanted: Option<usize>) -> Result<usize, GameError> {
        match wanted {
            Some(slot) if self.slot_free(slot) => Ok(slot),
            Some(_) => Err(GameError::InvalidSlot),
            None => self.free_slot().ok_or(GameError::ZoneFull(Role::Attacker)),
        }
    }

    fn can_summon_any(&self) -> bool {
        self.hero_hand
            .iter()
            .any(|hero| hero.roles.iter().any(|role| self.zone_len(*role) < ZONE_CAPACITY))
    }

    /// Upkeep owed by active frontline heroes not in `withheld`. Downed
    /// heroes consume no supply.
    fn upkeep_cost(&self, withheld: &[HeroId]) -> u16 {
        self.frontline()
            .filter(|hero| {
                hero.status == HeroStatus::Active && !withheld.contains(&hero.id())
            })
            .map(|hero| hero.definition.upkeep_cost as u16)
            .sum()
    }

    /// The commander's definition while its abilities work: off the field,
    /// or on it and active.
    fn commander_abilities(&self) -> Option<&HeroDefinition> {
        self.commander.as_ref().or_else(|| {
            self.hero(self.commander_id)
                .filter(|hero| hero.status == HeroStatus::Active)
                .map(|hero| &hero.definition)
        })
    }
}

/// An attack the defender may still answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct AttackSpec {
    bonus: u8,
    reaches_support: bool,
    unblockable: bool,
    extra_targets: u8,
    all_targets: bool,
    purge: bool,
    discard_equipment: bool,
    /// An ability-card attack rather than a normal one.
    ability: bool,
    /// Defense the card takes off the target, and the card's id.
    weaken: u8,
    source_card: CardId,
}

impl AttackSpec {
    fn from_effect(effect: &AbilityEffect) -> Option<Self> {
        match *effect {
            AbilityEffect::Attack {
                power,
                reaches_support,
                unblockable,
                extra_targets,
                all_targets,
                purge,
                discard_equipment,
                weaken,
                ..
            } => Some(Self {
                bonus: power,
                ability: true,
                weaken,
                source_card: 0,
                reaches_support,
                unblockable,
                extra_targets,
                all_targets,
                purge,
                discard_equipment,
            }),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingAttack {
    player: PlayerId,
    attacker: HeroId,
    target: HeroId,
    spec: AttackSpec,
    /// A defender already taunted this attack.
    taunted: bool,
}

/// The attack waiting for the defender's response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttackView {
    pub attacker_player: PlayerId,
    pub defender: PlayerId,
    pub attacker: HeroId,
    pub target: HeroId,
    pub strength: u16,
    pub taunted: bool,
    /// Can't be dodged or blocked.
    pub unblockable: bool,
}

/// An upkeep the active player has to settle by choosing who goes without.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpkeepView {
    /// Upkeep of every frontline hero.
    pub due: u16,
    pub supply: u16,
    /// Heroes currently picked to go without.
    pub withheld: Vec<HeroId>,
    /// Upkeep still owed by the heroes not withheld.
    pub owed: u16,
}

/// Per-hero markers for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HeroFlags {
    pub slot: Option<usize>,
    pub taunt: Option<TauntDirection>,
    pub taunt_used: bool,
    /// Spent its turn changing role.
    pub spent: bool,
    pub disabled: bool,
    pub sealed: bool,
    pub protected: bool,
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
    pending_attack: Option<PendingAttack>,
    /// Nobody may attack during this turn number.
    attacks_locked_turn: Option<u32>,
    /// Heroes locked into a mutual duel by [`AbilityEffect::Duel`]: each
    /// pair may only attack its own partner, until one of them goes down,
    /// is sealed or is purged.
    duels: Vec<(HeroId, HeroId)>,
    opening_roll: [u8; 2],
    rules: Ruleset,
    /// Every random choice comes from here, so a seed replays exactly.
    rng: StdRng,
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

    /// A game between the first two decks of a decks file.
    pub fn from_yaml_strs(
        cards_yaml: &str,
        decks_yaml: &str,
        config: GameConfig,
    ) -> Result<Self, GameError> {
        let decks: [DeckList; 2] = decks_from_yaml(decks_yaml)?.try_into().map_err(|_| {
            GameError::InvalidSetup("deck YAML must define exactly two players".into())
        })?;
        Self::from_decks(cards_yaml, decks, config)
    }

    /// A game between two chosen decks (presets or a player's own),
    /// resolved against the card catalog.
    pub fn from_decks(
        cards_yaml: &str,
        decks: [DeckList; 2],
        config: GameConfig,
    ) -> Result<Self, GameError> {
        let card_file = parse_card_file(cards_yaml)?;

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
                    catalog_id: card.id,
                    name: card.name,
                    text: card.text,
                    kind: MixedCardKind::Ability {
                        genome_cost: card.genome_cost,
                        effect: card.effect.expect("compiled on load"),
                        heroes: card.heroes,
                    },
                    limit: card.limit,
                },
            )?;
        }
        for card in card_file.items {
            insert_catalog_card(
                &mut cards_by_id,
                MixedCard {
                    id: card.id,
                    catalog_id: card.id,
                    name: card.name,
                    text: card.text,
                    kind: MixedCardKind::Item {
                        effect: card.effect.expect("compiled on load"),
                        reaction: card.reaction,
                    },
                    limit: card.limit,
                },
            )?;
        }
        for card in card_file.equipment {
            insert_catalog_card(
                &mut cards_by_id,
                MixedCard {
                    id: card.id,
                    catalog_id: card.id,
                    name: card.name,
                    text: card.text,
                    kind: MixedCardKind::Equipment {
                        attack_bonus: card.attack_bonus,
                        defense_bonus: card.defense_bonus,
                        heroes: card.heroes,
                    },
                    limit: card.limit,
                },
            )?;
        }

        let [first, second] = decks;
        let first =
            resolve_player_deck(first, &cards_by_id, &heroes_by_id, &special_heroes_by_id)?;
        let second =
            resolve_player_deck(second, &cards_by_id, &heroes_by_id, &special_heroes_by_id)?;
        Self::new([first, second], config)
    }

    pub fn new(setups: [PlayerSetup; 2], config: GameConfig) -> Result<Self, GameError> {
        let [first_setup, second_setup] = setups;
        for setup in [&first_setup, &second_setup] {
            let commander = setup.heroes.iter().find(|hero| hero.id == setup.commander);
            if let Some(hero) = commander.filter(|hero| !config.rules.can_command(&hero.rank)) {
                return Err(GameError::InvalidSetup(format!(
                    "{} can't be commander: it takes Elsőtiszt rank or higher",
                    hero.name
                )));
            }
        }
        let mut rng = match config.seed {
            Some(seed) => StdRng::seed_from_u64(seed),
            None => StdRng::from_rng(&mut rand::rng()),
        };
        let players = [
            Player::new(first_setup, config, &mut rng)?,
            Player::new(second_setup, config, &mut rng)?,
        ];
        let (opening_roll, first) = match config.first_player {
            Some(player) => ([0, 0], player.min(1)),
            None => roll_for_first_player(&mut rng),
        };
        let mut events = Vec::new();
        if config.first_player.is_none() {
            events.push(GameEvent::DiceRolled {
                rolls: opening_roll,
                first,
            });
        }
        events.push(GameEvent::TurnStarted {
            player: first,
            turn: 1,
        });
        let mut game = Self {
            players,
            active_player: first,
            phase: Phase::Preparation,
            turn: 1,
            winner: None,
            events,
            hero_abilities: Arc::default(),
            pending_attack: None,
            attacks_locked_turn: None,
            duels: Vec::new(),
            opening_roll,
            rules: config.rules,
            rng,
        };
        game.prepare_active_player();
        Ok(game)
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// The versioned rules this game is played under.
    pub fn rules(&self) -> Ruleset {
        self.rules
    }
    pub fn active_player(&self) -> PlayerId {
        self.active_player
    }
    /// Who has to act now: the defender while an attack awaits a response,
    /// otherwise the active player.
    pub fn acting_player(&self) -> PlayerId {
        self.pending_attack
            .map_or(self.active_player, |attack| 1 - attack.player)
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
    /// The opening dice, `[player 1, player 2]`; zeros if the first player
    /// was fixed by the config.
    pub fn opening_roll(&self) -> [u8; 2] {
        self.opening_roll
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
    pub fn hero_deck_size(&self, player: PlayerId) -> Option<usize> {
        self.players.get(player).map(|p| p.hero_deck.len())
    }
    /// Reveals the hero deck, for a search effect that lets the player pick
    /// a specific hero out of it instead of drawing blind.
    pub fn hero_deck(&self, player: PlayerId) -> Option<Vec<HeroDefinition>> {
        self.players.get(player).map(|p| p.hero_deck.clone())
    }
    /// Reveals the mixed deck's remaining cards, for a player's own view of
    /// what's left in it (not the hidden draw order).
    pub fn mixed_deck(&self, player: PlayerId) -> Option<Vec<MixedCard>> {
        self.players
            .get(player)
            .map(|p| p.mixed_deck.iter().cloned().collect())
    }
    pub fn turns_taken(&self, player: PlayerId) -> Option<u32> {
        self.players.get(player).map(|p| p.turns_taken)
    }
    pub fn commander_id(&self, player: PlayerId) -> Option<HeroId> {
        self.players.get(player).map(|p| p.commander_id)
    }
    pub fn commander_deployed(&self, player: PlayerId) -> bool {
        self.players
            .get(player)
            .is_some_and(|p| p.commander.is_none())
    }
    pub fn hero_definition(&self, player: PlayerId, hero: HeroId) -> Option<HeroDefinition> {
        let state = self.players.get(player)?;
        state
            .hero(hero)
            .map(|instance| &instance.definition)
            .or_else(|| state.hero_hand.iter().find(|h| h.id == hero))
            .or_else(|| state.hero_deck.iter().find(|h| h.id == hero))
            .or_else(|| state.commander.as_ref().filter(|h| h.id == hero))
            .or_else(|| state.special_reserve.get(&hero))
            .or_else(|| state.purgatory.iter().find(|h| h.id == hero))
            .cloned()
    }
    /// Heroes in the player's hand, ready to summon.
    pub fn hero_hand(&self, player: PlayerId) -> Option<Vec<HeroDefinition>> {
        self.players.get(player).map(|state| state.hero_hand.clone())
    }
    pub fn special_hero_reserve(&self, player: PlayerId) -> Option<Vec<HeroDefinition>> {
        self.players.get(player).map(|state| {
            let mut heroes: Vec<_> = state.special_reserve.values().cloned().collect();
            heroes.sort_by_key(|hero| hero.id);
            heroes
        })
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
    /// Frontline slot of a hero on the frontline.
    pub fn hero_slot(&self, player: PlayerId, hero: HeroId) -> Option<usize> {
        let hero = self.players.get(player)?.hero(hero)?;
        hero.role.is_frontline().then_some(hero.slot)
    }
    pub fn hero_flags(&self, player: PlayerId, hero: HeroId) -> Option<HeroFlags> {
        let hero = self.players.get(player)?.hero(hero)?;
        Some(HeroFlags {
            slot: hero.role.is_frontline().then_some(hero.slot),
            taunt: hero.definition.taunt,
            taunt_used: hero.taunted,
            spent: hero.role_changed,
            disabled: hero.disabled_until.is_some_and(|last| last >= self.turn),
            sealed: hero.sealed,
            protected: hero.protected_turn == Some(self.turn),
        })
    }
    pub fn field(&self, player: PlayerId) -> Option<Vec<(HeroId, Role, HeroStatus)>> {
        Some(
            self.players
                .get(player)?
                .field
                .iter()
                .map(|h| (h.id(), h.role, h.status))
                .collect(),
        )
    }
    pub fn attacks_locked(&self) -> bool {
        self.attacks_locked_turn == Some(self.turn)
    }

    /// The attack waiting for the defender's answer, if any.
    pub fn pending_attack(&self) -> Option<AttackView> {
        let attack = self.pending_attack?;
        let attacker = self.players[attack.player].hero(attack.attacker)?;
        Some(AttackView {
            attacker_player: attack.player,
            defender: 1 - attack.player,
            attacker: attack.attacker,
            target: attack.target,
            strength: self.strike_strength(&attack, attacker),
            taunted: attack.taunted,
            unblockable: attack.spec.unblockable || attacker.definition.is_unavoidable(),
        })
    }

    /// The upkeep the player must settle before leaving the preparation
    /// phase, if supply ran short.
    pub fn upkeep(&self, player: PlayerId) -> Option<UpkeepView> {
        let state = self.players.get(player)?;
        state.upkeep_pending.then(|| UpkeepView {
            due: state.upkeep_cost(&[]),
            supply: state.supply,
            withheld: state.withheld.clone(),
            owed: state.upkeep_cost(&state.withheld),
        })
    }

    pub fn can_draw_hero(&self, player: PlayerId) -> bool {
        self.players
            .get(player)
            .is_some_and(|state| !state.hero_deck.is_empty() && state.supply >= self.rules.hero_draw_cost)
    }

    pub fn advance_phase(&mut self) -> Result<(), GameError> {
        self.ensure_running()?;
        if self.pending_attack.is_some() {
            return Err(GameError::AwaitingResponse);
        }
        match self.phase {
            Phase::Preparation => {
                self.settle_upkeep()?;
                if self.phase == Phase::GameOver {
                    return Ok(());
                }
                self.set_phase(Phase::Main);
            }
            Phase::Main => {
                if self.must_deploy_commander(self.active_player) {
                    return Err(GameError::CommanderMustBeDeployed);
                }
                self.set_phase(Phase::Combat);
            }
            Phase::Combat => {
                if self.must_deploy_commander(self.active_player) {
                    return Err(GameError::CommanderMustBeDeployed);
                }
                self.set_phase(Phase::End);
            }
            Phase::End => self.end_turn(self.active_player, DrawSource::Mixed)?,
            Phase::GameOver => return Err(GameError::GameFinished),
        }
        Ok(())
    }

    /// Ends the turn with the end-phase draw from the chosen deck. If that
    /// draw pushes the hand over [`MAX_HAND_SIZE`], the turn doesn't pass
    /// yet: discard down to it first, then end the turn again.
    pub fn end_turn(&mut self, player: PlayerId, draw: DrawSource) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::End])?;
        if !self.players[player].hand_discard_pending {
            match draw {
                DrawSource::Mixed => {
                    if let Some(card) = self.players[player].draw_one() {
                        self.events.push(GameEvent::CardDrawn { player, card });
                    }
                }
                DrawSource::Hero => {
                    let state = &mut self.players[player];
                    if state.hero_deck.is_empty() {
                        return Err(GameError::NothingToDraw);
                    }
                    if state.supply < self.rules.hero_draw_cost {
                        return Err(GameError::InsufficientSupply);
                    }
                    state.supply -= self.rules.hero_draw_cost;
                    let hero = state.draw_hero().expect("hero deck was checked");
                    self.events.push(GameEvent::HeroDrawn { player, hero });
                }
            }
            if self.players[player].hand.len() > self.rules.max_hand_size {
                self.players[player].hand_discard_pending = true;
                return Ok(());
            }
        }
        self.players[player].hand_discard_pending = false;
        self.start_next_turn();
        Ok(())
    }

    /// Discards a card over the [`MAX_HAND_SIZE`] limit; usable regardless
    /// of phase, since it can also be forced mid-turn by a card that draws.
    pub fn discard_excess_card(&mut self, player: PlayerId, card_id: CardId) -> Result<(), GameError> {
        self.ensure_running()?;
        if player != self.active_player {
            return Err(GameError::WrongPlayer);
        }
        if self.pending_attack.is_some() {
            return Err(GameError::AwaitingResponse);
        }
        let state = &mut self.players[player];
        if state.hand.len() <= self.rules.max_hand_size {
            return Err(GameError::HandWithinLimit);
        }
        let index = state
            .hand
            .iter()
            .position(|card| card.id == card_id)
            .ok_or(GameError::UnknownCard(card_id))?;
        let card = state.hand.remove(index);
        state.discard.push(card);
        self.events.push(GameEvent::CardDiscarded {
            player,
            card: card_id,
        });
        Ok(())
    }

    fn start_next_turn(&mut self) {
        self.evolve_heroes(self.active_player);
        if self.phase == Phase::GameOver {
            return;
        }
        let ending = self.turn;
        for hero in self.players.iter_mut().flat_map(|p| p.field.iter_mut()) {
            if hero.stunned_turn.take() == Some(ending) && hero.is_down() && !hero.sealed {
                hero.status = HeroStatus::Active;
            }
        }
        for hero in self.players.iter_mut().flat_map(|p| p.field.iter_mut()) {
            hero.modifiers
                .retain(|(_, _, last_turn)| last_turn.is_none_or(|last| last > ending));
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

    /// Summons a hero from the hand. Frontline heroes go to `slot`, or the
    /// leftmost free slot.
    pub fn summon_hero(
        &mut self,
        player: PlayerId,
        hero_id: HeroId,
        role: Role,
        slot: Option<usize>,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main])?;
        let state = &self.players[player];
        if hero_id == state.commander_id {
            return Err(GameError::CommanderNotDeployable);
        }
        let index = state
            .hero_hand
            .iter()
            .position(|hero| hero.id == hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        let definition = &state.hero_hand[index];
        if !definition.roles.contains(&role) {
            return Err(GameError::InvalidRole);
        }
        if state.zone_len(role) >= ZONE_CAPACITY {
            return Err(GameError::ZoneFull(role));
        }
        let slot = if role.is_frontline() {
            state.pick_slot(slot)?
        } else {
            0
        };
        let state = &mut self.players[player];
        let definition = state.hero_hand.remove(index);
        state
            .field
            .push(HeroInstance::new(definition, role, slot, self.turn));
        self.events.push(GameEvent::HeroSummoned {
            player,
            hero: hero_id,
            role,
        });
        self.summon_companions(player, hero_id);
        if self.players[player].returned.remove(&hero_id) {
            self.on_revived(player, hero_id);
        }
        Ok(())
    }

    /// Moves a hero to another role (and zone). This spends the hero: it
    /// can't attack or use abilities for the rest of the turn, and a hero
    /// that already acted can't change role.
    pub fn change_role(
        &mut self,
        player: PlayerId,
        hero_id: HeroId,
        role: Role,
        slot: Option<usize>,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main])?;
        let state = &self.players[player];
        let hero = state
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
        if hero.acted {
            return Err(GameError::HeroActed);
        }
        let crossing = hero.role.is_frontline() != role.is_frontline();
        if crossing && state.zone_len(role) >= ZONE_CAPACITY {
            return Err(GameError::ZoneFull(role));
        }
        let new_slot = match (role.is_frontline(), crossing, slot) {
            (false, _, _) => 0,
            (true, true, wanted) => state.pick_slot(wanted)?,
            (true, false, Some(wanted)) if wanted != hero.slot => state.pick_slot(Some(wanted))?,
            (true, false, _) => hero.slot,
        };
        let state = &mut self.players[player];
        let hero = state.hero_mut(hero_id).expect("hero was checked above");
        hero.role = role;
        hero.slot = new_slot;
        hero.role_changed = true;
        self.events.push(GameEvent::RoleChanged {
            player,
            hero: hero_id,
            role,
        });
        Ok(())
    }

    pub fn deploy_commander(&mut self, player: PlayerId, slot: Option<usize>) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main, Phase::Combat])?;
        if !self.must_deploy_commander(player) {
            return Err(GameError::CommanderNotDeployable);
        }
        let slot = self.players[player].pick_slot(slot)?;
        self.place_commander(player, slot);
        Ok(())
    }

    /// Puts the waiting commander on the frontline at `slot`, the
    /// player's choice. Deployment costs no supply, so it's never blocked.
    fn place_commander(&mut self, player: PlayerId, slot: usize) {
        let state = &mut self.players[player];
        let Some(definition) = state.commander.take() else {
            return;
        };
        let role = definition.first_frontline_role().unwrap_or(Role::Defender);
        let id = definition.id;
        state
            .field
            .push(HeroInstance::new(definition, role, slot, self.turn));
        self.events.push(GameEvent::CommanderDeployed { player });
        self.summon_companions(player, id);
    }

    /// Whether the player's frontline is empty and the commander has to
    /// come out: nothing else can be summoned (rulebook §12), or the player
    /// has had their grace turns. The support zone is irrelevant here.
    pub fn must_deploy_commander(&self, player: PlayerId) -> bool {
        let Some(state) = self.players.get(player) else {
            return false;
        };
        state.commander.is_some()
            && state.frontline_count() == 0
            && (!state.can_summon_any() || state.turns_taken > self.rules.commander_grace_turns)
    }

    /// Specials listed in a `summon_with` trait enter alongside the hero.
    fn summon_companions(&mut self, player: PlayerId, hero_id: HeroId) {
        let Some(companions) = self.players[player].hero(hero_id).map(|hero| {
            hero.definition
                .traits
                .iter()
                .filter_map(|t| match t {
                    HeroTrait::SummonWith { heroes } => Some(heroes.clone()),
                    _ => None,
                })
                .flatten()
                .collect::<Vec<_>>()
        }) else {
            return;
        };
        for companion in companions {
            let state = &mut self.players[player];
            let Some(definition) = state.special_reserve.get(&companion) else {
                continue;
            };
            let placement = match (definition.first_frontline_role(), state.free_slot()) {
                (Some(role), Some(slot)) => Some((role, slot)),
                _ if definition.roles.contains(&Role::Support)
                    && state.zone_len(Role::Support) < ZONE_CAPACITY =>
                {
                    Some((Role::Support, 0))
                }
                _ => None,
            };
            let Some((role, slot)) = placement else {
                continue;
            };
            let definition = state
                .special_reserve
                .remove(&companion)
                .expect("companion was checked");
            state
                .field
                .push(HeroInstance::new(definition, role, slot, self.turn));
            self.events.push(GameEvent::HeroSummoned {
                player,
                hero: companion,
                role,
            });
        }
    }

    pub fn attack(
        &mut self,
        player: PlayerId,
        attacker_id: HeroId,
        target_id: HeroId,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Combat])?;
        self.check_attack(player, attacker_id, target_id, false)?;
        let hero = self.players[player]
            .hero_mut(attacker_id)
            .expect("attacker was checked");
        hero.attacked = true;
        hero.acted = true;
        self.declare_attack(PendingAttack {
            player,
            attacker: attacker_id,
            target: target_id,
            spec: AttackSpec::default(),
            taunted: false,
        })
    }

    /// Whether `attacker_id` may attack `target_id` right now.
    fn check_attack(
        &self,
        player: PlayerId,
        attacker_id: HeroId,
        target_id: HeroId,
        reaches_support: bool,
    ) -> Result<(), GameError> {
        let attacker = self.players[player]
            .hero(attacker_id)
            .ok_or(GameError::UnknownHero(attacker_id))?;
        if !attacker.can_attack(self.turn) || self.attacks_locked() {
            return Err(GameError::CannotAttack);
        }
        let duel_partners: Vec<HeroId> = self.duel_partners(attacker_id).collect();
        if !duel_partners.is_empty() && !duel_partners.contains(&target_id) {
            return Err(GameError::InvalidTarget);
        }
        let reaches = reaches_support
            || attacker
                .definition
                .has_trait(|t| matches!(t, HeroTrait::ReachesSupport));
        let enemy = &self.players[1 - player];
        let target = enemy.hero(target_id).ok_or(GameError::InvalidTarget)?;
        if target.status == HeroStatus::Purged || target.protected_turn == Some(self.turn) {
            return Err(GameError::InvalidTarget);
        }
        let guardian = |hero: &HeroInstance| {
            hero.status == HeroStatus::Active
                && hero.role.is_frontline()
                && hero
                    .definition
                    .has_trait(|t| matches!(t, HeroTrait::Guardian))
        };
        if enemy.field.iter().any(guardian) && !guardian(target) {
            return Err(GameError::InvalidTarget);
        }
        // The support zone is out of reach while the frontline is held.
        if !target.role.is_frontline() && enemy.frontline_count() > 0 && !reaches {
            return Err(GameError::InvalidTarget);
        }
        Ok(())
    }

    /// Announces an attack. If the defender has a way to answer it (taunt,
    /// reaction card), the game waits for them; otherwise it lands now.
    fn declare_attack(&mut self, attack: PendingAttack) -> Result<(), GameError> {
        self.events.push(GameEvent::AttackDeclared {
            player: attack.player,
            attacker: attack.attacker,
            target: attack.target,
        });
        self.pending_attack = Some(attack);
        self.continue_response()
    }

    /// After a response: drops a cancelled attack, and lands the attack once
    /// the defender has nothing left to answer with.
    fn continue_response(&mut self) -> Result<(), GameError> {
        let Some(attack) = self.pending_attack else {
            return Ok(());
        };
        let target_protected = self.players[1 - attack.player]
            .hero(attack.target)
            .is_none_or(|target| target.protected_turn == Some(self.turn));
        if self.attacks_locked() || target_protected {
            self.cancel_pending_attack();
            return Ok(());
        }
        if self.response_options().is_empty() {
            self.pending_attack = None;
            self.finish_attack(attack)?;
        }
        Ok(())
    }

    fn cancel_pending_attack(&mut self) {
        let Some(attack) = self.pending_attack.take() else {
            return;
        };
        self.events.push(GameEvent::AttackCancelled {
            player: 1 - attack.player,
            target: attack.target,
        });
        self.after_attack(&attack);
    }

    /// The strength a pending attack lands with.
    fn strike_strength(&self, attack: &PendingAttack, attacker: &HeroInstance) -> u16 {
        let mut strength = self.attack_of(attack.player, attacker) + attack.spec.bonus as u16;
        if !attack.spec.ability && attacker.fresh && attacker.status == HeroStatus::Active {
            for t in &attacker.definition.traits {
                if let HeroTrait::FirstStrike { attack } = t {
                    strength += (*attack).max(0) as u16;
                }
            }
        }
        strength
    }

    fn after_attack(&mut self, attack: &PendingAttack) {
        if !attack.spec.ability
            && let Some(hero) = self.players[attack.player].hero_mut(attack.attacker)
        {
            hero.fresh = false;
        }
        if attack.spec.discard_equipment
            && let Some(hero) = self.players[attack.player].hero_mut(attack.attacker)
        {
            hero.equipment = None;
        }
    }

    /// The defender declines to respond; the attack lands.
    pub fn pass_response(&mut self, player: PlayerId) -> Result<(), GameError> {
        let attack = self.ensure_response(player)?;
        self.pending_attack = None;
        self.finish_attack(attack)
    }

    /// A defender pulls the pending attack onto itself. Its taunt arrow must
    /// point at the attacked neighbour, and it taunts once per round.
    pub fn taunt(&mut self, player: PlayerId, hero_id: HeroId) -> Result<(), GameError> {
        let attack = self.ensure_response(player)?;
        if !self.can_taunt(&attack, hero_id) {
            return Err(GameError::CannotTaunt);
        }
        self.players[player]
            .hero_mut(hero_id)
            .expect("taunter was checked")
            .taunted = true;
        if let Some(pending) = self.pending_attack.as_mut() {
            pending.target = hero_id;
            pending.taunted = true;
        }
        self.events.push(GameEvent::Taunted {
            player,
            hero: hero_id,
            from: attack.target,
        });
        self.continue_response()
    }

    fn can_taunt(&self, attack: &PendingAttack, hero_id: HeroId) -> bool {
        if attack.taunted || hero_id == attack.target {
            return false;
        }
        let state = &self.players[1 - attack.player];
        let (Some(target), Some(hero)) = (state.hero(attack.target), state.hero(hero_id)) else {
            return false;
        };
        let Some(direction) = hero.definition.taunt else {
            return false;
        };
        if !target.role.is_frontline()
            || hero.role != Role::Defender
            || hero.status != HeroStatus::Active
            || hero.taunted
        {
            return false;
        }
        // Slots grow to the right: a defender just right of the target
        // needs a left arrow, and vice versa.
        (hero.slot == target.slot + 1 && direction.covers_left())
            || (hero.slot + 1 == target.slot && direction.covers_right())
    }

    fn ensure_response(&self, player: PlayerId) -> Result<PendingAttack, GameError> {
        self.ensure_running()?;
        let attack = self.pending_attack.ok_or(GameError::NoPendingAttack)?;
        if player != 1 - attack.player {
            return Err(GameError::WrongPlayer);
        }
        Ok(attack)
    }

    /// Every way the defender can answer the pending attack, one action per
    /// taunting hero and per distinct reaction card. Declining
    /// ([`Action::PassResponse`]) is always possible and not listed.
    pub fn response_options(&self) -> Vec<Action> {
        let Some(attack) = self.pending_attack else {
            return Vec::new();
        };
        let defender = 1 - attack.player;
        let state = &self.players[defender];
        let own: Vec<HeroId> = state.field.iter().map(HeroInstance::id).collect();
        let mut options: Vec<Action> = own
            .iter()
            .copied()
            .filter(|&hero| self.can_taunt(&attack, hero))
            .map(|hero| Action::Taunt { hero })
            .collect();
        let mut seen = HashSet::new();
        for card in state.hand.iter().filter(|card| card.is_reaction()) {
            if seen.contains(&card.catalog_id) {
                continue;
            }
            let candidates: Vec<Action> = match card.kind {
                MixedCardKind::Ability { .. } => own
                    .iter()
                    .map(|&source| Action::PlayAbility {
                        card: card.id,
                        source,
                        target: None,
                        second_target: None,
                    })
                    .collect(),
                // Prefer aiming items at the attacked hero.
                MixedCardKind::Item { .. } => std::iter::once(Some(attack.target))
                    .chain(std::iter::once(None))
                    .chain(own.iter().copied().map(Some))
                    .map(|target| Action::PlayItem {
                        card: card.id,
                        target,
                        second_target: None,
                    })
                    .collect(),
                MixedCardKind::Equipment { .. } => Vec::new(),
            };
            if let Some(action) = candidates
                .into_iter()
                .find(|&action| self.can_perform(defender, action))
            {
                seen.insert(card.catalog_id);
                options.push(action);
            }
        }
        options
    }

    /// Lands an attack on its target, then on any extra targets.
    fn finish_attack(&mut self, attack: PendingAttack) -> Result<(), GameError> {
        let PendingAttack {
            player,
            attacker,
            target,
            spec,
            ..
        } = attack;
        let defender = 1 - player;
        let Some(attacker_hero) = self.players[player].hero(attacker) else {
            return Ok(());
        };
        let strength = self.strike_strength(&attack, attacker_hero);
        let allow_reactions = !(spec.unblockable || attacker_hero.definition.is_unavoidable());
        let splash = self.splash_targets(defender, target, &spec);
        self.resolve_hit(player, attacker, target, strength, spec, allow_reactions)?;
        for extra in splash {
            if self.phase == Phase::GameOver {
                break;
            }
            let hittable = self.players[defender].hero(extra).is_some_and(|hero| {
                hero.status != HeroStatus::Purged && hero.protected_turn != Some(self.turn)
            });
            if hittable {
                self.resolve_hit(player, attacker, extra, strength, spec, allow_reactions)?;
            }
        }
        self.after_attack(&attack);
        Ok(())
    }

    fn splash_targets(&self, defender: PlayerId, target: HeroId, spec: &AttackSpec) -> Vec<HeroId> {
        let state = &self.players[defender];
        if spec.all_targets {
            return state
                .field
                .iter()
                .filter(|hero| hero.id() != target && hero.status != HeroStatus::Purged)
                .map(HeroInstance::id)
                .collect();
        }
        match state.hero(target) {
            Some(hero) if spec.extra_targets > 0 && hero.role.is_frontline() => {
                self.nearest_frontline(defender, hero.slot, target, spec.extra_targets as usize)
            }
            _ => Vec::new(),
        }
    }

    /// Up to `count` frontline heroes closest to `around`, nearest first
    /// (left wins a tie).
    fn nearest_frontline(
        &self,
        player: PlayerId,
        around: usize,
        exclude: HeroId,
        count: usize,
    ) -> Vec<HeroId> {
        let mut heroes: Vec<(usize, usize, HeroId)> = self.players[player]
            .frontline()
            .filter(|hero| hero.id() != exclude && hero.status != HeroStatus::Purged)
            .map(|hero| (hero.slot.abs_diff(around), hero.slot, hero.id()))
            .collect();
        heroes.sort_unstable();
        heroes.into_iter().take(count).map(|(_, _, id)| id).collect()
    }

    /// One hit of an attack: more strength than defense downs the target,
    /// equal downs both until their next preparation, a downed target is
    /// purged.
    fn resolve_hit(
        &mut self,
        player: PlayerId,
        attacker_id: HeroId,
        target_id: HeroId,
        strength: u16,
        spec: AttackSpec,
        allow_reactions: bool,
    ) -> Result<(), GameError> {
        let opponent = 1 - player;
        let purge = spec.purge;
        let Some(target) = self.players[opponent].hero(target_id) else {
            return Ok(());
        };
        let status = target.status;
        self.events.push(GameEvent::Attack {
            player,
            attacker: attacker_id,
            target: target_id,
            strength,
        });
        if status == HeroStatus::Active
            && allow_reactions
            && self.react_to_attack(opponent, target_id, attacker_id)?
        {
            return Ok(());
        }
        let attacker = self.players[player].hero(attacker_id);
        let wins_ties = attacker.is_some_and(|hero| {
            hero.definition
                .has_trait(|t| matches!(t, HeroTrait::WinsTies))
        });
        let mut weakenings: Vec<(u32, i32)> = attacker
            .into_iter()
            .flat_map(|hero| {
                hero.definition.traits.iter().filter_map(move |t| match t {
                    HeroTrait::WeakenTarget { defense } => Some((hero.id(), *defense as i32)),
                    _ => None,
                })
            })
            .collect();
        if spec.weaken > 0 {
            weakenings.push((spec.source_card, spec.weaken as i32));
        }
        if status == HeroStatus::Active {
            self.weaken(opponent, target_id, &weakenings);
        }
        let defense = self.players[opponent].hero(target_id).map_or(0, |target| {
            let versus: i16 = target
                .definition
                .traits
                .iter()
                .map(|t| match t {
                    HeroTrait::DefenseVsNormal { amount } if !spec.ability => *amount as i16,
                    HeroTrait::DefenseVsAbility { amount } if spec.ability => *amount as i16,
                    _ => 0,
                })
                .sum();
            self.defense_of(opponent, target)
                .saturating_add_signed(versus)
        });
        match status {
            HeroStatus::Down | HeroStatus::DownUntilPreparation => {
                self.purge_hero(opponent, target_id)?;
                self.credit_defeat(player, Some(attacker_id), true);
            }
            HeroStatus::Purged => {}
            HeroStatus::Active if strength > defense => {
                if purge {
                    self.purge_hero(opponent, target_id)?;
                } else {
                    self.set_hero_down(opponent, target_id, HeroStatus::Down)?;
                }
                self.credit_defeat(player, Some(attacker_id), purge);
            }
            HeroStatus::Active if strength == defense => {
                self.set_hero_down(opponent, target_id, HeroStatus::DownUntilPreparation)?;
                if !wins_ties {
                    self.set_hero_down(player, attacker_id, HeroStatus::DownUntilPreparation)?;
                }
            }
            HeroStatus::Active => {}
        }
        Ok(())
    }

    /// The victor's hero downed or purged an enemy: growth traits on the
    /// attacker, and the commander's bounty for a purge.
    fn credit_defeat(&mut self, victor: PlayerId, attacker: Option<HeroId>, purged: bool) {
        if self.phase == Phase::GameOver {
            return;
        }
        if purged
            && let Some(hero) = attacker.and_then(|id| self.players[victor].hero_mut(id))
            && hero.status == HeroStatus::Active
        {
            let growth: Vec<(i8, i8)> = hero
                .definition
                .traits
                .iter()
                .filter_map(|t| match t {
                    HeroTrait::GrowthOnKill { attack, defense } => Some((*attack, *defense)),
                    _ => None,
                })
                .collect();
            for (attack, defense) in growth {
                hero.modifiers.push((Stat::Attack, attack as i32, None));
                hero.modifiers.push((Stat::Defense, defense as i32, None));
            }
        }
        if purged {
            let state = &self.players[victor];
            let bounty: u16 = state.commander_abilities().map_or(0, |commander| {
                commander
                    .traits
                    .iter()
                    .map(|t| match t {
                        HeroTrait::KillBounty { supply } => *supply as u16,
                        _ => 0,
                    })
                    .sum()
            });
            self.players[victor].supply += bounty;
        }
    }

    /// A named hero on `player`'s side just went Down or was purged: grow
    /// the attack of any ally whose `GrowthOnAllyDown` trait names it.
    fn apply_ally_down_growth(&mut self, player: PlayerId, downed_id: HeroId, downed_name: &str) {
        for hero in self.players[player]
            .field
            .iter_mut()
            .filter(|hero| hero.id() != downed_id)
        {
            let mut growth = 0i32;
            for t in &hero.definition.traits {
                if let HeroTrait::GrowthOnAllyDown { names, attack, max } = t
                    && names.iter().any(|name| name == downed_name)
                {
                    let mut gain = *attack as i32;
                    if let Some(max) = max {
                        gain = gain.min(*max as i32 - hero.ally_down_gain - growth).max(0);
                    }
                    growth += gain;
                }
            }
            if growth != 0 {
                hero.ally_down_gain += growth;
                hero.modifiers.push((Stat::Attack, growth, None));
            }
        }
    }

    /// Attack and defense bonuses from traits that look at the table.
    fn trait_bonus(&self, player: PlayerId, hero: &HeroInstance) -> (i16, i16) {
        if hero.status != HeroStatus::Active {
            return (0, 0);
        }
        let state = &self.players[player];
        let enemy = &self.players[1 - player];
        let (mut attack, mut defense) = (0i16, 0i16);
        for t in &hero.definition.traits {
            match t {
                HeroTrait::AloneDefense { amount }
                    if hero.role.is_frontline() && state.frontline_count() == 1 =>
                {
                    defense += *amount as i16;
                }
                HeroTrait::WithAlliesAttack { names, amount }
                    if state
                        .field
                        .iter()
                        .any(|ally| ally.id() != hero.id() && names.contains(&ally.definition.name)) =>
                {
                    attack += *amount as i16;
                }
                HeroTrait::WithAlliesDefense { names, amount }
                    if state
                        .field
                        .iter()
                        .any(|ally| ally.id() != hero.id() && names.contains(&ally.definition.name)) =>
                {
                    defense += *amount as i16;
                }
                HeroTrait::PerEnemyFrontline {
                    attack: per_attack,
                    defense: per_defense,
                    min,
                } => {
                    let count = enemy.frontline_count() as i16;
                    if count >= *min as i16 {
                        attack += *per_attack as i16 * count;
                        defense += *per_defense as i16 * count;
                    }
                }
                HeroTrait::PerOtherRaceAttack { race, amount, max } => {
                    let others = self.other_allies(player, hero.id(), race) as i16;
                    attack += (*amount as i16 * others).min(*max as i16);
                }
                HeroTrait::ReviveGrowth {
                    attack: per_attack,
                    defense: per_defense,
                    times,
                } => {
                    let revived = state.revivals.get(&hero.id()).copied().unwrap_or(0);
                    let counted = revived.min(*times) as i16;
                    attack += *per_attack as i16 * counted;
                    defense += *per_defense as i16 * counted;
                }
                _ => {}
            }
        }
        for ally in state
            .field
            .iter()
            .filter(|ally| ally.status == HeroStatus::Active)
        {
            for t in &ally.definition.traits {
                match t {
                    HeroTrait::RaceAttackAura { race, amount } if hero.definition.race == *race => {
                        attack += *amount as i16;
                    }
                    HeroTrait::ClassDefenseAura { class, amount } if hero.definition.class == *class => {
                        defense += *amount as i16;
                    }
                    HeroTrait::OthersDefenseAura { race, amount }
                        if ally.id() != hero.id() && hero.definition.race == *race =>
                    {
                        defense += *amount as i16;
                    }
                    _ => {}
                }
            }
        }
        (attack, defense)
    }

    /// Active friendly heroes of `race`, not counting `except`.
    fn other_allies(&self, player: PlayerId, except: HeroId, race: &str) -> usize {
        self.players[player]
            .field
            .iter()
            .filter(|ally| {
                ally.id() != except
                    && ally.status == HeroStatus::Active
                    && ally.definition.race == race
            })
            .count()
    }

    /// Lowers a hero's defense until the attacker's next preparation, once
    /// per source.
    fn weaken(&mut self, player: PlayerId, hero_id: HeroId, sources: &[(u32, i32)]) {
        let turn = self.turn;
        let Some(hero) = self.players[player].hero_mut(hero_id) else {
            return;
        };
        for &(source, amount) in sources {
            let active = hero
                .weakened
                .iter()
                .any(|&(by, last)| by == source && last >= turn);
            if !active {
                hero.weakened.push((source, turn + 1));
                hero.modifiers.push((Stat::Defense, -amount, Some(turn + 1)));
            }
        }
    }

    /// Effects of a hero coming back: from the Purgatórium or from Down.
    fn on_revived(&mut self, player: PlayerId, hero_id: HeroId) {
        let turn = self.turn;
        // "Until the owner's next preparation".
        let last = if self.active_player == player { turn + 1 } else { turn };
        let state = &mut self.players[player];
        let count = state.revivals.entry(hero_id).or_insert(0);
        *count = count.saturating_add(1);
        let Some(hero) = state.hero_mut(hero_id) else {
            return;
        };
        hero.fresh = true;
        let defense: i32 = hero
            .definition
            .traits
            .iter()
            .map(|t| match t {
                HeroTrait::ReviveDefense { amount } => *amount as i32,
                _ => 0,
            })
            .sum();
        if defense != 0 {
            hero.modifiers.push((Stat::Defense, defense, Some(last)));
        }
    }

    /// Turns the owner's heroes with a next form into it, one step each.
    fn evolve_heroes(&mut self, player: PlayerId) {
        let due: Vec<(HeroId, HeroId, Role)> = self.players[player]
            .field
            .iter()
            .filter(|hero| hero.status == HeroStatus::Active)
            .filter_map(|hero| {
                hero.definition.traits.iter().find_map(|t| match t {
                    HeroTrait::EvolvesAtTurnEnd { into } => Some((hero.id(), *into, hero.role)),
                    _ => None,
                })
            })
            .collect();
        for (from, into, role) in due {
            if self.players[player].special_reserve.contains_key(&into) {
                // Same zone as before, so there is always room.
                let _ = self.summon_special(player, into, role, from);
            }
        }
    }

    fn attack_of(&self, player: PlayerId, hero: &HeroInstance) -> u16 {
        if hero.status != HeroStatus::Active {
            return 0;
        }
        let (bonus, _) = self.trait_bonus(player, hero);
        (hero.attack() as i16 + bonus).max(0) as u16
    }

    fn defense_of(&self, player: PlayerId, hero: &HeroInstance) -> u16 {
        if hero.status != HeroStatus::Active {
            return 0;
        }
        let (_, bonus) = self.trait_bonus(player, hero);
        (hero.defense() as i16 + bonus).max(0) as u16
    }

    pub fn play_ability(
        &mut self,
        player: PlayerId,
        card_id: CardId,
        source_id: HeroId,
        target_id: Option<HeroId>,
        second_target_id: Option<HeroId>,
    ) -> Result<(), GameError> {
        let card = self
            .players
            .get(player)
            .ok_or(GameError::WrongPlayer)?
            .hand
            .iter()
            .find(|card| card.id == card_id)
            .cloned()
            .ok_or(GameError::UnknownCard(card_id))?;
        let MixedCardKind::Ability {
            genome_cost,
            effect,
            heroes,
        } = card.kind
        else {
            return Err(GameError::InvalidCardType);
        };
        let reaction = effect.is_reaction();
        if reaction {
            self.ensure_response(player)?;
        } else {
            self.ensure_action(player, &[Phase::Main, Phase::Combat])?;
        }
        if !heroes.is_empty() && !heroes.contains(&source_id) {
            return Err(GameError::WrongHero);
        }
        let state = &self.players[player];
        let source = state
            .hero(source_id)
            .ok_or(GameError::UnknownHero(source_id))?;
        if source.status != HeroStatus::Active {
            return Err(GameError::HeroUnavailable);
        }
        // A role change spends the hero for its own turn; reactions happen
        // on the opponent's turn.
        if !reaction && source.role_changed {
            return Err(GameError::HeroActed);
        }
        if source.genome < genome_cost {
            return Err(GameError::InsufficientGenome);
        }
        let enemy = &self.players[1 - player];
        match &effect {
            AbilityEffect::Attack {
                reaches_support, ..
            } => {
                if self.phase != Phase::Combat {
                    return Err(GameError::CannotAttack);
                }
                let target = target_id.ok_or(GameError::InvalidTarget)?;
                self.check_attack(player, source_id, target, *reaches_support)?;
            }
            AbilityEffect::RestoreGenome { .. } => {
                let target = target_id.unwrap_or(source_id);
                let hero = state.hero(target).ok_or(GameError::UnknownHero(target))?;
                if hero.status != HeroStatus::Active {
                    return Err(GameError::HeroUnavailable);
                }
            }
            AbilityEffect::RecoverHero => {
                if source.role != Role::Support {
                    return Err(GameError::NeedsSupport);
                }
                let target = target_id.ok_or(GameError::InvalidTarget)?;
                let hero = state.hero(target).ok_or(GameError::UnknownHero(target))?;
                if !hero.is_down() || hero.sealed {
                    return Err(GameError::HeroUnavailable);
                }
            }
            AbilityEffect::SummonSpecial { hero, role } => {
                let definition = state
                    .special_reserve
                    .get(hero)
                    .ok_or(GameError::UnknownHero(*hero))?;
                if !definition.roles.contains(role) {
                    return Err(GameError::InvalidRole);
                }
                // The activating hero is replaced by the special form it
                // summons, freeing its own zone slot in the process.
                let frees_the_zone = source.role.is_frontline() == role.is_frontline();
                let effective_len = state.zone_len(*role) - frees_the_zone as usize;
                if effective_len >= ZONE_CAPACITY {
                    return Err(GameError::ZoneFull(*role));
                }
            }
            AbilityEffect::Block { self_only } => {
                let attack = self.pending_attack.expect("response was checked");
                let unavoidable = attack.spec.unblockable
                    || enemy
                        .hero(attack.attacker)
                        .is_some_and(|hero| hero.definition.is_unavoidable());
                if unavoidable {
                    return Err(GameError::Unblockable);
                }
                if *self_only && attack.target != source_id {
                    return Err(GameError::InvalidTarget);
                }
            }
            AbilityEffect::Disable { .. } | AbilityEffect::Seal => {
                let target = target_id.ok_or(GameError::InvalidTarget)?;
                let hero = enemy.hero(target).ok_or(GameError::InvalidTarget)?;
                if hero.status == HeroStatus::Purged {
                    return Err(GameError::InvalidTarget);
                }
            }
            AbilityEffect::ResurrectHero => {
                if !state
                    .purgatory
                    .iter()
                    .any(|hero| can_return(hero, state.commander_id))
                {
                    return Err(GameError::InvalidTarget);
                }
            }
            AbilityEffect::Sacrifice { race, count } => {
                let chosen: Vec<HeroId> = [target_id, second_target_id].into_iter().flatten().collect();
                let mut unique = chosen.clone();
                unique.sort_unstable();
                unique.dedup();
                if chosen.len() != *count as usize || unique.len() != chosen.len() || *count > 2 {
                    return Err(GameError::InvalidTarget);
                }
                for &id in &chosen {
                    if id == source_id {
                        return Err(GameError::InvalidTarget);
                    }
                    let hero = state.hero(id).ok_or(GameError::UnknownHero(id))?;
                    if hero.status != HeroStatus::Active
                        || !hero.role.is_frontline()
                        || hero.definition.race != *race
                    {
                        return Err(GameError::InvalidTarget);
                    }
                }
            }
            AbilityEffect::Fortify { .. } => {
                let attack = self.pending_attack.expect("response was checked");
                if attack.target != source_id {
                    return Err(GameError::InvalidTarget);
                }
            }
            AbilityEffect::ShieldHeart => {
                let attack = self.pending_attack.expect("response was checked");
                let heart = state.hero(attack.target).is_some_and(|hero| {
                    hero.definition
                        .has_trait(|t| matches!(t, HeroTrait::AmberHeart { .. }))
                });
                if !heart {
                    return Err(GameError::InvalidTarget);
                }
                if attack.spec.unblockable
                    || enemy
                        .hero(attack.attacker)
                        .is_some_and(|hero| hero.definition.is_unavoidable())
                {
                    return Err(GameError::Unblockable);
                }
            }
            AbilityEffect::GenerateSupply { .. }
            | AbilityEffect::Buff { .. }
            | AbilityEffect::Manual => {}
        }

        let state = &mut self.players[player];
        let source = state.hero_mut(source_id).expect("source was checked");
        source.genome -= genome_cost;
        if !reaction {
            source.acted = true;
        }
        let index = state
            .hand
            .iter()
            .position(|card| card.id == card_id)
            .expect("card was checked");
        let card = state.hand.remove(index);
        let catalog_id = card.catalog_id;
        state.discard.push(card);
        self.events.push(GameEvent::CardPlayed {
            player,
            card: card_id,
        });
        match effect {
            AbilityEffect::Attack { ref per_ally, .. } => {
                let mut spec = AttackSpec::from_effect(&effect).expect("effect is an attack");
                spec.source_card = catalog_id;
                if let Some(scaling) = per_ally {
                    let others = self.other_allies(player, source_id, &scaling.race);
                    let extra = (scaling.amount as usize * others).min(scaling.max as usize);
                    spec.bonus = spec.bonus.saturating_add(extra as u8);
                }
                let source = self.players[player]
                    .hero_mut(source_id)
                    .expect("source was checked");
                source.attacked = true;
                source.genome_attack_used = true;
                self.declare_attack(PendingAttack {
                    player,
                    attacker: source_id,
                    target: target_id.expect("attack target was checked"),
                    spec,
                    taunted: false,
                })?;
            }
            AbilityEffect::RestoreGenome { amount } => {
                self.restore_genome(player, target_id.unwrap_or(source_id), amount)?;
            }
            AbilityEffect::GenerateSupply { amount } => {
                self.players[player].supply += amount as u16;
            }
            AbilityEffect::RecoverHero => {
                self.recover_hero(player, target_id.expect("target was checked"))?;
            }
            AbilityEffect::SummonSpecial { hero, role } => {
                self.summon_special(player, hero, role, source_id)?;
            }
            AbilityEffect::Block { .. } => {
                let attack = self.pending_attack.expect("response was checked");
                self.events.push(GameEvent::AttackDodged {
                    player,
                    hero: attack.target,
                    attacker: attack.attacker,
                });
                self.cancel_pending_attack();
            }
            AbilityEffect::Disable {
                permanent,
                extra_targets,
            } => {
                let enemy = 1 - player;
                let target = target_id.expect("target was checked");
                let until = if permanent { u32::MAX } else { self.turn + 1 };
                let mut targets = vec![target];
                if let Some(slot) = self.hero_slot(enemy, target) {
                    targets.extend(self.nearest_frontline(enemy, slot, target, extra_targets as usize));
                }
                for id in targets {
                    if let Some(hero) = self.players[enemy].hero_mut(id) {
                        hero.disabled_until = Some(hero.disabled_until.map_or(until, |old| old.max(until)));
                    }
                }
            }
            AbilityEffect::Seal => {
                let enemy = 1 - player;
                let target = target_id.expect("target was checked");
                let hero = self.players[enemy].hero_mut(target).expect("target was checked");
                hero.sealed = true;
                if hero.status == HeroStatus::Active {
                    self.set_hero_down(enemy, target, HeroStatus::Down)?;
                } else {
                    hero.status = HeroStatus::Down;
                }
            }
            AbilityEffect::Buff { attack, defense } => {
                let turn = self.turn;
                let source = self.players[player]
                    .hero_mut(source_id)
                    .expect("source was checked");
                source.modifiers.push((Stat::Attack, attack as i32, Some(turn)));
                source.modifiers.push((Stat::Defense, defense as i32, Some(turn)));
            }
            AbilityEffect::ResurrectHero => {
                let state = &mut self.players[player];
                let commander = state.commander_id;
                let index = state
                    .purgatory
                    .iter()
                    .rposition(|hero| can_return(hero, commander))
                    .expect("purgatory was checked");
                let hero = state.purgatory.remove(index);
                let id = hero.id;
                state.hero_hand.push(hero);
                state.returned.insert(id);
                self.events.push(GameEvent::HeroReturned { player, hero: id });
            }
            AbilityEffect::Sacrifice { .. } => {
                let chosen: Vec<HeroId> = [target_id, second_target_id].into_iter().flatten().collect();
                let mut attack_gain = 0i32;
                let mut defense_gain = 0i32;
                for &id in &chosen {
                    let hero = self.players[player].hero(id).expect("target was checked");
                    attack_gain += hero.attack() as i32;
                    defense_gain += hero.defense() as i32;
                }
                for id in chosen {
                    self.purge_hero(player, id)?;
                }
                if let Some(source) = self.players[player].hero_mut(source_id) {
                    source.modifiers.push((Stat::Attack, attack_gain, None));
                    source.modifiers.push((Stat::Defense, defense_gain, None));
                }
            }
            AbilityEffect::Fortify { defense } => {
                let turn = self.turn;
                let source = self.players[player]
                    .hero_mut(source_id)
                    .expect("source was checked");
                source.modifiers.push((Stat::Defense, defense as i32, Some(turn)));
                self.continue_response()?;
            }
            AbilityEffect::ShieldHeart => {
                let target = self.pending_attack.expect("response was checked").target;
                let turn = self.turn;
                if let Some(heart) = self.players[player].hero_mut(target) {
                    heart.protected_turn = Some(turn);
                }
                self.continue_response()?;
            }
            AbilityEffect::Manual => {}
        }
        Ok(())
    }

    /// Puts a special hero onto the field in place of `source_id`: the
    /// activating hero always transforms into the special form its card
    /// summons, taking over its slot when the new form stays on the same
    /// kind of zone. The replaced hero is sent to the Purgatórium; if it
    /// was the commander, the commander identity carries over to the new
    /// form first, so the transformation is never mistaken for a loss.
    fn summon_special(
        &mut self,
        player: PlayerId,
        hero: HeroId,
        role: Role,
        source_id: HeroId,
    ) -> Result<(), GameError> {
        let (old_role, old_slot) = {
            let state = &self.players[player];
            let source = state.hero(source_id).ok_or(GameError::UnknownHero(source_id))?;
            (source.role, source.slot)
        };
        let slot = if role.is_frontline() {
            if old_role.is_frontline() {
                old_slot
            } else {
                self.players[player].pick_slot(None)?
            }
        } else {
            0
        };
        let definition = self.players[player]
            .special_reserve
            .remove(&hero)
            .ok_or(GameError::UnknownHero(hero))?;
        if self.players[player].commander_id == source_id {
            self.players[player].commander_id = hero;
        }
        self.purge_hero(player, source_id)?;
        self.players[player]
            .field
            .push(HeroInstance::new(definition, role, slot, self.turn));
        self.events
            .push(GameEvent::HeroSummoned { player, hero, role });
        self.summon_companions(player, hero);
        Ok(())
    }

    /// Plays an item. Items cost nothing. Reaction items can also be played
    /// by the defender in answer to an attack.
    pub fn play_item(
        &mut self,
        player: PlayerId,
        card_id: CardId,
        target_id: Option<HeroId>,
        second_target_id: Option<HeroId>,
    ) -> Result<(), GameError> {
        let card = self
            .players
            .get(player)
            .ok_or(GameError::WrongPlayer)?
            .hand
            .iter()
            .find(|card| card.id == card_id)
            .cloned()
            .ok_or(GameError::UnknownCard(card_id))?;
        let MixedCardKind::Item { effect, reaction } = card.kind else {
            return Err(GameError::InvalidCardType);
        };
        let responding = self.pending_attack.is_some();
        if responding {
            if !reaction {
                return Err(GameError::AwaitingResponse);
            }
            self.ensure_response(player)?;
        } else {
            self.ensure_action(player, &[Phase::Main])?;
        }
        let state = &self.players[player];
        let own_target = || {
            let target = target_id.ok_or(GameError::InvalidTarget)?;
            state.hero(target).ok_or(GameError::UnknownHero(target))
        };
        match &effect {
            ItemEffect::RestoreGenome { .. } => {
                if own_target()?.status != HeroStatus::Active {
                    return Err(GameError::HeroUnavailable);
                }
            }
            ItemEffect::RecoverHero => {
                let hero = own_target()?;
                if !hero.is_down() || hero.sealed {
                    return Err(GameError::HeroUnavailable);
                }
            }
            ItemEffect::Protect { .. } => {
                if !own_target()?.role.is_frontline() {
                    return Err(GameError::InvalidTarget);
                }
            }
            ItemEffect::SearchHero { cost } => {
                let hero = target_id.ok_or(GameError::InvalidTarget)?;
                if !state.hero_deck.iter().any(|definition| definition.id == hero) {
                    return Err(GameError::UnknownHero(hero));
                }
                if state.supply < *cost as u16 {
                    return Err(GameError::InsufficientSupply);
                }
            }
            ItemEffect::Reinforce { cost, margin } => {
                let enemy_front = self.players[1 - player].frontline_count();
                if enemy_front < state.frontline_count() + *margin as usize {
                    return Err(GameError::InvalidTarget);
                }
                if state.supply < *cost as u16 {
                    return Err(GameError::InsufficientSupply);
                }
                if state.free_slot().is_none() {
                    return Err(GameError::ZoneFull(Role::Attacker));
                }
                if !state
                    .hero_deck
                    .iter()
                    .any(|hero| hero.first_frontline_role().is_some())
                {
                    return Err(GameError::NothingToDraw);
                }
            }
            ItemEffect::Duel => {
                if own_target()?.status != HeroStatus::Active {
                    return Err(GameError::HeroUnavailable);
                }
                let enemy_target = second_target_id.ok_or(GameError::InvalidTarget)?;
                let enemy_hero = self.players[1 - player]
                    .hero(enemy_target)
                    .ok_or(GameError::UnknownHero(enemy_target))?;
                if enemy_hero.status != HeroStatus::Active {
                    return Err(GameError::HeroUnavailable);
                }
            }
            ItemEffect::DrawCards { .. }
            | ItemEffect::GenerateSupply { .. }
            | ItemEffect::BuffClass { .. }
            | ItemEffect::LockAttacks
            | ItemEffect::Manual => {}
        }
        let state = &mut self.players[player];
        let index = state
            .hand
            .iter()
            .position(|card| card.id == card_id)
            .expect("card was checked");
        let card = state.hand.remove(index);
        state.discard.push(card);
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
            ItemEffect::BuffClass {
                class,
                attack,
                defense,
            } => {
                let turn = self.turn;
                for hero in self.players[player]
                    .field
                    .iter_mut()
                    .filter(|hero| hero.definition.class == class)
                {
                    hero.modifiers.push((Stat::Attack, attack as i32, Some(turn)));
                    hero.modifiers.push((Stat::Defense, defense as i32, Some(turn)));
                }
            }
            ItemEffect::LockAttacks => self.attacks_locked_turn = Some(self.turn),
            ItemEffect::Protect { zones } => {
                let turn = self.turn;
                let state = &mut self.players[player];
                let target = state
                    .hero(target_id.expect("target was checked"))
                    .expect("target was checked");
                let zones = (zones as usize).clamp(1, ZONE_CAPACITY);
                let start = target.slot.min(ZONE_CAPACITY - zones);
                for hero in state
                    .field
                    .iter_mut()
                    .filter(|hero| hero.role.is_frontline() && (start..start + zones).contains(&hero.slot))
                {
                    hero.protected_turn = Some(turn);
                }
            }
            ItemEffect::SearchHero { cost } => {
                let state = &mut self.players[player];
                state.supply -= cost as u16;
                let hero = target_id.expect("target was checked");
                let index = state
                    .hero_deck
                    .iter()
                    .position(|definition| definition.id == hero)
                    .expect("hero deck was checked");
                let definition = state.hero_deck.remove(index);
                let id = definition.id;
                state.hero_hand.push(definition);
                self.events.push(GameEvent::HeroDrawn { player, hero: id });
            }
            ItemEffect::Reinforce { cost, .. } => {
                let state = &mut self.players[player];
                state.supply -= cost as u16;
                let index = state
                    .hero_deck
                    .iter()
                    .rposition(|hero| hero.first_frontline_role().is_some())
                    .expect("hero deck was checked");
                let definition = state.hero_deck.remove(index);
                let role = definition.first_frontline_role().expect("frontline role was checked");
                let slot = state.free_slot().expect("free slot was checked");
                let hero = definition.id;
                state
                    .field
                    .push(HeroInstance::new(definition, role, slot, self.turn));
                self.events
                    .push(GameEvent::HeroSummoned { player, hero, role });
                self.summon_companions(player, hero);
            }
            ItemEffect::Duel => {
                let own = target_id.expect("own target was checked");
                let enemy_target = second_target_id.expect("enemy target was checked");
                self.duels.push((own, enemy_target));
            }
            ItemEffect::Manual => {}
        }
        if responding {
            self.continue_response()?;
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
            heroes,
        } = card.kind
        else {
            return Err(GameError::InvalidCardType);
        };
        if !heroes.is_empty() && !heroes.contains(&hero_id) {
            return Err(GameError::WrongHero);
        }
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
            deck.shuffle(&mut self.rng);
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

    /// Picks (or un-picks) a frontline hero to go without supply this
    /// preparation, while supply is short. Withheld heroes get the
    /// shortage penalty; the rest are paid in full.
    pub fn withhold_supply(&mut self, player: PlayerId, hero_id: HeroId) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Preparation])?;
        let state = &mut self.players[player];
        if !state.upkeep_pending {
            return Err(GameError::WrongPhase);
        }
        let hero = state.hero(hero_id).ok_or(GameError::UnknownHero(hero_id))?;
        if !hero.role.is_frontline()
            || hero.status != HeroStatus::Active
            || hero.definition.upkeep_cost == 0
        {
            return Err(GameError::InvalidTarget);
        }
        if let Some(index) = state.withheld.iter().position(|&id| id == hero_id) {
            state.withheld.remove(index);
        } else {
            state.withheld.push(hero_id);
        }
        Ok(())
    }

    fn settle_upkeep(&mut self) -> Result<(), GameError> {
        let player = self.active_player;
        let state = &self.players[player];
        if !state.upkeep_pending {
            return Ok(());
        }
        if state.upkeep_cost(&state.withheld) > state.supply {
            return Err(GameError::InsufficientSupply);
        }
        let state = &mut self.players[player];
        let withheld = std::mem::take(&mut state.withheld);
        state.upkeep_pending = false;
        self.pay_upkeep(player, &withheld);
        Ok(())
    }

    /// Pays every active frontline hero's upkeep except the withheld ones,
    /// which take a step of the shortage penalty: halved, then down, then
    /// purged. Already-downed heroes consume no supply and owe nothing.
    fn pay_upkeep(&mut self, player_id: PlayerId, withheld: &[HeroId]) {
        let mut newly_down = Vec::new();
        let player = &mut self.players[player_id];
        for hero in player
            .field
            .iter_mut()
            .filter(|hero| hero.role.is_frontline() && hero.status == HeroStatus::Active)
        {
            let cost = hero.definition.upkeep_cost as u16;
            if !withheld.contains(&hero.definition.id) {
                player.supply -= cost;
                hero.shortage_stage = 0;
                hero.halved_by_shortage = false;
                continue;
            }
            hero.shortage_stage = hero.shortage_stage.saturating_add(1);
            match hero.shortage_stage {
                1 => hero.halved_by_shortage = true,
                2 => {
                    hero.status = HeroStatus::Down;
                    newly_down.push((hero.definition.id, hero.definition.name.clone()));
                }
                _ => {
                    hero.status = HeroStatus::Purged;
                    newly_down.push((hero.definition.id, hero.definition.name.clone()));
                }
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
        for (id, _) in &newly_down {
            self.clear_duels_for(*id);
        }
        for (id, name) in &newly_down {
            self.apply_ally_down_growth(player_id, *id, name);
        }
        self.sweep_purgatory(player_id);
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
        let name = hero.definition.name.clone();
        self.events.push(GameEvent::HeroDown {
            player,
            hero: hero_id,
        });
        self.clear_duels_for(hero_id);
        self.apply_ally_down_growth(player, hero_id, &name);
        Ok(())
    }

    fn purge_hero(&mut self, player: PlayerId, hero_id: HeroId) -> Result<(), GameError> {
        let hero = self.players[player]
            .hero_mut(hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        hero.status = HeroStatus::Purged;
        let name = hero.definition.name.clone();
        self.apply_ally_down_growth(player, hero_id, &name);
        self.events.push(GameEvent::HeroPurged {
            player,
            hero: hero_id,
        });
        self.clear_duels_for(hero_id);
        self.sweep_purgatory(player);
        Ok(())
    }

    /// Every hero `hero_id` is currently duel-locked with.
    fn duel_partners(&self, hero_id: HeroId) -> impl Iterator<Item = HeroId> + '_ {
        self.duels.iter().filter_map(move |&(a, b)| {
            if a == hero_id {
                Some(b)
            } else if b == hero_id {
                Some(a)
            } else {
                None
            }
        })
    }

    /// Releases every duel lock involving `hero_id`, e.g. because it died.
    fn clear_duels_for(&mut self, hero_id: HeroId) {
        self.duels.retain(|&(a, b)| a != hero_id && b != hero_id);
    }

    /// Moves every purged hero off the field into the Purgatórium, and ends
    /// the game if one of them is the commander (rulebook §1, §12). A hero
    /// with an unspent amber heart comes straight back instead.
    fn sweep_purgatory(&mut self, player: PlayerId) {
        let mut commander_lost = false;
        while let Some(index) = self.players[player]
            .field
            .iter()
            .position(|hero| hero.status == HeroStatus::Purged)
        {
            let hero = self.players[player].field.remove(index);
            if let Some(heart) = self.heart_for(player, &hero) {
                self.raise_with_heart(player, hero, heart);
                continue;
            }
            let state = &mut self.players[player];
            commander_lost |= hero.id() == state.commander_id;
            let linked = hero.definition.traits.iter().find_map(|t| match t {
                HeroTrait::AmberHeart { of } => Some(*of),
                _ => None,
            });
            state.purgatory.push(hero.definition);
            // The heart's hero dies with it; the next pass collects it.
            if let Some(of) = linked
                && let Some(bound) = state.hero_mut(of)
            {
                bound.status = HeroStatus::Purged;
                let name = bound.definition.name.clone();
                self.apply_ally_down_growth(player, of, &name);
                self.events.push(GameEvent::HeroPurged { player, hero: of });
                self.clear_duels_for(of);
            }
        }
        if commander_lost && self.phase != Phase::GameOver {
            self.winner = Some(1 - player);
            self.phase = Phase::GameOver;
            self.pending_attack = None;
            self.events.push(GameEvent::GameWon { player: 1 - player });
            self.events.push(GameEvent::PhaseChanged(Phase::GameOver));
        }
    }

    /// The amber heart that would bring back `hero`, which has just left
    /// the field: unspent, still in the special deck, with room for both.
    fn heart_for(&self, player: PlayerId, hero: &HeroInstance) -> Option<HeroId> {
        let state = &self.players[player];
        let heart = hero.definition.traits.iter().find_map(|t| match t {
            HeroTrait::HeartOnFirstDeath { heart } => Some(*heart),
            _ => None,
        })?;
        let needed = if hero.role.is_frontline() { 1 } else { 2 };
        (!state.hearts_used.contains(&hero.id())
            && state.special_reserve.contains_key(&heart)
            && state.zone_len(Role::Support) + needed <= ZONE_CAPACITY)
            .then_some(heart)
    }

    /// Summons the heart to the support zone, and the hero back where it
    /// stood, fresh and active.
    fn raise_with_heart(&mut self, player: PlayerId, hero: HeroInstance, heart: HeroId) {
        let turn = self.turn;
        let id = hero.id();
        let state = &mut self.players[player];
        state.hearts_used.insert(id);
        let definition = state
            .special_reserve
            .remove(&heart)
            .expect("heart was checked");
        state
            .field
            .push(HeroInstance::new(definition, Role::Support, 0, turn));
        state
            .field
            .push(HeroInstance::new(hero.definition, hero.role, hero.slot, turn));
        self.events.push(GameEvent::HeroSummoned {
            player,
            hero: heart,
            role: Role::Support,
        });
        self.events
            .push(GameEvent::HeroRecovered { player, hero: id });
        self.on_revived(player, id);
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
        if !hero.is_down() || hero.sealed {
            return Err(GameError::HeroUnavailable);
        }
        hero.status = HeroStatus::Active;
        hero.stunned_turn = None;
        self.events.push(GameEvent::HeroRecovered {
            player,
            hero: hero_id,
        });
        self.on_revived(player, hero_id);
        Ok(())
    }

    /// Start of the active player's turn: their heroes refresh, supply is
    /// produced, then upkeep is due. If upkeep can't be paid in full, the
    /// player has to choose who goes without (see [`Self::withhold_supply`]).
    fn prepare_active_player(&mut self) {
        let player_id = self.active_player;
        let player = &mut self.players[player_id];
        player.turns_taken += 1;
        for hero in &mut player.field {
            if hero.status == HeroStatus::DownUntilPreparation && !hero.sealed {
                hero.status = HeroStatus::Active;
            }
            hero.attacked = false;
            hero.genome_attack_used = false;
            hero.equipment_changed = false;
            hero.role_changed = false;
            hero.acted = false;
            hero.taunted = false;
            hero.summoned_turn = None;
            hero.used_abilities.clear();
        }
        // Genome auras (downed heroes' abilities are switched off).
        let aura: u8 = player
            .field
            .iter()
            .filter(|hero| hero.status == HeroStatus::Active)
            .flat_map(|hero| &hero.definition.traits)
            .map(|t| match t {
                HeroTrait::GenomeAura { amount } => *amount,
                _ => 0,
            })
            .sum();
        if aura > 0 {
            for hero in player
                .field
                .iter_mut()
                .filter(|hero| hero.status == HeroStatus::Active)
            {
                hero.genome = hero.genome.saturating_add(aura).min(hero.definition.genome);
            }
        }
        // Active support heroes produce; the commander produces once, off
        // the field or in the support zone, but not while on the frontline
        // (rulebook §9, §12).
        let commander_id = player.commander_id;
        let commander_production = match &player.commander {
            Some(off_field) => off_field.supply_production as u16,
            None => player
                .hero(commander_id)
                .filter(|hero| hero.status == HeroStatus::Active && !hero.role.is_frontline())
                .map_or(0, |hero| hero.definition.supply_production as u16),
        };
        let production: u16 = player
            .field
            .iter()
            .filter(|hero| {
                !hero.role.is_frontline()
                    && hero.status == HeroStatus::Active
                    && hero.definition.id != commander_id
            })
            .map(|hero| hero.definition.supply_production as u16)
            .sum::<u16>()
            + commander_production;
        player.supply = player.supply.saturating_add(production);
        player.withheld.clear();
        if player.upkeep_cost(&[]) <= player.supply {
            player.upkeep_pending = false;
            self.pay_upkeep(player_id, &[]);
        } else {
            player.upkeep_pending = true;
        }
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

    /// Like [`Game::load_hero_abilities`], from `abilities.yaml` text.
    pub fn load_hero_abilities_str(&mut self, yaml: &str) -> Result<(), GameError> {
        let catalog = hero_abilities::parse_catalog(yaml).map_err(GameError::InvalidSetup)?;
        self.set_hero_abilities(catalog)
    }

    pub fn set_hero_abilities(&mut self, catalog: Catalog) -> Result<(), GameError> {
        for state in &self.players {
            let heroes = state
                .hero_deck
                .iter()
                .chain(&state.hero_hand)
                .chain(&state.commander)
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

    /// Whether `HeroTrait::SearchEquipmentPerTurn` is still unused this
    /// turn for this hero (regardless of which card it would fetch).
    pub fn can_search_equipment(&self, player: PlayerId, hero: HeroId) -> bool {
        let Some(instance) = self.players.get(player).and_then(|state| state.hero(hero)) else {
            return false;
        };
        instance.status == HeroStatus::Active
            && instance
                .definition
                .has_trait(|t| matches!(t, HeroTrait::SearchEquipmentPerTurn))
            && !instance.used_abilities.iter().any(|id| id == "search_equipment")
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
        if hero.role_changed {
            return Err(GameError::HeroActed);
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
        let revives = ability
            .steps
            .iter()
            .any(|step| matches!(step.effect, Effect::Revive { .. }));
        // Downed heroes only get back up through support heroes (or items).
        if revives && hero.role != Role::Support {
            return Err(GameError::NeedsSupport);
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
                if revives && (!ally.is_down() || ally.sealed) {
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
        hero.acted = true;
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

    /// `HeroTrait::SearchEquipmentPerTurn`: once each of its owner's turns,
    /// a hero may fetch a chosen equipment card from the mixed deck into
    /// the hand, at no cost.
    pub fn search_equipment(&mut self, player: PlayerId, hero_id: HeroId, card: CardId) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main, Phase::Combat])?;
        let hero = self.players[player]
            .hero(hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        if hero.status != HeroStatus::Active {
            return Err(GameError::HeroUnavailable);
        }
        if !hero.definition.has_trait(|t| matches!(t, HeroTrait::SearchEquipmentPerTurn)) {
            return Err(GameError::AbilityNotActivatable);
        }
        if hero.used_abilities.iter().any(|id| id == SEARCH_EQUIPMENT) {
            return Err(GameError::AbilityAlreadyUsed);
        }
        let state = &mut self.players[player];
        let index = state
            .mixed_deck
            .iter()
            .position(|c| c.catalog_id == card && matches!(c.kind, MixedCardKind::Equipment { .. }))
            .ok_or(GameError::UnknownCard(card))?;
        let fetched = state.mixed_deck.remove(index).expect("index was checked");
        let card_id = fetched.id;
        state.hand.push(fetched);
        self.players[player]
            .hero_mut(hero_id)
            .expect("hero was checked")
            .used_abilities
            .push(SEARCH_EQUIPMENT.to_string());
        self.events.push(GameEvent::CardDrawn {
            player,
            card: card_id,
        });
        Ok(())
    }

    /// Once each of its owner's turns, a hero with an enemy-targeting power
    /// disables or downs an enemy hero.
    pub fn use_hero_power(
        &mut self,
        player: PlayerId,
        hero_id: HeroId,
        target_id: HeroId,
    ) -> Result<(), GameError> {
        self.ensure_action(player, &[Phase::Main, Phase::Combat])?;
        let hero = self.players[player]
            .hero(hero_id)
            .ok_or(GameError::UnknownHero(hero_id))?;
        if hero.status != HeroStatus::Active {
            return Err(GameError::HeroUnavailable);
        }
        if hero.role_changed {
            return Err(GameError::HeroActed);
        }
        let down = hero
            .definition
            .has_trait(|t| matches!(t, HeroTrait::DownEnemyPerTurn));
        if !down
            && !hero
                .definition
                .has_trait(|t| matches!(t, HeroTrait::DisableEnemyPerTurn))
        {
            return Err(GameError::AbilityNotActivatable);
        }
        if hero.used_abilities.iter().any(|id| id == HERO_POWER) {
            return Err(GameError::AbilityAlreadyUsed);
        }
        let enemy = 1 - player;
        let status = self.players[enemy]
            .hero(target_id)
            .ok_or(GameError::InvalidTarget)?
            .status;
        if status == HeroStatus::Purged || (down && status != HeroStatus::Active) {
            return Err(GameError::InvalidTarget);
        }
        let hero = self.players[player]
            .hero_mut(hero_id)
            .expect("hero was checked");
        hero.acted = true;
        hero.used_abilities.push(HERO_POWER.to_string());
        self.events.push(GameEvent::HeroAbilityUsed {
            player,
            hero: hero_id,
            ability: HERO_POWER.to_string(),
        });
        let turn = self.turn;
        if down {
            self.set_hero_down(enemy, target_id, HeroStatus::Down)?;
            if let Some(target) = self.players[enemy].hero_mut(target_id) {
                target.stunned_turn = Some(turn);
            }
        } else if let Some(target) = self.players[enemy].hero_mut(target_id) {
            let until = turn + 1;
            target.disabled_until = Some(target.disabled_until.map_or(until, |old| old.max(until)));
        }
        Ok(())
    }

    /// Whether the hero's once-a-turn power has a target right now.
    pub fn can_use_hero_power(&self, player: PlayerId, hero: HeroId) -> bool {
        self.field_ids(1 - player)
            .into_iter()
            .any(|target| self.can_perform(player, Action::HeroPower { hero, target }))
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
        let defense = self.defense_of(player, hero);
        self.events.push(GameEvent::Damaged {
            player,
            hero: hero_id,
            amount,
        });
        match status {
            HeroStatus::Down | HeroStatus::DownUntilPreparation => {
                self.purge_hero(player, hero_id)?;
                self.credit_defeat(1 - player, None, true);
                Ok(())
            }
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
        if self.pending_attack.is_some() {
            return Err(GameError::AwaitingResponse);
        }
        if player != self.active_player {
            return Err(GameError::WrongPlayer);
        }
        if !phases.contains(&self.phase) {
            return Err(GameError::WrongPhase);
        }
        if self.players[player].hand.len() > self.rules.max_hand_size {
            return Err(GameError::HandOverLimit);
        }
        Ok(())
    }

    fn set_phase(&mut self, phase: Phase) {
        self.phase = phase;
        self.events.push(GameEvent::PhaseChanged(phase));
    }
}

/// Each player rolls a die until the rolls differ; the higher roll starts.
fn roll_for_first_player(rng: &mut StdRng) -> ([u8; 2], PlayerId) {
    loop {
        let rolls = [rng.random_range(1..=6u8), rng.random_range(1..=6u8)];
        if rolls[0] != rolls[1] {
            return (rolls, if rolls[0] > rolls[1] { 0 } else { 1 });
        }
    }
}

/// One entry in a match's move log: everything that changes a game. A game
/// rebuilt from the same decks and seed and fed the same moves ends up in
/// the same state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Move {
    /// Move to the next phase (only the acting player may).
    Advance,
    Act { action: Action },
}

impl Game {
    /// Applies a logged move for `seat`, refusing moves from the wrong
    /// player. On error the game is unchanged.
    pub fn apply_move(&mut self, seat: PlayerId, mv: Move) -> Result<(), GameError> {
        let mut next = self.clone();
        match mv {
            Move::Advance => {
                if seat != next.acting_player() {
                    return Err(GameError::WrongPlayer);
                }
                next.advance_phase()?;
            }
            Move::Act { action } => next.perform(seat, action)?,
        }
        *self = next;
        Ok(())
    }
}

/// A fingerprint of the rules data. Online players must have identical card
/// files, or their tables drift apart; comparing this catches it up front.
/// (FNV-1a, so it is the same on every machine and build.)
pub fn data_fingerprint(files: &[&str]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for file in files {
        for byte in file.bytes().chain([0xff]) {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    hash
}

/// A single player decision, as issued by a UI or AI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    /// Summon from the hero hand; `slot` picks the frontline position.
    Summon {
        hero: HeroId,
        role: Role,
        slot: Option<usize>,
    },
    ChangeRole {
        hero: HeroId,
        role: Role,
        slot: Option<usize>,
    },
    /// Forced deployment of the waiting commander; `slot` picks the
    /// frontline position.
    DeployCommander { slot: Option<usize> },
    Attack {
        attacker: HeroId,
        target: HeroId,
    },
    PlayAbility {
        card: CardId,
        source: HeroId,
        target: Option<HeroId>,
        /// A second, independently chosen target; only [`AbilityEffect::Sacrifice`]
        /// needs one.
        #[serde(default)]
        second_target: Option<HeroId>,
    },
    PlayItem {
        card: CardId,
        target: Option<HeroId>,
        /// A second, independently chosen target; only [`ItemEffect::Duel`]
        /// needs one.
        #[serde(default)]
        second_target: Option<HeroId>,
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
    /// Defender only: pull the pending attack onto this hero.
    Taunt {
        hero: HeroId,
    },
    /// Defender only: let the pending attack land.
    PassResponse,
    /// Preparation with short supply: toggle a hero going without.
    WithholdSupply {
        hero: HeroId,
    },
    EndTurn {
        draw: DrawSource,
    },
    /// Over the hand limit: discard one card down toward it.
    DiscardCard {
        card: CardId,
    },
    /// `HeroTrait::SearchEquipmentPerTurn`: fetch a chosen equipment card
    /// from the mixed deck into the hand.
    SearchEquipment {
        hero: HeroId,
        card: CardId,
    },
    /// A hero's once-a-turn power against an enemy hero.
    HeroPower {
        hero: HeroId,
        target: HeroId,
    },
}

/// Uniform action dispatch plus availability queries. Availability checks
/// dry-run the real action on a cloned game, so the answers always match the
/// rules enforced by the action methods above.
impl Game {
    pub const ROLES: [Role; 3] = [Role::Attacker, Role::Defender, Role::Support];

    pub fn perform(&mut self, player: PlayerId, action: Action) -> Result<(), GameError> {
        match action {
            Action::Summon { hero, role, slot } => self.summon_hero(player, hero, role, slot),
            Action::ChangeRole { hero, role, slot } => self.change_role(player, hero, role, slot),
            Action::DeployCommander { slot } => self.deploy_commander(player, slot),
            Action::Attack { attacker, target } => self.attack(player, attacker, target),
            Action::PlayAbility {
                card,
                source,
                target,
                second_target,
            } => self.play_ability(player, card, source, target, second_target),
            Action::PlayItem {
                card,
                target,
                second_target,
            } => self.play_item(player, card, target, second_target),
            Action::Equip { card, hero } => self.equip(player, card, hero),
            Action::UseHeroAbility {
                hero,
                ability,
                target,
            } => self.use_hero_ability(player, hero, ability, target),
            Action::Taunt { hero } => self.taunt(player, hero),
            Action::PassResponse => self.pass_response(player),
            Action::WithholdSupply { hero } => self.withhold_supply(player, hero),
            Action::EndTurn { draw } => self.end_turn(player, draw),
            Action::DiscardCard { card } => self.discard_excess_card(player, card),
            Action::SearchEquipment { hero, card } => self.search_equipment(player, hero, card),
            Action::HeroPower { hero, target } => self.use_hero_power(player, hero, target),
        }
    }

    /// Whether `action` would succeed right now, without changing the game.
    pub fn can_perform(&self, player: PlayerId, action: Action) -> bool {
        if let Action::ChangeRole {
            hero,
            role,
            slot: None,
        } = action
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
            .map(|state| state.field.iter().map(HeroInstance::id).collect())
            .unwrap_or_default()
    }

    /// Every action that could use the given hand card.
    pub(crate) fn card_actions(&self, player: PlayerId, card_id: CardId) -> Vec<Action> {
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
            MixedCardKind::Ability {
                effect: AbilityEffect::Sacrifice { .. },
                ..
            } => {
                let mut actions = Vec::new();
                for &source in &own {
                    for &first in &own {
                        if first == source {
                            continue;
                        }
                        for &second in &own {
                            if second == source || second == first {
                                continue;
                            }
                            actions.push(Action::PlayAbility {
                                card: card_id,
                                source,
                                target: Some(first),
                                second_target: Some(second),
                            });
                        }
                    }
                }
                actions
            }
            MixedCardKind::Ability { .. } => own
                .iter()
                .flat_map(|&source| {
                    targets.iter().map(move |&target| Action::PlayAbility {
                        card: card_id,
                        source,
                        target,
                        second_target: None,
                    })
                })
                .collect(),
            MixedCardKind::Item {
                effect: ItemEffect::SearchHero { .. },
                ..
            } => self.players[player]
                .hero_deck
                .iter()
                .map(|definition| Action::PlayItem {
                    card: card_id,
                    target: Some(definition.id),
                    second_target: None,
                })
                .collect(),
            MixedCardKind::Item {
                effect: ItemEffect::Duel,
                ..
            } => {
                let enemy_ids = self.field_ids(1 - player);
                let mut actions = Vec::new();
                for &first in &own {
                    for &second in &enemy_ids {
                        actions.push(Action::PlayItem {
                            card: card_id,
                            target: Some(first),
                            second_target: Some(second),
                        });
                    }
                }
                actions
            }
            MixedCardKind::Item { .. } => targets
                .iter()
                .map(|&target| Action::PlayItem {
                    card: card_id,
                    target,
                    second_target: None,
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

    /// Whether the card in `player`'s hand can be played on their own turn
    /// right now with at least one choice of source hero and target.
    /// Reactions are offered through [`Self::response_options`] instead.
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
                .any(|index| self.can_use_hero_ability(player, hero.id(), index))
                || self.can_use_hero_power(player, hero.id())
        })
    }

    /// Whether the acting player has a decision to make right now. When this
    /// is false the phase can safely be skipped.
    pub fn has_available_action(&self) -> bool {
        if self.ensure_running().is_err() {
            return false;
        }
        // The defender always gets to decide on a pending attack.
        if self.pending_attack.is_some() {
            return true;
        }
        let player = self.active_player;
        let state = &self.players[player];
        if state.hand.len() > self.rules.max_hand_size {
            return true;
        }
        match self.phase {
            Phase::Preparation => state.upkeep_pending,
            Phase::Main => {
                !self.playable_cards(player).is_empty()
                    || self.any_hero_ability_usable(player)
                    || self.can_perform(player, Action::DeployCommander { slot: None })
                    || state.hero_hand.iter().any(|hero| {
                        Self::ROLES.iter().any(|&role| {
                            self.can_perform(
                                player,
                                Action::Summon {
                                    hero: hero.id,
                                    role,
                                    slot: None,
                                },
                            )
                        })
                    })
                    || state.field.iter().any(|hero| {
                        Self::ROLES.iter().any(|&role| {
                            self.can_perform(
                                player,
                                Action::ChangeRole {
                                    hero: hero.id(),
                                    role,
                                    slot: None,
                                },
                            )
                        })
                    })
            }
            Phase::Combat => {
                !self.playable_cards(player).is_empty()
                    || self.any_hero_ability_usable(player)
                    || self.can_perform(player, Action::DeployCommander { slot: None })
                    || self
                        .field_ids(player)
                        .into_iter()
                        .any(|hero| self.can_hero_attack(player, hero))
            }
            // The only choice at the end is drawing a hero instead.
            Phase::End => self.can_draw_hero(player),
            Phase::GameOver => false,
        }
    }

    /// Effective attack, including equipment, shortage and traits.
    pub fn hero_attack(&self, player: PlayerId, hero: HeroId) -> Option<u16> {
        let instance = self.players.get(player)?.hero(hero)?;
        Some(self.attack_of(player, instance))
    }

    /// Effective defense, including equipment, shortage and traits.
    pub fn hero_defense(&self, player: PlayerId, hero: HeroId) -> Option<u16> {
        let instance = self.players.get(player)?.hero(hero)?;
        Some(self.defense_of(player, instance))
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

/// Whether a fallen hero may be brought back to the hand: not the
/// commander, and not an amber heart.
fn can_return(hero: &HeroDefinition, commander: HeroId) -> bool {
    hero.id != commander && !hero.has_trait(|t| matches!(t, HeroTrait::AmberHeart { .. }))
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
    deck: DeckList,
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

    // Each copy gets its own id so cards in hand can be told apart.
    let mut mixed_deck = Vec::with_capacity(deck.card_ids.len());
    for (index, card_id) in deck.card_ids.into_iter().enumerate() {
        let mut card = cards_by_id.get(&card_id).cloned().ok_or_else(|| {
            GameError::InvalidSetup(format!("deck references unknown card id {card_id}"))
        })?;
        card.id = index as CardId + 1;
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
    hero_ids
        .into_iter()
        .map(|hero_id| {
            catalog.get(&hero_id).cloned().ok_or_else(|| {
                GameError::InvalidSetup(format!("deck references unknown {category} id {hero_id}"))
            })
        })
        .collect()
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
            "each card in the mixed deck needs its own id".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
