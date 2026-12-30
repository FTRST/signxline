//! Per-account series stay out of the process recorder.
use axum::{Router, http::StatusCode, routing::get};
use metrics_exporter_prometheus::PrometheusBuilder;
use signxline_api::ApiState;
use signxline_core::AccountId;
use signxline_oauth::Clock;
use std::sync::Arc;
use time::{Duration, OffsetDateTime};
use tokio::sync::Mutex;

#[derive(Clone, Default)]
struct Snapshot {
    ids: Vec<AccountId>,
    text: String,
}

#[derive(Default)]
struct Cache(Mutex<Option<(OffsetDateTime, Snapshot)>>);

impl Cache {
    async fn read(
        &self,
        clock: &dyn Clock,
        load: impl AsyncFnOnce() -> Result<Snapshot, StatusCode>,
    ) -> Result<Snapshot, StatusCode> {
        let mut cached = self.0.lock().await;
        if let Some((until, text)) = &*cached
            && clock.now() < *until
        {
            return Ok(text.clone());
        }
        let text = load().await?;
        *cached = Some((clock.now() + Duration::MINUTE, text.clone()));
        Ok(text)
    }
}

async fn database(state: &ApiState) -> Result<Snapshot, StatusCode> {
    let mut tx = state
        .store
        .begin()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let accounts = tx
        .account_metrics()
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    drop(tx);
    let ids = accounts.keys().copied().collect();
    let recorder = PrometheusBuilder::new().build_recorder();
    metrics::with_local_recorder(&recorder, || {
        for (id, row) in accounts {
            let account = id.to_string();
            metrics::counter!("signxline_account_envelopes_sent_total", "account" => account.clone())
                .absolute(row.envelopes as u64);
            metrics::counter!("signxline_account_recipients_total", "account" => account.clone())
                .absolute(row.recipients as u64);
            metrics::gauge!("signxline_account_users", "account" => account.clone())
                .set(row.users as f64);
            metrics::gauge!("signxline_account_storage_bytes", "account" => account.clone())
                .set(row.storage as f64);
            for (field, value) in state.quotas.resolve(&row.limits).fields() {
                if let Some(n) = value {
                    metrics::gauge!("signxline_account_quota", "account" => account.clone(), "limit" => field).set(n);
                }
            }
            if let Some(level) = row.level {
                metrics::gauge!("signxline_account_suspended", "account" => account, "level" => level)
                    .set(1);
            }
        }
    });
    Ok(Snapshot {
        ids,
        text: recorder.handle().render(),
    })
}

async fn scrape(state: Arc<ApiState>, cache: Arc<Cache>) -> Result<String, StatusCode> {
    let Snapshot { ids, mut text } = cache
        .read(&*state.oauth.clock, async || database(&state).await)
        .await?;
    let mut calls = state.api_calls();
    for id in ids {
        calls.entry(id).or_default();
    }
    let recorder = PrometheusBuilder::new().build_recorder();
    metrics::with_local_recorder(&recorder, || {
        for (id, total) in calls {
            metrics::counter!("signxline_account_api_calls_total", "account" => id.to_string())
                .absolute(total);
        }
    });
    text.push_str(&recorder.handle().render());
    Ok(text)
}

pub(super) fn route(state: Arc<ApiState>) -> Router {
    let cache = Arc::new(Cache::default());
    Router::new().route("/metrics/accounts", get(move || scrape(state, cache)))
}

#[tokio::test]
async fn account_metrics_refresh() {
    let clock = signxline_oauth::FixedClock::new(OffsetDateTime::UNIX_EPOCH);
    let cache = Cache::default();
    let reads = std::sync::atomic::AtomicUsize::new(0);
    let load = async || {
        let n = reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tokio::task::yield_now().await;
        if n == 1 {
            Err(StatusCode::SERVICE_UNAVAILABLE)
        } else {
            Ok(Snapshot {
                text: n.to_string(),
                ..Default::default()
            })
        }
    };
    let (a, b) = tokio::join!(cache.read(&clock, load), cache.read(&clock, load));
    assert_eq!(a.unwrap().text, "0");
    assert_eq!(b.unwrap().text, "0");
    clock.advance(Duration::seconds(59));
    assert_eq!(cache.read(&clock, load).await.unwrap().text, "0");
    clock.advance(Duration::SECOND);
    assert_eq!(
        cache.read(&clock, load).await.err(),
        Some(StatusCode::SERVICE_UNAVAILABLE)
    );
    assert_eq!(cache.read(&clock, load).await.unwrap().text, "2");
}
