//! Parser for ability description markup.
//!
//! Description syntax:
//! - `|attr_<name>|`     a card attribute from [`ATTRIBUTES`], filled in from a
//!                       [`CardContext`] at render time, e.g. `|attr_card_name|`.
//! - `|keyword|`         a bare keyword, rendered as its default text.
//! - `|keyword:context|` a keyword with context. The context is the text shown
//!                       to the player. Braces in it hold a value:
//!                       - a number: `|attr_atk:{+1} attack|`
//!                       - a named value the keyword allows (see
//!                         [`KeywordDef::words`]): `|duration:{instant}ly|`.
//!                         Underscores render as spaces.
//!                       - a card attribute:
//!                         `|duration:until {attr_owner_name}'s next turn|`
//! - everything else is plain text, including `(parentheses)`.
//!
//! Example:
//! `|attr_card_name| |gains| |attr_atk:{+1} attack| |duration:until end of turn|.`
//!
//! To add a keyword, add an entry to [`KEYWORDS`]. Its `name` is a regex
//! matched against the whole keyword, so `gains?` accepts `gain` and `gains`.
//!
//! To add an attribute, add a field to [`CardContext`] and an entry to
//! [`ATTRIBUTES`] that reads it. It is written with the [`ATTRIBUTE_PREFIX`].
//! Attributes are checked before keywords, so don't give an attribute the
//! same name as a stat keyword (`atk`, `def`, `hp`).

use std::fmt;
use std::sync::OnceLock;

use regex::Regex;

// ---------------------------------------------------------------------------
// Keywords
// ---------------------------------------------------------------------------

/// What kind of context a keyword expects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextRule {
    /// No context allowed: `|gains|`.
    None,
    /// Free text; named values are optional: `|duration:until end of turn|`.
    Text,
    /// Must contain exactly one number: `|attr_atk:{+1} attack|`.
    Number,
    /// Must contain exactly one named value: `|target:an {opponent}|`.
    Word,
}

/// Definition of a known keyword.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeywordDef {
    /// Regex matched against the whole keyword written between the pipes
    /// (implicitly anchored). A plain word like `attr_atk` matches only itself.
    pub name: &'static str,
    /// Category, for grouping in the extracted data.
    pub category: &'static str,
    /// What context the keyword takes.
    pub context: ContextRule,
    /// Named values allowed in braces in this keyword's context.
    pub words: &'static [&'static str],
    /// Text rendered when the keyword has no context. Use `None` to render the
    /// keyword exactly as written (so `|gain|` shows "gain", `|gains|` "gains").
    pub default_text: Option<&'static str>,
    /// Short explanation of what the keyword means.
    pub help: &'static str,
}

/// All known keywords. Extend this list to add new ones.
pub const KEYWORDS: &[KeywordDef] = &[
    // Card rules (see `card_script`)
    KeywordDef {
        name: "attacks?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "blocks?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "disables?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "downs?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "seals?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "summons?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "search(es)?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "sacrifices?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "wins?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "evolves?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "protects?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "returns?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "reach(es)?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "guards?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "produces?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "weakens?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "binds?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "locks?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "duels?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "cannot_be",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "manual",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "A card rule verb.",
    },
    KeywordDef {
        name: "attr_genome",
        category: "amount",
        context: ContextRule::Number,
        words: &[],
        default_text: None,
        help: "A number a card rule uses.",
    },
    KeywordDef {
        name: "attr_supply",
        category: "amount",
        context: ContextRule::Number,
        words: &[],
        default_text: None,
        help: "A number a card rule uses.",
    },
    KeywordDef {
        name: "cap",
        category: "amount",
        context: ContextRule::Number,
        words: &[],
        default_text: None,
        help: "A number a card rule uses.",
    },
    KeywordDef {
        name: "count",
        category: "amount",
        context: ContextRule::Number,
        words: &[],
        default_text: None,
        help: "A number a card rule uses.",
    },
    KeywordDef {
        name: "scaling",
        category: "amount",
        context: ContextRule::Number,
        words: &[],
        default_text: None,
        help: "A number a card rule uses.",
    },
    KeywordDef {
        name: "cost",
        category: "amount",
        context: ContextRule::Number,
        words: &[],
        default_text: None,
        help: "A number a card rule uses.",
    },
    KeywordDef {
        name: "extra",
        category: "amount",
        context: ContextRule::Number,
        words: &[],
        default_text: None,
        help: "A number a card rule uses.",
    },
    KeywordDef {
        name: "min",
        category: "amount",
        context: ContextRule::Number,
        words: &[],
        default_text: None,
        help: "A number a card rule uses.",
    },
    KeywordDef {
        name: "who",
        category: "subject",
        context: ContextRule::Text,
        words: &[],
        default_text: None,
        help: "What a card rule applies to.",
    },
    KeywordDef {
        name: "race",
        category: "subject",
        context: ContextRule::Text,
        words: &[],
        default_text: None,
        help: "What a card rule applies to.",
    },
    KeywordDef {
        name: "class",
        category: "subject",
        context: ContextRule::Text,
        words: &[],
        default_text: None,
        help: "What a card rule applies to.",
    },
    KeywordDef {
        name: "hero",
        category: "subject",
        context: ContextRule::Text,
        words: &[],
        default_text: None,
        help: "What a card rule applies to.",
    },
    KeywordDef {
        name: "zone",
        category: "subject",
        context: ContextRule::Text,
        words: &[],
        default_text: None,
        help: "What a card rule applies to.",
    },
    KeywordDef {
        name: "role",
        category: "subject",
        context: ContextRule::Text,
        words: &[],
        default_text: None,
        help: "What a card rule applies to.",
    },
    KeywordDef {
        name: "trait",
        category: "subject",
        context: ContextRule::Text,
        words: &[],
        default_text: None,
        help: "What a card rule applies to.",
    },
    // Verbs
    KeywordDef {
        name: "gains?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "The subject receives the following modifiers.",
    },
    KeywordDef {
        name: "deals?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "The subject inflicts the following damage.",
    },
    KeywordDef {
        name: "restores?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "The subject restores the following stat.",
    },
    KeywordDef {
        name: "revives?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "Brings the target downed hero back into action.",
    },
    KeywordDef {
        name: "dodges?",
        category: "verb",
        context: ContextRule::None,
        words: &[],
        default_text: None,
        help: "The subject avoids the following event.",
    },
    KeywordDef {
        name: "draws?",
        category: "verb",
        context: ContextRule::Number,
        words: &[],
        default_text: Some("draw"),
        help: "Draws the given number of cards.",
    },
    // Stats
    KeywordDef {
        name: "attr_atk",
        category: "stat",
        context: ContextRule::Number,
        words: &[],
        default_text: Some("attack"),
        help: "Modifies the attack stat by the given value.",
    },
    KeywordDef {
        name: "attr_def",
        category: "stat",
        context: ContextRule::Number,
        words: &[],
        default_text: Some("defense"),
        help: "Modifies the defense stat by the given value.",
    },
    KeywordDef {
        name: "attr_hp",
        category: "stat",
        context: ContextRule::Number,
        words: &[],
        default_text: Some("health"),
        help: "Modifies health by the given value.",
    },
    // Effects
    KeywordDef {
        name: "damage",
        category: "amount",
        context: ContextRule::Number,
        words: &[],
        default_text: Some("damage"),
        help: "Amount of damage dealt.",
    },
    KeywordDef {
        name: "target",
        category: "target",
        context: ContextRule::Word,
        words: &["opponent", "ally", "attacking_opponent"],
        default_text: None,
        help: "Who the effect applies to.",
    },
    KeywordDef {
        name: "event",
        category: "event",
        context: ContextRule::Text,
        words: &[],
        default_text: None,
        help: "The game event the ability responds to.",
    },
    KeywordDef {
        name: "condition",
        category: "condition",
        context: ContextRule::Text,
        words: &[],
        default_text: None,
        help: "Condition that must hold for the following effect.",
    },
    KeywordDef {
        name: "duration",
        category: "duration",
        context: ContextRule::Text,
        words: &["instant", "reaction"],
        default_text: Some("permanently"),
        help: "How long the effect lasts.",
    },
];

/// Compiled, anchored patterns for [`KEYWORDS`], in the same order.
fn patterns() -> &'static [Regex] {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        KEYWORDS
            .iter()
            .map(|def| {
                Regex::new(&format!("^(?:{})$", def.name)).unwrap_or_else(|error| {
                    panic!("invalid pattern for keyword `{}`: {error}", def.name)
                })
            })
            .collect()
    })
}

/// Finds the first keyword whose pattern matches `name`.
pub fn keyword(name: &str) -> Option<&'static KeywordDef> {
    KEYWORDS
        .iter()
        .zip(patterns())
        .find(|(_, pattern)| pattern.is_match(name))
        .map(|(def, _)| def)
}

// ---------------------------------------------------------------------------
// Attributes
// ---------------------------------------------------------------------------

/// Prefix that marks a card attribute: `|attr_card_name|`, `{attr_card_name}`.
pub const ATTRIBUTE_PREFIX: &str = "attr_";

/// Facts about the card being described, used to fill in attributes.
/// Fields left as `None` render as the raw `|attr_name|`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardContext {
    /// Name of the card the ability is on.
    pub card_name: Option<String>,
    /// Name of the player who owns the card.
    pub owner_name: Option<String>,
}

/// Definition of a known attribute.
#[derive(Debug, Clone, Copy)]
pub struct AttributeDef {
    /// Name without the [`ATTRIBUTE_PREFIX`]: `card_name` for `|attr_card_name|`.
    pub name: &'static str,
    /// Short explanation of what the attribute stands for.
    pub help: &'static str,
    /// Reads the attribute's value from the context.
    pub get: fn(&CardContext) -> Option<&str>,
}

impl PartialEq for AttributeDef {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
    }
}

impl Eq for AttributeDef {}

/// All known attributes. Extend this list to add new ones.
pub const ATTRIBUTES: &[AttributeDef] = &[
    AttributeDef {
        name: "card_name",
        help: "Name of the card the ability is on.",
        get: |ctx| ctx.card_name.as_deref(),
    },
    AttributeDef {
        name: "owner_name",
        help: "Name of the player who owns the card.",
        get: |ctx| ctx.owner_name.as_deref(),
    },
];

/// Looks up an attribute by its written form, prefix included (`attr_card_name`).
pub fn attribute(written: &str) -> Option<&'static AttributeDef> {
    let name = written.strip_prefix(ATTRIBUTE_PREFIX)?;
    ATTRIBUTES.iter().find(|def| def.name == name)
}

impl AttributeDef {
    /// The attribute as written in a description: `attr_card_name`.
    pub fn written(&self) -> String {
        format!("{ATTRIBUTE_PREFIX}{}", self.name)
    }

    /// The value from `ctx`, or `|attr_name|` if the context doesn't have it.
    pub fn resolve(&self, ctx: &CardContext) -> String {
        match (self.get)(ctx) {
            Some(value) => value.to_string(),
            None => format!("|{}|", self.written()),
        }
    }
}

// ---------------------------------------------------------------------------
// Parsed description
// ---------------------------------------------------------------------------

/// A number found inside a keyword's context, e.g. `{+1}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Number {
    pub amount: i32,
    /// Whether the source had an explicit sign (`+1` vs `1`), kept for rendering.
    pub explicit_sign: bool,
}

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.explicit_sign && self.amount >= 0 {
            write!(f, "+{}", self.amount)
        } else {
            write!(f, "{}", self.amount)
        }
    }
}

/// Piece of a keyword's context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextPart {
    Text(String),
    /// `{3}`, `{+1}`
    Number(Number),
    /// `{instant}`: one of the keyword's allowed [`KeywordDef::words`].
    Word(&'static str),
    /// `{attr_card_name}`
    Attribute(&'static AttributeDef),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeywordUse {
    pub def: &'static KeywordDef,
    /// The keyword exactly as written, e.g. `gain` for the `gains?` pattern.
    pub written: String,
    /// `None` for a bare `|keyword|`.
    pub context: Option<Vec<ContextPart>>,
}

impl KeywordUse {
    fn parts(&self) -> impl Iterator<Item = &ContextPart> {
        self.context.iter().flatten()
    }

    pub fn numbers(&self) -> impl Iterator<Item = Number> + '_ {
        self.parts().filter_map(|part| match part {
            ContextPart::Number(number) => Some(*number),
            _ => None,
        })
    }

    /// The first number in the context, if any.
    pub fn number(&self) -> Option<Number> {
        self.numbers().next()
    }

    pub fn words(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.parts().filter_map(|part| match part {
            ContextPart::Word(word) => Some(*word),
            _ => None,
        })
    }

    /// The first named value in the context, if any.
    pub fn word(&self) -> Option<&'static str> {
        self.words().next()
    }

    /// The context rendered as player-facing text (`+1 attack`).
    pub fn text(&self, ctx: &CardContext) -> String {
        match &self.context {
            None => self.def.default_text.unwrap_or(&self.written).to_string(),
            Some(parts) => parts
                .iter()
                .map(|part| match part {
                    ContextPart::Text(text) => text.clone(),
                    ContextPart::Number(number) => number.to_string(),
                    ContextPart::Word(word) => word.replace('_', " "),
                    ContextPart::Attribute(def) => def.resolve(ctx),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Text(String),
    Attribute(&'static AttributeDef),
    Keyword(KeywordUse),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Description {
    pub segments: Vec<Segment>,
}

impl Description {
    pub fn keywords(&self) -> impl Iterator<Item = &KeywordUse> {
        self.segments.iter().filter_map(|segment| match segment {
            Segment::Keyword(used) => Some(used),
            _ => None,
        })
    }

    /// Every attribute used, including those inside keyword context,
    /// in order of appearance (duplicates kept).
    pub fn attributes(&self) -> impl Iterator<Item = &'static AttributeDef> + '_ {
        self.segments.iter().flat_map(|segment| {
            let found: Vec<&'static AttributeDef> = match segment {
                Segment::Attribute(def) => vec![*def],
                Segment::Keyword(used) => used
                    .parts()
                    .filter_map(|part| match part {
                        ContextPart::Attribute(def) => Some(*def),
                        _ => None,
                    })
                    .collect(),
                Segment::Text(_) => Vec::new(),
            };
            found
        })
    }

    /// Render as plain text. Attributes `ctx` doesn't have stay as `|attr_name|`.
    pub fn render(&self, ctx: &CardContext) -> String {
        let mut out = String::new();
        for segment in &self.segments {
            match segment {
                Segment::Text(text) => out.push_str(text),
                Segment::Attribute(def) => out.push_str(&def.resolve(ctx)),
                Segment::Keyword(used) => out.push_str(&used.text(ctx)),
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    Unclosed { open: char, at: usize },
    EmptyKeyword { at: usize },
    UnknownKeyword { name: String },
    UnknownAttribute { name: String },
    ValueOutsideKeyword { raw: String },
    UnexpectedContext { keyword: String },
    MissingContext { keyword: String },
    WrongNumberCount { keyword: String, found: usize },
    WrongWordCount { keyword: String, found: usize },
    BadValue { keyword: String, raw: String, allowed: &'static [&'static str] },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unclosed { open, at } => write!(f, "unclosed `{open}` starting at byte {at}"),
            Self::EmptyKeyword { at } => write!(f, "empty keyword `||` at byte {at}"),
            Self::UnknownKeyword { name } => write!(f, "unknown keyword `{name}`"),
            Self::UnknownAttribute { name } => write!(f, "unknown attribute `{name}`"),
            Self::ValueOutsideKeyword { raw } => {
                write!(f, "value `{{{raw}}}` is only allowed inside a keyword's context")
            }
            Self::UnexpectedContext { keyword } => {
                write!(f, "keyword `{keyword}` does not take context")
            }
            Self::MissingContext { keyword } => write!(f, "keyword `{keyword}` needs context"),
            Self::WrongNumberCount { keyword, found } => {
                write!(f, "keyword `{keyword}` needs exactly one {{number}}, found {found}")
            }
            Self::WrongWordCount { keyword, found } => {
                write!(f, "keyword `{keyword}` needs exactly one {{named value}}, found {found}")
            }
            Self::BadValue { keyword, raw, allowed } => {
                write!(f, "keyword `{keyword}` does not accept `{{{raw}}}`; expected a number")?;
                if !allowed.is_empty() {
                    write!(f, " or one of: {}", allowed.join(", "))?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for ParseError {}

// ---------------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------------

/// Returns the text between `open` at the start of `rest` and the next
/// `close`, and the number of bytes consumed including both delimiters.
fn delimited(rest: &str, open: char, close: char, at: usize) -> Result<(&str, usize), ParseError> {
    let len = rest[1..]
        .find(close)
        .ok_or(ParseError::Unclosed { open, at })?;
    Ok((&rest[1..1 + len], len + 2))
}

pub fn parse(source: &str) -> Result<Description, ParseError> {
    let mut segments = Vec::new();
    let mut text = String::new();
    let mut rest = source;
    let mut offset = 0;

    while let Some(ch) = rest.chars().next() {
        let consumed = match ch {
            '|' => {
                let (body, consumed) = delimited(rest, '|', '|', offset)?;
                flush_text(&mut text, &mut segments);
                segments.push(parse_pipes(body, offset)?);
                consumed
            }
            '{' => {
                let (raw, _) = delimited(rest, '{', '}', offset)?;
                return Err(ParseError::ValueOutsideKeyword {
                    raw: raw.trim().to_string(),
                });
            }
            _ => {
                text.push(ch);
                ch.len_utf8()
            }
        };
        rest = &rest[consumed..];
        offset += consumed;
    }
    flush_text(&mut text, &mut segments);
    Ok(Description { segments })
}

fn flush_text(text: &mut String, segments: &mut Vec<Segment>) {
    if !text.is_empty() {
        segments.push(Segment::Text(std::mem::take(text)));
    }
}

/// Parses the inside of `|...|`: a card attribute or a keyword.
fn parse_pipes(body: &str, at: usize) -> Result<Segment, ParseError> {
    let (name, context) = match body.split_once(':') {
        Some((name, context)) => (name.trim(), Some(context)),
        None => (body.trim(), None),
    };
    if name.is_empty() {
        return Err(ParseError::EmptyKeyword { at });
    }
    if let Some(def) = attribute(name) {
        return match context {
            None => Ok(Segment::Attribute(def)),
            Some(_) => Err(ParseError::UnexpectedContext {
                keyword: name.to_string(),
            }),
        };
    }
    parse_keyword(name, context, at).map(Segment::Keyword)
}

fn parse_keyword(name: &str, context: Option<&str>, at: usize) -> Result<KeywordUse, ParseError> {
    let def = keyword(name).ok_or_else(|| ParseError::UnknownKeyword {
        name: name.to_string(),
    })?;

    let context = context
        .map(|context| parse_context(def, name, context, at))
        .transpose()?;

    let keyword = name.to_string();
    match (def.context, &context) {
        (ContextRule::None, Some(_)) => return Err(ParseError::UnexpectedContext { keyword }),
        (ContextRule::Number | ContextRule::Word, None) => {
            return Err(ParseError::MissingContext { keyword });
        }
        _ => {}
    }

    let used = KeywordUse {
        def,
        written: keyword.clone(),
        context,
    };
    match def.context {
        ContextRule::Number => {
            let found = used.numbers().count();
            if found != 1 {
                return Err(ParseError::WrongNumberCount { keyword, found });
            }
        }
        ContextRule::Word => {
            let found = used.words().count();
            if found != 1 {
                return Err(ParseError::WrongWordCount { keyword, found });
            }
        }
        ContextRule::None | ContextRule::Text => {}
    }
    Ok(used)
}

fn parse_context(
    def: &'static KeywordDef,
    keyword: &str,
    context: &str,
    at: usize,
) -> Result<Vec<ContextPart>, ParseError> {
    let mut parts = Vec::new();
    let mut text = String::new();
    let mut rest = context;

    while let Some(ch) = rest.chars().next() {
        let (part, consumed) = match ch {
            '{' => {
                let (raw, consumed) = delimited(rest, '{', '}', at)?;
                (Some(parse_value(def, keyword, raw.trim())?), consumed)
            }
            _ => {
                text.push(ch);
                (None, ch.len_utf8())
            }
        };
        if let Some(part) = part {
            if !text.is_empty() {
                parts.push(ContextPart::Text(std::mem::take(&mut text)));
            }
            parts.push(part);
        }
        rest = &rest[consumed..];
    }
    if !text.is_empty() {
        parts.push(ContextPart::Text(text));
    }
    Ok(parts)
}

fn parse_value(def: &'static KeywordDef, keyword: &str, raw: &str) -> Result<ContextPart, ParseError> {
    if let Ok(amount) = raw.parse::<i32>() {
        return Ok(ContextPart::Number(Number {
            amount,
            explicit_sign: raw.starts_with('+') || raw.starts_with('-'),
        }));
    }
    if let Some(word) = def.words.iter().find(|word| **word == raw) {
        return Ok(ContextPart::Word(word));
    }
    if raw.starts_with(ATTRIBUTE_PREFIX) {
        return attribute(raw)
            .map(ContextPart::Attribute)
            .ok_or_else(|| ParseError::UnknownAttribute {
                name: raw.to_string(),
            });
    }
    Err(ParseError::BadValue {
        keyword: keyword.to_string(),
        raw: raw.to_string(),
        allowed: def.words,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "|attr_card_name| |gains| |attr_atk:{+1} attack| and |attr_def:{+2} defense| |duration:until end of turn|.";

    fn named(card: &str) -> CardContext {
        CardContext {
            card_name: Some(card.into()),
            ..Default::default()
        }
    }

    #[test]
    fn parses_sample() {
        let desc = parse(SAMPLE).unwrap();
        let names: Vec<_> = desc.keywords().map(|k| k.written.as_str()).collect();
        assert_eq!(names, ["gains", "attr_atk", "attr_def", "duration"]);
        let attributes: Vec<_> = desc.attributes().map(|a| a.name).collect();
        assert_eq!(attributes, ["card_name"]);

        let atk = desc.keywords().find(|k| k.def.name == "attr_atk").unwrap();
        assert_eq!(atk.number().unwrap().amount, 1);
        let def = desc.keywords().find(|k| k.def.name == "attr_def").unwrap();
        assert_eq!(def.number().unwrap().amount, 2);
        let dur = desc.keywords().find(|k| k.def.name == "duration").unwrap();
        assert_eq!(dur.text(&CardContext::default()), "until end of turn");
        assert_eq!(dur.word(), None);
    }

    #[test]
    fn renders_sample() {
        let desc = parse(SAMPLE).unwrap();
        assert_eq!(
            desc.render(&named("Arden")),
            "Arden gains +1 attack and +2 defense until end of turn."
        );
    }

    #[test]
    fn gain_and_gains_are_the_same_keyword() {
        let desc = parse("|attr_card_name| |gain| |gains|").unwrap();
        let used: Vec<_> = desc.keywords().collect();
        assert!(std::ptr::eq(used[0].def, used[1].def));
        assert_eq!(desc.render(&CardContext::default()), "|attr_card_name| gain gains");
        assert!(keyword("gainss").is_none(), "patterns are anchored");
    }

    #[test]
    fn all_patterns_compile() {
        assert_eq!(patterns().len(), KEYWORDS.len());
    }

    #[test]
    fn negative_numbers() {
        let desc = parse("|attr_atk:{-3} attack|").unwrap();
        let used = desc.keywords().next().unwrap();
        assert_eq!(used.number().unwrap().amount, -3);
        assert_eq!(used.text(&CardContext::default()), "-3 attack");
    }

    #[test]
    fn named_values() {
        let desc =
            parse("|attr_card_name| |deals| |damage:{2} damage| to |target:the {attacking_opponent}| |duration:{instant}ly|.")
                .unwrap();
        let target = desc.keywords().find(|k| k.def.name == "target").unwrap();
        assert_eq!(target.word(), Some("attacking_opponent"));
        let duration = desc.keywords().find(|k| k.def.name == "duration").unwrap();
        assert_eq!(duration.word(), Some("instant"));
        assert_eq!(
            desc.render(&named("Counter")),
            "Counter deals 2 damage to the attacking opponent instantly."
        );
    }

    #[test]
    fn attributes_inside_context() {
        let desc = parse("|attr_card_name| |gains| |duration:until {attr_owner_name}'s next turn|").unwrap();
        let names: Vec<_> = desc.attributes().map(|a| a.name).collect();
        assert_eq!(names, ["card_name", "owner_name"]);

        let ctx = CardContext {
            card_name: Some("Arden".into()),
            owner_name: Some("Turul".into()),
        };
        assert_eq!(desc.render(&ctx), "Arden gains until Turul's next turn");

        // Missing values stay visible instead of disappearing.
        assert_eq!(
            desc.render(&named("Arden")),
            "Arden gains until |attr_owner_name|'s next turn"
        );
    }

    #[test]
    fn errors() {
        use ParseError::*;
        let err = |source| parse(source).unwrap_err();
        assert!(matches!(err("|nope|"), UnknownKeyword { .. }));
        assert!(matches!(err("|gains:x|"), UnexpectedContext { .. }));
        assert!(matches!(err("|attr_atk|"), MissingContext { .. }));
        assert!(matches!(err("|attr_atk:attack|"), WrongNumberCount { found: 0, .. }));
        assert!(matches!(err("|attr_atk:{x} attack|"), BadValue { .. }));
        assert!(matches!(err("|target:an ally|"), WrongWordCount { found: 0, .. }));
        assert!(matches!(err("|target:{3}|"), WrongWordCount { found: 0, .. }));
        assert!(matches!(err("|duration:{instnat}ly|"), BadValue { .. }));
        // Named values belong to their keyword only.
        assert!(matches!(err("|target:{instant}|"), BadValue { .. }));
        assert!(matches!(err("|attr_nobody|"), UnknownKeyword { .. }));
        assert!(matches!(err("|duration:{attr_nobody}|"), UnknownAttribute { .. }));
        assert!(matches!(err("|attr_card_name:x|"), UnexpectedContext { .. }));
        assert!(matches!(err("{3} damage"), ValueOutsideKeyword { .. }));
        assert!(matches!(err("|gains"), Unclosed { open: '|', .. }));
        // Parentheses are plain text again.
        assert_eq!(
            parse("|attr_card_name| (once per turn)").unwrap().render(&named("Arden")),
            "Arden (once per turn)"
        );
        assert!(matches!(err("|damage:{3 damage|"), Unclosed { open: '{', .. }));
    }
}
