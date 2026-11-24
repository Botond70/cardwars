//! Extracts structured data from ability descriptions.
//!
//! Usage:
//!   cargo run --bin extract_abilities -- [path/to/abilities.yaml]
//!       [--card <card name>]   override |attr_card_name| (default: the ability's `name`)
//!       [--owner <name>]       fill in |attr_owner_name|
//!   cargo run --bin extract_abilities -- --keywords   list keywords and attributes

use std::process::ExitCode;

use gemknight::ability_text::{self, ATTRIBUTES, CardContext, ContextRule, KEYWORDS};
use gemknight::hero_abilities;
use serde::Deserialize;

/// Each list item is a single-key map: `- <id>: { name, description, type }`.
type Entry = std::collections::BTreeMap<String, AbilityDef>;

#[derive(Debug, Deserialize)]
struct AbilityDef {
    name: String,
    description: String,
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(default, alias = "genome_cost")]
    genome: u8,
}

/// The parts of `cards.yaml` that reference abilities.
#[derive(Debug, Deserialize)]
struct CardsFile {
    #[serde(default)]
    heroes: Vec<HeroRef>,
    #[serde(default)]
    special_heroes: Vec<HeroRef>,
}

#[derive(Debug, Deserialize)]
struct HeroRef {
    name: String,
    #[serde(default)]
    genome: u8,
    #[serde(default)]
    abilities: Vec<String>,
}

/// Prints which heroes use which abilities and flags references to ability
/// IDs that `abilities.yaml` doesn't define. Returns false on a bad reference.
fn check_heroes(cards_path: &str, known: &[(String, u8)]) -> bool {
    let cards: CardsFile = match std::fs::read_to_string(cards_path)
        .map_err(|error| error.to_string())
        .and_then(|source| serde_yaml::from_str(&source).map_err(|error| error.to_string()))
    {
        Ok(cards) => cards,
        Err(error) => {
            eprintln!("cannot load {cards_path}: {error}");
            return false;
        }
    };
    println!("== hero abilities ({cards_path})");
    let mut ok = true;
    for hero in cards.heroes.iter().chain(&cards.special_heroes) {
        let listed: Vec<String> = hero
            .abilities
            .iter()
            .map(|id| match known.iter().find(|(known_id, _)| known_id == id) {
                None => {
                    ok = false;
                    format!("{id} (UNKNOWN)")
                }
                Some((_, cost)) if *cost > 0 && *cost >= hero.genome => {
                    ok = false;
                    format!("{id} (COSTS {cost}, NEEDS < {})", hero.genome)
                }
                Some((_, cost)) => format!("{id} ({cost})"),
            })
            .collect();
        let listed = if listed.is_empty() { "-".to_string() } else { listed.join(", ") };
        println!("   {:<8} gen {} · {listed}", hero.name, hero.genome);
    }
    ok
}

fn main() -> ExitCode {
    let mut path = format!("{}/data/abilities.yaml", env!("CARGO_MANIFEST_DIR"));
    let mut card_name = None;
    let mut owner_name = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--card" | "--name" => card_name = args.next(),
            "--owner" => owner_name = args.next(),
            "--keywords" => {
                print_keywords();
                return ExitCode::SUCCESS;
            }
            _ => path = arg,
        }
    }

    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("cannot read {path}: {error}");
            return ExitCode::FAILURE;
        }
    };
    let entries: Vec<Entry> = match serde_yaml::from_str(&source) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!("invalid YAML in {path}: {error}");
            return ExitCode::FAILURE;
        }
    };

    let mut failed = false;
    let mut known_ids = Vec::new();
    for (id, ability) in entries.into_iter().flatten() {

        println!(
            "== {id}: {} ({})",
            ability.name,
            ability.kind.as_deref().unwrap_or("-")
        );
        let desc = match ability_text::parse(&ability.description) {
            Ok(desc) => desc,
            Err(error) => {
                println!("   ERROR: {error}\n");
                failed = true;
                continue;
            }
        };
        let ctx = CardContext {
            card_name: Some(card_name.clone().unwrap_or_else(|| ability.name.clone())),
            owner_name: owner_name.clone(),
        };
        println!("   text:         {}", desc.render(&ctx));
        let mut attributes: Vec<&str> = Vec::new();
        for def in desc.attributes() {
            if !attributes.contains(&def.name) {
                attributes.push(def.name);
            }
        }
        if !attributes.is_empty() {
            println!("   attributes:   {}", attributes.join(", "));
        }
        for used in desc.keywords() {
            let mut value = String::new();
            for number in used.numbers() {
                value.push_str(&format!(" value={number}"));
            }
            for word in used.words() {
                value.push_str(&format!(" value={word}"));
            }
            let context = match used.context {
                Some(_) => format!(" context={:?}", used.text(&ctx)),
                None => String::new(),
            };
            println!(
                "   [{:<9}] {:<10}{value}{context}",
                used.def.category, used.written
            );
        }
        known_ids.push((id.clone(), ability.genome));
        match hero_abilities::compile(
            &id,
            &ability.name,
            ability.kind.as_deref(),
            &ability.description,
        ) {
            Ok(rules) => {
                println!("   rules:        {:?}, costs {} genome", rules.trigger, ability.genome);
                for step in &rules.steps {
                    match step.condition {
                        Some(condition) => {
                            println!("                 {:?} if {condition:?}", step.effect)
                        }
                        None => println!("                 {:?}", step.effect),
                    }
                }
            }
            Err(error) => {
                println!("   RULE ERROR:   {error}");
                failed = true;
            }
        }
        println!();
    }

    let cards_path = std::path::Path::new(&path).with_file_name("cards.yaml");
    if cards_path.exists() && !check_heroes(&cards_path.to_string_lossy(), &known_ids) {
        failed = true;
    }

    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

fn print_keywords() {
    for def in KEYWORDS {
        let rule = match def.context {
            ContextRule::None => "|kw|",
            ContextRule::Text => "|kw:text|",
            ContextRule::Number => "|kw:{n} text|",
            ContextRule::Word => "|kw:{word}|",
        };
        println!("{:<12} {:<10} {:<14} {}", def.name, def.category, rule, def.help);
        if !def.words.is_empty() {
            println!("{:<38} values: {}", "", def.words.join(", "));
        }
    }
    println!();
    for def in ATTRIBUTES {
        println!("{:<20} {}", format!("|{}|", def.written()), def.help);
    }
}
