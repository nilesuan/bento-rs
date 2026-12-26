//! The part of the API that a client asks for a token for, as it sends it
//! (`resource`), held against how browsers read an address: the URL
//! standard.
#![no_main]

use identity_domain::Resources;
use libfuzzer_sys::fuzz_target;
use url::Url;

const HERE: [&str; 2] = ["https://api.example.com/mcp", "http://localhost:8080/mcp"];

fuzz_target!(|data: &[u8]| {
    let Ok(asked) = std::str::from_utf8(data) else {
        return;
    };
    let resources = Resources::new(HERE.map(str::to_owned).to_vec());
    // What `Resources` promises: what names one of them is its address, but
    // for capitals in the scheme and the host, which mean the same.
    if let Ok(named) = resources.named(asked) {
        assert!(HERE.contains(&named), "{named:?}");
        let read = Url::parse(asked).expect("an address");
        assert_eq!(read.as_str(), named, "{asked:?}");
        assert!(asked.eq_ignore_ascii_case(named), "{asked:?}");
        assert!(asked.ends_with("/mcp"), "{asked:?}");
    }
});
