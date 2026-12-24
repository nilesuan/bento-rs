//! What counts as asking the kernel's `Authorizer`, and what runs in no
//! build, or not in each (#264).

use super::*;

/// The request that a use case asks about.
const REQUEST: &str = "&GET_INVOICE.on(invoice(id))";

/// The problems of `GetInvoice`, whose `execute` does `body` and whose
/// `check` does `check`, in a file that starts with `header`.
fn found(header: &str, body: &str, check: &str) -> (String, Vec<String>) {
    let text = format!("{header}\n{}", use_case(body, check));
    let found = problems(&[("get_invoice", &text)]);
    (text, found)
}

#[track_caller]
fn assert_refused(header: &str, body: &str, check: &str) {
    let (text, found) = found(header, body, check);
    assert!(
        found.len() == 1
            && found[0].contains("`GetInvoice::execute` takes the caller's `Actor` but never"),
        "{text}{found:#?}"
    );
}

#[track_caller]
fn assert_passes(header: &str, body: &str, check: &str) {
    let (text, found) = found(header, body, check);
    assert_eq!(found, Vec::<String>::new(), "{text}");
}

/// `GetInvoice` with its field `authorizer` declared as `field`.
fn with_field(text: &str, field: &str) -> String {
    text.replace("authorizer: Arc<dyn Authorizer>", field)
}

#[test]
fn a_method_of_its_own_that_is_named_as_the_authorizers_asks_only_if_it_does() {
    for name in ASKS {
        let own = |asks: &str| {
            use_case(&format!("self.{name}(actor, id).await"), asks)
                .replace("async fn check(", &format!("async fn {name}("))
        };
        let never = own(LOAD);
        let found = problems(&[("get_invoice", &never)]);
        assert_eq!(found.len(), 1, "{never}");
        assert!(
            found[0].contains("`GetInvoice::execute` takes"),
            "{found:#?}"
        );
        let asks = own(ASK);
        assert_eq!(
            problems(&[("get_invoice", &asks)]),
            Vec::<String>::new(),
            "{asks}"
        );
    }

    // So does one of the type of a field.
    let policy = |asks: &str| {
        format!(
            "{}\npub struct Policy {{\n    authorizer: Arc<dyn Authorizer>,\n    invoices: Arc<dyn \
             InvoiceRepository>,\n}}\n\nimpl Policy {{\n    async fn authorize(&self, actor: \
             &Actor, id: u64) -> Result<(), AppError> {{\n        {asks}\n    }}\n}}\n",
            with_field(
                &use_case("self.policy.authorize(actor, id).await", LOAD),
                "policy: Policy"
            )
        )
    };
    let never = policy(LOAD);
    assert_eq!(problems(&[("get_invoice", &never)]).len(), 1, "{never}");
    let asks = policy(ASK);
    assert_eq!(
        problems(&[("get_invoice", &asks)]),
        Vec::<String>::new(),
        "{asks}"
    );
}

#[test]
fn an_ask_counts_only_on_what_is_the_kernels_authorizer() {
    let on = |receiver: &str| format!("{receiver}.authorize(actor, {REQUEST}).await");
    let with = |header: &str, field: &str, body: &str| {
        let text = format!("{header}\n{}", with_field(&use_case(body, LOAD), field));
        (problems(&[("get_invoice", &text)]).len(), text)
    };

    // A field that is one.
    for (header, field) in [
        ("", "authorizer: Arc<dyn Authorizer>"),
        ("", "authorizer: std::sync::Arc<dyn Authorizer>"),
        ("", "authorizer: Box<dyn Authorizer + Send>"),
        ("", "authorizer: &'static dyn Authorizer"),
        ("", "authorizer: &'static (dyn kernel::Authorizer + Sync)"),
        ("", "authorizer: Arc<dyn ::kernel::Authorizer>"),
        (
            "use kernel::Authorizer as Policies;",
            "authorizer: Arc<dyn Policies>",
        ),
        ("type Shared = Arc<dyn Authorizer>;", "authorizer: Shared"),
        (
            "type Shared<T> = Arc<T>;",
            "authorizer: Arc<dyn Authorizer>",
        ),
        (
            "trait Policies: Authorizer + Send {}",
            "authorizer: Arc<dyn Policies>",
        ),
        (
            "use std::sync::Arc as Shared;",
            "authorizer: Shared<dyn Authorizer>",
        ),
        (
            "#[cfg(test)]\nstruct Authorizer;",
            "authorizer: Arc<dyn Authorizer>",
        ),
    ] {
        let (found, text) = with(header, field, &on("self.authorizer"));
        assert_eq!(found, 0, "{text}");
    }
    let stubs = "#![cfg(test)]\npub struct Authorizer;";
    let asks = use_case(ASK, LOAD);
    let found = problems(&[("get_invoice", &asks), ("stubs", stubs)]);
    assert_eq!(found, Vec::<String>::new(), "{stubs}");
    // A field that is not: another crate's port, such as a payment's, another
    // type's, one that is only named so, and one that holds one.
    for (header, field) in [
        ("", "authorizer: Arc<dyn PaymentGateway>"),
        ("", "authorizer: Arc<PaymentGateway>"),
        ("", "authorizer: Gateway<dyn Authorizer>"),
        ("", "authorizer: fn() -> Arc<dyn Authorizer>"),
        (
            "type Shared = Arc<dyn PaymentGateway>;",
            "authorizer: Shared",
        ),
        ("", "authorizer: Arc<dyn payments_domain::Authorizer>"),
        (
            "use payments_domain::Authorizer as Cards;",
            "authorizer: Arc<dyn Cards>",
        ),
        (
            "use payments_domain::Gateway as Authorizer;",
            "authorizer: Arc<dyn Authorizer>",
        ),
        (
            "mod payments {\n    pub trait Authorizer {}\n}",
            "authorizer: Arc<dyn Authorizer>",
        ),
        (
            "struct Arc<T: ?Sized>(Box<T>);",
            "authorizer: Arc<dyn Authorizer>",
        ),
        (
            "#[cfg(unix)]\ntype Shared = Arc<dyn Authorizer>;\n#[cfg(not(unix))]\n\
          type Shared = Arc<dyn PaymentGateway>;",
            "authorizer: Shared",
        ),
    ] {
        let (found, text) = with(header, field, &on("self.authorizer"));
        assert_eq!(found, 1, "{text}");
    }
    // One whose type is a parameter, by its bound alone, whatever its name.
    for (bound, refused) in [
        ("P: Authorizer", 0),
        ("P: PaymentGateway", 1),
        ("P", 1),
        ("Authorizer: kernel::Authorizer", 0),
        ("Authorizer: PaymentGateway", 1),
        ("Authorizer", 1),
    ] {
        let name = bound.split(':').next().expect("a parameter has a name");
        let text = with_field(
            &use_case(&on("self.authorizer"), LOAD),
            &format!("authorizer: Arc<{name}>"),
        )
        .replace(
            "struct GetInvoice {",
            &format!("struct GetInvoice<{bound}> {{"),
        )
        .replace(
            "impl GetInvoice {",
            &format!("impl<{bound}> GetInvoice<{name}> {{"),
        );
        let found = problems(&[("get_invoice", &text)]);
        assert_eq!(found.len(), refused, "{text}{found:#?}");
    }
    // A field that only some builds have, or give that type.
    for (field, refused) in [
        ("#[cfg(unix)]\n    authorizer: Arc<dyn Authorizer>", 1),
        (
            "#[cfg(unix)]\n    authorizer: Arc<dyn Authorizer>,\n    #[cfg(not(unix))]\n    \
             authorizer: Arc<dyn PaymentGateway>",
            1,
        ),
        (
            "#[cfg(unix)]\n    authorizer: Arc<dyn Authorizer>,\n    #[cfg(not(unix))]\n    \
             authorizer: Box<dyn Authorizer>",
            0,
        ),
        (
            "#[cfg(not(test))]\n    authorizer: Arc<dyn Authorizer>,\n    #[cfg(test)]\n    \
             authorizer: Arc<Stub>",
            0,
        ),
    ] {
        let (found, text) = with("", field, &on("self.authorizer"));
        assert_eq!(found, refused, "{text}");
    }
}

#[test]
fn an_ask_counts_through_what_plainly_gives_the_authorizer() {
    let ask = format!(".authorize(actor, {REQUEST}).await");
    // A name for it, as a use case that returns a future gives one.
    for body in [
        format!("self.authorizer.as_ref(){ask}"),
        format!("(&*self.authorizer){ask}"),
        format!("let authorizer = Arc::clone(&self.authorizer);\n        authorizer{ask}"),
        format!("let policies = self.authorizer.clone();\n        policies{ask}"),
        format!("let policies: &dyn Authorizer = &*self.authorizer;\n        policies{ask}"),
        format!(
            "let policies = &self.authorizer;\n        let policies = policies.as_ref();\n        \
             policies{ask}"
        ),
        format!("let policies @ _ = self.authorizer.clone();\n        policies{ask}"),
        // Before what a glob of its block may bring in, and after a macro
        // that may have bound the name.
        format!(
            "use billing_domain::*;\n        let policies = self.authorizer.clone();\n        \
             policies{ask}"
        ),
        format!(
            "let bind!(policies) = Skip;\n        let policies = self.authorizer.clone();\n        \
             policies{ask}"
        ),
        format!("let Self {{ authorizer, .. }} = self;\n        authorizer{ask}"),
        format!("let GetInvoice {{ authorizer: policies, .. }} = self;\n        policies{ask}"),
        format!(
            "let authorizer = self.authorizer.clone();\n        \
             async move {{ authorizer{ask} }}.await"
        ),
        format!("Authorizer::authorize(&*self.authorizer, actor, {REQUEST}).await"),
        format!("kernel::Authorizer::authorize(&*self.authorizer, actor, {REQUEST}).await"),
        format!(
            "<dyn Authorizer as Authorizer>::authorize(&*self.authorizer, actor, {REQUEST}).await"
        ),
    ] {
        assert_passes("", &body, LOAD);
    }
    // A name that something else has where it asks.
    for body in [
        format!("let authorizer = self.gateways.find(id);\n        authorizer{ask}"),
        format!(
            "let policies = self.authorizer.clone();\n        let policies = Skip(policies);\n        \
             policies{ask}"
        ),
        format!(
            "let policies = self.authorizer.clone();\n        {{\n            let policies = Skip;\n            \
             policies{ask}\n        }}"
        ),
        format!(
            "let policies = self.authorizer.clone();\n        match id {{\n            policies => \
             policies{ask},\n        }}"
        ),
        // One that a glob of its block, or a macro in a pattern, may give.
        format!(
            "let policies = self.authorizer.clone();\n        {{\n            use \
             billing_domain::*;\n            policies{ask}\n        }}"
        ),
        format!(
            "let policies = self.authorizer.clone();\n        let bind!(policies) = Skip;\n        \
             policies{ask}"
        ),
        format!("(!self.authorizer){ask}"),
        format!("let Self {{ invoices, .. }} = self;\n        invoices{ask}"),
        format!("let Self {{ authorizer: Skip(policies), .. }} = self;\n        policies{ask}"),
        format!("self.gateway(){ask}"),
        format!("gateway{ask}"),
        format!("Gateway::authorize(&self.gateway, actor, {REQUEST}).await"),
        format!("payments_domain::Authorizer::authorize(&self.gateway, actor, {REQUEST}).await"),
    ] {
        assert_refused("", &body, LOAD);
    }

    // A parameter that is one, by its type or a bound, of a function that a
    // use case calls.
    for (generics, ty, clause, refused) in [
        ("", "&dyn Authorizer", "", false),
        ("", "&Arc<dyn Authorizer>", "", false),
        ("", "&impl Authorizer", "", false),
        ("<A: Authorizer + ?Sized>", "&A", "", false),
        ("<A: ?Sized>", "&A", " where A: Authorizer", false),
        ("", "&dyn PaymentGateway", "", true),
        ("<A: PaymentGateway + ?Sized>", "&A", "", true),
        ("<A: Authorizer, B: PaymentGateway>", "&B", "", true),
        // One of the kernel's name.
        ("<Authorizer: PaymentGateway>", "&Authorizer", "", true),
        ("<Authorizer: kernel::Authorizer>", "&Authorizer", "", false),
    ] {
        // As a parameter, and as what a `let` says that a value is.
        for body in [
            "authorizer: TYPE, actor: &Actor, id: u64) -> Result<(), AppError>CLAUSE {",
            "ports: &Ports, actor: &Actor, id: u64) -> Result<(), AppError>CLAUSE {\n    \
             let authorizer: TYPE = ports.find();",
        ] {
            let head = body.replace("TYPE", ty).replace("CLAUSE", clause);
            let lookup = READABLE.replace(
                "(authorizer: &dyn Authorizer, actor: &Actor, id: u64) -> Result<(), AppError> {",
                &format!("{generics}({head}"),
            );
            assert!(lookup.contains(&head), "{lookup}");
            let text = calling("use crate::lookup::readable;", "readable");
            let found = problems(&[("get_invoice", &text), ("lookup", &lookup)]);
            assert_eq!(found.len(), usize::from(refused), "{lookup}{found:#?}");
        }
    }

    // A field of another value, by the fields of that name: one that holds
    // the ports of a use case, and a tuple's.
    let ports = |ty: &str| {
        format!(
            "{}\nstruct Ports {{\n    authorizer: {ty},\n}}\n",
            with_field(
                &use_case(&format!("self.ports.authorizer{ask}"), LOAD),
                "ports: Ports"
            )
        )
    };
    let text = ports("Arc<dyn Authorizer>");
    assert_eq!(
        problems(&[("get_invoice", &text)]),
        Vec::<String>::new(),
        "{text}"
    );
    let text = ports("Arc<dyn PaymentGateway>");
    assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
    // Not where another type's field of that name holds something else.
    let cards = "struct Cards {\n    authorizer: Arc<dyn PaymentGateway>,\n}\n";
    let text = format!("{}{cards}", ports("Arc<dyn Authorizer>"));
    assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
    let tuple = |ty: &str| {
        format!(
            "use kernel::{{Actor, AppError, Authorizer}};\n\npub struct GetInvoice({ty});\n\nimpl \
             GetInvoice {{\n    pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), \
             AppError> {{\n        self.0{ask}\n    }}\n}}\n"
        )
    };
    let text = tuple("Box<dyn Authorizer>");
    assert_eq!(
        problems(&[("get_invoice", &text)]),
        Vec::<String>::new(),
        "{text}"
    );
    let text = tuple("Box<dyn PaymentGateway>");
    assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");

    // What a method of its own gives.
    let given = |ty: &str| {
        use_case(&format!("self.policies(){ask}"), LOAD).replace(
            "    async fn check",
            &format!(
                "    fn policies(&self) -> {ty} {{\n        &*self.authorizer\n    }}\n\n    async \
                 fn check"
            ),
        )
    };
    let text = given("&dyn Authorizer");
    assert_eq!(
        problems(&[("get_invoice", &text)]),
        Vec::<String>::new(),
        "{text}"
    );
    let text = given("&dyn PaymentGateway");
    assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
    // Not where another type's method of that name gives something else.
    let cards = "impl Cards {\n    fn policies(&self) -> &dyn PaymentGateway {\n        \
                 &*self.gateway\n    }\n}\n";
    let text = format!("{}{cards}", given("&dyn Authorizer"));
    assert_eq!(problems(&[("get_invoice", &text)]).len(), 1, "{text}");
}

#[test]
fn an_ask_in_a_branch_that_a_cfg_macro_chooses_does_not_count() {
    for body in [
        format!(
            "if cfg!(feature = \"strict\") {{\n            {ASK}?;\n        }}\n        {LOAD}"
        ),
        format!("if !cfg!(debug_assertions) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "if cfg!(unix) {{\n            {LOAD}\n        }} else {{\n            {ASK}\n        }}"
        ),
        format!("if (cfg!(unix)) && id > 0 {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!("if id > 0 || std::cfg!(unix) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "if cfg!(unix) && {ASK}.is_err() {{\n            return Ok(());\n        }}\n        {LOAD}"
        ),
        format!("let _strict = cfg!(unix) || {ASK}.is_ok();\n        {LOAD}"),
        format!(
            "match cfg!(unix) {{\n            true => {ASK},\n            false => {LOAD},\n        }}"
        ),
        format!("while cfg!(unix) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "for _ in 0..usize::from(cfg!(unix)) {{\n            {ASK}?;\n        }}\n        {LOAD}"
        ),
        format!(
            "let false = cfg!(unix) else {{\n            return {ASK};\n        }};\n        {LOAD}"
        ),
        // One that no build without `test` takes.
        format!("if cfg!(test) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "if cfg!(not(test)) {{\n            {LOAD}\n        }} else {{\n            {ASK}\n        }}"
        ),
        // Through what it calls.
        "if cfg!(unix) {\n            self.check(actor, id).await?;\n        }\n        Ok(())"
            .to_owned(),
    ] {
        assert_refused("", &body, ASK);
    }
    // One that each build without `test` takes, and what comes before and
    // after the choice.
    for body in [
        format!("if cfg!(not(test)) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "if cfg!(test) {{\n            {LOAD}\n        }} else {{\n            {ASK}\n        }}"
        ),
        format!("if !cfg!(test) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "{ASK}?;\n        if cfg!(unix) {{\n            return Ok(());\n        }}\n        {LOAD}"
        ),
        format!(
            "if {ASK}.is_ok() && cfg!(unix) {{\n            return Ok(());\n        }}\n        {LOAD}"
        ),
        format!(
            "match {ASK} {{\n            Ok(()) if cfg!(unix) => Ok(()),\n            other => other,\n        }}"
        ),
    ] {
        assert_passes("", &body, LOAD);
    }
}

#[test]
fn an_ask_counts_only_in_a_macro_that_runs_its_arguments_in_every_build() {
    for body in [
        format!("debug_assert!({ASK}.is_ok());\n        {LOAD}"),
        format!("std::debug_assert_eq!({ASK}, Ok(()));\n        {LOAD}"),
        format!("debug_assert_ne!({ASK}, Err(denied()));\n        {LOAD}"),
        format!("tracing::debug!(\"{{:?}}\", {ASK});\n        {LOAD}"),
        format!("checked!({ASK});\n        {LOAD}"),
        format!("stringify!({ASK});\n        {LOAD}"),
        "debug_assert!(self.check(actor, id).await.is_ok());\n        Ok(())".to_owned(),
    ] {
        assert_refused("", &body, ASK);
    }
    // The crate's own macro of the name, or another that a `use` gives it.
    for header in [
        "macro_rules! try_join {\n    ($($tokens:tt)*) => { Ok(()) };\n}",
        "use billing_domain::skip as try_join;",
    ] {
        assert_refused(header, &format!("try_join!({ASK}, {LOAD})"), LOAD);
    }
    for body in [
        format!("futures::try_join!({ASK}, {LOAD}).map(|_| ())"),
        format!("let (asked, _) = futures::join!({ASK}, {LOAD});\n        asked"),
        format!("assert!({ASK}.is_ok());\n        {LOAD}"),
        format!("assert_eq!({ASK}, Ok(()));\n        {LOAD}"),
        format!(
            "if matches!({ASK}, Err(_)) {{\n            return Err(denied());\n        }}\n        {LOAD}"
        ),
        format!("futures::future::try_join_all(vec![{ASK}]).await.map(|_| ())"),
    ] {
        assert_passes("", &body, LOAD);
    }
}

#[test]
fn an_ask_in_a_closure_does_not_count() {
    for body in [
        // The issue's: nothing calls it.
        format!("let _check = || {ASK};\n        {LOAD}"),
        format!("let _check = async || {ASK};\n        {LOAD}"),
        format!(
            "let _check = move || async move {{\n            {ASK}\n        }};\n        {LOAD}"
        ),
        // Whether what takes it calls it, the check does not tell.
        format!("self.invoices.with(id, |_| {ASK}).await"),
        format!("let _asked = ids.iter().map(|id| {ASK});\n        {LOAD}"),
        "self.invoices.with(id, |_| self.check(actor, id)).await".to_owned(),
    ] {
        assert_refused("", &body, ASK);
    }
    // An argument beside it is no part of it.
    assert_passes(
        "",
        &format!("self.invoices.with({ASK}, |_| ()).await"),
        LOAD,
    );
}

#[test]
fn an_ask_whose_answer_is_dropped_does_not_count() {
    let check = "self.check(actor, id).await";
    for asked in [ASK, check] {
        for body in [
            format!("let _ = {asked};\n        {LOAD}"),
            format!("let _answer = {asked};\n        {LOAD}"),
            format!("let _: Result<(), AppError> = ({asked});\n        {LOAD}"),
            format!("let (_) = {asked};\n        {LOAD}"),
            format!("_ = {asked};\n        {LOAD}"),
            format!("{asked};\n        {LOAD}"),
            format!("{asked}.ok();\n        {LOAD}"),
            format!("let _ = {asked}.map_err(|error| warn(error));\n        {LOAD}"),
            format!("{asked}.unwrap_or_default();\n        {LOAD}"),
            format!("drop({asked});\n        {LOAD}"),
            format!("std::mem::drop({asked});\n        {LOAD}"),
            format!("let _ = {{ {asked} }};\n        {LOAD}"),
            format!("let _ = async {{ {asked} }}.await;\n        {LOAD}"),
            format!("let _ = if id > 0 {{ {asked} }} else {{ Ok(()) }};\n        {LOAD}"),
            format!(
                "let _ = match id {{\n            0 => {asked},\n            _ => Ok(()),\n        }};\n        {LOAD}"
            ),
            format!("let _ = futures::join!({asked});\n        {LOAD}"),
            format!("futures::join!({asked});\n        {LOAD}"),
            // A part of a tuple.
            format!("let (_, loaded) = ({asked}, {LOAD});\n        loaded"),
            format!("let (_, loaded) = futures::join!({asked}, {LOAD});\n        loaded"),
            format!("let (loaded, _asked) = (futures::join!({LOAD}, {asked}));\n        loaded"),
            format!("let (loaded, ..) = futures::join!({LOAD}, {asked});\n        loaded"),
            format!("let (.., loaded) = futures::join!({asked}, id, {LOAD});\n        loaded"),
            format!("let (.., _, loaded): (_, _, _) = (id, {asked}, {LOAD});\n        loaded"),
        ] {
            assert_refused("", &body, ASK);
        }
        for body in [
            format!("{asked}?;\n        {LOAD}"),
            format!("let () = {asked}?;\n        {LOAD}"),
            format!("let _asked = {asked}?;\n        {LOAD}"),
            format!("{asked}.map_err(hide)?;\n        {LOAD}"),
            format!("{asked}.expect(\"allowed\");\n        {LOAD}"),
            format!("{asked}.unwrap();\n        {LOAD}"),
            format!("let asked = {asked};\n        {LOAD}?;\n        asked"),
            format!(
                "if let Err(refused) = {asked} {{\n            return Err(refused);\n        }}\n        {LOAD}"
            ),
            format!(
                "match {asked} {{\n            Ok(()) => {{}}\n            Err(refused) => return Err(refused),\n        }}\n        {LOAD}"
            ),
            format!(
                "let Ok(()) = {asked} else {{\n            return Err(denied());\n        }};\n        {LOAD}"
            ),
            format!(
                "let _loaded = {{\n            {asked}?;\n            {LOAD}\n        }};\n        Ok(())"
            ),
            format!("let _loaded = self.invoices.find({asked}?);\n        Ok(())"),
            format!("return {asked};"),
            format!("let (asked, _) = ({asked}, {LOAD});\n        asked"),
            format!("let (.., asked) = futures::join!({LOAD}, id, {asked});\n        asked"),
            format!("let (asked, .., _) = futures::join!({asked}, id, {LOAD});\n        asked"),
            format!("let (_, _loaded) = futures::try_join!({asked}, {LOAD})?;\n        Ok(())"),
        ] {
            assert_passes("", &body, ASK);
        }
    }
}

#[test]
fn a_call_whose_function_answers_nothing_has_no_refusal_to_drop() {
    let heeds = format!("if {ASK}.is_err() {{\n            return;\n        }}\n        skip();");
    for call in [
        "self.check(actor, id).await;",
        "let _ = self.check(actor, id).await;",
        "Self::check(self, actor, id).await;",
        "futures::join!(self.check(actor, id));",
    ] {
        for (answer, check, refused) in [
            ("", heeds.as_str(), false),
            (" -> ()", heeds.as_str(), false),
            // One that answers, one that never asks, and one that drops the
            // answer itself.
            (" -> bool", heeds.as_str(), true),
            (" -> (bool,)", heeds.as_str(), true),
            ("", "skip();", true),
            ("", &format!("let _ = {ASK};"), true),
        ] {
            let body = format!("{call}\n        Ok(())");
            let text = use_case(&body, check).replace(
                "async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError>",
                &format!("async fn check(&self, actor: &Actor, id: u64){answer}"),
            );
            assert!(text.contains(&format!("id: u64){answer} {{")), "{text}");
            let found = problems(&[("get_invoice", &text)]);
            assert_eq!(found.len(), usize::from(refused), "{text}{found:#?}");
        }
    }
}

#[test]
fn a_method_that_another_trait_may_answer_first_does_not_ask() {
    let worker = |field: &str| {
        format!(
            "use std::sync::Arc;\n\nuse kernel::{{Actor, AppError, Authorizer}};\n\npub struct Run \
             {{\n    worker: {field},\n}}\n\nimpl Run {{\n    pub async fn execute(&self, actor: \
             &Actor) -> Result<(), AppError> {{\n        self.worker.check(actor).await\n    \
             }}\n}}\n\npub struct Checked {{\n    authorizer: Arc<dyn Authorizer>,\n}}\n\nimpl \
             Checked {{\n    async fn check(&self, actor: &Actor) -> Result<(), AppError> {{\n        \
             self.authorizer.authorize(actor, &REQUEST).await\n    }}\n}}\n"
        )
    };
    let found = |field: &str, given: &str, path: &str| {
        let fixture = crate::Fixture::new();
        fixture.write(&format!("{SRC}/lib.rs"), "mod run;\n");
        let mut text = worker(field);
        if path.is_empty() {
            text.push_str(given);
        } else {
            fixture.write(path, given);
        }
        fixture.write(&format!("{SRC}/run.rs"), &text);
        let found = check(&fixture.0).expect("the fixture can be read");
        assert!(
            found
                .iter()
                .all(|problem| problem.contains("`Run::execute` takes the caller's")),
            "{text}{found:#?}"
        );
        found.len()
    };
    let blanket = |generics: &str, ty: &str, method: &str| {
        format!(
            "pub trait Check {{\n    async fn {method};\n}}\n\nimpl<{generics}> Check for {ty} {{\n    \
             async fn {method} {{\n        Ok(())\n    }}\n}}\n"
        )
    };
    let by_value = blanket(
        "T",
        "T",
        "check(self, actor: &Actor) -> Result<(), AppError>",
    );
    let by_reference = blanket(
        "T: ?Sized",
        "T",
        "check(&self, actor: &Actor) -> Result<(), AppError>",
    );
    for path in [
        "shared/kernel/src/check.rs",
        "modules/billing/domain/src/lib.rs",
        "modules/billing/contracts/src/checks/mod.rs",
    ] {
        // By value, before a `&self` of the type's own; through an `Arc`,
        // whatever it takes; through a reference, never.
        assert_eq!(found("Checked", &by_value, path), 1, "{path}");
        assert_eq!(found("Checked", &by_reference, path), 0, "{path}");
        assert_eq!(found("Arc<Checked>", &by_value, path), 1, "{path}");
        assert_eq!(found("Arc<Checked>", &by_reference, path), 1, "{path}");
        assert_eq!(found("&'static Checked", &by_value, path), 0, "{path}");
    }
    let path = "shared/kernel/src/check.rs";
    // One for each pointer, and one that only tests, another module or
    // another name have.
    let of_pointers = blanket(
        "T: Check + ?Sized",
        "Arc<T>",
        "check(&self, actor: &Actor) -> Result<(), AppError>",
    );
    assert_eq!(found("Arc<Checked>", &of_pointers, path), 1);
    for (given, path) in [
        (by_value.replace("check(", "verify("), path),
        (format!("#[cfg(test)]\nmod tests {{\n{by_value}}}\n"), path),
        (
            by_value.replace("impl<T> Check for T", "impl Check for Ledger"),
            path,
        ),
        (by_value.clone(), "modules/orders/domain/src/lib.rs"),
        (
            by_value.clone(),
            "modules/billing/infrastructure/src/lib.rs",
        ),
    ] {
        assert_eq!(found("Checked", &given, path), 0, "{path}: {given}");
    }
    // One that the crate itself declares in a block, which it does not read.
    let in_a_block = format!(
        "const _: () = {{\n{}}};\n",
        blanket("T", "T", "check(self) -> bool")
    );
    assert_eq!(found("Checked", &in_a_block, ""), 1);
    assert_eq!(found("&'static Checked", &in_a_block, ""), 0);
    // A type's own in a block is no trait's.
    let own =
        "const _: () = {\nimpl Other {\n    fn check(self) -> bool {\n        true\n    }\n}\n};\n";
    assert_eq!(found("Checked", own, ""), 0);
    assert_eq!(found("Arc<Checked>", own, ""), 0);
}
