//! The hosts that a server answers for (`APP_ALLOWED_HOSTS`, ADR 0242): how
//! an entry of that list is read, and how the host that a request names is
//! looked for in it.

use std::{fmt, net::Ipv6Addr};

use reqwest::Url;

/// The host that a request names: a name or an IP address, in lowercase,
/// without its port, and without the dot that may end a name.
///
/// Whoever sends the request wrote it, so [`parse`](Self::parse) takes
/// nothing but a host. `evil.com#.example.com` ends as a name under
/// `example.com` does, and a link made of it leads to `evil.com`: a check
/// that reads the end alone lets it in (CVE-2021-22881).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestHost(String);

impl RequestHost {
    /// Reads `authority`, a host and its port if it names one, such as
    /// `api.example.com:443`. `None` if it is anything else.
    pub fn parse(authority: &str) -> Option<Self> {
        let host = match authority.rsplit_once(':') {
            Some((host, port)) if port.bytes().all(|byte| byte.is_ascii_digit()) => host,
            // No port, or an IPv6 address, which has colons of its own.
            _ => authority,
        };
        host_alone(host).map(Self)
    }
}

impl fmt::Display for RequestHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An entry of `APP_ALLOWED_HOSTS`: a host, such as `api.example.com`, or
/// `*.example.com`, every name under `example.com`, at any depth, and not
/// `example.com` itself. A host is allowed on every port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedHost {
    host: String,
    /// Whether the entry is for the names under `host`, and not for it.
    names_under: bool,
}

impl AllowedHost {
    /// Reads `entry`. If it cannot be one, says what to write.
    pub fn parse(entry: &str) -> Result<Self, String> {
        if entry == "*" {
            return Err(
                "`*` is every host, and so is a blank value: leave it blank, or list each host, \
                 such as api.example.com"
                    .to_owned(),
            );
        }
        Self::read(entry).ok_or_else(|| match host_in(entry) {
            Some(host) => format!("{entry:?} is not a host alone: write {host:?}"),
            None => format!(
                "{entry:?} is not a host: list names or addresses, separated by commas, such as \
                 api.example.com, or *.example.com for every name under example.com"
            ),
        })
    }

    fn read(entry: &str) -> Option<Self> {
        let (host, names_under) = match entry.strip_prefix("*.") {
            // Not under an address, which has no names under it.
            Some(parent) => (name(parent)?, true),
            None => (host_alone(entry)?, false),
        };
        Some(Self { host, names_under })
    }

    /// Whether `host` is the entry's, or one of the names that it is for.
    pub fn allows(&self, host: &RequestHost) -> bool {
        if self.names_under {
            let below = host.0.strip_suffix(&self.host);
            below.is_some_and(|below| below.ends_with('.'))
        } else {
            host.0 == self.host
        }
    }
}

/// As `APP_ALLOWED_HOSTS` lists it.
impl fmt::Display for AllowedHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let star = if self.names_under { "*." } else { "" };
        write!(f, "{star}{}", self.host)
    }
}

/// `text`, if it is a host and nothing else, in the one form that hosts are
/// compared in.
fn host_alone(text: &str) -> Option<String> {
    address(text).or_else(|| name(text))
}

/// `text`, if it is an IPv6 address in its brackets. An IPv4 address is read
/// as a name.
fn address(text: &str) -> Option<String> {
    let address: Ipv6Addr = text.strip_prefix('[')?.strip_suffix(']')?.parse().ok()?;
    Some(format!("[{address}]"))
}

/// `text`, if it is a name. The dot that may end one says that it is whole,
/// and names the same host.
fn name(text: &str) -> Option<String> {
    let name = text.strip_suffix('.').unwrap_or(text);
    name.split('.')
        .all(is_label)
        .then(|| name.to_ascii_lowercase())
}

/// A part of a name between its dots. No standard has `_` in a host's name,
/// but containers and their networks do.
fn is_label(label: &str) -> bool {
    !label.is_empty()
        && label
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// The host that `entry` holds beside something else, as an entry would have
/// it: that of a URL, of a host with its port, or of an IPv6 address without
/// its brackets, or a name that requests write in other letters
/// (`xn--bcher-kva.example`).
fn host_in(entry: &str) -> Option<String> {
    let urls = [
        entry.to_owned(),
        format!("http://{entry}"),
        format!("http://[{entry}]"),
    ];
    urls.iter()
        .filter_map(|url| Url::parse(url).ok())
        .find_map(|url| url.host_str().map(str::to_owned))
        .filter(|host| AllowedHost::read(host).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the entry `allowed` answers for what a request names, `host`.
    /// `None` if that is no host.
    fn answers(allowed: &str, host: &str) -> Option<bool> {
        let allowed = AllowedHost::parse(allowed).expect("an entry");
        RequestHost::parse(host).map(|host| allowed.allows(&host))
    }

    #[test]
    fn a_host_is_allowed_however_a_request_writes_it() {
        for (allowed, host) in [
            ("api.example.com", "api.example.com"),
            ("api.example.com", "API.Example.com"),
            ("API.Example.com", "api.example.com"),
            // On any port, as a proxy has others than the server.
            ("api.example.com", "api.example.com:443"),
            ("api.example.com", "api.example.com:"),
            // A dot at the end names the same host.
            ("api.example.com", "api.example.com."),
            ("api.example.com", "api.example.com.:8080"),
            ("api.example.com.", "api.example.com"),
            ("localhost", "localhost:8080"),
            ("api_1", "api_1:8080"),
            ("127.0.0.1", "127.0.0.1:8080"),
            ("[::1]", "[::1]"),
            ("[::1]", "[::1]:8080"),
            ("[2001:db8::a]", "[2001:0DB8:0:0::A]:8080"),
        ] {
            assert_eq!(answers(allowed, host), Some(true), "{allowed}: {host}");
        }
    }

    #[test]
    fn no_other_host_is_allowed() {
        for (allowed, host) in [
            ("api.example.com", "example.com"),
            ("api.example.com", "www.example.com"),
            ("api.example.com", "v1.api.example.com"),
            ("api.example.com", "api.example.com.evil.com"),
            ("api.example.com", "api.example.co"),
            ("api.example.com", "api-example.com"),
            ("api.example.com", "93.184.216.34"),
            ("127.0.0.1", "127.0.0.2"),
            ("127.0.0.1", "[::ffff:127.0.0.1]"),
            ("[::1]", "[::2]"),
        ] {
            assert_eq!(answers(allowed, host), Some(false), "{allowed}: {host}");
        }
    }

    #[test]
    fn a_star_is_every_name_under_a_host_and_not_that_host() {
        for (host, allowed) in [
            ("api.example.com", true),
            ("API.EXAMPLE.COM:443", true),
            ("v1.api.example.com", true),
            ("api.example.com.", true),
            ("example.com", false),
            ("evilexample.com", false),
            ("example.com.evil.com", false),
            ("api.example.org", false),
        ] {
            assert_eq!(answers("*.example.com", host), Some(allowed), "{host}");
        }
    }

    #[test]
    fn what_is_no_host_is_not_read_as_one() {
        for host in [
            "",
            " ",
            ".",
            ":8080",
            ".example.com",
            "api..example.com",
            "api.example.com..",
            // Links made of these lead to evil.com, though each ends as a
            // name under example.com does.
            "evil.com/.example.com",
            "evil.com#.example.com",
            "evil.com?.example.com",
            "evil.com\\.example.com",
            "evil.com:80#.example.com",
            // And these to evil.com, though they begin as api.example.com.
            "api.example.com@evil.com",
            "api.example.com:80@evil.com",
            "ada@api.example.com",
            "ada:secret@api.example.com",
            "https://api.example.com",
            "api.example.com/",
            "api.example.com:80:80",
            "api.example.com:http",
            "api.example.com:+80",
            "api.example.com, www.example.com",
            "api.example.com ",
            "api.example.com\t.example.com",
            "api%2eexample.com",
            "*.example.com",
            "b\u{fc}cher.example",
            "::1",
            "[::1",
            "[::1]api.example.com",
            "[api.example.com]",
            "[fe80::1%25eth0]",
        ] {
            assert_eq!(RequestHost::parse(host), None, "{host:?}");
        }
    }

    #[test]
    fn an_entry_that_is_no_host_says_what_to_write() {
        for (entry, says) in [
            ("*", "leave it blank"),
            ("https://api.example.com", r#"write "api.example.com""#),
            ("https://api.example.com/v1", r#"write "api.example.com""#),
            ("api.example.com:443", r#"write "api.example.com""#),
            ("api.example.com/v1", r#"write "api.example.com""#),
            ("localhost:8080", r#"write "localhost""#),
            ("*.example.com:443", r#"write "*.example.com""#),
            ("::1", r#"write "[::1]""#),
            ("[::1]:8080", r#"write "[::1]""#),
            ("b\u{fc}cher.example", r#"write "xn--bcher-kva.example""#),
            // What Django and Rails read as every name under a host.
            (".example.com", "*.example.com for every name"),
            ("*example.com", "*.example.com for every name"),
            ("api.*.example.com", "*.example.com for every name"),
            ("*.*.example.com", "*.example.com for every name"),
            ("*.[::1]", "*.example.com for every name"),
            ("api.example.com www.example.com", "separated by commas"),
        ] {
            let refused = AllowedHost::parse(entry).expect_err(entry);
            assert!(refused.contains(says), "{entry}: {refused}");
        }
    }

    mod properties {
        use proptest::{prelude::*, string::string_regex};

        use super::*;

        const ALLOWED: [&str; 3] = ["example.com", "*.example.com", "[::1]"];

        /// An allowed host, or how one ends, with something else before it
        /// or after it, and between the two what may have one read as the
        /// other.
        fn host_text() -> impl Strategy<Value = String> {
            let host = prop::sample::select(&["example.com", ".example.com", "[::1]"][..]);
            let mark = prop::sample::select(
                &[
                    "", ".", ":", ":443", "@", "/", "\\", "?", "#", "%2e", "]", "\t",
                ][..],
            );
            let other = prop_oneof![
                3 => prop::sample::select(&["", "a", "evil.org"][..]).prop_map(str::to_owned),
                1 => any::<char>().prop_map(String::from),
            ];
            (host, mark, other, any::<bool>()).prop_map(|(host, mark, other, before)| {
                if before {
                    format!("{other}{mark}{host}")
                } else {
                    format!("{host}{mark}{other}")
                }
            })
        }

        fn is_allowed(host: &str) -> bool {
            let allowed = ALLOWED.map(|entry| AllowedHost::parse(entry).expect("an entry"));
            RequestHost::parse(host)
                .is_some_and(|host| allowed.iter().any(|entry| entry.allows(&host)))
        }

        proptest! {
            /// What the list is for: code that makes a link of the host sends
            /// nobody elsewhere.
            #[test]
            fn a_link_made_of_an_allowed_host_leads_to_one(host in host_text()) {
                if !is_allowed(&host) {
                    return Ok(());
                }
                // No link at all, where a port is past the last, or a label
                // that begins with `xn--` writes no name.
                let Ok(link) = Url::parse(&format!("https://{host}/reset?token=1")) else {
                    return Ok(());
                };

                prop_assert_eq!((link.username(), link.password()), ("", None));
                prop_assert_eq!(link.path(), "/reset");
                let leads_to = link.host_str().unwrap_or_default().trim_end_matches('.');
                prop_assert!(
                    ["example.com", "[::1]"].contains(&leads_to)
                        || leads_to.ends_with(".example.com"),
                    "{:?} leads to {:?}", host, leads_to
                );
            }

            #[test]
            fn an_entry_that_is_taken_reads_back_the_same(entry in host_text()) {
                if let Ok(read) = AllowedHost::parse(&entry) {
                    prop_assert_eq!(AllowedHost::parse(&read.to_string()), Ok(read));
                }
            }

            #[test]
            fn a_listed_name_is_allowed_in_any_case_on_any_port(
                name in string_regex("[a-z0-9_-]{1,9}(\\.[a-z0-9_-]{1,9}){0,3}").unwrap(),
                capitals in any::<bool>(),
                dot in any::<bool>(),
                port in proptest::option::of(any::<u16>()),
            ) {
                let mut written = if capitals { name.to_uppercase() } else { name.clone() };
                if dot {
                    written.push('.');
                }
                if let Some(port) = port {
                    written = format!("{written}:{port}");
                }

                prop_assert_eq!(answers(&name, &written), Some(true));
                prop_assert_eq!(answers(&format!("*.{name}"), &written), Some(false));
                prop_assert_eq!(answers(&format!("*.{name}"), &format!("a.{written}")), Some(true));
                prop_assert_eq!(answers(&name, &format!("a{written}")), Some(false));
            }
        }
    }
}
