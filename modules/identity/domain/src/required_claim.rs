//! Whom an identity provider's token lets in, where whoever runs the server
//! asks for a claim ([`RequiredClaim`], ADR 0230). The comparison is proved:
//! a token gets in if and only if one of the texts in its claim is the value
//! asked for, letter for letter. A bug here would open an API to everyone
//! else who has an account at the provider.
//!
//! `cargo xtask prove` checks the proof (ADR 0091). An ordinary build keeps
//! only the code. How to change a function that is proved:
//! docs/guides/prove-a-function.md.

use vstd::prelude::*;

verus! {

/// What a token says of the claim that it must have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Structural)]
pub(crate) enum Said {
    /// It holds the value that is asked for.
    Value,
    /// It holds something else.
    Another,
    /// The token has no such claim.
    Nothing,
}

/// Whether one of `texts` is `value`, letter for letter.
pub(crate) open spec fn among(texts: Seq<&str>, value: &str) -> bool {
    exists|at: int| 0 <= at < texts.len() && #[trigger] texts[at]@ == value@
}

/// What a token says of a claim that must hold `value`: `held` are the texts
/// in the claim, and `None` is a token without one.
pub(crate) fn said(held: Option<&[&str]>, value: &str) -> (said: Said)
    ensures
        match held {
            Some(texts) => said == if among(texts@, value) { Said::Value } else { Said::Another },
            None => said == Said::Nothing,
        },
{
    let Some(texts) = held else {
        return Said::Nothing;
    };
    let mut at = 0;
    while let Some(text) = texts.get(at)
        invariant
            held == Some(texts),
            at <= texts.len(),
            forall|earlier: int| 0 <= earlier < at ==> #[trigger] texts[earlier]@ != value@,
        ensures
            at == texts.len(),
        decreases texts.len() - at,
    {
        if **text == *value {
            return Said::Value;
        }
        at += 1;
    }
    Said::Another
}

} // verus!

/// A claim that a token must have for its user to come in, and the value
/// that it must hold (`AUTH_OIDC_REQUIRED_CLAIM`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequiredClaim {
    /// The claim, as the provider's tokens name it, such as `cognito:groups`.
    pub claim: String,
    /// What it must be, or hold in its list, letter for letter.
    pub value: String,
}

/// Why a token lets nobody in: the claim that it must have is missing, or
/// holds another value. It is for the log, so it never says which.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnmetClaim {
    /// [`RequiredClaim::claim`].
    pub claim: String,
    pub missing: bool,
}

impl RequiredClaim {
    /// Whether a token lets its user in whose claim holds the texts `held`.
    /// `None` is a token without the claim.
    pub fn check(&self, held: Option<&[&str]>) -> Result<(), UnmetClaim> {
        let missing = match said(held, &self.value) {
            Said::Value => return Ok(()),
            Said::Another => false,
            Said::Nothing => true,
        };
        Err(UnmetClaim {
            claim: self.claim.clone(),
            missing,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a token that holds `held` is told, where `tenant` has to be
    /// `employees`.
    fn check(held: Option<&[&str]>) -> Result<(), UnmetClaim> {
        let required = RequiredClaim {
            claim: "tenant".to_owned(),
            value: "employees".to_owned(),
        };
        required.check(held)
    }

    fn unmet(missing: bool) -> Result<(), UnmetClaim> {
        let claim = "tenant".to_owned();
        Err(UnmetClaim { claim, missing })
    }

    #[test]
    fn the_value_gets_in_alone_or_among_others() {
        for held in [
            &["employees"][..],
            &["customers", "employees"],
            &["employees", "customers"],
            &["a", "b", "employees", "c"],
        ] {
            assert_eq!(check(Some(held)), Ok(()), "{held:?}");
        }
    }

    #[test]
    fn nothing_but_the_value_letter_for_letter_gets_in() {
        for held in [
            &[][..],
            &[""],
            &["customers"],
            &["Employees"],
            &["employee"],
            &["employees-of-a-customer"],
            &["not employees"],
            &[" employees"],
            &["employees "],
            &["tenant=employees"],
            &["e", "mployees"],
            // A Cyrillic `\u{435}` in place of its first letter.
            &["\u{435}mployees"],
        ] {
            assert_eq!(check(Some(held)), unmet(false), "{held:?}");
        }
        assert_eq!(check(None), unmet(true));
    }
}
