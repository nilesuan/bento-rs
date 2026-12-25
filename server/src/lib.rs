//! The program: what it is called, and the modules that it adds to the
//! framework's own, each plugged in by a file of its own here, such as
//! `orders.rs`. What every program shares is in the `framework` crate: its
//! commands, the HTTP server, the workers, and the modules for accounts,
//! access, features, files, emails, jobs and the audit log.

mod orders;

use framework::{Bento, Program, Service, commit};

pub use orders::Orders;

/// The program, as `main` runs it and tests call it.
pub fn program() -> Program {
    program_with(Orders::default())
}

/// The same with `orders`, whose memory a test may fill, and look into.
pub fn program_with(orders: Orders) -> Program {
    Bento::new(Service {
        // Also the issuer of the access tokens and, with `-jobs` after it,
        // the queue on RabbitMQ, unless AUTH_JWT_ISSUER and
        // JOBS_RABBITMQ_QUEUE say otherwise: a new name refuses the tokens
        // issued before it, and leaves behind the jobs in the old queue.
        name: "bento",
        version: env!("CARGO_PKG_VERSION"),
        commit: commit(option_env!("GIT_COMMIT")),
    })
    .module(orders)
    .build()
}
