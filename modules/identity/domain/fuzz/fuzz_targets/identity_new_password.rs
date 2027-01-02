//! A new password, as a person types it when they sign up, reset their
//! password or change it.
#![no_main]

use identity_domain::{IdentityError, KnownWords, NewPassword, Weakness};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(typed) = std::str::from_utf8(data) else {
        return;
    };
    let nothing = KnownWords::default();
    let length = typed.chars().count();
    let new = match NewPassword::parse(typed) {
        Ok(new) => new,
        Err(err) => {
            let for_its_length = IdentityError::WeakPassword(Weakness::Length);
            assert!(err == for_its_length, "refused for something else");
            assert!(!(NewPassword::MIN_CHARS..=NewPassword::MAX_CHARS).contains(&length));
            return;
        }
    };
    assert!((NewPassword::MIN_CHARS..=NewPassword::MAX_CHARS).contains(&length));

    // What passes is kept as it was typed, and what does not is refused for
    // what makes it easy to guess: not for its length, nor for what is known
    // of somebody, since nothing is.
    match new.clone().judge(&nothing) {
        Ok(password) => assert_eq!(password.expose(), typed),
        Err(IdentityError::WeakPassword(Weakness::Common | Weakness::Pattern)) => {}
        Err(_) => panic!("refused for what is not so"),
    }

    // And nobody takes their own address, or name, whatever that is: here
    // what is typed, unless it has too few letters to be one, or marks
    // around them, which count for themselves.
    let known = nothing.with([typed]);
    let judged = new.judge(&known);
    let letters = typed.chars().filter(char::is_ascii_alphanumeric).count();
    let ends = [typed.chars().next(), typed.chars().next_back()];
    let letter = |end: Option<char>| end.is_some_and(|end| end.is_ascii_alphanumeric());
    if typed.is_ascii() && letters >= 3 && ends.into_iter().all(letter) {
        assert!(matches!(judged, Err(IdentityError::WeakPassword(_))));
    }
});
