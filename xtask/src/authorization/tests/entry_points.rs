//! Which functions are entry points of a use case, and what may hold one
//! that the check does not read (#264).

use super::*;

/// Asserts that a use case which `write` gives a body is refused as one that
/// never asks where it does not, and passes where it asks.
#[track_caller]
fn assert_checked(write: impl Fn(&str) -> String, others: &[(&str, &str)]) {
    let never = write(LOAD);
    let found = problems_beside(&never, others);
    assert!(
        found.len() == 1 && found[0].contains("::execute` takes the caller's `Actor` but never"),
        "{never}{found:#?}"
    );
    let asks = write(ASK);
    assert_eq!(
        problems_beside(&asks, others),
        Vec::<String>::new(),
        "{asks}"
    );
}

#[test]
fn an_actor_is_the_callers_by_any_name_and_in_any_type_that_names_it() {
    let own = |header: &str, generics: &str, ty: &str, clause: &str| {
        let (header, generics) = (header.to_owned(), generics.to_owned());
        let (ty, clause) = (ty.to_owned(), clause.to_owned());
        move |body: &str| {
            format!(
                "{header}\n{}",
                use_case(body, LOAD).replacen(
                    "execute(&self, actor: &Actor, id: u64) -> Result<(), AppError>",
                    &format!(
                        "execute{generics}(&self, actor: {ty}, id: u64) -> \
                             Result<(), AppError>{clause}"
                    ),
                    1
                )
            )
        }
    };
    for (header, generics, ty, clause) in [
        // Another name for it: a `use`'s, one after another, a type alias's,
        // of a reference to it or of a type that holds one, too.
        ("use kernel::Actor as Caller;", "", "&Caller", ""),
        (
            "use kernel::Actor as Person;\nuse self::Person as Caller;",
            "",
            "&Caller",
            "",
        ),
        ("type Caller = Actor;", "", "&Caller", ""),
        ("type Caller = kernel::Actor;", "", "Arc<Caller>", ""),
        ("type Caller<'a> = &'a Actor;", "", "Caller<'_>", ""),
        ("type Caller<'a> = Option<&'a Actor>;", "", "Caller<'_>", ""),
        // A type that holds it, in a field of its own too.
        (
            "pub struct Command {\n    pub actor: Actor,\n}",
            "",
            "Command",
            "",
        ),
        (
            "pub struct Command<'a>(pub &'a Actor, u64);",
            "",
            "&Command<'_>",
            "",
        ),
        (
            "pub enum Command {\n    Get { id: u64 },\n    By(Actor),\n}",
            "",
            "Command",
            "",
        ),
        (
            "pub struct Command {\n    pub caller: Caller,\n}\npub struct Caller(Option<Actor>);",
            "",
            "Command",
            "",
        ),
        (
            "pub struct Command {\n    #[cfg(feature = \"x\")]\n    pub actor: Actor,\n}",
            "",
            "Command",
            "",
        ),
        (
            "pub union Command {\n    pub actor: ManuallyDrop<Actor>,\n    pub id: u64,\n}",
            "",
            "Command",
            "",
        ),
        // By what a parameter of its own defaults to.
        (
            "pub struct Command<A = Actor> {\n    pub by: A,\n}",
            "",
            "Command",
            "",
        ),
        (
            "pub enum Command<A = Actor> {\n    By(A),\n}",
            "",
            "&Command",
            "",
        ),
        ("type Caller<A = Actor> = Option<A>;", "", "Caller", ""),
        ("", "", "Option<&Actor>", ""),
        ("", "", "Option<&kernel::Actor>", ""),
        ("", "", "std::borrow::Cow<'_, Actor>", ""),
        ("", "", "&[Actor]", ""),
        ("", "", "(&Actor, bool)", ""),
        // One that gives it, by a bound.
        ("", "", "impl AsRef<Actor>", ""),
        ("", "", "&(dyn AsRef<Actor> + Sync)", ""),
        ("", "<A: AsRef<Actor>>", "A", ""),
        ("", "<A: std::borrow::Borrow<Actor> + Sync>", "&A", ""),
        ("", "<A>", "&A", " where A: AsRef<Actor> + Sync"),
        ("", "<A>", "A", " where for<'a> &'a A: Into<&'a Actor>"),
        ("", "<A>", "A", " where Arc<A>: AsRef<Actor>"),
        (
            "",
            "<A: Named>",
            "A::Caller",
            " where A::Caller: AsRef<Actor>",
        ),
        ("use kernel::Actor as Caller;", "", "impl Into<Caller>", ""),
        (
            "pub trait Named {\n    type Caller: AsRef<Actor>;\n}",
            "<A: Named>",
            "&A::Caller",
            "",
        ),
        // Or by a function that answers it.
        ("", "", "impl FnOnce() -> Actor", ""),
        ("", "", "&(dyn Fn(u64) -> Option<Actor> + Sync)", ""),
        ("", "", "fn() -> Actor", ""),
        ("", "<A: Fn() -> Actor>", "A", ""),
        ("type Caller = dyn Fn() -> Actor;", "", "&Caller", ""),
        ("pub trait Caller: Fn() -> Actor {}", "", "impl Caller", ""),
        // What a macro writes may be any type, and a name that is not all
        // ASCII may be another of them: the check does not normalize it.
        ("", "", "caller!()", ""),
        ("use kernel::Actor as Us\u{e9};", "", "&Use\u{301}", ""),
    ] {
        assert_checked(own(header, generics, ty, clause), &[]);
    }

    // One whose trait gives it, by a name, a bound or a trait that has it.
    let caller = "pub trait Caller {\n    fn actor(&self) -> &Actor;\n}";
    for (more, generics, ty) in [
        ("", "", "&impl Caller"),
        ("", "", "Arc<dyn Caller>"),
        ("", "<C: Caller>", "C"),
        ("pub trait Request: Caller {}", "", "&impl Request"),
        ("use self::Caller as Person;", "", "&dyn Person"),
        ("type Person = dyn Caller;", "", "&Person"),
    ] {
        assert_checked(own(&format!("{caller}\n{more}"), generics, ty, ""), &[]);
    }
    for given in [
        "pub trait Caller {\n    fn command(&self) -> Option<Command>;\n}\npub struct \
         Command(Actor);",
        "pub trait Caller {\n    async fn actor(&self) -> Result<Actor, AppError>;\n}",
    ] {
        assert_checked(own(given, "", "&impl Caller", ""), &[]);
        let domain = [("modules/billing/domain/src/lib.rs", given)];
        assert_checked(
            own("use billing_domain::Caller;", "", "&impl Caller", ""),
            &domain,
        );
    }

    // Where the crate names the kernel's by its path alone.
    assert_checked(
        |body| {
            let text = own(caller, "", "&impl Caller", "")(body);
            text.replace("{Actor, ", "{")
                .replace("&Actor", "&kernel::Actor")
        },
        &[],
    );

    // One that a method of its own, or of a trait's `impl`, gives it from.
    for given in [
        "impl Session {\n    pub fn actor(&self) -> &Actor {\n        &self.0\n    }\n}",
        "impl Session {\n    pub fn caller(self) -> Option<Command> {\n        None\n    }\n}\npub \
         struct Command(Actor);",
        "impl Into<Actor> for Session {\n    fn into(self) -> Actor {\n        \
         Actor::user(self.0)\n    }\n}",
        "impl crate::Caller for crate::Session {\n    #[cfg(feature = \"x\")]\n    fn \
         actor(self: &Arc<Self>) -> Actor {\n        Actor::user(self.0)\n    }\n}",
    ] {
        let given = format!("pub struct Session(Uuid);\n\n{given}");
        assert_checked(own(&given, "", "&Session", ""), &[]);
        assert_checked(
            own("use billing_domain::Session;", "", "Session", ""),
            &[("modules/billing/domain/src/lib.rs", &given)],
        );
    }

    // A type of another crate that is of one gives it by that one's name, and
    // so does one that a `use` or an alias names.
    for (given, ty) in [
        ("impl Caller for Option<Session> {", "Option<Session>"),
        ("impl Caller for std::sync::Arc<Session> {", "Arc<Session>"),
        ("impl Caller for Vec<Option<self::Session>> {", "&[Session]"),
        ("impl Caller for &Session {", "&Session"),
        ("impl<'a> Caller for &'a mut Session {", "&mut Session"),
        ("impl Caller for [Session] {", "&[Session]"),
        ("impl<T> Caller for Request<T> {", "&Request<u64>"),
        ("type Held = Option<Uuid>;\nimpl Caller for Held {", "Held"),
        (
            "use billing_domain::Token as Held;\nimpl Caller for Held {",
            "Held",
        ),
    ] {
        let given = format!(
            "pub struct Session(Uuid);\npub struct Request<T>(T);\n\n{given}\n    fn actor(&self) \
             -> Actor {{\n        Actor::user(self.0)\n    }}\n}}"
        );
        assert_checked(own(&given, "", ty, ""), &[]);
    }

    // `self` may hold it, by its type's arguments and parts too, and by what
    // a trait's method gives.
    for (types, block, takes) in [
        (
            "pub struct Request<A> {\n    by: A,\n    authorizer: Arc<dyn Authorizer>,\n}",
            "impl Request<Actor> {\n    pub ",
            "&self",
        ),
        (
            "pub struct Request<A> {\n    by: A,\n    authorizer: Arc<dyn Authorizer>,\n}",
            "impl<A: AsRef<Actor>> Queries for Request<A> {\n    ",
            "self: Arc<Self>",
        ),
        ("", "impl Queries for (Actor, Ports) {\n    ", "&self"),
        (
            "pub struct Request {\n    by: Actor,\n}",
            "impl Queries for Request {\n    ",
            "this: &Self",
        ),
        (
            "pub struct Request {\n    by: Actor,\n}",
            "impl Queries for Request {\n    ",
            "this: Arc<Self>",
        ),
        (
            "",
            "pub trait Queries {\n    fn actor(&self) -> &Actor;\n\n    ",
            "&self",
        ),
    ] {
        assert_checked(
            |body| {
                let body = body.replace(
                    "self.authorizer.authorize(",
                    "Authorizer::authorize(authorizer, ",
                );
                format!(
                    "use std::sync::Arc;\n\nuse kernel::{{Actor, AppError, \
                     Authorizer}};\n\n{types}\n\n{block}async fn execute({takes}, id: u64) -> \
                     Result<(), AppError> {{\n        {body}\n    }}\n}}\n"
                )
            },
            &[],
        );
    }
    assert_checked(
        |body| {
            use_case(body, LOAD)
                .replace(
                    "pub struct GetInvoice {",
                    "pub struct GetInvoice {\n    actor: Actor,",
                )
                .replacen("actor: &Actor, ", "", 1)
                .replace("    async fn check", "    #[cfg(test)]\n    async fn check")
        },
        &[],
    );

    // The generics of the `impl` around it give it one too, and so does an
    // associated type.
    for (block, ty) in [
        ("impl<A: AsRef<Actor>> Get<A> for GetInvoice {", "A"),
        (
            "impl<A> Get<A> for GetInvoice where A: AsRef<Actor> {",
            "&A",
        ),
        (
            "impl Get for GetInvoice {\n    type Caller = Actor;\n",
            "&Self::Caller",
        ),
    ] {
        assert_checked(
            |body| {
                format!(
                    "use std::sync::Arc;\n\nuse kernel::{{Actor, AppError, Authorizer}};\n\npub \
                     struct GetInvoice {{\n    authorizer: Arc<dyn Authorizer>,\n    invoices: \
                     Arc<dyn InvoiceRepository>,\n}}\n\n{block}\n    async fn execute(&self, \
                     actor: {ty}, id: u64) -> Result<(), AppError> {{\n        {body}\n    }}\n}}\n"
                )
            },
            &[],
        );
    }

    // One that a crate that the application crate may use gives.
    for (given, path) in [
        (
            "pub use kernel::Actor as Caller;",
            "modules/billing/domain/src/lib.rs",
        ),
        (
            "pub type Caller = Actor;",
            "modules/billing/contracts/src/caller.rs",
        ),
        ("pub type Caller = Actor;", "shared/kernel/src/caller.rs"),
    ] {
        let lib = path.replace("caller.rs", "lib.rs");
        let library = [(lib.as_str(), "pub mod caller;"), (path, given)];
        assert_checked(
            own("use elsewhere::Caller;", "", "&Caller", ""),
            &library[usize::from(lib == path)..],
        );
        // Not where the crate has it only in builds with `test`, or not.
        for declares in ["#[cfg(test)]\nmod caller;", "pub mod other;"] {
            if lib != path {
                let text = own("use elsewhere::Caller;", "", "&Caller", "")(LOAD);
                let found = problems_beside(&text, &[(&lib, declares), (path, given)]);
                assert_eq!(found, Vec::<String>::new(), "{declares}");
            }
        }
    }

    // What takes an actor in turn is not one, nor is what is only named so.
    for ty in [
        "impl Fn(&Actor) -> bool",
        "&(dyn Fn(&Actor) -> bool + Sync)",
        "fn(&Actor) -> bool",
        "Checks",
        "Ids",
        "Command",
        "&impl Asks",
        "&Ports",
        "ActorId",
        "&str",
        "&Us\u{e9}",
        // One that finds it, or makes one, from what it is given; one that
        // only tests give it from; and another type of a type, or a pointer to
        // another, than that which gives it.
        "&Sessions",
        "Arc<str>",
        "Option<u32>",
        "DateTime<Utc>",
        "Order",
        "T",
    ] {
        // Nor what only tests give one, nor a type that holds a port which
        // gives one.
        let types = "pub struct Checks {\n    allowed: fn(&Actor) -> bool,\n}\npub struct Ids \
                     {\n    #[cfg(test)]\n    actor: Actor,\n    id: u64,\n}\npub enum Command \
                     {\n    #[cfg(test)]\n    By(Actor),\n    Get(u64),\n}\npub trait Asks {\n    \
                     fn ask(&self, actor: &Actor) -> bool;\n    #[cfg(test)]\n    fn actor(&self) \
                     -> Actor;\n}\npub trait Callers {\n    fn find(&self, id: u64) -> \
                     Option<Actor>;\n}\npub struct Ports {\n    callers: Arc<dyn Callers>,\n    \
                     find: fn(u64) -> Option<Actor>,\n    made: Box<dyn Fn(u64) -> Actor + \
                     Sync>,\n}\npub struct Sessions;\nimpl Sessions {\n    pub async fn \
                     find(&self, token: &str) -> Option<Actor> {\n        None\n    }\n    pub fn \
                     of(id: Uuid) -> Actor {\n        Actor::user(id)\n    }\n    pub fn new() -> \
                     Self {\n        Self\n    }\n    #[cfg(test)]\n    fn admin(&self) -> Actor \
                     {\n        Actor::user(ADMIN)\n    }\n}\npub struct Session(Uuid);\nimpl \
                     Caller for Arc<Session> {\n    fn actor(&self) -> Actor {\n        \
                     Actor::user(self.0)\n    }\n}\nuse std::option::Option;\nimpl Caller for \
                     Option<Session> {\n    fn actor(&self) -> Actor {\n        GUEST\n    \
                     }\n}\nimpl<T: AsRef<Actor>> Caller for T {\n    fn actor(&self) -> Actor \
                     {\n        self.as_ref().clone()\n    }\n}\npub struct Order;\npub struct \
                     Request<T>(T);\nimpl Caller for Request<Order> {\n    fn actor(&self) -> \
                     Actor {\n        GUEST\n    }\n}";
        let generics = if ty == "T" { "<T>" } else { "" };
        let text = own(types, generics, ty, "")(LOAD);
        assert_eq!(problems_beside(&text, &[]), Vec::<String>::new(), "{text}");
    }
    // Nor does what a name that is not all ASCII may be, where it is another.
    let text = own("use kernel::Actor as Us\u{e9};", "", "&Ledger", "")(LOAD);
    assert_eq!(problems_beside(&text, &[]), Vec::<String>::new(), "{text}");
    // Nor does a function that takes no value of its type, where that holds
    // one, or a value of a type that holds none.
    for (field, takes) in [("by: Actor", "id: u64"), ("by: u64", "other: Self")] {
        let text = format!(
            "use kernel::{{Actor, AppError}};\n\npub struct Request {{\n    {field},\n}}\n\nimpl \
             Request {{\n    pub async fn read({takes}) -> Result<(), AppError> {{\n        \
             Ok(())\n    }}\n}}\n"
        );
        assert_eq!(problems_beside(&text, &[]), Vec::<String>::new(), "{text}");
    }
}

#[test]
fn a_function_that_returns_a_future_is_an_entry_point() {
    let returning = |header: &str, returned: &str, wrap: &str| {
        let (header, returned) = (header.to_owned(), returned.to_owned());
        let wrap = wrap.to_owned();
        move |body: &str| {
            format!(
                "{header}\n{}",
                use_case(&wrap.replace("BODY", body), LOAD).replacen(
                    "pub async fn execute(&self, actor: &Actor, id: u64) -> Result<(), AppError>",
                    &format!(
                        "pub fn execute<'a>(&'a self, actor: &'a Actor, id: u64) -> {returned}"
                    ),
                    1
                )
            )
        }
    };
    let boxed = "Box::pin(async move { BODY })";
    for (header, returned, wrap) in [
        (
            "",
            "impl Future<Output = Result<(), AppError>> + 'a",
            "async move { BODY }",
        ),
        ("", "BoxFuture<'a, Result<(), AppError>>", boxed),
        (
            "",
            "Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>>",
            boxed,
        ),
        (
            "use futures::future::BoxFuture as Boxed;",
            "Boxed<'a, Result<(), AppError>>",
            boxed,
        ),
        (
            "type Answer<'a> = Pin<Box<dyn Future<Output = Result<(), AppError>> + Send + 'a>>;",
            "Answer<'a>",
            boxed,
        ),
        // A stream does its work later too.
        (
            "",
            "impl Stream<Item = Result<(), AppError>> + 'a",
            "futures::stream::once(async move { BODY })",
        ),
        ("", "BoxStream<'a, Result<(), AppError>>", boxed),
    ] {
        assert_checked(returning(header, returned, wrap), &[]);
    }

    // One that returns a value reads nothing: a use case's ports are async.
    let value = returning("", "Option<u64>", "actor.user_id()")(LOAD);
    assert_eq!(
        problems_beside(&value, &[]),
        Vec::<String>::new(),
        "{value}"
    );
}

/// `GetInvoice`, whose own `execute` asks, then `item`.
fn and(item: &str) -> String {
    format!("{}\n{item}\n", use_case(ASK, LOAD))
}

#[test]
fn an_entry_point_declared_in_a_block_is_refused_with_how_to_fix_it() {
    let inherent = "\
impl GetInvoice {
    pub async fn preview(&self, actor: &Actor, id: u64) -> Result<(), AppError> {
        self.invoices.find(id).await.map(|_| ())
    }
}
";
    let of_a_trait = inherent
        .replace("impl GetInvoice", "impl Previews for GetInvoice")
        .replace("pub async", "async");
    let provided = inherent
        .replace("impl GetInvoice", "pub trait Previews")
        .replace("pub async", "async");
    let in_a_const = |inner: &str| and(&format!("const _: () = {{\n{inner}}};"));
    let asks = inherent.replace("self.invoices.find(id).await.map(|_| ())", ASK);
    for (text, name) in [
        (in_a_const(inherent), "GetInvoice"),
        (in_a_const(&of_a_trait), "GetInvoice"),
        (in_a_const(&provided), "Previews"),
        // One that asks is refused too: the check reads none there.
        (in_a_const(&asks), "GetInvoice"),
        (
            and(&format!("static READY: bool = {{\n{inherent}true\n}};")),
            "GetInvoice",
        ),
        (and(&format!("fn install() {{\n{inherent}}}")), "GetInvoice"),
        // Deeper: in a block of a body, in a nested function's, in a module
        // declared there, in a method's and in an associated constant's.
        (
            and(&format!(
                "fn install(on: bool) {{\nif on {{\n{inherent}}}\n}}"
            )),
            "GetInvoice",
        ),
        (
            and(&format!("fn install() {{\nfn inner() {{\n{inherent}}}\n}}")),
            "GetInvoice",
        ),
        (
            and(&format!(
                "fn install() {{\nmod inner {{\nuse super::*;\n{inherent}}}\n}}"
            )),
            "GetInvoice",
        ),
        (
            and(&format!(
                "impl Drop for GetInvoice {{\nfn drop(&mut self) {{\n{inherent}}}\n}}"
            )),
            "GetInvoice",
        ),
        (
            and(&format!(
                "impl Named for GetInvoice {{\nconst NAME: &str = {{\n{inherent}\"\"\n}};\n}}"
            )),
            "GetInvoice",
        ),
        (
            and(&format!("struct Ids([u8; {{\n{inherent}2\n}}]);")),
            "GetInvoice",
        ),
        (
            and(&format!(
                "mod inline {{\nconst _: () = {{\n{inherent}}};\n}}"
            )),
            "GetInvoice",
        ),
        // By what `self` holds.
        (
            in_a_const(
                &of_a_trait
                    .replace("for GetInvoice", "for Request<Actor>")
                    .replace("actor: &Actor, ", ""),
            ),
            "Request",
        ),
        (
            in_a_const(&provided.replace("actor: &Actor, ", "").replace(
                "    async fn preview",
                "    fn actor(&self) -> &Actor;\n\n    async fn preview",
            ))
            .replace(
                "const _",
                "pub trait Previews {\n    fn actor(&self) -> &Actor;\n}\nconst _",
            ),
            "Previews",
        ),
        // In a build that has a feature.
        (
            and(&format!(
                "#[cfg(feature = \"x\")]\nconst _: () = {{\n{inherent}}};"
            )),
            "GetInvoice",
        ),
    ] {
        let found = problems_beside(&text, &[]);
        assert_eq!(found.len(), 1, "{text}{found:#?}");
        let line = line_of(&text, "async fn preview");
        assert!(
            found[0].starts_with(&format!(
                "{SRC}/get_invoice.rs:{line}: `{name}::preview` takes the caller's `Actor` in a \
                 block"
            )),
            "{}",
            found[0]
        );
        for advice in [
            "at the top level of its module",
            "(AGENTS.md rule 13)",
            "`// authorization: <reason>`",
        ] {
            assert!(found[0].contains(advice), "{advice}: {}", found[0]);
        }
        // Its exception is named as another's is.
        let excepted = text.replace(
            "    pub async fn preview",
            "    // authorization: only the system calls it\n    pub async fn preview",
        );
        let excepted = excepted.replace(
            "    async fn preview",
            "    // authorization: only the system calls it\n    async fn preview",
        );
        assert_eq!(
            problems_beside(&excepted, &[]),
            Vec::<String>::new(),
            "{excepted}"
        );
    }

    // A module there whose file the check does not read.
    let hidden = "#[path = \"hidden.rs\"]\nmod hidden;\n";
    for item in [
        format!("const _: () = {{\n{hidden}}};"),
        format!("fn install() {{\n{hidden}}}"),
        format!("fn install() {{\nmod inner {{\n{hidden}}}\n}}"),
        format!("fn install() {{\n#[cfg(unix)]\n{hidden}}}"),
    ] {
        let text = and(&item);
        let found = problems_beside(&text, &[]);
        assert_eq!(found.len(), 1, "{text}{found:#?}");
        let line = line_of(&text, "mod hidden;");
        assert!(
            found[0].starts_with(&format!(
                "{SRC}/get_invoice.rs:{line}: the module `hidden` is declared in a block"
            )),
            "{}",
            found[0]
        );
        for advice in [
            "at the top level of its module",
            "(AGENTS.md rule 13)",
            "`// authorization: <reason>`",
        ] {
            assert!(found[0].contains(advice), "{advice}: {}", found[0]);
        }
        let excepted = text
            .replace("#[cfg(unix)]\n", "")
            .replace("#[path", "// authorization: holds no use case\n#[path");
        assert_eq!(
            problems_beside(&excepted, &[]),
            Vec::<String>::new(),
            "{excepted}"
        );
    }
    let of_tests = and(&format!("fn install() {{\n#[cfg(test)]\n{hidden}}}"));
    assert_eq!(problems_beside(&of_tests, &[]), Vec::<String>::new());

    // What no other crate can call, what takes no actor, and what only a
    // build with `test` compiles.
    for text in [
        in_a_const(&inherent.replace("pub async", "async")),
        in_a_const(&inherent.replace("pub async", "pub(crate) async")),
        in_a_const(&inherent.replace("actor: &Actor", "owner: u64")),
        in_a_const(&inherent.replace("impl GetInvoice", "#[cfg(test)]\nimpl GetInvoice")),
        in_a_const(&inherent.replace("    pub async", "    #[cfg(test)]\n    pub async")),
        and(&format!("#[cfg(test)]\nconst _: () = {{\n{inherent}}};")),
        and(&format!(
            "fn install() {{\n#[cfg(test)]\n{{\n{inherent}}}\n}}"
        )),
        and(&format!(
            "fn install() -> [u64; 1] {{\n[#[cfg(test)]\n{{\n{inherent}0\n}}, 1]\n}}"
        )),
        and(&format!(
            "fn install() {{\nmod inner {{\n#[cfg(test)]\n{inherent}}}\n}}"
        )),
        // Nor one that does its work at once.
        in_a_const(
            "impl GetInvoice {\n    pub fn owned_by(&self, actor: &Actor) -> bool {\n        \
             actor.user_id() == self.owner\n    }\n}\n",
        ),
        and(&format!(
            "impl GetInvoice {{\n#[cfg(test)]\nfn install() {{\n{inherent}}}\n#[cfg(test)]\nconst \
             READY: () = {{\n{inherent}}};\n}}"
        )),
        and(&format!(
            "pub trait Install {{\n#[cfg(test)]\nfn install() \
             {{\n{inherent}}}\n#[cfg(test)]\nconst READY: () = {{\n{inherent}}};\n}}"
        )),
        and(
            "fn install() {\npub async fn preview(actor: &Actor) -> Result<(), AppError> {\n\
             Ok(())\n}\n}",
        ),
        and("fn install() {\nstruct Guard;\nimpl Drop for Guard {\nfn drop(&mut self) {}\n}\n}"),
    ] {
        assert_eq!(problems_beside(&text, &[]), Vec::<String>::new(), "{text}");
    }
}

#[test]
fn a_macro_that_may_write_an_entry_point_is_refused_with_how_to_fix_it() {
    for (item, name) in [
        ("use_case!(GetInvoice);", "use_case"),
        (
            "kernel::use_case! {\n    GetInvoice, GET_INVOICE\n}",
            "kernel::use_case",
        ),
        ("include!(\"use_cases.rs\");", "include"),
        ("mod inline {\n    use_case!(GetInvoice);\n}", "use_case"),
        // In an `impl` and in a trait, which it may give a method.
        ("impl GetInvoice {\n    use_case!(preview);\n}", "use_case"),
        (
            "pub trait Previews {\n    use_case!(preview);\n}",
            "use_case",
        ),
        // As a statement of what a constant or a static is made with.
        (
            "const _: () = {\n    use_case!(GetInvoice);\n};",
            "use_case",
        ),
        (
            "static READY: bool = {\n    use_case! { GetInvoice }\n    true\n};",
            "use_case",
        ),
        (
            "const _: () = {\n    fn install() {}\n    use_case!(GetInvoice);\n};",
            "use_case",
        ),
        (
            "impl GetInvoice {\n    const READY: bool = {\n        use_case!(preview);\n        \
             true\n    };\n}",
            "use_case",
        ),
        (
            "pub trait Previews {\n    const READY: bool = {\n        use_case!(preview);\n        \
             true\n    };\n}",
            "use_case",
        ),
        (
            "fn install() {\n    const READY: () = {\n        use_case!(GetInvoice);\n    };\n}",
            "use_case",
        ),
        // In a build that has a feature.
        (
            "#[cfg(feature = \"x\")]\nuse_case!(GetInvoice);",
            "use_case",
        ),
    ] {
        let text = and(item);
        let found = problems_beside(&text, &[]);
        assert_eq!(found.len(), 1, "{text}{found:#?}");
        // Once, too, where its file is that of two modules.
        let twice = "mod get_invoice;\n#[path = \"get_invoice.rs\"]\nmod again;\n";
        let again = crate_of(&[("lib.rs", twice), ("get_invoice.rs", &text)]);
        assert_eq!(again, found, "{text}");
        let called = format!("{name}!");
        let line = line_of(&text, &called);
        assert!(
            found[0].starts_with(&format!(
                "{SRC}/get_invoice.rs:{line}: `{called}` may write an entry point"
            )),
            "{}",
            found[0]
        );
        for advice in [
            "Write",
            "(AGENTS.md rule 13)",
            "`// authorization: <reason>`",
        ] {
            assert!(found[0].contains(advice), "{advice}: {}", found[0]);
        }
        let excepted = text.replacen(
            &called,
            &format!("// authorization: writes no function\n{called}"),
            1,
        );
        assert_eq!(
            problems_beside(&excepted, &[]),
            Vec::<String>::new(),
            "{excepted}"
        );
    }

    for item in [
        // What defines a macro writes nothing yet, nor does one that only
        // tests call.
        "macro_rules! use_case {\n    ($name:ident) => {};\n}",
        "#[cfg(test)]\nuse_case!(GetInvoice);",
        "impl GetInvoice {\n    #[cfg(test)]\n    use_case!(preview);\n}",
        "pub trait Previews {\n    #[cfg(test)]\n    use_case!(preview);\n}",
        "#[cfg(test)]\nmod tests {\n    use_case!(GetInvoice);\n}",
        // std's two that write no function.
        "std::thread_local! {\n    static ASKED: Cell<bool> = const { Cell::new(false) };\n}",
        "#[cfg(all(feature = \"a\", feature = \"b\"))]\ncompile_error!(\"a or b, not both\");",
        // Nor do those that a constant is checked with, and one that runs in
        // a function's body, or in a closure's, the check does not see.
        "const _: () = {\n    assert!(PAGE > 0);\n    std::assert_eq!(PAGE % 2, 0);\n};",
        "fn install() {\n    tracing::info!(\"installed\");\n}",
        "impl GetInvoice {\n    fn install(&self) {\n        tracing::info!(\"installed\");\n    \
         }\n}",
        "pub trait Previews {\n    fn install(&self) {\n        \
         tracing::info!(\"installed\");\n    }\n}",
        "static READY: LazyLock<bool> = LazyLock::new(|| {\n    tracing::info!(\"ready\");\n    \
         true\n});",
    ] {
        let text = and(item);
        assert_eq!(problems_beside(&text, &[]), Vec::<String>::new(), "{text}");
    }
    // One of std's names that the crate gives a macro of its own, or
    // another's, may write any item.
    for item in [
        "macro_rules! thread_local {\n    ($name:ident) => {};\n}\nthread_local!(GetInvoice);",
        "use billing_domain::use_case as assert;\nconst _: () = {\n    assert!(GetInvoice);\n};",
    ] {
        let text = and(item);
        assert_eq!(problems_beside(&text, &[]).len(), 1, "{text}");
    }
}

#[test]
fn an_exception_is_read_above_a_function_with_an_attribute_inside_it() {
    // An inner attribute, `#![…]`, is one of the function's own, on a line
    // below its `fn`.
    let exception = "// authorization: only the system calls it";
    let execute = "    /// The invoice.\n    pub async fn execute";
    for (above, inside) in [
        (
            format!("    {exception}\n    pub async fn execute"),
            "#![allow(unused)]",
        ),
        (
            format!("    {exception}\n    pub async fn execute"),
            "//! What it does.\n",
        ),
        (
            format!("    {exception}\n    #[inline]\n    pub async fn execute"),
            "#![allow(unused)]",
        ),
    ] {
        let text = use_case(&format!("{inside}\n        {LOAD}"), LOAD).replace(execute, &above);
        assert_eq!(problems_beside(&text, &[]), Vec::<String>::new(), "{text}");
        let apart = text.replace(exception, &format!("{exception}\n"));
        assert_eq!(problems_beside(&apart, &[]).len(), 1, "{apart}");
    }
    // Above a file's first item, and an inline module's, after theirs.
    let function = "pub async fn execute(actor: &Actor) -> Result<(), AppError> {\n    Ok(())\n}";
    for text in [
        format!("#![allow(unused)]\n{exception}\n{function}\n"),
        format!("//! Invoices.\n\n{exception}\n{function}\n"),
        format!("mod inline {{\n#![allow(unused)]\n{exception}\n{function}\n}}\n"),
    ] {
        assert_eq!(problems_beside(&text, &[]), Vec::<String>::new(), "{text}");
    }
}

#[test]
fn an_application_crate_whose_library_the_check_does_not_find_is_refused() {
    let never = use_case(LOAD, LOAD);
    let manifest = |lib: &str| format!("[package]\nname = \"billing-application\"\n{lib}");
    let at = |path: &str, manifest: Option<String>| {
        let fixture = crate::Fixture::new();
        fixture.write(&format!("modules/billing/{path}"), &never);
        if let Some(manifest) = manifest {
            fixture.write("modules/billing/application/Cargo.toml", &manifest);
        }
        check(&fixture.0).expect("the fixture can be read")
    };
    // Its library is read from where its manifest says.
    for (path, lib) in [
        ("application/src/lib.rs", ""),
        ("application/lib.rs", "\n[lib]\npath = \"lib.rs\"\n"),
        (
            "application/src/billing.rs",
            "\n[lib]\nname = \"billing\"\npath='src/billing.rs' # ours\n",
        ),
        (
            "application/src/lib.rs",
            "\n[lib]\ndoctest = false\n\n[[bin]]\npath = \"main.rs\"\n",
        ),
    ] {
        let found = at(path, Some(manifest(lib)));
        assert!(
            found.len() == 1 && found[0].starts_with(&format!("modules/billing/{path}:13: ")),
            "{path}{lib}{found:#?}"
        );
    }
    // A crate without the file is refused, and a folder without a crate, or
    // a module without an application crate, is not.
    for (path, lib, named) in [
        (
            "application/src/main.rs",
            "",
            "modules/billing/application/src/lib.rs",
        ),
        (
            "application/src/lib.rs",
            "[lib]\npath = \"src/billing.rs\"\n",
            "modules/billing/application/src/billing.rs",
        ),
    ] {
        let found = at(path, Some(manifest(lib)));
        assert!(
            found.len() == 1
                && found[0].starts_with("modules/billing/application/Cargo.toml: ")
                && found[0].contains(named),
            "{path}{lib}{found:#?}"
        );
    }
    assert_eq!(at("application/notes.rs", None), Vec::<String>::new());
    assert_eq!(at("domain/src/lib.rs", None), Vec::<String>::new());
}
