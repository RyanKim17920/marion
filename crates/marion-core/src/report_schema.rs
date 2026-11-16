//! **A typed report**: the JSON Schema a parent may declare on `agent/spawn` (`report_schema`) and
//! the check of the `data` its child passes to `report` against it.
//!
//! marion checks a deliberately small subset of JSON Schema, the part a parent needs to describe a
//! result it will read as data: `type`, `properties`, `required`, `additionalProperties`, `items`,
//! `enum`, `const`, `anyOf`, numeric bounds (`minimum`, `maximum`, `exclusiveMinimum`,
//! `exclusiveMaximum`), length bounds (`minLength`, `maxLength`, `minItems`, `maxItems`) and the
//! annotations that check nothing (`title`, `description`, `$schema`, `default`, `examples`).
//! **Any other keyword is refused when the schema is declared**, never ignored: a `pattern` or a
//! `$ref` marion skipped would let through data the parent believed it had excluded, which is the
//! false confidence a check exists to prevent.
//!
//! Both sizes are bounded ([`MAX_SCHEMA_BYTES`], [`MAX_DATA_BYTES`]) and so is the schema's nesting
//! ([`MAX_DEPTH`]), so neither a schema nor a report can make a check, a contract or a prompt
//! unbounded. Pure: no I/O, no clock.

use serde_json::{Map, Value};

/// The most a declared schema may be, as compact JSON. It rides the child's prompt and its
/// `report` tool's schema, so it is held to the size of a short document.
pub const MAX_SCHEMA_BYTES: usize = 8 * 1024;
/// The most a report's `data` may be, as compact JSON: the narrative's own cap
/// ([`crate::cap::NARRATIVE_CAP`]), so a contract's child-written fields stay well under the cap's
/// backstop and rule 6's stub stays bounded whatever a child sends.
pub const MAX_DATA_BYTES: usize = crate::cap::NARRATIVE_CAP;
/// How deeply a schema may nest. A data value is checked no deeper than its schema reaches.
pub const MAX_DEPTH: usize = 16;
/// How many mismatches one refusal lists; the count of the rest is said in words.
pub const MAX_ERRORS: usize = 16;

/// The keywords marion checks or reads as annotation, in the order the refusal lists them.
pub const SUPPORTED: [&str; 20] = [
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "enum",
    "const",
    "anyOf",
    "minimum",
    "maximum",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "minLength",
    "maxLength",
    "minItems",
    "maxItems",
    "title",
    "description",
    "default",
    "examples",
];

/// Annotations JSON Schema allows at the top of a document, read and ignored.
const TOP_ONLY: [&str; 2] = ["$schema", "$id"];

const TYPES: [&str; 7] = [
    "object", "array", "string", "number", "integer", "boolean", "null",
];

/// A schema marion has checked it can enforce in full. Only [`ReportSchema::new`] makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportSchema(Value);

impl ReportSchema {
    /// `schema`, if marion can check every keyword in it; else why not, in one sentence naming
    /// where. Sized and nested within [`MAX_SCHEMA_BYTES`] and [`MAX_DEPTH`].
    pub fn new(schema: Value) -> Result<Self, String> {
        let bytes = compact_len(&schema);
        if bytes > MAX_SCHEMA_BYTES {
            return Err(format!(
                "the report schema is {bytes} bytes as JSON; marion takes at most \
                 {MAX_SCHEMA_BYTES}"
            ));
        }
        if !schema.is_object() {
            return Err("the report schema must be a JSON object (a JSON Schema)".into());
        }
        check_schema(&schema, "", 0)?;
        Ok(Self(schema))
    }

    pub fn as_value(&self) -> &Value {
        &self.0
    }

    /// The schema as compact JSON, as the child is shown it.
    pub fn to_json(&self) -> String {
        self.0.to_string()
    }

    /// Whether `data` matches, and if not every way it does not (at most [`MAX_ERRORS`], each
    /// `<where>: <what>`), with a `data` over [`MAX_DATA_BYTES`] refused before it is read.
    pub fn validate(&self, data: &Value) -> Result<(), Vec<String>> {
        let bytes = compact_len(data);
        if bytes > MAX_DATA_BYTES {
            return Err(vec![format!(
                "data is {bytes} bytes as JSON; marion takes at most {MAX_DATA_BYTES}"
            )]);
        }
        let mut errors = Vec::new();
        check(&self.0, data, "", &mut errors);
        if errors.is_empty() {
            return Ok(());
        }
        if errors.len() > MAX_ERRORS {
            let more = errors.len() - MAX_ERRORS;
            errors.truncate(MAX_ERRORS);
            errors.push(format!("and {more} more"));
        }
        Err(errors)
    }
}

fn compact_len(v: &Value) -> usize {
    serde_json::to_vec(v).map(|b| b.len()).unwrap_or(usize::MAX)
}

/// The JSON Pointer of `key` under `at`, escaped as RFC 6901 says.
fn pointer(at: &str, key: &str) -> String {
    format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"))
}

fn place(at: &str) -> &str {
    if at.is_empty() { "/" } else { at }
}

// -------------------------------------------------------------------------------------------------
// The schema, checked once at spawn.
// -------------------------------------------------------------------------------------------------

fn check_schema(s: &Value, at: &str, depth: usize) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err(format!(
            "the report schema nests deeper than {MAX_DEPTH} at {}",
            place(at)
        ));
    }
    let obj = match s {
        // `true` matches anything and `false` nothing, as JSON Schema defines them.
        Value::Bool(_) => return Ok(()),
        Value::Object(o) => o,
        _ => {
            return Err(format!(
                "the report schema at {} is not a schema (an object or a boolean)",
                place(at)
            ));
        }
    };
    for key in obj.keys() {
        let top = depth == 0 && TOP_ONLY.contains(&key.as_str());
        if !top && !SUPPORTED.contains(&key.as_str()) {
            return Err(format!(
                "the report schema uses `{key}` at {}, which marion does not check; it checks \
                 only {}. Refused rather than ignored, so no data passes a rule marion skipped",
                place(at),
                SUPPORTED.join(", ")
            ));
        }
    }
    let bad = |key: &str, what: &str| {
        Err(format!(
            "the report schema's `{key}` at {} must be {what}",
            place(at)
        ))
    };
    if let Some(t) = obj.get("type") {
        let names: Vec<&Value> = match t {
            Value::Array(a) if !a.is_empty() => a.iter().collect(),
            Value::String(_) => vec![t],
            _ => return bad("type", "a type name or a non-empty array of them"),
        };
        for n in names {
            if !n.as_str().is_some_and(|n| TYPES.contains(&n)) {
                return bad("type", &format!("one of {}", TYPES.join(", ")));
            }
        }
    }
    if let Some(p) = obj.get("properties") {
        let Some(p) = p.as_object() else {
            return bad("properties", "an object of schemas");
        };
        for (k, v) in p {
            check_schema(v, &pointer(&pointer(at, "properties"), k), depth + 1)?;
        }
    }
    if let Some(r) = obj.get("required")
        && !r.as_array().is_some_and(|a| a.iter().all(Value::is_string))
    {
        return bad("required", "an array of property names");
    }
    if let Some(a) = obj.get("additionalProperties") {
        check_schema(a, &pointer(at, "additionalProperties"), depth + 1)?;
    }
    if let Some(i) = obj.get("items") {
        if i.is_array() {
            return bad("items", "one schema (marion does not check tuple forms)");
        }
        check_schema(i, &pointer(at, "items"), depth + 1)?;
    }
    if let Some(e) = obj.get("enum")
        && e.as_array().is_none_or(Vec::is_empty)
    {
        return bad("enum", "a non-empty array");
    }
    if let Some(any) = obj.get("anyOf") {
        let Some(list) = any.as_array().filter(|a| !a.is_empty()) else {
            return bad("anyOf", "a non-empty array of schemas");
        };
        for (i, v) in list.iter().enumerate() {
            check_schema(
                v,
                &pointer(&pointer(at, "anyOf"), &i.to_string()),
                depth + 1,
            )?;
        }
    }
    for key in ["minimum", "maximum", "exclusiveMinimum", "exclusiveMaximum"] {
        if obj.get(key).is_some_and(|v| !v.is_number()) {
            return bad(key, "a number");
        }
    }
    for key in ["minLength", "maxLength", "minItems", "maxItems"] {
        if obj.get(key).is_some_and(|v| v.as_u64().is_none()) {
            return bad(key, "a non-negative integer");
        }
    }
    Ok(())
}

// -------------------------------------------------------------------------------------------------
// The data, checked at every report.
// -------------------------------------------------------------------------------------------------

/// The JSON Schema type names `v` has. An integral number is both `integer` and `number`.
fn type_of(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if is_integer(n) => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn is_integer(n: &serde_json::Number) -> bool {
    n.is_i64() || n.is_u64() || n.as_f64().is_some_and(|f| f.fract() == 0.0)
}

fn has_type(v: &Value, name: &str) -> bool {
    let t = type_of(v);
    t == name || (name == "number" && t == "integer")
}

fn check(s: &Value, v: &Value, at: &str, errors: &mut Vec<String>) {
    let obj = match s {
        Value::Bool(true) => return,
        Value::Bool(false) => {
            errors.push(format!("{}: no value is allowed here", place(at)));
            return;
        }
        Value::Object(o) => o,
        // Refused by `check_schema`; nothing to check against.
        _ => return,
    };
    if let Some(t) = obj.get("type") {
        let names: Vec<&str> = match t {
            Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
            _ => t.as_str().into_iter().collect(),
        };
        if !names.iter().any(|n| has_type(v, n)) {
            errors.push(format!(
                "{}: expected {}, found {}",
                place(at),
                names.join(" or "),
                type_of(v)
            ));
            // Every other rule reads a value of the stated type; one mismatch is the finding.
            return;
        }
    }
    if let Some(e) = obj.get("enum").and_then(Value::as_array)
        && !e.contains(v)
    {
        errors.push(format!(
            "{}: must be one of {}",
            place(at),
            Value::from(e.clone())
        ));
    }
    if let Some(c) = obj.get("const")
        && c != v
    {
        errors.push(format!("{}: must be {c}", place(at)));
    }
    if let Some(any) = obj.get("anyOf").and_then(Value::as_array)
        && !any.iter().any(|alt| {
            let mut scratch = Vec::new();
            check(alt, v, at, &mut scratch);
            scratch.is_empty()
        })
    {
        errors.push(format!("{}: matches none of `anyOf`'s schemas", place(at)));
    }
    match v {
        Value::Number(n) => check_number(obj, n, at, errors),
        Value::String(text) => {
            let len = text.chars().count() as u64;
            bounds(obj, "minLength", "maxLength", len, "characters", at, errors);
        }
        Value::Array(items) => {
            bounds(
                obj,
                "minItems",
                "maxItems",
                items.len() as u64,
                "items",
                at,
                errors,
            );
            if let Some(item) = obj.get("items") {
                for (i, x) in items.iter().enumerate() {
                    check(item, x, &pointer(at, &i.to_string()), errors);
                }
            }
        }
        Value::Object(fields) => check_object(obj, fields, at, errors),
        _ => {}
    }
}

fn check_number(
    obj: &Map<String, Value>,
    n: &serde_json::Number,
    at: &str,
    errors: &mut Vec<String>,
) {
    let Some(x) = n.as_f64() else { return };
    /// A bound keyword, whether a value holds against it, and how a refusal says so.
    type Rule = (&'static str, fn(f64, f64) -> bool, &'static str);
    let rules: [Rule; 4] = [
        ("minimum", |x, b| x >= b, "at least"),
        ("maximum", |x, b| x <= b, "at most"),
        ("exclusiveMinimum", |x, b| x > b, "more than"),
        ("exclusiveMaximum", |x, b| x < b, "less than"),
    ];
    for (key, holds, words) in rules {
        if let Some(b) = obj.get(key).and_then(Value::as_f64)
            && !holds(x, b)
        {
            errors.push(format!("{}: must be {words} {b}, found {n}", place(at)));
        }
    }
}

fn bounds(
    obj: &Map<String, Value>,
    min: &str,
    max: &str,
    len: u64,
    unit: &str,
    at: &str,
    errors: &mut Vec<String>,
) {
    if let Some(lo) = obj.get(min).and_then(Value::as_u64)
        && len < lo
    {
        errors.push(format!(
            "{}: must have at least {lo} {unit}, has {len}",
            place(at)
        ));
    }
    if let Some(hi) = obj.get(max).and_then(Value::as_u64)
        && len > hi
    {
        errors.push(format!(
            "{}: must have at most {hi} {unit}, has {len}",
            place(at)
        ));
    }
}

fn check_object(
    obj: &Map<String, Value>,
    fields: &Map<String, Value>,
    at: &str,
    errors: &mut Vec<String>,
) {
    for name in obj
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !fields.contains_key(name) {
            errors.push(format!("{}: missing required property `{name}`", place(at)));
        }
    }
    let declared = obj.get("properties").and_then(Value::as_object);
    for (k, x) in fields {
        let here = pointer(at, k);
        match (
            declared.and_then(|d| d.get(k)),
            obj.get("additionalProperties"),
        ) {
            (Some(s), _) => check(s, x, &here, errors),
            (None, Some(extra)) => check(extra, x, &here, errors),
            (None, None) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema(v: Value) -> ReportSchema {
        ReportSchema::new(v).expect("a schema marion checks")
    }

    fn person() -> ReportSchema {
        schema(json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Plan",
            "type": "object",
            "properties": {
                "tasks": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 3,
                    "items": {
                        "type": "object",
                        "properties": {
                            "id": {"type": "string", "minLength": 1, "maxLength": 8},
                            "deps": {"type": "array", "items": {"type": "string"}},
                            "weight": {"type": "integer", "minimum": 0, "exclusiveMaximum": 10},
                            "kind": {"enum": ["code", "docs"]},
                            "note": {"type": ["string", "null"]},
                            "ratio": {"anyOf": [{"type": "number"}, {"type": "null"}]}
                        },
                        "required": ["id", "deps"],
                        "additionalProperties": false
                    }
                },
                "version": {"const": 1}
            },
            "required": ["tasks"]
        }))
    }

    #[test]
    fn data_that_matches_every_rule_is_accepted() {
        let ok = json!({
            "tasks": [
                {"id": "a", "deps": [], "weight": 0, "kind": "code", "note": null, "ratio": 0.5},
                {"id": "b", "deps": ["a"], "weight": 9.0, "note": "x", "ratio": null}
            ],
            "version": 1,
            "extra": "an undeclared property is allowed where additionalProperties is absent"
        });
        assert_eq!(person().validate(&ok), Ok(()));
    }

    /// Every rule, broken once, is named with the place it broke, so a child can correct it.
    #[test]
    fn each_broken_rule_is_named_where_it_broke() {
        let bad = json!({
            "tasks": [
                {"id": "", "deps": "a", "weight": 10, "kind": "art", "note": 3, "ratio": "x", "more": 1},
                {"weight": -1.5}
            ],
            "version": 2
        });
        let errors = person().validate(&bad).unwrap_err();
        let want = [
            "/tasks/0/id: must have at least 1 characters, has 0",
            "/tasks/0/deps: expected array, found string",
            "/tasks/0/weight: must be less than 10, found 10",
            "/tasks/0/kind: must be one of [\"code\",\"docs\"]",
            "/tasks/0/note: expected string or null, found integer",
            "/tasks/0/ratio: matches none of `anyOf`'s schemas",
            "/tasks/0/more: no value is allowed here",
            "/tasks/1: missing required property `id`",
            "/tasks/1: missing required property `deps`",
            "/tasks/1/weight: expected integer, found number",
            "/version: must be 1",
        ];
        for w in want {
            assert!(errors.iter().any(|e| e == w), "{w:?} not in {errors:#?}");
        }
        assert_eq!(errors.len(), want.len(), "{errors:#?}");
    }

    #[test]
    fn a_missing_top_level_value_and_a_wrong_type_are_refused() {
        assert_eq!(
            person().validate(&json!("plan")).unwrap_err(),
            vec!["/: expected object, found string".to_string()]
        );
        assert_eq!(
            person().validate(&json!({})).unwrap_err(),
            vec!["/: missing required property `tasks`".to_string()]
        );
        let too_many = json!({"tasks": [{"id":"a","deps":[]},{"id":"b","deps":[]},{"id":"c","deps":[]},{"id":"d","deps":[]}]});
        assert_eq!(
            person().validate(&too_many).unwrap_err(),
            vec!["/tasks: must have at most 3 items, has 4".to_string()]
        );
    }

    /// A keyword marion does not check is refused at declaration, never skipped, and the refusal
    /// says where it is and what marion does check.
    #[test]
    fn an_unsupported_keyword_is_refused_with_where_and_what_is_supported() {
        for (s, at) in [
            (json!({"type": "string", "pattern": "^a"}), "`pattern` at /"),
            (
                json!({"properties": {"a": {"oneOf": [{"type": "string"}]}}}),
                "`oneOf` at /properties/a",
            ),
            (json!({"items": {"$ref": "#/$defs/x"}}), "`$ref` at /items"),
            (
                json!({"properties": {"a": {"$schema": "x"}}}),
                "`$schema` at /properties/a",
            ),
        ] {
            let e = ReportSchema::new(s.clone()).unwrap_err();
            assert!(e.contains(at), "{s}: {e}");
            assert!(e.contains("additionalProperties, items, enum"), "{e}");
        }
    }

    #[test]
    fn a_malformed_keyword_is_refused() {
        for (s, key) in [
            (json!({"type": "text"}), "`type`"),
            (json!({"type": []}), "`type`"),
            (json!({"required": "a"}), "`required`"),
            (json!({"properties": []}), "`properties`"),
            (json!({"items": [{"type": "string"}]}), "`items`"),
            (json!({"enum": []}), "`enum`"),
            (json!({"anyOf": []}), "`anyOf`"),
            (json!({"minimum": "1"}), "`minimum`"),
            (json!({"maxLength": -1}), "`maxLength`"),
            (json!({"properties": {"a": 3}}), "/properties/a"),
        ] {
            let e = ReportSchema::new(s.clone()).unwrap_err();
            assert!(e.contains(key), "{s}: {e}");
        }
        assert!(
            ReportSchema::new(json!(true)).is_err(),
            "the top must be an object"
        );
    }

    #[test]
    fn a_schema_and_a_report_are_bounded() {
        let wide: Map<String, Value> = (0..1000)
            .map(|i| (format!("field{i}"), json!({"type": "string"})))
            .collect();
        let e = ReportSchema::new(json!({"properties": wide})).unwrap_err();
        assert!(e.contains("at most 8192"), "{e}");

        let mut deep = json!({"type": "string"});
        for _ in 0..=MAX_DEPTH {
            deep = json!({"items": deep});
        }
        let e = ReportSchema::new(deep).unwrap_err();
        assert!(e.contains("nests deeper than 16"), "{e}");

        let any = schema(json!({}));
        let big = json!("x".repeat(MAX_DATA_BYTES));
        let e = any.validate(&big).unwrap_err();
        assert!(e[0].contains("marion takes at most 8192"), "{e:?}");
    }

    #[test]
    fn a_long_list_of_mismatches_is_cut_and_counted() {
        let s = schema(json!({"type": "array", "items": {"type": "string"}}));
        let e = s.validate(&json!(vec![1; 40])).unwrap_err();
        assert_eq!(e.len(), MAX_ERRORS + 1);
        assert_eq!(e.last().map(String::as_str), Some("and 24 more"));
    }

    #[test]
    fn a_pointer_escapes_slash_and_tilde() {
        let s = schema(json!({"properties": {"a/b~c": {"type": "string"}}}));
        assert_eq!(
            s.validate(&json!({"a/b~c": 1})).unwrap_err(),
            vec!["/a~1b~0c: expected string, found integer".to_string()]
        );
    }
}
