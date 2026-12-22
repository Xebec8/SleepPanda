//! Strict JSON decoding primitives for network-profile admission.
//!
//! This layer preserves object member order and rejects duplicate keys and
//! JSON values that cannot appear in canonical network-profile data. It is
//! deliberately not a production profile loader: schema, fingerprint,
//! genesis-vector, and approval checks must still run before startup.

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::collections::HashSet;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StrictJsonValue {
    Object(Vec<(String, StrictJsonValue)>),
    Array(Vec<StrictJsonValue>),
    String(String),
    U64(u64),
}

struct StrictJsonVisitor;

impl<'de> Visitor<'de> for StrictJsonVisitor {
    type Value = StrictJsonValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a network-profile JSON value without duplicate keys, nulls, booleans, floats, or negative integers")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        while let Some((key, value)) = map.next_entry::<String, StrictJsonValue>()? {
            if !seen.insert(key.clone()) {
                return Err(de::Error::custom(format!("duplicate JSON object key: {key}")));
            }
            entries.push((key, value));
        }
        Ok(StrictJsonValue::Object(entries))
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut values = Vec::new();
        while let Some(value) = seq.next_element::<StrictJsonValue>()? {
            values.push(value);
        }
        Ok(StrictJsonValue::Array(values))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(StrictJsonValue::String(value.to_owned()))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(StrictJsonValue::String(value))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(StrictJsonValue::U64(value))
    }

    fn visit_i64<E>(self, _value: i64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("negative or signed JSON integers are forbidden"))
    }

    fn visit_f64<E>(self, _value: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("floating-point JSON numbers are forbidden"))
    }

    fn visit_bool<E>(self, _value: bool) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("boolean JSON values are forbidden"))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("null JSON values are forbidden"))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Err(E::custom("null JSON values are forbidden"))
    }
}

impl<'de> Deserialize<'de> for StrictJsonValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(StrictJsonVisitor)
    }
}

/// Parse profile JSON while retaining source member order and rejecting
/// duplicate keys, non-u64 numbers, booleans, and nulls.
pub fn parse_strict_profile_json(input: &[u8]) -> Result<StrictJsonValue, serde_json::Error> {
    let mut deserializer = serde_json::Deserializer::from_slice(input);
    let value = StrictJsonValue::deserialize(&mut deserializer)?;
    deserializer.end()?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::{parse_strict_profile_json, StrictJsonValue};

    #[test]
    fn preserves_object_member_order() {
        let parsed = parse_strict_profile_json(br#"{"z":1,"a":{"second":2,"first":3}}"#)
            .expect("valid strict JSON");
        assert_eq!(
            parsed,
            StrictJsonValue::Object(vec![
                ("z".into(), StrictJsonValue::U64(1)),
                (
                    "a".into(),
                    StrictJsonValue::Object(vec![
                        ("second".into(), StrictJsonValue::U64(2)),
                        ("first".into(), StrictJsonValue::U64(3)),
                    ]),
                ),
            ])
        );
    }

    #[test]
    fn rejects_duplicate_keys_at_any_depth() {
        let error = parse_strict_profile_json(br#"{"outer":{"x":1,"x":2}}"#)
            .expect_err("duplicate key must fail");
        assert!(error.to_string().contains("duplicate JSON object key"));
    }

    #[test]
    fn rejects_noncanonical_json_values() {
        for input in [
            br#"{"n":-1}"#.as_slice(),
            br#"{"n":1.5}"#.as_slice(),
            br#"{"n":true}"#.as_slice(),
            br#"{"n":null}"#.as_slice(),
        ] {
            assert!(parse_strict_profile_json(input).is_err(), "{input:?}");
        }
    }

    #[test]
    fn rejects_trailing_json_data() {
        assert!(parse_strict_profile_json(br#"{"ok":1} {}"#).is_err());
    }
}
