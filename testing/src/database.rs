//! A Postgres database of a test's own.

use sqlx::{AssertSqlSafe, Connection as _, Executor as _, PgConnection};

/// A database of the test's own, next to `DATABASE_URL`'s and dropped
/// when the test ends: the server applies its migrations there, not to a
/// database that someone may be using.
pub struct Database {
    admin: String,
    name: String,
    pub url: String,
}

impl Database {
    /// `test` names the test, which makes the name unique with the
    /// process id. The name leaves the project's out, which may hold a
    /// dash: SQL would need it quoted. `admin` is `DATABASE_URL`.
    ///
    /// # Panics
    ///
    /// Where the server cannot be reached, and in an async task, since it
    /// waits for the server: make it before the test's runtime, or in
    /// another thread.
    pub fn create(test: &str, admin: &str) -> Self {
        let name = format!("server_{test}_test_{}", std::process::id());
        let (base, query) = admin.split_once('?').unwrap_or((admin, ""));
        let (server, _) = base
            .rsplit_once('/')
            .expect("a database URL ends in its name");
        let url = match query {
            "" => format!("{server}/{name}"),
            query => format!("{server}/{name}?{query}"),
        };
        let database = Self {
            admin: admin.to_owned(),
            name,
            url,
        };
        database.execute(&format!("DROP DATABASE IF EXISTS {}", database.name));
        database.execute(&format!("CREATE DATABASE {}", database.name));
        database
    }

    fn execute(&self, statement: &str) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(async {
                let mut connection = PgConnection::connect(&self.admin).await?;
                // Built from the test's own names, not from input.
                connection
                    .execute(AssertSqlSafe(statement.to_owned()))
                    .await?;
                connection.close().await
            })
            .unwrap_or_else(|err| panic!("{statement}: {err}"));
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        self.execute(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.name
        ));
    }
}
