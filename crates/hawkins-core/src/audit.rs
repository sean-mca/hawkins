//! Audit rules the user writes, and the findings they produce.
//!
//! Hawkins has no built-in checks. A user writes [`AuditRule`]s: pick any AWS resource type
//! (a CloudFormation type name such as `AWS::EC2::Volume`), the regions to look in, and
//! conditions on the resource's properties. Every resource that matches is a [`Finding`].
//!
//! Rules are plain data. They are saved as JSON through [`AuditConfig`], and every rule, from
//! a file or from the editor, is built from a [`RuleDraft`] by the same constructor.
//!
//! # Property paths
//!
//! A [`PropertyPath`] points into a resource's properties:
//!
//! | Path | Means |
//! |------|-------|
//! | `VolumeType` | the `VolumeType` field |
//! | `Ebs.VolumeSize` | a field inside a field |
//! | `Architectures[0]` | the first item of a list |
//! | `Architectures[*]` | every item of a list |
//! | `Tags[Key=Owner].Value` | the `Value` of every list item whose `Key` is `Owner` |
//!
//! A path can find several values. A check such as [`Operator::Equals`] passes when any value
//! passes. Its opposite ([`Operator::NotEquals`]) passes when no value passes, so it also passes
//! when the property is missing. Lists at the end of a path are checked item by item.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::calendar::Date;
use crate::ids::Region;

/// Most rules in one config.
pub const MAX_RULES: usize = 500;
/// Most conditions in one rule.
pub const MAX_CONDITIONS: usize = 40;
/// Most property paths shown per finding.
pub const MAX_SHOWN: usize = 12;
/// Longest rule name or note.
const MAX_TEXT_LEN: usize = 2000;
/// Longest path, value, or identifier.
const MAX_FIELD_LEN: usize = 1024;
/// Longest rule ID.
const MAX_ID_LEN: usize = 64;
/// Longest text shown for one property value in a finding.
const MAX_SHOWN_VALUE_CHARS: usize = 160;
/// Most days an age check accepts (about 100 years).
pub const MAX_DAYS: u32 = 36_500;
/// Config file format version.
const CONFIG_VERSION: u32 = 1;
const SECS_PER_DAY: u64 = 86_400;
/// Numbers above this in an age check are read as Unix milliseconds, not seconds.
const MILLIS_THRESHOLD: u64 = 100_000_000_000;

/// Why a rule or config was rejected.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum AuditError {
    /// A required text field was empty.
    #[error("{0} is empty")]
    Empty(&'static str),
    /// A text field was too long.
    #[error("{field} is longer than {max} characters")]
    TooLong {
        /// Which field.
        field: &'static str,
        /// Limit.
        max: usize,
    },
    /// Too many items in a list.
    #[error("too many {what}: at most {max}")]
    TooMany {
        /// Which list.
        what: &'static str,
        /// Limit.
        max: usize,
    },
    /// A rule ID is not lowercase letters, digits, and dashes.
    #[error("rule id {0:?} must be 1 to 64 lowercase letters, digits, or dashes")]
    BadRuleId(String),
    /// Two rules share an ID.
    #[error("two rules have the id {0:?}")]
    DuplicateRule(String),
    /// Not a CloudFormation resource type name.
    #[error("{0:?} is not a resource type such as AWS::EC2::Volume")]
    BadResourceType(String),
    /// A property path could not be read.
    #[error("bad property path {path:?}: {reason}")]
    BadPath {
        /// Path given.
        path: String,
        /// What was wrong.
        reason: &'static str,
    },
    /// Not a known check name.
    #[error("unknown check {0:?}")]
    UnknownOperator(String),
    /// Not `all` or `any`.
    #[error("unknown match mode {0:?}: use all or any")]
    UnknownMatchMode(String),
    /// The check needs a value and none was given.
    #[error("{0} needs a value")]
    MissingValue(&'static str),
    /// The check takes no value but one was given.
    #[error("{0} takes no value")]
    UnexpectedValue(&'static str),
    /// Not a number.
    #[error("{0:?} is not a number")]
    BadNumber(String),
    /// Not a whole number of days in range.
    #[error("{0:?} is not a day count from 0 to 36500")]
    BadDays(String),
    /// Not a region code.
    #[error("{0:?} is not a region such as us-east-1")]
    BadRegion(String),
    /// The list filter is not a JSON object.
    #[error("list filter must be a JSON object: {0}")]
    BadListFilter(String),
    /// The config file is from a version Hawkins does not know.
    #[error("config version {0} is not supported (expected 1)")]
    UnknownVersion(u32),
    /// A resource schema could not be read.
    #[error("resource schema could not be read: {0}")]
    BadSchema(String),
}

fn check_len(value: &str, field: &'static str, max: usize) -> Result<(), AuditError> {
    if value.chars().count() > max {
        Err(AuditError::TooLong { field, max })
    } else {
        Ok(())
    }
}

/// A rule's stable ID: 1 to 64 lowercase ASCII letters, digits, or dashes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RuleId(String);

impl RuleId {
    /// Validates an ID.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::BadRuleId`] if the ID breaks the rule above.
    pub fn new(id: &str) -> Result<Self, AuditError> {
        let valid = !id.is_empty()
            && id.len() <= MAX_ID_LEN
            && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
        if valid {
            Ok(Self(id.to_owned()))
        } else {
            Err(AuditError::BadRuleId(id.to_owned()))
        }
    }

    /// Makes an ID from a rule name that is not in `taken`, such as `unused-volumes-2`.
    #[must_use]
    pub fn from_name(name: &str, taken: &BTreeSet<Self>) -> Self {
        let mut base = String::new();
        for c in name.chars().flat_map(char::to_lowercase) {
            if c.is_ascii_alphanumeric() {
                base.push(c);
            } else if !base.ends_with('-') && !base.is_empty() {
                base.push('-');
            }
        }
        let mut base: String = base.trim_end_matches('-').chars().take(MAX_ID_LEN - 4).collect();
        if base.is_empty() {
            base.push_str("rule");
        }
        let mut n = 1_u32;
        loop {
            let text = if n == 1 { base.clone() } else { format!("{base}-{n}") };
            if let Ok(id) = Self::new(&text)
                && !taken.contains(&id)
            {
                return id;
            }
            n = n.saturating_add(1);
        }
    }

    /// The ID as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A CloudFormation resource type name with three parts, such as `AWS::EC2::Volume`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceType(String);

impl ResourceType {
    /// Validates a type name.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::BadResourceType`] unless the name has three non-empty parts of
    /// ASCII letters and digits, joined by `::`.
    pub fn new(name: &str) -> Result<Self, AuditError> {
        let parts: Vec<&str> = name.split("::").collect();
        let valid = name.len() <= 256
            && parts.len() == 3
            && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric()));
        if valid {
            Ok(Self(name.to_owned()))
        } else {
            Err(AuditError::BadResourceType(name.to_owned()))
        }
    }

    /// The type name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The service part, such as `EC2` in `AWS::EC2::Volume`.
    #[must_use]
    pub fn service(&self) -> &str {
        self.0.split("::").nth(1).unwrap_or("")
    }
}

impl fmt::Display for ResourceType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One step of a [`PropertyPath`].
#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    /// A named field of an object.
    Field(String),
    /// One list item by position.
    Index(usize),
    /// Every list item.
    Each,
    /// List items whose `field` has the text `value`.
    Where { field: String, value: String },
}

/// A checked path into a resource's properties. See the [module docs](self) for the syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyPath {
    text: String,
    segments: Vec<Segment>,
}

impl PropertyPath {
    /// Parses a path.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::BadPath`] for an empty or malformed path.
    pub fn parse(text: &str) -> Result<Self, AuditError> {
        let text = text.trim();
        let bad = |reason| AuditError::BadPath { path: text.to_owned(), reason };
        if text.is_empty() {
            return Err(bad("it is empty"));
        }
        check_len(text, "property path", MAX_FIELD_LEN)?;

        let mut segments = Vec::new();
        let mut chars = text.chars().peekable();
        // True right after a `.` or at the start: a field name must come next.
        let mut need_name = true;
        loop {
            if need_name {
                let mut name = String::new();
                while let Some(&c) = chars.peek() {
                    if c == '.' || c == '[' || c == ']' {
                        break;
                    }
                    if c.is_whitespace() || c.is_control() {
                        return Err(bad("field names cannot hold spaces"));
                    }
                    name.push(c);
                    chars.next();
                }
                if name.is_empty() {
                    return Err(bad("a field name is missing"));
                }
                segments.push(Segment::Field(name));
                need_name = false;
            }
            match chars.next() {
                None => break,
                Some('.') => need_name = true,
                Some('[') => {
                    let mut inner = String::new();
                    let mut closed = false;
                    for c in chars.by_ref() {
                        if c == ']' {
                            closed = true;
                            break;
                        }
                        inner.push(c);
                    }
                    if !closed {
                        return Err(bad("a [ has no matching ]"));
                    }
                    segments.push(Self::bracket(&inner).ok_or_else(|| bad("use [*], [0], or [Key=Value] inside brackets"))?);
                }
                Some(_) => return Err(bad("expected . or [ after ]")),
            }
        }
        Ok(Self { text: text.to_owned(), segments })
    }

    fn bracket(inner: &str) -> Option<Segment> {
        let inner = inner.trim();
        if inner == "*" {
            return Some(Segment::Each);
        }
        if let Ok(index) = inner.parse::<usize>() {
            return Some(Segment::Index(index));
        }
        let (field, value) = inner.split_once('=')?;
        let field = field.trim();
        if field.is_empty() || field.contains(char::is_whitespace) {
            return None;
        }
        Some(Segment::Where { field: field.to_owned(), value: value.trim().to_owned() })
    }

    /// The path as the user wrote it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Every value the path finds. JSON `null` counts as not found.
    #[must_use]
    pub fn find<'v>(&self, root: &'v Value) -> Vec<&'v Value> {
        let mut current = vec![root];
        for segment in &self.segments {
            let mut next = Vec::new();
            for value in current {
                match segment {
                    Segment::Field(name) => next.extend(value.get(name.as_str())),
                    Segment::Index(i) => next.extend(value.as_array().and_then(|a| a.get(*i))),
                    Segment::Each => next.extend(value.as_array().into_iter().flatten()),
                    Segment::Where { field, value: wanted } => next.extend(
                        value
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|item| item.get(field.as_str()).and_then(scalar_text).as_deref() == Some(wanted)),
                    ),
                }
            }
            current = next;
        }
        current.retain(|v| !v.is_null());
        current
    }
}

impl fmt::Display for PropertyPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// Text of a string, number, or boolean. `None` for objects, lists, and null.
pub(crate) fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// A number, or text that holds a number.
fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|n| n.is_finite()),
        _ => None,
    }
}

/// A date from ISO text (`2024-05-01` or `2024-05-01T10:00:00Z`) or Unix seconds or milliseconds.
pub(crate) fn date(value: &Value) -> Option<Date> {
    let secs = match value {
        Value::String(s) => {
            if let Some(day) = s.get(..10).and_then(|d| Date::parse_iso(d).ok()) {
                return Some(day);
            }
            s.trim().parse::<u64>().ok()?
        }
        Value::Number(n) => n.as_u64()?,
        _ => return None,
    };
    let secs = if secs > MILLIS_THRESHOLD { secs / 1000 } else { secs };
    Date::from_unix_days(secs / SECS_PER_DAY).ok()
}

/// True for null, empty text, an empty list, or an empty object.
fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

/// What kind of value a check takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ValueKind {
    /// No value.
    None,
    /// One piece of text.
    Text,
    /// Several pieces of text, separated by commas.
    List,
    /// A number.
    Number,
    /// A whole number of days.
    Days,
}

/// A check on the values a path finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Operator {
    /// The property has a value.
    Exists,
    /// The property has no value.
    Missing,
    /// The property is missing, empty text, an empty list, or an empty object.
    Empty,
    /// The property has a non-empty value.
    NotEmpty,
    /// A value equals the text.
    Equals,
    /// No value equals the text.
    NotEquals,
    /// A value contains the text.
    Contains,
    /// No value contains the text.
    NotContains,
    /// A value starts with any of the listed texts.
    StartsWith,
    /// A value is one of the listed texts.
    OneOf,
    /// No value is one of the listed texts.
    NotOneOf,
    /// A value is a number above the limit.
    GreaterThan,
    /// A value is a number below the limit.
    LessThan,
    /// A value is `true`.
    IsTrue,
    /// A value is `false`.
    IsFalse,
    /// A value is a date at least this many days ago.
    OlderThanDays,
    /// A value is a date less than this many days ago.
    NewerThanDays,
}

impl Operator {
    /// All checks, in menu order.
    pub const ALL: [Self; 17] = [
        Self::Exists,
        Self::Missing,
        Self::Empty,
        Self::NotEmpty,
        Self::Equals,
        Self::NotEquals,
        Self::Contains,
        Self::NotContains,
        Self::StartsWith,
        Self::OneOf,
        Self::NotOneOf,
        Self::GreaterThan,
        Self::LessThan,
        Self::IsTrue,
        Self::IsFalse,
        Self::OlderThanDays,
        Self::NewerThanDays,
    ];

    /// Name used in saved rules. Never changes.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Exists => "exists",
            Self::Missing => "missing",
            Self::Empty => "empty",
            Self::NotEmpty => "not-empty",
            Self::Equals => "equals",
            Self::NotEquals => "not-equals",
            Self::Contains => "contains",
            Self::NotContains => "not-contains",
            Self::StartsWith => "starts-with",
            Self::OneOf => "one-of",
            Self::NotOneOf => "not-one-of",
            Self::GreaterThan => "greater-than",
            Self::LessThan => "less-than",
            Self::IsTrue => "is-true",
            Self::IsFalse => "is-false",
            Self::OlderThanDays => "older-than-days",
            Self::NewerThanDays => "newer-than-days",
        }
    }

    /// Looks up a check by its [`slug`](Self::slug).
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|o| o.slug() == slug)
    }

    /// Short label for menus.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Exists => "exists",
            Self::Missing => "is missing",
            Self::Empty => "is empty",
            Self::NotEmpty => "is not empty",
            Self::Equals => "equals",
            Self::NotEquals => "does not equal",
            Self::Contains => "contains",
            Self::NotContains => "does not contain",
            Self::StartsWith => "starts with any of",
            Self::OneOf => "is one of",
            Self::NotOneOf => "is not one of",
            Self::GreaterThan => "is greater than",
            Self::LessThan => "is less than",
            Self::IsTrue => "is true",
            Self::IsFalse => "is false",
            Self::OlderThanDays => "is older than (days)",
            Self::NewerThanDays => "is newer than (days)",
        }
    }

    /// What value the check takes.
    #[must_use]
    pub const fn value_kind(self) -> ValueKind {
        match self {
            Self::Exists | Self::Missing | Self::Empty | Self::NotEmpty | Self::IsTrue | Self::IsFalse => ValueKind::None,
            Self::Equals | Self::NotEquals | Self::Contains | Self::NotContains => ValueKind::Text,
            Self::StartsWith | Self::OneOf | Self::NotOneOf => ValueKind::List,
            Self::GreaterThan | Self::LessThan => ValueKind::Number,
            Self::OlderThanDays | Self::NewerThanDays => ValueKind::Days,
        }
    }
}

impl fmt::Display for Operator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// A check's value, already parsed.
#[derive(Debug, Clone, PartialEq)]
enum Operand {
    None,
    Text(String),
    List(BTreeSet<String>),
    Number(f64),
    Days(u32),
}

/// One condition: a path, a check, and the check's value.
#[derive(Debug, Clone, PartialEq)]
pub struct Condition {
    path: PropertyPath,
    op: Operator,
    operand: Operand,
    /// The value as the user typed it, trimmed. Kept for editing and saving.
    value_text: String,
}

impl Condition {
    /// Builds a condition. `value` is read as [`Operator::value_kind`] says; list values are
    /// separated by commas.
    ///
    /// # Errors
    ///
    /// Returns an [`AuditError`] if the path is bad, a needed value is missing or unreadable,
    /// or a value is given to a check that takes none.
    pub fn new(path: &str, op: Operator, value: &str) -> Result<Self, AuditError> {
        let path = PropertyPath::parse(path)?;
        let value = value.trim();
        check_len(value, "condition value", MAX_FIELD_LEN)?;
        let operand = match op.value_kind() {
            ValueKind::None if value.is_empty() => Operand::None,
            ValueKind::None => return Err(AuditError::UnexpectedValue(op.label())),
            _ if value.is_empty() => return Err(AuditError::MissingValue(op.label())),
            ValueKind::Text => Operand::Text(value.to_owned()),
            ValueKind::List => {
                let items: BTreeSet<String> =
                    value.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
                if items.is_empty() {
                    return Err(AuditError::MissingValue(op.label()));
                }
                Operand::List(items)
            }
            ValueKind::Number => Operand::Number(
                value.parse::<f64>().ok().filter(|n| n.is_finite()).ok_or_else(|| AuditError::BadNumber(value.to_owned()))?,
            ),
            ValueKind::Days => Operand::Days(
                value.parse::<u32>().ok().filter(|d| *d <= MAX_DAYS).ok_or_else(|| AuditError::BadDays(value.to_owned()))?,
            ),
        };
        Ok(Self { path, op, operand, value_text: value.to_owned() })
    }

    /// The property path.
    #[must_use]
    pub const fn path(&self) -> &PropertyPath {
        &self.path
    }

    /// The check.
    #[must_use]
    pub const fn op(&self) -> Operator {
        self.op
    }

    /// The value as typed, or empty for checks without one.
    #[must_use]
    pub fn value_text(&self) -> &str {
        &self.value_text
    }

    /// The condition as plain words, such as `Tag Owner is missing` or
    /// `CreateTime is older than 90 days`.
    #[must_use]
    pub fn phrase(&self) -> String {
        let field = crate::sample::field_label(self.path.as_str());
        let value = &self.value_text;
        match self.op {
            Operator::OlderThanDays => format!("{field} is older than {value} days"),
            Operator::NewerThanDays => format!("{field} is newer than {value} days"),
            Operator::StartsWith => format!("{field} starts with {}", or_list(value)),
            Operator::OneOf => format!("{field} is {}", or_list(value)),
            Operator::NotOneOf => format!("{field} is not {}", or_list(value)),
            op if value.is_empty() => format!("{field} {}", op.label()),
            op => format!("{field} {} {value}", op.label()),
        }
    }

    /// The values the path finds, as short text.
    #[must_use]
    pub fn found(&self, props: &Value) -> Vec<String> {
        self.path.find(props).into_iter().map(display_value).collect()
    }

    /// True if the resource properties pass this condition on `today`.
    #[must_use]
    pub fn test(&self, props: &Value, today: Date) -> bool {
        let found = self.path.find(props);
        // Lists at the end of the path are checked item by item.
        let items = || {
            found.iter().flat_map(|v| match v {
                Value::Array(a) => a.iter().collect::<Vec<_>>(),
                other => vec![*other],
            })
        };
        let any_text = |pass: &dyn Fn(&str) -> bool| items().filter_map(scalar_text).any(|t| pass(&t));
        match (self.op, &self.operand) {
            (Operator::Exists, _) => !found.is_empty(),
            (Operator::Missing, _) => found.is_empty(),
            (Operator::NotEmpty, _) => found.iter().any(|v| !is_blank(v)),
            (Operator::Empty, _) => found.iter().all(|v| is_blank(v)),
            (Operator::Equals, Operand::Text(t)) => any_text(&|v| v == t),
            (Operator::NotEquals, Operand::Text(t)) => !any_text(&|v| v == t),
            (Operator::Contains, Operand::Text(t)) => any_text(&|v| v.contains(t.as_str())),
            (Operator::NotContains, Operand::Text(t)) => !any_text(&|v| v.contains(t.as_str())),
            (Operator::StartsWith, Operand::List(l)) => any_text(&|v| l.iter().any(|p| v.starts_with(p.as_str()))),
            (Operator::OneOf, Operand::List(l)) => any_text(&|v| l.contains(v)),
            (Operator::NotOneOf, Operand::List(l)) => !any_text(&|v| l.contains(v)),
            (Operator::GreaterThan, Operand::Number(n)) => items().filter_map(number).any(|v| v > *n),
            (Operator::LessThan, Operand::Number(n)) => items().filter_map(number).any(|v| v < *n),
            (Operator::IsTrue, _) => items().any(|v| v.as_bool() == Some(true) || v.as_str() == Some("true")),
            (Operator::IsFalse, _) => items().any(|v| v.as_bool() == Some(false) || v.as_str() == Some("false")),
            (Operator::OlderThanDays, Operand::Days(d)) => {
                items().filter_map(date).any(|when| age_days(when, today).is_some_and(|age| age >= u64::from(*d)))
            }
            (Operator::NewerThanDays, Operand::Days(d)) => {
                items().filter_map(date).any(|when| age_days(when, today).is_none_or(|age| age < u64::from(*d)))
            }
            // The constructor pairs every check with its value kind, so this is never reached.
            _ => false,
        }
    }
}

/// `a, b, c` as `a, b, or c`.
fn or_list(text: &str) -> String {
    let items: Vec<&str> = text.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
    match items.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => items.join(""),
    }
}

/// Whole days from `when` to `today`. `None` if `when` is after `today`.
fn age_days(when: Date, today: Date) -> Option<u64> {
    today.unix_days().checked_sub(when.unix_days())
}

/// How a rule combines its conditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum MatchMode {
    /// Every condition must pass.
    #[default]
    All,
    /// At least one condition must pass.
    Any,
}

impl MatchMode {
    /// Name used in saved rules.
    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Any => "any",
        }
    }

    /// Combines condition results. With no conditions, both modes pass: every resource
    /// is a finding.
    #[must_use]
    pub fn combine(self, mut passes: impl Iterator<Item = bool>) -> bool {
        match self {
            Self::Any => {
                let mut any_seen = false;
                for pass in passes {
                    if pass {
                        return true;
                    }
                    any_seen = true;
                }
                !any_seen
            }
            _ => passes.all(|p| p),
        }
    }

    /// Looks up a mode by its [`slug`](Self::slug).
    #[must_use]
    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "all" => Some(Self::All),
            "any" => Some(Self::Any),
            _ => None,
        }
    }
}

/// Where a rule looks.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RegionScope {
    /// The regions picked in the app's settings ([`crate::AuditRegions`]).
    Default,
    /// Only these regions. Never empty.
    Only(BTreeSet<Region>),
}

/// A rule's fields as plain text, before checking. The editor fills one in and the config
/// file stores one per rule; [`AuditRule::new`] turns it into a rule.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleDraft {
    /// Stable ID, such as `gp2-volumes`.
    pub id: String,
    /// Name shown in the app.
    pub name: String,
    /// Why the rule exists, or what to do about a finding.
    #[serde(default)]
    pub note: String,
    /// Whether the rule runs.
    pub enabled: bool,
    /// CloudFormation type, such as `AWS::EC2::Volume`.
    pub resource_type: String,
    /// Region codes. Empty means the app's default regions ([`crate::AuditRegions`]).
    #[serde(default)]
    pub regions: Vec<String>,
    /// `all` or `any`.
    #[serde(default = "default_match")]
    pub match_mode: String,
    /// Conditions. None means every resource of the type is a finding.
    #[serde(default)]
    pub conditions: Vec<ConditionDraft>,
    /// Property paths to show with each finding.
    #[serde(default)]
    pub show: Vec<String>,
    /// Read each resource in full (one extra call per resource). Some types return only a
    /// few properties when listed.
    #[serde(default)]
    pub full_details: bool,
    /// JSON object passed to the list call, for types that need a parent (for example a
    /// cluster name). Empty for none.
    #[serde(default)]
    pub list_filter: String,
}

fn default_match() -> String {
    MatchMode::All.slug().to_owned()
}

/// A condition's fields as plain text, before checking.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConditionDraft {
    /// Property path.
    pub path: String,
    /// Check name, an [`Operator::slug`].
    pub op: String,
    /// Value as text. Empty for checks without one.
    #[serde(default)]
    pub value: String,
}

/// A checked audit rule.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "RuleDraft", into = "RuleDraft")]
pub struct AuditRule {
    id: RuleId,
    name: String,
    note: String,
    enabled: bool,
    resource_type: ResourceType,
    regions: RegionScope,
    match_mode: MatchMode,
    conditions: Vec<Condition>,
    show: Vec<PropertyPath>,
    full_details: bool,
    list_filter: Option<String>,
}

impl AuditRule {
    /// Checks a draft and builds the rule.
    ///
    /// # Errors
    ///
    /// Returns the first [`AuditError`] found in the draft.
    pub fn new(draft: &RuleDraft) -> Result<Self, AuditError> {
        let id = RuleId::new(draft.id.trim())?;
        let name = draft.name.trim();
        if name.is_empty() {
            return Err(AuditError::Empty("rule name"));
        }
        check_len(name, "rule name", MAX_TEXT_LEN)?;
        let note = draft.note.trim();
        check_len(note, "note", MAX_TEXT_LEN)?;
        let resource_type = ResourceType::new(draft.resource_type.trim())?;

        let regions: BTreeSet<Region> = draft
            .regions
            .iter()
            .map(|r| r.trim())
            .filter(|r| !r.is_empty())
            .map(|r| Region::new(r).map_err(|_| AuditError::BadRegion(r.to_owned())))
            .collect::<Result<_, _>>()?;
        let regions = if regions.is_empty() { RegionScope::Default } else { RegionScope::Only(regions) };

        let match_mode =
            MatchMode::from_slug(draft.match_mode.trim()).ok_or_else(|| AuditError::UnknownMatchMode(draft.match_mode.clone()))?;

        if draft.conditions.len() > MAX_CONDITIONS {
            return Err(AuditError::TooMany { what: "conditions", max: MAX_CONDITIONS });
        }
        let conditions = draft
            .conditions
            .iter()
            .map(|c| {
                let op = Operator::from_slug(c.op.trim()).ok_or_else(|| AuditError::UnknownOperator(c.op.clone()))?;
                Condition::new(&c.path, op, &c.value)
            })
            .collect::<Result<Vec<_>, _>>()?;

        let show = draft
            .show
            .iter()
            .filter(|s| !s.trim().is_empty())
            .map(|s| PropertyPath::parse(s))
            .collect::<Result<Vec<_>, _>>()?;
        if show.len() > MAX_SHOWN {
            return Err(AuditError::TooMany { what: "shown properties", max: MAX_SHOWN });
        }

        let filter = draft.list_filter.trim();
        let list_filter = if filter.is_empty() {
            None
        } else {
            check_len(filter, "list filter", MAX_TEXT_LEN)?;
            match serde_json::from_str::<Value>(filter) {
                Ok(v @ Value::Object(_)) => Some(v.to_string()),
                Ok(_) => return Err(AuditError::BadListFilter("it is not an object".to_owned())),
                Err(e) => return Err(AuditError::BadListFilter(e.to_string())),
            }
        };

        Ok(Self {
            id,
            name: name.to_owned(),
            note: note.to_owned(),
            enabled: draft.enabled,
            resource_type,
            regions,
            match_mode,
            conditions,
            show,
            full_details: draft.full_details,
            list_filter,
        })
    }

    /// The rule as a draft, for editing or saving.
    #[must_use]
    pub fn to_draft(&self) -> RuleDraft {
        RuleDraft {
            id: self.id.as_str().to_owned(),
            name: self.name.clone(),
            note: self.note.clone(),
            enabled: self.enabled,
            resource_type: self.resource_type.as_str().to_owned(),
            regions: match &self.regions {
                RegionScope::Default => Vec::new(),
                RegionScope::Only(set) => set.iter().map(|r| r.as_str().to_owned()).collect(),
            },
            match_mode: self.match_mode.slug().to_owned(),
            conditions: self
                .conditions
                .iter()
                .map(|c| ConditionDraft {
                    path: c.path.as_str().to_owned(),
                    op: c.op.slug().to_owned(),
                    value: c.value_text.clone(),
                })
                .collect(),
            show: self.show.iter().map(|p| p.as_str().to_owned()).collect(),
            full_details: self.full_details,
            list_filter: self.list_filter.clone().unwrap_or_default(),
        }
    }

    /// Stable ID.
    #[must_use]
    pub const fn id(&self) -> &RuleId {
        &self.id
    }

    /// Name shown in the app.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Why the rule exists. May be empty.
    #[must_use]
    pub fn note(&self) -> &str {
        &self.note
    }

    /// Whether the rule runs.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// The rule with `enabled` set. Builds a new value; rules have no setters.
    #[must_use]
    pub fn with_enabled(&self, enabled: bool) -> Self {
        Self { enabled, ..self.clone() }
    }

    /// The resource type it looks at.
    #[must_use]
    pub const fn resource_type(&self) -> &ResourceType {
        &self.resource_type
    }

    /// Where it looks.
    #[must_use]
    pub const fn regions(&self) -> &RegionScope {
        &self.regions
    }

    /// How conditions combine.
    #[must_use]
    pub const fn match_mode(&self) -> MatchMode {
        self.match_mode
    }

    /// The conditions.
    #[must_use]
    pub fn conditions(&self) -> &[Condition] {
        &self.conditions
    }

    /// Paths shown with each finding.
    #[must_use]
    pub fn shown(&self) -> &[PropertyPath] {
        &self.show
    }

    /// True if each resource is read in full before testing.
    #[must_use]
    pub const fn full_details(&self) -> bool {
        self.full_details
    }

    /// Compact JSON object for the list call, if any.
    #[must_use]
    pub fn list_filter(&self) -> Option<&str> {
        self.list_filter.as_deref()
    }

    /// True if a resource with these properties is a finding on `today`.
    #[must_use]
    pub fn matches(&self, props: &Value, today: Date) -> bool {
        self.match_mode.combine(self.conditions.iter().map(|c| c.test(props, today)))
    }

    /// Text for a finding: each shown path and the values it found, such as
    /// `Size=100, Tags[Key=Name].Value=web`.
    #[must_use]
    pub fn describe(&self, props: &Value) -> String {
        let mut parts = Vec::with_capacity(self.show.len());
        for path in &self.show {
            let values: Vec<String> = path.find(props).into_iter().map(display_value).collect();
            let text = if values.is_empty() { "—".to_owned() } else { values.join(" | ") };
            parts.push(format!("{path}={text}"));
        }
        parts.join(", ")
    }
}

impl TryFrom<RuleDraft> for AuditRule {
    type Error = AuditError;

    fn try_from(draft: RuleDraft) -> Result<Self, Self::Error> {
        Self::new(&draft)
    }
}

impl From<AuditRule> for RuleDraft {
    fn from(rule: AuditRule) -> Self {
        rule.to_draft()
    }
}

/// A property value as short text: scalars as is, objects and lists as compact JSON.
pub(crate) fn display_value(value: &Value) -> String {
    let text = scalar_text(value).unwrap_or_else(|| value.to_string());
    if text.chars().count() > MAX_SHOWN_VALUE_CHARS {
        let mut cut: String = text.chars().take(MAX_SHOWN_VALUE_CHARS).collect();
        cut.push('…');
        cut
    } else {
        text
    }
}

/// Every saved rule, with unique IDs, in the user's order.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(try_from = "RawConfig", into = "RawConfig")]
pub struct AuditConfig {
    rules: Vec<AuditRule>,
}

impl AuditConfig {
    /// Builds a config.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::DuplicateRule`] if two rules share an ID, or
    /// [`AuditError::TooMany`] past [`MAX_RULES`].
    pub fn new(rules: Vec<AuditRule>) -> Result<Self, AuditError> {
        if rules.len() > MAX_RULES {
            return Err(AuditError::TooMany { what: "rules", max: MAX_RULES });
        }
        let mut seen = BTreeSet::new();
        for rule in &rules {
            if !seen.insert(rule.id.clone()) {
                return Err(AuditError::DuplicateRule(rule.id.0.clone()));
            }
        }
        Ok(Self { rules })
    }

    /// All rules, in order.
    #[must_use]
    pub fn rules(&self) -> &[AuditRule] {
        &self.rules
    }

    /// Rules that run.
    pub fn enabled(&self) -> impl Iterator<Item = &AuditRule> {
        self.rules.iter().filter(|r| r.enabled)
    }

    /// The rule with this ID.
    #[must_use]
    pub fn get(&self, id: &RuleId) -> Option<&AuditRule> {
        self.rules.iter().find(|r| &r.id == id)
    }

    /// IDs in use.
    #[must_use]
    pub fn ids(&self) -> BTreeSet<RuleId> {
        self.rules.iter().map(|r| r.id.clone()).collect()
    }

    /// The config with `rule` replacing the rule that had ID `replacing`, or added at the end
    /// when `replacing` is `None` or not found.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::DuplicateRule`] if the new rule's ID is used by another rule.
    pub fn with_rule(&self, replacing: Option<&RuleId>, rule: AuditRule) -> Result<Self, AuditError> {
        let mut rules = self.rules.clone();
        match replacing.and_then(|id| rules.iter().position(|r| &r.id == id)) {
            Some(i) => {
                if let Some(slot) = rules.get_mut(i) {
                    *slot = rule;
                }
            }
            None => rules.push(rule),
        }
        Self::new(rules)
    }

    /// The config without the rule `id`.
    #[must_use]
    pub fn without(&self, id: &RuleId) -> Self {
        Self { rules: self.rules.iter().filter(|r| &r.id != id).cloned().collect() }
    }

    /// The config with rule `id` moved one place up (`up`) or down.
    #[must_use]
    pub fn moved(&self, id: &RuleId, up: bool) -> Self {
        let mut rules = self.rules.clone();
        if let Some(i) = rules.iter().position(|r| &r.id == id) {
            let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < rules.len()) };
            if let Some(j) = j {
                rules.swap(i, j);
            }
        }
        Self { rules }
    }
}

/// The config file. Only used to read and write [`AuditConfig`].
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    version: u32,
    #[serde(default)]
    rules: Vec<RuleDraft>,
}

impl TryFrom<RawConfig> for AuditConfig {
    type Error = AuditError;

    fn try_from(raw: RawConfig) -> Result<Self, Self::Error> {
        if raw.version != CONFIG_VERSION {
            return Err(AuditError::UnknownVersion(raw.version));
        }
        let rules = raw.rules.iter().map(AuditRule::new).collect::<Result<Vec<_>, _>>()?;
        Self::new(rules)
    }
}

impl From<AuditConfig> for RawConfig {
    fn from(config: AuditConfig) -> Self {
        Self { version: CONFIG_VERSION, rules: config.rules.iter().map(AuditRule::to_draft).collect() }
    }
}

/// Example rules a user can add and change. They are starting points, not checks Hawkins
/// runs on its own. Property names follow the CloudFormation schema of each type.
#[must_use]
pub fn example_rules() -> Vec<RuleDraft> {
    struct Ex {
        id: &'static str,
        name: &'static str,
        note: &'static str,
        resource_type: &'static str,
        regions: &'static [&'static str],
        conditions: &'static [(&'static str, Operator, &'static str)],
        show: &'static [&'static str],
    }
    let examples = [
        Ex {
            id: "gp2-volumes",
            name: "gp2 EBS volumes",
            note: "gp3 costs about 20% less per GiB with the same or better speed.",
            resource_type: "AWS::EC2::Volume",
            regions: &[],
            conditions: &[("VolumeType", Operator::Equals, "gp2")],
            show: &["Size", "AvailabilityZone", "Tags[Key=Name].Value"],
        },
        Ex {
            id: "untagged-instances",
            name: "EC2 instances with no tags",
            note: "Untagged instances cannot be split by team or project in cost reports.",
            resource_type: "AWS::EC2::Instance",
            regions: &[],
            conditions: &[("Tags", Operator::Empty, "")],
            show: &["InstanceType"],
        },
        Ex {
            id: "missing-owner-tag",
            name: "EC2 instances without an Owner tag",
            note: "Change the tag key to the one your team uses.",
            resource_type: "AWS::EC2::Instance",
            regions: &[],
            conditions: &[("Tags[Key=Owner].Value", Operator::Missing, "")],
            show: &["InstanceType", "Tags[Key=Name].Value"],
        },
        Ex {
            id: "old-generation-instances",
            name: "Old-generation EC2 instance types",
            note: "Newer generations cost less for the same work.",
            resource_type: "AWS::EC2::Instance",
            regions: &[],
            conditions: &[("InstanceType", Operator::StartsWith, "t2., m3., m4., c3., c4., r3., r4., i2., d2.")],
            show: &["InstanceType", "Tags[Key=Name].Value"],
        },
        Ex {
            id: "nat-gateways",
            name: "NAT gateways",
            note: "Each one bills by the hour plus per GB. Check each is still needed.",
            resource_type: "AWS::EC2::NatGateway",
            regions: &[],
            conditions: &[],
            show: &["ConnectivityType", "SubnetId"],
        },
        Ex {
            id: "logs-never-expire",
            name: "Log groups that keep data forever",
            note: "Set a retention period so old logs stop adding storage cost.",
            resource_type: "AWS::Logs::LogGroup",
            regions: &[],
            conditions: &[("RetentionInDays", Operator::Missing, "")],
            show: &["LogGroupName"],
        },
        Ex {
            id: "lambda-x86",
            name: "Lambda functions not on arm64",
            note: "arm64 (Graviton) costs about 20% less per GB-second.",
            resource_type: "AWS::Lambda::Function",
            regions: &[],
            conditions: &[("Architectures", Operator::NotContains, "arm64")],
            show: &["Runtime", "MemorySize"],
        },
        Ex {
            id: "dynamodb-provisioned",
            name: "DynamoDB tables on provisioned capacity",
            note: "Check that steady traffic justifies provisioned capacity over on-demand.",
            resource_type: "AWS::DynamoDB::Table",
            regions: &[],
            conditions: &[("BillingMode", Operator::NotEquals, "PAY_PER_REQUEST")],
            show: &["ProvisionedThroughput.ReadCapacityUnits", "ProvisionedThroughput.WriteCapacityUnits"],
        },
        Ex {
            id: "ecr-no-lifecycle",
            name: "ECR repositories with no lifecycle policy",
            note: "Old images are kept and billed forever without one.",
            resource_type: "AWS::ECR::Repository",
            regions: &[],
            conditions: &[("LifecyclePolicy", Operator::Missing, "")],
            show: &["RepositoryName"],
        },
        Ex {
            id: "rds-gp2",
            name: "RDS instances on gp2 storage",
            note: "gp3 storage costs less per GiB.",
            resource_type: "AWS::RDS::DBInstance",
            regions: &[],
            conditions: &[("StorageType", Operator::Equals, "gp2")],
            show: &["DBInstanceClass", "AllocatedStorage"],
        },
        Ex {
            id: "s3-no-lifecycle",
            name: "S3 buckets with no lifecycle rules",
            note: "Buckets are listed once for the account, so this rule looks in one region.",
            resource_type: "AWS::S3::Bucket",
            regions: &["us-east-1"],
            conditions: &[("LifecycleConfiguration.Rules", Operator::Empty, "")],
            show: &["BucketName"],
        },
    ];
    examples
        .iter()
        .map(|e| RuleDraft {
            id: e.id.to_owned(),
            name: e.name.to_owned(),
            note: e.note.to_owned(),
            enabled: true,
            resource_type: e.resource_type.to_owned(),
            regions: e.regions.iter().map(|r| (*r).to_owned()).collect(),
            match_mode: MatchMode::All.slug().to_owned(),
            conditions: e
                .conditions
                .iter()
                .map(|(path, op, value)| ConditionDraft {
                    path: (*path).to_owned(),
                    op: op.slug().to_owned(),
                    value: (*value).to_owned(),
                })
                .collect(),
            show: e.show.iter().map(|s| (*s).to_owned()).collect(),
            // Listing returns only some properties for many types; reading in full is safer.
            full_details: true,
            list_filter: String::new(),
        })
        .collect()
}

/// One property in a resource type's schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertyInfo {
    name: String,
    kind: String,
    description: String,
    read_only: bool,
}

impl PropertyInfo {
    /// Property name, usable as the first part of a path.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// JSON type, such as `string` or `array`, or empty if the schema does not say.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// Schema description. May be empty.
    #[must_use]
    pub fn description(&self) -> &str {
        &self.description
    }

    /// True if AWS sets it (for example an ARN or a creation time).
    #[must_use]
    pub const fn is_read_only(&self) -> bool {
        self.read_only
    }
}

/// The parts of a CloudFormation resource schema that help write a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceSchema {
    resource_type: ResourceType,
    properties: Vec<PropertyInfo>,
    can_list: bool,
    list_inputs: Vec<String>,
}

impl ResourceSchema {
    /// Reads a schema document as returned by `cloudformation:DescribeType`.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::BadSchema`] if the text is not a JSON object.
    pub fn parse(resource_type: ResourceType, schema: &str) -> Result<Self, AuditError> {
        let doc: Value = serde_json::from_str(schema).map_err(|e| AuditError::BadSchema(e.to_string()))?;
        if !doc.is_object() {
            return Err(AuditError::BadSchema("not an object".to_owned()));
        }
        let pointer_names = |key: &str| -> BTreeSet<String> {
            doc.get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter_map(|p| p.strip_prefix("/properties/"))
                .map(str::to_owned)
                .collect()
        };
        let read_only = pointer_names("readOnlyProperties");
        let mut properties: Vec<PropertyInfo> = doc
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(name, spec)| PropertyInfo {
                name: name.clone(),
                kind: spec.get("type").and_then(scalar_text).unwrap_or_default(),
                description: spec.get("description").and_then(Value::as_str).unwrap_or_default().to_owned(),
                read_only: read_only.contains(name),
            })
            .collect();
        properties.sort_by(|a, b| a.name.cmp(&b.name));
        let list = doc.get("handlers").and_then(|h| h.get("list"));
        let list_inputs = list
            .and_then(|l| l.get("handlerSchema"))
            .and_then(|s| s.get("required"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        Ok(Self { resource_type, properties, can_list: list.is_some(), list_inputs })
    }

    /// The type.
    #[must_use]
    pub const fn resource_type(&self) -> &ResourceType {
        &self.resource_type
    }

    /// Top-level properties, by name.
    #[must_use]
    pub fn properties(&self) -> &[PropertyInfo] {
        &self.properties
    }

    /// True if the type can be listed, which an audit rule needs.
    #[must_use]
    pub const fn can_list(&self) -> bool {
        self.can_list
    }

    /// Fields the list call needs in the rule's list filter, if any.
    #[must_use]
    pub fn list_inputs(&self) -> &[String] {
        &self.list_inputs
    }
}

/// One resource a rule matched.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    rule: RuleId,
    rule_name: String,
    region: Region,
    resource_id: String,
    resource_type: ResourceType,
    detail: String,
    properties: Vec<(String, String)>,
}

impl Finding {
    /// Builds a finding. `properties` is the resource as Cloud Control returned it; it is
    /// kept flattened (see [`flatten_properties`]) so the app can show every value.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Empty`] if `resource_id` is empty.
    pub fn new(
        rule: &AuditRule,
        region: Region,
        resource_id: &str,
        detail: &str,
        properties: &Value,
    ) -> Result<Self, AuditError> {
        if resource_id.trim().is_empty() {
            return Err(AuditError::Empty("resource id"));
        }
        Ok(Self {
            rule: rule.id.clone(),
            rule_name: rule.name.clone(),
            region,
            resource_id: resource_id.to_owned(),
            resource_type: rule.resource_type.clone(),
            detail: detail.to_owned(),
            properties: flatten_properties(properties),
        })
    }

    /// Every property of the resource as `(path, value)`, in path order.
    #[must_use]
    pub fn properties(&self) -> &[(String, String)] {
        &self.properties
    }

    /// The rule that matched.
    #[must_use]
    pub const fn rule(&self) -> &RuleId {
        &self.rule
    }

    /// The rule's name when the audit ran.
    #[must_use]
    pub fn rule_name(&self) -> &str {
        &self.rule_name
    }

    /// Region of the resource.
    #[must_use]
    pub const fn region(&self) -> &Region {
        &self.region
    }

    /// The resource's primary identifier.
    #[must_use]
    pub fn resource_id(&self) -> &str {
        &self.resource_id
    }

    /// The resource's type.
    #[must_use]
    pub const fn resource_type(&self) -> &ResourceType {
        &self.resource_type
    }

    /// The rule's shown properties for this resource.
    #[must_use]
    pub fn detail(&self) -> &str {
        &self.detail
    }
}

/// Most property rows kept per finding. A resource with more is cut off, with a last row
/// saying how many were left out.
pub const MAX_PROPERTY_ROWS: usize = 500;

/// Flattens resource properties into `(path, value)` rows, using the same path forms a rule
/// condition uses: `Field.Inner` and `List[0]`. Object keys come out sorted, so the order is
/// stable. Empty objects and lists show as `{}` and `[]`.
#[must_use]
pub fn flatten_properties(props: &Value) -> Vec<(String, String)> {
    fn walk(path: &str, value: &Value, out: &mut Vec<(String, String)>, total: &mut usize) {
        match value {
            Value::Object(map) if !map.is_empty() => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                for key in keys {
                    let next = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
                    if let Some(inner) = map.get(key) {
                        walk(&next, inner, out, total);
                    }
                }
            }
            Value::Array(items) if !items.is_empty() => {
                for (i, inner) in items.iter().enumerate() {
                    walk(&format!("{path}[{i}]"), inner, out, total);
                }
            }
            // A bare value at the top has no path to show.
            _ if path.is_empty() => {}
            _ => {
                *total = total.saturating_add(1);
                if out.len() < MAX_PROPERTY_ROWS {
                    let text = match value {
                        Value::Object(_) => "{}".to_owned(),
                        Value::Array(_) => "[]".to_owned(),
                        other => display_value(other),
                    };
                    out.push((path.to_owned(), text));
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut total = 0_usize;
    walk("", props, &mut out, &mut total);
    if total > out.len() {
        out.push(("…".to_owned(), format!("{} more properties not shown", total - out.len())));
    }
    out
}

/// A part of the audit that failed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ScanError {
    rule: Option<RuleId>,
    region: Option<Region>,
    message: String,
}

impl ScanError {
    /// Builds an error. `rule` is `None` when the failure is not tied to one rule, such as
    /// reading the region list.
    #[must_use]
    pub fn new(rule: Option<RuleId>, region: Option<Region>, message: &str) -> Self {
        Self { rule, region, message: message.to_owned() }
    }

    /// The rule, if the failure belongs to one.
    #[must_use]
    pub const fn rule(&self) -> Option<&RuleId> {
        self.rule.as_ref()
    }

    /// The region, if the failure belongs to one.
    #[must_use]
    pub const fn region(&self) -> Option<&Region> {
        self.region.as_ref()
    }

    /// What went wrong.
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(rule) = &self.rule {
            write!(f, "{rule} ")?;
        }
        if let Some(region) = &self.region {
            write!(f, "in {region} ")?;
        }
        f.write_str(&self.message)
    }
}

/// Audit result for one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditReport {
    findings: Vec<Finding>,
    rules_run: BTreeSet<RuleId>,
    resources_checked: u64,
    errors: Vec<ScanError>,
    refused_regions: BTreeSet<Region>,
}

impl AuditReport {
    /// Builds a report. Findings and errors are sorted and de-duplicated. `refused_regions`
    /// are regions where AWS denied every scan, such as regions an organization blocks.
    #[must_use]
    pub fn new(
        mut findings: Vec<Finding>,
        rules_run: BTreeSet<RuleId>,
        resources_checked: u64,
        mut errors: Vec<ScanError>,
        refused_regions: BTreeSet<Region>,
    ) -> Self {
        findings.sort();
        findings.dedup();
        errors.sort();
        errors.dedup();
        Self { findings, rules_run, resources_checked, errors, refused_regions }
    }

    /// Regions where AWS denied access to every scan, so they were skipped. Not errors:
    /// usually the account or organization does not allow those regions.
    #[must_use]
    pub const fn refused_regions(&self) -> &BTreeSet<Region> {
        &self.refused_regions
    }

    /// All findings, sorted by rule, region, then resource.
    #[must_use]
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// Findings of one rule.
    pub fn of_rule<'a>(&'a self, rule: &'a RuleId) -> impl Iterator<Item = &'a Finding> {
        self.findings.iter().filter(move |f| &f.rule == rule)
    }

    /// Finding count per rule. Rules with none are left out.
    #[must_use]
    pub fn count_by_rule(&self) -> BTreeMap<RuleId, usize> {
        let mut counts = BTreeMap::new();
        for finding in &self.findings {
            *counts.entry(finding.rule.clone()).or_insert(0) += 1;
        }
        counts
    }

    /// Rules that ran.
    #[must_use]
    pub const fn rules_run(&self) -> &BTreeSet<RuleId> {
        &self.rules_run
    }

    /// Resources tested across all rules and regions.
    #[must_use]
    pub const fn resources_checked(&self) -> u64 {
        self.resources_checked
    }

    /// Parts of the audit that failed.
    #[must_use]
    pub fn errors(&self) -> &[ScanError] {
        &self.errors
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn today() -> Date {
        let Ok(d) = Date::new(2026, 12, 14) else { panic!("date valid") };
        d
    }

    fn cond(path: &str, op: Operator, value: &str) -> Condition {
        match Condition::new(path, op, value) {
            Ok(c) => c,
            Err(e) => panic!("condition {path} {op} {value}: {e}"),
        }
    }

    fn volume() -> Value {
        json!({
            "VolumeType": "gp2",
            "Size": 100,
            "Encrypted": false,
            "CreateTime": "2026-01-02T03:04:05Z",
            "Tags": [{"Key": "Name", "Value": "web"}, {"Key": "env", "Value": "dev"}],
            "Architectures": ["x86_64"],
            "Empty": [],
        })
    }

    #[test]
    fn properties_flatten_to_sorted_paths() {
        let props = json!({"Size": 8, "Tags": [{"Key": "Name", "Value": "web"}], "Empty": {}, "Ebs": {"Iops": 3000, "Type": "gp3"}});
        let rows = flatten_properties(&props);
        let paths: Vec<&str> = rows.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["Ebs.Iops", "Ebs.Type", "Empty", "Size", "Tags[0].Key", "Tags[0].Value"]);
        assert_eq!(rows.get(2).map(|(_, v)| v.as_str()), Some("{}"));
        assert_eq!(rows.get(5).map(|(_, v)| v.as_str()), Some("web"));
    }

    #[test]
    fn paths_parse_and_find_values() {
        let v = volume();
        let find = |p: &str| -> Vec<Value> {
            let Ok(path) = PropertyPath::parse(p) else { panic!("path {p} parses") };
            path.find(&v).into_iter().cloned().collect()
        };
        assert_eq!(find("VolumeType"), [json!("gp2")]);
        assert_eq!(find("Tags[Key=Name].Value"), [json!("web")]);
        assert_eq!(find("Tags[*].Key"), [json!("Name"), json!("env")]);
        assert_eq!(find("Tags[1].Value"), [json!("dev")]);
        assert!(find("Tags[Key=Owner].Value").is_empty());
        assert!(find("Nope.Deeper").is_empty());
    }

    #[test]
    fn bad_paths_are_rejected() {
        for bad in ["", "a..b", "a[", "a[x y]", "a]b", "a b", "[0]", "a[0]b"] {
            assert!(PropertyPath::parse(bad).is_err(), "{bad:?} should fail");
        }
        assert!(PropertyPath::parse("Tags[Key=aws:cloudformation.stack-name].Value").is_ok());
    }

    #[test]
    fn checks_follow_their_meaning() {
        let v = volume();
        let t = today();
        let pass = |path: &str, op, value: &str| cond(path, op, value).test(&v, t);
        assert!(pass("VolumeType", Operator::Equals, "gp2"));
        assert!(!pass("VolumeType", Operator::NotEquals, "gp2"));
        assert!(pass("Missing", Operator::NotEquals, "gp2"), "missing passes a negative check");
        assert!(pass("Missing", Operator::Missing, ""));
        assert!(pass("Empty", Operator::Empty, ""));
        assert!(pass("Missing", Operator::Empty, ""));
        assert!(!pass("Tags", Operator::Empty, ""));
        assert!(pass("Size", Operator::GreaterThan, "50"));
        assert!(!pass("Size", Operator::LessThan, "50"));
        assert!(pass("Encrypted", Operator::IsFalse, ""));
        assert!(pass("Architectures", Operator::NotContains, "arm64"));
        assert!(pass("Architectures", Operator::OneOf, "x86_64, arm64"));
        assert!(pass("VolumeType", Operator::StartsWith, "io, gp"));
        assert!(pass("CreateTime", Operator::OlderThanDays, "300"));
        assert!(!pass("CreateTime", Operator::OlderThanDays, "400"));
        assert!(pass("CreateTime", Operator::NewerThanDays, "400"));
    }

    #[test]
    fn unix_times_count_as_dates() {
        let t = today();
        let secs = (t.unix_days() - 10) * SECS_PER_DAY;
        let v = json!({"s": secs, "ms": secs * 1000});
        assert!(cond("s", Operator::OlderThanDays, "10").test(&v, t));
        assert!(cond("ms", Operator::OlderThanDays, "10").test(&v, t));
        assert!(!cond("ms", Operator::OlderThanDays, "11").test(&v, t));
    }

    #[test]
    fn values_are_checked_against_the_operator() {
        assert_eq!(Condition::new("a", Operator::Equals, " "), Err(AuditError::MissingValue("equals")));
        assert_eq!(Condition::new("a", Operator::Missing, "x"), Err(AuditError::UnexpectedValue("is missing")));
        assert!(matches!(Condition::new("a", Operator::GreaterThan, "ten"), Err(AuditError::BadNumber(_))));
        assert!(matches!(Condition::new("a", Operator::OlderThanDays, "-1"), Err(AuditError::BadDays(_))));
        assert!(matches!(Condition::new("a", Operator::OneOf, " , "), Err(AuditError::MissingValue(_))));
    }

    #[test]
    fn match_modes_combine_conditions() {
        let mut draft = RuleDraft {
            id: "r".to_owned(),
            name: "R".to_owned(),
            enabled: true,
            resource_type: "AWS::EC2::Volume".to_owned(),
            match_mode: "all".to_owned(),
            conditions: vec![
                ConditionDraft { path: "VolumeType".to_owned(), op: "equals".to_owned(), value: "gp2".to_owned() },
                ConditionDraft { path: "Size".to_owned(), op: "less-than".to_owned(), value: "10".to_owned() },
            ],
            show: vec!["Size".to_owned(), "Tags[Key=Name].Value".to_owned(), "Nope".to_owned()],
            ..RuleDraft::default()
        };
        let Ok(all) = AuditRule::new(&draft) else { panic!("rule builds") };
        assert!(!all.matches(&volume(), today()));
        draft.match_mode = "any".to_owned();
        let Ok(any) = AuditRule::new(&draft) else { panic!("rule builds") };
        assert!(any.matches(&volume(), today()));
        assert_eq!(any.describe(&volume()), "Size=100, Tags[Key=Name].Value=web, Nope=—");
    }

    #[test]
    fn examples_are_valid_and_round_trip() {
        let rules: Result<Vec<_>, _> = example_rules().iter().map(AuditRule::new).collect();
        let Ok(rules) = rules else { panic!("examples valid: {rules:?}") };
        let Ok(config) = AuditConfig::new(rules) else { panic!("unique ids") };
        let Ok(text) = serde_json::to_string(&config) else { panic!("encodes") };
        let back: Result<AuditConfig, _> = serde_json::from_str(&text);
        assert_eq!(back.ok(), Some(config));
    }

    /// Each example flags a wasteful resource and passes a good one. The samples follow the
    /// shape Cloud Control `GetResource` returns: properties AWS has no value for are left out.
    #[test]
    fn examples_flag_waste_and_pass_good_resources() {
        let tag = |k: &str, v: &str| json!({"Key": k, "Value": v});
        let cases: Vec<(&str, Value, Value)> = vec![
            ("gp2-volumes", json!({"VolumeId": "vol-1", "VolumeType": "gp2", "Size": 8}), json!({"VolumeType": "gp3"})),
            ("untagged-instances", json!({"InstanceId": "i-1", "InstanceType": "t3.micro"}), json!({"Tags": [tag("Name", "web")]})),
            ("untagged-instances", json!({"Tags": []}), json!({"Tags": [tag("Owner", "me")]})),
            ("missing-owner-tag", json!({"Tags": [tag("Name", "web")]}), json!({"Tags": [tag("Owner", "me")]})),
            ("missing-owner-tag", json!({"InstanceType": "t3.micro"}), json!({"Tags": [tag("Owner", "me"), tag("Name", "x")]})),
            ("old-generation-instances", json!({"InstanceType": "m4.large"}), json!({"InstanceType": "m7g.large"})),
            ("old-generation-instances", json!({"InstanceType": "t2.micro"}), json!({"InstanceType": "t3.micro"})),
            ("logs-never-expire", json!({"LogGroupName": "/aws/lambda/x", "Arn": "arn"}), json!({"RetentionInDays": 30})),
            ("lambda-x86", json!({"FunctionName": "f", "Architectures": ["x86_64"]}), json!({"Architectures": ["arm64"]})),
            ("lambda-x86", json!({"FunctionName": "f"}), json!({"Architectures": ["arm64"]})),
            ("dynamodb-provisioned", json!({"BillingMode": "PROVISIONED"}), json!({"BillingMode": "PAY_PER_REQUEST"})),
            ("dynamodb-provisioned", json!({"TableName": "t"}), json!({"BillingMode": "PAY_PER_REQUEST"})),
            (
                "ecr-no-lifecycle",
                json!({"RepositoryName": "r"}),
                json!({"LifecyclePolicy": {"LifecyclePolicyText": "{}", "RegistryId": "1"}}),
            ),
            ("rds-gp2", json!({"StorageType": "gp2", "AllocatedStorage": "100"}), json!({"StorageType": "gp3"})),
            ("s3-no-lifecycle", json!({"BucketName": "b"}), json!({"LifecycleConfiguration": {"Rules": [{"Status": "Enabled"}]}})),
            ("s3-no-lifecycle", json!({"LifecycleConfiguration": {"Rules": []}}), json!({"LifecycleConfiguration": {"Rules": [{"Id": "x"}]}})),
        ];
        let rules: Vec<AuditRule> = example_rules().iter().filter_map(|d| AuditRule::new(d).ok()).collect();
        let find = |id: &str| rules.iter().find(|r| r.id().as_str() == id).cloned();
        for (id, waste, good) in cases {
            let Some(rule) = find(id) else { panic!("no example {id}") };
            assert!(rule.matches(&waste, today()), "{id} should flag {waste}");
            assert!(!rule.matches(&good, today()), "{id} should pass {good}");
        }
        let Some(nat) = find("nat-gateways") else { panic!("no nat example") };
        assert!(nat.matches(&json!({"NatGatewayId": "nat-1"}), today()), "no conditions lists every gateway");
    }

    #[test]
    fn config_file_is_validated() {
        let dup = r#"{"version":1,"rules":[
            {"id":"a","name":"A","enabled":true,"resource_type":"AWS::EC2::Volume"},
            {"id":"a","name":"B","enabled":true,"resource_type":"AWS::EC2::Volume"}]}"#;
        assert!(serde_json::from_str::<AuditConfig>(dup).is_err());
        let unknown = r#"{"version":1,"rules":[],"extra":1}"#;
        assert!(serde_json::from_str::<AuditConfig>(unknown).is_err());
        let old = r#"{"disabled":[],"limits":{}}"#;
        assert!(serde_json::from_str::<AuditConfig>(old).is_err());
        let bad_type = r#"{"version":1,"rules":[{"id":"a","name":"A","enabled":true,"resource_type":"EC2 Volume"}]}"#;
        assert!(serde_json::from_str::<AuditConfig>(bad_type).is_err());
        let filter = r#"{"version":1,"rules":[{"id":"a","name":"A","enabled":true,"resource_type":"AWS::EKS::Nodegroup","list_filter":"[1]"}]}"#;
        assert!(serde_json::from_str::<AuditConfig>(filter).is_err());
    }

    #[test]
    fn ids_come_from_names() {
        let taken = BTreeSet::from([RuleId::from_name("x", &BTreeSet::new())]);
        assert_eq!(RuleId::from_name("Old  EBS snapshots!", &BTreeSet::new()).as_str(), "old-ebs-snapshots");
        assert_eq!(RuleId::from_name("X", &taken).as_str(), "x-2");
        assert_eq!(RuleId::from_name("!!!", &BTreeSet::new()).as_str(), "rule");
    }

    #[test]
    fn config_edits_keep_ids_unique() {
        let rules: Result<Vec<_>, _> = example_rules().iter().take(2).map(AuditRule::new).collect();
        let Ok(rules) = rules else { panic!("valid") };
        let Ok(config) = AuditConfig::new(rules.clone()) else { panic!("valid") };
        let Some(first) = rules.first() else { panic!("two rules") };
        assert!(config.with_rule(None, first.clone()).is_err(), "adding a duplicate fails");
        let Ok(same) = config.with_rule(Some(first.id()), first.with_enabled(false)) else { panic!("replace works") };
        assert_eq!(same.enabled().count(), 1);
        let moved = config.moved(first.id(), false);
        assert_eq!(moved.rules().get(1).map(AuditRule::id), Some(first.id()));
        assert_eq!(config.without(first.id()).rules().len(), 1);
    }

    #[test]
    fn schema_lists_properties() {
        let Ok(t) = ResourceType::new("AWS::EKS::Nodegroup") else { panic!("type valid") };
        let schema = r#"{"properties":{"B":{"type":"string","description":"b"},"A":{"type":"array"}},
            "readOnlyProperties":["/properties/B"],
            "handlers":{"list":{"handlerSchema":{"required":["ClusterName"]}}}}"#;
        let Ok(s) = ResourceSchema::parse(t, schema) else { panic!("schema parses") };
        let names: Vec<&str> = s.properties().iter().map(PropertyInfo::name).collect();
        assert_eq!(names, ["A", "B"]);
        assert!(s.properties().iter().any(|p| p.name() == "B" && p.is_read_only()));
        assert!(s.can_list());
        assert_eq!(s.list_inputs(), ["ClusterName"]);
    }

    #[test]
    fn resource_types_need_three_parts() {
        assert!(ResourceType::new("AWS::EC2::Volume").is_ok());
        for bad in ["AWS::EC2", "AWS::EC2::Vol ume", "AWS::::Volume", "aws:ec2:volume"] {
            assert!(ResourceType::new(bad).is_err(), "{bad}");
        }
    }
}
