use std::sync::Arc;

use signxline_store::sqlite::SqliteStore;
use signxline_store::{Store, storetest};

#[tokio::test]
async fn storetest_on_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let counter = std::sync::atomic::AtomicU32::new(0);
    storetest::run_all(|| {
        let n = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let url = format!(
            "sqlite://{}?mode=rwc",
            dir.path().join(format!("s{n}.db")).display()
        );
        async move { Arc::new(SqliteStore::open(&url).await.unwrap()) as Arc<dyn Store> }
    })
    .await;
}
