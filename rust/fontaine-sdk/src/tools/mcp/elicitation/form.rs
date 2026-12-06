use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextFormat {
    Email,
    Uri,
    Date,
    DateTime,
}

impl TextFormat {
    pub fn name(self) -> &'static str {
        match self {
            TextFormat::Email => "email",
            TextFormat::Uri => "uri",
            TextFormat::Date => "date",
            TextFormat::DateTime => "date-time",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub value: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FieldKind {
    Text {
        min_length: Option<u32>,
        max_length: Option<u32>,
        format: Option<TextFormat>,
        default: Option<String>,
    },
    Number {
        minimum: Option<f64>,
        maximum: Option<f64>,
        default: Option<f64>,
    },
    Integer {
        minimum: Option<i64>,
        maximum: Option<i64>,
        default: Option<i64>,
    },
    Boolean {
        default: bool,
    },
    Select {
        options: Vec<Choice>,
        default: Option<String>,
    },
    MultiSelect {
        options: Vec<Choice>,
        min_items: Option<u64>,
        max_items: Option<u64>,
        default: Vec<String>,
    },
}

/// One row of the form.
#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub key: String,
    /// The property's title, or its key.
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
    pub kind: FieldKind,
}

fn choices(values: &[String], names: Option<&Vec<String>>) -> Vec<Choice> {
    values
        .iter()
        .enumerate()
        .map(|(i, value)| Choice {
            value: value.clone(),
            title: names
                .and_then(|names| names.get(i))
                .cloned()
                .unwrap_or_else(|| value.clone()),
        })
        .collect()
}

fn titled(options: &[rmcp::model::ConstTitle]) -> Vec<Choice> {
    options
        .iter()
        .map(|option| Choice {
            value: option.const_.clone(),
            title: option.title.clone(),
        })
        .collect()
}

fn text_format(format: StringFormat) -> Option<TextFormat> {
    match format {
        StringFormat::Email => Some(TextFormat::Email),
        StringFormat::Uri => Some(TextFormat::Uri),
        StringFormat::Date => Some(TextFormat::Date),
        StringFormat::DateTime => Some(TextFormat::DateTime),
        // A format this client does not know cannot be checked, so it is not enforced.
        _ => None,
    }
}

/// A field's kind, title and description from its schema.
fn describe(definition: &PrimitiveSchemaDefinition) -> (FieldKind, Option<String>, Option<String>) {
    let text =
        |value: &Option<std::borrow::Cow<'static, str>>| value.as_ref().map(|v| v.to_string());
    match definition {
        PrimitiveSchemaDefinition::String(s) => (
            FieldKind::Text {
                min_length: s.min_length,
                max_length: s.max_length,
                format: s.format.and_then(text_format),
                default: s.default.clone(),
            },
            text(&s.title),
            text(&s.description),
        ),
        PrimitiveSchemaDefinition::Number(n) => (
            FieldKind::Number {
                minimum: n.minimum,
                maximum: n.maximum,
                default: n.default,
            },
            text(&n.title),
            text(&n.description),
        ),
        PrimitiveSchemaDefinition::Integer(n) => (
            FieldKind::Integer {
                minimum: n.minimum,
                maximum: n.maximum,
                default: n.default,
            },
            text(&n.title),
            text(&n.description),
        ),
        PrimitiveSchemaDefinition::Boolean(b) => (
            FieldKind::Boolean {
                default: b.default.unwrap_or(false),
            },
            text(&b.title),
            text(&b.description),
        ),
        PrimitiveSchemaDefinition::Enum(EnumSchema::Single(single)) => match single {
            SingleSelectEnumSchema::Untitled(e) => (
                FieldKind::Select {
                    options: choices(&e.enum_, None),
                    default: e.default.clone(),
                },
                text(&e.title),
                text(&e.description),
            ),
            SingleSelectEnumSchema::Titled(e) => (
                FieldKind::Select {
                    options: titled(&e.one_of),
                    default: e.default.clone(),
                },
                text(&e.title),
                text(&e.description),
            ),
            _ => unknown_kind(),
        },
        PrimitiveSchemaDefinition::Enum(EnumSchema::Multi(multi)) => match multi {
            MultiSelectEnumSchema::Untitled(e) => (
                FieldKind::MultiSelect {
                    options: choices(&e.items.enum_, None),
                    min_items: e.min_items,
                    max_items: e.max_items,
                    default: e.default.clone().unwrap_or_default(),
                },
                text(&e.title),
                text(&e.description),
            ),
            MultiSelectEnumSchema::Titled(e) => (
                FieldKind::MultiSelect {
                    options: titled(&e.items.any_of),
                    min_items: e.min_items,
                    max_items: e.max_items,
                    default: e.default.clone().unwrap_or_default(),
                },
                text(&e.title),
                text(&e.description),
            ),
            _ => unknown_kind(),
        },
        PrimitiveSchemaDefinition::Enum(EnumSchema::Legacy(e)) => (
            FieldKind::Select {
                options: choices(&e.enum_, e.enum_names.as_ref()),
                default: e.default.clone(),
            },
            text(&e.title),
            text(&e.description),
        ),
        _ => unknown_kind(),
    }
}

/// A schema shape this client does not know is offered as free text.
fn unknown_kind() -> (FieldKind, Option<String>, Option<String>) {
    (
        FieldKind::Text {
            min_length: None,
            max_length: None,
            format: None,
            default: None,
        },
        None,
        None,
    )
}

impl FieldKind {
    /// The JSON value a person's `input` stands for in a text, number or integer field; `None`
    /// for an empty one.
    pub fn value_of_text(&self, input: &str) -> Result<Option<Value>, String> {
        let trimmed = input.trim();
        match self {
            FieldKind::Text { .. } => Ok((!input.is_empty()).then(|| Value::String(input.into()))),
            FieldKind::Number { .. } if trimmed.is_empty() => Ok(None),
            FieldKind::Number { .. } => trimmed
                .parse::<f64>()
                .ok()
                .filter(|n| n.is_finite())
                .and_then(serde_json::Number::from_f64)
                .map(|n| Some(Value::Number(n)))
                .ok_or_else(|| "enter a number".to_string()),
            FieldKind::Integer { .. } if trimmed.is_empty() => Ok(None),
            FieldKind::Integer { .. } => trimmed
                .parse::<i64>()
                .map(|n| Some(Value::from(n)))
                .map_err(|_| "enter a whole number".to_string()),
            _ => Err("this field is not typed".to_string()),
        }
    }
}

impl ElicitForm {
    /// The rows of the form, in the schema's property order.
    pub fn fields(&self) -> Vec<Field> {
        let schema = &self.schema;
        let required: BTreeSet<&str> = schema
            .required
            .iter()
            .flatten()
            .map(String::as_str)
            .collect();
        let mut keys: Vec<&String> = Vec::new();
        for key in schema.property_order.iter().flatten() {
            if schema.properties.contains_key(key) && !keys.contains(&key) {
                keys.push(key);
            }
        }
        for key in schema.properties.keys() {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys.into_iter()
            .map(|key| {
                let (kind, title, description) = describe(&schema.properties[key]);
                Field {
                    key: key.clone(),
                    title: title.unwrap_or_else(|| key.clone()),
                    description,
                    required: required.contains(key.as_str()),
                    kind,
                }
            })
            .collect()
    }

    /// Whether `answer` is a valid answer to this form: what the dialog checks as the person
    /// types and the tap checks again before anything is sent.
    pub fn validate(&self, answer: &Map<String, Value>) -> Result<(), String> {
        let fields = self.fields();
        for key in answer.keys() {
            if !fields.iter().any(|field| &field.key == key) {
                return Err(format!("`{key}` is not a field of this form"));
            }
        }
        for field in &fields {
            match answer.get(&field.key) {
                None | Some(Value::Null) => {
                    if field.required {
                        return Err(format!("{} is required", field.title));
                    }
                }
                Some(value) => check(field, value)?,
            }
        }
        Ok(())
    }
}

fn check(field: &Field, value: &Value) -> Result<(), String> {
    let title = &field.title;
    match &field.kind {
        FieldKind::Text {
            min_length,
            max_length,
            format,
            ..
        } => {
            let Some(text) = value.as_str() else {
                return Err(format!("{title} must be text"));
            };
            let length = text.chars().count();
            if min_length.is_some_and(|min| length < min as usize) {
                return Err(format!(
                    "{title} must be at least {} characters",
                    min_length.unwrap_or_default()
                ));
            }
            if max_length.is_some_and(|max| length > max as usize) {
                return Err(format!(
                    "{title} must be at most {} characters",
                    max_length.unwrap_or_default()
                ));
            }
            if let Some(format) = format
                && !format_ok(*format, text)
            {
                return Err(format!("{title} must be a valid {}", format.name()));
            }
            Ok(())
        }
        FieldKind::Number {
            minimum, maximum, ..
        } => {
            let Some(n) = value.as_f64() else {
                return Err(format!("{title} must be a number"));
            };
            if minimum.is_some_and(|min| n < min) {
                return Err(format!(
                    "{title} must be at least {}",
                    minimum.unwrap_or(0.0)
                ));
            }
            if maximum.is_some_and(|max| n > max) {
                return Err(format!(
                    "{title} must be at most {}",
                    maximum.unwrap_or(0.0)
                ));
            }
            Ok(())
        }
        FieldKind::Integer {
            minimum, maximum, ..
        } => {
            let Some(n) = value.as_i64() else {
                return Err(format!("{title} must be a whole number"));
            };
            if minimum.is_some_and(|min| n < min) {
                return Err(format!("{title} must be at least {}", minimum.unwrap_or(0)));
            }
            if maximum.is_some_and(|max| n > max) {
                return Err(format!("{title} must be at most {}", maximum.unwrap_or(0)));
            }
            Ok(())
        }
        FieldKind::Boolean { .. } => value
            .as_bool()
            .map(|_| ())
            .ok_or_else(|| format!("{title} must be true or false")),
        FieldKind::Select { options, .. } => {
            let allowed = value
                .as_str()
                .is_some_and(|v| options.iter().any(|option| option.value == v));
            if allowed {
                Ok(())
            } else {
                Err(format!("{title} must be one of the offered choices"))
            }
        }
        FieldKind::MultiSelect {
            options,
            min_items,
            max_items,
            ..
        } => {
            let Some(items) = value.as_array() else {
                return Err(format!("{title} must be a list of choices"));
            };
            let known = items.iter().all(|item| {
                item.as_str()
                    .is_some_and(|v| options.iter().any(|option| option.value == v))
            });
            if !known {
                return Err(format!("{title} must be offered choices"));
            }
            if min_items.is_some_and(|min| (items.len() as u64) < min) {
                return Err(format!(
                    "{title} needs at least {} choices",
                    min_items.unwrap_or_default()
                ));
            }
            if max_items.is_some_and(|max| items.len() as u64 > max) {
                return Err(format!(
                    "{title} allows at most {} choices",
                    max_items.unwrap_or_default()
                ));
            }
            Ok(())
        }
    }
}

fn format_ok(format: TextFormat, text: &str) -> bool {
    match format {
        TextFormat::Email => email_ok(text),
        TextFormat::Uri => url::Url::parse(text).is_ok(),
        TextFormat::Date => date_ok(text),
        TextFormat::DateTime => date_time_ok(text),
    }
}

fn email_ok(text: &str) -> bool {
    let Some((local, domain)) = text.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !text.chars().any(char::is_whitespace)
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

fn digits(text: &str, count: usize) -> Option<u32> {
    (text.len() == count && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

fn date_ok(text: &str) -> bool {
    let mut parts = text.split('-');
    let (Some(y), Some(m), Some(d), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let (Some(year), Some(month), Some(day)) = (digits(y, 4), digits(m, 2), digits(d, 2)) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&day)
}

/// RFC 3339: `YYYY-MM-DDTHH:MM:SS[.fraction]` then `Z` or `+HH:MM` / `-HH:MM`.
fn date_time_ok(text: &str) -> bool {
    let Some((date, rest)) = text.split_once(['T', 't']) else {
        return false;
    };
    if !date_ok(date) {
        return false;
    }
    let (time, offset) = if let Some(time) = rest.strip_suffix(['Z', 'z']) {
        (time, None)
    } else if let Some(at) = rest.rfind(['+', '-']) {
        (&rest[..at], Some(&rest[at + 1..]))
    } else {
        return false;
    };
    if let Some(offset) = offset {
        let Some((h, m)) = offset.split_once(':') else {
            return false;
        };
        if !matches!((digits(h, 2), digits(m, 2)), (Some(h), Some(m)) if h < 24 && m < 60) {
            return false;
        }
    }
    let (clock, fraction) = match time.split_once('.') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (time, None),
    };
    if fraction.is_some_and(|f| f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    let mut parts = clock.split(':');
    let (Some(h), Some(m), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    matches!(
        (digits(h, 2), digits(m, 2), digits(s, 2)),
        (Some(h), Some(m), Some(s)) if h < 24 && m < 60 && s <= 60
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn form(schema: ElicitationSchema) -> ElicitForm {
        ElicitForm {
            server: "srv".into(),
            id: String::new(),
            message: "m".into(),
            schema,
        }
    }

    fn answer(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    }

    #[test]
    fn validation_checks_required_fields_types_and_ranges() {
        let f = form(
            ElicitationSchema::builder()
                .required_string_with("name", |s| s.length(2, 4))
                .optional_integer("age", 1, 10)
                .optional_number("ratio", 0.0, 1.0)
                .optional_bool("ok", false)
                .build()
                .unwrap(),
        );
        assert!(f.validate(&answer(&[("name", json!("Ada"))])).is_ok());
        let bad = |pairs: &[(&str, Value)], needle: &str| {
            let error = f.validate(&answer(pairs)).unwrap_err();
            assert!(error.contains(needle), "{error}");
        };
        bad(&[], "name is required");
        bad(&[("name", json!("A"))], "at least 2");
        bad(&[("name", json!("Adaaa"))], "at most 4");
        bad(&[("name", json!(5))], "must be text");
        bad(&[("name", json!("Ada")), ("age", json!(11))], "at most 10");
        bad(&[("name", json!("Ada")), ("age", json!(0))], "at least 1");
        bad(
            &[("name", json!("Ada")), ("age", json!(2.5))],
            "whole number",
        );
        bad(
            &[("name", json!("Ada")), ("ratio", json!(1.5))],
            "at most 1",
        );
        bad(
            &[("name", json!("Ada")), ("ok", json!("yes"))],
            "true or false",
        );
        bad(
            &[("name", json!("Ada")), ("extra", json!(1))],
            "not a field",
        );
    }

    #[test]
    fn validation_checks_string_formats() {
        let f = form(
            ElicitationSchema::builder()
                .optional_string_with("email", |s| s.format(StringFormat::Email))
                .optional_string_with("link", |s| s.format(StringFormat::Uri))
                .optional_string_with("day", |s| s.format(StringFormat::Date))
                .optional_string_with("at", |s| s.format(StringFormat::DateTime))
                .build()
                .unwrap(),
        );
        for (key, good, bad) in [
            ("email", "ada@example.com", "ada@example"),
            ("link", "https://example.com/x", "not a uri"),
            ("day", "2024-02-29", "2023-02-29"),
            ("at", "2024-05-01T12:30:00Z", "2024-05-01 12:30"),
        ] {
            assert!(f.validate(&answer(&[(key, json!(good))])).is_ok(), "{good}");
            assert!(f.validate(&answer(&[(key, json!(bad))])).is_err(), "{bad}");
        }
        assert!(
            f.validate(&answer(&[("at", json!("2024-05-01T12:30:00.5+02:00"))]))
                .is_ok()
        );
        assert!(
            f.validate(&answer(&[("at", json!("2024-05-01T25:30:00Z"))]))
                .is_err()
        );
        assert!(
            f.validate(&answer(&[("day", json!("2024-13-01"))]))
                .is_err()
        );
    }

    #[test]
    fn validation_checks_enum_membership_and_multi_select_bounds() {
        use rmcp::model::{ConstTitle, EnumSchema, TitledItems, TitledMultiSelectEnumSchema};
        let single = EnumSchema::builder(vec!["a".into(), "b".into()]).build();
        let multi = EnumSchema::Multi(MultiSelectEnumSchema::Titled(
            TitledMultiSelectEnumSchema::new(TitledItems::new(vec![
                ConstTitle::new("x", "Ex"),
                ConstTitle::new("y", "Why"),
                ConstTitle::new("z", "Zed"),
            ]))
            .with_min_items(1)
            .with_max_items(2),
        ));
        let f = form(
            ElicitationSchema::builder()
                .optional_enum_schema("pick", single)
                .optional_enum_schema("many", multi)
                .build()
                .unwrap(),
        );
        assert!(f.validate(&answer(&[("pick", json!("a"))])).is_ok());
        assert!(f.validate(&answer(&[("pick", json!("c"))])).is_err());
        assert!(f.validate(&answer(&[("many", json!(["x", "y"]))])).is_ok());
        assert!(f.validate(&answer(&[("many", json!([]))])).is_err());
        assert!(
            f.validate(&answer(&[("many", json!(["x", "y", "z"]))]))
                .is_err()
        );
        assert!(f.validate(&answer(&[("many", json!(["w"]))])).is_err());
        assert!(f.validate(&answer(&[("many", json!("x"))])).is_err());
        let fields = f.fields();
        let FieldKind::MultiSelect { options, .. } = &fields[0].kind else {
            panic!("{fields:?}");
        };
        assert_eq!(options[0].title, "Ex");
    }

    #[test]
    fn fields_follow_property_order_and_carry_titles_and_required_marks() {
        let mut schema = ElicitationSchema::builder()
            .required_string("b")
            .optional_string("a")
            .build()
            .unwrap();
        schema.property_order = Some(vec!["b".into(), "a".into()]);
        let fields = form(schema.clone()).fields();
        assert_eq!(
            fields.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
            ["b", "a"]
        );
        assert!(fields[0].required && !fields[1].required);
        schema.property_order = None;
        let fields = form(schema).fields();
        assert_eq!(
            fields.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn typed_text_becomes_a_value_or_an_error() {
        let int = FieldKind::Integer {
            minimum: None,
            maximum: None,
            default: None,
        };
        let num = FieldKind::Number {
            minimum: None,
            maximum: None,
            default: None,
        };
        assert_eq!(int.value_of_text(" 42 "), Ok(Some(json!(42))));
        assert_eq!(int.value_of_text(""), Ok(None));
        assert!(int.value_of_text("4.5").is_err());
        assert_eq!(num.value_of_text("2.5"), Ok(Some(json!(2.5))));
        assert!(num.value_of_text("abc").is_err());
        assert!(num.value_of_text("NaN").is_err());
    }
}
