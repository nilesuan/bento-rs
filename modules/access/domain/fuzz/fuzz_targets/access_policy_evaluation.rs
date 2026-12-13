//! Policies with conditions, as an admin writes them, evaluated for any
//! request: the operators read the request's facts, and the policy's
//! values, as text, numbers, dates, booleans and IP addresses.
//!
//! Whatever the policy and the request, evaluation keeps IAM's rules:
//! nothing is allowed unless a statement allows it, and a statement that
//! denies it wins over any that allows it.
#![no_main]

use std::net::IpAddr;

use access_domain::{Context, GLOBAL_KEYS, Policy, PolicyDocument, PolicyName, Verdict, evaluate};
use kernel::{SecondsFormat, Timestamp};
use libfuzzer_sys::{
    arbitrary::{Result, Unstructured},
    fuzz_target,
};
use serde_json::{Map, Value, json};

/// The operators of `condition.rs`, as IAM names them.
const OPERATORS: &[&str] = &[
    "StringEquals",
    "StringNotEquals",
    "StringEqualsIgnoreCase",
    "StringNotEqualsIgnoreCase",
    "StringLike",
    "StringNotLike",
    "NumericEquals",
    "NumericNotEquals",
    "NumericLessThan",
    "NumericLessThanEquals",
    "NumericGreaterThan",
    "NumericGreaterThanEquals",
    "DateEquals",
    "DateNotEquals",
    "DateLessThan",
    "DateLessThanEquals",
    "DateGreaterThan",
    "DateGreaterThanEquals",
    "Bool",
    "IpAddress",
    "NotIpAddress",
    "Null",
];

fuzz_target!(|data: &[u8]| {
    let _ = check(&mut Unstructured::new(data));
});

fn check(u: &mut Unstructured<'_>) -> Result<()> {
    let mut statements = Vec::new();
    for _ in 0..u.int_in_range(1..=3)? {
        statements.push(statement(u)?);
    }
    let Ok(document) = PolicyDocument::from_value(&json!({ "Statement": statements })) else {
        return Ok(());
    };
    // The same statements, each of them denying.
    let mut denying = document.to_value();
    for statement in denying["Statement"].as_array_mut().expect("statements") {
        statement["Effect"] = Value::from("Deny");
    }
    let denying = PolicyDocument::from_value(&denying).expect("the same statements");
    let (policy, deny) = (named("Fuzz", document), named("FuzzDeny", denying));

    let action = *u.choose(&["fuzz:Read", "fuzz:Write", "other:Read"])?;
    let resource = *u.choose(&["urn:bento::fuzz:thing/1", "urn:bento::other:thing/1"])?;
    let mut context = Context::new();
    for _ in 0..u.int_in_range(0..=4)? {
        let key = key(u)?;
        let mut values = Vec::new();
        for _ in 0..u.int_in_range(0..=3)? {
            values.push(value(u)?);
        }
        context.set(&key, values);
    }
    let request =
        |policies: &[&Policy]| evaluate(policies.iter().copied(), action, resource, &context);

    // A statement applies whatever its effect: its denying copy says when.
    let applies = match request(&[&deny]) {
        Verdict::Denied { .. } => true,
        Verdict::NotAllowed => false,
        allowed => panic!("statements that only deny allowed it: {allowed:?}"),
    };
    let alone = request(&[&policy]);
    if applies {
        assert_ne!(alone, Verdict::NotAllowed);
        // One that denies wins, whichever policy comes first.
        for both in [request(&[&policy, &deny]), request(&[&deny, &policy])] {
            assert!(matches!(both, Verdict::Denied { .. }), "{both:?}");
        }
    } else {
        assert_eq!(
            alone,
            Verdict::NotAllowed,
            "nothing applies, so nothing is allowed"
        );
    }
    Ok(())
}

fn named(name: &str, document: PolicyDocument) -> Policy {
    let name = PolicyName::parse(name).expect("a valid name");
    Policy::create(name, "", document, Timestamp::UNIX_EPOCH).expect("a valid policy")
}

/// A statement that allows or denies, with or without `Not`, and with up to
/// three conditions.
fn statement(u: &mut Unstructured<'_>) -> Result<Value> {
    let mut statement = Map::new();
    let effect = if u.arbitrary()? { "Allow" } else { "Deny" };
    statement.insert("Effect".to_owned(), Value::from(effect));
    let action = if u.arbitrary()? {
        "NotAction"
    } else {
        "Action"
    };
    let actions = ["*", "fuzz:*", "fuzz:Read", "fuzz:Re?d", "fuzz:READ"];
    statement.insert(action.to_owned(), Value::from(*u.choose(&actions)?));
    let resource = if u.arbitrary()? {
        "NotResource"
    } else {
        "Resource"
    };
    let resources = [
        "*",
        "urn:bento::fuzz:*",
        "urn:bento::fuzz:thing/1",
        "urn:bento::fuzz:thing/${principal:Id}",
        "urn:*:thing/?",
    ];
    statement.insert(resource.to_owned(), Value::from(*u.choose(&resources)?));
    let mut conditions = Map::new();
    for _ in 0..u.int_in_range(0..=3)? {
        let quantifier = *u.choose(&["", "ForAnyValue:", "ForAllValues:"])?;
        let operator = *u.choose(OPERATORS)?;
        let if_exists = if u.arbitrary()? { "IfExists" } else { "" };
        let mut values = Vec::new();
        for _ in 0..u.int_in_range(1..=3)? {
            values.push(Value::from(value(u)?));
        }
        let keys = conditions
            .entry(format!("{quantifier}{operator}{if_exists}"))
            .or_insert_with(|| Value::Object(Map::new()));
        keys[key(u)?.as_str()] = Value::Array(values);
    }
    if !conditions.is_empty() {
        statement.insert("Condition".to_owned(), Value::Object(conditions));
    }
    Ok(Value::Object(statement))
}

/// A condition key: a global one, a module's, or any text.
fn key(u: &mut Unstructured<'_>) -> Result<String> {
    Ok(match u.int_in_range(0..=2)? {
        0 => (*u.choose(GLOBAL_KEYS)?).to_owned(),
        1 => "fuzz:Fact".to_owned(),
        _ => u.arbitrary()?,
    })
}

/// A condition's value or a request's fact: any text, or text that an
/// operator reads as a number, a date, a boolean, an IP address or a
/// variable.
fn value(u: &mut Unstructured<'_>) -> Result<String> {
    Ok(match u.int_in_range(0..=6)? {
        0 => u.arbitrary::<f64>()?.to_string(),
        1 => u.arbitrary::<i64>()?.to_string(),
        2 => {
            let seconds =
                u.int_in_range(Timestamp::MIN.timestamp()..=Timestamp::MAX.timestamp())?;
            let nanos = u.int_in_range(0..=999_999_999)?;
            let at = Timestamp::from_timestamp(seconds, nanos).expect("a time in range");
            let format = *u.choose(&[
                SecondsFormat::Secs,
                SecondsFormat::AutoSi,
                SecondsFormat::Nanos,
            ])?;
            at.to_rfc3339_opts(format, u.arbitrary()?)
        }
        3 => u.arbitrary::<bool>()?.to_string(),
        4 => {
            let ip = if u.arbitrary()? {
                IpAddr::from(u.arbitrary::<[u8; 4]>()?)
            } else {
                IpAddr::from(u.arbitrary::<[u8; 16]>()?)
            };
            if u.arbitrary()? {
                format!("{ip}/{}", u.int_in_range(0..=128_u8)?)
            } else {
                ip.to_string()
            }
        }
        5 => format!("${{{}}}", key(u)?),
        _ => u.arbitrary()?,
    })
}
