//! Web addresses that apps send, read in the one form that every program
//! reads the same way.
//!
//! A browser, an HTTP client and this server may each make something else
//! of an address written in an odd way: a `\` for a `/`, a user name before
//! the host, a number for an IP address. So an address is taken only where
//! there is nothing to make of it, and what it says is where it leads.

/// An `https` or `http` address in that form: a host in lowercase, a port
/// only if it is not `https`'s own, a path, and a query if there is one.
///
/// Written back, it is the text it was read from, and any program that
/// follows the URL standard reads the same parts in it, or takes it for no
/// address at all: one whose host has a label that begins with `xn--`, and
/// writes no name after it, leads nowhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WebAddress<'a> {
    pub(crate) https: bool,
    pub(crate) host: Host<'a>,
    /// The host, and the port if the address has one: `localhost:8080`.
    pub(crate) authority: &'a str,
    /// From the `/` that starts it.
    pub(crate) path: &'a str,
    /// What follows the first `?`.
    pub(crate) query: Option<&'a str>,
}

/// The host of a [`WebAddress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Host<'a> {
    /// A name of two labels or more, which is no IP address in any
    /// notation: `claude.ai`.
    Name(&'a str),
    /// The machine that opens the address: `localhost`, `127.0.0.1` or
    /// `[::1]`.
    Loopback(&'a str),
}

impl<'a> WebAddress<'a> {
    /// `None` for anything but an address in that form.
    pub(crate) fn parse(text: &'a str) -> Option<Self> {
        let (https, rest) = match text.strip_prefix("https://") {
            Some(rest) => (true, rest),
            None => (false, text.strip_prefix("http://")?),
        };
        let (authority, _) = rest.split_once('/')?;
        let rest = rest.strip_prefix(authority)?;
        let (path, query) = match rest.split_once('?') {
            Some((path, query)) => (path, Some(query)),
            None => (rest, None),
        };
        if !path.split('/').all(is_segment) || !query.is_none_or(is_query) {
            return None;
        }
        // The port is what follows the last colon, but in `[::1]`.
        let (host, port) = match authority.rsplit_once(':') {
            Some((host, port)) if !authority.ends_with(']') => (host, Some(port)),
            _ => (authority, None),
        };
        // An address says a port only if its scheme does not already.
        let implied = if https { "443" } else { "80" };
        if port.is_some_and(|port| !is_port(port) || port == implied) {
            return None;
        }
        let host = match host {
            "localhost" | "127.0.0.1" | "[::1]" => Host::Loopback(host),
            name if is_name(name) => Host::Name(name),
            _ => return None,
        };
        Some(Self {
            https,
            host,
            authority,
            path,
            query,
        })
    }
}

/// A host's name: two labels or more, and in all 253 characters at most.
/// The last label starts with a letter, since the URL standard reads a host
/// whose last label is a number as an IPv4 address: `127.1`, `0x7f.1`.
pub(crate) fn is_name(host: &str) -> bool {
    host.len() <= 253
        && host.split('.').all(is_label)
        && host
            .rsplit_once('.')
            .is_some_and(|(_, last)| last.starts_with(|c: char| c.is_ascii_lowercase()))
}

fn is_label(label: &str) -> bool {
    (1..=63).contains(&label.len())
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}

/// From 1 to 65535, written the shortest way.
pub(crate) fn is_port(port: &str) -> bool {
    port.bytes().all(|byte| byte.is_ascii_digit())
        && !port.starts_with('0')
        && port.parse::<u16>().is_ok()
}

/// One part of a path. Not `.` or `..`, which name another path, however
/// their dots are written.
fn is_segment(segment: &str) -> bool {
    let dots = segment.to_ascii_lowercase().replace("%2e", ".");
    segment.bytes().all(is_plain) && escapes_are_whole(segment) && dots != "." && dots != ".."
}

fn is_query(query: &str) -> bool {
    query
        .bytes()
        .all(|byte| is_plain(byte) || matches!(byte, b'/' | b'?'))
        && escapes_are_whole(query)
}

/// What a path and a query may hold as it is (RFC 3986), and `%`. Not `'`,
/// which the URL standard writes another way in a query.
fn is_plain(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-._~!$&()*+,;=:@%".contains(&byte)
}

/// Whether each `%` has two hex digits after it.
fn escapes_are_whole(text: &str) -> bool {
    text.split('%').skip(1).all(|after| {
        let mut digits = after.bytes().take(2);
        digits.len() == 2 && digits.all(|byte| byte.is_ascii_hexdigit())
    })
}

#[cfg(test)]
mod tests {
    use super::{
        texts::{address_text, encodes_nothing, is_loopback},
        *,
    };

    #[test]
    fn an_address_in_the_one_plain_form_says_its_parts() {
        let address = WebAddress::parse("https://apps.example.com:8443/a/b?c=d&e=%2F?/").unwrap();

        assert!(address.https);
        assert_eq!(address.host, Host::Name("apps.example.com"));
        assert_eq!(address.authority, "apps.example.com:8443");
        assert_eq!(address.path, "/a/b");
        assert_eq!(address.query, Some("c=d&e=%2F?/"));

        for (text, host, authority) in [
            ("http://localhost/", "localhost", "localhost"),
            ("http://localhost:3000/", "localhost", "localhost:3000"),
            ("http://127.0.0.1:1/", "127.0.0.1", "127.0.0.1:1"),
            ("http://[::1]/", "[::1]", "[::1]"),
            ("http://[::1]:65535/", "[::1]", "[::1]:65535"),
        ] {
            let address = WebAddress::parse(text).expect(text);
            assert_eq!(address.host, Host::Loopback(host), "{text}");
            assert_eq!(address.authority, authority, "{text}");
            assert_eq!((address.path, address.query), ("/", None), "{text}");
        }
    }

    #[test]
    fn anything_a_program_could_read_another_way_is_refused() {
        for text in [
            "",
            "claude.ai/cb",
            "//claude.ai/cb",
            "HTTPS://claude.ai/cb",
            "ftp://claude.ai/cb",
            "javascript:alert(1)//claude.ai/",
            "https:/claude.ai/cb",
            "https:///cb",
            // No path: a browser would add one.
            "https://claude.ai",
            "https://claude.ai?x=1",
            // Another host than the one a hasty reader sees.
            "https://claude.ai@evil.example/cb",
            "https://claude.ai:pw@evil.example/cb",
            "https://claude.ai\\@evil.example/cb",
            "https://evil.example\\.claude.ai/cb",
            "https://claude.ai%2f.evil.example/cb",
            "https://claude.ai#.evil.example/cb",
            // Hosts written in another way than the plain one.
            "https://Claude.ai/cb",
            "https://claude.ai./cb",
            "https://.claude.ai/cb",
            "https://claude..ai/cb",
            "https://-claude.ai/cb",
            "https://claude-.ai/cb",
            "https://claude_app.ai/cb",
            "https://cl\u{430}ude.ai/cb",
            "https://claude/cb",
            // IP addresses, in each of the notations that the URL standard
            // reads as one.
            "https://203.0.113.7/cb",
            "https://10.0.0.1/cb",
            "https://127.1/cb",
            "https://0x7f.1/cb",
            "https://0177.0.0.1/cb",
            "https://example.0x7f000001/cb",
            "https://2130706433/cb",
            "https://[2001:db8::1]/cb",
            "https://[::ffff:127.0.0.1]/cb",
            "http://127.0.0.2/cb",
            "http://[::1/cb",
            // Ports.
            "https://claude.ai:/cb",
            "https://claude.ai:0/cb",
            "https://claude.ai:0443/cb",
            "https://claude.ai:443/cb",
            "https://claude.ai:65536/cb",
            "https://claude.ai:+80/cb",
            "https://claude.ai:80:81/cb",
            "http://localhost:80/cb",
            "http://[::1]:/cb",
            // Paths that name another, and characters that are written
            // another way, or not at all.
            "https://claude.ai/a/../b",
            "https://claude.ai/a/%2E%2e/b",
            "https://claude.ai/.%2e",
            "https://claude.ai/./cb",
            "https://claude.ai/%2e",
            "https://claude.ai/cb#",
            "https://claude.ai/cb#x",
            "https://claude.ai/a b",
            "https://claude.ai/a\tb",
            "https://claude.ai/a\nb",
            "https://claude.ai/a\\b",
            "https://claude.ai/\"",
            "https://claude.ai/<",
            "https://claude.ai/%",
            "https://claude.ai/%2",
            "https://claude.ai/%zz",
            "https://claude.ai/%%41",
            "https://claude.ai/\u{e9}",
            "https://claude.ai/cb?x='",
            "https://claude.ai/cb?x=%4",
            " https://claude.ai/cb",
            "https://claude.ai/cb ",
        ] {
            assert_eq!(WebAddress::parse(text), None, "{text:?}");
        }
        let long = |label: usize, labels: usize| {
            format!(
                "https://{}example/cb",
                format!("{}.", "a".repeat(label)).repeat(labels)
            )
        };
        assert!(WebAddress::parse(&long(63, 1)).is_some());
        assert_eq!(WebAddress::parse(&long(64, 1)), None, "a long label");
        assert!(WebAddress::parse(&long(40, 6)).is_some(), "253 characters");
        assert_eq!(WebAddress::parse(&long(60, 5)), None, "a long name");
    }

    mod properties {
        use proptest::prelude::*;
        use url::Url;

        use super::*;

        proptest! {
            #[test]
            fn what_is_taken_leads_where_the_url_standard_says(text in address_text()) {
                let Some(address) = WebAddress::parse(&text) else {
                    return Ok(());
                };
                let Ok(url) = Url::parse(&text) else {
                    prop_assert!(encodes_nothing(address.authority), "{text:?} is no address");
                    return Ok(());
                };

                prop_assert_eq!(url.as_str(), &text, "it is written as it is read");
                prop_assert_eq!(url.scheme(), if address.https { "https" } else { "http" });
                prop_assert_eq!((url.username(), url.password()), ("", None));
                let host = match address.host {
                    Host::Name(host) => {
                        prop_assert!(matches!(url.host(), Some(url::Host::Domain(_))), "{text:?}");
                        prop_assert_ne!(host, "localhost");
                        host
                    }
                    Host::Loopback(host) => {
                        prop_assert!(is_loopback(&url), "{text:?}");
                        host
                    }
                };
                prop_assert_eq!(url.host_str(), Some(host));
                let port = url.port().map_or(String::new(), |port| format!(":{port}"));
                prop_assert_eq!(address.authority, format!("{host}{port}"));
                prop_assert_eq!(url.path(), address.path);
                prop_assert_eq!(url.query(), address.query);
                prop_assert_eq!(url.fragment(), None);
            }
        }
    }
}

/// What the property tests of the addresses that apps send read, and what
/// they hold it against.
#[cfg(test)]
pub(crate) mod texts {
    use proptest::prelude::*;
    use proptest::string::string_regex;
    use url::{Host, Url};

    /// Mostly addresses, and mostly what one is made of, in an order that
    /// none has.
    pub(crate) fn address_text() -> impl Strategy<Value = String> {
        let part = prop::sample::select(
            &[
                "https://",
                "http://",
                "HTTPS://",
                "//",
                "claude.ai",
                "evil.example",
                "localhost",
                "127.0.0.1",
                "0x7f.1",
                "[::1]",
                "xn--",
                "@",
                ":",
                ":443",
                ":80",
                ":8443",
                "/",
                "\\",
                "?",
                "#",
                "&",
                "=",
                "%2e",
                "%2F",
                "%",
                ".",
                "..",
                "-",
                "'",
                "\"",
                " ",
                "\t",
                "\n",
                "a",
                "A",
                "1",
                "\u{e9}",
                "\u{3002}",
            ][..],
        );
        prop_oneof![
            4 => string_regex(concat!(
                "https?://",
                r"(localhost|127\.0\.0\.1|\[::1\]|(xn--)?([a-z0-9-]{1,8}\.){1,3}[a-z0-9]{1,4})",
                "(:[0-9]{1,5})?",
                "(/[a-zA-Z0-9._~!$&()*+,;=:@%'-]{0,6}){1,4}",
                r"(\?[a-zA-Z0-9./?&=%+_~-]{0,12})?",
            ))
            .unwrap(),
            1 => prop::collection::vec(
                prop_oneof![9 => part.prop_map(str::to_owned), 1 => any::<char>().prop_map(String::from)],
                0..10,
            )
            .prop_map(|parts| parts.concat()),
        ]
    }

    /// Whether a label of `authority` says that it writes a name in another
    /// script, `xn--…`. One that writes none is read here, and is no address
    /// to the URL standard, so that it leads nowhere.
    pub(crate) fn encodes_nothing(authority: &str) -> bool {
        authority.split('.').any(|label| label.starts_with("xn--"))
    }

    /// Whether what `url` names listens on the machine that opens it.
    pub(crate) fn is_loopback(url: &Url) -> bool {
        match url.host() {
            Some(Host::Domain(name)) => name == "localhost",
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
    }
}
