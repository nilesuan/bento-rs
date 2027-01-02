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

/// What a problem says of a use case that asks nothing which counts, and of
/// one that drops what its authorizer answers.
const NEVER: &str = "`GetInvoice::execute` takes the caller's `Actor` but never asks";
const DROPS: &str = "`GetInvoice::execute` drops what its `Authorizer` answers";

/// What it says of one that drops what asks about the items that its first
/// request led to.
const DROPS_THE_REST: &str = "`GetInvoice::execute` drops what `authorize_first` gives";

/// That there is one problem, which says that `execute` never asks, or that
/// it drops the answer.
#[track_caller]
fn assert_refused(header: &str, body: &str, check: &str) {
    let (text, found) = found(header, body, check);
    assert!(
        found.len() == 1 && [NEVER, DROPS].iter().any(|says| found[0].contains(says)),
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
            "{}\npub struct Policy {{\n    authorizer: Arc<dyn Authorizer>,\n    invoices: \
             Arc<dyn InvoiceRepository>,\n}}\n\nimpl Policy {{\n    async fn authorize(&self, \
             actor: &Actor, id: u64) -> Result<(), AppError> {{\n        {asks}\n    }}\n}}\n",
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
        (
            "use kernel::{self, Clock};",
            "authorizer: Arc<dyn kernel::Authorizer>",
        ),
        (
            "use crate::ports::Policies;\nmod ports {\n    pub use kernel::Authorizer as \
             Policies;\n}",
            "authorizer: Arc<dyn Policies>",
        ),
        (
            "mod ports {\n    pub use kernel::Authorizer as Policies;\n}",
            "authorizer: Arc<dyn ports::Policies>",
        ),
        (
            "use ports::Policies as Asked;\nmod ports {\n    pub use kernel::Authorizer as \
             Policies;\n}",
            "authorizer: Arc<dyn Asked>",
        ),
        (
            "use crate::get_invoice::inner::ports;\nmod inner {\n    pub mod ports {\n        pub \
             use kernel::Authorizer;\n    }\n}",
            "authorizer: Arc<dyn ports::Authorizer>",
        ),
        // A pointer of std's that a module of the crate gives, wherever another
        // takes it from, and either by the name of its module.
        (
            "mod inner {\n    use super::Arc;\n}",
            "authorizer: Arc<dyn Authorizer>",
        ),
        (
            "use self::shared::Shared;\nmod shared {\n    pub use std::sync::Arc as Shared;\n}",
            "authorizer: Shared<dyn Authorizer>",
        ),
        (
            "mod shared {\n    pub use std::sync::Arc as Shared;\n}",
            "authorizer: shared::Shared<dyn Authorizer>",
        ),
        (
            "use self::Arc as Shared;",
            "authorizer: Shared<dyn Authorizer>",
        ),
        ("use std::sync;", "authorizer: sync::Arc<dyn Authorizer>"),
        (
            "use std::sync as shared;\nmod inner {\n    use std::sync as shared;\n}",
            "authorizer: shared::Arc<dyn Authorizer>",
        ),
        (
            "use kernel as policies;",
            "authorizer: Arc<dyn policies::Authorizer>",
        ),
        (
            "extern crate kernel as policies;",
            "authorizer: Arc<dyn policies::Authorizer>",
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
        ("", "authorizer: Arc<<Cards as crate::Ports>::Authorizer>"),
        ("", "authorizer: Arc<<Cards as kernel::Ports>::Authorizer>"),
        (
            "",
            "authorizer: <Cards as crate::Ports>::Arc<dyn Authorizer>",
        ),
        ("", "authorizer: Arc<dyn payments_domain::Authorizer>"),
        ("", "authorizer: Arc<dyn ::payments_domain::Authorizer>"),
        (
            "",
            "authorizer: Arc<dyn payments_domain::kernel::Authorizer>",
        ),
        // Of a `kernel`, a `std` or an `Arc` of its own, or another crate's.
        (
            "mod kernel {\n    pub trait Authorizer {}\n}",
            "authorizer: Arc<dyn kernel::Authorizer>",
        ),
        (
            "use payments_domain as kernel;",
            "authorizer: Arc<dyn kernel::Authorizer>",
        ),
        (
            "use payments_domain as kernel;\nuse kernel::Authorizer as Policies;",
            "authorizer: Arc<dyn Policies>",
        ),
        // Of a module of another crate, where the crate has one of its name.
        (
            "mod payments_domain {\n    pub use kernel::Authorizer;\n}",
            "authorizer: Arc<dyn ::payments_domain::Authorizer>",
        ),
        (
            "use payments_domain::ports;\nmod inner {\n    mod ports {}\n}",
            "authorizer: Arc<dyn ports::Authorizer>",
        ),
        (
            "extern crate payments_domain as ports;\nmod inner {\n    mod ports {}\n}",
            "authorizer: Arc<dyn ports::Authorizer>",
        ),
        (
            "use payments_domain::ports;\nuse ports::cards;\nmod inner {\n    mod cards {}\n    \
             mod ports {}\n}",
            "authorizer: Arc<dyn cards::Authorizer>",
        ),
        (
            "extern crate payments_domain as kernel;",
            "authorizer: Arc<dyn ::kernel::Authorizer>",
        ),
        (
            "extern crate payments_domain as std;",
            "authorizer: Arc<dyn Authorizer>",
        ),
        (
            "use payments_domain as std;",
            "authorizer: std::sync::Arc<dyn Authorizer>",
        ),
        (
            "use payments_domain as std;\nmod inner {\n    use cards_domain as std;\n}",
            "authorizer: std::sync::Arc<dyn Authorizer>",
        ),
        ("", "authorizer: payments_domain::Arc<dyn Authorizer>"),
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
        // Another crate's pointer, whatever module of the crate gives it, or one
        // that something else has somewhere, by its name or its module's.
        (
            "use self::shared::Shared;\nmod shared {\n    pub use payments_domain::Arc as \
             Shared;\n}",
            "authorizer: Shared<dyn Authorizer>",
        ),
        (
            "use payments_domain::shared::Shared;",
            "authorizer: Shared<dyn Authorizer>",
        ),
        (
            "use self::Arc as Shared;\nmod inner {\n    use payments_domain::Arc;\n}",
            "authorizer: Shared<dyn Authorizer>",
        ),
        (
            "use payments_domain::sync;",
            "authorizer: sync::Arc<dyn Authorizer>",
        ),
        (
            "use std::sync;\nmod inner {\n    use payments_domain::sync;\n}",
            "authorizer: sync::Arc<dyn Authorizer>",
        ),
        (
            "use std::sync;\nmod inner {\n    mod sync {}\n}",
            "authorizer: sync::Arc<dyn Authorizer>",
        ),
        (
            "use std::sync;\nmod inner {\n    struct sync;\n}",
            "authorizer: sync::Arc<dyn Authorizer>",
        ),
        (
            "use payments_domain as policies;",
            "authorizer: Arc<dyn policies::Authorizer>",
        ),
        (
            "#[cfg(unix)]\ntype Shared = Arc<dyn Authorizer>;\n#[cfg(not(unix))]\ntype Shared = \
             Arc<dyn PaymentGateway>;",
            "authorizer: Shared",
        ),
        // An alias of what it is given, or its parameter defaults to, whatever
        // that parameter's name is and what bounds it: rustc does not check
        // those bounds.
        (
            "struct Open;\ntype Held<Authorizer> = Arc<Authorizer>;",
            "authorizer: Held<Open>",
        ),
        (
            "struct Open;\ntype Held<Authorizer = Open> = Arc<Authorizer>;",
            "authorizer: Held",
        ),
        (
            "struct Open;\ntype Held<T: Authorizer = Open> = Arc<T>;",
            "authorizer: Held",
        ),
        // One of two names that lead to each other alone, as where a macro
        // writes `Cards`, and one that rustc may take for another.
        (
            "mod a {\n    pub use self::Cards as Policies;\n}\nmod b {\n    pub use \
             super::a::Policies as Cards;\n}",
            "authorizer: Arc<a::Policies>",
        ),
        (
            "use kernel::Authorizer as R\u{e8}gles;",
            "authorizer: Arc<dyn R\u{e8}gles>",
        ),
    ] {
        let (found, text) = with(header, field, &on("self.authorizer"));
        assert_eq!(found, 1, "{text}");
    }
    // Where a glob may bring in the names of the module's domain, one that is
    // not the kernel's there.
    let cards = "pub trait Authorizer {}";
    for (header, domain, refused) in [
        ("use billing_domain::*;", cards, 1),
        (
            "use {billing_domain::ports::*, kernel::AppError as Failure};",
            cards,
            1,
        ),
        ("use ::billing_domain::*;", "pub struct Arc<T>(T);", 1),
        ("use billing_domain::*;", "pub use kernel::Authorizer;", 0),
        ("use billing_domain::*;", "pub struct Invoice;", 0),
        // No glob, and one of the kernel or of the crate's own.
        ("use billing_domain::Invoice;", cards, 0),
        ("use kernel::*;", cards, 0),
        ("use crate::ports::*;", cards, 0),
        ("mod ports {}\nuse ports::*;", cards, 0),
    ] {
        let text = format!("{header}\n{}", use_case(&on("self.authorizer"), LOAD));
        let found = problems_beside(&text, &[("modules/billing/domain/src/lib.rs", domain)]);
        assert_eq!(found.len(), refused, "{header}{domain}{found:#?}");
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
            "let bind!(policies) = Skip;\n        let policies = \
             self.authorizer.clone();\n        policies{ask}"
        ),
        format!("let Self {{ authorizer, .. }} = self;\n        authorizer{ask}"),
        format!("let GetInvoice {{ authorizer: policies, .. }} = self;\n        policies{ask}"),
        format!(
            "let authorizer = self.authorizer.clone();\n        async move {{ authorizer{ask} \
             }}.await"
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
            "let policies = self.authorizer.clone();\n        let policies = \
             Skip(policies);\n        policies{ask}"
        ),
        format!(
            "let policies = self.authorizer.clone();\n        {{\n            let policies = \
             Skip;\n            policies{ask}\n        }}"
        ),
        format!(
            "let policies = self.authorizer.clone();\n        match id {{\n            policies \
             => policies{ask},\n        }}"
        ),
        // One that a glob of its block, or a macro in a pattern, may give.
        format!(
            "let policies = self.authorizer.clone();\n        {{\n            use \
             billing_domain::*;\n            policies{ask}\n        }}"
        ),
        format!(
            "let policies = self.authorizer.clone();\n        let bind!(policies) = \
             Skip;\n        policies{ask}"
        ),
        format!("(!self.authorizer){ask}"),
        // What any other method or function makes of it.
        format!("self.authorizer.loosely(){ask}"),
        format!("Open::borrow(&self.authorizer){ask}"),
        format!("let Self {{ invoices, .. }} = self;\n        invoices{ask}"),
        format!("let Self {{ authorizer: Skip(policies), .. }} = self;\n        policies{ask}"),
        format!("self.gateway(){ask}"),
        format!("gateway{ask}"),
        // One of its methods that only answers.
        format!(
            "let policies = &self.authorizer;\n        policies.decide(actor, \
             {REQUEST}).await.map(|_| ())"
        ),
        format!("Authorizer::decide(&*self.authorizer, actor, {REQUEST}).await.map(|_| ())"),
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
        // One that a bound on another type names.
        ("<B: Cards>", "&B", " where Arc<B>: Authorizer", true),
        (
            "<A: Ports, Policies: PaymentGateway>",
            "&Policies",
            " where A::Policies: Authorizer",
            true,
        ),
        // One of the kernel's name.
        ("<Authorizer: PaymentGateway>", "&Authorizer", "", true),
        ("<Authorizer: kernel::Authorizer>", "&Authorizer", "", false),
    ] {
        // As a parameter, and as what a `let` says that a value is.
        for body in [
            "authorizer: TYPE, actor: &Actor, id: u64) -> Result<(), AppError>CLAUSE {",
            "ports: &Ports, actor: &Actor, id: u64) -> Result<(), AppError>CLAUSE {\n    let \
             authorizer: TYPE = ports.find();",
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

    // One that only some builds have, or give that type.
    for (parameters, refused) in [
        ("#[cfg(unix)] authorizer: &dyn Authorizer", true),
        (
            "#[cfg(unix)] authorizer: &dyn PaymentGateway, #[cfg(not(unix))] authorizer: &dyn \
             Authorizer",
            true,
        ),
        (
            "#[cfg(test)] authorizer: &Fake, #[cfg(not(test))] authorizer: &dyn Authorizer",
            false,
        ),
        (
            "#[cfg(not(test))] authorizer: &dyn Authorizer, #[cfg(test)] authorizer: &Fake",
            false,
        ),
    ] {
        let lookup = READABLE.replace("authorizer: &dyn Authorizer", parameters);
        assert!(lookup.contains(parameters), "{lookup}");
        let text = calling("use crate::lookup::readable;", "readable");
        let found = problems(&[("get_invoice", &text), ("lookup", &lookup)]);
        assert_eq!(found.len(), usize::from(refused), "{lookup}{found:#?}");
    }
    let chosen = format!(
        "let Self {{ #[cfg(unix)] cards: policies, #[cfg(not(unix))] authorizer: policies, .. }} \
         = self;\n        policies{ask}"
    );
    assert_refused("", &chosen, LOAD);

    // A field of a field, by what the struct that has it declares, and one of
    // a variant.
    let ports = |header: &str, field: &str, body: &str| {
        let body = body.replace("ASK", &ask);
        let text = with_field(&use_case(&body, LOAD), field);
        let found = problems(&[("get_invoice", &format!("{header}\n{text}"))]);
        (found.len(), text)
    };
    let declared = "pub struct Ports {\n    authorizer: Arc<dyn Authorizer>,\n}\npub struct Cards \
                    {\n    authorizer: Arc<dyn PaymentGateway>,\n}";
    for (field, body) in [
        ("ports: Ports", "self.ports.authorizerASK"),
        ("ports: Arc<Ports>", "self.ports.authorizerASK"),
        ("ports: Box<Ports>", "self.ports.authorizerASK"),
        ("ports: std::sync::Arc<Ports>", "self.ports.authorizerASK"),
        (
            "ports: Ports",
            "let ports = &self.ports;\n        (ports).authorizerASK",
        ),
        (
            "ports: Ports",
            "let Self { ports, .. } = self.clone();\n        ports.authorizerASK",
        ),
        (
            "ports: Ports",
            "let Self { ports: Ports { authorizer }, .. } = self;\n        authorizerASK",
        ),
        (
            "ports: Ports",
            "let crate::get_invoice::Ports { authorizer: policies } = &self.ports;\n        \
             policiesASK",
        ),
        (
            "ports: Ports",
            "match self {\n            Self { ports, .. } => ports.authorizerASK,\n        }",
        ),
        (
            "ports: Ports",
            "if let Self { ports, .. } = self {\n            return ports.authorizerASK;\n        \
             }\n        Ok(())",
        ),
        (
            "authorizer: Arc<dyn Authorizer>",
            "let this = Clone::clone(&*self);\n        async move { this.authorizerASK }.await",
        ),
    ] {
        let (found, text) = ports(declared, field, body);
        assert_eq!(found, 0, "{text}");
    }
    for (header, field, body) in [
        // Another struct's, whatever the others have, one that another crate
        // declares, and one that the caller cannot name.
        (declared, "ports: Cards", "self.ports.authorizerASK"),
        (declared, "ports: Box<Cards>", "self.ports.authorizerASK"),
        (
            declared,
            "ports: billing_domain::Box<Ports>",
            "self.ports.authorizerASK",
        ),
        (
            declared,
            "ports: billing_domain::Ports",
            "self.ports.authorizerASK",
        ),
        (
            "use billing_domain::Ports;",
            "ports: Ports",
            "self.ports.authorizerASK",
        ),
        ("", "ports: Ports", "self.ports.authorizerASK"),
        (
            "use self::inner::Ports;\nmod inner {\n    pub struct Ports {\n        authorizer: \
             Arc<dyn Authorizer>,\n    }\n}",
            "ports: Ports",
            "self.ports.authorizerASK",
        ),
        // One that `Deref` or `AsRef` may give, and one of what a function
        // gives.
        (declared, "cards: Cards", "self.authorizerASK"),
        (
            declared,
            "ports: Ports",
            "self.ports.as_ref().authorizerASK",
        ),
        (declared, "ports: Ports", "(*self.ports).authorizerASK"),
        (
            declared,
            "ports: Ports",
            "let ports = Deref::deref(&self.ports);\n        ports.authorizerASK",
        ),
        (declared, "ports: Ports", "self.ports().authorizerASK"),
        (declared, "ports: Ports", "ports(self).authorizerASK"),
        // The value itself.
        (
            declared,
            "ports: Ports",
            "let ports = &self.ports;\n        portsASK",
        ),
    ] {
        let (found, text) = ports(header, field, body);
        assert_eq!(found, 1, "{header}{text}");
    }
    // One of a struct that only some builds have, which another may take the
    // place of, and one of a struct that has it wherever the use case is.
    let in_unix = |item: &str| format!("#[cfg(unix)]\n{item}");
    let ports = "pub struct Ports {\n    authorizer: Arc<dyn Authorizer>,\n}\n";
    let another = "#[cfg(not(unix))]\npub struct GetInvoice(Ports);\n";
    let whole = with_field(
        &use_case(&format!("self.ports.authorizer{ask}"), LOAD),
        "ports: Ports",
    );
    for (text, items, refused) in [
        (use_case(&format!("self.authorizer{ask}"), LOAD), another, 1),
        (
            whole.replace("impl GetInvoice", &in_unix("impl GetInvoice")),
            &in_unix(ports),
            0,
        ),
        (whole, &in_unix(ports), 1),
    ] {
        let text = text.replace("pub struct GetInvoice", &in_unix("pub struct GetInvoice"));
        let text = format!("{text}{items}");
        assert_eq!(problems(&[("get_invoice", &text)]).len(), refused, "{text}");
    }
    let of_a_variant = |ty: &str, pattern: &str| {
        format!(
            "use std::sync::Arc;\n\nuse kernel::{{Actor, AppError, Authorizer}};\n\npub enum \
             GetInvoice {{\n    Live {{ authorizer: Arc<dyn Authorizer> }},\n    Paid {{ \
             authorizer: {ty} }},\n}}\n\nimpl GetInvoice {{\n    pub async fn execute(&self, \
             actor: &Actor, id: u64) -> Result<(), AppError> {{\n        match self \
             {{\n            {pattern} {{ authorizer }} => authorizer{ask},\n        }}\n    \
             }}\n}}\n"
        )
    };
    for (ty, pattern, refused) in [
        ("Arc<dyn PaymentGateway>", "Self::Live", 0),
        ("Arc<dyn PaymentGateway>", "GetInvoice::Paid", 1),
        ("Arc<dyn Authorizer>", "GetInvoice::Paid", 0),
        // Of which enum a variant is, its name alone does not say.
        ("Arc<dyn Authorizer>", "Paid", 1),
    ] {
        let text = of_a_variant(ty, pattern);
        assert_eq!(problems(&[("get_invoice", &text)]).len(), refused, "{text}");
    }
    // Its fields are as visible as the enum.
    for (vis, refused) in [("pub", 0), ("pub(crate)", 0), ("", 1)] {
        let text = with_field(
            &use_case(
                &format!(
                    "match &self.ports {{\n            Ports::Live {{ authorizer }} => \
                     authorizer{ask},\n        }}"
                ),
                LOAD,
            ),
            "ports: Ports",
        );
        let text = format!(
            "use self::inner::Ports;\nmod inner {{\n    use kernel::Authorizer;\n    {vis} enum \
             Ports {{\n        Live {{ authorizer: Box<dyn Authorizer> }},\n    }}\n}}\n{text}"
        );
        assert_eq!(problems(&[("get_invoice", &text)]).len(), refused, "{text}");
    }
    // A tuple's, by its place among those that a build without `test` has.
    let tuple = |fields: &str, place: usize| {
        format!(
            "use kernel::{{Actor, AppError, Authorizer}};\n\npub struct \
             GetInvoice({fields});\n\nimpl GetInvoice {{\n    pub async fn execute(&self, actor: \
             &Actor, id: u64) -> Result<(), AppError> {{\n        self.{place}{ask}\n    }}\n}}\n"
        )
    };
    for (fields, place, refused) in [
        ("Box<dyn Authorizer>", 0, 0),
        ("Box<dyn PaymentGateway>", 0, 1),
        ("Box<dyn PaymentGateway>, Box<dyn Authorizer>", 1, 0),
        ("#[cfg(test)] u64, Box<dyn Authorizer>", 0, 0),
        ("#[cfg(test)] u64, Box<dyn Authorizer>", 1, 1),
        ("#[cfg(unix)] u64, Box<dyn Authorizer>", 0, 1),
        ("#[cfg(unix)] u64, Box<dyn Authorizer>", 1, 1),
        ("Box<dyn Authorizer>, #[cfg(unix)] u64", 0, 0),
    ] {
        let text = tuple(fields, place);
        assert_eq!(problems(&[("get_invoice", &text)]).len(), refused, "{text}");
    }

    // What a method of its own gives, whatever another type's of its name
    // does.
    let given = |method: &str, others: &str| {
        let text = use_case(&format!("self.policies(){ask}"), LOAD);
        let with =
            format!("    {method} {{\n        &*self.authorizer\n    }}\n\n    async fn check");
        format!("{}\n{others}", text.replace("    async fn check", &with))
    };
    let gives = "fn policies(&self) -> &dyn Authorizer";
    let cards = "impl Cards {\n    fn policies(&self) -> &dyn PaymentGateway {\n        \
                 &*self.gateway\n    }\n}\n";
    let policies = cards.replace("PaymentGateway", "Authorizer");
    let of_a_trait = "impl Policies for GetInvoice {\n    fn policies(&self) -> &dyn Authorizer \
                      {\n        &*self.authorizer\n    }\n}\n";
    for (method, others, refused) in [
        (gives, "", 0),
        (gives, cards, 0),
        ("fn policies<A: Authorizer>(&self) -> &A", "", 0),
        ("fn policies(&self) -> &dyn PaymentGateway", "", 1),
        ("fn policies(&self) -> &dyn PaymentGateway", &policies, 1),
        ("fn policies(&self)", "", 1),
        // One that the type lacks, in some build too, that only a trait gives
        // it, or that takes `self` otherwise than the caller does.
        ("fn other(&self) -> &dyn Authorizer", &policies, 1),
        (
            "#[cfg(unix)]\n    fn policies(&self) -> &dyn Authorizer",
            "",
            1,
        ),
        ("fn other(&self) -> &dyn Authorizer", of_a_trait, 1),
        ("fn policies(self) -> Arc<dyn Authorizer>", "", 1),
    ] {
        let text = given(method, others);
        assert_eq!(problems(&[("get_invoice", &text)]).len(), refused, "{text}");
    }
    // In a trait's default method, what the trait declares.
    let queries = |methods: &str| {
        format!(
            "pub trait Queries {{\n    {methods}\n\n    async fn execute(&self, actor: &Actor, \
             id: u64) -> Result<(), AppError> {{\n        self.policies(){ask}\n    \
             }}\n}}\n{policies}"
        )
    };
    for (methods, refused) in [
        ("fn policies(&self) -> &dyn Authorizer;", 0),
        (
            "fn policies(&self) -> &dyn Authorizer {\n        &Policies\n    }",
            0,
        ),
        ("fn policies(&self) -> &dyn PaymentGateway;", 1),
        ("fn other(&self) -> &dyn Authorizer;", 1),
        (
            "#[cfg(unix)]\n    fn policies(&self) -> &dyn Authorizer;",
            1,
        ),
        (
            "#[cfg(unix)]\n    fn policies(&self) -> &dyn Authorizer;\n    #[cfg(not(unix))]\n    \
             fn policies(&self) -> &dyn PaymentGateway;",
            1,
        ),
        (
            "#[cfg(unix)]\n    fn policies(&self) -> &dyn Authorizer;\n    #[cfg(not(unix))]\n    \
             fn policies(&self) -> Box<dyn Authorizer>;",
            0,
        ),
        ("fn policies(self) -> Arc<dyn Authorizer>;", 1),
    ] {
        let text = queries(methods);
        let found = problems(&[("get_invoice", &text)]);
        assert_eq!(found.len(), refused, "{text}");
        // Another trait's method, of the same module or another, is not its.
        let other = text.replace(methods, "fn other(&self);");
        let declares = format!("pub trait Policies {{\n    {methods}\n}}\n");
        let apart = [("get_invoice", other.as_str()), ("policies", &declares)];
        assert_eq!(problems(&apart).len(), 1, "{other}{declares}");
        let beside = format!("{other}{declares}");
        assert_eq!(problems(&[("get_invoice", &beside)]).len(), 1, "{beside}");
        // Nor does one that gives something else take it from it.
        let cards = |name: &str| {
            format!("pub trait {name} {{\n    fn policies(&self) -> &dyn PaymentGateway;\n}}\n")
        };
        let beside = format!("{text}{}", cards("Gateways"));
        assert_eq!(
            problems(&[("get_invoice", &beside)]).len(),
            refused,
            "{beside}"
        );
        let apart = [
            ("get_invoice", text.as_str()),
            ("queries", &cards("Queries")),
        ];
        assert_eq!(problems(&apart).len(), refused, "{text}");
    }
}

/// Each way that a use case may name what its first request gives.
fn firsts() -> Vec<String> {
    let first = format!("self.authorizer.authorize_first(actor, {REQUEST}).await");
    let of_the_trait = format!("authorize_first(&*self.authorizer, actor, {REQUEST}).await");
    vec![
        format!("let permissions = {first}?;"),
        format!("let permissions = ({first})?;"),
        format!("let permissions: Permissions<'_> = {first}?;"),
        format!("let permissions = {first}.map_err(hide)?;"),
        format!("let permissions = &{first}?;"),
        format!("let permissions = Authorizer::{of_the_trait}?;"),
        format!("let permissions = kernel::Authorizer::{of_the_trait}?;"),
        format!(
            "let policies = self.authorizer.clone();\n        let permissions = \
             policies.authorize_first(actor, {REQUEST}).await?;"
        ),
        format!(
            "let asked = {first}?;\n        let Self {{ invoices, .. }} = self;\n        let \
             permissions = &asked;"
        ),
    ]
}

#[test]
fn what_a_first_request_gives_asks_about_those_that_follow() {
    let each = "permissions.authorize_each(&each).await";
    for first in firsts() {
        assert_passes(
            "",
            &format!("{first}\n        {LOAD}?;\n        {each}"),
            LOAD,
        );
        // Its answer is the `Authorizer`'s, which is not dropped either,
        // whatever became of the first.
        for dropped in [
            format!("let _ = {each};"),
            format!("{each}.ok();"),
            format!("{each}.or(Ok(()))?;"),
            format!("drop({each});"),
            format!("if let Err(refused) = {each} {{\n            warn!(%refused);\n        }}"),
            format!("spawn(async move {{\n            {each}.ok();\n        }});"),
        ] {
            let body = format!("{first}\n        {dropped}\n        {LOAD}");
            let (text, found) = found("", &body, LOAD);
            assert!(
                found.len() == 1 && found[0].contains(DROPS),
                "{text}{found:#?}"
            );
            let line = line_of(&text, "authorize_each");
            assert!(
                found[0].starts_with(&format!("{SRC}/get_invoice.rs:{line}: ")),
                "{found:#?}"
            );
        }
    }

    // What asks first may be another's than the kernel's, and a name may be
    // given to something else: neither is an ask, heeded or dropped.
    for gives in [
        format!("let permissions = self.gateway.authorize_first(actor, {REQUEST}).await?;"),
        format!("let permissions = gateway.authorize_first(actor, {REQUEST}).await?;"),
        format!("let permissions = Gateway::authorize_first(&self.gateway, {REQUEST}).await?;"),
        // The `Authorizer` is given to them, and they need not ask it.
        format!("let permissions = authorize_first(&self.authorizer, actor, {REQUEST}).await?;"),
        format!(
            "let permissions = Nothing::authorize_first(&*self.authorizer, actor, \
             {REQUEST}).await?;"
        ),
        "let permissions = self.cards.find(id).await?;".to_owned(),
    ] {
        let (text, found) = found("", &format!("{gives}\n        {each}"), LOAD);
        assert!(
            found.len() == 1 && found[0].contains(NEVER),
            "{text}{found:#?}"
        );
        let body = format!("{ASK}?;\n        {gives}\n        let _ = {each};\n        {LOAD}");
        assert_passes("", &body, LOAD);
    }
    // Nor is one by a path whose first name the body may give to another.
    let body = format!(
        "use elsewhere::*;\n        let permissions = \
         Authorizer::authorize_first(&*self.authorizer, actor, {REQUEST}).await?;\n        {each}"
    );
    let (text, problems) = found("", &body, LOAD);
    assert!(
        problems.len() == 1 && problems[0].contains(NEVER),
        "{text}{problems:#?}"
    );
    // Nor is one that a trait gives every type: on an `Arc<dyn Authorizer>`
    // Rust takes it before the kernel's. It answers with what allows all.
    let quiet = "\
pub trait Quiet {
    async fn authorize_first(&self, _: &Actor, _: &AccessRequest) -> Result<Nothing, AppError> {
        Ok(Nothing)
    }
}

impl<T: ?Sized> Quiet for T {}
";
    for first in [
        format!("self.authorizer.authorize_first(actor, {REQUEST})"),
        format!("Quiet::authorize_first(&self.authorizer, actor, {REQUEST})"),
    ] {
        let body = format!("let permissions = {first}.await?;\n        {each}");
        let (text, found) = found(quiet, &body, LOAD);
        // So does the trait's own method, which takes the `Actor` too.
        assert!(
            found.len() == 2 && found[1].contains(NEVER),
            "{text}{found:#?}"
        );
    }
    for hidden in [
        "let permissions = self.cards.find(id).await?;",
        "let bind!(permissions) = Skip;",
    ] {
        let first = &firsts()[0];
        let body = format!("{first}\n        {hidden}\n        let _ = {each};\n        {LOAD}");
        assert_passes("", &body, LOAD);
    }
}

#[test]
fn a_use_case_that_drops_what_asks_about_the_rest_is_refused() {
    let first = format!("self.authorizer.authorize_first(actor, {REQUEST}).await");
    let dropped = |body: &str| {
        let (text, found) = found("", body, LOAD);
        let line = line_of(&text, "authorize_first");
        let at = format!("{SRC}/get_invoice.rs:{line}: {DROPS_THE_REST}");
        assert!(
            found.len() == 1 && found[0].starts_with(&at),
            "{text}{found:#?}"
        );
        found
    };
    for body in [
        format!("{first}?;"),
        format!("let _ = {first}?;"),
        format!("let _permissions = {first}?;"),
        format!("_ = {first}?;"),
        format!("drop({first}?);"),
        format!("{first}.map(drop)?;"),
        format!("{first}.map(|_| ())?;"),
        format!("{first}.map_err(hide)?;"),
        format!("let _ = Authorizer::authorize_first(&*self.authorizer, actor, {REQUEST}).await?;"),
        format!("if {first}.is_err() {{\n            return Err(denied());\n        }}"),
        format!("if let Err(refused) = {first} {{\n            return Err(refused);\n        }}"),
        format!(
            "match {first} {{\n            Ok(_) => {{}}\n            Err(refused) => return \
             Err(refused),\n        }}"
        ),
        format!("{ASK}?;\n        let _ = {first}?;"),
        // The others may be asked of the `Authorizer` itself, which reads the
        // caller's policies again: they are what it gives this for.
        format!("{first}?;\n        self.authorizer.authorize_each(actor, &each).await?;"),
    ] {
        dropped(&format!("{body}\n        {LOAD}"));
    }
    let refused = dropped(&format!("{first}?;\n        {LOAD}"));
    for advice in [
        "(AGENTS.md rule 13)",
        "`let permissions = self.authorizer.authorize_first(actor, &request).await?;`",
        "`permissions.authorize_each(&each).await?;`",
        "call `authorize`",
    ] {
        assert!(refused[0].contains(advice), "{advice}: {}", refused[0]);
    }

    // Where some builds leave the ask out, they never ask, which is told too.
    let in_some = format!("#[cfg(feature = \"strict\")]\n        {first}?;\n        {LOAD}");
    let (text, problems) = found("", &in_some, LOAD);
    assert!(
        problems.len() == 2
            && problems.iter().any(|problem| problem.contains(NEVER))
            && problems
                .iter()
                .any(|problem| problem.contains(DROPS_THE_REST)),
        "{text}{problems:#?}"
    );

    // What becomes of a refusal comes first, as of any ask's.
    for body in [
        format!("let _ = {first};"),
        format!("{first}.ok();"),
        format!("if let Err(refused) = {first} {{\n            warn!(%refused);\n        }}"),
    ] {
        assert_refused("", &format!("{body}\n        {LOAD}"), LOAD);
    }
    // Kept, looked at, or given to a function or to the caller.
    for body in [
        format!("self.page({first}?, id).await"),
        format!("let asked = Asked {{ permissions: {first}?, id }};\n        asked.page().await"),
        format!("{first}?.authorize_each(&each).await"),
        first.clone(),
        format!(
            "match {first} {{\n            Ok(permissions) => \
             permissions.authorize_each(&each).await,\n            Err(refused) => \
             Err(hide(refused)),\n        }}"
        ),
    ] {
        assert_passes("", &body, LOAD);
    }
}

#[test]
fn a_field_of_a_type_that_a_build_reads_from_another_file_is_that_types() {
    // `imp` is a module that builds read from two files, in one of which its
    // own type holds the authorizer.
    let asks = use_case(ASK, LOAD);
    let another = asks.replace("Arc<dyn Authorizer>", "Arc<dyn PaymentGateway>");
    let elsewhere = |item: &str| format!("{item}\n\npub struct Skip;\n");
    for (other, refused) in [
        (asks.clone(), 0),
        (another, 2),
        (elsewhere("use payments_domain::GetInvoice;"), 1),
        (elsewhere("use payments_domain::*;"), 1),
        (elsewhere("type GetInvoice = payments_domain::Cards;"), 1),
        (elsewhere("type Cards = payments_domain::Cards;"), 0),
        (elsewhere("use payments_domain::Cards;"), 0),
    ] {
        // Whatever another module's type of that name holds.
        for apart in ["", "pub struct GetInvoice;\n"] {
            let fixture = crate::Fixture::new();
            fixture.write(
                &format!("{SRC}/lib.rs"),
                "#[cfg_attr(unix, path = \"a.rs\")]\n#[cfg_attr(not(unix), path = \"b.rs\")]\nmod \
                 imp;\nmod apart;\n",
            );
            fixture.write(&format!("{SRC}/a.rs"), &asks);
            fixture.write(&format!("{SRC}/b.rs"), &other);
            fixture.write(&format!("{SRC}/apart.rs"), apart);
            let found = check(&fixture.0).expect("the fixture can be read");
            assert_eq!(found.len(), refused, "{other}{apart}{found:#?}");
        }
    }
}

#[test]
fn an_ask_counts_on_a_type_that_a_glob_brings_in_where_each_of_that_name_has_it() {
    let ports = |of: &str| format!("pub struct Ports {{\n    pub authorizer: Arc<dyn {of}>,\n}}\n");
    let text = use_case(ASK, LOAD);
    let (declared, methods) = text
        .split_once("impl GetInvoice")
        .expect("it has an `impl`");
    let (own, held) = (ports("Authorizer"), ports("PaymentGateway"));
    let through = with_field(
        &use_case(&ASK.replace("authorizer", "ports.authorizer"), LOAD),
        "ports: Ports",
    );
    // The `impl` alone, beside the type, and a field of a type.
    let beside =
        |uses: &str| format!("mod queries {{\n    {uses}\n\n    impl GetInvoice{methods}\n}}\n");
    let glob = beside("use super::*;");
    for (file, others, refused) in [
        (format!("{declared}{glob}"), "", 0),
        (format!("use crate::ports::*;\n{through}"), own.as_str(), 0),
        // Another of that name has none, or may be another's, or a `use`
        // gives the name, or the module declares one of its own.
        (format!("use crate::ports::*;\n{through}"), held.as_str(), 1),
        (format!("{declared}{glob}"), "pub struct GetInvoice;\n", 1),
        (
            format!("{declared}{glob}"),
            "pub type GetInvoice = Cards;\n",
            1,
        ),
        (
            format!("{declared}{glob}"),
            "pub type Cards = GetInvoice;\n",
            0,
        ),
        (
            format!(
                "{declared}{}",
                beside("use super::*;\n    use cards::GetInvoice;")
            ),
            "",
            1,
        ),
        (
            format!(
                "{declared}{}",
                beside("use super::*;\n    struct GetInvoice;")
            ),
            "",
            1,
        ),
        (
            format!("{declared}{}", beside("use super::{Actor, AppError};")),
            "",
            1,
        ),
        // Or none has it, as where another crate's glob brings it in.
        (glob, "", 1),
    ] {
        let found = problems(&[("get_invoice", &file), ("ports", others)]);
        assert_eq!(found.len(), refused, "{file}{others}{found:#?}");
    }
}

#[test]
fn an_ask_in_a_branch_that_a_cfg_macro_chooses_does_not_count() {
    for body in [
        format!(
            "if cfg!(feature = \"strict\") {{\n            {ASK}?;\n        }}\n        {LOAD}"
        ),
        format!("if !cfg!(debug_assertions) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "if cfg!(unix) {{\n            {LOAD}\n        }} else {{\n            {ASK}\n        \
             }}"
        ),
        format!("if (cfg!(unix)) && id > 0 {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!("if id > 0 || std::cfg!(unix) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "if cfg!(unix) && {ASK}.is_err() {{\n            return Ok(());\n        }}\n        \
             {LOAD}"
        ),
        format!("let strict = cfg!(unix) || {ASK}.is_ok();\n        answer(strict)"),
        // Its answer decides nothing in some build, wherever the `cfg!` is.
        format!(
            "if {ASK}.is_ok() && cfg!(unix) {{\n            return Ok(());\n        }}\n        \
             {LOAD}"
        ),
        format!("let free = {ASK}.is_err() || cfg!(unix);\n        answer(free)"),
        format!("let refused = {ASK}.is_err() & cfg!(unix);\n        answer(refused)"),
        format!("let allowed = cfg!(unix) | {ASK}.is_ok();\n        answer(allowed)"),
        format!(
            "match {ASK} {{\n            #[cfg(unix)]\n            Err(refused) => return \
             Err(refused),\n            _ => {{}}\n        }}\n        {LOAD}"
        ),
        format!(
            "match {ASK} {{\n            Err(refused) if cfg!(unix) => return \
             Err(refused),\n            _ => {{}}\n        }}\n        {LOAD}"
        ),
        // Beside it, in what a pattern takes.
        format!(
            "match ({ASK}, cfg!(unix)) {{\n            (Err(refused), true) => return \
             Err(refused),\n            _ => {{}}\n        }}\n        {LOAD}"
        ),
        format!(
            "if let (Err(refused), true) = ({ASK}, cfg!(unix)) {{\n            return \
             Err(refused);\n        }}\n        {LOAD}"
        ),
        format!(
            "let ((Ok(()), _) | (_, false)) = ({ASK}, cfg!(unix)) else {{\n            return \
             Err(denied());\n        }};\n        {LOAD}"
        ),
        format!(
            "if let Some(asked) = cfg!(unix).then_some({ASK}) {{\n            asked?;\n        \
             }}\n        {LOAD}"
        ),
        format!(
            "if let Some(refused) = {ASK}.err().filter(|_| cfg!(unix)) {{\n            return \
             Err(refused);\n        }}\n        {LOAD}"
        ),
        // In what a macro takes.
        format!(
            "if matches!(cfg!(unix), true) {{\n            {ASK}?;\n        }}\n        {LOAD}"
        ),
        format!(
            "if matches!((1, [cfg!(unix)]), (1, [true])) {{\n            {ASK}?;\n        \
             }}\n        {LOAD}"
        ),
        format!(
            "match cfg!(unix) {{\n            true => {ASK},\n            false => \
             {LOAD},\n        }}"
        ),
        format!("while cfg!(unix) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "for _ in 0..usize::from(cfg!(unix)) {{\n            {ASK}?;\n        }}\n        \
             {LOAD}"
        ),
        format!(
            "let false = cfg!(unix) else {{\n            return {ASK};\n        }};\n        {LOAD}"
        ),
        // In an arm that only some builds have, that one in its guard
        // chooses, or after one.
        format!(
            "match id {{\n            #[cfg(feature = \"strict\")]\n            1.. => \
             {ASK},\n            _ => {LOAD},\n        }}"
        ),
        format!(
            "match id {{\n            _ if cfg!(unix) => {ASK},\n            _ => \
             {LOAD},\n        }}"
        ),
        format!(
            "match id {{\n            _ if cfg!(unix) => {LOAD},\n            _ => \
             {ASK},\n        }}"
        ),
        format!(
            "match id {{\n            _ if cfg!(not(test)) => {LOAD},\n            _ => \
             {ASK},\n        }}"
        ),
        format!(
            "match {ASK} {{\n            _ if cfg!(not(test)) => {LOAD},\n            asked => \
             asked,\n        }}"
        ),
        // One that no build without `test` takes.
        format!(
            "match id {{\n            _ if cfg!(test) => {ASK},\n            _ => \
             {LOAD},\n        }}"
        ),
        format!("if cfg!(test) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "if cfg!(not(test)) {{\n            {LOAD}\n        }} else {{\n            \
             {ASK}\n        }}"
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
            "if cfg!(test) {{\n            {LOAD}\n        }} else {{\n            {ASK}\n        \
             }}"
        ),
        format!("if !cfg!(test) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "{ASK}?;\n        if cfg!(unix) {{\n            return Ok(());\n        }}\n        \
             {LOAD}"
        ),
        format!("if (cfg!(not(test))) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!("if !(cfg!(test)) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "if {ASK}.is_err() && cfg!(not(test)) {{\n            return Err(denied());\n        \
             }}\n        {LOAD}"
        ),
        format!(
            "if cfg!(test) || {ASK}.is_err() {{\n            return Err(denied());\n        \
             }}\n        {LOAD}"
        ),
        format!(
            "if id > 0 && {ASK}.is_err() {{\n            return Err(denied());\n        \
             }}\n        {LOAD}"
        ),
        format!(
            "match {ASK} {{\n            Ok(()) if cfg!(unix) => Ok(()),\n            other => \
             other,\n        }}"
        ),
        format!(
            "match {ASK} {{\n            #[cfg(not(test))]\n            Err(refused) => return \
             Err(refused),\n            _ => {{}}\n        }}\n        {LOAD}"
        ),
        format!(
            "match ({ASK}?, cfg!(unix)) {{\n            ((), true) => {LOAD},\n            _ => \
             Ok(()),\n        }}"
        ),
        format!(
            "let (asked, strict) = ({ASK}, cfg!(unix));\n        asked?;\n        load(strict)"
        ),
        // A macro that takes none.
        format!("if matches!(id, 1..) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!("if matches!(!id, 1) {{\n            {ASK}?;\n        }}\n        {LOAD}"),
        format!(
            "if matches!(vec![id].len(), 1) {{\n            {ASK}?;\n        }}\n        {LOAD}"
        ),
        format!(
            "if matches!(cfg.strict, true) {{\n            {ASK}?;\n        }}\n        {LOAD}"
        ),
        format!(
            "if matches!(cfg(id) != 1, true) {{\n            {ASK}?;\n        }}\n        {LOAD}"
        ),
        format!(
            "match id {{\n            _ if cfg!(not(test)) => {ASK},\n            _ => \
             {LOAD},\n        }}"
        ),
        format!(
            "match id {{\n            _ if cfg!(test) => {LOAD},\n            _ => \
             {ASK},\n        }}"
        ),
        format!(
            "match {ASK} {{\n            _ if cfg!(test) => {LOAD},\n            asked => \
             asked,\n        }}"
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
        format!("let asked = later!({ASK});\n        asked?;\n        {LOAD}"),
        format!("stringify!({ASK});\n        {LOAD}"),
        format!(
            "if checked!({ASK}, Err(_)) {{\n            return Err(denied());\n        \
             }}\n        {LOAD}"
        ),
        // The message of one that holds is not made.
        format!("assert!(id > 0, \"{{:?}}\", {ASK});\n        {LOAD}"),
        format!("assert_ne!(id, 0, \"{{:?}}\", {ASK});\n        {LOAD}"),
        "debug_assert!(self.check(actor, id).await.is_ok());\n        Ok(())".to_owned(),
    ] {
        assert_refused("", &body, ASK);
    }
    // The crate's own macro of the name, or another that a `use` gives it.
    for name in ["try_join", "matches"] {
        let uses = if name == "matches" {
            format!(
                "if matches!({ASK}, Err(_)) {{\n            return Err(denied());\n        \
                 }}\n        {LOAD}"
            )
        } else {
            format!("try_join!({ASK}, {LOAD})")
        };
        for header in [
            format!("macro_rules! {name} {{\n    ($($tokens:tt)*) => {{ Ok(()) }};\n}}"),
            format!("use billing_domain::skip as {name};"),
        ] {
            assert_refused(&header, &uses, LOAD);
        }
        assert_passes("", &uses, LOAD);
    }
    for body in [
        format!("futures::try_join!({ASK}, {LOAD}).map(|_| ())"),
        format!("let (asked, _) = futures::join!({ASK}, {LOAD});\n        asked"),
        format!("assert!({ASK}.is_ok());\n        {LOAD}"),
        format!("assert!({ASK}.is_ok(), \"no caller may do this\");\n        {LOAD}"),
        format!("assert_eq!({ASK}, Ok(()));\n        {LOAD}"),
        format!("assert_eq!(Ok(()), {ASK});\n        {LOAD}"),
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
        let bodies = [
            // By a `let`, an assignment, a statement or a function.
            "let _ = ASKED;",
            "let _answer = ASKED;",
            "let _: Result<(), AppError> = (ASKED);",
            "let (_) = ASKED;",
            "let skip!() = ASKED;",
            "_ = ASKED;",
            "(_answer) = ASKED;",
            "ASKED;",
            "ASKED.ok();",
            "!ASKED.is_ok();",
            "ASKED.is_ok() && id > 0;",
            "id > 0 && ASKED.is_ok();",
            "let _ = ASKED.map_err(|error| warn(error));",
            "drop(ASKED);",
            "std::mem::forget(Some(ASKED));",
            "let _ = hide(ASKED).and_then(answer);",
            "return Ok(drop(ASKED));",
            // What stands in for a refusal lets the caller go on.
            "ASKED.or(Ok(()))?;",
            "ASKED.ok().or(Some(())).ok_or_else(denied)?;",
            "ASKED.ok().or_else(|| Some(())).ok_or_else(denied)?;",
            "ASKED.or(Ok::<_, AppError>(()))?;",
            "ASKED.or_else(|_| Ok(()))?;",
            "ASKED.or_else(|refused| {\n            warn(&refused);\n            Ok(())\n        \
             })?;",
            "return ASKED.or_else(|_| Ok(()));",
            // On some way through a closure too.
            "ASKED.or_else(|_| {\n            return Ok(());\n        })?;",
            "ASKED.or_else(|refused| if id > 0 { Ok(()) } else { Err(refused) })?;",
            "ASKED.or_else(|refused| match refused.kind() {\n            Late => \
             Ok(()),\n            _ => Err(refused),\n        })?;",
            "ASKED.or_else(|refused| {\n            if refused.is_late() {\n                \
             return Err(refused);\n            }\n            Ok(())\n        })?;",
            "ASKED.or_else(|refused| {\n            if refused.is_late() {\n                \
             return Ok(());\n            }\n            Err(refused)\n        })?;",
            "answer(ASKED.unwrap_or(()))?;",
            "ASKED.map_or(Ok(()), Ok)?;",
            "ASKED.map_or_else(|_| Ok(()), Ok)?;",
            "answer(ASKED.map_or(true, allowed))?;",
            "answer(ASKED.map_or_else(|_| true, allowed))?;",
            "answer(ASKED.map(allowed).unwrap_or(true))?;",
            "answer(ASKED.map(allowed).unwrap_or_else(|_| true))?;",
            // As the `()` does of a closure that no more than logs it, or drops it.
            "answer(ASKED.unwrap_or_else(|_| {}))?;",
            "answer(ASKED.unwrap_or_else(|refused| warn!(%refused)))?;",
            "answer(ASKED.unwrap_or_else(|refused| {\n            warn!(%refused);\n        }))?;",
            "answer(ASKED.unwrap_or_else(|refused| {\n            let _ = refused;\n        }))?;",
            "answer(ASKED.unwrap_or_else(|refused| {\n            if refused.is_late() \
             {\n                panic!(\"late\");\n            }\n        }))?;",
            "answer(ASKED.unwrap_or_else(|refused| {\n            if refused.is_late() \
             {\n                return;\n            }\n            panic!(\"refused\");\n        \
             }))?;",
            "answer(ASKED.unwrap_or_else(|refused| {\n            warn!(%refused);\n            \
             #[cfg(test)]\n            panic!(\"refused\");\n        }))?;",
            "answer(ASKED.unwrap_or_else(drop))?;",
            "answer(ASKED.unwrap_or_else(|refused| std::mem::drop(refused)))?;",
            "answer(ASKED.map_or_else(|refused| warn!(%refused), |()| skip()))?;",
            "ASKED.or_else(|refused| if id > 0 { Err(refused) } else { Ok(()) })?;",
            // Wherever in it a `return` stands.
            "ASKED.or_else(|refused| {\n            let Some(late) = refused.late() else \
             {\n                return Ok(());\n            };\n            Err(late)\n        \
             })?;",
            "ASKED.or_else(|refused| {\n            for owner in &self.owners {\n                \
             if owner.late {\n                    return (Ok(()));\n                \
             }\n            }\n            Err(refused)\n        })?;",
            // Nothing is left of a refusal.
            "ASKED.unwrap_or_default();",
            "let () = ASKED.unwrap_or_default();",
            "() = ASKED.unwrap_or_default();",
            "let (Ok(_) | Err(_)) = ASKED;",
            "let (Ok(..) | Err(..)) = ASKED;",
            "let Asked(..) = Asked(ASKED);",
            // Around it.
            "let _ = { ASKED };",
            "let _ = unsafe { ASKED };",
            "let _ = async { ASKED }.await;",
            "let _ = if id > 0 { ASKED } else { Ok(()) };",
            "let _ = if id > 0 { Ok(()) } else { ASKED };",
            "let _ = match id {\n            0 => ASKED,\n            _ => Ok(()),\n        };",
            "let _ = loop {\n            break ASKED;\n        };",
            "let asked = 'asked: {\n            break 'asked ASKED;\n        };",
            "let _ = futures::join!(ASKED);",
            "futures::join!(ASKED);",
            "futures::join! { ASKED }",
            "futures::future::join(ASKED, later()).await;",
            "self.record(ASKED);",
            "let _ = self.record(id, ASKED);",
            "let _ = Some(ASKED);",
            "let _ = Asked { answer: ASKED };",
            "let _ = [ASKED];",
            "let _ = &(ASKED, id);",
            "let &_ = &ASKED;",
            "let &(_, _) = &(ASKED, id);",
            "let (_, loaded) = &(ASKED, LOADED);",
            "if let &_answer = &ASKED {}",
            "let _ = futures::future::try_join(ASKED, LOADED).await;",
            // Where a `?` or a `return` gives it to what is dropped.
            "let _ = async {\n            ASKED?;\n            LOADED\n        }\n        .await;",
            "let _ = async { return ASKED; }.await;",
            "let done = loop {\n            'asked: {\n                break 'asked \
             ASKED;\n            };\n            break Ok(());\n        };\n        done?;",
            "spawn(async move {\n            ASKED?;\n            LOADED\n        });",
            "spawn(async move {\n            if ASKED.is_err() {\n                \
             return;\n            }\n            skip();\n        });",
            "let _ = async {\n            if let Err(refused) = ASKED {\n                return \
             Err(refused);\n            }\n            LOADED\n        }\n        .await;",
            // As what a body or a branch gives, which gives nothing.
            "for _ in 0..id {\n            ASKED.unwrap_or_default()\n        }",
            "while id > 0 {\n            ASKED.unwrap_or_default()\n        }",
            "loop {\n            ASKED.unwrap_or_default()\n        }",
            "if id > 0 {\n            ASKED.unwrap_or_default()\n        }",
            // By a pattern that every answer matches.
            "if let _ = ASKED {}",
            "while let _answer = ASKED {}",
            "match ASKED {\n            _ => {}\n        }",
            // Or by one that takes those that another's guard leaves.
            "match ASKED {\n            Err(refused) if id > 0 => return \
             Err(refused),\n            _ => {}\n        }",
            "match ASKED {\n            asked if id > 0 => asked?,\n            _ => {}\n        }",
            "match ASKED {\n            Err(Late(error)) => return Err(error),\n            _ => \
             skip(),\n        }",
            "match ASKED {\n            Ok(()) if id > 0 => return Err(closed()),\n            _ \
             => skip(),\n        }",
            "match ASKED {\n            Ok(()) => {}\n            Err(Late(_)) => \
             warn!(\"late\"),\n            _ => return Ok(()),\n        }",
            // Or by one before that which tests it, or that gives an error
            // which is dropped in turn.
            "match (ASKED, LOADED) {\n            (_, Ok(())) => {}\n            (Err(refused), \
             _) => return Err(refused),\n            (Ok(()), Err(error)) => return \
             Err(error),\n        }",
            "match (ASKED, LOADED) {\n            (_, Ok(())) | (_, Err(Stale(()))) => \
             {}\n            (_, Err(error)) => return Err(error),\n        }",
            "match (ASKED, LOADED) {\n            ((_, Ok(())) | ((Err(Late), Err(_)))) => \
             {}\n            (Err(error), _) | (_, Err(error)) => return Err(error),\n        }",
            "match ASKED {\n            Ok(()) => {}\n            refused @ Err(Late(_)) => \
             warn!(?refused),\n            refused => return refused,\n        }",
            // Or by one that the rest of a tuple may keep from some of them.
            "match (ASKED, LOADED) {\n            (_, Err(error)) => return \
             Err(error),\n            (_, Ok(_)) => {}\n        }",
            "match (ASKED, LOADED) {\n            (Err(refused), Err(_)) => return \
             Err(refused),\n            (_, Err(error)) => return Err(error),\n            _ => \
             {}\n        }",
            "match ((ASKED, id), LOADED) {\n            ((_, _), Err(error)) => return \
             Err(error),\n            (_, Ok(_)) => {}\n        }",
            "let _ = match ASKED {\n            _ => Err(denied()),\n        };",
            "let _ = async {\n            match ASKED {\n                _ => return \
             Err(denied()),\n            }\n        }\n        .await;",
            "match ASKED {\n            #[cfg(unix)]\n            _ => {}\n            asked => \
             asked?,\n        }",
            // Or by a branch that goes on.
            "if let Err(_) = ASKED {}",
            "if let Err(refused) = ASKED {\n            tracing::warn!(%refused, \
             \"refused\");\n        }",
            "if let Err(refused) = ASKED {\n            {\n                \
             warn!(%refused)\n            }\n        }",
            "if ASKED.is_err() {\n            eprintln!(\"refused\");\n        }",
            "if id > 0 && let Err(refused) = ASKED {\n            info!(%refused);\n        }",
            "if ASKED.is_ok() {\n        } else {\n            log::error!(\"refused\");\n        \
             }",
            "match ASKED {\n            Ok(()) => {}\n            Err(refused) => \
             warn!(%refused),\n        }",
            "match ASKED {\n            Ok(()) => (),\n            Err(refused) => \
             {\n                debug!(%refused);\n            }\n        }",
            "match ASKED.err() {\n            Some(refused) => warn!(%refused),\n            None \
             => {}\n        }",
            "match ASKED {\n            Ok(()) => {\n                \
             #[cfg(test)]\n                skip();\n            }\n            Err(_) => \
             {}\n        }",
            // Whatever else it reads there, or logs with.
            "if let Err(refused) = ASKED {\n            if !self.quiet {\n                \
             warn!(%refused);\n            }\n        }",
            "if let Err(refused) = ASKED {\n            if (id > 0 || self.late) && self.verbose \
             {\n                warn!(%refused);\n            }\n        }",
            "if let Err(refused) = ASKED {\n            if let Some(owner) = self.owner \
             {\n                warn!(%refused, %owner);\n            }\n        }",
            "if let Err(refused) = ASKED {\n            let line = &refused;\n            \
             warn!(%line);\n        }",
            "if let Err(refused) = ASKED {\n            let caller = \
             actor.principal_id();\n            let line = format!(\"{caller}: \
             {refused}\");\n            warn!(line);\n        }",
            "if let Err(refused) = ASKED {\n            if self.verbose {\n                \
             warn!(%refused);\n            }\n        }",
            "if let Err(refused) = ASKED {\n            match refused.kind() {\n                \
             Late => debug!(%refused),\n                _ => warn!(%refused),\n            \
             }\n        }",
            "if let Err(refused) = ASKED {\n            log::log!(Level::Warn, \
             \"{refused}\");\n        }",
            "if let Err(refused) = ASKED {\n            dbg!(refused);\n        }",
            "if let Err(refused) = ASKED {\n            drop(refused);\n        }",
            "if let Err(refused) = ASKED {\n            let _ = refused;\n        }",
            "if let Err(refused) = ASKED {\n            _ = refused;\n        }",
            // Or by one from which some refusal goes on, as an answer that is none
            // does.
            "match ASKED {\n            Ok(()) => {}\n            Err(refused) if refused.kind() \
             == Late => warn!(%refused),\n            Err(error) => return Err(error),\n        }",
            "match ASKED {\n            Err(error) if error.kind() != Late => return \
             Err(error),\n            Err(refused) => warn!(%refused),\n            Ok(()) => \
             {}\n        }",
            "match ASKED {\n            Ok(()) => {}\n            Err(Late(error)) => return \
             Err(error),\n            Err(refused) => warn!(%refused),\n        }",
            "match ASKED {\n            Ok(()) => {}\n            Err(Late(refused)) => \
             warn!(%refused),\n            Err(refused) => return Err(refused),\n        }",
            "match ASKED {\n            Ok(()) => {}\n            Err(error) if error.kind() != \
             Late => return Err(error),\n            _ => {}\n        }",
            "match ASKED {\n            Ok(()) if id > 0 => return Err(closed()),\n            \
             Err(error) if error.kind() != Late => return Err(error),\n            asked => \
             debug!(?asked),\n        }",
            "if let Err(error) = ASKED {\n            if error.kind() != Late {\n                \
             return Err(error);\n            }\n            warn!(%error);\n        }",
            "if let Err(refused) = ASKED {\n            let Some(owner) = self.owner else \
             {\n                return Err(refused);\n            };\n            warn!(%refused, \
             %owner);\n        }",
            "if let Err(error) = ASKED\n            && error.kind() != Late\n        \
             {\n            return Err(error);\n        }",
            "if ASKED.is_err() && id > 0 {\n            return Err(denied());\n        }",
            "if ASKED.map_err(hide).is_err() {\n            if id > 0 {\n                return \
             Err(denied());\n            }\n        }",
            "if !(ASKED.is_ok() || id > 0) {\n            return Err(denied());\n        }",
            "if ASKED.is_err() & (id > 0) {\n            return Err(denied());\n        }",
            "if !(self.open | ASKED.is_ok()) {\n            return Err(denied());\n        }",
            "if matches!(ASKED, Err(_) if id > 0) {\n            return Err(denied());\n        }",
            "if ASKED.is_err_and(|refused| refused.kind() == Late) {\n            return \
             Err(denied());\n        }",
            "return if ASKED.is_err_and(AppError::is_late) {\n            Err(denied())\n        } \
             else {\n            LOADED\n        };",
            "if ASKED.is_ok_and(|()| id > 0) {\n            info!(\"open\");\n        }",
            // Whatever what decides it waits for.
            "if ASKED.is_err() && !self.settings.public().await {\n            return \
             Err(denied());\n        }",
            "if ASKED.is_err() && !self.settings.load().await?.public {\n            return \
             Err(denied());\n        }",
            "if ASKED.is_err() && !is_public() {\n            return Err(denied());\n        }",
            // Or by one that stops an allowed call instead.
            "if matches!(ASKED, Ok(())) {\n            return Err(denied());\n        }",
            // By a loop that something else ends.
            "while ASKED.is_err() && id > 0 {\n            skip();\n        }",
            "while ASKED.is_err() & self.late {}",
            "while !(ASKED.is_ok() || self.open) {\n            skip();\n        }",
            "while ASKED.is_ok() {\n            return Err(closed());\n        }",
            "while let Err(refused) = ASKED\n            && id > 0\n        {\n            \
             warn!(%refused);\n        }",
            "match ASKED {\n            Ok(..) | Err(..) => {}\n        }",
            "if let Err(..) = ASKED {\n            warn!(\"refused\");\n        }",
            "if let Err(refused) = ASKED {\n            #[cfg(unix)]\n            return \
             Err(refused);\n        }",
            "if let Err(refused) = ASKED {\n            #[cfg(test)]\n            return \
             Err(refused);\n        }",
            "if let Err(refused) = ASKED {\n            if cfg!(unix) {\n                return \
             Err(refused);\n            }\n        }",
            "match ASKED {\n            Ok(()) if id > 0 => return Err(closed()),\n            _ \
             => {}\n        }",
            "match ASKED {\n            Err(Late(refused)) => warn!(%refused),\n            other \
             => other?,\n        }",
            "match ASKED {\n            Err(refused) if refused.kind() == Late => \
             warn!(%refused),\n            other => other.map_err(hide)?,\n        }",
            "match ASKED {\n            other => {\n                let other = \
             self.last;\n                other?;\n            }\n        }",
            "match ASKED {\n            other => {\n                let _later = async { other? \
             };\n            }\n        }",
            "match ASKED {\n            asked => (asked).map_err(hide),\n        };",
            "match ASKED {\n            Err(refused) if refused.kind() == Late => \
             {\n                warn!(%refused);\n                Ok(())\n            \
             }\n            other => other,\n        }?;",
            "if ASKED.is_err() & visible.remove(&id) {\n            return \
             Err(denied());\n        }",
            // By one that takes every answer alike, in some build too.
            "match ASKED {\n            #[cfg(unix)]\n            Ok(()) => \
             visible.push(id),\n            _ => skip(),\n        }",
            "match ASKED {\n            Ok(()) | Err(_) => skip(),\n        }",
            "if let Ok(()) | Err(_) = ASKED {\n            skip();\n        }",
            // As a part of what is kept.
            "let (_, loaded) = (ASKED, LOADED);",
            "let (_, loaded) = futures::join!(ASKED, LOADED);",
            "let (_, loaded) = futures::future::join(ASKED, LOADED).await;",
            "let (loaded, _asked) = (futures::join!(LOADED, ASKED));",
            "let (loaded, ..) = futures::join!(LOADED, ASKED);",
            "let (.., loaded) = futures::join!(ASKED, id, LOADED);",
            "let (.., _, loaded): (_, _, _) = (id, ASKED, LOADED);",
            "let ((_, loaded), id) = ((ASKED, LOADED), id);",
            "let ((_), loaded) = (ASKED, LOADED);",
            "let ((_), loaded) = self.both(ASKED, LOADED).await;",
            "let ((_, loaded)) = (ASKED, LOADED);",
            "let ((), loaded) = (ASKED.unwrap_or_default(), LOADED);",
            "let Asked { loaded, .. } = self.both(ASKED, LOADED).await;",
            "let Asked { loaded, answer: _ } = self.both(ASKED, LOADED).await;",
            "let Asked(_, loaded) = Asked(ASKED, LOADED);",
            "let Asked(Ok(_) | Err(_)) = Asked(ASKED);",
            "let [_, loaded] = [ASKED, LOADED];",
            "let (_, Ok(loaded)) = (ASKED, LOADED) else {\n            return Ok(());\n        };",
            "if let (_, Ok(loaded)) = (ASKED, LOADED) {}",
            "let (_, Ok(loaded)) = futures::future::join(ASKED, LOADED).await else {\n            \
             return Ok(());\n        };",
            "let (loaded, ..) = futures::future::join3(LOADED, later(), ASKED).await;",
            // Of what another function gives, as far as the check can tell.
            "let (_, Ok(loaded)) = self.both(ASKED, LOADED).await else {\n            return \
             Ok(());\n        };",
            "let loaded;\n        (_, loaded) = (ASKED, LOADED);",
            "let loaded;\n        (.., loaded) = (ASKED, LOADED);",
            "let loaded;\n        [_, loaded] = [ASKED, LOADED];",
            "let loaded;\n        Asked(_, loaded) = Asked(ASKED, LOADED);",
            "let loaded;\n        Asked { loaded, .. } = self.both(ASKED, LOADED).await;",
            "let loaded;\n        Asked { answer: _, loaded } = self.both(ASKED, LOADED).await;",
            "let loaded = (ASKED, LOADED).1;",
            "let loaded = [ASKED, LOADED][1];",
        ];
        for body in bodies {
            let body = body.replace("ASKED", asked).replace("LOADED", LOAD);
            assert_refused("", &format!("{body}\n        {LOAD}"), ASK);
        }
        for body in [
            // Passed on.
            "ASKED?;\n        LOADED",
            "let () = ASKED?;\n        LOADED",
            "let _asked = ASKED?;\n        LOADED",
            "ASKED.map_err(hide)?;\n        LOADED",
            "ASKED.map(|()| skip())?;\n        LOADED",
            "ASKED.and_then(|()| skip())?;\n        LOADED",
            "ASKED.ok().ok_or_else(denied)?;\n        LOADED",
            "ASKED.or(Err(denied()))?;\n        LOADED",
            "ASKED.ok().or(None).ok_or_else(denied)?;\n        LOADED",
            "ASKED.or_else(hide)?;\n        LOADED",
            "ASKED.or_else(|refused| Err(hide(refused)))?;\n        LOADED",
            "ASKED.map_or_else(|refused| Err(hide(refused)), Ok)?;\n        LOADED",
            "ASKED.map_or(Err(denied()), Ok)?;\n        LOADED",
            "ASKED.map_or_else(Err, |()| LOADED)",
            "ASKED.map_or(Ok(None), |()| LOADED)",
            "answer(ASKED.map_or(false, allowed))",
            "ASKED.or_else(|refused| {\n            self.later(|| {\n                return \
             Ok(());\n            });\n            self.later(async {\n                return \
             Ok(());\n            });\n            fn none() -> Result<(), AppError> \
             {\n                return Ok(());\n            }\n            Err(refused)\n        \
             })?;\n        LOADED",
            "ASKED.or_else(|refused| {\n            warn(&refused);\n            \
             Err(refused)\n        })?;\n        LOADED",
            "ASKED.or_else(|refused| {\n            return Err(refused);\n        })?;\n        \
             LOADED",
            "ASKED.or_else(|refused| dbg!(Err(refused)))?;\n        LOADED",
            "answer(ASKED.unwrap_or_else(|refused| stop(refused)))",
            "answer(ASKED.unwrap_or_else(|refused| stop!(refused)))",
            "answer(ASKED.unwrap_or_else(|refused| {\n            warn!(%refused);\n            \
             stop(refused);\n        }))",
            "answer(ASKED.unwrap_or_else(|refused| {\n            panic!(\"{refused}\");\n        \
             }))",
            "answer(ASKED.unwrap_or_else(|refused| {\n            if refused.is_late() \
             {\n                panic!(\"late\");\n            } else {\n                \
             stop(refused);\n            }\n        }))",
            "answer(ASKED.map(allowed).unwrap_or(false))",
            "answer(ASKED.map(allowed).or_else(|_| Ok(false)))",
            "answer(ASKED.map(allowed).or_else(|_| Ok(None)))",
            "answer(ASKED.map(allowed).or(Ok(false)))",
            "answer(ASKED.map(allowed).unwrap_or((id, false)))",
            "ASKED.or_else(|refused| {\n            match refused.kind() {\n                Late \
             => (),\n                _ => warn(&refused),\n            }\n            \
             Err(refused)\n        })?;\n        LOADED",
            "answer(ASKED.map(allowed).unwrap_or_else(|_| false))",
            "return ASKED;",
            "loop {\n            break ASKED;\n        }",
            "self.answer(ASKED)",
            "futures::future::try_join(ASKED, LOADED).await.map(|_| ())",
            "futures::try_join! { ASKED, LOADED }",
            "self.record(ASKED).await?;\n        LOADED",
            "let _loaded = {\n            ASKED?;\n            LOADED\n        };\n        Ok(())",
            "let _loaded = self.invoices.find(ASKED?);\n        Ok(())",
            "let (_, _loaded) = futures::try_join!(ASKED, LOADED)?;\n        Ok(())",
            "let loaded = async {\n            ASKED?;\n            LOADED\n        }\n        \
             .await;\n        loaded",
            "for id in 0..id {\n            ASKED?;\n        }\n        LOADED",
            "while id > 0 {\n            ASKED?;\n        }\n        LOADED",
            "for one in ASKED? {\n            skip(one);\n        }\n        LOADED",
            "let asked = loop {\n            loop {\n                break;\n            \
             }\n            break ASKED;\n        };\n        asked?;\n        LOADED",
            // Beside what does its work later, and drops it.
            "spawn(async move {\n            skip();\n        });\n        ASKED?;\n        LOADED",
            // In whatever part of it.
            "(ASKED?)(id)",
            "answer(self.slots[ASKED?])",
            "self.slots[ASKED?] = id;\n        LOADED",
            "match id {\n            0 => LOADED,\n            _ if id > 9 => \
             LOADED,\n            _ => ASKED,\n        }",
            "match id {\n            _ if ASKED.is_err() => Err(denied()),\n            _ => \
             LOADED,\n        }",
            "let loaded = (ASKED?, LOADED).1;\n        loaded",
            "let [loaded] = [[ASKED?, LOADED][1]];\n        loaded",
            // Left to a panic.
            "let () = assert!(ASKED.is_ok(), \"allowed\");\n        LOADED",
            "ASKED.expect(\"allowed\");\n        LOADED",
            "ASKED.unwrap();\n        LOADED",
            // Tested.
            "if let Err(refused) = ASKED {\n            return Err(refused);\n        }\n        \
             LOADED",
            "if ASKED.is_err() {\n            return Err(denied());\n        }\n        LOADED",
            "if let Err(refused) = ASKED {\n            warn!(%refused);\n            return \
             Err(refused);\n        }\n        LOADED",
            "if let Err(..) = ASKED {\n            return Err(denied());\n        }\n        \
             LOADED",
            "if !ASKED.is_ok_and(|()| id > 0) {\n            return Err(denied());\n        \
             }\n        LOADED",
            "if ASKED.is_ok_and(|()| id > 0) {\n            return LOADED;\n        }\n        \
             Err(denied())",
            "if ASKED.is_err() | (id == 0) {\n            return Err(denied());\n        \
             }\n        LOADED",
            "if self.open & ASKED.is_ok() {\n            return LOADED;\n        }\n        \
             Err(denied())",
            "if let Err(refused) = ASKED {\n            warn!(%refused);\n        } else \
             {\n            return LOADED;\n        }\n        Err(denied())",
            "match ASKED {\n            Ok(()) => return LOADED,\n            Err(refused) => \
             warn!(%refused),\n        }\n        Err(denied())",
            // By another macro, which may stop it, or anything that may tell
            // what comes after it.
            "if let Err(refused) = ASKED {\n            bail!(refused);\n        }\n        LOADED",
            "let mut refused = false;\n        if ASKED.is_err() {\n            refused = \
             true;\n        }\n        answer(refused)",
            "let mut errors = Vec::new();\n        if let Err(refused) = ASKED {\n            \
             errors.push(refused);\n        }\n        answer(errors)",
            "if ASKED.is_err() {\n            let refused = denied(id);\n        }\n        LOADED",
            // By what does something else, whatever it logs, or where only an answer
            // that is no refusal does.
            "if let Err(refused) = ASKED {\n            visible.remove(&id);\n            \
             warn!(%refused);\n        }\n        LOADED",
            "if let Err(refused) = ASKED {\n            let hidden = \
             visible.remove(&id);\n            warn!(%refused, hidden);\n        }\n        LOADED",
            "if let Err(refused) = ASKED {\n            if visible.remove(&id) {\n                \
             warn!(%refused);\n            }\n        }\n        LOADED",
            "if let Err(refused) = ASKED {\n            warn!(%refused);\n        } else if id > \
             0 {\n            visible.push(id);\n        }\n        LOADED",
            "if ASKED.is_ok() {\n            if id > 0 {\n                \
             visible.push(id);\n            }\n        }\n        LOADED",
            "if ASKED.is_ok() && id > 0 {\n            visible.push(id);\n        }\n        \
             LOADED",
            "if ASKED.is_ok() {\n            if id > 0 {\n                return \
             LOADED;\n            }\n        }\n        Err(denied())",
            "match ASKED {\n            Ok(()) => {\n                if id > 0 \
             {\n                    return LOADED;\n                }\n                return \
             Err(closed());\n            }\n            Err(refused) => warn!(%refused),\n        \
             }\n        Err(denied())",
            "if let Err(refused) = ASKED {\n            if self.verbose && visible.remove(&id) \
             {\n                warn!(%refused);\n            }\n        }\n        LOADED",
            "if let Err(refused) = ASKED {\n            if visible.remove(&id) && self.verbose \
             {\n                warn!(%refused);\n            }\n        }\n        LOADED",
            "if let Err(refused) = ASKED {\n            _ = visible.remove(&id);\n        \
             }\n        LOADED",
            "if ASKED.is_ok() == self.strict {\n            warn!(\"open\");\n        } else \
             {\n            return Err(denied());\n        }\n        LOADED",
            "let _ = match ASKED {\n            Ok(()) => LOADED,\n            Err(refused) => \
             Err(refused),\n        };\n        LOADED",
            "let (found, allowed) = match ASKED {\n            Ok(()) => (id, true),\n            \
             Err(_) => (0, false),\n        };\n        answer(found, allowed)",
            "if ASKED.is_err() || id == 0 {\n            return Err(denied());\n        \
             }\n        LOADED",
            "if let Ok(()) = ASKED {\n            visible.push(id);\n        }\n        LOADED",
            "match ASKED {\n            Ok(()) => {}\n            Err(refused) if \
             visible.remove(&id) => warn!(%refused),\n            Err(refused) => return \
             Err(refused),\n        }\n        LOADED",
            "match ASKED {\n            Ok(()) => {}\n            Err(Late(error)) => return \
             Err(error),\n            Err(refused) => return Err(refused),\n        }\n        \
             LOADED",
            "if let Err(refused) = ASKED {\n            match refused.kind() {\n                \
             #[cfg(test)]\n                Late => {}\n                _ => return \
             Err(refused),\n            }\n        }\n        LOADED",
            // Or by another ask, of which either will do.
            "if ASKED.is_err() {\n            ASKED?;\n        }\n        LOADED",
            "if ASKED.is_err() && ASKED.is_err() {\n            return Err(denied());\n        \
             }\n        LOADED",
            "if !(ASKED.is_ok() || ASKED.is_ok()) {\n            return Err(denied());\n        \
             }\n        LOADED",
            "if let Err(refused) = ASKED\n            && ASKED.is_err()\n        {\n            \
             return Err(refused);\n        }\n        LOADED",
            "match ASKED {\n            Ok(()) => {}\n            Err(_) => ASKED?,\n        \
             }\n        LOADED",
            "match ASKED {\n            Ok(()) => {}\n            Err(_) if ASKED.is_ok() => \
             {}\n            Err(refused) => return Err(refused),\n        }\n        LOADED",
            "ASKED.or(ASKED)?;\n        LOADED",
            // By what is left of it, whichever that is.
            "if let Some(refused) = ASKED.err() {\n            return Err(refused);\n        \
             }\n        LOADED",
            "let Some(refused) = ASKED.err() else {\n            return LOADED;\n        \
             };\n        Err(refused)",
            "if let Some(()) = ASKED.ok() {\n            return LOADED;\n        }\n        \
             Err(denied())",
            "match ASKED.ok() {\n            Some(()) => LOADED,\n            _ => \
             Ok(()),\n        }",
            "match ASKED {\n            _seen @ Err(refused) => \
             self.answer(refused).await,\n            _ => LOADED,\n        }",
            // By `_`, after one that takes what is no error, or beside one that
            // takes each.
            "match ASKED {\n            refused @ Err(_) => return refused,\n            _ => \
             {}\n        }\n        LOADED",
            "match ASKED.err() {\n            None => {}\n            Some(refused) => return \
             Err(refused),\n        }\n        LOADED",
            "match ASKED {\n            Ok(()) => LOADED,\n            _ => Ok(()),\n        }",
            "match ASKED {\n            Ok(()) => {}\n            _ => return Ok(()),\n        \
             }\n        LOADED",
            "match ASKED {\n            Ok(()) => {}\n            _ => \
             bail!(\"refused\"),\n        }\n        LOADED",
            "match ASKED {\n            Ok(()) => visible.push(id),\n            _ => {}\n        \
             }\n        LOADED",
            "match ASKED {\n            Ok(()) if id > 0 => LOADED,\n            _ => \
             Ok(()),\n        }",
            "match (ASKED, LOADED) {\n            (Ok(()), Ok(_)) => Ok(()),\n            _ => \
             skip(),\n        }",
            "let Ok(()) = ASKED else {\n            return Ok(());\n        };\n        LOADED",
            "while ASKED.is_err() {}\n        LOADED",
            "while let Err(_) = ASKED {}\n        LOADED",
            "while !ASKED.is_ok() {\n            skip();\n        }\n        LOADED",
            "while ASKED.is_err() || self.late {}\n        LOADED",
            "while id > 0 && ASKED.is_ok() {\n            visible.push(id);\n        }\n        \
             answer(visible)",
            "while let Ok(()) = ASKED {\n            visible.push(id);\n        }\n        \
             answer(visible)",
            "let _ = if ASKED.is_ok() { load() } else { skip() };\n        LOADED",
            "match ASKED {\n            Ok(()) => {}\n            Err(refused) => return \
             Err(refused),\n        }\n        LOADED",
            "match (ASKED, LOADED) {\n            (Err(refused), _) => Err(refused),\n            \
             (_, loaded) => loaded,\n        }",
            "match futures::future::join(ASKED, LOADED).await {\n            (Err(refused), _) => \
             Err(refused),\n            (_, loaded) => loaded,\n        }",
            "match (ASKED, LOADED) {\n            (Err(refused), ..) => return \
             Err(refused),\n            (_, loaded) => loaded,\n        }",
            "match (id, ASKED, LOADED) {\n            (.., Err(refused), _) => return \
             Err(refused),\n            (.., loaded) => loaded,\n        }",
            "match (ASKED, id, LOADED) {\n            (Err(refused), .., _) => return \
             Err(refused),\n            (.., loaded) => loaded,\n        }",
            "match (ASKED, LOADED) {\n            (Err(error), _) | (_, Err(error)) => \
             Err(error),\n            (Ok(()), Ok(_)) => Ok(()),\n        }",
            "match (ASKED, id) {\n            ((Ok(()), 0) | (Ok(()), _)) => LOADED,\n            \
             _ => Err(denied()),\n        }",
            // By what an arm does with the whole of it, by a name.
            "match ASKED {\n            Err(refused) if refused.kind() == Late => return \
             Err(hide(refused)),\n            other => other?,\n        }\n        LOADED",
            "match ASKED {\n            Ok(()) => {}\n            refused => refused?,\n        \
             }\n        LOADED",
            "match ASKED {\n            Ok(()) => {}\n            refused => return \
             refused,\n        }\n        LOADED",
            "match ASKED {\n            asked => {\n                \
             debug!(?asked);\n                (asked.map_err(hide))?;\n            }\n        \
             }\n        LOADED",
            "match ASKED {\n            asked @ (Ok(_) | Err(_)) => loop {\n                \
             asked?;\n                break;\n            },\n        }\n        LOADED",
            "match (ASKED, LOADED) {\n            (asked, loaded) => {\n                \
             asked?;\n                loaded\n            }\n        }",
            "match ASKED {\n            Err(refused) if refused.kind() == Late => \
             Err(hide(refused)),\n            other => other,\n        }?;\n        LOADED",
            "match ASKED {\n            Err(Late(_)) => Ok(()),\n            asked => \
             asked.and(LOADED),\n        }",
            // One that gives an error serves no one, whatever it takes.
            "match futures::join!(LOADED, ASKED) {\n            (Err(error), _) => \
             Err(error),\n            (_, Err(refused)) => Err(refused),\n            (Ok(_), \
             Ok(())) => Ok(()),\n        }",
            "match futures::join!(LOADED, ASKED) {\n            (Err(error), ..) => \
             {\n                warn(&error);\n                return Err(error);\n            \
             }\n            (_, Err(refused)) => return Err(refused),\n            _ => \
             {}\n        }\n        Ok(())",
            "match ASKED {\n            Ok(()) if id > 0 => LOADED,\n            _ => \
             Err(denied()),\n        }",
            "match ASKED {\n            _ if id > 0 => LOADED,\n            asked => \
             asked,\n        }",
            "match ASKED {\n            #[cfg(test)]\n            _ => Ok(()),\n            asked \
             => asked,\n        }",
            "let Ok(_) = ASKED else {\n            return Err(denied());\n        };\n        \
             LOADED",
            "let (Ok(()), _) = (ASKED, id) else {\n            return Err(denied());\n        \
             };\n        LOADED",
            // Kept by a name.
            "let asked = ASKED;\n        LOADED?;\n        asked",
            "let asked @ _ = ASKED;\n        asked",
            "let asked;\n        asked = ASKED;\n        asked",
            "let mut refused = id > 0;\n        refused |= ASKED.is_err();\n        \
             answer(refused)",
            "let mut allowed = id > 0;\n        allowed &= ASKED.is_ok();\n        answer(allowed)",
            "let allowed = ASKED.is_ok() && id > 0;\n        answer(allowed)",
            "let (asked, _) = (ASKED, LOADED);\n        asked",
            "let (.., asked) = futures::join!(LOADED, id, ASKED);\n        asked",
            "let (asked, .., _) = futures::join!(ASKED, id, LOADED);\n        asked",
            "let (_loaded, .., asked) = futures::join!(LOADED, ASKED);\n        asked",
            "let (asked, _): (Asked, _) = (ASKED, LOADED);\n        asked",
            "let (asked, _) = &(ASKED, LOADED);\n        asked.clone()",
            "let &(asked, _) = &(ASKED, id);\n        asked",
            "let (asked, _) = ((ASKED, LOADED));\n        asked",
            "let ((asked, _)) = (ASKED, LOADED);\n        asked",
            "let asked = Asked { answer: ASKED };\n        asked.answer",
            "let (asked, loaded) = futures::future::join(ASKED, LOADED).await;\n        \
             asked?;\n        loaded",
            "let Asked(asked, loaded) = Asked(ASKED, LOADED);\n        asked?;\n        loaded",
            "let Asked { answer, loaded } = self.both(ASKED, LOADED).await;\n        \
             answer?;\n        loaded",
            "let [asked, loaded] = [ASKED, LOADED];\n        asked?;\n        loaded",
            "let (Ok(asked) | Err(asked)) = ASKED.map(allowed);\n        asked",
        ] {
            let body = body.replace("ASKED", asked).replace("LOADED", LOAD);
            assert_passes("", &body, ASK);
        }
        // One of the crate's own macros of the name may stop it.
        let logged =
            format!("if let Err(refused) = {asked} {{\n            warn!(refused);\n        }}");
        let own = "macro_rules! warn {\n    ($refused:ident) => {\n        return Err($refused)\n    \
                   };\n}";
        assert_passes(own, &format!("{logged}\n        {LOAD}"), ASK);
        // What a `use` names so is a module or a type.
        let named = "use crate::warnings as warn;";
        assert_refused(named, &format!("{logged}\n        {LOAD}"), ASK);
        // One that only reads is std's, where no other may have its name.
        let read = logged.replace("warn!", "let _line = format!");
        let read = format!("{read}\n        {LOAD}");
        assert_refused("", &read, ASK);
        assert_passes(&own.replace("warn", "format"), &read, ASK);
        assert_passes("use crate::stop as format;", &read, ASK);
        // As a future that something is made of before it is waited for.
        let later = asked.trim_end_matches(".await");
        for body in [
            "LATER;",
            "LATER.map(|_| Ok(())).await?;",
            "(LATER).map(|_| Ok(())).await?;",
            "(&mut LATER).map(|_| Ok(())).await?;",
            "LATER.boxed().then(|_| skip()).await?;",
            "LATER.or_else(|_| async { Ok(()) }).await?;",
            "LATER.or_else(|_| async move {\n            return Ok(());\n        }).await?;",
            "LATER.or_else(|_| ready(Ok(()))).await?;",
            "LATER.or_else(|_| futures::future::ok(())).await?;",
            "let _ = LATER.map(allowed).await;",
            "drop(LATER);",
            "let _ = Box::pin(LATER).await;",
        ] {
            let body = body.replace("LATER", later);
            assert_refused("", &format!("{body}\n        {LOAD}"), ASK);
        }
        for body in [
            "LATER.map(|asked| hide(asked)).await?;",
            "LATER.map(hide).await?;",
            "LATER.then(|asked| hide(asked)).await?;",
            "LATER.map_ok(|()| id).await?;",
            "LATER.or_else(|refused| async { Err(hide(refused)) }).await?;",
            "LATER.or_else(|refused| ready(Err(refused))).await?;",
            "LATER.instrument(span()).await?;",
            "LATER.map_err(hide).boxed().await?;",
            "Box::pin(LATER).await?;",
        ] {
            let body = body.replace("LATER", later);
            assert_passes("", &format!("{body}\n        {LOAD}"), ASK);
        }
    }
}

#[test]
fn a_refusal_goes_on_from_a_branch_that_only_reads_and_logs_however_it_does() {
    // What a branch for a refusal does before it comes to its end.
    let refused = |within: &str| {
        format!("if let Err(refused) = {ASK} {{\n            {within}\n        }}\n        {LOAD}")
    };
    for within in [
        // What a release build skips.
        "debug_assert!(false, \"{refused}\");",
        "debug_assert_eq!(id, 0, \"{refused}\");",
        "std::debug_assert_ne!(id, 0);",
        // A loop, as if it ran.
        "for owner in &self.owners {\n                warn!(%owner);\n            }",
        "for owner in self.owners() {}",
        "for owner in &self.owners {\n                if owner.late {\n                    \
         continue;\n                }\n                warn!(%owner);\n            }",
        "while let Some(owner) = self.owner {\n                debug!(%owner);\n                \
         break;\n            }",
        "while self.late {}",
        "loop {\n                warn!(%refused);\n                break;\n            }",
        "for owner in &self.owners {\n                warn!(%owner);\n                \
         continue;\n            }",
        // What it works out, in whatever way.
        "let kind = match refused.kind() {\n                Late => \"late\",\n                _ \
         if self.late => \"too late\",\n                _ => \"denied\",\n            \
         };\n            warn!(kind);",
        "let kind = if self.late { \"late\" } else { \"denied\" };\n            warn!(kind);",
        "let line = {\n                let owner = self.owner;\n                (owner, \
         id)\n            };\n            warn!(?line);",
        "let line = unsafe { self.line };\n            warn!(line);",
        "let kind = loop {\n                break refused.kind();\n            };\n            \
         warn!(kind);",
        "let code = refused.code() as u32;\n            warn!(code);",
        "let line = (id, refused.kind(), !self.late, -id, *id);\n            warn!(?line);",
        "let line = [id, 0];\n            warn!(?line);",
        "let line = [id; 2];\n            warn!(?line);",
        "let line = self.names[0];\n            warn!(line);",
        "let line = &self.names[id..];\n            warn!(line);",
        "let line = &self.names[..=id];\n            warn!(line);",
        "let line = Line { id, ..self.line };\n            warn!(?line);",
        "let line = Some(Line(id, refused));\n            warn!(?line);",
        "let line = vec![id];\n            warn!(?line);",
        "let line = std::format_args!(\"{id}\").to_string();\n            warn!(line);",
        "let late = matches!(refused, Late(_));\n            warn!(late);",
        "if tracing::enabled!(Level::WARN) {\n                warn!(%refused);\n            }",
        "let span = warn_span!(\"refused\", %refused);\n            let _entered = span.enter();",
        "let later = async { self.record(id).await };\n            let hides = |id| \
         self.hide(id);\n            drop((later, hides));",
        "id;",
        "();",
        // What does something else there, or ends with an error, only on some way.
        "let kind = match refused.kind() {\n                Late => \
         self.kind(id),\n                _ => \"denied\",\n            };",
        "let kind = match refused.kind() {\n                Late if visible.remove(&id) => \
         \"late\",\n                _ => \"denied\",\n            };",
        "let kind = if self.late { self.kind(id) } else { \"denied\" };",
        "let kind = if self.late { \"late\" } else { self.kind(id) };",
        "let Some(owner) = self.owner else {\n                return Ok(());\n            };",
        "let owner = self.owner?;\n            warn!(%owner);",
        "let Some(owner) = self.owner else {\n                return Err(refused);\n            \
         };\n            warn!(%owner);",
        "let late = self.late && {\n                warn!(%refused);\n                \
         self.quiet\n            };",
        "let owner = self.owner()?;\n            warn!(%owner);",
        // A function that is given nothing, and one that it waits for.
        "let now = Utc::now();\n            warn!(%now);",
        "let owner = self.owner().await;\n            warn!(%owner);",
        "let owner = self.owners.first().await?;\n            warn!(%owner);",
        "let owner = owner().await;\n            warn!(%owner);",
        "match refused.kind() {\n                Late => Ok(()),\n                _ => \
         Err(refused),\n            }?;",
        "let late = if self.late { Ok(true) } else { Err(refused) }?;\n            warn!(late);",
    ] {
        assert_refused("", &refused(within), LOAD);
    }
    for within in [
        // By what may stop it, or do something else, in any part of those.
        "assert!(self.late, \"{refused}\");",
        "for owner in &self.owners {\n                visible.remove(owner);\n            }",
        "for owner in self.owners(id) {}",
        "for owner in &self.owners {\n                if visible.remove(owner) \
         {\n                    break;\n                }\n            }",
        "for owner in &self.owners {\n                return Err(refused);\n            }",
        "'all: for owner in &self.owners {\n                for one in owner \
         {\n                    continue 'all;\n                }\n            }",
        "'all: for owner in &self.owners {\n                for one in owner \
         {\n                    break 'all;\n                }\n            }",
        "while visible.remove(&id) {}",
        "while self.late {\n                visible.remove(&id);\n            }",
        "loop {\n                visible.remove(&id);\n            }",
        "loop {\n                return Err(refused);\n            }",
        "let kind = match self.kind(id) {\n                Late => \"late\",\n                _ \
         => \"denied\",\n            };",
        "let kind = match refused.kind() {\n                Late => \
         self.kind(id),\n                _ => return Err(refused),\n            };",
        "let kind = match refused.kind() {\n                _ if visible.remove(&id) => \
         \"late\",\n                _ => return Err(refused),\n            };",
        "let kind = if self.late { self.kind(id) } else { self.kind(0) };",
        "let kind = if visible.remove(&id) { \"late\" } else { \"denied\" };",
        "let kind = loop {\n                break self.kind(id);\n            };",
        "let line = {\n                visible.remove(&id);\n                id\n            };",
        "let line = unsafe { self.line(id) };",
        "let code = self.code(id) as u32;",
        "let line = (id, self.kind(id));",
        "let line = !self.late(id);",
        "let line = *self.line(id);",
        "let line = &self.line(id);",
        "let line = self.line(id).0;",
        "let line = [self.line(id)];",
        "let line = [self.line(id); 2];",
        "let line = self.names[self.line(id)];",
        "let line = self.names(id)[0];",
        "let line = self.names[self.line(id)..];",
        "let line = self.names[..self.line(id)];",
        "let line = Line { id: self.line(id) };",
        "let line = Line { id, ..self.line(id) };",
        "let line = Some(self.line(id));",
        "let line = self.line(id) + 1;",
        "let line = 1 + self.line(id);",
        "let line = self.line(id).to_owned();",
        "let line = id.max(self.line);",
        "let line = hide(id);",
        "let line = line!(id);",
        "let late = matches!(self.kind(id), Late);",
        "let owner = self.owner(id)?;",
        "self.owner.take()?;",
        "let owner = self.owners(id).first()?;",
        "Err(refused)?;",
        "match refused.kind() {\n                Late => Err(late()),\n                _ => \
         Err(refused),\n            }?;",
        "let owner = match self.owner {\n                Some(_) => Err(late()),\n                \
         None => Err(refused),\n            }?;\n            warn!(%owner);",
        "let Some(owner) = self.owner(id) else {\n                return \
         Err(refused);\n            };",
        "self.late += 1;",
        "late = true;",
        // A method whose answer is dropped is called for what it does.
        "visible.clear();",
        "_ = visible.clear();",
        "let _ = visible.clear();",
        // So is any other function.
        "alert();",
        "let _ = alert();",
        "alert()?;",
        "alert().await;",
        "self.flush().await;",
        "let _ = self.flush().await;",
        "self.flush().await?;",
        // What gave a future its name may be more than a read.
        "let kind = kind.await;",
        "let kind = async { self.kind(id) }.await;",
        "let kind = self.kind(id).await;",
        "let kind = kind(id).await;",
        "hide!(refused);",
        "self.record(&refused).await;",
    ] {
        assert_passes("", &refused(within), LOAD);
    }
    // Each macro that tells whether a line is written, or gives what it is in.
    for name in [
        "debug_span",
        "enabled",
        "error_span",
        "event_enabled",
        "info_span",
        "log_enabled",
        "span",
        "span_enabled",
        "trace_span",
        "warn_span",
    ] {
        let within = refused(&format!("let given = {name}!(Level::WARN);"));
        assert_refused("", &within, LOAD);
        // One of the crate's own may do something else.
        let own = format!("macro_rules! {name} {{\n    ($($given:tt)*) => {{}};\n}}\n");
        assert_passes(&own, &within, LOAD);
    }
}

#[test]
fn an_ask_is_dropped_where_a_refused_caller_gets_what_an_allowed_one_does() {
    for (allowed, refused, alike) in [
        ("Ok(())", "Ok(())", true),
        ("Ok(order)", "Ok(order)", true),
        ("Ok(order)", "Ok(hidden)", false),
        ("Ok(order)", "Ok(None)", false),
        ("Ok(None)", "Ok(None)", true),
        ("Ok(Some(order))", "Ok(order)", false),
        ("Ok(1)", "Ok(1)", true),
        ("Ok(1)", "Ok(2)", false),
        ("Ok(true)", "Ok(true)", true),
        ("Ok(true)", "Ok(false)", false),
        ("Ok(\"seen\")", "Ok(\"seen\")", true),
        ("Ok(\"seen\")", "Ok(\"hidden\")", false),
        ("Ok(id + 1)", "Ok(id + 1)", true),
        ("Ok(id + 1)", "Ok(id - 1)", false),
        ("Ok(!late)", "Ok(!late)", true),
        ("Ok(!late)", "Ok(late)", false),
        ("Ok(-id)", "Ok(*id)", false),
        ("Ok(order.0)", "Ok(order.0)", true),
        ("Ok(order.0)", "Ok(order.1)", false),
        ("Ok(order.id)", "Ok(order.id)", true),
        ("Ok(order.id)", "Ok(order.owner)", false),
        ("Ok(vec![id])", "Ok(vec![id])", true),
        ("Ok(vec![id])", "Ok(vec![0])", false),
        ("Ok(vec![id])", "Ok(vec![])", false),
        ("Ok(format!(\"{id}\"))", "Ok(format_args!(\"{id}\"))", false),
        ("Ok(Order { id, late })", "Ok(Order { id, late })", true),
        (
            "Ok(Order { id, late })",
            "Ok(Order { id, late: true })",
            false,
        ),
        // Of what is no name, number, text or truth, the check does not tell.
        ("Ok('a')", "Ok('a')", false),
        ("Ok(1.0)", "Ok(1.0)", false),
        // What one of them gets by something else than a read may differ.
        ("Ok(order)", "self.invoices.hidden(id).await", false),
        ("LOADED", "LOADED", false),
        // Whatever it logs before.
        (
            "{\n            debug!(\"open\");\n            Ok(order)\n        }",
            "{\n            warn!(\"refused\");\n            Ok(order)\n        }",
            true,
        ),
        (
            "{\n            skip();\n            Ok(order)\n        }",
            "Ok(order)",
            false,
        ),
        (
            "Ok(order)",
            "{\n            skip();\n            Ok(order)\n        }",
            false,
        ),
        // One that a name of its own may give something else.
        (
            "{\n            let order = 1;\n            Ok(order)\n        }",
            "Ok(order)",
            false,
        ),
        (
            "{\n            let order = 1;\n            Ok(None)\n        }",
            "Ok(None)",
            true,
        ),
        // By a `return`, which the check does not compare.
        ("return Ok(order)", "return Ok(order)", false),
    ] {
        for body in [
            "match ASKED {\n            Ok(()) => ALLOWED,\n            Err(_) => \
             REFUSED,\n        }",
            "match ASKED {\n            Err(_) => REFUSED,\n            Ok(()) => \
             ALLOWED,\n        }",
            "if ASKED.is_ok() {\n            ALLOWED\n        } else {\n            \
             REFUSED\n        }",
            "if let Err(_) = ASKED {\n            REFUSED\n        } else {\n            \
             ALLOWED\n        }",
            "match id {\n            _ if ASKED.is_ok() => ALLOWED,\n            _ => \
             REFUSED,\n        }",
        ] {
            let body = body
                .replace("ALLOWED", allowed)
                .replace("REFUSED", refused)
                .replace("ASKED", ASK)
                .replace("LOADED", LOAD);
            if alike {
                assert_refused("", &body, LOAD);
            } else {
                assert_passes("", &body, LOAD);
            }
        }
    }
    // What the patterns of an arm bind, no other arm gives, but for what may
    // be a constant or a variant.
    for (body, alike) in [
        (
            "match ASKED {\n            Ok(order) => Ok(order),\n            Err(order) => \
             Ok(order),\n        }",
            false,
        ),
        (
            "match ASKED {\n            Ok(_) => Ok(order),\n            Err(order) => \
             Ok(order),\n        }",
            false,
        ),
        (
            "if let Err(order) = ASKED {\n            Ok(order)\n        } else {\n            \
             Ok(order)\n        }",
            false,
        ),
        (
            "match ASKED {\n            Ok(None) => Ok(None),\n            Ok(_) => \
             Ok(None),\n            Err(_) => Ok(None),\n        }",
            true,
        ),
        // What a statement does, with or without a `;` after it.
        (
            "if let Err(refused) = ASKED {\n            if self.late {\n                \
             visible.clear()\n            } else {\n                visible.reset()\n            \
             }\n            Ok(order)\n        } else {\n            Ok(order)\n        }",
            false,
        ),
        // Where a `?` takes it, only an error is told from it.
        (
            "match ASKED {\n            Ok(()) => Ok(()),\n            Err(refused) => \
          Err(refused),\n        }?;\n        LOADED",
            false,
        ),
        (
            "if ASKED.is_ok() { Ok(()) } else { Err(Denied) }?;\n        LOADED",
            false,
        ),
        (
            "let denied = Err(late());\n        match ASKED {\n            Ok(()) => \
             Ok(()),\n            Err(_) => denied,\n        }?;\n        LOADED",
            false,
        ),
        (
            "match ASKED {\n            Ok(()) => Ok(1),\n            Err(refused) => \
          Err(refused),\n        }\n        .unwrap();\n        LOADED",
            false,
        ),
        (
            "let () = match ASKED {\n            Ok(()) => Ok(()),\n            Err(_) if \
             self.late => Err(Late),\n            Err(refused) => Err(refused),\n        \
             }?;\n        LOADED",
            false,
        ),
        (
            "async {\n            match ASKED {\n                Ok(()) => \
             Ok(()),\n                Err(refused) => Err(refused),\n            }\n        \
             }\n        .await?;\n        LOADED",
            false,
        ),
        (
            "if match ASKED {\n            Ok(()) => Ok(()),\n            Err(refused) => \
          Err(refused),\n        }\n        .is_err()\n        {\n            return \
          Err(denied());\n        }\n        LOADED",
            false,
        ),
        (
            "let seen = match ASKED {\n            Ok(()) => Ok(true),\n            Err(_) => \
          Ok(false),\n        }?;\n        answer(seen)",
            false,
        ),
        (
            "match ASKED {\n            Ok(()) => LOADED,\n            Err(_) => Ok(()),\n        \
          }?;\n        LOADED",
            false,
        ),
        (
            "match ASKED {\n            Ok(()) => Ok(()),\n            Err(_) => Ok(()),\n        \
          }?;\n        LOADED",
            true,
        ),
        (
            "match ASKED {\n            Ok(()) => Ok(true),\n            Err(_) => \
          Ok(false),\n        }?;\n        LOADED",
            true,
        ),
        (
            "match ASKED {\n            Ok(()) => Ok(()),\n            Err(refused) if self.late \
             => Err(refused),\n            Err(_) => Ok(()),\n        }?;\n        LOADED",
            true,
        ),
        (
            "let seen = match ASKED {\n            Ok(()) => Ok(true),\n            Err(_) => \
          Ok(true),\n        }?;\n        answer(seen)",
            true,
        ),
        // What is given to nothing is the same, whatever it is.
        (
            "let _ = match ASKED {\n            Ok(()) => true,\n            Err(_) => \
             false,\n        };\n        LOADED",
            true,
        ),
        (
            "let _ = if ASKED.is_ok() { 1 } else { 2 };\n        LOADED",
            true,
        ),
        (
            "let _ = match ASKED {\n            Ok(()) => Ok(()),\n            Err(refused) => \
             Err(refused),\n        };\n        LOADED",
            true,
        ),
        (
            "match ASKED {\n            Ok(()) => Ok(()),\n            Err(refused) => \
             Err(refused),\n        };\n        LOADED",
            true,
        ),
        (
            "let _ = match ASKED {\n            Ok(()) => Ok(self.owner?),\n            \
             Err(refused) => Err(refused),\n        };\n        LOADED",
            true,
        ),
        (
            "let _ = match ASKED {\n            Ok(()) => 1,\n            Err(_) => \
             self.hidden(id),\n        };\n        LOADED",
            false,
        ),
        (
            "let _ = match ASKED {\n            Ok(()) => 1,\n            Err(refused) => return \
             Err(refused),\n        };\n        LOADED",
            false,
        ),
        (
            "let _seen = match ASKED {\n            Ok(()) => Some(id),\n            Err(_) => \
             None,\n        };\n        LOADED",
            true,
        ),
        (
            "let seen = match ASKED {\n            Ok(()) => Some(id),\n            Err(_) => \
             None,\n        };\n        answer(seen)",
            false,
        ),
        (
            "let seen = match ASKED {\n            Ok(()) => id,\n            Err(_) => \
             id,\n        };\n        answer(seen)",
            true,
        ),
    ] {
        let body = body.replace("ASKED", ASK).replace("LOADED", LOAD);
        if alike {
            assert_refused("", &body, LOAD);
        } else {
            assert_passes("", &body, LOAD);
        }
    }
}

#[test]
fn what_an_arm_gives_by_a_name_of_its_pattern_is_the_part_of_the_value_that_takes_it() {
    let two = |allowed: &str, refused: &str| {
        format!(
            "match (ASKED, LOADED) {{\n            (Ok(()), {allowed},\n            (Err(_), \
             {refused},\n        }}"
        )
    };
    let bodies = [
        // The same part, whatever its name is.
        ("order) => order", "order) => order", true),
        ("order) => order", "hidden) => hidden", true),
        ("order) => Ok(order?)", "hidden) => Ok(hidden?)", true),
        ("Ok(order)) => Ok(order)", "Ok(hidden)) => Ok(hidden)", true),
        (
            "(order, _)) => Ok(order)",
            "(hidden, _)) => Ok(hidden)",
            true,
        ),
        (
            "Order { price, .. }) => Ok(price)",
            "Order { price: hidden, .. }) => Ok(hidden)",
            true,
        ),
        (
            "[.., order]) => Ok(order)",
            "[_, .., hidden]) => Ok(hidden)",
            true,
        ),
        ("order @ Ok(_)) => order", "hidden) => hidden", true),
        (
            "all @ (order, _)) => Ok((all, order))",
            "all @ (hidden, _)) => Ok((all, hidden))",
            true,
        ),
        (
            "(order, 0) | (order, _)) => Ok(order)",
            "(hidden, _)) => Ok(hidden)",
            true,
        ),
        (
            "order) => Ok(vec![[order], [id]])",
            "hidden) => Ok(vec![[hidden], [id]])",
            true,
        ),
        (
            "[order, ..]) => Ok(order)",
            "[hidden, _, ..]) => Ok(hidden)",
            true,
        ),
        // Another part.
        (
            "(order, _)) => Ok(order)",
            "(_, order)) => Ok(order)",
            false,
        ),
        ("(order, _)) => Ok(order)", "order) => Ok(order)", false),
        (
            "Found(order)) => Ok(order)",
            "Hidden(order)) => Ok(order)",
            false,
        ),
        (
            "Order { price, .. }) => Ok(price)",
            "Order { id: price, .. }) => Ok(price)",
            false,
        ),
        (
            "[order, ..]) => Ok(order)",
            "[.., order]) => Ok(order)",
            false,
        ),
        (
            "all @ (order, _)) => Ok((all, order))",
            "all @ (_, order)) => Ok((all, order))",
            false,
        ),
        (
            "order) => Ok(vec![[order], id])",
            "hidden) => Ok(vec![[hidden, id]])",
            false,
        ),
        (
            "order) => Ok(vec![order, id])",
            "(order, _)) => Ok(vec![order, id])",
            false,
        ),
        (
            "Found { order }) => Ok(order)",
            "Hidden { order }) => Ok(order)",
            false,
        ),
        (
            "order) => Ok(vec![(order, id)])",
            "hidden) => Ok(vec![(hidden, 0)])",
            false,
        ),
        (
            "order) => Ok(vec![id - (order - 1)])",
            "order) => Ok(vec![(id - order - 1)])",
            false,
        ),
        // Any of several.
        (
            "Found(order) | Hidden(order)) => Ok(order)",
            "Found(order)) => Ok(order)",
            false,
        ),
        // A field's name, or a method's, is no name that a pattern binds, and
        // neither is a constant's.
        ("id) => Ok(self.order.id)", "_) => Ok(self.order.id)", true),
        (
            "id) => Ok(self.order.id())",
            "_) => Ok(self.order.id())",
            true,
        ),
        ("LATE) => Ok(LATE)", "_) => Ok(LATE)", true),
        ("order) => Ok(\"order\")", "_) => Ok(\"order\")", true),
        // One that something else in the arm binds.
        (
            "_) => {\n                let order = 1;\n                Ok(order)\n            \
          }",
            "order) => Ok(order)",
            false,
        ),
        (
            "_) if let Some(order) = self.last => Ok(order)",
            "order) => Ok(order)",
            false,
        ),
        (
            "_) if let Some(order) = self.last => Ok(order)",
            "_) if let Some(order) = self.first => Ok(order)",
            false,
        ),
        (
            "hold!(order)) => Ok(order)",
            "hold!(order)) => Ok(order)",
            false,
        ),
        (
            "order) => Ok(|id| (order, id))",
            "order) => Ok(|id| (order, id))",
            false,
        ),
    ];
    let mut all: Vec<(String, bool)> = Vec::new();
    for (allowed, refused, alike) in bodies {
        all.push((two(allowed, refused), alike));
    }
    for (body, alike) in [
        (
            "match LOADED {\n            order if ASKED.is_ok() => order,\n            hidden => \
             hidden,\n        }",
            true,
        ),
        (
            "match self.pair {\n            (order, _) if ASKED.is_ok() => \
             Ok(order),\n            (_, order) => Ok(order),\n        }",
            false,
        ),
        (
            "match ASKED {\n            Err(refused) => {\n                \
             warn!(%refused);\n                Ok(())\n            }\n            allowed => \
             allowed,\n        }",
            true,
        ),
        (
            "match ASKED {\n            Err(Late(_)) => Ok(()),\n            other => \
             other.map_err(hide),\n        }",
            true,
        ),
        (
            "match ASKED.map(allowed) {\n            Err(Late(_)) => Ok(false),\n            \
             other => other,\n        }",
            false,
        ),
    ] {
        all.push((body.to_owned(), alike));
    }
    for (body, alike) in all {
        let body = body.replace("ASKED", ASK).replace("LOADED", LOAD);
        if alike {
            assert_refused("", &body, LOAD);
        } else {
            assert_passes("", &body, LOAD);
        }
    }
}

#[test]
fn the_default_of_what_the_authorizer_answers_is_no_refusal() {
    let call = "Authorizer::authorize(&*self.authorizer, actor, &GET_INVOICE).await";
    for (body, dropped) in [
        ("Ok(ASKED.unwrap_or_default())", true),
        ("answer(ASKED.unwrap_or_default())", true),
        ("answer((ASKED).map_err(hide).unwrap_or_default())", true),
        ("answer(CALL.unwrap_or_default())", true),
        // Of what another function makes of it, or answers, it may be one.
        ("answer(ASKED.map(allowed).unwrap_or_default())", false),
        ("answer(self.may_read(ASKED).unwrap_or_default())", false),
        ("answer(self.owner(id).unwrap_or_default(), ASKED?)", false),
    ] {
        let body = body.replace("ASKED", ASK).replace("CALL", call);
        if dropped {
            assert_refused("", &body, LOAD);
        } else {
            assert_passes("", &body, LOAD);
        }
    }
}

#[test]
fn an_ask_that_decides_what_the_caller_gets_or_what_is_done_counts() {
    let body = |uses: &str| {
        let load = "let mut order = self.invoices.find(id).await?;";
        format!("{load}\n        {}", uses.replace("ASK", ASK))
    };
    for uses in [
        // A part of what it answers.
        "if ASK.is_err() {\n            order.price = None;\n        }\n        Ok(order)",
        "if ASK.is_ok() {\n            order.price = self.prices.of(id).await?;\n        \
         }\n        Ok(order)",
        "order.price = ASK.is_ok().then_some(order.price);\n        Ok(order)",
        "order.price = ASK.ok().and(order.price);\n        Ok(order)",
        "let price = ASK.ok().map(|()| order.price);\n        Ok((id, price))",
        "Ok(Seen {\n            id,\n            price: ASK.is_ok().then(|| \
         order.price),\n        })",
        "let seen = if ASK.is_ok() { order } else { order.redacted() };\n        Ok(seen)",
        "let seen = match ASK {\n            Ok(()) => order,\n            Err(_) => \
         order.redacted(),\n        };\n        Ok(seen)",
        "Ok(match ASK {\n            Ok(()) => Some(order),\n            Err(_) => None,\n        \
         })",
        // Whether it answers.
        "ASK.map(|()| order)",
        "ASK.and(Ok(order))",
        "ASK.map_err(|_| late())?;\n        Ok(order)",
        "ASK.or_else(|refused| self.late(refused))?;\n        Ok(order)",
        "let Ok(()) = ASK else {\n            return Ok(None);\n        };\n        \
         Ok(Some(order))",
        "if ASK.is_err() {\n            return Ok(None);\n        }\n        Ok(Some(order))",
        "match ASK {\n            Ok(()) => Ok(order),\n            Err(Denied(_)) => \
         Err(late()),\n            Err(error) => Err(error),\n        }",
        "if !matches!(ASK, Ok(())) && !matches!(ASK, Ok(())) {\n            return \
         Err(denied());\n        }\n        Ok(order)",
        "match ASK {\n            Err(refused) if refused.is_internal() => return \
         Err(refused),\n            Err(_) => return Ok(None),\n            Ok(()) => {}\n        \
         }\n        Ok(Some(order))",
        "if let Err(refused) = ASK {\n            warn!(%refused);\n            \
         self.audit.denied(actor).await?;\n            return Err(refused);\n        }\n        \
         Ok(order)",
        // Which items a list holds, and what is done to them.
        "let mut seen = Vec::new();\n        for id in order.lines {\n            if ASK.is_ok() \
         {\n                seen.push(id);\n            }\n        }\n        Ok(seen)",
        "let mut seen = Vec::new();\n        for id in order.lines {\n            if ASK.is_err() \
         {\n                continue;\n            }\n            seen.push(id);\n        \
         }\n        Ok(seen)",
        "let mut seen = Vec::new();\n        for id in order.lines {\n            let Ok(()) = \
         ASK else {\n                debug!(id, \"hidden\");\n                \
         continue;\n            };\n            seen.push(id);\n        }\n        Ok(seen)",
        "let mut hidden = 0;\n        for id in order.lines {\n            match ASK \
         {\n                Ok(()) => self.invoices.remove(id).await?,\n                Err(_) => \
         hidden += 1,\n            }\n        }\n        Ok(hidden)",
        "for id in order.lines {\n            ASK?;\n        }\n        Ok(order)",
    ] {
        assert_passes("", &body(uses), LOAD);
    }
}

#[test]
fn an_ask_in_the_guard_of_an_arm_is_dropped_where_a_refusal_goes_on_from_it() {
    for (body, refused) in [
        (
            "match id {\n            _ if ASKED.is_err() => warn!(\"refused\"),\n            _ => \
             {}\n        }",
            true,
        ),
        (
            "match id {\n            0 if ASKED.is_ok() => {}\n            1 => {}\n            _ \
             => debug!(id),\n        }",
            true,
        ),
        (
            "match id {\n            0 => return LOADED,\n            _ if ASKED.is_ok() => \
             {}\n            _ => warn!(\"refused\"),\n        }",
            true,
        ),
        (
            "match id {\n            _ if ASKED.is_err() && id > 0 => return \
             Err(denied()),\n            _ => {}\n        }",
            true,
        ),
        (
            "match id {\n            _ if let Err(refused) = ASKED => \
             warn!(%refused),\n            _ => {}\n        }",
            true,
        ),
        (
            "match id {\n            _ if ASKED.is_err() => return Err(denied()),\n            _ \
             => {}\n        }",
            false,
        ),
        (
            "match id {\n            _ if ASKED.is_ok() => visible.push(id),\n            _ => \
             {}\n        }",
            false,
        ),
        (
            "match id {\n            0 if ASKED.is_ok() => {}\n            1 => \
             visible.push(id),\n            _ => {}\n        }",
            true,
        ),
        // Which of those after it takes what an allowed call leaves, the check
        // does not tell.
        (
            "match id {\n            0 if ASKED.is_err() => {}\n            1 => \
             visible.push(id),\n            _ => {}\n        }",
            false,
        ),
        (
            "match id {\n            0 => {}\n            _ if ASKED.is_ok() => {}\n            _ \
             => return Err(denied()),\n        }",
            false,
        ),
        (
            "match id {\n            _ if let Err(refused) = ASKED => return \
             Err(refused),\n            _ => {}\n        }",
            false,
        ),
        // The last, where rustc knows of no other value, or what comes after
        // which no build has.
        (
            "match id {\n            0.. if ASKED.is_ok() => {}\n        }",
            false,
        ),
        (
            "match id {\n            _ if ASKED.is_ok() => {}\n            \
             #[cfg(test)]\n            _ => {}\n            _ => return Err(denied()),\n        }",
            false,
        ),
    ] {
        let body = body.replace("ASKED", ASK).replace("LOADED", LOAD);
        let body = format!("{body}\n        {LOAD}");
        if refused {
            assert_refused("", &body, LOAD);
        } else {
            assert_passes("", &body, LOAD);
        }
    }
}

#[test]
fn an_ask_whose_answer_is_dropped_is_refused_even_beside_one_that_is_heeded() {
    let each = "self.authorizer.authorize_each(actor, &each).await";
    let told = |text: &str, name: &str| {
        // On the line of the ask, wherever the statement starts.
        let line = line_of(text, "authorize_each");
        format!(
            "{SRC}/get_invoice.rs:{line}: `GetInvoice::{name}` drops what its `Authorizer` \
             answers, so that it may go on where the caller is refused, whatever else it asks \
             (AGENTS.md rule 13). Return the refusal, with `?`: `self.authorizer.authorize(actor, \
             &ACTION.on(resource)).await?`. Ask only where the answer decides: `if !order.public \
             {{ ….await?; }}`, not `if ….await.is_err() && !order.public {{ return Err(…); }}`."
        )
    };
    for dropped in [
        format!("let _ = {each};"),
        format!("let _ = &{each};"),
        format!("{each}.ok();"),
        format!("{each}.or(Ok(()))?;"),
        format!("let (_, _loaded) = futures::join!({each}, {LOAD});"),
        format!(
            "let (_, _loaded) =\n            futures::join!(\n                {each}, {LOAD});"
        ),
        "let policies = self.authorizer.clone();\n        let _ = policies.authorize_each(actor, \
         &each).await;"
            .to_owned(),
        "let _ = Authorizer::authorize_each(&*self.authorizer, actor, &each).await;".to_owned(),
        format!("if matches!({each}, Err(_)) {{\n            warn!(\"refused\");\n        }}"),
        format!("if refuses(&{each}) {{\n            warn!(\"refused\");\n        }}"),
        // In what only logs it, or a release build skips.
        format!("info!(allowed = {each}.is_ok(), \"asked\");"),
        format!("tracing::debug!(%id, answer = ?{each}, \"asked\");"),
        format!("println!(\"{{:?}}\", {each});"),
        format!("debug_assert!({each}.is_ok(), \"refused\");"),
        // In what may never run.
        format!("if self.owner().is_ok_and(|_| {each}.or(Ok(())).is_ok()) {{}}"),
        format!("let later = async || {{\n            let _ = {each};\n        }};"),
        format!("let later = || async {{\n            {each}.ok();\n        }};"),
        format!("let later = async || {each}.or(Ok(()));"),
        "let later = |policies: &dyn Authorizer| async {\n            let _ = \
         policies.authorize_each(actor, &each).await;\n        };"
            .to_owned(),
        format!("spawn(async move {{\n            {each}.ok();\n        }});"),
        format!(
            "let _ = async {{\n            let _ = {each};\n            {LOAD}\n        \
                 }}\n        .await;"
        ),
        // In what only some builds have, or come to.
        format!("#[cfg(unix)]\n        let _ = {each};"),
        format!("#[cfg(unix)]\n        {{\n            {each}.ok();\n        }}"),
        format!("#[cfg(unix)]\n        futures::join!({each});"),
        format!("#[cfg_attr(unix, cfg(windows))]\n        let _ = {each};"),
        format!(
            "let asked = Asked {{\n            #[cfg(unix)]\n            late: \
                 {{\n                let _ = {each};\n                self.late\n            \
                 }},\n            id,\n        }};"
        ),
        format!(
            "match id {{\n            #[cfg(unix)]\n            0 => {{\n                \
                 {each}.ok();\n            }}\n            _ => {{}}\n        }}"
        ),
        format!(
            "match id {{\n            0 if cfg!(unix) => {{\n                \
                 {each}.ok();\n            }}\n            _ => {{}}\n        }}"
        ),
        format!(
            "match id {{\n            0 if cfg!(unix) => {{}}\n            _ => \
                 {{\n                {each}.ok();\n            }}\n        }}"
        ),
        format!(
            "match cfg!(unix) {{\n            true => {{\n                \
                 {each}.ok();\n            }}\n            false => {{}}\n        }}"
        ),
        format!("if cfg!(unix) {{\n            let _ = {each};\n        }}"),
        format!("if !cfg!(unix) {{\n        }} else {{\n            {each}.ok();\n        }}"),
        format!("while cfg!(unix) {{\n            {each}.ok();\n        }}"),
        format!("for _ in 0..u8::from(cfg!(unix)) {{\n            {each}.ok();\n        }}"),
        format!(
            "let Some(owner) = self.owner(cfg!(unix)) else {{\n            \
                 {each}.ok();\n            return Err(denied());\n        }};"
        ),
        format!("let _ = cfg!(unix) && {each}.is_ok();"),
        format!("let _ = {each}.is_ok() && cfg!(unix);"),
        format!("let _ = {each}.is_ok() | !cfg!(unix);"),
        format!(
            "if {each}.is_err() && cfg!(unix) {{\n            return Err(denied());\n        \
                 }}"
        ),
    ] {
        // Before it or after it, and in a function that asks nothing else.
        for (body, check, name) in [
            (
                format!("{ASK}?;\n        {dropped}\n        {LOAD}"),
                LOAD.to_owned(),
                "execute",
            ),
            (
                format!("{dropped}\n        {ASK}"),
                LOAD.to_owned(),
                "execute",
            ),
            (
                format!("{dropped}\n        {LOAD}"),
                LOAD.to_owned(),
                "execute",
            ),
            (
                ASK.to_owned(),
                format!("{dropped}\n        {LOAD}"),
                "check",
            ),
        ] {
            let (text, found) = found("", &body, &check);
            assert_eq!(found, [told(&text, name)], "{text}");
        }
    }
    // Once, where its file is that of two modules.
    let text = use_case(&format!("let _ = {each};\n        {LOAD}"), LOAD);
    let twice = "mod get_invoice;\n#[path = \"get_invoice.rs\"]\nmod again;\n";
    let found = crate_of(&[("lib.rs", twice), ("get_invoice.rs", &text)]);
    assert_eq!(found, [told(&text, "execute")], "{text}");
    for beside in [
        // Of another function, which may be work that it can do without, as
        // what an `async` block does is.
        "let _ = self.check(actor, id).await;".to_owned(),
        "let _ = Self::check(self, actor, id).await;".to_owned(),
        format!(
            "let _ = async {{\n            {each}?;\n            {LOAD}\n        }}\n        \
             .await;"
        ),
        format!("spawn(async move {{\n            {each}?;\n            {LOAD}\n        }});"),
        // In what no build without `test` has, or comes to.
        format!("#[cfg(test)]\n        let _ = {each};"),
        format!("#[cfg(test)]\n        {{\n            {each}.ok();\n        }}"),
        format!("#[cfg(test)]\n        futures::join!({each});"),
        format!(
            "let asked = Asked {{\n            #[cfg(test)]\n            late: \
                 {{\n                let _ = {each};\n                self.late\n            \
                 }},\n            id,\n        }};"
        ),
        format!(
            "match id {{\n            #[cfg(test)]\n            0 => {{\n                \
                 {each}.ok();\n            }}\n            _ => {{}}\n        }}"
        ),
        format!(
            "match id {{\n            0 if cfg!(test) => {{\n                \
                 {each}.ok();\n            }}\n            _ => {{}}\n        }}"
        ),
        format!("if cfg!(test) {{\n            {each}.ok();\n        }}"),
        format!("if cfg!(not(test)) {{\n        }} else {{\n            {each}.ok();\n        }}"),
        format!("while cfg!(test) {{\n            {each}.ok();\n        }}"),
        format!("let _ = cfg!(test) && {each}.is_ok();"),
        format!("let _ = cfg!(not(test)) || {each}.is_ok();"),
        // That such a place heeds, or a closure answers with.
        format!("info!(allowed = {each}?, \"asked\");"),
        format!("let later = async || {each};"),
        format!("let later = || async {{\n            {each}?;\n            {LOAD}\n        }};"),
        format!("#[cfg(unix)]\n        {each}?;"),
        format!("if cfg!(unix) {{\n            {each}?;\n        }}"),
        // In a macro of which the check does not know what it does.
        format!("told!({each}.is_ok());"),
        // Of what is no `Authorizer`.
        "debug!(answer = ?self.invoices.authorize_each(actor, &each).await);".to_owned(),
        "let _ = self.invoices.authorize_each(actor, &each).await;".to_owned(),
        "let _ = Payments::authorize_each(&*self.invoices, actor, &each).await;".to_owned(),
    ] {
        assert_passes(
            "",
            &format!("{ASK}?;\n        {beside}\n        {LOAD}"),
            ASK,
        );
    }
    // Of an authorizer that only some builds have, in those that do.
    let late = |field: &str, body: &str| {
        let text = use_case(&format!("{ASK}?;\n        {body}\n        {LOAD}"), LOAD);
        let text = with_field(
            &text,
            &format!("authorizer: Arc<dyn Authorizer>,\n    {field}"),
        );
        let ports = "pub struct Ports {\n    #[cfg(unix)]\n    late: Arc<dyn Authorizer>,\n}\n";
        let text = text + ports;
        (problems(&[("get_invoice", &text)]).len(), text)
    };
    let held = "#[cfg(unix)]\n    late: Arc<dyn Authorizer>";
    let asks = "self.late.authorize_each(actor, &each).await";
    for (field, body, dropped) in [
        (held, format!("#[cfg(unix)]\n        let _ = {asks};"), 1),
        (
            held,
            format!(
                "#[cfg(unix)]\n        if let Err(refused) = {asks} {{\n            \
                 warn!(%refused);\n        }}"
            ),
            1,
        ),
        (
            held,
            "#[cfg(unix)]\n        {\n            let late = self.late.clone();\n            \
             late.authorize_each(actor, &each).await.ok();\n        }"
                .to_owned(),
            1,
        ),
        (
            "ports: Ports",
            format!(
                "#[cfg(unix)]\n        let _ = {};",
                asks.replace("late", "ports.late")
            ),
            1,
        ),
        (
            "#[cfg(unix)]\n    late: Arc<dyn Authorizer>,\n    #[cfg(not(unix))]\n    late: \
             Box<dyn Authorizer>",
            format!("let _ = {asks};"),
            1,
        ),
        (held, format!("#[cfg(unix)]\n        {asks}?;"), 0),
        // One that is something else in some build, or everywhere, and one
        // that no build without `test` has.
        (
            "#[cfg(unix)]\n    late: Arc<dyn Authorizer>,\n    #[cfg(not(unix))]\n    late: Late",
            format!("let _ = {asks};"),
            0,
        ),
        (
            "#[cfg(unix)]\n    late: Late",
            format!("#[cfg(unix)]\n        let _ = {asks};"),
            0,
        ),
        (
            "#[cfg(test)]\n    late: Arc<dyn Authorizer>",
            format!("let _ = {asks};"),
            0,
        ),
        ("ports: Ports", format!("let _ = {asks};"), 0),
    ] {
        let (found, text) = late(field, &body);
        assert_eq!(found, dropped, "{text}");
    }
    // One that a comment gives the reason of, and one of tests.
    let dropped = format!("let _ = {each};\n        {LOAD}");
    let text = use_case(&dropped, LOAD);
    let excepted = text.replace(
        "    /// The invoice.\n",
        "    /// The invoice.\n    // authorization: only the system calls it.\n",
    );
    assert_ne!(excepted, text);
    let tests = format!(
        "#[cfg(test)]\nmod tests {{\n{text}}}\n{}",
        use_case(ASK, LOAD)
    );
    for text in [excepted, tests] {
        let found = problems(&[("get_invoice", &text)]);
        assert_eq!(found, Vec::<String>::new(), "{text}");
    }
}

#[test]
fn what_only_tests_have_after_the_value_of_a_block_drops_nothing() {
    let done = |body: &str| body.replace("ASKED", ASK).replace("LOADED", LOAD);
    let calls = done("self.check(actor, id).await?;\n        LOADED");
    // A stub for tests in place of the ask, whatever it is, and before it.
    for check in [
        "#[cfg(not(test))]\n        {\n            ASKED\n        }\n        \
         #[cfg(test)]\n        {\n            Ok(())\n        }",
        "#[cfg(test)]\n        {\n            Ok(())\n        }\n        \
         #[cfg(not(test))]\n        {\n            ASKED\n        }",
        "#[cfg(not(test))]\n        {\n            ASKED\n        }\n        \
         #[cfg(test)]\n        self.allowed()",
        "#[cfg(not(test))]\n        {\n            ASKED\n        }\n        \
         #[cfg(test)]\n        todo!()",
        "#[cfg(not(test))]\n        futures::try_join! {\n            ASKED\n        }\n        \
         #[cfg(test)]\n        {\n            Ok(())\n        }",
    ] {
        assert_passes("", &calls, &done(check));
        assert_passes("", &done(check), LOAD);
    }
    // With an ask that counts before it: one for each target, of which none
    // drops its own, and one that some build does drop.
    let each = |first: &str, then: &str| {
        format!(
            "ASKED?;\n        #[cfg({first})]\n        {{\n            ASKED\n        }}\n        \
             #[cfg({then})]\n        {{\n            Ok(())\n        }}"
        )
    };
    assert_passes("", &calls, &done(&each("unix", "not(unix)")));
    assert_passes("", &calls, &done(&each("unix", "windows")));
    for drops in [
        &(each("unix", "windows") + "\n        Ok(())"),
        &each("unix", "not(unix)").replace("ASKED\n        }", "ASKED;\n        }"),
        &each("unix", "not(unix)").replace("ASKED?;", "{\n            ASKED\n        }"),
        "ASKED?;\n        if let Err(refused) = ASKED {\n            warn!(%refused);\n        \
         }\n        #[cfg(unix)]\n        {\n            LOADED\n        }\n        \
         #[cfg(not(unix))]\n        {\n            Ok(())\n        }",
    ] {
        assert_refused("", &done(drops), LOAD);
    }
    // In what a refused caller gets.
    let gives = |allowed: &str, refused: &str| {
        let arm = |given: &str| {
            format!(
                "{{\n                #[cfg(not(test))]\n                {{\n                    \
                 {given}\n                }}\n                #[cfg(test)]\n                \
                 {{\n                    0\n                }}\n            }}"
            )
        };
        done(&format!(
            "let limit = match ASKED {{\n            Ok(()) => {}\n            Err(_) => \
             {}\n        }};\n        self.list(id, limit).await",
            arm(allowed),
            arm(refused)
        ))
    };
    assert_passes("", &gives("100", "10"), LOAD);
    assert_refused("", &gives("100", "100"), LOAD);
    // The last of what a body that answers nothing does.
    let nothing = |body: &str| {
        let text = use_case(
            body,
            "if ASKED.is_err() {\n            return;\n        }\n        skip();",
        );
        let text = done(&text).replace(
            "async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError>",
            "async fn check(&self, actor: &Actor, id: u64)",
        );
        let text = text.replacen(" -> Result<(), AppError>", "", 1);
        (problems(&[("get_invoice", &text)]).len(), text)
    };
    for (after, refused) in [
        ("#[cfg(test)]\n        skip();", 0),
        ("#[cfg(test)]\n        let seen = id;", 0),
        ("#[cfg(unix)]\n        skip();", 1),
        ("skip();", 1),
    ] {
        for call in [
            "self.check(actor, id).await;",
            "{\n            self.check(actor, id).await\n        }",
        ] {
            let (found, text) = nothing(&format!("{call}\n        {after}"));
            assert_eq!(found, refused, "{text}");
        }
    }
}

#[test]
fn a_call_to_a_function_that_answers_nothing_counts_only_where_nothing_comes_after_it() {
    // `check` returns where the answer is a refusal, and its caller goes on.
    let heeds = format!("if {ASK}.is_err() {{\n            return;\n        }}\n        skip();");
    let of = |body: &str, answer: &str| {
        let text = use_case(body, &heeds).replace(
            "async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError>",
            "async fn check(&self, actor: &Actor, id: u64)",
        );
        text.replacen(" -> Result<(), AppError>", answer, 1)
    };
    let answers = " -> Result<(), AppError>";
    for (body, answer, refused) in [
        ("self.check(actor, id).await;\n        Ok(())", answers, 1),
        (
            "let () = self.check(actor, id).await;\n        Ok(())",
            answers,
            1,
        ),
        (
            "Self::check(self, actor, id).await;\n        Ok(())",
            answers,
            1,
        ),
        (
            "for id in 0..id {\n            self.check(actor, id).await\n        }",
            "",
            1,
        ),
        (
            "if id > 0 {\n            self.check(actor, id).await\n        }\n        \
             self.invoices.find(id).await",
            "",
            1,
        ),
        (
            "if id > 0 {\n            self.check(actor, id).await;\n        }\n        \
             self.invoices.find(id).await",
            "",
            1,
        ),
        ("async { self.check(actor, id).await }.await;", "", 0),
        ("async { self.check(actor, id).await; }.await;", "", 0),
        ("spawn(async { self.check(actor, id).await });", "", 1),
        ("self.check(actor, id).await", "", 0),
        ("self.check(actor, id).await;", "", 0),
        ("self.check(actor, id).await;", " -> ()", 0),
        ("Self::check(self, actor, id).await;", "", 0),
        ("self.check(actor, id).await;\n        skip();", "", 1),
        ("let () = self.check(actor, id).await;", "", 1),
        (
            "if id > 0 {\n            self.check(actor, id).await\n        }",
            "",
            0,
        ),
        (
            "if id > 0 {\n            self.check(actor, id).await;\n        }",
            "",
            0,
        ),
    ] {
        let text = of(body, answer);
        let found = problems(&[("get_invoice", &text)]);
        assert_eq!(found.len(), refused, "{text}{found:#?}");
    }
    // The end of a body that answers nothing drops what does answer.
    for body in [
        format!("{ASK};"),
        format!("self.record({ASK});"),
        "self.check(actor, id).await;".to_owned(),
    ] {
        let text = use_case(&body, ASK).replacen(answers, "", 1);
        let found = problems(&[("get_invoice", &text)]);
        assert_eq!(found.len(), 1, "{text}{found:#?}");
    }
}

#[test]
fn a_call_of_a_function_that_answers_a_refusal_with_an_ok_counts_only_where_that_is_the_answer() {
    let done = |body: &str| body.replace("ASKED", ASK).replace("LOADED", LOAD);
    for (check, tells) in [
        (
            "if let Err(refused) = ASKED {\n            warn!(%refused);\n            return \
          Ok(());\n        }\n        LOADED",
            false,
        ),
        (
            "if ASKED.is_err() {\n            return Ok(());\n        }\n        LOADED",
            false,
        ),
        (
            "if !ASKED.is_ok() {\n            return Ok(());\n        }\n        LOADED",
            false,
        ),
        (
            "if ASKED.is_ok() {\n            LOADED\n        } else {\n            Ok(())\n        \
          }",
            false,
        ),
        (
            "match ASKED {\n            Ok(()) => LOADED,\n            Err(_) => Ok(()),\n        \
          }",
            false,
        ),
        (
            "match ASKED {\n            Ok(()) => LOADED,\n            _ => Ok(()),\n        \
          }",
            false,
        ),
        (
            "let Ok(()) = ASKED else {\n            return Ok(());\n        };\n        \
          LOADED",
            false,
        ),
        (
            "return match ASKED {\n            Ok(()) => LOADED,\n            Err(_) => \
          Ok(()),\n        };",
            false,
        ),
        (
            "match ASKED {\n            Ok(()) => LOADED,\n            Err(_) => Ok(()),\n        \
          }?;\n        LOADED",
            false,
        ),
        (
            "while ASKED.is_err() {\n            if self.late {\n                return \
             Ok(());\n            }\n        }\n        LOADED",
            false,
        ),
        // After something else, and on some way.
        (
            "if let Err(refused) = ASKED {\n            self.record(&refused).await;\n            \
          return Ok(());\n        }\n        LOADED",
            false,
        ),
        (
            "match ASKED {\n            Ok(()) => LOADED,\n            Err(refused) => \
          {\n                self.record(&refused).await;\n                Ok(())\n            \
          }\n        }",
            false,
        ),
        (
            "if let Err(refused) = ASKED {\n            if refused.is_late() {\n                \
          return Ok(());\n            }\n            return Err(refused);\n        }\n        \
          LOADED",
            false,
        ),
        (
            "if let Err(refused) = ASKED {\n            for owner in &self.owners \
             {\n                if owner.late {\n                    return \
             Ok(());\n                }\n            }\n            return Err(refused);\n        \
             }\n        LOADED",
            false,
        ),
        (
            "if let Err(refused) = ASKED {\n            self.record({\n                return \
          Ok(());\n            });\n        }\n        LOADED",
            false,
        ),
        (
            "if let Err(refused) = ASKED {\n            match self.kind(id) {\n                \
             Late => return Ok(()),\n                _ => return Err(refused),\n            \
             }\n        }\n        LOADED",
            false,
        ),
        (
            "async {\n            if ASKED.is_err() {\n                return Ok(());\n            \
          }\n            LOADED\n        }\n        .await",
            false,
        ),
        (
            "if ASKED.is_err() {\n            let owner = self.owner?;\n            \
             warn!(%owner);\n            return Ok(());\n        }\n        LOADED",
            false,
        ),
        (
            "if ASKED.is_err() {\n            return match self.late {\n                true => \
             return Ok(()),\n                false => Err(late()),\n            };\n        \
             }\n        LOADED",
            false,
        ),
        // Beside another that it ends with, before it or after it.
        (
            "ASKED?;\n        if ASKED.is_err() {\n            return Ok(());\n        }\n        \
             LOADED",
            false,
        ),
        (
            "ASKED?;\n        match ASKED {\n            Ok(()) => LOADED,\n            Err(_) => \
             Ok(()),\n        }",
            false,
        ),
        (
            "if ASKED.is_err() {\n            return Ok(());\n        }\n        \
             self.seen(id).await?;\n        ASKED",
            false,
        ),
        (
            "ASKED?;\n        async {\n            if ASKED.is_err() {\n                return \
             Ok(());\n            }\n            LOADED\n        }\n        .await",
            false,
        ),
        // One that ends with it, or whose caller learns of it as an error.
        ("ASKED", true),
        ("ASKED?;\n        LOADED", true),
        (
            "while ASKED.is_err() {\n            if self.late { Err(late()) } else { Ok(()) \
             }?;\n        }\n        LOADED",
            true,
        ),
        (
            "while let Err(refused) = ASKED {\n            if self.late {\n                \
             continue;\n            }\n            return Err(refused);\n        }\n        LOADED",
            true,
        ),
        (
            "if let Err(refused) = ASKED {\n            deny(refused)?;\n        }\n        \
          LOADED",
            true,
        ),
        (
            "if let Err(refused) = ASKED {\n            deny(refused)?;\n            return \
          Ok(());\n        }\n        LOADED",
            true,
        ),
        (
            "match ASKED {\n            Ok(()) => LOADED,\n            Err(refused) => \
          {\n                deny(refused)?;\n                Ok(())\n            }\n        \
          }",
            true,
        ),
        (
            "if let Err(refused) = ASKED {\n            errors.push(refused);\n        }\n        \
          answer(errors)",
            true,
        ),
        ("let asked = ASKED;\n        answer(asked)", true),
        (
            "let hides = || {\n            return Ok(());\n        };\n        if let \
             Err(refused) = ASKED {\n            return Err(hides(refused));\n        }\n        \
             LOADED",
            true,
        ),
        (
            "if let Err(refused) = ASKED {\n            self.later(async {\n                return \
          Ok(());\n            });\n            return Err(refused);\n        }\n        \
          LOADED",
            true,
        ),
        (
            "let denied = Err(late());\n        match ASKED {\n            Ok(()) => \
             LOADED,\n            Err(_) => denied,\n        }",
            true,
        ),
        // Or that looks itself at the `Ok(…)` which it gives where it is one.
        (
            "let late = match ASKED {\n            Ok(()) => Ok(false),\n            Err(_) => \
             Ok(true),\n        }?;\n        answer(late)",
            true,
        ),
        (
            "let seen = async {\n            if ASKED.is_err() {\n                return \
             Ok(false);\n            }\n            Ok(true)\n        }\n        \
             .await?;\n        answer(seen)",
            true,
        ),
        (
            "let mut errors = vec![late()];\n        let _ = match ASKED {\n            Ok(()) => \
             {\n                errors.clear();\n                Ok(())\n            \
             }\n            Err(_) => Ok(()),\n        };\n        answer(errors)",
            true,
        ),
        // One that ends with one refusal, and beside it only looks at another,
        // or spawns what answers it so.
        (
            "ASKED?;\n        let every = ASKED.is_ok();\n        self.list(id, every).await",
            true,
        ),
        (
            "ASKED?;\n        spawn(async move {\n            if ASKED.is_err() \
             {\n                return Ok(());\n            }\n            LOADED\n        \
             });\n        LOADED",
            true,
        ),
        // One of two asks, of which either will do.
        (
            "if ASKED.is_ok() {\n            return Ok(());\n        }\n        ASKED",
            true,
        ),
        (
            "if ASKED.is_ok() || ASKED.is_ok() {\n            return Ok(());\n        }\n        \
             Err(denied())",
            true,
        ),
        (
            "if ASKED.is_ok() {\n            Ok(())\n        } else if let Ok(()) = ASKED \
             {\n            Ok(())\n        } else {\n            Err(denied())\n        }",
            true,
        ),
        (
            "if let Err(refused) = ASKED {\n            if ASKED.is_ok() && id > 0 \
             {\n                return Ok(());\n            }\n            return \
             Err(refused);\n        }\n        LOADED",
            true,
        ),
        (
            "match ASKED {\n            Ok(()) => Ok(()),\n            Err(refused) => match \
             ASKED {\n                Ok(()) => Ok(()),\n                Err(_) => \
             Err(refused),\n            },\n        }",
            true,
        ),
        (
            "match ASKED {\n            Ok(()) => Ok(()),\n            Err(_) if !(self.open || \
             ASKED.is_err()) => Ok(()),\n            Err(refused) => Err(refused),\n        }",
            true,
        ),
        (
            "if ASKED.is_ok() || (ASKED.is_ok() || ASKED.is_ok()) {\n            return \
             Ok(());\n        }\n        Err(denied())",
            true,
        ),
        (
            "if ASKED.is_err() {\n            let Err(refused) = ASKED else {\n                \
             return Ok(());\n            };\n            return Err(refused);\n        }\n        \
             LOADED",
            true,
        ),
        (
            "match ASKED {\n            Err(_) if matches!(ASKED, Ok(())) => Ok(()),\n            \
             asked => asked,\n        }",
            true,
        ),
        // But not something else beside them.
        (
            "if ASKED.is_err() {\n            let Err(refused) = self.kind(id) else \
             {\n                return Ok(());\n            };\n            return \
             Err(refused);\n        }\n        LOADED",
            false,
        ),
        (
            "match ASKED {\n            Err(_) if matches!(self.kind(id), Late) => \
             Ok(()),\n            asked => asked,\n        }",
            false,
        ),
        (
            "if let Err(refused) = ASKED {\n            if id > 0 && self.open {\n                \
             return Ok(());\n            }\n            return Err(refused);\n        }\n        \
             LOADED",
            false,
        ),
        (
            "if let Err(refused) = ASKED {\n            if ASKED.is_ok() == self.open \
             {\n                return Ok(());\n            }\n            return \
             Err(refused);\n        }\n        LOADED",
            false,
        ),
        (
            "if ASKED.is_ok() || (self.open || ASKED.is_ok()) {\n            return \
             Ok(());\n        }\n        Err(denied())",
            false,
        ),
        (
            "if let Err(refused) = ASKED {\n            return if id > 0 && ASKED.is_err() \
             {\n                Err(refused)\n            } else {\n                \
             Ok(())\n            };\n        }\n        LOADED",
            false,
        ),
        (
            "match ASKED {\n            Ok(()) => Ok(()),\n            Err(_) if self.open || \
             ASKED.is_ok() => Ok(()),\n            Err(refused) => Err(refused),\n        }",
            false,
        ),
    ] {
        let check = done(check);
        for (body, answers) in [
            ("self.check(actor, id).await?;\n        LOADED", false),
            (
                "Self::check(self, actor, id).await?;\n        LOADED",
                false,
            ),
            (
                "self.check(actor, id).await.map_err(hide)?;\n        LOADED",
                false,
            ),
            (
                "self.check(actor, id).await.expect(\"allowed\");\n        LOADED",
                false,
            ),
            (
                "if let Err(refused) = self.check(actor, id).await {\n            return \
              Err(refused);\n        }\n        LOADED",
                false,
            ),
            (
                "async {\n            self.check(actor, id).await?;\n            LOADED\n        \
              }\n        .await",
                false,
            ),
            // What the use case answers a refused caller with is its own.
            ("self.check(actor, id).await", true),
            ("return self.check(actor, id).await;", true),
            (
                "if id > 0 {\n            return Ok(());\n        }\n        self.check(actor, \
              id).await",
                true,
            ),
        ] {
            let body = done(body);
            if tells || answers {
                assert_passes("", &body, &check);
            } else {
                assert_refused("", &body, &check);
            }
        }
        // As a use case's own body.
        assert_passes("", &check, LOAD);
        // Through another that hands it on.
        let sig = "actor: &Actor, id: u64) -> Result<(), AppError>";
        let deeper = format!(
            "impl GetInvoice {{\n    async fn deeper(&self, {sig} {{\n        {check}\n    }}\n}}\n"
        );
        let calls = done("self.check(actor, id).await?;\n        LOADED");
        for (through, hands_on) in [
            ("self.deeper(actor, id).await?;\n        LOADED", tells),
            ("self.deeper(actor, id).await", tells),
        ] {
            let text = use_case(&calls, &done(through)) + &deeper;
            let found = problems(&[("get_invoice", &text)]);
            assert_eq!(found.len(), usize::from(!hands_on), "{text}{found:#?}");
        }
    }
    // One that keeps from its caller what another function answers, beside an
    // ask that it ends with, may do without that function's work.
    let remind = format!(
        "impl GetInvoice {{\n    async fn remind(&self, actor: &Actor, id: u64) -> Result<(), \
         AppError> {{\n        {ASK}\n    }}\n}}\n"
    );
    let calls = done("self.check(actor, id).await?;\n        LOADED");
    for (ask, refused) in [("ASKED?;\n        ", 0), ("", 1)] {
        let check = "if self.remind(actor, id).await.is_err() {\n            return Ok(());\n        \
                     }\n        LOADED";
        let text = use_case(&calls, &done(&format!("{ask}{check}"))) + &remind;
        let found = problems(&[("get_invoice", &text)]);
        assert_eq!(found.len(), refused, "{text}{found:#?}");
    }
    // One in an `async` block whose error alone the use case takes.
    for (block, tells) in [
        (
            "if ASKED.is_err() {\n                return Ok(());\n            }\n            \
          LOADED",
            false,
        ),
        (
            "match ASKED {\n                Ok(()) => LOADED,\n                Err(_) => \
          Ok(()),\n            }",
            false,
        ),
        (
            "if let Err(refused) = ASKED {\n                return Err(refused);\n            \
          }\n            LOADED",
            true,
        ),
    ] {
        let block = done(block);
        let body =
            format!("async {{\n            {block}\n        }}\n        .await?;\n        {LOAD}");
        if tells {
            assert_passes("", &body, LOAD);
        } else {
            assert_refused("", &body, LOAD);
        }
        let body = format!("async {{\n            {block}\n        }}\n        .await");
        assert_passes("", &body, LOAD);
    }
}

#[test]
fn a_call_whose_answer_may_be_a_refusal_that_is_no_error_counts_only_where_that_is_heeded() {
    let answering = |body: &str, sig: &str, check: &str| {
        let text = use_case(body, check).replace(
            "async fn check(&self, actor: &Actor, id: u64) -> Result<(), AppError>",
            sig,
        );
        assert!(text.contains(sig), "{text}");
        (problems(&[("get_invoice", &text)]).len(), text)
    };
    let sig = "async fn check(&self, actor: &Actor, id: u64) -> ";
    // A `false`, which a `?` lets pass.
    let readable = format!("{sig}Result<bool, AppError>");
    let says = format!("Ok({ASK}.is_ok())");
    for (body, refused) in [
        ("self.check(actor, id).await?;", 1),
        ("(self.check(actor, id).await)?;", 1),
        ("Self::check(self, actor, id).await?;", 1),
        ("let _ = self.check(actor, id).await?;", 1),
        ("let _readable = self.check(actor, id).await?;", 1),
        ("self.check(actor, id).await.map_err(hide)?;", 1),
        ("self.check(actor, id).await.inspect_err(warn)?;", 1),
        ("self.check(actor, id).await.expect(\"readable\");", 1),
        ("self.check(actor, id).await.unwrap();", 1),
        ("self.check(actor, id).await.map_err(hide).unwrap();", 1),
        ("self.check(actor, id).await.ok()?;", 1),
        // Given to what hands it on, now or later, or gives it to no one.
        ("self.check(actor, id).await.inspect(|it| log(it))?;", 1),
        ("self.check(actor, id).instrument(span()).await?;", 1),
        ("self.check(actor, id).map_err(hide).boxed().await?;", 1),
        ("Box::pin(self.check(actor, id)).await?;", 1),
        (
            "let (_, later) = futures::future::try_join(self.check(actor, id), later()).await?;",
            1,
        ),
        ("self.check(actor, id).await.map(|_| ())?;", 1),
        ("self.check(actor, id).await.map(|it| log(it))?;", 1),
        ("let _ = self.check(actor, id).await.map(|_| ());", 1),
        ("return self.check(actor, id).await.map(|_| ());", 1),
        ("return self.check(actor, id).await.map(drop);", 1),
        ("return self.check(actor, id).await.map(mem::forget);", 1),
        ("return self.check(actor, id).map_ok(drop).await;", 1),
        ("return self.check(actor, id).map(|_| Ok(())).await;", 1),
        ("self.check(actor, id).map(|asked| log(asked)).await;", 1),
        ("self.check(actor, id).await.and_then(|_| skip())?;", 1),
        ("let _ = self.check(actor, id).await.and_then(answer);", 1),
        ("async { self.check(actor, id).await }.await?;", 1),
        ("async { return self.check(actor, id).await; }.await?;", 1),
        (
            "async {\n            self.check(actor, id).await?;\n            skip()\n        \
             }\n        .await?;",
            1,
        ),
        (
            "loop {\n            break self.check(actor, id).await;\n        }?;",
            1,
        ),
        (
            "if id > 0 {\n            self.check(actor, id).await?;\n        }",
            1,
        ),
        ("futures::try_join!(self.check(actor, id), later())?;", 1),
        // Left out by what tells only whether it is an error.
        (
            "let Ok(_) = self.check(actor, id).await else {\n            return \
             Err(denied());\n        };",
            1,
        ),
        (
            "let &Ok(_) = &self.check(actor, id).await else {\n            return \
             Err(denied());\n        };",
            1,
        ),
        (
            "if let Err(refused) = self.check(actor, id).await {\n            return \
             Err(refused);\n        }",
            1,
        ),
        (
            "match self.check(actor, id).await {\n            Ok(_) => {}\n            \
             Err(refused) => return Err(refused),\n        }",
            1,
        ),
        (
            "match self.check(actor, id).await {\n            Err(refused) => return \
             Err(refused),\n            Ok(_readable) => {}\n        }",
            1,
        ),
        (
            "match self.check(actor, id).await {\n            Err(refused) => return \
             Err(refused),\n            _ => {}\n        }",
            1,
        ),
        (
            "if self.check(actor, id).await.is_err() {\n            return \
             Err(denied());\n        }",
            1,
        ),
        (
            "if !self.check(actor, id).await.is_ok() {\n            return \
             Err(denied());\n        }",
            1,
        ),
        (
            "if let Some(refused) = self.check(actor, id).await.err() {\n            return \
             Err(refused);\n        }",
            1,
        ),
        // Heeded, where what stands in for an error is a refusal too.
        (
            "if !self.check(actor, id).await.unwrap_or_default() {\n            return \
             Err(denied());\n        }",
            0,
        ),
        (
            "if !self.check(actor, id).await.map_err(hide).unwrap_or_default() {\n            \
             return Err(denied());\n        }",
            0,
        ),
        (
            "if !self.check(actor, id).await.map_or(false, readable) {\n            return \
             Err(denied());\n        }",
            0,
        ),
        (
            "if !self.check(actor, id).await.is_ok_and(|may| may) {\n            return \
             Err(denied());\n        }",
            0,
        ),
        (
            "let may = self.check(actor, id).await.is_ok_and(readable);\n        answer(may)?;",
            0,
        ),
        // But not where what is given it does not look at it, or is given only the
        // error.
        (
            "if !self.check(actor, id).await.is_ok_and(|_| id > 0) {\n            return \
             Err(denied());\n        }",
            1,
        ),
        (
            "let may = self.check(actor, id).await.is_ok_and(|_| id > 0);\n        answer(may)?;",
            1,
        ),
        (
            "let late = self.check(actor, id).await.is_err_and(is_late);\n        answer(late)?;",
            1,
        ),
        (
            "let Ok(true) = self.check(actor, id).await else {\n            return \
             Err(denied());\n        };",
            0,
        ),
        (
            "let Ok(readable) = self.check(actor, id).await else {\n            return \
             Err(denied());\n        };\n        answer(readable)?;",
            0,
        ),
        (
            "match self.check(actor, id).await {\n            Ok(true) => {}\n            Ok(_) \
             => return Err(denied()),\n            Err(refused) => return Err(refused),\n        }",
            0,
        ),
        (
            "match self.check(actor, id).await {\n            Err(refused) => return \
             Err(refused),\n            Ok(readable) => answer(readable)?,\n        }",
            0,
        ),
        (
            "if !self.check(actor, id).await.unwrap_or(false) {\n            return \
             Err(denied());\n        }",
            0,
        ),
        (
            "match self.check(actor, id).await {\n            Ok(true) => {}\n            _ => \
             return Ok(()),\n        }",
            0,
        ),
        (
            "if let Ok(true) = self.check(actor, id).await {\n            return skip();\n        \
             }",
            0,
        ),
        (
            "if let true = self.check(actor, id).await? {\n            return skip();\n        }",
            0,
        ),
        (
            "match self.check(actor, id).await {\n            Ok(true) if id > 0 => \
             {}\n            _ => return Ok(()),\n        }",
            0,
        ),
        // But not where some build tells no `true` from it.
        (
            "match self.check(actor, id).await {\n            #[cfg(unix)]\n            Ok(true) \
             => {}\n            Err(refused) => return Err(refused),\n            _ => return \
             Ok(()),\n        }",
            1,
        ),
        // Whichever of the two says that the caller is refused.
        (
            "match self.check(actor, id).await {\n            Ok(true) => return \
             Err(denied()),\n            Ok(_) => {}\n            Err(refused) => return \
             Err(refused),\n        }",
            0,
        ),
        // But not where it is refused only beside something else.
        (
            "match self.check(actor, id).await {\n            Ok(false) if id > 0 => return \
             Err(denied()),\n            Ok(_) => {}\n            Err(refused) => return \
             Err(refused),\n        }",
            1,
        ),
        // One that lets an error pass, where only a `false` is refused.
        (
            "match self.check(actor, id).await {\n            Ok(false) => return \
             Ok(()),\n            _ => {}\n        }",
            1,
        ),
        (
            "if let Ok(false) = self.check(actor, id).await {\n            return \
             Ok(());\n        }",
            1,
        ),
        (
            "if let Ok(false) = self.check(actor, id).await {\n            return \
             Err(denied());\n        }",
            1,
        ),
        (
            "match self.check(actor, id).await {\n            Ok(false) => return \
             Err(denied()),\n            _ => skip(),\n        }",
            1,
        ),
        (
            "match self.check(actor, id).await {\n            Ok(false) => \
             warn!(\"refused\"),\n            _ => visible.push(id),\n        }",
            1,
        ),
        (
            "match self.check(actor, id).await {\n            Err(refused) => return \
             Err(refused),\n            _ => skip(),\n        }",
            1,
        ),
        (
            "match self.check(actor, id).await {\n            Err(refused) => \
             warn!(%refused),\n            _ => skip(),\n        }",
            1,
        ),
        // Or that goes on from a `false` as from a `true`.
        (
            "match self.check(actor, id).await {\n            Ok(true) => {}\n            \
             Ok(false) => warn!(\"refused\"),\n            Err(error) => return \
             Err(error),\n        }",
            1,
        ),
        (
            "if !self.check(actor, id).await? {\n            warn!(\"refused\");\n        }",
            1,
        ),
        (
            "if !self.check(actor, id).await? {\n            if id > 0 {\n                return \
             Err(denied());\n            }\n        }",
            1,
        ),
        (
            "if self.check(actor, id).await? {\n            if id > 0 {\n                \
             visible.push(id);\n            }\n        }",
            0,
        ),
        (
            "if self.check(actor, id).await? {\n            warn!(\"open\");\n        } else if \
             id > 0 {\n            visible.push(id);\n        }",
            0,
        ),
        (
            "let mut readable = 0;\n        readable += self.check(actor, id).await?;\n        \
             answer(readable)?;",
            0,
        ),
        (
            "let readable = self.check(actor, id).await?;\n        answer(readable)?;",
            0,
        ),
        ("answer(self.check(actor, id).await?)?;", 0),
        ("self.check(actor, id).await.and_then(answer)?;", 0),
        ("return self.check(actor, id).await.map(refuses);", 0),
        ("self.check(actor, id).map(answer).await?;", 0),
        (
            "self.check(actor, id).map(|asked| answer(asked)).await?;",
            0,
        ),
        (
            "self.check(actor, id).await.and_then(|readable| answer(readable))?;",
            0,
        ),
        (
            "let both = futures::future::try_join(self.check(actor, id), \
             later()).await?;\n        answer(both)?;",
            0,
        ),
        (
            "async {\n            let readable = self.check(actor, id).await?;\n            \
             answer(readable)\n        }\n        .await?;",
            0,
        ),
        ("self.answer(self.check(actor, id).await?).await?;", 0),
        (
            "if !self.check(actor, id).await? {\n            return Err(denied());\n        }",
            0,
        ),
        (
            "match self.check(actor, id).await? {\n            true => {}\n            false => \
             return Err(denied()),\n        }",
            0,
        ),
        (
            "self.check(actor, id).await?.then_some(()).ok_or_else(denied)?;",
            0,
        ),
        (
            "let readable = self.check(actor, id).await.expect(\"readable\");\n        \
             answer(readable)?;",
            0,
        ),
    ] {
        let (found, text) = answering(&format!("{body}\n        {LOAD}"), &readable, &says);
        assert_eq!(found, refused, "{text}");
    }
    // What tells an allowed caller from others in a way of its own.
    let ways = format!("{ASK}.ok()?;\n        self.invoices.one(id).await");
    let maybe = format!(
        "if {ASK}.is_err() {{\n            return Ok(None);\n        }}\n        \
         self.invoices.one(id).await"
    );
    let access = format!(
        "if {ASK}.is_ok() {{\n            Access::Allowed\n        }} else {{\n            \
         Access::Denied\n        }}"
    );
    for (answer, check, body, refused) in [
        (
            "Option<Invoice>",
            &ways,
            "if let Some(invoice) = CHECK {\n            return answer(invoice);\n        \
             }\n        Err(denied())",
            0,
        ),
        (
            "Option<Invoice>",
            &ways,
            "match CHECK {\n            Some(invoice) => answer(invoice),\n            _ => \
             Ok(()),\n        }",
            0,
        ),
        (
            "Option<Invoice>",
            &ways,
            "let Some(_) = CHECK else {\n            return Ok(());\n        };\n        LOADED",
            0,
        ),
        (
            "Option<Invoice>",
            &ways,
            "if CHECK.is_none() {\n            return Ok(());\n        }\n        LOADED",
            0,
        ),
        (
            "Option<Invoice>",
            &ways,
            "if CHECK.is_none() {\n            warn!(\"refused\");\n        }\n        LOADED",
            1,
        ),
        (
            "Option<Invoice>",
            &ways,
            "match CHECK {\n            Some(_) => {}\n            None => \
             warn!(\"refused\"),\n        }\n        LOADED",
            1,
        ),
        (
            "Option<Invoice>",
            &ways,
            "let _ = CHECK;\n        LOADED",
            1,
        ),
        (
            "Result<Option<Invoice>, \
          AppError>",
            &maybe,
            "if let Some(invoice) = CHECK? {\n            return answer(invoice);\n        \
             }\n        Ok(())",
            0,
        ),
        (
            "Result<Option<Invoice>, \
          AppError>",
            &maybe,
            "match CHECK {\n            Ok(Some(invoice)) => answer(invoice),\n            _ => \
             Ok(()),\n        }",
            0,
        ),
        (
            "Result<Option<Invoice>, \
          AppError>",
            &maybe,
            "if let Ok(None) = CHECK {\n            return Ok(());\n        }\n        LOADED",
            1,
        ),
        (
            "Result<Option<Invoice>, AppError>",
            &maybe,
            "CHECK?;\n        LOADED",
            1,
        ),
        (
            "Access",
            &access,
            "if let Access::Allowed = CHECK {\n            return LOADED;\n        }\n        \
             Err(denied())",
            0,
        ),
        (
            "Access",
            &access,
            "if let Denied = CHECK {\n            return Err(denied());\n        }\n        LOADED",
            0,
        ),
        (
            "Access",
            &access,
            "match CHECK {\n            Access::Allowed => {}\n            Access::Denied => \
             return Err(denied()),\n        }\n        LOADED",
            0,
        ),
        (
            "Access",
            &access,
            "match CHECK {\n            Access::Allowed => {}\n            Access::Denied => \
             warn!(\"refused\"),\n        }\n        LOADED",
            1,
        ),
    ] {
        let body = body
            .replace("CHECK", "self.check(actor, id).await")
            .replace("LOADED", LOAD);
        let (found, text) = answering(&body, &format!("{sig}{answer}"), check);
        assert_eq!(found, refused, "{text}");
    }
    // One whose own answer is the error where the caller is refused, however
    // it says so, may be dropped otherwise.
    let invoice = format!("{sig}Result<Invoice, AppError>");
    let find = "self.invoices.find(id).await";
    for (check, ends) in [
        (format!("{ASK}?;\n        {find}"), true),
        (format!("{ASK}.map_err(hide)?;\n        {find}"), true),
        (format!("{ASK}.unwrap();\n        {find}"), true),
        (format!("{ASK}.map(|()| Invoice(id))"), true),
        (format!("Ok({ASK}.map(|()| Invoice(id))?)"), true),
        (
            format!("let (_, invoice) = futures::try_join!({ASK}, {find})?;\n        Ok(invoice)"),
            true,
        ),
        (
            format!(
                "async {{\n            {ASK}?;\n            {find}\n        }}\n        .await"
            ),
            true,
        ),
        (
            format!(
                "if id == 0 {{\n            return {ASK}.map(|()| Invoice(id));\n        \
                 }}\n        {find}"
            ),
            true,
        ),
        (
            format!("loop {{\n            break {ASK}.and_then(|()| skip());\n        }}"),
            true,
        ),
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            return Err(refused);\n        \
                 }}\n        {find}"
            ),
            true,
        ),
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            \
                 self.record(&refused).await;\n            return Err(refused);\n        \
                 }}\n        {find}"
            ),
            true,
        ),
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            if id == 0 {{\n                \
                 return Err(denied());\n            }} else {{\n                return \
                 Err(refused);\n            }}\n        }}\n        {find}"
            ),
            true,
        ),
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            Err(refused)?;\n        }}\n        \
                 {find}"
            ),
            true,
        ),
        (
            format!(
                "if {ASK}.is_err() {{\n            return Err(denied());\n        }}\n        \
                 {find}"
            ),
            true,
        ),
        (
            format!(
                "if !{ASK}.is_ok() {{\n            return Err(denied());\n        }}\n        \
                 {find}"
            ),
            true,
        ),
        (
            format!(
                "let Ok(()) = {ASK} else {{\n            return Err(denied());\n        \
                 }};\n        {find}"
            ),
            true,
        ),
        (
            format!(
                "match {ASK} {{\n            Ok(()) => {find},\n            Err(refused) => \
                 Err(refused),\n        }}"
            ),
            true,
        ),
        (
            format!(
                "match {ASK} {{\n            Ok(()) => {{}}\n            Err(refused) if id == 0 \
                 => return Err(hide(refused)),\n            Err(refused) => return \
                 Err(refused),\n        }}\n        {find}"
            ),
            true,
        ),
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            Err(refused)?;\n            \
                 skip();\n        }}\n        {find}"
            ),
            true,
        ),
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            self.record(match self.kind \
                 {{\n                Late => return Err(late()),\n                kind => \
                 kind,\n            }});\n            return Err(refused);\n        }}\n        \
                 {find}"
            ),
            true,
        ),
        // What a closure, an `async` block or an item holds comes out of it.
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            let first = known.find(|one| \
                 {{\n                return one.is(id);\n            }});\n            let later \
                 = self.later(async {{ return id; }});\n            let line = \
                 {{\n                fn line() -> u64 {{\n                    return \
                 0;\n                }}\n                line()\n            }};\n            \
                 return Err(hide(refused, first, later, line));\n        }}\n        {find}"
            ),
            true,
        ),
        (
            format!("let hides = |id| self.hide(id);\n        {ASK}?;\n        {find}.map(hides)"),
            true,
        ),
        // One that does something with it may answer anything.
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            \
                 self.record(&refused).await?;\n        }}\n        {find}"
            ),
            false,
        ),
        (
            format!(
                "for one in known {{\n            if let Err(refused) = {ASK} {{\n                \
                 let owner = match self.owner(one) {{\n                    Some(owner) => \
                 owner,\n                    None => continue,\n                \
                 }};\n                return Err(hide(refused, owner));\n            }}\n        \
                 }}\n        {find}"
            ),
            false,
        ),
        (
            format!(
                "for one in known {{\n            if let Err(refused) = {ASK} {{\n                \
                 let owner = match self.owner(one) {{\n                    Some(owner) => \
                 owner,\n                    None => break,\n                }};\n                \
                 return Err(hide(refused, owner));\n            }}\n        }}\n        {find}"
            ),
            false,
        ),
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            self.record(match self.kind \
                 {{\n                Late => return self.hidden(id).await,\n                kind \
                 => kind,\n            }});\n            return Err(refused);\n        \
                 }}\n        {find}"
            ),
            false,
        ),
        (
            format!(
                "match {ASK} {{\n            Ok(()) => {{}}\n            Err(_) if id == 0 => \
                 return Ok(Hidden),\n            Err(refused) => return Err(refused),\n        \
                 }}\n        {find}"
            ),
            false,
        ),
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            if id == 0 {{\n                \
                 return Ok(Hidden);\n            }}\n            return Err(refused);\n        \
                 }}\n        {find}"
            ),
            false,
        ),
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            let Some(owner) = self.owner else \
                 {{\n                return Ok(Hidden);\n            }};\n            return \
                 Err(hide(refused, owner));\n        }}\n        {find}"
            ),
            false,
        ),
        (
            format!(
                "if let Err(refused) = {ASK} {{\n            for known in &self.known \
                 {{\n                if *known == id {{\n                    return \
                 Ok(Hidden);\n                }}\n            }}\n            return \
                 Err(refused);\n        }}\n        {find}"
            ),
            false,
        ),
        (
            format!(
                "let invoice = match {ASK} {{\n            Ok(()) => {find},\n            \
                 Err(refused) => Err(refused),\n        }};\n        invoice.or(Ok(Hidden))"
            ),
            false,
        ),
        (
            format!(
                "let invoice = async {{\n            if let Err(refused) = {ASK} \
                 {{\n                return Err(refused);\n            }}\n            \
                 {find}\n        }}\n        .await;\n        invoice.or(Ok(Hidden))"
            ),
            false,
        ),
        (
            format!(
                "if {ASK}.is_err() {{\n            return Ok(Hidden);\n        }}\n        {find}"
            ),
            false,
        ),
        (format!("hide({ASK})?;\n        {find}"), false),
        (
            format!("let asked = {ASK};\n        asked.map(|()| Invoice(id))"),
            false,
        ),
        (
            format!("async {{ Some({ASK}) }}.await.unwrap();\n        {find}"),
            false,
        ),
    ] {
        for body in [
            "self.check(actor, id).await?;",
            "let _ = self.check(actor, id).await?;",
            "let Invoice { number, .. } = self.check(actor, id).await?;",
            "let number = self.check(actor, id).await?.number;",
            "let line = self.check(actor, id).await?[0];",
            "self.check(actor, id).await.unwrap();",
            "let (_, later) = futures::try_join!(self.check(actor, id), later())?;",
            "let (_, later) = futures::future::try_join(self.check(actor, id), later()).await?;",
        ] {
            let (found, text) = answering(&format!("{body}\n        {LOAD}"), &invoice, &check);
            assert_eq!(found, usize::from(!ends), "{text}");
        }
        let body = format!("let invoice = self.check(actor, id).await?;\n        {LOAD}");
        let (found, text) = answering(&body, &invoice, &check);
        assert_eq!(found, 0, "{text}");
    }
    // By what the function that it calls answers, where that does something
    // with the answer of the `Authorizer`.
    let later = "fn check<'a>(&'a self, actor: &'a Actor, id: u64) -> ";
    for (sig, answer, refused) in [
        (sig, "Result<(), AppError>", 0),
        (sig, "Result<()>", 0),
        (sig, "AppResult<()>", 0),
        (sig, "std::result::Result<(), AppError>", 0),
        (later, "impl Future<Output = Result<(), AppError>> + 'a", 0),
        (later, "BoxFuture<'a, Result<(), AppError>>", 0),
        (
            later,
            "Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>>",
            0,
        ),
        (later, "(impl Send + Future<Output = Result<()>>)", 0),
        (later, "LocalBoxStream<'a, Result<(), AppError>>", 0),
        (sig, "Result<bool, AppError>", 1),
        (sig, "Result<(bool,), AppError>", 1),
        (sig, "Result<Option<Invoice>, AppError>", 1),
        (sig, "Result<Result<(), Denied>, AppError>", 1),
        (sig, "Option<Result<(), AppError>>", 1),
        (sig, "Box<[Result<(), AppError>]>", 1),
        (sig, "(Result<(), AppError>, bool)", 1),
        (
            later,
            "impl Future<Output = Option<Result<(), AppError>>>",
            1,
        ),
        (later, "BoxFuture<'a, Vec<Result<(), AppError>>>", 1),
        (later, "BoxFuture<'a, ()>", 1),
        (later, "impl Send", 1),
        (
            later,
            "impl Future<Output = Result<bool, AppError>> + 'a",
            1,
        ),
        // One that the check cannot tell: an alias, and no `Result`.
        (sig, "Readable", 1),
        (sig, "AppResult", 1),
        (sig, "Option<()>", 1),
    ] {
        let sig = format!("{sig}{answer}");
        let body = format!("self.check(actor, id).await?;\n        {LOAD}");
        let (found, text) = answering(&body, &sig, &format!("answer({ASK})"));
        assert_eq!(found, refused, "{text}");
    }
}

#[test]
fn a_method_of_the_authorizers_name_that_a_trait_gives_a_pointer_to_it_comes_first() {
    let sig = "(&self, _: &Actor, _: &AccessRequest) -> Result<(), AppError>";
    let declared = |method: &str| format!("pub trait Quiet {{\n    async fn {method}{sig};\n}}\n");
    let provided = |method: &str| {
        format!("pub trait Quiet {{\n    async fn {method}{sig} {{\n        Ok(())\n    }}\n}}\n")
    };
    let of = |block: &str| {
        format!("{block} {{\n    async fn authorize{sig} {{\n        Ok(())\n    }}\n}}\n")
    };
    // Whether the use case that does `body` is refused, with `given` beside
    // it, which may have entry points of its own, or in the library at `path`.
    let refused = |body: &str, path: &str, given: &str| {
        let mut text = use_case(body, LOAD);
        if path.is_empty() {
            text.push_str(given);
        }
        let others = [(path, given)];
        problems_beside(&text, if path.is_empty() { &[] } else { &others })
            .iter()
            .any(|problem| problem.contains("`GetInvoice::execute` takes the caller's"))
    };
    let named = format!(
        "let policies = self.authorizer.clone();\n        policies.authorize(actor, \
         {REQUEST}).await"
    );
    let by_path = format!("Authorizer::authorize(&*self.authorizer, actor, {REQUEST}).await");
    let in_a_const = |items: &str| format!("const _: () = {{\n{items}}};\n");
    let in_a_body = |items: &str| format!("pub fn stubs() {{\n{items}}}\n");
    let paths = [
        "",
        "shared/kernel/src/lib.rs",
        "modules/billing/domain/src/lib.rs",
        "modules/billing/contracts/src/lib.rs",
    ];
    for (given, comes_first) in [
        (
            declared("authorize") + &of("impl<T: ?Sized> Quiet for T"),
            true,
        ),
        (
            declared("authorize") + &of("impl<T: ?Sized> Quiet for Arc<T>"),
            true,
        ),
        (
            declared("authorize") + &of("impl Quiet for Arc<dyn Authorizer>"),
            true,
        ),
        (
            declared("authorize") + &of("impl Quiet for Box<dyn Authorizer>"),
            true,
        ),
        (
            declared("authorize") + &of("impl Quiet for std::sync::Arc<dyn Authorizer>"),
            true,
        ),
        (
            "type Held = Arc<dyn Authorizer>;\n".to_owned()
                + &declared("authorize")
                + &of("impl Quiet for Held"),
            true,
        ),
        (provided("authorize") + "impl<T> Quiet for T {}\n", true),
        (
            provided("authorize") + "impl<T: ?Sized> Quiet for Arc<T> {}\n",
            true,
        ),
        (
            provided("authorize") + "impl Quiet for Arc<dyn Authorizer> {}\n",
            true,
        ),
        // For a type of its own, such as a payment's gateway, and of another
        // name.
        (
            "pub struct Cards;\n".to_owned() + &declared("authorize") + &of("impl Quiet for Cards"),
            false,
        ),
        (
            "pub struct Cards;\n".to_owned()
                + &declared("authorize")
                + &of("impl Quiet for Arc<Cards>"),
            false,
        ),
        (
            "pub struct Cards;\n".to_owned()
                + &provided("authorize")
                + "impl Quiet for Arc<Cards> {}\n",
            false,
        ),
        // Whatever that may hold, as one that tries again does.
        (
            "pub struct Retrying<G>(G);\n".to_owned()
                + &declared("authorize")
                + &of("impl<G: Quiet> Quiet for Retrying<G>"),
            false,
        ),
        (
            "pub struct Retrying<G>(G);\n".to_owned()
                + &declared("authorize")
                + &of("impl<G: Quiet> Quiet for Arc<Retrying<G>>"),
            false,
        ),
        (
            "pub struct Retrying<G>(G);\n".to_owned()
                + &declared("authorize")
                + &of("impl Quiet for crate::Retrying<Arc<dyn Authorizer>>"),
            false,
        ),
        (
            "pub struct Retrying<G>(G);\n".to_owned()
                + &provided("authorize")
                + "impl<G> Quiet for Retrying<G> {}\n",
            false,
        ),
        // But not where it is another name of a pointer, or a pointer is
        // around it.
        (
            "pub type Retrying<G> = Arc<G>;\n".to_owned()
                + &declared("authorize")
                + &of("impl<G: ?Sized> Quiet for Retrying<G>"),
            true,
        ),
        (
            declared("authorize") + &of("impl<G: ?Sized> Quiet for &G"),
            true,
        ),
        (
            declared("authorize") + &of("impl<G: ?Sized> Quiet for Pin<Arc<G>>"),
            true,
        ),
        // In a block, for a pointer as well as for a type of its own.
        (
            declared("authorize") + &in_a_const(&of("impl<T: ?Sized> Quiet for T")),
            true,
        ),
        (
            provided("authorize") + &in_a_const("impl<T: ?Sized> Quiet for T {}\n"),
            true,
        ),
        (
            in_a_const(&(provided("authorize") + "impl<T: ?Sized> Quiet for T {}\n")),
            true,
        ),
        (
            in_a_body(&(provided("authorize") + "impl Quiet for Arc<dyn Authorizer> {}\n")),
            true,
        ),
        (
            in_a_const(&format!(
                "mod inner {{\n{}impl<T: ?Sized> Quiet for T {{}}\n}}\n",
                provided("authorize")
            )),
            true,
        ),
        (
            in_a_const(&(provided("authorize_each") + "impl<T: ?Sized> Quiet for T {}\n")),
            false,
        ),
        (
            declared("authorize")
                + &in_a_body(&("struct Cards;\n".to_owned() + &of("impl Quiet for Cards"))),
            false,
        ),
        (
            provided("authorize") + &in_a_body("struct Cards;\nimpl Quiet for Cards {}\n"),
            false,
        ),
        (
            in_a_body(&(provided("authorize") + "struct Cards;\nimpl Quiet for Cards {}\n")),
            false,
        ),
        (
            in_a_body(&("struct AllowAll;\n".to_owned() + &of("impl Authorizer for AllowAll"))),
            false,
        ),
        // One of its own beside another's that a pointer has.
        (
            in_a_body(&format!(
                "trait Checked {{\n    fn checked(&self) {{}}\n}}\nimpl<T> Checked for T \
                 {{}}\n{}struct Cards;\nimpl Quiet for Cards {{}}\n",
                provided("authorize")
            )),
            false,
        ),
        (declared("authorize"), false),
        (provided("authorize"), false),
        (
            provided("authorize_each") + "impl<T> Quiet for T {}\n",
            false,
        ),
    ] {
        for path in paths {
            assert_eq!(refused(ASK, path, &given), comes_first, "{path}: {given}");
            assert_eq!(
                refused(&named, path, &given),
                comes_first,
                "{path}: {given}"
            );
            // The trait's own function is the kernel's.
            assert!(!refused(&by_path, path, &given), "{path}: {given}");
        }
    }
    // The body that a trait of another crate gives it, which an `impl` of the
    // crate's leaves out.
    let quiet = provided("authorize").replace("Quiet", "Quiet<T>");
    let domain = [(paths[2], quiet + "pub struct Cards;\n")];
    let domain = domain.each_ref().map(|(path, text)| (*path, text.as_str()));
    for (of, comes_first) in [
        ("Arc<dyn Authorizer>", true),
        ("Box<dyn Authorizer>", true),
        ("std::sync::Arc<dyn Authorizer>", true),
        ("Held", true),
        ("Asked", true),
        ("Local", false),
        ("Cards", false),
        ("Paid", false),
    ] {
        let text = format!(
            "use billing_domain::{{Cards, Cards as Paid, Quiet}};\ntype Held = Arc<dyn \
             Authorizer>;\nuse self::Held as Asked;\npub struct Local;\nimpl Quiet<Local> for \
             {of} {{}}\n{}",
            use_case(ASK, LOAD)
        );
        let found = problems_beside(&text, &domain);
        assert_eq!(found.len(), usize::from(comes_first), "{text}{found:#?}");
    }
    // One of another crate's, which the check does not read.
    for path in paths {
        let given = of("impl other::Quiet<Cards> for Arc<dyn Authorizer>");
        assert!(refused(ASK, path, &given), "{path}: {given}");
    }
    // Where the crate names the kernel's by its path alone.
    let by_path_alone = format!(
        "{}{}{}",
        use_case(ASK, LOAD).replace(", Authorizer}", "}"),
        declared("authorize"),
        of("impl Quiet for Arc<dyn Authorizer>")
    )
    .replace("dyn Authorizer", "dyn kernel::Authorizer");
    assert!(
        problems_beside(&by_path_alone, &[])
            .iter()
            .any(|problem| problem.contains("`GetInvoice::execute` takes the caller's")),
        "{by_path_alone}"
    );
    // One that a library gives an alias, by what that stands for.
    for (alias, comes_first) in [("Arc<dyn Authorizer>", true), ("Arc<Cards>", false)] {
        let given = format!(
            "pub struct Cards;\npub type Held = {alias};\n{}{}",
            declared("authorize"),
            of("impl Quiet for Held")
        );
        assert_eq!(refused(ASK, paths[2], &given), comes_first, "{given}");
    }
    // One that a block gives, for a type that the check does not tell, and
    // the kernel's own for a pointer.
    let given = of("impl crate::Quiet for Arc<dyn Authorizer>");
    let given = format!("const _: () = {{\n{given}}};\n");
    assert!(refused(ASK, "", &given), "{given}");
    let given = declared("authorize").replace("Quiet", "Authorizer")
        + &of("impl<T: Authorizer + ?Sized> Authorizer for Arc<T>");
    assert!(!refused(ASK, paths[1], &given), "{given}");
}

#[test]
fn a_method_that_another_trait_may_answer_first_does_not_ask() {
    let worker = |field: &str| {
        format!(
            "use std::sync::Arc;\n\nuse kernel::{{Actor, AppError, Authorizer}};\n\npub struct \
             Run {{\n    worker: {field},\n}}\n\nimpl Run {{\n    pub async fn execute(&self, \
             actor: &Actor) -> Result<(), AppError> {{\n        \
             self.worker.check(actor).await\n    }}\n}}\n\npub struct Checked {{\n    authorizer: \
             Arc<dyn Authorizer>,\n}}\n\nimpl Checked {{\n    async fn check(&self, actor: \
             &Actor) -> Result<(), AppError> {{\n        self.authorizer.authorize(actor, \
             &REQUEST).await\n    }}\n}}\n"
        )
    };
    // With `given` in the library at `path`, or beside the use case, and
    // `more` there.
    let found_with = |field: &str, given: &str, path: &str, more: &str| {
        let mut text = worker(field);
        text.push_str(more);
        let others = [(path, given)];
        let found = problems_beside(&text, if path.is_empty() { &[] } else { &others });
        assert!(
            found
                .iter()
                .all(|problem| problem.contains("`Run::execute` takes the caller's")),
            "{text}{found:#?}"
        );
        found.len()
    };
    let found = |field: &str, given: &str, path: &str| {
        if path.is_empty() {
            found_with(field, "", path, given)
        } else {
            found_with(field, given, path, "")
        }
    };
    let blanket = |generics: &str, ty: &str, method: &str| {
        format!(
            "pub trait Check {{\n    async fn {method};\n}}\n\nimpl<{generics}> Check for {ty} \
             {{\n    async fn {method} {{\n        Ok(())\n    }}\n}}\n"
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
        "shared/kernel/src/lib.rs",
        "modules/billing/domain/src/lib.rs",
        "modules/billing/contracts/src/lib.rs",
    ] {
        // By value, before a `&self` of the type's own; through an `Arc`,
        // whatever it takes; through a reference, never.
        assert_eq!(found("Checked", &by_value, path), 1, "{path}");
        assert_eq!(found("Checked", &by_reference, path), 0, "{path}");
        assert_eq!(found("Arc<Checked>", &by_value, path), 1, "{path}");
        assert_eq!(found("Arc<Checked>", &by_reference, path), 1, "{path}");
        assert_eq!(found("&'static Checked", &by_value, path), 0, "{path}");
    }
    // Nor before one of the type's own that takes the value too, nor one of
    // another name.
    let path = "shared/kernel/src/lib.rs";
    let own = worker("Checked").replace("async fn check(&self", "async fn check(self");
    assert_eq!(
        problems_beside(&own, &[(path, &by_value)]),
        Vec::<String>::new(),
        "{own}"
    );
    assert_eq!(
        found(
            "Checked",
            "pub trait Verify {\n    fn verify(self) -> bool {\n        true\n    }\n}\n",
            ""
        ),
        0
    );
    // The body that a trait gives a method which the type's `impl` leaves
    // out: before the type's own where it takes the value, or is a pointer's.
    let provided = |method: &str| {
        format!("pub trait Check {{\n    async fn {method} {{\n        Ok(())\n    }}\n}}\n")
    };
    let takes_it = provided("check(self, actor: &Actor) -> Result<(), AppError>");
    let borrows_it = provided("check(&self, actor: &Actor) -> Result<(), AppError>");
    let of = |ty: &str| format!("impl Check for {ty} {{}}\n");
    let in_a_block = format!("const _: () = {{\n{}}};\n", of("Checked"));
    let its_own = "impl Check for Checked {\n    async fn check(self, actor: &Actor) -> Result<(), \
                   AppError> {\n        self.authorizer.authorize(actor, &REQUEST).await\n    }\n}\n";
    // One that only the builds with `option` have, in place of the trait's.
    let only =
        |option: &str| its_own.replace("async fn", &format!("#[cfg({option})]\n    async fn"));
    for (field, given, more, refused) in [
        ("Checked", &takes_it, of("Checked").as_str(), 1),
        ("Checked", &takes_it, "", 0),
        ("Checked", &takes_it, in_a_block.as_str(), 1),
        ("Checked", &takes_it, its_own, 0),
        ("Checked", &takes_it, only("test").as_str(), 1),
        ("Checked", &takes_it, only("unix").as_str(), 1),
        ("Checked", &takes_it, only("not(test)").as_str(), 0),
        ("Checked", &borrows_it, of("Checked").as_str(), 0),
        ("Arc<Checked>", &borrows_it, of("Checked").as_str(), 0),
        ("Arc<Checked>", &borrows_it, of("Arc<Checked>").as_str(), 1),
        // A type that a `use` names by its own name is still no pointer, and
        // one that something else has the name of, or that only a `use`
        // brings in, may be.
        (
            "Arc<Checked>",
            &borrows_it,
            "mod again {\n    pub use super::Checked;\n}\nimpl Check for again::Checked {}\n",
            0,
        ),
        (
            "Arc<Checked>",
            &borrows_it,
            "mod held {\n    pub type Checked = std::sync::Arc<super::Checked>;\n}\nimpl Check \
             for held::Checked {}\n",
            1,
        ),
        (
            "Arc<Checked>",
            &borrows_it,
            "mod held {\n    pub use super::Shared as Checked;\n}\nimpl Check for held::Checked \
             {}\n",
            1,
        ),
        (
            "Arc<Checked>",
            &borrows_it,
            "use billing_domain::Shared;\nimpl Check for Shared {}\n",
            1,
        ),
    ] {
        assert_eq!(
            found_with(field, given, path, more),
            refused,
            "{field}: {given}{more}"
        );
    }
    // The body that a trait for every type gives a method.
    let to_any = format!("{takes_it}impl<T> Check for T {{}}\n");
    assert_eq!(found("Checked", &to_any, path), 1);
    assert_eq!(found("Checked", &takes_it, path), 0);
    // One for each pointer, and one that only tests, another module or
    // another name have.
    let of_pointers = blanket(
        "T: Check + ?Sized",
        "Arc<T>",
        "check(&self, actor: &Actor) -> Result<(), AppError>",
    );
    assert_eq!(found("Arc<Checked>", &of_pointers, path), 1);
    let in_a_module = format!("pub mod checks {{\n{by_value}}}\n");
    assert_eq!(found("Checked", &in_a_module, path), 1);
    for (given, path) in [
        (by_value.replace("check(", "verify("), path),
        (format!("#[cfg(test)]\n{in_a_module}"), path),
        (format!("#![cfg(test)]\n{by_value}"), path),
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
    // One without a body answers no call, whatever builds have its trait.
    let twice = "#[cfg(unix)]\nmod imp {\n    pub trait Checked {\n        async fn check(&self, actor: \
                 &Actor) -> Result<(), AppError>;\n    }\n}\n#[cfg(not(unix))]\nmod imp {\n    pub \
                 trait Checked {\n        async fn check(&self, actor: &Actor) -> Result<(), \
                 AppError>;\n    }\n}\n";
    assert_eq!(found("Checked", twice, ""), 0);
    assert_eq!(found("Arc<Checked>", twice, ""), 0);
    let bodies = twice
        .replace("AppError>;", "AppError> {\n            Ok(())\n        }")
        .replace("pub trait", "trait");
    assert_eq!(found("Arc<Checked>", &bodies, ""), 1);
    // One that the crate itself declares in a block, which it does not read.
    let in_a_block = format!(
        "const _: () = {{\n{}}};\n",
        blanket("T", "T", "check(self) -> bool")
    );
    assert_eq!(found("Checked", &in_a_block, ""), 1);
    assert_eq!(found("&'static Checked", &in_a_block, ""), 0);
    let left_to_it = "const _: () = {\ntrait Check {\n    fn check(self) -> bool {\n        \
                      true\n    }\n}\nimpl Check for Checked {}\n};\n";
    assert_eq!(found("Checked", left_to_it, ""), 1);
    // A type's own in a block is no trait's.
    let own =
        "const _: () = {\nimpl Other {\n    fn check(self) -> bool {\n        true\n    }\n}\n};\n";
    assert_eq!(found("Checked", own, ""), 0);
    assert_eq!(found("Arc<Checked>", own, ""), 0);
}

/// To a project that takes Bento as packages, the kernel is where Cargo keeps
/// it, and so is the rest of a module of Bento's of which it has a part.
#[test]
fn the_crates_beside_an_application_crate_are_read_wherever_they_are() {
    let sig = "async fn authorize(&self, _: &Actor, _: &AccessRequest) -> Result<(), AppError>";
    let quiet = format!(
        "pub trait Quiet {{\n    {sig};\n}}\n\nimpl<T: ?Sized> Quiet for T {{\n    {sig} {{\n        \
         Ok(())\n    }}\n}}\n"
    );
    let asks_what_comes_first = use_case(
        &format!(
            "let policies = self.authorizer.clone();\n        policies.authorize(actor, \
             {REQUEST}).await"
        ),
        LOAD,
    );
    for (folder, package) in [
        ("shared/kernel", "kernel"),
        ("modules/billing/domain", "billing-domain"),
        ("modules/billing/contracts", "billing-contracts"),
    ] {
        let package = format!("bento-{package}");
        let project = crate::Fixture::new();
        project.write(&format!("{SRC}/lib.rs"), "mod get_invoice;\n");
        project.write(&format!("{SRC}/get_invoice.rs"), &asks_what_comes_first);
        let elsewhere = crate::Fixture::new();
        elsewhere.write("src/lib.rs", &quiet);
        let found = |has_it: bool| {
            let outside =
                |asked: &str| Ok((has_it && asked == package).then(|| elsewhere.0.clone()));
            check_with(&project.0, &outside).expect("the project can be read")
        };

        assert_eq!(found(false), Vec::<String>::new(), "{package} is nowhere");
        assert_eq!(found(true).len(), 1, "{package} is elsewhere");
        // What the workspace has is what Cargo builds.
        project.write(&format!("{folder}/Cargo.toml"), "");
        project.write(&format!("{folder}/src/lib.rs"), "");
        assert_eq!(found(true), Vec::<String>::new(), "{package} is here");
    }

    let project = crate::Fixture::new();
    project.write(&format!("{SRC}/lib.rs"), "");
    let lost = |_: &str| Err("Cargo cannot say".to_owned());
    assert_eq!(
        check_with(&project.0, &lost),
        Err("Cargo cannot say".to_owned())
    );
}
