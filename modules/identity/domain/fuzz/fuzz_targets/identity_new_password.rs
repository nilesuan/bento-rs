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
            assert_eq!(err, IdentityError::WeakPassword(Weakness::Length));
            assert!(!(NewPassword::MIN_CHARS..=NewPassword::MAX_CHARS).contains(&length));
            return;
        }
    };
    assert!((NewPassword::MIN_CHARS..=NewPassword::MAX_CHARS).contains(&length));

    // What passes is kept as it was typed, and what does not is refused for
    // what makes it easy to guess: not for its length, nor for what is known
    // of somebody, since nothing is.
    let judged = new.judge(&nothing);
    match &judged {
        Ok(password) => assert_eq!(password.expose(), typed),
        Err(IdentityError::WeakPassword(Weakness::Common | Weakness::Pattern)) => {}
        Err(err) => panic!("refused for {err:?}"),
    }

    // Capitals make no difference.
    let judge = |typed: &str, known: &KnownWords| {
        let new = NewPassword::parse(typed).expect("as long as the first");
        new.judge(known).map(|_| ())
    };
    let judged = judged.map(|_| ());
    assert_eq!(judge(&typed.to_ascii_uppercase(), &nothing), judged);
    assert_eq!(judge(&typed.to_ascii_lowercase(), &nothing), judged);

    // And nobody takes what is known of them, whatever that is.
    let known = nothing.with([typed]);
    judge(typed, &known).expect_err("a person's own address");
});
