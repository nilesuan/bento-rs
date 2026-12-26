//! Where a person goes back to once they have answered an app.

use std::fmt::Write as _;

use crate::{
    IdentityError,
    web_address::{Host, WebAddress},
};

/// Where a person's browser goes once they have let an app in, or not: the
/// app's OAuth `redirect_uri`, which gets the code. It is a page of the
/// app's, over `https`, or a program on the person's own computer, which
/// listens there for the browser (RFC 8252, section 7.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReturnAddress(String);

impl ReturnAddress {
    /// The longest, in characters.
    pub const MAX_LEN: usize = 1024;

    /// The address, if it is one of the two, written in the one way that
    /// every program reads the same.
    pub fn parse(redirect_uri: &str) -> Result<Self, IdentityError> {
        let address = (redirect_uri.len() <= Self::MAX_LEN)
            .then(|| WebAddress::parse(redirect_uri))
            .flatten();
        match address {
            Some(address) if is_page(&address) || is_program(&address) => {
                Ok(Self(redirect_uri.to_owned()))
            }
            _ => Err(IdentityError::InvalidAppRequest(
                "`redirect_uri` must be an https address, or an http one on `localhost`, \
                 `127.0.0.1` or `[::1]`",
            )),
        }
    }

    /// Whether it is one of `listed`, the addresses in the app's document:
    /// the same text, or, where a program listens on the person's own
    /// computer, the same but for the port, which such a program is given
    /// only as it starts.
    pub fn is_one_of(&self, listed: &[String]) -> bool {
        listed.iter().any(|listed| {
            *listed == self.0
                || WebAddress::parse(listed)
                    .zip(self.program())
                    .is_some_and(|(listed, sent)| {
                        is_program(&listed)
                            && (listed.host, listed.path, listed.query)
                                == (sent.host, sent.path, sent.query)
                    })
        })
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Its host, and the port if it has one, for the person to read.
    pub fn host(&self) -> &str {
        crate::app_address::host_of(&self.0)
    }

    /// Whether what listens there is a program on the person's own
    /// computer: any program at all, whoever wrote it.
    pub fn is_on_this_computer(&self) -> bool {
        self.program().is_some()
    }

    fn program(&self) -> Option<WebAddress<'_>> {
        WebAddress::parse(&self.0).filter(is_program)
    }

    /// The address with `parameters` added to its query, each written so
    /// that it is read back as it is, whatever it holds.
    pub fn with(&self, parameters: &[(&str, &str)]) -> String {
        let mut address = self.0.clone();
        let mut separator = if address.contains('?') { '&' } else { '?' };
        for (name, value) in parameters {
            address.push(separator);
            address.push_str(name);
            address.push('=');
            for byte in value.bytes() {
                if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                    address.push(char::from(byte));
                } else {
                    write!(address, "%{byte:02X}").expect("a String takes all that is written");
                }
            }
            separator = '&';
        }
        address
    }
}

/// A page of the app's, which only its host can answer.
fn is_page(address: &WebAddress<'_>) -> bool {
    address.https && matches!(address.host, Host::Name(_))
}

/// Something that listens on the machine that opens the address.
fn is_program(address: &WebAddress<'_>) -> bool {
    !address.https && matches!(address.host, Host::Loopback(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn address(text: &str) -> ReturnAddress {
        ReturnAddress::parse(text).expect(text)
    }

    fn listed(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    #[test]
    fn a_person_goes_back_to_a_page_or_to_their_own_computer_alone() {
        for (text, host, on_this_computer) in [
            (
                "https://claude.ai/api/mcp/auth_callback",
                "claude.ai",
                false,
            ),
            (
                "https://apps.example.com:8443/",
                "apps.example.com:8443",
                false,
            ),
            ("http://localhost:3118/callback", "localhost:3118", true),
            ("http://127.0.0.1/callback?a=b", "127.0.0.1", true),
            ("http://[::1]:8080/", "[::1]:8080", true),
        ] {
            let address = address(text);
            assert_eq!(address.as_str(), text);
            assert_eq!(address.host(), host);
            assert_eq!(address.is_on_this_computer(), on_this_computer, "{text}");
        }
        let long = format!(
            "https://claude.ai/{}",
            "a".repeat(ReturnAddress::MAX_LEN - 17)
        );
        assert!(ReturnAddress::parse(long.split_at(ReturnAddress::MAX_LEN).0).is_ok());
        for text in [
            // Whoever is on the way could read the code.
            "http://claude.ai/callback",
            // Another program may have claimed the scheme.
            "cursor://anysphere.cursor/callback",
            "https://localhost/callback",
            "javascript:alert(1)",
            "data:text/html,hello",
            "https://claude.ai/callback#code",
            "http://localhost.evil.example/callback",
            "http://localhost@evil.example/callback",
            &long,
        ] {
            let err = ReturnAddress::parse(text).unwrap_err();
            assert!(matches!(err, IdentityError::InvalidAppRequest(_)), "{text}");
        }
    }

    #[test]
    fn it_must_be_listed_as_it_is_but_for_the_port_on_the_persons_own_computer() {
        let web = listed(&[
            "https://claude.ai/callback",
            "https://claude.ai/callback?a=b",
        ]);
        assert!(address("https://claude.ai/callback").is_one_of(&web));
        assert!(address("https://claude.ai/callback?a=b").is_one_of(&web));
        for other in [
            "https://claude.ai/callback/",
            "https://claude.ai/callbac%6B",
            "https://claude.ai/callback?a=c",
            "https://claude.ai/callback?a=b&c=d",
            "https://claude.ai/Callback",
            "https://claude.ai:8443/callback",
            "https://www.claude.ai/callback",
            "http://localhost/callback",
        ] {
            assert!(!address(other).is_one_of(&web), "{other}");
        }

        let program = listed(&["http://localhost/callback", "http://127.0.0.1:9/cb?a=b"]);
        for same in [
            "http://localhost/callback",
            "http://localhost:1/callback",
            "http://localhost:65535/callback",
            "http://127.0.0.1/cb?a=b",
            "http://127.0.0.1:3000/cb?a=b",
        ] {
            assert!(address(same).is_one_of(&program), "{same}");
        }
        for other in [
            "http://localhost:3000/callback/",
            "http://localhost:3000/callback?a=b",
            "http://localhost:3000/cb?a=b",
            "http://127.0.0.1:3000/callback",
            "http://127.0.0.1:3000/cb",
            "http://127.0.0.1:3000/cb?a=c",
            "http://[::1]:3000/callback",
            "https://claude.ai/callback",
        ] {
            assert!(!address(other).is_one_of(&program), "{other}");
        }
        assert!(!address("http://localhost:3000/callback").is_one_of(&[]));
        assert!(
            !address("http://localhost:3000/callback").is_one_of(&listed(&[
                "http://localhost:*/callback",
                "*",
                ""
            ]))
        );
    }

    #[test]
    fn what_is_added_is_read_back_as_it_was() {
        let state = "a b&c=d#e?f/\u{e9}%41+";
        let back = address("https://claude.ai/callback");

        assert_eq!(
            back.with(&[("code", "abc_-9"), ("state", state)]),
            "https://claude.ai/callback?code=abc_-9&state=a%20b%26c%3Dd%23e%3Ff%2F%C3%A9%2541%2B"
        );
        assert_eq!(
            address("http://localhost:3000/cb?a=b").with(&[("code", "c")]),
            "http://localhost:3000/cb?a=b&code=c"
        );
    }

    mod properties {
        use proptest::prelude::*;
        use url::Url;

        use super::*;
        use crate::web_address::texts::{address_text, encodes_nothing, is_loopback};

        /// `address` as the URL standard reads it, without its port. `None`
        /// if it is no address there.
        fn without_port(address: &str) -> Option<Url> {
            let mut url = Url::parse(address).ok()?;
            url.set_port(None).ok()?;
            Some(url)
        }

        proptest! {
            #[test]
            fn a_person_goes_to_the_host_that_they_are_shown(
                text in address_text(),
                code in any::<String>(),
                state in any::<String>(),
            ) {
                let Ok(address) = ReturnAddress::parse(&text) else {
                    return Ok(());
                };
                let there = address.with(&[("code", &code), ("state", &state)]);

                prop_assert_eq!(address.as_str(), &text);
                prop_assert!(text.len() <= ReturnAddress::MAX_LEN);
                let Ok(url) = Url::parse(&text) else {
                    prop_assert!(encodes_nothing(address.host()), "{text:?} is no address");
                    return Ok(());
                };
                let port = url.port().map_or(String::new(), |port| format!(":{port}"));
                prop_assert_eq!(address.host(), format!("{}{port}", url.host_str().unwrap()));
                prop_assert_eq!(address.is_on_this_computer(), is_loopback(&url));
                let scheme = if is_loopback(&url) { "http" } else { "https" };
                prop_assert_eq!(url.scheme(), scheme);

                // What is added changes nothing but the query, whose last
                // two parts are read back as they were given.
                let there = Url::parse(&there).unwrap();
                prop_assert_eq!(there.origin(), url.origin());
                prop_assert_eq!((there.path(), there.fragment()), (url.path(), None));
                let mut pairs: Vec<_> = url.query_pairs().collect();
                pairs.push(("code".into(), code.into()));
                pairs.push(("state".into(), state.into()));
                prop_assert_eq!(there.query_pairs().collect::<Vec<_>>(), pairs);
            }

            #[test]
            fn an_address_is_a_listed_one_or_that_with_another_port_on_this_computer(
                listed in address_text(),
                other in address_text(),
                port in prop::option::of(1_u16..),
            ) {
                // Mostly the listed address with another port, or none.
                let moved = Url::parse(&listed).ok().map(|mut url| {
                    let _ = url.set_port(port);
                    url.to_string()
                });
                for sent in [Some(&listed), Some(&other), moved.as_ref()].into_iter().flatten() {
                    let Ok(sent) = ReturnAddress::parse(sent) else {
                        continue;
                    };
                    let same = sent.as_str() == listed;
                    let same_program = sent.is_on_this_computer()
                        && ReturnAddress::parse(&listed).is_ok()
                        && without_port(sent.as_str()) == without_port(&listed);

                    prop_assert_eq!(
                        sent.is_one_of(std::slice::from_ref(&listed)),
                        same || same_program,
                        "{:?} of {:?}", sent, listed
                    );
                }
            }
        }
    }
}
