//! `GET /restapi/v2.1/accounts/{accountId}` (`Accounts_GetAccount`, spec
//! §6): the account's minimal fields only.

use axum::Json;
use serde::Serialize;
use time::UtcOffset;
use time::format_description::well_known::Rfc3339;

use crate::error::ApiError;
use crate::guard::Caller;

/// The fields of the contract's `accountInformation` that signxline fills
/// (spec §6).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInformation {
    pub account_id_guid: String,
    pub account_name: String,
    /// RFC 3339 in UTC, as `2023-11-14T22:13:20Z`.
    pub created_date: String,
}

/// `Accounts_GetAccount`: `accountIdGuid`, `accountName` and `createdDate`
/// of the account the path names. Its query parameters
/// (`include_account_settings`, `include_trial_eligibility`) are ignored.
pub async fn get_account(caller: Caller) -> Result<Json<AccountInformation>, ApiError> {
    let account = caller.account;
    let created_date = account
        .created_at
        .to_offset(UtcOffset::UTC)
        .format(&Rfc3339)
        .map_err(|e| ApiError::internal("account createdDate", &e))?;
    Ok(Json(AccountInformation {
        account_id_guid: account.id.to_string(),
        account_name: account.name,
        created_date,
    }))
}
