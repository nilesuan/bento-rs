//! Where an app wants a person sent back to (`redirect_uri`), one that its
//! document lists, and the `state` that it wants back: a line each, and the
//! rest. Held against how browsers read an address: the URL standard.
#![no_main]

use identity_domain::ReturnAddress;
use libfuzzer_sys::fuzz_target;
use url::{Host, Position, Url};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let mut parts = text.splitn(3, '\n');
    let sent = parts.next().unwrap_or_default();
    let listed = parts.next().unwrap_or_default();
    let state = parts.next().unwrap_or_default();
    let Ok(address) = ReturnAddress::parse(sent) else {
        return;
    };
    // What `ReturnAddress` promises: the text as it was sent, of at most
    // 1,024 characters.
    assert_eq!(address.as_str(), sent);
    assert!(sent.len() <= ReturnAddress::MAX_LEN, "{sent:?}");
    is_one_of_those_listed(&address, listed);

    // Every program reads it the same way: a page over `https`, or a program
    // on the computer of whoever opens it, and people are shown which. A
    // label that begins with `xn--` and writes no name makes it no address
    // at all to them, so that it leads nowhere.
    let Ok(url) = Url::parse(sent) else {
        assert!(
            address
                .host()
                .split('.')
                .any(|label| label.starts_with("xn--")),
            "{sent:?} is no address"
        );
        return;
    };
    assert_eq!(url.as_str(), sent);
    assert_eq!(address.is_on_this_computer(), is_loopback(&url));
    let scheme = if is_loopback(&url) { "http" } else { "https" };
    assert_eq!(url.scheme(), scheme, "{sent:?}");
    let port = url.port().map_or(String::new(), |port| format!(":{port}"));
    let host = url.host_str().expect("a host");
    assert_eq!(address.host(), format!("{host}{port}"));
    assert_eq!((url.username(), url.password()), ("", None));

    // The same place on each host that means the person's own computer is
    // another address, and so is each part of it with one letter more.
    let place = &url[Position::BeforePath..];
    for host in ["localhost", "127.0.0.1", "[::1]"] {
        is_one_of_those_listed(&address, &format!("http://{host}{place}"));
        is_one_of_those_listed(&address, &format!("http://{host}:3118{place}"));
        is_one_of_those_listed(&address, &format!("http://{host}/a{place}"));
        is_one_of_those_listed(&address, &format!("http://{host}{place}a"));
    }

    // What is added changes nothing but the query, and is read back as it
    // was given, whatever it holds.
    let there = Url::parse(&address.with(&[("code", "a-code"), ("state", state)]))
        .expect("an address, with more in its query");
    assert_eq!(there.origin(), url.origin());
    assert_eq!((there.path(), there.fragment()), (url.path(), None));
    let mut pairs: Vec<_> = url.query_pairs().collect();
    pairs.push(("code".into(), "a-code".into()));
    pairs.push(("state".into(), state.into()));
    assert_eq!(there.query_pairs().collect::<Vec<_>>(), pairs);
});

/// `address` is one that the document lists if it is `listed`, to the
/// letter, or, for a program on the person's own computer, `listed` with
/// another port.
fn is_one_of_those_listed(address: &ReturnAddress, listed: &str) {
    if listed.len() > ReturnAddress::MAX_LEN {
        // It may be listed, though no app could send it: a port makes it
        // longer. But `ReturnAddress`, which says below whether it is well
        // written, refuses it for its length alone.
        return;
    }
    let sent = address.as_str();
    let same_program = Url::parse(sent).is_ok_and(|url| is_loopback(&url))
        && ReturnAddress::parse(listed).is_ok()
        && without_port(sent) == without_port(listed);
    assert_eq!(
        address.is_one_of(&[listed.to_owned()]),
        sent == listed || same_program,
        "{sent:?} of {listed:?}"
    );
}

/// Whether what `url` names listens on the machine that opens it.
fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

/// `address`, without its port. `None` if it is no address.
fn without_port(address: &str) -> Option<Url> {
    let mut url = Url::parse(address).ok()?;
    url.set_port(None).ok()?;
    Some(url)
}
