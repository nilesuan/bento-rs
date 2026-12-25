//! Policies with conditions, as an admin writes them, evaluated for any
//! request: the operators read the request's facts, and the policy's
//! values, as text, numbers, dates, booleans and IP addresses.
//!
//! Whatever the policy and the request, evaluation keeps IAM's rules:
//! nothing is allowed unless a statement allows it, and a statement that
//! denies it wins over any that allows it. A statement that allows gives
//! nothing where the request has no value for its variable. And a request
//! without a value may do no more than one whose value nothing else has,
//! unless a condition tests the variable's own key.
#![no_main]

use std::{collections::BTreeSet, net::IpAddr};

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
    let written = document.to_value();
    // The same statements, each of them denying.
    let mut denying = written.clone();
    for statement in denying["Statement"].as_array_mut().expect("statements") {
        statement["Effect"] = Value::from("Deny");
    }
    let (variables, tested) = keys(&denying);
    let denying = PolicyDocument::from_value(&denying).expect("the same statements");
    let (policy, deny) = (named("Fuzz", document), named("FuzzDeny", denying));

    let action = *u.choose(&["fuzz:Read", "fuzz:Write", "other:Read"])?;
    let resource = *u.choose(&["urn:bento::fuzz:thing/1", "urn:bento::other:thing/1"])?;
    let mut context = Context::new();
    let mut facts = vec![resource.to_owned()];
    for _ in 0..u.int_in_range(0..=4)? {
        let key = key(u)?;
        let mut values = Vec::new();
        for _ in 0..u.int_in_range(0..=3)? {
            values.push(value(u)?);
        }
        facts.extend_from_slice(&values);
        context.set(&key, values);
    }
    let request = |context: &Context, policies: &[&Policy]| {
        evaluate(policies.iter().copied(), action, resource, context)
    };
    let missing: Vec<&String> = variables
        .iter()
        .filter(|key| context.get(key).is_none_or(|values| values.len() != 1))
        .collect();

    // Its denying copy says when a statement applies, whatever its effect,
    // but for one that allows and whose variable has no value: that one
    // never applies.
    let applies = match request(&context, &[&deny]) {
        Verdict::Denied { .. } => true,
        Verdict::NotAllowed => false,
        allowed => panic!("statements that only deny allowed it: {allowed:?}"),
    };
    let alone = request(&context, &[&policy]);
    if applies {
        assert!(alone != Verdict::NotAllowed || !missing.is_empty());
        // One that denies wins, whichever policy comes first.
        for both in [[&policy, &deny], [&deny, &policy]] {
            let both = request(&context, &both);
            assert!(matches!(both, Verdict::Denied { .. }), "{both:?}");
        }
    } else {
        assert_eq!(
            alone,
            Verdict::NotAllowed,
            "nothing applies, so nothing is allowed"
        );
    }

    // One that allows and whose variable has no value gives nothing.
    for statement in written["Statement"].as_array().expect("statements") {
        let one = json!({ "Statement": [statement] });
        let (variables, _) = keys(&one);
        if statement["Effect"] == "Allow" && missing.iter().any(|key| variables.contains(*key)) {
            let one = PolicyDocument::from_value(&one).expect("one of the statements");
            let verdict = request(&context, &[&named("FuzzOne", one)]);
            assert_eq!(verdict, Verdict::NotAllowed, "a variable has no value");
        }
    }

    // The same request, with a value that nothing else has in place of each
    // that is missing. A condition that tests the key itself would see it.
    if missing.iter().any(|key| tested.contains(*key)) {
        return Ok(());
    }
    let mut nobody = "0".to_owned();
    while facts.iter().any(|fact| fact.contains(&nobody)) {
        nobody.push('0');
    }
    let mut stranger = context.clone();
    for key in missing {
        stranger.set(key, vec![nobody.clone()]);
    }
    let denied = matches!(request(&stranger, &[&deny]), Verdict::Denied { .. });
    assert_eq!(denied, applies, "with a value that nothing else has");
    let theirs = request(&stranger, &[&policy]);
    assert!(
        matches!(
            (&alone, &theirs),
            (Verdict::Denied { .. }, Verdict::Denied { .. })
                | (Verdict::Allowed { .. }, Verdict::Allowed { .. })
                | (
                    Verdict::NotAllowed,
                    Verdict::Allowed { .. } | Verdict::NotAllowed
                )
        ),
        "{alone:?}, and {theirs:?} with a value that nothing else has"
    );
    Ok(())
}

/// The keys of the document's variables, and those that its conditions test,
/// in lowercase, since keys ignore case.
fn keys(document: &Value) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut variables, mut tested) = (BTreeSet::new(), BTreeSet::new());
    for statement in document["Statement"].as_array().expect("statements") {
        add_variables(&statement["Resource"], &mut variables);
        add_variables(&statement["NotResource"], &mut variables);
        for (_, tests) in statement["Condition"].as_object().into_iter().flatten() {
            for (key, values) in tests.as_object().expect("keys and values") {
                tested.insert(key.to_ascii_lowercase());
                add_variables(values, &mut variables);
            }
        }
    }
    (variables, tested)
}

/// Adds the keys of the variables in a pattern, or in a list of them.
fn add_variables(value: &Value, variables: &mut BTreeSet<String>) {
    for value in value.as_array().into_iter().flatten() {
        add_variables(value, variables);
    }
    let mut rest = value.as_str().unwrap_or_default();
    while let Some((_, after)) = rest.split_once("${") {
        let (key, after) = after.split_once('}').expect("a variable that closes");
        if !["*", "?", "$"].contains(&key) {
            variables.insert(key.to_ascii_lowercase());
        }
        rest = after;
    }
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
