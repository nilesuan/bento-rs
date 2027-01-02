//! Whose policies have a say in a request, where the deployment has tenants
//! (ADR 0221), proved: [`decide`] hears the deployment's policies and those of
//! the tenant that the caller is in, as its contract says. A bug here would
//! let one tenant's admin into another's data.
//!
//! `cargo xtask prove` checks the proof (ADR 0091). An ordinary build keeps
//! only the code. How to change a function that is proved:
//! docs/guides/prove-a-function.md.

use vstd::prelude::*;

verus! {

/// Whose what a request is about, as far as its caller goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Structural)]
pub enum Whose {
    /// The tenant's that the caller is in. Outside of a tenant nobody has any.
    Tenants,
    /// The caller's own account, which is the deployment's.
    OwnAccount,
    /// Anything else of the deployment's: all there is, without tenants.
    Deployments,
}

/// What a statement says that applies to a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Structural)]
pub(crate) struct Said {
    /// The tenant whose policy it is in, by its id, or none for the
    /// deployment's.
    pub by: Option<u128>,
    /// Whether it denies the request. Otherwise it allows it.
    pub denies: bool,
    /// Whether what it is about names the tenant's place, as
    /// `urn:bento:*:orders:order/*` does, and `*` alone does not.
    pub names_tenants: bool,
}

/// What they say together, and which of them settled it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Structural)]
pub(crate) enum Answer {
    Allowed(usize),
    Denied(usize),
    /// None that has a say allows it, so nobody does.
    NotAllowed,
}

/// Whether a statement has a say in a request of somebody in the tenant `caller`, or in none.
pub(crate) open spec fn has_a_say(caller: Option<u128>, whose: Whose, said: Said) -> bool {
    match said.by {
        // A tenant's policies are about its own things, and its people's own accounts while they are in it.
        Some(tenant) => caller == Some(tenant) && whose != Whose::Deployments,
        None => said.denies || match whose {
            // What the deployment allows reaches a tenant's things only where it names them.
            Whose::Tenants => caller is Some && said.names_tenants,
            // What people do with their own account is up to the tenant that they are in.
            Whose::OwnAccount => caller is None,
            Whose::Deployments => true,
        },
    }
}

/// Whether one that has a say denies the request, which no other can undo.
pub(crate) open spec fn is_denied(caller: Option<u128>, whose: Whose, said: Seq<Said>) -> bool {
    exists|i: int| 0 <= i < said.len() && #[trigger] has_a_say(caller, whose, said[i]) && said[i].denies
}

/// Whether one that has a say allows it, and none denies it.
pub(crate) open spec fn is_allowed(caller: Option<u128>, whose: Whose, said: Seq<Said>) -> bool {
    &&& !is_denied(caller, whose, said)
    &&& exists|i: int| 0 <= i < said.len() && #[trigger] has_a_say(caller, whose, said[i]) && !said[i].denies
}

/// As the spec says, for the code.
fn heeds(caller: Option<u128>, whose: Whose, said: Said) -> (heeded: bool)
    ensures
        heeded == has_a_say(caller, whose, said),
{
    match said.by {
        Some(tenant) => match caller {
            Some(own) => own == tenant && whose != Whose::Deployments,
            None => false,
        },
        None => said.denies || match whose {
            Whose::Tenants => caller.is_some() && said.names_tenants,
            Whose::OwnAccount => caller.is_none(),
            Whose::Deployments => true,
        },
    }
}

/// What the statements `said`, each of which applies to a request about what
/// is `whose`, say of it together, for somebody in the tenant `caller` or in
/// none: one that has a say and denies it wins, and what none allows is not
/// allowed.
pub(crate) fn decide(caller: Option<u128>, whose: Whose, said: &[Said]) -> (answer: Answer)
    ensures
        match answer {
            Answer::Denied(i) => {
                &&& i < said.len()
                &&& has_a_say(caller, whose, said[i as int])
                &&& said[i as int].denies
            },
            Answer::Allowed(i) => {
                &&& i < said.len()
                &&& has_a_say(caller, whose, said[i as int])
                &&& !said[i as int].denies
                &&& is_allowed(caller, whose, said@)
            },
            Answer::NotAllowed => {
                &&& !is_allowed(caller, whose, said@)
                &&& !is_denied(caller, whose, said@)
            },
        },
{
    let mut allowed = None;
    let mut at = 0;
    while let Some(here) = said.get(at)
        invariant
            at <= said.len(),
            forall|i: int|
                0 <= i < at && #[trigger] has_a_say(caller, whose, said[i]) ==> !said[i].denies && allowed is Some,
            allowed matches Some(i) ==> i < at && has_a_say(caller, whose, said[i as int]) && !said[i as int].denies,
        ensures
            at == said.len(),
        decreases said.len() - at,
    {
        if heeds(caller, whose, *here) {
            if here.denies {
                return Answer::Denied(at);
            }
            if allowed.is_none() {
                allowed = Some(at);
            }
        }
        at += 1;
    }
    match allowed {
        Some(first) => Answer::Allowed(first),
        None => Answer::NotAllowed,
    }
}

/// What a tenant's policies say changes nothing about what is the deployment's, nor about what is another
/// tenant's: whatever such a statement says, it has no say.
proof fn no_tenant_has_a_say_elsewhere(caller: Option<u128>, whose: Whose, said: Said)
    requires
        said.by matches Some(tenant) && (whose == Whose::Deployments || caller != Some(tenant)),
    ensures
        !has_a_say(caller, whose, said),
{
}

/// What the deployment denies, nobody may do, whosever it is, and whatever any tenant says.
proof fn what_the_deployment_denies_stays_denied(caller: Option<u128>, whose: Whose, said: Seq<Said>, i: int)
    requires
        0 <= i < said.len(),
        said[i].by is None,
        said[i].denies,
    ensures
        !is_allowed(caller, whose, said),
{
    assert(has_a_say(caller, whose, said[i]));
}

/// Without a policy that names tenants' things, the deployment's policies let nobody at them: only the
/// tenant's own do, and only who is in it.
proof fn nobody_reaches_a_tenant_by_policies_that_do_not_name_it(caller: Option<u128>, said: Seq<Said>)
    requires
        is_allowed(caller, Whose::Tenants, said),
        forall|i: int| 0 <= i < said.len() && (#[trigger] said[i]).by is None ==> !said[i].names_tenants,
    ensures
        caller is Some && exists|i: int| 0 <= i < said.len() && (#[trigger] said[i]).by == caller && !said[i].denies,
{
    let i = choose|i: int|
        0 <= i < said.len() && #[trigger] has_a_say(caller, Whose::Tenants, said[i]) && !said[i].denies;
    assert(said[i].by == caller);
}

/// Without tenants, each statement has a say, as before there were any.
proof fn without_tenants_all_have_a_say(said: Said)
    requires
        said.by is None,
    ensures
        has_a_say(None, Whose::Deployments, said),
{
}

} // verus!
