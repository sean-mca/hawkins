//! Sample resources for the rule builder.
//!
//! The builder reads a few real resources of a type and shows them next to the rule. From
//! them it learns which fields exist, how often they are set, their common values, and their
//! kind ([`profile_fields`]), so the user picks fields and values instead of typing paths.
//! Every edit is tested on the sample at once, with no AWS call ([`explain`]).
//!
//! Paths come out in the same form a condition uses. A list of `{Key, Value}` items, such as
//! `Tags`, gives one field per key: `Tags[Key=Owner].Value`, shown as `Tag Owner`.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::audit::{AuditError, Condition, MatchMode, Operator, PropertyPath, ResourceType, date, scalar_text};
use crate::calendar::Date;
use crate::ids::Region;

/// Most resources in one sample.
pub const MAX_SAMPLE: usize = 25;
/// Most common values kept per field.
pub const MAX_TOP_VALUES: usize = 8;
/// Most fields learned from one sample. Wide resources are cut off here.
pub const MAX_FIELDS: usize = 600;
/// Most different values counted per field. Rarer values past this are not counted.
const MAX_DISTINCT: usize = 200;
/// Most characters of a rule summary used as a default name.
const MAX_NAME_CHARS: usize = 120;

/// One sampled resource: what the list call gave, and the full read if it worked.
#[derive(Debug, Clone, PartialEq)]
pub struct SampleResource {
    id: String,
    listed: Value,
    full: Option<Value>,
}

impl SampleResource {
    /// A sampled resource.
    ///
    /// # Errors
    ///
    /// Returns [`AuditError::Empty`] if `id` is empty.
    pub fn new(id: &str, listed: Value, full: Option<Value>) -> Result<Self, AuditError> {
        let id = id.trim();
        if id.is_empty() {
            return Err(AuditError::Empty("resource ID"));
        }
        Ok(Self { id: id.to_owned(), listed, full })
    }

    /// The resource's identifier.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The properties the audit tests: the full read if the rule reads in full and the read
    /// worked, else what the list call gave.
    #[must_use]
    pub fn props(&self, full_details: bool) -> &Value {
        match &self.full {
            Some(full) if full_details => full,
            _ => &self.listed,
        }
    }

    /// True if the full read worked.
    #[must_use]
    pub const fn has_full(&self) -> bool {
        self.full.is_some()
    }
}

/// A few resources of one type in one region.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    resource_type: ResourceType,
    region: Region,
    resources: Vec<SampleResource>,
    more: bool,
    failed_reads: usize,
}

impl Sample {
    /// A sample. `more` says the type has more resources than were sampled. `failed_reads`
    /// counts full reads that did not work. At most [`MAX_SAMPLE`] resources are kept.
    #[must_use]
    pub fn new(
        resource_type: ResourceType,
        region: Region,
        mut resources: Vec<SampleResource>,
        more: bool,
        failed_reads: usize,
    ) -> Self {
        let more = more || resources.len() > MAX_SAMPLE;
        resources.truncate(MAX_SAMPLE);
        Self { resource_type, region, resources, more, failed_reads }
    }

    /// The type sampled.
    #[must_use]
    pub const fn resource_type(&self) -> &ResourceType {
        &self.resource_type
    }

    /// The region sampled.
    #[must_use]
    pub const fn region(&self) -> &Region {
        &self.region
    }

    /// The sampled resources, in list order.
    #[must_use]
    pub fn resources(&self) -> &[SampleResource] {
        &self.resources
    }

    /// True if the type has more resources than the sample holds.
    #[must_use]
    pub const fn has_more(&self) -> bool {
        self.more
    }

    /// Full reads that did not work. Those resources are tested on their listed properties.
    #[must_use]
    pub const fn failed_reads(&self) -> usize {
        self.failed_reads
    }

    /// Fields learned from the properties the audit would test.
    #[must_use]
    pub fn fields(&self, full_details: bool) -> Vec<FieldProfile> {
        let props: Vec<&Value> = self.resources.iter().map(|r| r.props(full_details)).collect();
        profile_fields(&props)
    }

    /// Whether the rule's paths need full reads, judged from the sample:
    /// `Some(true)` if a path finds values in a full read that the list call lacked,
    /// `Some(false)` if the list call had them all, `None` if no full read worked.
    #[must_use]
    pub fn needs_full_read<'p>(&self, paths: impl IntoIterator<Item = &'p PropertyPath>) -> Option<bool> {
        let paths: Vec<&PropertyPath> = paths.into_iter().collect();
        let mut judged = false;
        for resource in &self.resources {
            let Some(full) = &resource.full else { continue };
            judged = true;
            if paths.iter().any(|p| !p.find(full).is_empty() && p.find(&resource.listed).is_empty()) {
                return Some(true);
            }
        }
        judged.then_some(false)
    }
}

/// What a check result says about one sampled resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    passed: bool,
    found: Vec<String>,
}

impl Check {
    /// True if the condition passed.
    #[must_use]
    pub const fn passed(&self) -> bool {
        self.passed
    }

    /// The values the condition's path found, as short text.
    #[must_use]
    pub fn found(&self) -> &[String] {
        &self.found
    }
}

/// Why a resource matches a rule or not: one [`Check`] per condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Explanation {
    matched: bool,
    checks: Vec<Check>,
}

impl Explanation {
    /// True if the resource would be a finding.
    #[must_use]
    pub const fn matched(&self) -> bool {
        self.matched
    }

    /// One result per condition, in order.
    #[must_use]
    pub fn checks(&self) -> &[Check] {
        &self.checks
    }
}

/// Tests each condition on `props` and combines them as `mode` says.
#[must_use]
pub fn explain(conditions: &[Condition], mode: MatchMode, props: &Value, today: Date) -> Explanation {
    let checks: Vec<Check> =
        conditions.iter().map(|c| Check { passed: c.test(props, today), found: c.found(props) }).collect();
    Explanation { matched: mode.combine(checks.iter().map(|c| c.passed)), checks }
}

/// What kind of values a field holds, judged from the sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum FieldKind {
    /// Text.
    Text,
    /// Numbers.
    Number,
    /// `true` or `false`.
    Bool,
    /// Dates or times, such as `2024-05-01T10:00:00Z`.
    Date,
    /// An object or list with nothing inside in every sampled resource.
    Empty,
}

impl FieldKind {
    /// The checks that make sense for this kind, most useful first.
    #[must_use]
    pub const fn operators(self) -> &'static [Operator] {
        match self {
            Self::Number => &[
                Operator::GreaterThan,
                Operator::LessThan,
                Operator::Equals,
                Operator::NotEquals,
                Operator::Missing,
                Operator::Exists,
            ],
            Self::Bool => &[Operator::IsTrue, Operator::IsFalse, Operator::Missing, Operator::Exists],
            Self::Date => &[Operator::OlderThanDays, Operator::NewerThanDays, Operator::Missing, Operator::Exists],
            Self::Empty => &[Operator::Empty, Operator::NotEmpty, Operator::Missing, Operator::Exists],
            _ => &[
                Operator::Equals,
                Operator::NotEquals,
                Operator::OneOf,
                Operator::NotOneOf,
                Operator::Contains,
                Operator::NotContains,
                Operator::StartsWith,
                Operator::Missing,
                Operator::Exists,
                Operator::Empty,
                Operator::NotEmpty,
            ],
        }
    }

    /// A word for the kind.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Number => "number",
            Self::Bool => "true/false",
            Self::Date => "date",
            Self::Empty => "empty",
            _ => "text",
        }
    }
}

/// One field seen in a sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldProfile {
    path: String,
    label: String,
    kind: FieldKind,
    set_in: usize,
    of: usize,
    top: Vec<(String, usize)>,
}

impl FieldProfile {
    /// The path, in condition form, such as `Tags[Key=Owner].Value`.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// The path in plain words, such as `Tag Owner`.
    #[must_use]
    pub fn label(&self) -> &str {
        &self.label
    }

    /// What kind of values it holds.
    #[must_use]
    pub const fn kind(&self) -> FieldKind {
        self.kind
    }

    /// How many sampled resources have it.
    #[must_use]
    pub const fn set_in(&self) -> usize {
        self.set_in
    }

    /// How many resources were sampled.
    #[must_use]
    pub const fn of(&self) -> usize {
        self.of
    }

    /// The most common values and how many resources hold each, most common first.
    #[must_use]
    pub fn top_values(&self) -> &[(String, usize)] {
        &self.top
    }

    /// True if it is a tag (`Tags[Key=…].Value`).
    #[must_use]
    pub fn is_tag(&self) -> bool {
        self.path.starts_with("Tags[Key=")
    }
}

/// What the walk saw for one path in one resource.
#[derive(Default)]
struct Seen {
    present: bool,
    values: Vec<Value>,
}

/// Every field in `props` with its scalar values as whole text, by path in condition form.
/// A path with an empty object or list is present with no values.
#[must_use]
pub fn field_values(props: &Value) -> BTreeMap<String, Vec<String>> {
    let mut seen: BTreeMap<String, Seen> = BTreeMap::new();
    walk("", props, &mut seen);
    seen.into_iter().map(|(path, s)| (path, s.values.iter().map(full_text).collect())).collect()
}

fn walk(path: &str, value: &Value, out: &mut BTreeMap<String, Seen>) {
    if out.len() >= MAX_FIELDS && !out.contains_key(path) {
        return;
    }
    let join = |name: &str| if path.is_empty() { name.to_owned() } else { format!("{path}.{name}") };
    match value {
        Value::Null => {}
        Value::Object(map) => {
            if map.is_empty() {
                mark(path, out);
            }
            for (key, inner) in map {
                walk(&join(key), inner, out);
            }
        }
        Value::Array(items) => {
            if items.is_empty() {
                mark(path, out);
            } else if items.iter().all(is_key_value) {
                // `Tags[Key=Owner].Value`, and any other fields of the item next to it.
                for item in items {
                    let Some(map) = item.as_object() else { continue };
                    let Some(key) = map.get("Key").and_then(scalar_text) else { continue };
                    if key.contains([']', '[']) {
                        continue;
                    }
                    for (field, inner) in map.iter().filter(|(f, _)| f.as_str() != "Key") {
                        walk(&format!("{path}[Key={key}].{field}"), inner, out);
                    }
                }
            } else {
                for item in items {
                    match item {
                        // Lists at the end of a path are tested item by item.
                        Value::String(_) | Value::Number(_) | Value::Bool(_) => push(path, item, out),
                        other => walk(&format!("{path}[*]"), other, out),
                    }
                }
            }
        }
        scalar if !path.is_empty() => push(path, scalar, out),
        _ => {}
    }
}

/// A scalar's whole text, so it can be used as a condition value.
fn full_text(value: &Value) -> String {
    scalar_text(value).unwrap_or_else(|| value.to_string())
}

fn is_key_value(item: &Value) -> bool {
    item.get("Key").is_some_and(Value::is_string)
}

fn mark(path: &str, out: &mut BTreeMap<String, Seen>) {
    if !path.is_empty() {
        out.entry(path.to_owned()).or_default().present = true;
    }
}

fn push(path: &str, value: &Value, out: &mut BTreeMap<String, Seen>) {
    let seen = out.entry(path.to_owned()).or_default();
    seen.present = true;
    seen.values.push(value.clone());
}

/// Counts for one path across the sample.
#[derive(Default)]
struct Tally {
    set_in: usize,
    counts: BTreeMap<String, usize>,
    numbers: usize,
    bools: usize,
    dates: usize,
    strings: usize,
}

/// Learns the fields of the sampled resources: path, kind, how often set, common values.
/// Fields come out with the most often set first, then by path.
#[must_use]
pub fn profile_fields(samples: &[&Value]) -> Vec<FieldProfile> {
    let mut tallies: BTreeMap<String, Tally> = BTreeMap::new();
    for props in samples {
        let mut seen: BTreeMap<String, Seen> = BTreeMap::new();
        walk("", props, &mut seen);
        for (path, s) in seen {
            if !s.present {
                continue;
            }
            if tallies.len() >= MAX_FIELDS && !tallies.contains_key(&path) {
                continue;
            }
            let tally = tallies.entry(path).or_default();
            tally.set_in = tally.set_in.saturating_add(1);
            // Count each value once per resource.
            let distinct: BTreeSet<String> = s.values.iter().map(full_text).collect();
            for value in &s.values {
                match value {
                    Value::Number(_) => tally.numbers += 1,
                    Value::Bool(_) => tally.bools += 1,
                    Value::String(_) if date(value).is_some() && looks_like_date(value) => tally.dates += 1,
                    _ => tally.strings += 1,
                }
            }
            for text in distinct {
                let known = tally.counts.contains_key(&text);
                if known || tally.counts.len() < MAX_DISTINCT {
                    *tally.counts.entry(text).or_insert(0) += 1;
                }
            }
        }
    }
    let of = samples.len();
    let mut fields: Vec<FieldProfile> = tallies
        .into_iter()
        .map(|(path, t)| {
            let kind = match (t.strings, t.numbers, t.bools, t.dates) {
                (0, 0, 0, 0) => FieldKind::Empty,
                (0, _, 0, 0) => FieldKind::Number,
                (0, 0, _, 0) => FieldKind::Bool,
                (0, 0, 0, _) => FieldKind::Date,
                _ => FieldKind::Text,
            };
            let mut top: Vec<(String, usize)> = t.counts.into_iter().collect();
            top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            top.truncate(MAX_TOP_VALUES);
            FieldProfile { label: field_label(&path), path, kind, set_in: t.set_in, of, top }
        })
        .collect();
    fields.sort_by(|a, b| b.set_in.cmp(&a.set_in).then_with(|| a.path.cmp(&b.path)));
    fields
}

/// Text that starts with an ISO date. Plain numbers in text are not dates here.
fn looks_like_date(value: &Value) -> bool {
    value.as_str().and_then(|s| s.get(..10)).is_some_and(|d| d.as_bytes().get(4) == Some(&b'-'))
}

/// A path in plain words: `Tags[Key=Owner].Value` is `Tag Owner`, and
/// `Labels[Key=env].Value` is `Labels env`. Other paths are shown as written.
#[must_use]
pub fn field_label(path: &str) -> String {
    if let Some((list, rest)) = path.split_once("[Key=")
        && let Some(key) = rest.strip_suffix("].Value")
        && !key.contains(']')
        && !list.contains('[')
    {
        return if list == "Tags" { format!("Tag {key}") } else { format!("{list} {key}") };
    }
    path.to_owned()
}

/// The resource type in short words, such as `EC2 Volume` for `AWS::EC2::Volume`.
#[must_use]
pub fn type_label(resource_type: &str) -> String {
    let parts: Vec<&str> = resource_type.split("::").collect();
    match parts.as_slice() {
        [_, service, rest @ ..] if !rest.is_empty() => format!("{service} {}", rest.join(" ")),
        _ => resource_type.to_owned(),
    }
}

/// The rule in one sentence, such as
/// `EC2 Volume where VolumeType equals gp2 and Tag Owner is missing`.
#[must_use]
pub fn rule_sentence(resource_type: &str, mode: MatchMode, conditions: &[Condition]) -> String {
    let what = if resource_type.trim().is_empty() { "Resources".to_owned() } else { type_label(resource_type.trim()) };
    if conditions.is_empty() {
        return format!("Every {what}");
    }
    let join = if mode == MatchMode::Any { " or " } else { " and " };
    let parts: Vec<String> = conditions.iter().map(Condition::phrase).collect();
    format!("{what} where {}", parts.join(join))
}

/// A default rule name from its sentence, cut to a sensible length.
#[must_use]
pub fn default_name(sentence: &str) -> String {
    if sentence.chars().count() <= MAX_NAME_CHARS {
        return sentence.to_owned();
    }
    let mut cut: String = sentence.chars().take(MAX_NAME_CHARS).collect();
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn today() -> Date {
        let Ok(d) = Date::parse_iso("2025-06-01") else { panic!("valid date") };
        d
    }

    fn cond(path: &str, op: Operator, value: &str) -> Condition {
        let Ok(c) = Condition::new(path, op, value) else { panic!("valid condition") };
        c
    }

    fn volumes() -> Vec<Value> {
        vec![
            json!({"VolumeId": "vol-1", "VolumeType": "gp2", "Size": 100, "Encrypted": false,
                   "Tags": [{"Key": "Owner", "Value": "ana"}, {"Key": "Name", "Value": "web"}]}),
            json!({"VolumeId": "vol-2", "VolumeType": "gp3", "Size": 20, "Encrypted": true,
                   "Tags": [{"Key": "Name", "Value": "db"}]}),
            json!({"VolumeId": "vol-3", "VolumeType": "gp2", "Size": 8, "Encrypted": true, "Tags": [],
                   "Attachments": [{"InstanceId": "i-1", "AttachTime": "2024-01-02T03:04:05Z"}]}),
        ]
    }

    #[test]
    fn fields_have_kinds_counts_and_top_values() {
        let samples = volumes();
        let refs: Vec<&Value> = samples.iter().collect();
        let fields = profile_fields(&refs);
        let get = |path: &str| fields.iter().find(|f| f.path() == path);

        let Some(kind) = get("VolumeType") else { panic!("VolumeType") };
        assert_eq!(kind.kind(), FieldKind::Text);
        assert_eq!((kind.set_in(), kind.of()), (3, 3));
        assert_eq!(kind.top_values().first(), Some(&("gp2".to_owned(), 2)));

        assert_eq!(get("Size").map(FieldProfile::kind), Some(FieldKind::Number));
        assert_eq!(get("Encrypted").map(FieldProfile::kind), Some(FieldKind::Bool));
        assert_eq!(get("Attachments[*].AttachTime").map(FieldProfile::kind), Some(FieldKind::Date));
        assert_eq!(get("Tags").map(FieldProfile::kind), Some(FieldKind::Empty));

        let Some(owner) = get("Tags[Key=Owner].Value") else { panic!("tag field") };
        assert_eq!(owner.label(), "Tag Owner");
        assert!(owner.is_tag());
        assert_eq!(owner.set_in(), 1);
        assert_eq!(get("Tags[Key=Name].Value").map(FieldProfile::set_in), Some(2));

        // Most often set first.
        assert_eq!(fields.first().map(FieldProfile::set_in), Some(3));
    }

    #[test]
    fn learned_paths_and_values_work_in_conditions() {
        let samples = volumes();
        let refs: Vec<&Value> = samples.iter().collect();
        for field in profile_fields(&refs) {
            assert!(PropertyPath::parse(field.path()).is_ok(), "{} should parse", field.path());
            if let Some((value, count)) = field.top_values().first() {
                let check = cond(field.path(), Operator::Equals, value);
                let hits = refs.iter().filter(|p| check.test(p, today())).count();
                assert_eq!(hits, *count, "{} = {value}", field.path());
            }
        }
    }

    #[test]
    fn explain_shows_each_check_and_the_values_found() {
        let samples = volumes();
        let conditions =
            vec![cond("VolumeType", Operator::Equals, "gp2"), cond("Tags[Key=Owner].Value", Operator::Missing, "")];
        let Some(first) = samples.first() else { panic!("sample") };
        let all = explain(&conditions, MatchMode::All, first, today());
        assert!(!all.matched());
        let passes: Vec<bool> = all.checks().iter().map(Check::passed).collect();
        assert_eq!(passes, vec![true, false]);
        assert_eq!(all.checks().get(1).map(Check::found), Some(&["ana".to_owned()][..]));

        let any = explain(&conditions, MatchMode::Any, first, today());
        assert!(any.matched());
        assert!(explain(&[], MatchMode::Any, first, today()).matched());
        assert!(explain(&[], MatchMode::All, first, today()).matched());
    }

    #[test]
    fn sentence_reads_like_words() {
        let conditions = vec![
            cond("VolumeType", Operator::OneOf, "gp2, io1"),
            cond("Tags[Key=Owner].Value", Operator::Missing, ""),
            cond("CreateTime", Operator::OlderThanDays, "90"),
        ];
        assert_eq!(
            rule_sentence("AWS::EC2::Volume", MatchMode::All, &conditions),
            "EC2 Volume where VolumeType is gp2 or io1 and Tag Owner is missing and CreateTime is older than 90 days"
        );
        assert_eq!(rule_sentence("AWS::S3::Bucket", MatchMode::Any, &[]), "Every S3 Bucket");
        assert_eq!(type_label("AWS::EKS::Nodegroup"), "EKS Nodegroup");
        assert_eq!(field_label("Labels[Key=env].Value"), "Labels env");
        assert_eq!(field_label("Tags[Key=a].Other"), "Tags[Key=a].Other");
        let long = "x".repeat(300);
        assert_eq!(default_name(&long).chars().count(), MAX_NAME_CHARS + 1);
    }

    #[test]
    fn full_read_is_needed_only_when_the_list_lacks_a_field() {
        let Ok(t) = ResourceType::new("AWS::EC2::Volume") else { panic!("type") };
        let Ok(r) = Region::new("us-east-1") else { panic!("region") };
        let Ok(one) = SampleResource::new("vol-1", json!({"VolumeId": "vol-1"}), Some(json!({"VolumeId": "vol-1", "Size": 5})))
        else {
            panic!("resource")
        };
        let sample = Sample::new(t.clone(), r.clone(), vec![one], false, 0);
        let Ok(size) = PropertyPath::parse("Size") else { panic!("path") };
        let Ok(id) = PropertyPath::parse("VolumeId") else { panic!("path") };
        assert_eq!(sample.needs_full_read([&size]), Some(true));
        assert_eq!(sample.needs_full_read([&id]), Some(false));
        assert_eq!(sample.needs_full_read([]), Some(false));

        let Ok(listed_only) = SampleResource::new("vol-2", json!({"VolumeId": "vol-2"}), None) else { panic!("resource") };
        let partial = Sample::new(t, r, vec![listed_only], false, 1);
        assert_eq!(partial.needs_full_read([&size]), None);
        assert_eq!(partial.failed_reads(), 1);
        assert!(SampleResource::new(" ", json!({}), None).is_err());
    }

    #[test]
    fn samples_are_capped() {
        let Ok(t) = ResourceType::new("AWS::EC2::Volume") else { panic!("type") };
        let Ok(r) = Region::new("us-east-1") else { panic!("region") };
        let many: Vec<SampleResource> =
            (0..40).filter_map(|i| SampleResource::new(&format!("vol-{i}"), json!({}), None).ok()).collect();
        let sample = Sample::new(t, r, many, false, 0);
        assert_eq!(sample.resources().len(), MAX_SAMPLE);
        assert!(sample.has_more());
    }
}
