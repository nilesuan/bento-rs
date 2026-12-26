//! Which IP addresses are on the public internet, proved. The server reads
//! an app's document from wherever the app's address leads, and must never
//! be led to a machine that only it can reach: its own, its neighbours', or
//! the one where a cloud keeps its credentials.
//!
//! The contract names each network by its first and last address, as IANA's
//! registries of special-purpose addresses do. `cargo xtask prove` checks
//! that the code, which reads the bytes, agrees on every address there is
//! (ADR 0091). An ordinary build keeps only the code. How to change a
//! function that is proved: docs/guides/prove-a-function.md.

use std::net::IpAddr;

use vstd::prelude::*;

/// Whether `ip` is on the public internet, as far as the address tells: in
/// none of the networks that IANA lists as private, shared, local, reserved
/// or for documentation. An IPv6 address that carries an IPv4 one is judged
/// by that one: a mapped address, and one that NAT64 translates.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, d] = ip.octets();
            is_public_v4(a, b, c, d)
        }
        IpAddr::V6(ip) => {
            let [a, b, c, d, e, f, g, h] = ip.segments();
            is_public_v6(a, b, c, d, e, f, g, h)
        }
    }
}

verus! {

/// The IPv4 address `a.b.c.d` as a number.
pub(crate) open spec fn v4(a: int, b: int, c: int, d: int) -> int {
    a * 0x100_0000 + b * 0x1_0000 + c * 0x100 + d
}

/// The IPv4 networks that are not the public internet (IANA IPv4
/// Special-Purpose Address Registry, and multicast).
pub(crate) open spec fn special_v4(ip: int) -> bool {
    // "This network".
    ||| v4(0, 0, 0, 0) <= ip <= v4(0, 255, 255, 255)
    // Private use.
    ||| v4(10, 0, 0, 0) <= ip <= v4(10, 255, 255, 255)
    ||| v4(172, 16, 0, 0) <= ip <= v4(172, 31, 255, 255)
    ||| v4(192, 168, 0, 0) <= ip <= v4(192, 168, 255, 255)
    // Shared by a provider's customers.
    ||| v4(100, 64, 0, 0) <= ip <= v4(100, 127, 255, 255)
    // Loopback.
    ||| v4(127, 0, 0, 0) <= ip <= v4(127, 255, 255, 255)
    // Link local, where clouds keep their credentials.
    ||| v4(169, 254, 0, 0) <= ip <= v4(169, 254, 255, 255)
    // Protocol assignments.
    ||| v4(192, 0, 0, 0) <= ip <= v4(192, 0, 0, 255)
    // Documentation.
    ||| v4(192, 0, 2, 0) <= ip <= v4(192, 0, 2, 255)
    ||| v4(198, 51, 100, 0) <= ip <= v4(198, 51, 100, 255)
    ||| v4(203, 0, 113, 0) <= ip <= v4(203, 0, 113, 255)
    // The relays of 6to4, which are no more.
    ||| v4(192, 88, 99, 0) <= ip <= v4(192, 88, 99, 255)
    // Benchmarks.
    ||| v4(198, 18, 0, 0) <= ip <= v4(198, 19, 255, 255)
    // Multicast, reserved, and broadcast.
    ||| v4(224, 0, 0, 0) <= ip <= v4(255, 255, 255, 255)
}

/// The first half of an IPv6 address, `a:b:c:d::`, as a number.
pub(crate) open spec fn v6(a: int, b: int, c: int, d: int) -> int {
    a * 0x1_0000_0000_0000 + b * 0x1_0000_0000 + c * 0x1_0000 + d
}

/// The IPv6 networks that are the public internet, by the first half of
/// their addresses: global unicast, `2000::/3`, but for the parts of it
/// that IANA's IPv6 Special-Purpose Address Registry sets aside.
pub(crate) open spec fn global_v6(half: int) -> bool {
    &&& v6(0x2000, 0, 0, 0) <= half <= v6(0x3fff, 0xffff, 0xffff, 0xffff)
    // Protocol assignments, Teredo among them, which carries IPv4.
    &&& !(v6(0x2001, 0, 0, 0) <= half <= v6(0x2001, 0x1ff, 0xffff, 0xffff))
    // Documentation.
    &&& !(v6(0x2001, 0xdb8, 0, 0) <= half <= v6(0x2001, 0xdb8, 0xffff, 0xffff))
    &&& !(v6(0x3fff, 0, 0, 0) <= half <= v6(0x3fff, 0xfff, 0xffff, 0xffff))
    // 6to4, which carries IPv4.
    &&& !(v6(0x2002, 0, 0, 0) <= half <= v6(0x2002, 0xffff, 0xffff, 0xffff))
}

/// Whether the address is one that carries an IPv4 address in its last two
/// parts, and reaches it: mapped, `::ffff:0:0/96`, or for NAT64 to
/// translate, `64:ff9b::/96`.
pub(crate) open spec fn carries_v4(a: u16, b: u16, c: u16, d: u16, e: u16, f: u16) -> bool {
    ||| a == 0 && b == 0 && c == 0 && d == 0 && e == 0 && f == 0xffff
    ||| a == 0x64 && b == 0xff9b && c == 0 && d == 0 && e == 0 && f == 0
}

// No network ends within the last byte, so only the contract reads it.
fn is_public_v4(a: u8, b: u8, c: u8, _d: u8) -> (public: bool)
    ensures
        public == !special_v4(v4(a as int, b as int, c as int, _d as int)),
{
    let special = match a {
        0 | 10 | 127 => true,
        100 => matches!(b, 64..=127),
        169 => b == 254,
        172 => matches!(b, 16..=31),
        192 => b == 168 || (b == 0 && (c == 0 || c == 2)) || (b == 88 && c == 99),
        198 => b == 18 || b == 19 || (b == 51 && c == 100),
        203 => b == 0 && c == 113,
        _ => a >= 224,
    };
    !special
}

#[allow(clippy::too_many_arguments, clippy::many_single_char_names)]  // The eight parts of an address, in order.
fn is_public_v6(a: u16, b: u16, c: u16, d: u16, e: u16, f: u16, g: u16, h: u16) -> (public: bool)
    ensures
        public == if carries_v4(a, b, c, d, e, f) {
            !special_v4(g * 0x1_0000 + h)
        } else {
            global_v6(v6(a as int, b as int, c as int, d as int))
        },
{
    let mapped = a == 0 && b == 0 && c == 0 && d == 0 && e == 0 && f == 0xffff;
    let translated = a == 0x64 && b == 0xff9b && c == 0 && d == 0 && e == 0 && f == 0;
    if mapped || translated {
        return is_public_v4((g / 256) as u8, (g % 256) as u8, (h / 256) as u8, (h % 256) as u8);
    }
    match a {
        0x2001 => b >= 0x200 && b != 0xdb8,
        0x2002 => false,
        0x3fff => b >= 0x1000,
        _ => matches!(a, 0x2000..=0x3fff),
    }
}

} // verus!

#[cfg(test)]
mod tests {
    use super::*;

    fn public(ip: &str) -> bool {
        is_public(ip.parse().expect(ip))
    }

    #[test]
    fn the_internets_addresses_are_public() {
        for ip in [
            "1.1.1.1",
            "9.255.255.255",
            "11.0.0.0",
            "100.63.255.255",
            "100.128.0.0",
            "126.255.255.255",
            "128.0.0.0",
            "160.79.104.10",
            "169.253.255.255",
            "169.255.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.0",
            "192.0.3.0",
            "192.88.98.255",
            "192.167.255.255",
            "192.169.0.0",
            "198.17.255.255",
            "198.20.0.0",
            "198.51.101.0",
            "203.0.112.255",
            "223.255.255.255",
            "2001:200::1",
            "2001:4860:4860::8888",
            "2001:db7:ffff::1",
            "2001:db9::1",
            "2003::1",
            "2606:4700:4700::1111",
            "3fff:1000::1",
            "::ffff:1.1.1.1",
            "64:ff9b::101:101",
        ] {
            assert!(public(ip), "{ip}");
        }
    }

    #[test]
    fn addresses_that_only_this_server_or_its_network_reach_are_not() {
        for ip in [
            "0.0.0.0",
            "0.255.255.255",
            "10.0.0.0",
            "10.255.255.255",
            "100.64.0.0",
            "100.100.100.200",
            "100.127.255.255",
            "127.0.0.1",
            "127.255.255.255",
            "169.254.0.0",
            "169.254.169.254",
            "169.254.255.255",
            "172.16.0.0",
            "172.31.255.255",
            "192.0.0.0",
            "192.0.0.192",
            "192.0.0.255",
            "192.0.2.0",
            "192.0.2.255",
            "192.88.99.0",
            "192.88.99.255",
            "192.168.0.0",
            "192.168.255.255",
            "198.18.0.0",
            "198.19.255.255",
            "198.51.100.0",
            "198.51.100.255",
            "203.0.113.0",
            "203.0.113.255",
            "224.0.0.0",
            "239.255.255.255",
            "240.0.0.0",
            "255.255.255.255",
            "::",
            "::1",
            "::7f00:1",
            "::ffff:0:127.0.0.1",
            "64:ff9b:1::1",
            "100::1",
            "1fff:ffff::1",
            "2001::1",
            "2001:1ff:ffff::1",
            "2001:db8::1",
            "2001:db8:ffff::1",
            "2002:7f00:1::1",
            "3fff::1",
            "3fff:fff:ffff::1",
            "4000::1",
            "5f00::1",
            "fc00::1",
            "fd00:ec2::254",
            "fe80::1",
            "fec0::1",
            "ff02::1",
            // Each of these carries an IPv4 address that is not.
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::7f00:1",
            "64:ff9b::a9fe:a9fe",
        ] {
            assert!(!public(ip), "{ip}");
        }
    }
}
