//! The parts of the API that a token can be made for alone.

use crate::IdentityError;

/// The parts of the API that a token can be made for alone, each by the
/// address that clients know it by: what they send as OAuth's `resource`
/// (RFC 8707). Such a token opens that part, and nothing else.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resources(Vec<String>);

impl Resources {
    /// Those at `addresses`, each written as it is to be compared: the
    /// scheme and the host in lowercase, and no query.
    pub fn new(addresses: Vec<String>) -> Self {
        Self(addresses)
    }

    /// The one that `asked` names, as it is written here. The scheme and
    /// the host mean the same in capitals (RFC 3986, section 6.2.2.1), as a
    /// person may type them into an app; anything else that differs names
    /// something else.
    pub fn named(&self, asked: &str) -> Result<&str, IdentityError> {
        self.0
            .iter()
            .map(String::as_str)
            .find(|resource| {
                let origin = origin_len(resource);
                asked
                    .split_at_checked(origin)
                    .zip(resource.split_at_checked(origin))
                    .is_some_and(|((asked, after), (here, rest))| {
                        asked.eq_ignore_ascii_case(here) && after == rest
                    })
            })
            .ok_or(IdentityError::InvalidTarget)
    }
}

/// How long the scheme, the host and the port of `address` are, together.
fn origin_len(address: &str) -> usize {
    let host = address.find("://").map_or(0, |scheme| scheme + 3);
    address
        .get(host..)
        .and_then(|rest| rest.find('/'))
        .map_or(address.len(), |path| host + path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_is_known_by_its_address_alone() {
        let resources = Resources::new(vec![
            "https://api.example.com/mcp".to_owned(),
            "http://localhost:8080/mcp".to_owned(),
            "https://whole.example.com".to_owned(),
            // A host as short as they come.
            "https://t.co/mcp".to_owned(),
        ]);

        for (asked, named) in [
            ("https://api.example.com/mcp", "https://api.example.com/mcp"),
            ("HTTPS://API.Example.com/mcp", "https://api.example.com/mcp"),
            ("http://localhost:8080/mcp", "http://localhost:8080/mcp"),
            ("https://whole.example.com", "https://whole.example.com"),
            ("https://WHOLE.example.com", "https://whole.example.com"),
            ("https://T.CO/mcp", "https://t.co/mcp"),
        ] {
            assert_eq!(resources.named(asked), Ok(named), "{asked}");
        }
        for asked in [
            "",
            "https://api.example.com",
            "https://api.example.com/",
            "https://api.example.com/MCP",
            "https://t.co/MCP",
            "https://api.example.com/mcp/",
            "https://api.example.com/mcp?a=b",
            "https://api.example.com:8443/mcp",
            "http://api.example.com/mcp",
            "http://localhost/mcp",
            "https://whole.example.com/",
            "https://api.example.com.evil.example/mcp",
            // As long as the origin, and cut inside a character.
            "https://api.example.co\u{e9}/mcp",
        ] {
            let refused = resources.named(asked);
            assert_eq!(refused, Err(IdentityError::InvalidTarget), "{asked}");
        }
        let none = Resources::default();
        assert!(none.named("https://api.example.com/mcp").is_err());
        assert!(none.named("").is_err());
    }

    mod properties {
        use proptest::prelude::*;
        use url::Url;

        use super::*;
        use crate::web_address::texts::address_text;

        /// Mostly one of the two addresses, with some of its letters in
        /// capitals, and with something more or something less at its end.
        fn asked() -> impl Strategy<Value = String> {
            let named = prop::sample::select(
                &["https://api.example.com/mcp", "http://localhost:8080/mcp"][..],
            );
            let end =
                prop::sample::select(&["", "/", "?", "#", "mcp", "\u{e9}", ".evil.example"][..]);
            prop_oneof![
                3 => (
                    named,
                    any::<u32>(),
                    prop_oneof![Just(usize::MAX), 0_usize..30],
                    end,
                ).prop_map(|(named, capitals, keep, end)| {
                    let cased = named.chars().enumerate().map(|(at, c)| {
                        if capitals >> at & 1 == 1 { c.to_ascii_uppercase() } else { c }
                    });
                    cased.take(keep).collect::<String>() + end
                }),
                1 => address_text(),
            ]
        }

        proptest! {
            #[test]
            fn what_names_a_resource_is_its_address_to_the_url_standard(asked in asked()) {
                let resources = Resources::new(vec![
                    "https://api.example.com/mcp".to_owned(),
                    "http://localhost:8080/mcp".to_owned(),
                ]);

                if let Ok(named) = resources.named(&asked) {
                    let read = Url::parse(&asked).unwrap();
                    prop_assert_eq!(read.as_str(), named);
                }
            }
        }
    }
}
