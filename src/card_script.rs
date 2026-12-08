//! Card rules written in the ability markup (see [`crate::ability_text`]).
//!
//! A card's `script` is readable text and the card's rules at once:
//!
//! ```text
//! |attr_card_name| |gains| |attr_def:{+6} defense| |condition:against normal attacks|.
//! ```
//!
//! A hero has a list of sentences, one passive rule each. An ability or item
//! card has a single sentence. The verb picks the kind of rule, the other
//! keywords fill it in, and a `|condition:...|` tells apart rules that share
//! a verb. Every keyword in a sentence has to mean something to the rule, so
//! a typo is an error instead of being silently ignored.

use crate::ability_text::{self, CardContext};
use crate::game::{AbilityEffect, HeroId, HeroTrait, ItemEffect, PerAlly, Role};

/// Resolves a hero name written in a script to its id.
pub type HeroLookup<'a> = &'a dyn Fn(&str) -> Option<HeroId>;

const VERBS: &[&str] = &[
    "gains?", "restores?", "revives?", "dodges?", "draws?", "attacks?", "blocks?", "disables?",
    "downs?", "seals?", "summons?", "search(es)?", "sacrifices?", "wins?", "evolves?",
    "protects?", "returns?", "reach(es)?", "guards?", "produces?", "weakens?", "binds?",
    "locks?", "duels?", "cannot_be", "manual",
];

/// One sentence, taken apart. Rules `take` what they use; anything left over
/// is an error.
struct Sentence {
    verb: &'static str,
    parts: Vec<(&'static str, String, Option<i32>)>,
    reaction: bool,
}

impl Sentence {
    fn parse(source: &str) -> Result<Self, String> {
        let desc = ability_text::parse(source).map_err(|error| error.to_string())?;
        let mut verb = None;
        let mut parts = Vec::new();
        let mut reaction = false;
        for used in desc.keywords() {
            let name = used.def.name;
            if VERBS.contains(&name) {
                // The first verb decides the rule; `weakens` may also follow
                // an attack.
                if verb.is_none() {
                    verb = Some(name);
                    if let Some(number) = used.number() {
                        parts.push((name, String::new(), Some(number.amount)));
                    }
                } else if name == "weakens?" {
                    parts.push((name, String::new(), None));
                } else {
                    return Err(format!("a second verb `{}`", used.written));
                }
                continue;
            }
            if name == "duration" && used.word() == Some("reaction") {
                reaction = true;
                continue;
            }
            let text = used.text(&CardContext::default()).trim().to_string();
            parts.push((name, text, used.number().map(|number| number.amount)));
        }
        Ok(Self {
            verb: verb.ok_or("no verb, such as |gains| or |attacks|")?,
            parts,
            reaction,
        })
    }

    fn take(&mut self, name: &str) -> Option<(String, Option<i32>)> {
        let index = self.parts.iter().position(|(part, _, _)| *part == name)?;
        let (_, text, number) = self.parts.remove(index);
        Some((text, number))
    }

    fn has(&mut self, name: &str) -> bool {
        self.take(name).is_some()
    }

    fn text(&mut self, name: &str) -> Option<String> {
        self.take(name).map(|(text, _)| text)
    }

    fn need_text(&mut self, name: &str) -> Result<String, String> {
        self.text(name).ok_or(format!("needs |{name}:...|"))
    }

    fn texts(&mut self, name: &str) -> Vec<String> {
        std::iter::from_fn(|| self.text(name)).collect()
    }

    fn number<T: TryFrom<i32>>(&mut self, name: &str) -> Result<Option<T>, String> {
        match self.take(name) {
            None => Ok(None),
            Some((_, number)) => number
                .and_then(|number| T::try_from(number).ok())
                .map(Some)
                .ok_or(format!("|{name}| needs a {{number}} in range")),
        }
    }

    fn need<T: TryFrom<i32>>(&mut self, name: &str) -> Result<T, String> {
        self.number(name)?.ok_or(format!("needs |{name}:{{n}}|"))
    }

    /// A stat written as a penalty (`{-4}`), as the amount taken off.
    fn penalty(&mut self) -> Result<u8, String> {
        let amount: i32 = self.need("attr_def")?;
        u8::try_from(-amount).map_err(|_| "a weakening needs a negative defense".into())
    }

    fn hero(&mut self, lookup: HeroLookup) -> Result<HeroId, String> {
        let name = self.need_text("hero")?;
        lookup(&name).ok_or(format!("no hero called \"{name}\""))
    }

    fn finish<T>(self, rule: T) -> Result<T, String> {
        match self.parts.first() {
            None => Ok(rule),
            Some((name, text, _)) => Err(format!("|{name}:{text}| means nothing to this rule")),
        }
    }
}

fn hero_trait(source: &str, lookup: HeroLookup) -> Result<HeroTrait, String> {
    let mut s = Sentence::parse(source)?;
    if s.reaction {
        return Err("hero passives are not reactions".into());
    }
    let condition = s.text("condition").unwrap_or_default();
    let rule = match (s.verb, condition.as_str()) {
        ("cannot_be", "") => {
            s.need_text("event")?;
            HeroTrait::Unavoidable
        }
        ("reach(es)?", "") => {
            s.need_text("zone")?;
            HeroTrait::ReachesSupport
        }
        ("guards?", "while on the frontline") => HeroTrait::Guardian,
        ("produces?", "as commander, for each enemy destroyed") => HeroTrait::KillBounty {
            supply: s.need("attr_supply")?,
        },
        ("restores?", "each turn") => HeroTrait::GenomeAura {
            amount: s.need("attr_genome")?,
        },
        ("search(es)?", "once per turn") => {
            s.need_text("zone")?;
            HeroTrait::SearchEquipmentPerTurn
        }
        ("summons?", "when it arrives") => {
            let mut heroes = vec![s.hero(lookup)?];
            while s.parts.iter().any(|(name, _, _)| *name == "hero") {
                heroes.push(s.hero(lookup)?);
            }
            HeroTrait::SummonWith { heroes }
        }
        ("summons?", "the first time it falls") => HeroTrait::HeartOnFirstDeath {
            heart: s.hero(lookup)?,
        },
        ("binds?", "") => HeroTrait::AmberHeart { of: s.hero(lookup)? },
        ("wins?", "") => {
            s.need_text("event")?;
            HeroTrait::WinsTies
        }
        ("weakens?", "") => HeroTrait::WeakenTarget {
            defense: i8::try_from(s.penalty()?).map_err(|_| "too large")?,
        },
        ("disables?", "once per turn") => {
            s.need_text("target")?;
            HeroTrait::DisableEnemyPerTurn
        }
        ("downs?", "once per turn") => {
            s.need_text("target")?;
            HeroTrait::DownEnemyPerTurn
        }
        ("evolves?", "at the end of its turn") => HeroTrait::EvolvesAtTurnEnd {
            into: s.hero(lookup)?,
        },
        ("gains?", condition) => {
            let attack: Option<i8> = s.number("attr_atk")?;
            let defense: Option<i8> = s.number("attr_def")?;
            let both = (attack.unwrap_or(0), defense.unwrap_or(0));
            let only_attack = || match (attack, defense) {
                (Some(amount), None) => Ok(amount),
                _ => Err("this rule takes an attack bonus only".to_string()),
            };
            let only_defense = || match (attack, defense) {
                (None, Some(amount)) => Ok(amount),
                _ => Err("this rule takes a defense bonus only".to_string()),
            };
            match condition {
                "for each hero it destroys" => HeroTrait::GrowthOnKill {
                    attack: both.0,
                    defense: both.1,
                },
                "while alone on the frontline" => HeroTrait::AloneDefense {
                    amount: only_defense()?,
                },
                "while an ally is present" => {
                    let names = s.texts("who");
                    match attack {
                        Some(_) => HeroTrait::WithAlliesAttack {
                            names,
                            amount: only_attack()?,
                        },
                        None => HeroTrait::WithAlliesDefense {
                            names,
                            amount: only_defense()?,
                        },
                    }
                }
                "whenever an ally falls" => HeroTrait::GrowthOnAllyDown {
                    names: s.texts("who"),
                    attack: only_attack()?,
                    max: s.number("cap")?,
                },
                "for every hero of the race" => HeroTrait::RaceAttackAura {
                    race: s.need_text("race")?,
                    amount: only_attack()?,
                },
                "for every hero of the class" => HeroTrait::ClassDefenseAura {
                    class: s.need_text("class")?,
                    amount: only_defense()?,
                },
                "for every other hero of the race" => HeroTrait::OthersDefenseAura {
                    race: s.need_text("race")?,
                    amount: only_defense()?,
                },
                "per other active ally of the race" => HeroTrait::PerOtherRaceAttack {
                    race: s.need_text("race")?,
                    amount: only_attack()?,
                    max: s.need("cap")?,
                },
                "per enemy on the frontline" => HeroTrait::PerEnemyFrontline {
                    attack: both.0,
                    defense: both.1,
                    min: s.need("min")?,
                },
                "against normal attacks" => HeroTrait::DefenseVsNormal {
                    amount: only_defense()?,
                },
                "against ability attacks" => HeroTrait::DefenseVsAbility {
                    amount: only_defense()?,
                },
                "on its first normal attack after arriving" => HeroTrait::FirstStrike {
                    attack: only_attack()?,
                },
                "after being revived" => HeroTrait::ReviveDefense {
                    amount: only_defense()?,
                },
                "for each revival" => HeroTrait::ReviveGrowth {
                    attack: both.0,
                    defense: both.1,
                    times: s.need("count")?,
                },
                other => return Err(format!("unknown condition \"{other}\"")),
            }
        }
        (verb, condition) => return Err(format!("no hero rule for `{verb}` \"{condition}\"")),
    };
    s.finish(rule)
}

/// A hero's passive rules, one per sentence.
pub fn hero_traits(script: &[String], lookup: HeroLookup) -> Result<Vec<HeroTrait>, String> {
    script
        .iter()
        .map(|line| hero_trait(line, lookup).map_err(|error| format!("{error} in \"{line}\"")))
        .collect()
}

fn ability(source: &str, lookup: HeroLookup) -> Result<AbilityEffect, String> {
    let mut s = Sentence::parse(source)?;
    let rule = match s.verb {
        "attacks?" => {
            let power = s.need("attr_atk")?;
            let traits = s.texts("trait");
            let zones = s.texts("zone");
            for known in &traits {
                if !["unblockable", "purges", "discards the equipment"].contains(&known.as_str()) {
                    return Err(format!("unknown attack trait \"{known}\""));
                }
            }
            for known in &zones {
                if !["the support zone too", "every enemy hero"].contains(&known.as_str()) {
                    return Err(format!("unknown zone \"{known}\""));
                }
            }
            let has = |list: &[String], wanted: &str| list.iter().any(|item| item == wanted);
            let per_ally = match s.number("scaling")? {
                Some(amount) => Some(PerAlly {
                    race: s.need_text("race")?,
                    amount,
                    max: s.need("cap")?,
                }),
                None => None,
            };
            AbilityEffect::Attack {
                power,
                reaches_support: has(&zones, "the support zone too"),
                unblockable: has(&traits, "unblockable"),
                extra_targets: s.number("extra")?.unwrap_or(0),
                all_targets: has(&zones, "every enemy hero"),
                purge: has(&traits, "purges"),
                discard_equipment: has(&traits, "discards the equipment"),
                per_ally,
                weaken: if s.has("weakens?") { s.penalty()? } else { 0 },
            }
        }
        "restores?" => AbilityEffect::RestoreGenome {
            amount: s.need("attr_genome")?,
        },
        "produces?" => AbilityEffect::GenerateSupply {
            amount: s.need("attr_supply")?,
        },
        "revives?" => {
            s.need_text("target")?;
            AbilityEffect::RecoverHero
        }
        "summons?" => {
            let hero = s.hero(lookup)?;
            let role = match s.need_text("role")?.as_str() {
                "attacker" => Role::Attacker,
                "defender" => Role::Defender,
                "support" => Role::Support,
                other => return Err(format!("unknown role \"{other}\"")),
            };
            AbilityEffect::SummonSpecial { hero, role }
        }
        "blocks?" => {
            s.need_text("event")?;
            AbilityEffect::Block { self_only: false }
        }
        "dodges?" => {
            s.need_text("event")?;
            AbilityEffect::Block { self_only: true }
        }
        "disables?" => {
            s.need_text("target")?;
            AbilityEffect::Disable {
                permanent: match s.text("duration").as_deref() {
                    Some("for the rest of the duel") => true,
                    Some("on their next turn") => false,
                    _ => return Err("needs a known |duration|".into()),
                },
                extra_targets: s.number("extra")?.unwrap_or(0),
            }
        }
        "seals?" => {
            s.need_text("target")?;
            AbilityEffect::Seal
        }
        "gains?" if s.reaction => AbilityEffect::Fortify {
            defense: s.need("attr_def")?,
        },
        "gains?" => {
            if s.text("duration").as_deref() != Some("until end of turn") {
                return Err("a buff lasts |duration:until end of turn|".into());
            }
            AbilityEffect::Buff {
                attack: s.number("attr_atk")?.unwrap_or(0),
                defense: s.number("attr_def")?.unwrap_or(0),
            }
        }
        "returns?" => AbilityEffect::ResurrectHero,
        "sacrifices?" => AbilityEffect::Sacrifice {
            race: s.need_text("race")?,
            count: s.need("count")?,
        },
        "protects?" => {
            s.need_text("zone")?;
            AbilityEffect::ShieldHeart
        }
        "manual" => AbilityEffect::Manual,
        verb => return Err(format!("no ability rule for `{verb}`")),
    };
    if rule.is_reaction() != s.reaction {
        return Err("only blocks, dodges and defensive answers are {reaction}s".into());
    }
    s.finish(rule)
}

/// An ability card's effect.
pub fn ability_effect(script: &str, lookup: HeroLookup) -> Result<AbilityEffect, String> {
    ability(script, lookup).map_err(|error| format!("{error} in \"{script}\""))
}

fn item(source: &str) -> Result<(ItemEffect, bool), String> {
    let mut s = Sentence::parse(source)?;
    let rule = match s.verb {
        "draws?" => ItemEffect::DrawCards {
            amount: s.need("draws?")?,
        },
        "restores?" => ItemEffect::RestoreGenome {
            amount: s.need("attr_genome")?,
        },
        "produces?" => ItemEffect::GenerateSupply {
            amount: s.need("attr_supply")?,
        },
        "revives?" => {
            s.need_text("target")?;
            ItemEffect::RecoverHero
        }
        "gains?" => {
            if s.text("duration").as_deref() != Some("until end of turn") {
                return Err("a buff lasts |duration:until end of turn|".into());
            }
            ItemEffect::BuffClass {
                class: s.need_text("class")?,
                attack: s.number("attr_atk")?.unwrap_or(0),
                defense: s.number("attr_def")?.unwrap_or(0),
            }
        }
        "locks?" => ItemEffect::LockAttacks,
        "protects?" => {
            s.need_text("zone")?;
            ItemEffect::Protect {
                zones: s.need("count")?,
            }
        }
        "search(es)?" => {
            s.need_text("zone")?;
            ItemEffect::SearchHero {
                cost: s.need("cost")?,
            }
        }
        "summons?" => {
            s.need_text("condition")?;
            ItemEffect::Reinforce {
                cost: s.need("cost")?,
                margin: s.need("min")?,
            }
        }
        "duels?" => ItemEffect::Duel,
        "manual" => ItemEffect::Manual,
        verb => return Err(format!("no item rule for `{verb}`")),
    };
    let reaction = s.reaction;
    s.finish((rule, reaction))
}

/// An item's effect, and whether it may answer an attack.
pub fn item_effect(script: &str) -> Result<(ItemEffect, bool), String> {
    item(script).map_err(|error| format!("{error} in \"{script}\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nobody(_: &str) -> Option<HeroId> {
        None
    }

    #[test]
    fn a_sentence_is_both_text_and_rule() {
        let line = "|attr_card_name| |gains| |attr_def:{+6} defense| |condition:against normal attacks|.";
        assert_eq!(
            hero_traits(&[line.to_string()], &nobody).unwrap(),
            [HeroTrait::DefenseVsNormal { amount: 6 }]
        );
        let ctx = CardContext {
            card_name: Some("Arbmortus Quercor".into()),
            owner_name: None,
        };
        assert_eq!(
            ability_text::parse(line).unwrap().render(&ctx),
            "Arbmortus Quercor gains +6 defense against normal attacks."
        );
    }

    #[test]
    fn typos_and_leftovers_are_errors() {
        let error = |line: &str| hero_traits(&[line.to_string()], &nobody).unwrap_err();
        assert!(error("|gains| |attr_def:{+6}| |condition:against normal atacks|").contains("unknown condition"));
        assert!(error("|gains| |attr_def:{+6}| |condition:against normal attacks| |cap:{3}|").contains("means nothing"));
        assert!(error("|binds| |hero:Nobody|").contains("no hero called"));
        assert!(ability_effect("|blocks| |event:an attack|", &nobody).is_err());
    }
}
