//! The `Condition` element: `{ "<operator>": { "<key>": <value or values> } }`.
//!
//! Every operator in a block must hold, and every key under an operator. A
//! key holds when the request's value matches any of the policy's values
//! (negated operators: none of them). `ForAnyValue:` and `ForAllValues:`
//! say how a multivalued key is tested. When the request lacks the key, the
//! condition holds with an `IfExists` suffix, with `ForAllValues:`, with a
//! negated operator and no prefix, and with `Null` and `true`, and with
//! nothing else. A policy's value with a variable that the request lacks
//! matches nothing. These are IAM's rules.

use std::{cmp::Ordering, net::IpAddr};

use kernel::Timestamp;
use serde_json::{Map, Value};

use crate::{
    Context,
    pattern::{Pattern, Resolved, Syntax},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    String,
    StringIgnoreCase,
    StringLike,
    Numeric(Comparison),
    Date(Comparison),
    Bool,
    Ip,
    Null,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Comparison {
    Equals,
    LessThan,
    LessThanEquals,
    GreaterThan,
    GreaterThanEquals,
}

/// What an operator compares, and whether it is negated: `StringNotEquals`
/// holds when `StringEquals` does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Operator {
    kind: Kind,
    negated: bool,
}

const fn op(kind: Kind, negated: bool) -> Operator {
    Operator { kind, negated }
}

/// The operators, as IAM names them.
const OPERATORS: &[(&str, Operator)] = &[
    ("StringEquals", op(Kind::String, false)),
    ("StringNotEquals", op(Kind::String, true)),
    ("StringEqualsIgnoreCase", op(Kind::StringIgnoreCase, false)),
    (
        "StringNotEqualsIgnoreCase",
        op(Kind::StringIgnoreCase, true),
    ),
    ("StringLike", op(Kind::StringLike, false)),
    ("StringNotLike", op(Kind::StringLike, true)),
    (
        "NumericEquals",
        op(Kind::Numeric(Comparison::Equals), false),
    ),
    (
        "NumericNotEquals",
        op(Kind::Numeric(Comparison::Equals), true),
    ),
    (
        "NumericLessThan",
        op(Kind::Numeric(Comparison::LessThan), false),
    ),
    (
        "NumericLessThanEquals",
        op(Kind::Numeric(Comparison::LessThanEquals), false),
    ),
    (
        "NumericGreaterThan",
        op(Kind::Numeric(Comparison::GreaterThan), false),
    ),
    (
        "NumericGreaterThanEquals",
        op(Kind::Numeric(Comparison::GreaterThanEquals), false),
    ),
    ("DateEquals", op(Kind::Date(Comparison::Equals), false)),
    ("DateNotEquals", op(Kind::Date(Comparison::Equals), true)),
    ("DateLessThan", op(Kind::Date(Comparison::LessThan), false)),
    (
        "DateLessThanEquals",
        op(Kind::Date(Comparison::LessThanEquals), false),
    ),
    (
        "DateGreaterThan",
        op(Kind::Date(Comparison::GreaterThan), false),
    ),
    (
        "DateGreaterThanEquals",
        op(Kind::Date(Comparison::GreaterThanEquals), false),
    ),
    ("Bool", op(Kind::Bool, false)),
    ("IpAddress", op(Kind::Ip, false)),
    ("NotIpAddress", op(Kind::Ip, true)),
    ("Null", op(Kind::Null, false)),
];

/// How a condition treats a key with several values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Quantifier {
    /// At least one of the request's values must match.
    ForAnyValue,
    /// Every one of the request's values must match. Holds when the request
    /// has no value at all, as in IAM: pair it with `Null` if that matters.
    ForAllValues,
}

/// One operator applied to one key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Condition {
    /// As written: `ForAnyValue:StringLikeIfExists`.
    operator_name: String,
    operator: Operator,
    quantifier: Option<Quantifier>,
    if_exists: bool,
    key: String,
    values: Vec<Pattern>,
}

impl Condition {
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn values(&self) -> &[Pattern] {
        &self.values
    }

    /// Whether the condition holds for the request described by `context`,
    /// as an `Allow` reads it: a negated operator, with no quantifier and no
    /// `IfExists`, does not hold for a request that lacks the key. A grant
    /// must never rest on a fact that is not known, such as the source
    /// address. Write `IfExists` to allow the request that lacks the key.
    pub(crate) fn holds_for_allow(&self, context: &Context) -> bool {
        let lacks_key = context
            .get(&self.key)
            .is_none_or(|values| values.is_empty());
        if lacks_key
            && self.operator.kind != Kind::Null
            && self.quantifier.is_none()
            && !self.if_exists
        {
            return false;
        }
        self.holds(context)
    }

    /// Whether the condition holds for the request described by `context`.
    pub(crate) fn holds(&self, context: &Context) -> bool {
        let request = context.get(&self.key).filter(|values| !values.is_empty());
        if self.operator.kind == Kind::Null {
            // `true`: the request must lack the key; `false`: it must have it.
            let wants_missing = self
                .values
                .iter()
                .any(|value| parse_bool(value.source()) == Some(true));
            return wants_missing == request.is_none();
        }
        let Some(request) = request else {
            return self.if_exists
                || match self.quantifier {
                    Some(Quantifier::ForAllValues) => true,
                    Some(Quantifier::ForAnyValue) => false,
                    None => self.operator.negated,
                };
        };
        // A value with a variable that the request lacks matches nothing.
        let expected: Vec<Resolved> = self
            .values
            .iter()
            .filter_map(|value| value.resolve(context))
            .collect();
        let one = |actual: &String| {
            let matched = expected
                .iter()
                .any(|value| self.operator.kind.matches(actual, value));
            matched != self.operator.negated
        };
        match self.quantifier {
            Some(Quantifier::ForAnyValue) => request.iter().any(one),
            Some(Quantifier::ForAllValues) => request.iter().all(one),
            None if self.operator.negated => request.iter().all(one),
            None => request.iter().any(one),
        }
    }
}

impl Kind {
    fn matches(self, actual: &str, expected: &Resolved) -> bool {
        match self {
            Self::String => actual == expected.text(),
            Self::StringIgnoreCase => actual.to_lowercase() == expected.text().to_lowercase(),
            Self::StringLike => expected.matches(actual, false),
            Self::Numeric(comparison) => {
                match (parse_number(actual), parse_number(&expected.text())) {
                    (Some(actual), Some(expected)) => {
                        comparison.holds(actual.partial_cmp(&expected))
                    }
                    _ => false,
                }
            }
            Self::Date(comparison) => match (parse_date(actual), parse_date(&expected.text())) {
                (Some(actual), Some(expected)) => comparison.holds(Some(actual.cmp(&expected))),
                _ => false,
            },
            Self::Bool => match (parse_bool(actual), parse_bool(&expected.text())) {
                (Some(actual), Some(expected)) => actual == expected,
                _ => false,
            },
            Self::Ip => match (actual.parse::<IpAddr>(), Cidr::parse(&expected.text())) {
                (Ok(ip), Some(network)) => network.contains(ip),
                _ => false,
            },
            Self::Null => false,
        }
    }

    /// The syntax of this operator's values: wildcards only for `StringLike`,
    /// variables only in string comparisons.
    fn syntax(self) -> Syntax {
        Syntax {
            wildcards: self == Self::StringLike,
            variables: matches!(
                self,
                Self::String | Self::StringIgnoreCase | Self::StringLike
            ),
        }
    }

    /// Checks a value that has no variables, so a policy cannot hold one that
    /// would never match.
    fn check(self, value: &str) -> Result<(), &'static str> {
        let valid = match self {
            Self::String | Self::StringIgnoreCase | Self::StringLike => true,
            Self::Numeric(_) => parse_number(value).is_some(),
            Self::Date(_) => parse_date(value).is_some(),
            Self::Bool | Self::Null => parse_bool(value).is_some(),
            Self::Ip => Cidr::parse(value).is_some(),
        };
        if valid {
            Ok(())
        } else {
            Err(match self {
                Self::Numeric(_) => "a number",
                Self::Date(_) => "a date (2026-12-31, 2026-12-31T23:59:59Z or seconds since 1970)",
                Self::Bool | Self::Null => "true or false",
                Self::Ip => "an IP address or a CIDR block (203.0.113.0/24)",
                Self::String | Self::StringIgnoreCase | Self::StringLike => "a string",
            })
        }
    }
}

impl Comparison {
    fn holds(self, ordering: Option<Ordering>) -> bool {
        let Some(ordering) = ordering else {
            return false;
        };
        match self {
            Self::Equals => ordering == Ordering::Equal,
            Self::LessThan => ordering == Ordering::Less,
            Self::LessThanEquals => ordering != Ordering::Greater,
            Self::GreaterThan => ordering == Ordering::Greater,
            Self::GreaterThanEquals => ordering != Ordering::Less,
        }
    }
}

/// Parses a `Condition` element into one condition per operator and key.
pub(crate) fn parse(value: &Value, path: &str) -> Result<Vec<Condition>, String> {
    let operators = value.as_object().ok_or_else(|| {
        format!("{path} must be an object: {{ \"<operator>\": {{ \"<key>\": <values> }} }}")
    })?;
    let mut conditions = Vec::new();
    for (operator_name, keys) in operators {
        let path = format!("{path}.{operator_name}");
        let (operator, quantifier, if_exists) = parse_operator(operator_name, &path)?;
        let keys = keys
            .as_object()
            .filter(|keys| !keys.is_empty())
            .ok_or_else(|| format!("{path} must be an object with at least one condition key"))?;
        for (key, values) in keys {
            let path = format!("{path}.{key}");
            let values = string_values(values, &path)?;
            if operator.kind == Kind::Null && values.len() != 1 {
                return Err(format!("{path}: Null takes a single true or false"));
            }
            let values = values
                .iter()
                .map(|value| {
                    let pattern = Pattern::parse(value, operator.kind.syntax())
                        .map_err(|reason| format!("{path}: {reason}"))?;
                    if pattern.variables().next().is_none() {
                        operator
                            .kind
                            .check(value)
                            .map_err(|wanted| format!("{path}: {value:?} is not {wanted}"))?;
                    }
                    Ok(pattern)
                })
                .collect::<Result<Vec<_>, String>>()?;
            conditions.push(Condition {
                operator_name: operator_name.clone(),
                operator,
                quantifier,
                if_exists,
                key: key.clone(),
                values,
            });
        }
    }
    Ok(conditions)
}

fn parse_operator(name: &str, path: &str) -> Result<(Operator, Option<Quantifier>, bool), String> {
    let (quantifier, rest) = if let Some(rest) = name.strip_prefix("ForAnyValue:") {
        (Some(Quantifier::ForAnyValue), rest)
    } else if let Some(rest) = name.strip_prefix("ForAllValues:") {
        (Some(Quantifier::ForAllValues), rest)
    } else {
        (None, name)
    };
    let (if_exists, base) = match rest.strip_suffix("IfExists") {
        Some(base) => (true, base),
        None => (false, rest),
    };
    let Some(&(_, operator)) = OPERATORS.iter().find(|(known, _)| *known == base) else {
        let known: Vec<&str> = OPERATORS.iter().map(|(name, _)| *name).collect();
        return Err(format!(
            "{path}: unknown operator {name:?}. Operators are {}, optionally prefixed with \
             ForAnyValue: or ForAllValues: and suffixed with IfExists",
            known.join(", ")
        ));
    };
    if operator.kind == Kind::Null && (quantifier.is_some() || if_exists) {
        return Err(format!(
            "{path}: Null takes neither ForAnyValue:, ForAllValues: nor IfExists"
        ));
    }
    Ok((operator, quantifier, if_exists))
}

/// A value or an array of values. Numbers and booleans are accepted and
/// read as text, as IAM does.
fn string_values(value: &Value, path: &str) -> Result<Vec<String>, String> {
    let one = |value: &Value| match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        _ => None,
    };
    let values = match value {
        Value::Array(items) => items.iter().map(one).collect::<Option<Vec<_>>>(),
        other => one(other).map(|value| vec![value]),
    };
    values.filter(|values| !values.is_empty()).ok_or_else(|| {
        format!("{path} must be a string, a number, true or false, or a non-empty array of them")
    })
}

/// The conditions back as a `Condition` element, grouped by operator in
/// the order they were written.
pub(crate) fn to_value(conditions: &[Condition]) -> Value {
    let mut operators = Map::new();
    for condition in conditions {
        let keys = operators
            .entry(condition.operator_name.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Value::Object(keys) = keys {
            keys.insert(
                condition.key.clone(),
                one_or_many(condition.values.iter().map(Pattern::source)),
            );
        }
    }
    Value::Object(operators)
}

/// A string when there is one, an array otherwise.
pub(crate) fn one_or_many<'a>(values: impl ExactSizeIterator<Item = &'a str>) -> Value {
    if values.len() == 1 {
        values
            .map(|value| Value::String(value.to_owned()))
            .next()
            .unwrap_or(Value::Null)
    } else {
        Value::Array(
            values
                .map(|value| Value::String(value.to_owned()))
                .collect(),
        )
    }
}

fn parse_number(value: &str) -> Option<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
}

fn parse_bool(value: &str) -> Option<bool> {
    if value.eq_ignore_ascii_case("true") {
        Some(true)
    } else if value.eq_ignore_ascii_case("false") {
        Some(false)
    } else {
        None
    }
}

/// RFC 3339 (`2026-12-31T23:59:59Z`), a date (`2026-12-31`, midnight UTC),
/// or seconds since 1970. Second 60 reads as the last nanosecond of second
/// 59. A time past ±9999 reads as [`Timestamp::MIN`] or [`Timestamp::MAX`]
/// up to the years -262,143 and 262,142, and is refused past them
/// (ADR 0058).
fn parse_date(value: &str) -> Option<Timestamp> {
    if let Ok(date) = Timestamp::parse_from_rfc3339(value) {
        return Some(date);
    }
    if let Ok(date) = Timestamp::parse_from_ymd(value) {
        return Some(date);
    }
    value
        .parse::<i64>()
        .ok()
        .and_then(Timestamp::from_timestamp_clamped)
}

/// An IP address range: `203.0.113.0/24`, `2001:db8::/32`, or one address.
/// An IPv4-mapped range, `::ffff:203.0.113.0/120`, is the IPv4 range it
/// maps, so that it holds for a client however its address was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cidr {
    network: IpAddr,
    prefix: u8,
}

impl Cidr {
    fn parse(value: &str) -> Option<Self> {
        let (address, prefix) = match value.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix)),
            None => (value, None),
        };
        let network: IpAddr = address.parse().ok()?;
        let max = if network.is_ipv4() { 32 } else { 128 };
        let prefix = match prefix {
            Some(prefix) => prefix.parse::<u8>().ok().filter(|prefix| *prefix <= max)?,
            None => max,
        };
        if let IpAddr::V6(v6) = network
            && let Some(v4) = v6.to_ipv4_mapped()
            && prefix >= 96
        {
            return Some(Self {
                network: IpAddr::V4(v4),
                prefix: prefix - 96,
            });
        }
        Some(Self { network, prefix })
    }

    fn contains(self, ip: IpAddr) -> bool {
        // An IPv4 client on an IPv6 socket shows up as ::ffff:a.b.c.d, and
        // an IPv6 range may cover IPv4 clients through their mapped form.
        let ip = match ip {
            IpAddr::V6(v6) if self.network.is_ipv4() => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
            IpAddr::V4(v4) if self.network.is_ipv6() => IpAddr::V6(v4.to_ipv6_mapped()),
            _ => ip,
        };
        match (self.network, ip) {
            (IpAddr::V4(network), IpAddr::V4(ip)) => {
                let mask = mask_v4(self.prefix);
                u32::from(network) & mask == u32::from(ip) & mask
            }
            (IpAddr::V6(network), IpAddr::V6(ip)) => {
                let mask = mask_v6(self.prefix);
                u128::from(network) & mask == u128::from(ip) & mask
            }
            _ => false,
        }
    }
}

/// The network bits of a prefix: `/24` is `255.255.255.0`. A shift by the
/// full width (`/0`) overflows and leaves no bits.
fn mask_v4(prefix: u8) -> u32 {
    u32::MAX.checked_shl(u32::from(32 - prefix)).unwrap_or(0)
}

fn mask_v6(prefix: u8) -> u128 {
    u128::MAX.checked_shl(u32::from(128 - prefix)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn conditions(value: Value) -> Vec<Condition> {
        parse(&value, "Condition").unwrap()
    }

    fn holds(value: Value, context: &Context) -> bool {
        conditions(value)
            .iter()
            .all(|condition| condition.holds(context))
    }

    fn context(pairs: &[(&str, &[&str])]) -> Context {
        let mut context = Context::new();
        for (key, values) in pairs {
            context.set(
                key,
                values.iter().map(|value| (*value).to_owned()).collect(),
            );
        }
        context
    }

    #[test]
    fn string_operators() {
        let request = context(&[("orders:Status", &["placed"])]);

        assert!(holds(
            json!({ "StringEquals": { "orders:Status": "placed" } }),
            &request
        ));
        assert!(holds(
            json!({ "StringEquals": { "orders:Status": ["cancelled", "placed"] } }),
            &request
        ));
        assert!(!holds(
            json!({ "StringEquals": { "orders:Status": "Placed" } }),
            &request
        ));
        assert!(holds(
            json!({ "StringEqualsIgnoreCase": { "orders:Status": "PLACED" } }),
            &request
        ));
        assert!(holds(
            json!({ "StringNotEquals": { "orders:Status": "cancelled" } }),
            &request
        ));
        assert!(!holds(
            json!({ "StringNotEquals": { "orders:Status": ["placed", "x"] } }),
            &request
        ));
        assert!(holds(
            json!({ "StringLike": { "orders:Status": "pl*" } }),
            &request
        ));
        assert!(holds(
            json!({ "StringNotLike": { "orders:Status": "c*" } }),
            &request
        ));
        assert!(
            !holds(
                json!({ "StringEquals": { "orders:Status": "pl*" } }),
                &request
            ),
            "no wildcards in StringEquals"
        );
    }

    #[test]
    fn keys_are_case_insensitive() {
        let request = context(&[("orders:status", &["placed"])]);

        assert!(holds(
            json!({ "StringEquals": { "ORDERS:Status": "placed" } }),
            &request
        ));
    }

    #[test]
    fn numbers_dates_booleans_and_addresses() {
        let request = context(&[
            ("orders:TotalCents", &["4200"]),
            ("request:CurrentTime", &["2026-12-04T10:00:00Z"]),
            ("principal:EmailVerified", &["true"]),
            ("request:SourceIp", &["203.0.113.7"]),
        ]);

        assert!(holds(
            json!({ "NumericLessThanEquals": { "orders:TotalCents": 4200 } }),
            &request
        ));
        assert!(!holds(
            json!({ "NumericLessThan": { "orders:TotalCents": "4200" } }),
            &request
        ));
        assert!(holds(
            json!({ "NumericGreaterThan": { "orders:TotalCents": "99.5" } }),
            &request
        ));
        assert!(holds(
            json!({ "NumericNotEquals": { "orders:TotalCents": 1 } }),
            &request
        ));
        assert!(holds(
            json!({ "DateGreaterThan": { "request:CurrentTime": "2026-12-01" } }),
            &request
        ));
        assert!(holds(
            json!({ "DateLessThan": { "request:CurrentTime": "2026-12-04T10:00:01Z" } }),
            &request
        ));
        assert!(!holds(
            json!({ "DateLessThan": { "request:CurrentTime": 1_764_806_400 } }),
            &request
        ));
        assert!(holds(
            json!({ "Bool": { "principal:EmailVerified": true } }),
            &request
        ));
        assert!(holds(
            json!({ "IpAddress": { "request:SourceIp": ["10.0.0.0/8", "203.0.113.0/24"] } }),
            &request
        ));
        assert!(!holds(
            json!({ "NotIpAddress": { "request:SourceIp": "203.0.113.7" } }),
            &request
        ));
    }

    #[test]
    fn dates_read_as_they_always_have() {
        // A policy keeps its dates as they were written, and is read again
        // for each request, so a new time type reads and refuses what this
        // one does (#114): a date it no longer read would fail every request
        // that loads the policy.
        let at = |seconds, nanos| Timestamp::from_timestamp(seconds, nanos).unwrap();
        for (value, instant) in [
            ("2026-12-31T23:59:59Z", at(1_798_761_599, 0)),
            ("2026-12-31t23:59:59z", at(1_798_761_599, 0)),
            ("2026-12-31 23:59:59Z", at(1_798_761_599, 0)),
            (
                "2026-12-31T23:59:59.1234567891Z",
                at(1_798_761_599, 123_456_789),
            ),
            ("2026-12-31T23:59:59+01:00", at(1_798_757_999, 0)),
            ("2026-12-31T23:59:59-00:00", at(1_798_761_599, 0)),
            // A date, at midnight UTC.
            ("2026-12-31", at(1_798_675_200, 0)),
            ("2026-1-5", at(1_767_571_200, 0)),
            ("+2026-12-31", at(1_798_675_200, 0)),
            (" 2026-12-31", at(1_798_675_200, 0)),
            ("0000-01-01", at(-62_167_219_200, 0)),
            // Seconds since 1970, which is what a date without dashes reads as.
            ("20261231", at(20_261_231, 0)),
            ("+5", at(5, 0)),
            ("-1", at(-1, 0)),
            ("253402300799", at(253_402_300_799, 0)),
        ] {
            assert_eq!(parse_date(value), Some(instant), "{value:?}");
        }
        // Read, though the instant may change with the type: a second 60,
        // and a year beyond ±9999, up to the range's edges.
        for value in [
            "2026-12-31T23:59:60Z",
            "2026-06-15T23:59:60Z",
            "2026-12-31T23:59:60+01:00",
            "-262143-01-01",
            "+262142-12-31",
            "253402300800",
        ] {
            assert!(parse_date(value).is_some(), "{value:?}");
        }
        for value in [
            "2026-12-31T23:59:59+0100",
            "2026-12-31T23:59:59+24:00",
            "2026-12-31T23:59Z",
            "2026-12-31T23:59:59",
            "2026-12-31T23:59:59.Z",
            "2026-12-31T23:59:59,5Z",
            "2026-12-31_23:59:59Z",
            "2026-12-31 ",
            "02026-12-31",
            "2026-02-30",
            "-262144-01-01",
            "+262143-01-01",
            " 5",
            "1.5",
        ] {
            assert_eq!(parse_date(value), None, "{value:?}");
        }
    }

    #[test]
    fn ip_ranges_of_both_families() {
        let v6 = context(&[("request:SourceIp", &["2001:db8::1"])]);
        let mapped = context(&[("request:SourceIp", &["::ffff:192.0.2.1"])]);

        assert!(holds(
            json!({ "IpAddress": { "request:SourceIp": "2001:db8::/32" } }),
            &v6
        ));
        assert!(!holds(
            json!({ "IpAddress": { "request:SourceIp": "192.0.2.0/24" } }),
            &v6
        ));
        assert!(holds(
            json!({ "IpAddress": { "request:SourceIp": "192.0.2.0/24" } }),
            &mapped
        ));
        assert!(holds(
            json!({ "IpAddress": { "request:SourceIp": "::ffff:192.0.2.0/120" } }),
            &mapped
        ));
        assert!(holds(
            json!({ "IpAddress": { "request:SourceIp": "0.0.0.0/0" } }),
            &mapped
        ));

        // A mapped range holds for the IPv4 address, read either way.
        let v4 = context(&[("request:SourceIp", &["10.1.2.3"])]);
        let mapped_v4 = context(&[("request:SourceIp", &["::ffff:10.1.2.3"])]);
        let elsewhere = context(&[("request:SourceIp", &["11.0.0.1"])]);
        for network in ["::ffff:10.0.0.0/104", "::ffff:10.1.2.3"] {
            let condition = json!({ "IpAddress": { "request:SourceIp": network } });
            assert!(holds(condition.clone(), &v4), "{network}");
            assert!(holds(condition.clone(), &mapped_v4), "{network}");
            assert!(!holds(condition, &elsewhere), "{network}");
        }
        assert!(holds(
            json!({ "IpAddress": { "request:SourceIp": "::/0" } }),
            &v4
        ));
    }

    #[test]
    fn which_conditions_hold_without_their_key() {
        let empty = Context::new();

        assert!(!holds(
            json!({ "StringEquals": { "orders:Status": "placed" } }),
            &empty
        ));
        assert!(holds(
            json!({ "StringNotEquals": { "orders:Status": "placed" } }),
            &empty
        ));
        assert!(holds(
            json!({ "StringEqualsIfExists": { "orders:Status": "placed" } }),
            &empty
        ));
        assert!(holds(
            json!({ "Null": { "orders:Status": "true" } }),
            &empty
        ));
        assert!(!holds(
            json!({ "Null": { "orders:Status": false } }),
            &empty
        ));
        assert!(!holds(
            json!({ "ForAnyValue:StringEquals": { "principal:Role": "admin" } }),
            &empty
        ));
        assert!(
            !holds(
                json!({ "ForAnyValue:StringNotEquals": { "principal:Role": "admin" } }),
                &empty
            ),
            "no value is there that could differ"
        );
        assert!(holds(
            json!({ "ForAllValues:StringEquals": { "principal:Role": "admin" } }),
            &empty
        ));
        assert!(holds(
            json!({ "ForAllValues:StringNotEquals": { "principal:Role": "admin" } }),
            &empty
        ));
        assert!(holds(
            json!({ "ForAnyValue:StringEqualsIfExists": { "principal:Role": "admin" } }),
            &empty
        ));
    }

    #[test]
    fn multivalued_keys() {
        let request = context(&[("principal:Role", &["authenticated", "support"])]);

        assert!(holds(
            json!({ "ForAnyValue:StringEquals": { "principal:Role": "support" } }),
            &request
        ));
        assert!(!holds(
            json!({ "ForAllValues:StringEquals": { "principal:Role": "support" } }),
            &request
        ));
        assert!(holds(
            json!({ "ForAllValues:StringEquals": { "principal:Role": ["support", "authenticated"] } }),
            &request
        ));
        assert!(!holds(
            json!({ "StringNotEquals": { "principal:Role": "support" } }),
            &request
        ));
        assert!(holds(
            json!({ "ForAnyValue:StringNotEquals": { "principal:Role": "support" } }),
            &request
        ));
    }

    #[test]
    fn variables_in_values() {
        let mut request = context(&[("orders:CustomerId", &["42"])]);
        let own = json!({ "StringEquals": { "orders:CustomerId": "${principal:Id}" } });
        let of_others = json!({ "StringNotEquals": { "orders:CustomerId": "${principal:Id}" } });

        assert!(
            !holds(own.clone(), &request),
            "nothing equals a value that is not there"
        );
        assert!(holds(of_others.clone(), &request));
        request.set("principal:Id", vec!["42".to_owned()]);
        assert!(holds(own, &request));
        assert!(!holds(of_others, &request));
    }

    #[test]
    fn every_operator_and_key_must_hold() {
        let request = context(&[
            ("orders:Status", &["placed"]),
            ("orders:TotalCents", &["100"]),
        ]);

        assert!(holds(
            json!({
                "StringEquals": { "orders:Status": "placed" },
                "NumericLessThan": { "orders:TotalCents": 1000 }
            }),
            &request
        ));
        assert!(!holds(
            json!({
                "StringEquals": { "orders:Status": "placed", "orders:TotalCents": "5" }
            }),
            &request
        ));
    }

    #[test]
    fn invalid_conditions_are_refused_with_the_reason() {
        for (condition, reason) in [
            (json!([]), "must be an object"),
            (
                json!({ "StringEqual": { "k:K": "v" } }),
                "unknown operator \"StringEqual\"",
            ),
            (json!({ "StringEquals": {} }), "at least one condition key"),
            (json!({ "StringEquals": { "k:K": [] } }), "non-empty array"),
            (
                json!({ "StringEquals": { "k:K": { "a": 1 } } }),
                "must be a string",
            ),
            (
                json!({ "NumericLessThan": { "k:K": "lots" } }),
                "is not a number",
            ),
            (
                json!({ "DateLessThan": { "k:K": "soon" } }),
                "is not a date",
            ),
            (json!({ "Bool": { "k:K": "yes" } }), "is not true or false"),
            (
                json!({ "IpAddress": { "k:K": "10.0.0.0/33" } }),
                "is not an IP address",
            ),
            (
                json!({ "Null": { "k:K": ["true", "false"] } }),
                "single true or false",
            ),
            (
                json!({ "ForAnyValue:Null": { "k:K": "true" } }),
                "Null takes neither",
            ),
            (
                json!({ "NumericLessThan": { "k:K": "${principal:Id}" } }),
                "is not a number",
            ),
            (
                json!({ "StringEquals": { "k:K": "${oops" } }),
                "without closing",
            ),
        ] {
            let err = parse(&condition, "Condition").unwrap_err();
            assert!(err.contains(reason), "{condition}: {err}");
        }
    }

    #[test]
    fn round_trips_to_json_grouped_by_operator() {
        let written = json!({
            "StringEquals": { "orders:Status": "placed", "orders:CustomerId": ["1", "2"] },
            "ForAnyValue:StringLike": { "principal:Role": "sup*" }
        });

        assert_eq!(to_value(&conditions(written.clone())), written);
    }

    mod properties {
        use std::net::{Ipv4Addr, Ipv6Addr};

        use proptest::prelude::*;
        use proptest::string::string_regex;

        use super::*;

        /// An operator as a policy may write it: one of [`OPERATORS`], with
        /// a quantifier and `IfExists` where it takes them.
        fn operator() -> impl Strategy<Value = (String, Kind)> {
            (
                prop::sample::select(OPERATORS),
                prop::option::of(any::<bool>()),
                any::<bool>(),
            )
                .prop_map(|((name, operator), for_any_value, if_exists)| {
                    if operator.kind == Kind::Null {
                        return (name.to_owned(), operator.kind);
                    }
                    let quantifier = match for_any_value {
                        None => "",
                        Some(true) => "ForAnyValue:",
                        Some(false) => "ForAllValues:",
                    };
                    let if_exists = if if_exists { "IfExists" } else { "" };
                    (format!("{quantifier}{name}{if_exists}"), operator.kind)
                })
        }

        fn key() -> impl Strategy<Value = String> {
            string_regex("[a-z]{1,8}:[A-Za-z]{1,8}").unwrap()
        }

        /// A value that the operators of `kind` accept: one, or but for
        /// `Null`, an array of one or two.
        fn values(kind: Kind) -> BoxedStrategy<Value> {
            let one = match kind {
                Kind::String | Kind::StringIgnoreCase | Kind::StringLike => prop_oneof![
                    string_regex("[a-zA-Z0-9 *?:/._-]{0,12}")
                        .unwrap()
                        .prop_map(Value::from),
                    string_regex("[a-z]{0,4}\\$\\{(principal:Id|[*?$])\\}[a-z]{0,4}")
                        .unwrap()
                        .prop_map(Value::from),
                    any::<i64>().prop_map(Value::from),
                    any::<bool>().prop_map(Value::from),
                ]
                .boxed(),
                Kind::Numeric(_) => prop_oneof![
                    any::<i64>().prop_map(Value::from),
                    (-1e12..1e12_f64).prop_map(Value::from),
                    any::<i32>().prop_map(|number| Value::from(number.to_string())),
                ]
                .boxed(),
                Kind::Date(_) => prop_oneof![
                    (0..=9999_u32, 1..=12_u32, 1..=28_u32).prop_map(|(year, month, day)| {
                        Value::from(format!("{year:04}-{month:02}-{day:02}"))
                    }),
                    (0..=9999_u32, 1..=12_u32, 1..=28_u32, 0..24_u32, 0..60_u32, 0..=60_u32)
                        .prop_map(|(year, month, day, hour, minute, second)| {
                            Value::from(format!(
                                "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z"
                            ))
                        }),
                    (-1_000_000_000_000_i64..1_000_000_000_000).prop_map(Value::from),
                ]
                .boxed(),
                Kind::Bool | Kind::Null => prop_oneof![
                    any::<bool>().prop_map(Value::from),
                    prop::sample::select(&["true", "False", "TRUE"][..]).prop_map(Value::from),
                ]
                .boxed(),
                Kind::Ip => prop_oneof![
                    (any::<u32>(), 0..=32_u8).prop_map(|(address, prefix)| {
                        Value::from(format!("{}/{prefix}", Ipv4Addr::from(address)))
                    }),
                    (any::<u128>(), 0..=128_u8).prop_map(|(address, prefix)| {
                        Value::from(format!("{}/{prefix}", Ipv6Addr::from(address)))
                    }),
                    (any::<u32>(), 96..=128_u8).prop_map(|(address, prefix)| {
                        let mapped = Ipv4Addr::from(address).to_ipv6_mapped();
                        Value::from(format!("{mapped}/{prefix}"))
                    }),
                    any::<u32>()
                        .prop_map(|address| Value::from(Ipv4Addr::from(address).to_string())),
                ]
                .boxed(),
            };
            if kind == Kind::Null {
                one
            } else {
                prop_oneof![
                    one.clone(),
                    prop::collection::vec(one, 1..3).prop_map(Value::Array),
                ]
                .boxed()
            }
        }

        /// A `Condition` element: one to three operators, each with one or
        /// two keys.
        fn conditions() -> impl Strategy<Value = Value> {
            let operator_and_keys = operator().prop_flat_map(|(name, kind)| {
                (
                    Just(name),
                    prop::collection::vec((key(), values(kind)), 1..3),
                )
            });
            prop::collection::vec(operator_and_keys, 1..4).prop_map(|operators| {
                let mut element = Map::new();
                for (name, keys) in operators {
                    element.insert(name, Value::Object(keys.into_iter().collect()));
                }
                Value::Object(element)
            })
        }

        /// What a request could say: times, addresses, numbers, flags and
        /// any other text.
        fn fact() -> impl Strategy<Value = String> {
            prop_oneof![
                Just("2026-12-31T23:59:59Z".to_owned()),
                any::<i64>().prop_map(|number| number.to_string()),
                any::<u32>().prop_map(|address| Ipv4Addr::from(address).to_string()),
                any::<u128>().prop_map(|address| Ipv6Addr::from(address).to_string()),
                prop::sample::select(
                    &["true", "False", "", "${principal:Id}", "-1e308", "NaN"][..]
                )
                .prop_map(str::to_owned),
                prop::collection::vec(any::<char>(), 0..16).prop_map(String::from_iter),
            ]
        }

        /// Any value a `Condition` element could hold under a key.
        fn any_value() -> impl Strategy<Value = Value> {
            let one = prop_oneof![
                Just(Value::Null),
                any::<bool>().prop_map(Value::from),
                any::<i64>().prop_map(Value::from),
                any::<f64>().prop_map(Value::from),
                fact().prop_map(Value::from),
            ];
            prop_oneof![
                one.clone(),
                prop::collection::vec(one, 0..3).prop_map(Value::Array),
                Just(json!({})),
            ]
        }

        proptest! {
            #[test]
            fn written_conditions_read_back_the_same(element in conditions()) {
                let written = parse(&element, "Condition").unwrap();

                let read = parse(&to_value(&written), "Condition").unwrap();

                prop_assert_eq!(read, written);
            }

            #[test]
            fn reading_any_operator_and_value_never_panics(
                operator in prop_oneof![
                    operator().prop_map(|(name, _)| name),
                    prop::sample::select(&["ForAnyValue:Null", "NullIfExists", "IfExists", ""][..])
                        .prop_map(str::to_owned),
                    prop::collection::vec(any::<char>(), 0..16).prop_map(String::from_iter),
                ],
                key in key(),
                value in any_value(),
            ) {
                let mut keys = Map::new();
                keys.insert(key, value);
                let mut element = Map::new();
                element.insert(operator, Value::Object(keys));

                let _ = parse(&Value::Object(element), "Condition");
            }

            #[test]
            fn a_condition_holds_or_not_for_any_request_without_panicking(
                element in conditions(),
                facts in prop::collection::vec(prop::collection::vec(fact(), 0..3), 0..6),
                principal in fact(),
            ) {
                let conditions = parse(&element, "Condition").unwrap();
                let mut context = Context::new();
                context.set("principal:Id", vec![principal]);
                for (condition, values) in conditions.iter().zip(facts) {
                    context.set(condition.key(), values);
                }

                for condition in &conditions {
                    let _ = condition.holds(&context);
                }
            }
        }
    }
}
