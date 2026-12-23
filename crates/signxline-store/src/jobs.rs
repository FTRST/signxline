//! The durable job queue's types and its retry schedule.
//!
//! Jobs run at least once: a worker claims a job with a lease, renews it
//! with heartbeats, and completes or fails it. A job whose lease runs out is
//! claimed again by another worker, so handlers must be idempotent.

use std::time::Duration;

use signxline_core::JobId;
use time::OffsetDateTime;

use crate::StoreError;

/// A job to enqueue.
#[derive(Clone, Debug, PartialEq)]
pub struct NewJob {
    pub kind: String,
    pub payload: serde_json::Value,
    /// When it may first run; `None` means now.
    pub run_at: Option<OffsetDateTime>,
    pub max_attempts: u32,
    /// A key that matches a queued or running job enqueues nothing and
    /// returns that job's ID instead.
    pub dedupe_key: Option<String>,
    /// Jobs of one lane share what `claim_jobs_shared` allows a lane. One
    /// without a lane is not limited.
    pub lane: Option<String>,
}

impl Default for NewJob {
    fn default() -> Self {
        NewJob {
            kind: String::new(),
            payload: serde_json::Value::Null,
            run_at: None,
            max_attempts: 10,
            dedupe_key: None,
            lane: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStatus {
    Queued,
    Running,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: JobId,
    pub kind: String,
    pub payload: serde_json::Value,
    /// Claims so far, this one included.
    pub attempts: u32,
    pub max_attempts: u32,
    pub status: JobStatus,
    pub run_at: OffsetDateTime,
    pub last_error: Option<String>,
    /// The claim's lease token while the job is running. Each claim gets a
    /// new one; `heartbeat`, `complete_job` and `fail_job` take it, so a
    /// claim that has lost its lease can't act on the next one.
    pub lease: Option<String>,
}

/// How long to wait after failed attempt `attempt` (1-based):
/// `min(5 s × 2^(attempt−1), 1 h)`.
pub fn backoff(attempt: u32) -> Duration {
    let factor = 1u64
        .checked_shl(attempt.saturating_sub(1))
        .unwrap_or(u64::MAX);
    Duration::from_secs(5u64.saturating_mul(factor).min(3600))
}

/// The error recorded on a job whose last attempt's lease ran out.
pub(crate) const LAST_LEASE_EXPIRED: &str = "the lease ran out on the last attempt";

/// The longest error message kept, in bytes.
const MAX_ERROR: usize = 4096;

/// `error`, cut to at most `MAX_ERROR` bytes on a character boundary.
pub(crate) fn clip(error: &str) -> &str {
    if error.len() <= MAX_ERROR {
        return error;
    }
    let mut end = MAX_ERROR;
    while !error.is_char_boundary(end) {
        end -= 1;
    }
    &error[..end]
}

impl JobStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            JobStatus::Queued => "queued",
            JobStatus::Running => "running",
            JobStatus::Done => "done",
            JobStatus::Failed => "failed",
        }
    }

    pub(crate) fn parse(s: &str) -> Result<Self, StoreError> {
        match s {
            "queued" => Ok(JobStatus::Queued),
            "running" => Ok(JobStatus::Running),
            "done" => Ok(JobStatus::Done),
            "failed" => Ok(JobStatus::Failed),
            _ => Err(StoreError::Db(format!("unknown job status {s:?}"))),
        }
    }
}

/// What `fail_job` does to a job after attempt `attempts` failed.
pub(crate) fn after_failure(attempts: u32, max_attempts: u32, permanent: bool) -> Option<Duration> {
    if permanent || attempts >= max_attempts {
        None
    } else {
        Some(backoff(attempts))
    }
}

pub(crate) fn count(n: i64) -> Result<u32, StoreError> {
    u32::try_from(n).map_err(|_| StoreError::Db("bad attempt count in the database".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_from_five_seconds_up_to_an_hour() {
        let secs: Vec<u64> = (1..=12).map(|n| backoff(n).as_secs()).collect();
        assert_eq!(
            secs,
            [5, 10, 20, 40, 80, 160, 320, 640, 1280, 2560, 3600, 3600]
        );
        assert_eq!(backoff(0), Duration::from_secs(5));
        assert_eq!(backoff(64), Duration::from_secs(3600));
        assert_eq!(backoff(u32::MAX), Duration::from_secs(3600));
    }

    #[test]
    fn failure_retries_until_the_last_attempt() {
        assert_eq!(after_failure(1, 10, false), Some(Duration::from_secs(5)));
        assert_eq!(after_failure(10, 10, false), None);
        assert_eq!(after_failure(1, 10, true), None);
    }

    #[test]
    fn long_errors_are_clipped_on_a_character_boundary() {
        assert_eq!(clip("short"), "short");
        let long = "é".repeat(MAX_ERROR);
        let c = clip(&long);
        assert!(c.len() <= MAX_ERROR && c.len() >= MAX_ERROR - 1);
        assert!(c.chars().all(|ch| ch == 'é'));
    }
}
