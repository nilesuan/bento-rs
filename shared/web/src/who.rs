use std::net::{IpAddr, Ipv6Addr};

use kernel::Actor;
use uuid::Uuid;

/// Whose requests count together, where one caller may only have so much at
/// once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Who {
    /// A user or a service account.
    Principal(Uuid),
    /// Everyone who does not say who they are, from one address, or from
    /// where the server cannot tell.
    Address(Option<IpAddr>),
}

impl Who {
    pub fn is(actor: &Actor) -> Self {
        match actor.principal_id() {
            Some(id) => Self::Principal(id),
            None => Self::Address(actor.source_ip().map(subscriber)),
        }
    }
}

/// An IPv4 address, or the /64 of an IPv6 address, which is the least that a
/// provider gives one subscriber.
fn subscriber(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => Ipv6Addr::from_bits(v6.to_bits() >> 64 << 64).into(),
        v4 @ IpAddr::V4(_) => v4,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    const ADA: Actor = Actor::user(Uuid::from_u128(1));
    const BOB: Actor = Actor::user(Uuid::from_u128(2));

    #[test]
    fn callers_count_by_who_they_are_or_else_by_where_they_call_from() {
        let at = |caller: Actor, address: &str| {
            caller.with_source_ip(address.parse().expect("an address"))
        };
        let from = |address| at(Actor::anonymous(), address);

        for (one, same) in [
            (at(ADA, "192.0.2.1"), at(ADA, "192.0.2.2")),
            (from("192.0.2.1"), from("::ffff:192.0.2.1")),
            (
                from("2001:db8:0:1::1"),
                from("2001:db8:0:1:ffff:ffff:ffff:ffff"),
            ),
        ] {
            assert_eq!(Who::is(&one), Who::is(&same));
        }

        let others = [
            at(ADA, "192.0.2.1"),
            at(BOB, "192.0.2.1"),
            Actor::service_account(Uuid::from_u128(5)),
            from("192.0.2.1"),
            from("192.0.2.2"),
            from("2001:db8:0:1::1"),
            from("2001:db8:0:2::1"),
            Actor::anonymous(),
        ];
        let apart: HashSet<Who> = others.iter().map(Who::is).collect();
        assert_eq!(apart.len(), others.len(), "{apart:?}");
    }
}
