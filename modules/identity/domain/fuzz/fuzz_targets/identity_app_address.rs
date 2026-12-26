//! The address of an app that asks a person to let it in, as the app sends
//! it (`client_id`), held against how browsers read an address: the URL
//! standard.
#![no_main]

use identity_domain::{AllowedApps, AppAddress};
use libfuzzer_sys::fuzz_target;
use url::{Host, Url};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(address) = AppAddress::parse(text) else {
        return;
    };
    // What `AppAddress` promises: the text as it was sent, of at most 255
    // characters, on a host that the operator can name.
    let host = address.host();
    assert_eq!(address.as_str(), text);
    assert!(text.len() <= AppAddress::MAX_LEN, "{text:?}");
    let named = AllowedApps::parse(&[host]).expect("a host that the setting takes");
    assert!(named.allow(&address), "{text:?}");
    let claude = AllowedApps::parse(&["claude.ai"]).expect("a host");
    assert_eq!(claude.allow(&address), host == "claude.ai", "{text:?}");

    // Every program reads it the same way: `https`, on a host with a name,
    // which is the one that people are shown, and neither user name, query
    // nor fragment. A label that begins with `xn--` and writes no name makes
    // it no address at all to them, so that it leads nowhere.
    let Ok(url) = Url::parse(text) else {
        assert!(
            host.split('.').any(|label| label.starts_with("xn--")),
            "{text:?} is no address"
        );
        return;
    };
    assert_eq!(url.as_str(), text);
    assert_eq!(url.scheme(), "https");
    let Some(Host::Domain(name)) = url.host() else {
        panic!("{text:?} is on an IP address");
    };
    let port = url.port().map_or(String::new(), |port| format!(":{port}"));
    assert_eq!(host, format!("{name}{port}"));
    assert_eq!((url.username(), url.password()), ("", None));
    assert_ne!(url.path(), "/", "{text:?}");
    assert_eq!((url.query(), url.fragment()), (None, None));
});
