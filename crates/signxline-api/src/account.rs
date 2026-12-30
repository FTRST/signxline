//! `GET /restapi/v2.1/accounts/{accountId}` (`Accounts_GetAccount`, spec
//! §6): the account's minimal fields, and its settings on request.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use time::UtcOffset;
use time::format_description::well_known::Rfc3339;

use crate::error::ApiError;
use crate::guard::Caller;
use crate::state::ApiState;

/// The fields of the contract's `accountInformation` that signxline fills
/// (spec §6).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInformation {
    #[serde(flatten)]
    pub usage: Map<String, Value>,
    pub account_id_guid: String,
    pub account_name: String,
    /// RFC 3339 in UTC, as `2023-11-14T22:13:20Z`.
    pub created_date: String,
    /// As `GET /settings` answers them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account_settings: Option<Map<String, Value>>,
}

#[derive(Debug, Deserialize)]
pub struct AccountQuery {
    include_account_settings: Option<String>,
}

/// `Accounts_GetAccount`: `accountIdGuid`, `accountName` and `createdDate`
/// of the account the path names, and with `include_account_settings` its
/// settings (Plan 3.5 spec §2.1). `include_trial_eligibility` is ignored.
pub async fn get_account(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    query: Result<Query<AccountQuery>, QueryRejection>,
) -> Result<Json<AccountInformation>, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let with_settings = query
        .include_account_settings
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
    let account_settings = if with_settings {
        Some(crate::account_settings::read(&state, &caller).await?)
    } else {
        None
    };
    let account = caller.account;
    let created_date = account
        .created_at
        .to_offset(UtcOffset::UTC)
        .format(&Rfc3339)
        .map_err(|e| ApiError::internal("account createdDate", &e))?;
    let mut usage = Map::new();
    let mut tx = state
        .store
        .begin()
        .await
        .map_err(crate::envelopes::store_error)?;
    let q = crate::limits::limits(&mut *tx, &state, account.id).await?;
    let suspended = tx
        .suspension(account.id)
        .await
        .map_err(crate::envelopes::store_error)?;
    if q != Default::default() || suspended.is_some() {
        let day = state.oauth.clock.now().to_offset(UtcOffset::UTC).date();
        let start = day.replace_day(1).map_err(|_| ApiError::Internal)?;
        let end = day
            .replace_day(day.month().length(day.year()))
            .map_err(|_| ApiError::Internal)?;
        let u = tx
            .usage(account.id, day)
            .await
            .map_err(crate::envelopes::store_error)?;
        let blocked = suspended.is_some()
            || q.envelopes_per_month
                .is_some_and(|n| u.month_envelopes >= i64::from(n))
            || q.recipients_per_day
                .is_some_and(|n| u.day_recipients >= i64::from(n));
        for (key, value) in [
            ("billingPeriodStartDate", start.to_string()),
            ("billingPeriodEndDate", end.to_string()),
            (
                "billingPeriodDaysRemaining",
                (end - day).whole_days().to_string(),
            ),
            ("billingPeriodEnvelopesSent", u.month_envelopes.to_string()),
            ("seatsInUse", u.users.to_string()),
            ("envelopeSendingBlocked", blocked.to_string()),
        ] {
            usage.insert(key.into(), Value::String(value));
        }
        for (key, n) in [
            ("seatsAllowed", q.users),
            ("billingPeriodEnvelopesAllowed", q.envelopes_per_month),
        ] {
            if let Some(n) = n {
                usage.insert(key.into(), Value::String(n.to_string()));
            }
        }
        if let Some(s) = suspended {
            usage.insert(
                "suspensionStatus".into(),
                Value::String(format!("{:?}", s.level).to_lowercase()),
            );
            usage.insert(
                "suspensionDate".into(),
                Value::String(s.since.format(&Rfc3339).map_err(|_| ApiError::Internal)?),
            );
        }
    }
    Ok(Json(AccountInformation {
        usage,
        account_id_guid: account.id.to_string(),
        account_name: account.name,
        created_date,
        account_settings,
    }))
}
