//! Which app is asking: its address, where it says what it is, and the
//! apps that the operator lets in.

use crate::{
    IdentityError,
    web_address::{Host, WebAddress, is_name, is_port},
};

/// An app's address: its OAuth `client_id`, an `https` address at which the
/// app publishes what it is ([`AppDocument`](crate::AppDocument)), such as
/// `https://claude.ai/oauth/claude-code-client-metadata`. So the app needs
/// no registration here, and is as much to be trusted as its host is: only
/// whoever runs the host can publish there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppAddress(String);

impl AppAddress {
    /// The longest, in characters. Each access token of the app carries it.
    pub const MAX_LEN: usize = 255;

    /// The address, if it is one that every program reads the same way, on
    /// a host with a name: never an IP address, which nobody would know the
    /// app by, nor one with a query, a fragment or a user name.
    pub fn parse(client_id: &str) -> Result<Self, IdentityError> {
        let address = (client_id.len() <= Self::MAX_LEN)
            .then(|| WebAddress::parse(client_id))
            .flatten();
        match address {
            Some(WebAddress {
                https: true,
                host: Host::Name(_),
                path,
                query: None,
                ..
            }) if path != "/" => Ok(Self(client_id.to_owned())),
            _ => Err(IdentityError::InvalidAppRequest(
                "`client_id` must be the https address of the document that describes the app",
            )),
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whom people know the app as: its host, and the port if the address
    /// has one, `claude.ai`.
    pub fn host(&self) -> &str {
        host_of(&self.0)
    }
}

/// The host, and the port if there is one, of an address that was read
/// once: `claude.ai` of `https://claude.ai/callback`. All of `address` if it
/// is no such address.
pub(crate) fn host_of(address: &str) -> &str {
    WebAddress::parse(address).map_or(address, |address| address.authority)
}

/// The apps that people may connect to their accounts, which the operator
/// names by their hosts (`AUTH_CONNECTED_APPS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedApps(Hosts);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Hosts {
    Any,
    Named(Vec<String>),
}

/// An entry that names no host.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AllowedAppsError {
    #[error("names no host: leave it out to let no app in")]
    Empty,
    #[error("`*` lets every app in, so it goes alone, without other hosts")]
    AnyAndMore,
    #[error(
        "{0:?} is not a host: write it in lowercase, with a port only if it is not 443, and \
         nothing before or after it, such as `claude.ai`"
    )]
    NotAHost(String),
}

impl AllowedApps {
    /// Those whose addresses are on one of `hosts`, exactly: `claude.ai`
    /// lets in no app of `www.claude.ai`, nor of `claude.ai:8443`. `*` alone
    /// lets every app in.
    pub fn parse<S: AsRef<str>>(hosts: &[S]) -> Result<Self, AllowedAppsError> {
        let mut named = Vec::new();
        for host in hosts.iter().map(AsRef::as_ref) {
            if host == "*" {
                if hosts.len() > 1 {
                    return Err(AllowedAppsError::AnyAndMore);
                }
                return Ok(Self(Hosts::Any));
            }
            let (name, port) = match host.split_once(':') {
                Some((name, port)) => (name, Some(port)),
                None => (host, None),
            };
            if !is_name(name) || port.is_some_and(|port| !is_port(port) || port == "443") {
                return Err(AllowedAppsError::NotAHost(host.to_owned()));
            }
            named.push(host.to_owned());
        }
        if named.is_empty() {
            return Err(AllowedAppsError::Empty);
        }
        Ok(Self(Hosts::Named(named)))
    }

    /// Whether people may connect the app at `address`.
    pub fn allow(&self, address: &AppAddress) -> bool {
        match &self.0 {
            Hosts::Any => true,
            Hosts::Named(hosts) => hosts.iter().any(|host| host == address.host()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_known_by_the_host_of_its_address() {
        for (client_id, host) in [
            (
                "https://claude.ai/oauth/claude-code-client-metadata",
                "claude.ai",
            ),
            ("https://chatgpt.com/oauth/client.json", "chatgpt.com"),
            ("https://apps.example.com:8443/a", "apps.example.com:8443"),
        ] {
            let address = AppAddress::parse(client_id).unwrap();
            assert_eq!(address.as_str(), client_id);
            assert_eq!(address.host(), host);
        }
    }

    #[test]
    fn an_address_that_describes_no_app_is_refused() {
        let long = format!("https://claude.ai/{}", "a".repeat(AppAddress::MAX_LEN - 17));
        for client_id in [
            "0193f0c0-0000-7000-8000-000000000000",
            "http://claude.ai/client.json",
            "http://localhost/client.json",
            "https://localhost/client.json",
            "https://127.0.0.1/client.json",
            "https://[::1]/client.json",
            "https://claude.ai",
            "https://claude.ai/",
            "https://claude.ai/client.json?a=b",
            "https://claude.ai/client.json?",
            "https://claude.ai/client.json#a",
            "https://user@claude.ai/client.json",
            "https://claude.ai/../client.json",
            &long,
        ] {
            let err = AppAddress::parse(client_id).unwrap_err();
            assert!(
                matches!(err, IdentityError::InvalidAppRequest(_)),
                "{client_id}"
            );
        }
        assert!(AppAddress::parse(long.split_at(AppAddress::MAX_LEN).0).is_ok());
    }

    #[test]
    fn only_the_apps_of_the_hosts_named_are_let_in() {
        let app = |client_id: &str| AppAddress::parse(client_id).unwrap();
        let allowed = AllowedApps::parse(&["claude.ai", "apps.example.com:8443"]).unwrap();

        assert!(allowed.allow(&app("https://claude.ai/a")));
        assert!(allowed.allow(&app("https://claude.ai/b/c")));
        assert!(allowed.allow(&app("https://apps.example.com:8443/a")));
        for other in [
            "https://www.claude.ai/a",
            "https://claude.ai.evil.example/a",
            "https://evilclaude.ai/a",
            "https://claude.ai:8443/a",
            "https://apps.example.com/a",
            "https://evil.example/claude.ai/",
        ] {
            assert!(!allowed.allow(&app(other)), "{other}");
        }
        let any = AllowedApps::parse(&["*"]).unwrap();
        assert!(any.allow(&app("https://evil.example/a")));
    }

    #[test]
    fn a_setting_that_names_no_host_is_refused() {
        assert_eq!(
            AllowedApps::parse::<&str>(&[]),
            Err(AllowedAppsError::Empty)
        );
        for hosts in [["*", "claude.ai"], ["claude.ai", "*"]] {
            assert_eq!(
                AllowedApps::parse(&hosts),
                Err(AllowedAppsError::AnyAndMore)
            );
        }
        for host in [
            "",
            "claude",
            "Claude.ai",
            "https://claude.ai",
            "claude.ai/",
            "claude.ai:443",
            "claude.ai:",
            "claude.ai:0",
            "*.claude.ai",
            "localhost",
            "127.0.0.1",
            "[::1]",
            "claude.ai ",
        ] {
            assert_eq!(
                AllowedApps::parse(&[host]),
                Err(AllowedAppsError::NotAHost(host.to_owned())),
                "{host:?}"
            );
        }
    }

    mod properties {
        use proptest::prelude::*;
        use url::Url;

        use super::*;
        use crate::web_address::texts::{address_text, encodes_nothing};

        proptest! {
            #[test]
            fn an_apps_address_is_on_the_host_that_people_are_shown(text in address_text()) {
                let Ok(address) = AppAddress::parse(&text) else {
                    return Ok(());
                };
                let host = address.host();

                prop_assert_eq!(address.as_str(), &text);
                prop_assert!(text.len() <= AppAddress::MAX_LEN);
                prop_assert!(AllowedApps::parse(&[host]).unwrap().allow(&address), "{text:?}");
                let Ok(url) = Url::parse(&text) else {
                    prop_assert!(encodes_nothing(host), "{text:?} is no address");
                    return Ok(());
                };
                prop_assert_eq!(url.scheme(), "https");
                prop_assert!(matches!(url.host(), Some(url::Host::Domain(_))), "{text:?}");
                let port = url.port().map_or(String::new(), |port| format!(":{port}"));
                prop_assert_eq!(host, format!("{}{port}", url.host_str().unwrap()));
                prop_assert_ne!(url.path(), "/");
                prop_assert_eq!((url.query(), url.fragment()), (None, None));
                let allowed = AllowedApps::parse(&["claude.ai"]).unwrap().allow(&address);
                prop_assert_eq!(allowed, host == "claude.ai", "{:?}", text);
            }
        }
    }
}
