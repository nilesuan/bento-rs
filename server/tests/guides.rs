//! What the guides in `docs/guides/` give a project to copy does what they
//! say. Ignored by default, like the contracts' Postgres runs.

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use platform::{
        crypto::{EncryptedColumn, Same},
        testing::encrypted_columns_are_there,
    };
    use sqlx::{AssertSqlSafe, PgPool};

    /// What the guide has a project copy into its migrations, as it stands
    /// there: the trigger of a value that is tied to another column, and that
    /// of one that rows are found by.
    #[sqlx::test(migrator = "notifications_infrastructure::MIGRATOR")]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn the_guides_triggers_do_what_the_helper_asks_for(pool: PgPool) {
        const NAME: EncryptedColumn = EncryptedColumn::new("billing.invoices", "encrypted_name")
            .in_place_of_nullable("name")
            .tied_to(&["owner_id"]);
        const EMAIL: EncryptedColumn =
            EncryptedColumn::new("customers.customers", "encrypted_email")
                .in_place_of_nullable("email")
                .unique_by("email_fingerprint", Same::Exact);
        const INVOICES: &str = "\
            CREATE TABLE billing.invoices (id UUID PRIMARY KEY, owner_id UUID NOT NULL, \
                name TEXT, encrypted_name BYTEA, key_version INTEGER); \
            CREATE INDEX invoices_key_version_idx ON billing.invoices (key_version); \
            CREATE INDEX invoices_readable_idx ON billing.invoices (id) WHERE name IS NOT NULL;";
        let guide = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/guides/encrypt-sensitive-data.md"
        ))
        .expect("the guide can be read");
        let lists: [(&str, &[EncryptedColumn], &str); 2] =
            [("billing", &[NAME], INVOICES), ("customers", &[EMAIL], "")];

        for (module, columns, table) in lists {
            let makes = format!("CREATE FUNCTION {module}.drop_the_value_before()");
            let mut blocks = guide.split("```sql\n").skip(1);
            let given = blocks.find_map(|block| {
                let (block, _) = block.split_once("```")?;
                block.contains(&makes).then_some(block)
            });
            let given = given.expect("the guide has the trigger");
            // Each module's tables of its keys and its changes are the same.
            let all = format!(
                "CREATE SCHEMA {module}; \
                 CREATE TABLE {module}.data_keys (LIKE notifications.data_keys INCLUDING ALL); \
                 CREATE TABLE {module}.changes (LIKE notifications.changes INCLUDING ALL); \
                 {table} {given}"
            );
            let made = sqlx::raw_sql(AssertSqlSafe(all)).execute(&pool).await;
            made.expect("what the guide gives");

            encrypted_columns_are_there(&pool, module, columns).await;
        }
    }
}
