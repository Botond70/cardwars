//! Turns parsed ability descriptions (see [`crate::ability_text`]) into rules
//! the game engine can run.
//!
//! A description is read as a sequence of clauses. Each verb keyword starts a
//! clause, and the keywords after it fill it in:
//!
//! ```text
//! |attr_card_name| |deals| |damage:{3} damage| to |target:a target {opponent}| |duration:{instant}ly|.
//!                  ^verb   ^amount              ^target                         ^duration
//! ```
//!
//! A `|condition:...|` applies to the clause that follows it. A
//! `|duration:...{reaction}|` turns the whole ability into a reaction that
//! fires on the event named by its `|event:...|`.
//!
//! Free-text contexts (durations, events, conditions) must match one of the
//! phrase tables below; extend them when you write new phrasings.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use serde::Deserialize;

use crate::ability_text::{self, CardContext, KeywordUse};

pub type AbilityId = String;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stat {
    Attack,
    Defense,
    Health,
}

/// Who an effect applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// An enemy hero chosen by the player.
    Opponent,
    /// A friendly hero chosen by the player.
    Ally,
    /// In a reaction: the hero whose attack triggered it.
    AttackingOpponent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Duration {
    Instant,
    EndOfTurn,
    /// Lasts through the opponent's next turn, so it covers their attacks.
    EndOfOpponentsNextTurn,
    Permanent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// One of the hero's own heroes is attacked.
    Attack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// Used by the player on their own turn.
    Activated,
    /// Fires automatically when the event happens to the hero.
    Reaction(Event),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    DodgeSucceeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// The hero using the ability changes `stat` by `amount`.
    Modify {
        stat: Stat,
        amount: i32,
        duration: Duration,
    },
    Damage {
        amount: u16,
        target: Target,
    },
    /// Brings a downed hero back to active.
    Revive {
        target: Target,
    },
    Dodge {
        event: Event,
    },
    Draw {
        amount: u16,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    pub condition: Option<Condition>,
    pub effect: Effect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeroAbility {
    pub id: AbilityId,
    pub name: String,
    pub kind: Option<String>,
    pub description: String,
    /// Genome the hero spends each time the ability is used or fires.
    pub genome_cost: u8,
    pub trigger: Trigger,
    pub steps: Vec<Step>,
}

impl HeroAbility {
    /// The target the player has to choose when activating, if any.
    pub fn chosen_target(&self) -> Option<Target> {
        self.steps.iter().find_map(|step| match step.effect {
            Effect::Damage { target, .. } | Effect::Revive { target }
                if target != Target::AttackingOpponent =>
            {
                Some(target)
            }
            _ => None,
        })
    }

    /// The description as players read it, for the hero it is on.
    pub fn text(&self, hero_name: &str) -> String {
        let ctx = CardContext {
            card_name: Some(hero_name.to_string()),
            owner_name: None,
        };
        ability_text::parse(&self.description)
            .map(|desc| desc.render(&ctx))
            .unwrap_or_else(|_| self.description.clone())
    }
}

// ---------------------------------------------------------------------------
// Phrase tables for free-text contexts
// ---------------------------------------------------------------------------

const DURATION_PHRASES: &[(&str, Duration)] = &[
    ("until end of turn", Duration::EndOfTurn),
    ("until the end of turn", Duration::EndOfTurn),
    ("until the end of the opponent's next turn", Duration::EndOfOpponentsNextTurn),
    ("until the end of your opponent's next turn", Duration::EndOfOpponentsNextTurn),
    ("until end of opponent's next turn", Duration::EndOfOpponentsNextTurn),
    ("permanently", Duration::Permanent),
];

const EVENT_PHRASES: &[(&str, Event)] = &[("attack", Event::Attack), ("attacks", Event::Attack)];

const CONDITION_PHRASES: &[(&str, Condition)] = &[
    ("if the dodge is successful", Condition::DodgeSucceeded),
    ("if the dodge succeeds", Condition::DodgeSucceeded),
];

fn phrase<T: Copy>(table: &[(&str, T)], used: &KeywordUse, what: &str) -> Result<T, CompileError> {
    let text = used.text(&CardContext::default());
    // Curly apostrophes from editors count as straight ones.
    let wanted = text.trim().to_lowercase().replace('’', "'");
    table
        .iter()
        .find(|(phrase, _)| *phrase == wanted)
        .map(|(_, value)| *value)
        .ok_or_else(|| {
            let known: Vec<_> = table.iter().map(|(phrase, _)| format!("\"{phrase}\"")).collect();
            CompileError(format!(
                "unknown {what} \"{}\" in `{}`; known: {}",
                text.trim(),
                used.written,
                known.join(", ")
            ))
        })
}

// ---------------------------------------------------------------------------
// Compiler
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileError(pub String);

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CompileError {}

fn fail<T>(message: impl Into<String>) -> Result<T, CompileError> {
    Err(CompileError(message.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Gain,
    Deal,
    Restore,
    Revive,
    Dodge,
    Draw(u16),
}

#[derive(Default)]
struct Clause {
    verb: Option<Verb>,
    stats: Vec<(Stat, i32)>,
    damage: Option<i32>,
    target: Option<Target>,
    duration: Option<Duration>,
    event: Option<Event>,
    condition: Option<Condition>,
}

fn number(used: &KeywordUse) -> i32 {
    used.number().map_or(0, |number| number.amount)
}

/// Compiles one ability description into rules.
pub fn compile(
    id: &str,
    name: &str,
    kind: Option<&str>,
    description: &str,
) -> Result<HeroAbility, CompileError> {
    let desc = ability_text::parse(description).map_err(|error| CompileError(error.to_string()))?;

    let mut clauses: Vec<Clause> = Vec::new();
    let mut current: Option<Clause> = None;
    let mut pending_condition = None;
    let mut reaction = false;

    for used in desc.keywords() {
        let verb = match used.def.name {
            "gains?" => Some(Verb::Gain),
            "deals?" => Some(Verb::Deal),
            "restores?" => Some(Verb::Restore),
            "revives?" => Some(Verb::Revive),
            "dodges?" => Some(Verb::Dodge),
            "draws?" => Some(Verb::Draw(number(used).max(0) as u16)),
            _ => None,
        };
        if let Some(verb) = verb {
            clauses.extend(current.take());
            current = Some(Clause {
                verb: Some(verb),
                condition: pending_condition.take(),
                ..Clause::default()
            });
            continue;
        }
        if used.def.name == "condition" {
            clauses.extend(current.take());
            pending_condition = Some(phrase(CONDITION_PHRASES, used, "condition")?);
            continue;
        }

        let Some(clause) = current.as_mut() else {
            return fail(format!(
                "`{}` must come after a verb such as |gains| or |deals|",
                used.written
            ));
        };
        match used.def.name {
            "attr_atk" => clause.stats.push((Stat::Attack, number(used))),
            "attr_def" => clause.stats.push((Stat::Defense, number(used))),
            "attr_hp" => clause.stats.push((Stat::Health, number(used))),
            "damage" => clause.damage = Some(number(used)),
            "target" => {
                clause.target = Some(match used.word() {
                    Some("opponent") => Target::Opponent,
                    Some("ally") => Target::Ally,
                    Some("attacking_opponent") => Target::AttackingOpponent,
                    other => return fail(format!("unsupported target {other:?}")),
                })
            }
            "event" => clause.event = Some(phrase(EVENT_PHRASES, used, "event")?),
            "duration" => {
                clause.duration = Some(match used.word() {
                    Some("instant") => Duration::Instant,
                    Some("reaction") => {
                        reaction = true;
                        Duration::Instant
                    }
                    Some(other) => return fail(format!("unsupported duration {{{other}}}")),
                    None => phrase(DURATION_PHRASES, used, "duration")?,
                })
            }
            other => return fail(format!("keyword `{other}` has no rule yet")),
        }
    }
    clauses.extend(current.take());
    if pending_condition.is_some() {
        return fail("a |condition| must be followed by the effect it guards");
    }
    if clauses.is_empty() {
        return fail("no verb found; an ability needs at least one, e.g. |gains| or |deals|");
    }

    let mut steps = Vec::new();
    for clause in &clauses {
        let condition = clause.condition;
        let mut push = |effect| steps.push(Step { condition, effect });
        let verb = clause.verb.expect("clauses always start with a verb");

        if clause.damage.is_some() && verb != Verb::Deal {
            return fail("|damage| needs the |deals| verb");
        }
        match verb {
            Verb::Gain => {
                if clause.stats.is_empty() {
                    return fail("|gains| needs a stat such as |attr_atk:{+1} attack|");
                }
                if clause.target.is_some() {
                    return fail("|gains| applies to the hero itself and takes no |target|");
                }
                let duration = clause.duration.unwrap_or(Duration::Permanent);
                if duration == Duration::Instant {
                    return fail("|gains| needs a lasting duration, e.g. until end of turn");
                }
                for &(stat, amount) in &clause.stats {
                    if stat == Stat::Health {
                        return fail("heroes have no health stat to gain; use |restores|");
                    }
                    push(Effect::Modify {
                        stat,
                        amount,
                        duration,
                    });
                }
            }
            Verb::Deal => {
                let Some(amount) = clause.damage.filter(|amount| *amount > 0) else {
                    return fail("|deals| needs a positive |damage:{n} damage|");
                };
                let Some(target) = clause.target else {
                    return fail("|deals| needs a |target|");
                };
                if !clause.stats.is_empty() {
                    return fail("|deals| takes |damage|, not a stat");
                }
                push(Effect::Damage {
                    amount: amount as u16,
                    target,
                });
            }
            Verb::Restore => {
                return fail("heroes have no health to restore; use |revives| for downed heroes");
            }
            Verb::Revive => {
                if !clause.stats.is_empty() {
                    return fail("|revives| takes a |target|, not a stat");
                }
                let target = clause.target.unwrap_or(Target::Ally);
                if target != Target::Ally {
                    return fail("|revives| can only target an {ally}");
                }
                push(Effect::Revive { target });
            }
            Verb::Dodge => {
                let Some(event) = clause.event else {
                    return fail("|dodges| needs an |event|, e.g. |event:attack|");
                };
                push(Effect::Dodge { event });
            }
            Verb::Draw(amount) => push(Effect::Draw { amount }),
        }
    }

    let trigger = if reaction {
        let Some(event) = clauses.iter().find_map(|clause| clause.event) else {
            return fail("a reaction needs an |event| to react to");
        };
        Trigger::Reaction(event)
    } else {
        Trigger::Activated
    };

    // Cross-step checks.
    let mut dodged = false;
    for step in &steps {
        if step.condition == Some(Condition::DodgeSucceeded) && !dodged {
            return fail("\"if the dodge is successful\" needs a |dodges| before it");
        }
        match (trigger, step.effect) {
            (Trigger::Activated, Effect::Dodge { .. }) => {
                return fail("|dodges| only works in a reaction ({reaction} duration)");
            }
            (
                Trigger::Activated,
                Effect::Damage {
                    target: Target::AttackingOpponent,
                    ..
                },
            ) => return fail("{attacking_opponent} only exists in a reaction to an attack"),
            (
                Trigger::Reaction(_),
                Effect::Damage {
                    target: Target::Opponent | Target::Ally,
                    ..
                }
                | Effect::Revive { .. },
            ) => return fail("reactions can only target the {attacking_opponent}"),
            (_, Effect::Dodge { .. }) => dodged = true,
            _ => {}
        }
    }
    let chosen: Vec<_> = steps
        .iter()
        .filter_map(|step| match step.effect {
            Effect::Damage { target, .. } | Effect::Revive { target } => Some(target),
            _ => None,
        })
        .filter(|target| *target != Target::AttackingOpponent)
        .collect();
    if chosen.len() > 1 {
        return fail("an ability can have at most one chosen target");
    }

    Ok(HeroAbility {
        id: id.to_string(),
        name: name.to_string(),
        kind: kind.map(str::to_string),
        description: description.to_string(),
        genome_cost: 0,
        trigger,
        steps,
    })
}

// ---------------------------------------------------------------------------
// Catalog loading
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct AbilityEntry {
    pub name: String,
    pub description: String,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Genome cost; `genome_cost` is accepted too.
    #[serde(default, alias = "genome_cost")]
    pub genome: u8,
}

/// Raw `abilities.yaml` entries, in file order: `- <id>: { name, description, type }`.
pub fn parse_entries(yaml: &str) -> Result<Vec<(AbilityId, AbilityEntry)>, String> {
    let entries: Vec<std::collections::BTreeMap<String, AbilityEntry>> =
        serde_yaml::from_str(yaml).map_err(|error| format!("invalid ability YAML: {error}"))?;
    Ok(entries.into_iter().flatten().collect())
}

pub type Catalog = HashMap<AbilityId, HeroAbility>;

/// Parses and compiles every ability. Reports all failures at once.
pub fn parse_catalog(yaml: &str) -> Result<Catalog, String> {
    let mut catalog = Catalog::new();
    let mut errors = Vec::new();
    for (id, entry) in parse_entries(yaml)? {
        match compile(&id, &entry.name, entry.kind.as_deref(), &entry.description) {
            Ok(mut ability) => {
                ability.genome_cost = entry.genome;
                if catalog.insert(id.clone(), ability).is_some() {
                    errors.push(format!("{id}: defined twice"));
                }
            }
            Err(error) => errors.push(format!("{id}: {error}")),
        }
    }
    if errors.is_empty() {
        Ok(catalog)
    } else {
        Err(errors.join("\n"))
    }
}

pub fn load_catalog(path: impl AsRef<Path>) -> Result<Catalog, String> {
    let path = path.as_ref();
    let yaml = std::fs::read_to_string(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;
    parse_catalog(&yaml)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compiled(description: &str) -> HeroAbility {
        compile("test", "Test", None, description).unwrap()
    }

    fn error(description: &str) -> String {
        compile("test", "Test", None, description).unwrap_err().0
    }

    #[test]
    fn bundled_abilities_all_compile() {
        let catalog = parse_catalog(include_str!("../data/abilities.yaml")).unwrap();
        for id in ["hammer", "shield", "revive", "graze", "counter"] {
            assert!(catalog.contains_key(id), "missing {id}");
        }
        assert_eq!(catalog["hammer"].genome_cost, 1);
        assert_eq!(catalog["counter"].genome_cost, 0);
    }

    #[test]
    fn buff() {
        let ability = compiled(
            "|attr_card_name| |gains| |attr_atk:{+1} attack| and |attr_def:{+2} defense| |duration:until end of turn|.",
        );
        assert_eq!(ability.trigger, Trigger::Activated);
        assert_eq!(ability.chosen_target(), None);
        let effects: Vec<_> = ability.steps.iter().map(|step| step.effect).collect();
        assert_eq!(
            effects,
            [
                Effect::Modify { stat: Stat::Attack, amount: 1, duration: Duration::EndOfTurn },
                Effect::Modify { stat: Stat::Defense, amount: 2, duration: Duration::EndOfTurn },
            ]
        );
    }

    #[test]
    fn shield_lasts_through_the_opponents_turn() {
        let ability = compiled(
            "|attr_card_name| |gains| |attr_def:{+3} defense| |duration:until the end of the opponent’s next turn|.",
        );
        assert_eq!(
            ability.steps[0].effect,
            Effect::Modify {
                stat: Stat::Defense,
                amount: 3,
                duration: Duration::EndOfOpponentsNextTurn
            }
        );
    }

    #[test]
    fn damage() {
        let ability = compiled(
            "|attr_card_name| |deals| |damage:{3} damage| to |target:a target {opponent}| |duration:{instant}ly|.",
        );
        assert_eq!(ability.chosen_target(), Some(Target::Opponent));
        assert_eq!(
            ability.steps[0].effect,
            Effect::Damage { amount: 3, target: Target::Opponent }
        );
    }

    #[test]
    fn revive() {
        let ability =
            compiled("|attr_card_name| |revives| |target:a downed {ally}| |duration:{instant}ly|.");
        assert_eq!(ability.chosen_target(), Some(Target::Ally));
        assert_eq!(ability.steps[0].effect, Effect::Revive { target: Target::Ally });
        assert!(error("|revives| |target:an {opponent}|").contains("only target an {ally}"));
    }

    #[test]
    fn counter_reaction() {
        let ability = compiled(
            "|attr_card_name| |dodges| an incoming |event:attack| |duration:as a {reaction}|, and |condition:if the dodge is successful|, |attr_card_name| |deals| |damage:{2} damage| to |target:the {attacking_opponent}|.",
        );
        assert_eq!(ability.trigger, Trigger::Reaction(Event::Attack));
        assert_eq!(ability.chosen_target(), None);
        assert_eq!(
            ability.steps,
            [
                Step { condition: None, effect: Effect::Dodge { event: Event::Attack } },
                Step {
                    condition: Some(Condition::DodgeSucceeded),
                    effect: Effect::Damage { amount: 2, target: Target::AttackingOpponent },
                },
            ]
        );
    }

    #[test]
    fn rejects_incomplete_or_contradictory_rules() {
        assert!(error("|damage:{2} damage|").contains("after a verb"));
        assert!(error("|deals| |damage:{2} damage|").contains("needs a |target|"));
        assert!(error("|gains| |attr_atk:{1} attack| |duration:{instant}ly|").contains("lasting"));
        assert!(error("|dodges| an |event:attack|").contains("only works in a reaction"));
        assert!(error("|gains| |attr_atk:{1} attack| |duration:until dawn|").contains("unknown duration"));
        assert!(error("|condition:if the dodge is successful|").contains("followed by"));
        assert!(error("plain text").contains("no verb"));
        assert!(error("|restores| |attr_hp:{3} health| to |target:an {ally}|").contains("|revives|"));
    }
}
