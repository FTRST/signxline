/// A schema of its own in the database of `SIGNXLINE_TEST_PG_URL`.
pub struct PgSchema {
    base: String,
    name: String,
}

impl PgSchema {
    /// `None` without the variable, which skips the PostgreSQL part of a test.
    pub async fn new() -> Option<PgSchema> {
        let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") else {
            println!("skipped: SIGNXLINE_TEST_PG_URL unset");
            return None;
        };
        let name = format!("t_{}", uuid::Uuid::new_v4().simple());
        let schema = PgSchema { base, name };
        schema.run("CREATE SCHEMA", "").await;
        Some(schema)
    }

    pub fn url(&self) -> String {
        let sep = if self.base.contains('?') { '&' } else { '?' };
        format!("{}{sep}options=-c%20search_path%3D{}", self.base, self.name)
    }

    pub async fn drop(self) {
        self.run("DROP SCHEMA", "CASCADE").await;
    }

    async fn run(&self, before: &str, after: &str) {
        use sqlx::Connection;
        let mut c = sqlx::PgConnection::connect(&self.base).await.unwrap();
        let sql = format!("{before} {} {after}", self.name);
        let done = sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&mut c);
        done.await.unwrap();
    }
}
