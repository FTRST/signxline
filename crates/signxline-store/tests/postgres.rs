//! Runs `storetest` against PostgreSQL. Needs `SIGNXLINE_TEST_PG_URL`
//! (`make test-pg` sets it); without it the test is skipped. Each case gets a
//! schema of its own, dropped afterwards.

use std::sync::Arc;

use signxline_store::postgres::PgStore;
use signxline_store::{Store, store_from_url, storetest};
use sqlx::Connection;
use sqlx::postgres::PgConnection;

fn url_with_schema(base: &str, schema: &str) -> String {
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}options=-c%20search_path%3D{schema}")
}

#[tokio::test]
async fn storetest_on_postgres() {
    let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") else {
        println!("skipped: SIGNXLINE_TEST_PG_URL unset");
        return;
    };
    let mut admin = PgConnection::connect(&base).await.unwrap();
    let schemas = std::sync::Mutex::new(Vec::new());
    storetest::run_all(|| {
        let schema = format!("t_{}", uuid::Uuid::new_v4().simple());
        schemas.lock().unwrap().push(schema.clone());
        let base = base.clone();
        async move {
            let mut c = PgConnection::connect(&base).await.unwrap();
            sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
                .execute(&mut c)
                .await
                .unwrap();
            Arc::new(
                PgStore::open(&url_with_schema(&base, &schema))
                    .await
                    .unwrap(),
            ) as Arc<dyn Store>
        }
    })
    .await;
    for schema in schemas.into_inner().unwrap() {
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
            .execute(&mut admin)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn store_from_url_picks_the_driver() {
    let dir = tempfile::tempdir().unwrap();
    let url = format!("sqlite://{}?mode=rwc", dir.path().join("x.db").display());
    assert_eq!(
        store_from_url(&url).await.unwrap().driver(),
        signxline_store::Driver::Sqlite
    );
    let err = store_from_url("mysql://user:hunter2@host/db")
        .await
        .err()
        .unwrap();
    assert!(!err.to_string().contains("hunter2"), "{err}");
    if let Ok(base) = std::env::var("SIGNXLINE_TEST_PG_URL") {
        assert_eq!(
            store_from_url(&base).await.unwrap().driver(),
            signxline_store::Driver::Postgres
        );
    }
}
