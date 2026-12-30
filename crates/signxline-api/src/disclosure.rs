//! The account's consumer disclosure (Plan 1.3 Task 12; spec §8.7; D-0138):
//! `GET /consumer_disclosure`, `GET` and `PUT /consumer_disclosure/{langCode}`,
//! and the two recipient forms
//! `GET …/envelopes/{envelopeId}/recipients/{recipientId}/consumer_disclosure`
//! and `…/consumer_disclosure/{langCode}`.
//!
//! **Language code.** `langCode` is two ASCII letters, or two letters, `-`
//! or `_`, and two letters, in any case ([`canonical_lang`]); anything else
//! is `INVALID_REQUEST_PARAMETER`. It is stored, looked up and answered as
//! `languageCode` in one form: the language in lower case and the region in
//! upper case, joined by `-` (`zh_cn`, `ZH-cn` and `zh_CN` are all `zh-CN`).
//! The forms without `{langCode}` read the contract's `langCode` query
//! parameter, checked the same way, and ask for `en` without it. The
//! recipient form with `{langCode}` also lists that query parameter; the
//! path decides there, and the query is not read.
//!
//! **Fallback.** A read answers the account's disclosure in the language
//! asked for; else the account's `en` one; else signxline's own placeholder
//! (`disclosure_en.txt`, original wording, design §16), as `languageCode`
//! `en`. `languageCode` is always the language of what is answered.
//!
//! **Write.** `PUT` needs an admin of the account; anyone else gets `403`
//! `USER_LACKS_PERMISSIONS` before the path's language or the body is read,
//! and nothing is stored. The body replaces the account's disclosure in the
//! path's language, in one transaction. No audit event: the disclosure is
//! the account's, not an envelope's. The answer is what a `GET` of that
//! language then answers.
//!
//! **Fields.** Only the fields of [`ConsumerDisclosure`] are stored; every
//! other field of the body (`languageCode`, `pdfId`, `custom`,
//! `changeEmail`, the `…Metadata` objects, a made-up one) is dropped without
//! a log, as `parse_json` drops unknown fields everywhere: it is neither
//! stored nor answered. The flags (`useBrand`, `allowCDWithdraw`, `withdrawByEmail`,
//! `withdrawByMail`, `withdrawByPhone`, `mustAgreeToEsign`, `enableEsign`)
//! take a JSON boolean or `"true"` / `"false"` in any case and are stored as
//! `"true"` or `"false"`; `copyCostPerPage` takes a string or an integer.
//! Every field is answered as a string, as the contract types it.
//!
//! **Text is stored as given**: no trimming, no escaping, no check of
//! markup. `esignText` may hold anything an admin typed, markup included, so
//! the signing page (1.5) must render it and the other text fields as text,
//! never as markup.
//!
//! **Recipient forms.** In one read-only transaction: the envelope as the
//! caller may see it (spec §7.3, D-0130; one not visible is
//! `ENVELOPE_DOES_NOT_EXIST`, as one that does not exist), then the recipient
//! on it (`INVALID_RECIPIENT_ID` for an ID that is not valid or not on the
//! envelope, as `DELETE …/recipients/{recipientId}` answers), then the
//! language, then the disclosure as above.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::{QueryRejection, RawPathParamsRejection};
use axum::extract::{Query, RawPathParams, Request, State};
use serde::{Deserialize, Serialize};
use signxline_core::AccountId;
use signxline_core::envelope::caller_id;
use signxline_store::{DisclosureRow, Tx};

use crate::envelopes::{
    PathParams, now_millis, optional_json_body, path_envelope_id, path_param, store_error,
};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::json::parse_json;
use crate::model::{opt_str_or_bool, opt_str_or_num, shown_id};
use crate::names::{ContractType, RequestBody};
use crate::state::ApiState;

/// The language a read falls back to, and the placeholder's.
pub const EN: &str = "en";

/// signxline's own placeholder disclosure (design §16): original wording,
/// marked as a placeholder for the account's administrator to replace.
pub const PLACEHOLDER_TEXT: &str = include_str!("disclosure_en.txt");

/// The path and query parameter that names the language.
const LANG_CODE_PARAM: &str = "langCode";

/// The path parameter that names a recipient.
const RECIPIENT_ID_PARAM: &str = "recipientId";

/// Whether every byte is an ASCII letter.
fn all_letters(bytes: &[u8]) -> bool {
    bytes.iter().all(u8::is_ascii_alphabetic)
}

/// The canonical form of a `langCode` (module documentation): `ll`, or `ll`,
/// `-` and `RR`. Anything but two ASCII letters, optionally followed by `-`
/// or `_` and two ASCII letters, is `INVALID_REQUEST_PARAMETER`.
pub fn canonical_lang(raw: &str) -> Result<String, ApiError> {
    match raw.as_bytes() {
        [_, _] if all_letters(raw.as_bytes()) => Ok(raw.to_ascii_lowercase()),
        [l1, l2, b'-' | b'_', r1, r2] if all_letters(&[*l1, *l2, *r1, *r2]) => {
            // ASCII only, so any byte index is a character boundary.
            let lang = raw[..2].to_ascii_lowercase();
            let region = raw[3..].to_ascii_uppercase();
            Ok(format!("{lang}-{region}"))
        }
        _ => Err(ApiError::InvalidRequestParameter),
    }
}

// ------------------------------------------------------------- requests

/// The query of the forms without `{langCode}`: `langCode` only. Given
/// twice, it does not parse.
#[derive(Debug, Default, Deserialize)]
pub struct LangQuery {
    #[serde(default, rename = "langCode")]
    pub lang_code: Option<String>,
}

/// The body of a `PUT`: the supported fields of the contract's
/// `consumerDisclosure`. Every other field is ignored.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisclosureInput {
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub use_brand: Option<bool>,
    #[serde(default)]
    pub company_name: Option<String>,
    #[serde(default)]
    pub company_phone: Option<String>,
    #[serde(
        default,
        rename = "allowCDWithdraw",
        deserialize_with = "opt_str_or_bool"
    )]
    pub allow_cd_withdraw: Option<bool>,
    #[serde(default)]
    pub withdraw_address_line1: Option<String>,
    #[serde(default)]
    pub withdraw_address_line2: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub withdraw_by_email: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub withdraw_by_mail: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub withdraw_by_phone: Option<bool>,
    #[serde(default)]
    pub withdraw_city: Option<String>,
    #[serde(default)]
    pub withdraw_consequences: Option<String>,
    #[serde(default)]
    pub withdraw_email: Option<String>,
    #[serde(default)]
    pub withdraw_other: Option<String>,
    #[serde(default)]
    pub withdraw_phone: Option<String>,
    #[serde(default)]
    pub withdraw_postal_code: Option<String>,
    #[serde(default)]
    pub withdraw_state: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_num")]
    pub copy_cost_per_page: Option<String>,
    #[serde(default)]
    pub copy_fee_collection_method: Option<String>,
    #[serde(default)]
    pub copy_request_email: Option<String>,
    #[serde(default)]
    pub esign_agreement: Option<String>,
    #[serde(default)]
    pub esign_text: Option<String>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub must_agree_to_esign: Option<bool>,
    #[serde(default, deserialize_with = "opt_str_or_bool")]
    pub enable_esign: Option<bool>,
}

impl RequestBody for DisclosureInput {
    const CONTRACT: ContractType = ContractType::ConsumerDisclosure;
}

impl DisclosureInput {
    /// The fields to store: each as given, a flag as `"true"` or `"false"`,
    /// and no `languageCode`.
    fn into_disclosure(self) -> ConsumerDisclosure {
        let flag = |b: Option<bool>| b.map(|b| b.to_string());
        ConsumerDisclosure {
            language_code: None,
            use_brand: flag(self.use_brand),
            company_name: self.company_name,
            company_phone: self.company_phone,
            allow_cd_withdraw: flag(self.allow_cd_withdraw),
            withdraw_address_line1: self.withdraw_address_line1,
            withdraw_address_line2: self.withdraw_address_line2,
            withdraw_by_email: flag(self.withdraw_by_email),
            withdraw_by_mail: flag(self.withdraw_by_mail),
            withdraw_by_phone: flag(self.withdraw_by_phone),
            withdraw_city: self.withdraw_city,
            withdraw_consequences: self.withdraw_consequences,
            withdraw_email: self.withdraw_email,
            withdraw_other: self.withdraw_other,
            withdraw_phone: self.withdraw_phone,
            withdraw_postal_code: self.withdraw_postal_code,
            withdraw_state: self.withdraw_state,
            copy_cost_per_page: self.copy_cost_per_page,
            copy_fee_collection_method: self.copy_fee_collection_method,
            copy_request_email: self.copy_request_email,
            esign_agreement: self.esign_agreement,
            esign_text: self.esign_text,
            must_agree_to_esign: flag(self.must_agree_to_esign),
            enable_esign: flag(self.enable_esign),
        }
    }
}

// ------------------------------------------------------------ responses

/// The contract's `consumerDisclosure` (and `AccountConsumerDisclosures`,
/// which has the same fields): the supported fields, each a string, absent
/// when not set. Stored as `DisclosureRow::fields` without `languageCode`;
/// answered with it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConsumerDisclosure {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_brand: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub company_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub company_phone: Option<String>,
    #[serde(rename = "allowCDWithdraw", skip_serializing_if = "Option::is_none")]
    pub allow_cd_withdraw: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_address_line1: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_address_line2: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_by_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_by_mail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_by_phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_city: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_consequences: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_other: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_phone: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_postal_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub withdraw_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_cost_per_page: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_fee_collection_method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_request_email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub esign_agreement: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub esign_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub must_agree_to_esign: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_esign: Option<String>,
}

/// What an account without a disclosure in the language asked for, nor in
/// `en`, is answered.
pub fn placeholder() -> ConsumerDisclosure {
    ConsumerDisclosure {
        language_code: Some(EN.to_owned()),
        esign_text: Some(PLACEHOLDER_TEXT.to_owned()),
        must_agree_to_esign: Some("true".to_owned()),
        enable_esign: Some("true".to_owned()),
        ..ConsumerDisclosure::default()
    }
}

/// A stored disclosure as it is answered, with its language. Stored fields
/// that do not parse are a fault, logged without their contents.
fn stored(row: &DisclosureRow) -> Result<ConsumerDisclosure, ApiError> {
    let parsed: Result<ConsumerDisclosure, _> = serde_json::from_value(row.fields.clone());
    let Ok(mut disclosure) = parsed else {
        return Err(ApiError::internal(
            "disclosure",
            &"stored fields do not parse",
        ));
    };
    disclosure.language_code = Some(row.lang.clone());
    Ok(disclosure)
}

// ----------------------------------------------------------- operations

/// `ConsumerDisclosure_GetConsumerDisclosure`: the disclosure in the query's
/// `langCode`, else in `en` (module documentation).
pub async fn get_disclosure(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    query: Result<Query<LangQuery>, QueryRejection>,
) -> Result<Json<ConsumerDisclosure>, ApiError> {
    let lang = query_lang(query)?;
    let answer = read(&state, caller.account.id, &lang).await?;
    Ok(Json(answer))
}

/// `ConsumerDisclosure_GetConsumerDisclosureLangCode`: the disclosure in the
/// path's `langCode` (module documentation).
pub async fn get_disclosure_lang(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
) -> Result<Json<ConsumerDisclosure>, ApiError> {
    let lang = path_lang(&params)?;
    let answer = read(&state, caller.account.id, &lang).await?;
    Ok(Json(answer))
}

/// `ConsumerDisclosure_PutConsumerDisclosure`: an admin stores the account's
/// disclosure in the path's `langCode` (module documentation). The query
/// parameter the contract lists (`include_metadata`) is ignored.
pub async fn put_disclosure(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    req: Request,
) -> Result<Json<ConsumerDisclosure>, ApiError> {
    if !caller.viewer.is_admin() {
        return Err(ApiError::UserLacksPermissions);
    }
    let lang = path_lang(&params)?;
    let input: DisclosureInput = parse_json(&optional_json_body(req).await?)?;
    let mut disclosure = input.into_disclosure();
    let Ok(fields) = serde_json::to_value(&disclosure) else {
        return Err(ApiError::internal(
            "disclosure",
            &"the fields do not serialize",
        ));
    };
    let account = caller.account.id;
    let row = DisclosureRow {
        account_id: account,
        lang: lang.clone(),
        fields,
        updated_at: now_millis(&*state.oauth.clock),
    };
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let held = caller.hold(&mut *tx).await?;
    let written = tx.put_disclosure(account, &row).await;
    written.map_err(store_error)?;
    tx.commit_for(held).await.map_err(store_error)?;
    disclosure.language_code = Some(lang);
    Ok(Json(disclosure))
}

/// `ConsumerDisclosure_GetConsumerDisclosureEnvelopeIdRecipientId`: after the
/// envelope and recipient checks, the disclosure in the query's `langCode`,
/// else in `en` (module documentation).
pub async fn get_recipient_disclosure(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
    query: Result<Query<LangQuery>, QueryRejection>,
) -> Result<Json<ConsumerDisclosure>, ApiError> {
    let lang = query_lang(query);
    let answer = for_recipient(&state, &caller, &params, lang).await?;
    Ok(Json(answer))
}

/// `ConsumerDisclosure_GetConsumerDisclosureEnvelopeIdRecipientIdLangCode`:
/// after the envelope and recipient checks, the disclosure in the path's
/// `langCode` (module documentation). The query is not read.
pub async fn get_recipient_disclosure_lang(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    params: Result<RawPathParams, RawPathParamsRejection>,
) -> Result<Json<ConsumerDisclosure>, ApiError> {
    let lang = path_lang(&params);
    let answer = for_recipient(&state, &caller, &params, lang).await?;
    Ok(Json(answer))
}

/// The path's `langCode`, canonical. A path axum could not read (not UTF-8)
/// names no language: `INVALID_REQUEST_PARAMETER`.
fn path_lang(params: &PathParams) -> Result<String, ApiError> {
    let Ok(params) = params else {
        return Err(ApiError::InvalidRequestParameter);
    };
    let raw = params
        .iter()
        .find(|(key, _)| *key == LANG_CODE_PARAM)
        .map(|(_, value)| value)
        .ok_or_else(|| ApiError::internal("route", &"a path parameter is missing"))?;
    canonical_lang(raw)
}

/// The query's `langCode`, canonical, or `en` without one. A query that does
/// not parse is `INVALID_REQUEST_PARAMETER`.
fn query_lang(query: Result<Query<LangQuery>, QueryRejection>) -> Result<String, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    match query.lang_code {
        Some(raw) => canonical_lang(&raw),
        None => Ok(EN.to_owned()),
    }
}

/// Try the browser's languages in preference order before falling back to English.
pub async fn preferred(
    state: &ApiState,
    account: &signxline_store::Account,
    brand: Option<signxline_store::BrandId>,
    langs: &[String],
) -> Result<Shown, ApiError> {
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let mut seen = std::collections::BTreeSet::new();
    let mut result = placeholder();
    for lang in langs.iter().map(String::as_str).chain([EN]) {
        if seen.insert(lang)
            && let Some(row) = tx
                .get_disclosure(account.id, lang)
                .await
                .map_err(store_error)?
        {
            result = stored(&row)?;
            break;
        }
    }
    let shown = effective(&mut *tx, account, brand, result).await?;
    tx.rollback().await.map_err(store_error)?;
    Ok(shown)
}

/// The account's disclosure in `lang`, read in a transaction of its own that
/// ends before this returns.
pub async fn read(
    state: &ApiState,
    account: AccountId,
    lang: &str,
) -> Result<ConsumerDisclosure, ApiError> {
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let answer = in_language(&mut *tx, account, lang).await?;
    tx.rollback().await.map_err(store_error)?;
    Ok(answer)
}

/// The answer of a recipient form, read in a transaction of its own that
/// ends before this returns: the path's envelope, then its recipient, then
/// `lang`, then the disclosure (module documentation).
async fn for_recipient(
    state: &ApiState,
    caller: &Caller,
    params: &PathParams,
    lang: Result<String, ApiError>,
) -> Result<ConsumerDisclosure, ApiError> {
    let envelope_id = path_envelope_id(params)?;
    let raw = path_param(params, RECIPIENT_ID_PARAM)?;
    let not_on_envelope = || ApiError::InvalidRecipientId {
        recipient_id: shown_id(raw),
    };
    let account = caller.account.id;
    let viewer = caller.viewer;
    let mut tx = state.store.begin().await.map_err(store_error)?;
    let envelope = tx
        .get_envelope(
            account,
            envelope_id,
            &viewer,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?
        .ok_or(ApiError::EnvelopeDoesNotExist)?;
    let id = caller_id(raw).map_err(|_| not_on_envelope())?;
    let recipients = tx
        .recipients(
            account,
            &viewer,
            envelope_id,
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .map_err(store_error)?;
    if !recipients.iter().any(|r| r.recipient_id == id) {
        return Err(not_on_envelope());
    }
    let lang = lang?;
    let mut answer = in_language(&mut *tx, account, &lang).await?;
    apply_brand(&mut *tx, account, envelope.brand, &mut answer).await?;
    tx.rollback().await.map_err(store_error)?;
    Ok(answer)
}

async fn apply_brand(
    tx: &mut dyn Tx,
    account: AccountId,
    brand: Option<signxline_store::BrandId>,
    d: &mut ConsumerDisclosure,
) -> Result<bool, ApiError> {
    if d.use_brand.as_deref() == Some("true")
        && let Some(id) = brand
        && let Some(b) = tx.brand(account, id).await.map_err(store_error)?
        && !b.company.trim().is_empty()
    {
        d.company_name = Some(b.company);
        return Ok(true);
    }
    Ok(false)
}

#[derive(Clone, Debug, Serialize)]
pub struct Shown {
    pub language: String,
    pub company: String,
    pub text: String,
    pub hash: String,
    #[serde(skip)]
    pub required: bool,
}

pub async fn effective(
    tx: &mut dyn Tx,
    account: &signxline_store::Account,
    brand: Option<signxline_store::BrandId>,
    mut d: ConsumerDisclosure,
) -> Result<Shown, ApiError> {
    let branded = apply_brand(tx, account.id, brand, &mut d).await?;
    let required = is_required(&d);
    let language = d.language_code.unwrap_or_else(|| EN.into());
    let company = d.company_name.unwrap_or_else(|| account.name.clone());
    let text = d.esign_agreement.or(d.esign_text).unwrap_or_default();
    // A JSON array keeps the three strings separate. Old acceptances hash only the text.
    let input = if branded {
        serde_json::json!([language, company, text]).to_string()
    } else {
        text.clone()
    };
    let hash = signxline_oauth::random::hash(&input)
        .iter()
        .fold(String::new(), |mut s, b| {
            use std::fmt::Write;
            let _ = write!(s, "{b:02x}");
            s
        });
    Ok(Shown {
        language,
        company,
        text,
        hash,
        required,
    })
}

/// Whether a signer must accept the disclosure in `lang` first: not if the
/// account has turned it off with `enableEsign` or `mustAgreeToEsign` (Plan 1.5
/// spec §6.1).
pub fn is_required(disclosure: &ConsumerDisclosure) -> bool {
    let off = |flag: &Option<String>| flag.as_deref() == Some("false");
    !off(&disclosure.enable_esign) && !off(&disclosure.must_agree_to_esign)
}

/// The account's disclosure in `lang` (canonical), else its `en` one, else
/// the placeholder.
pub async fn in_language(
    tx: &mut (dyn Tx + '_),
    account: AccountId,
    lang: &str,
) -> Result<ConsumerDisclosure, ApiError> {
    let fallback = (lang != EN).then_some(EN);
    for asked in std::iter::once(lang).chain(fallback) {
        let found = tx.get_disclosure(account, asked).await;
        if let Some(row) = found.map_err(store_error)? {
            return stored(&row);
        }
    }
    Ok(placeholder())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn good_lang_codes_become_canonical() {
        for (raw, canonical) in [
            ("en", "en"),
            ("EN", "en"),
            ("eN", "en"),
            ("zh_cn", "zh-CN"),
            ("ZH-cn", "zh-CN"),
            ("zh_CN", "zh-CN"),
            ("zh-CN", "zh-CN"),
            ("pt-br", "pt-BR"),
            ("De_aT", "de-AT"),
        ] {
            assert_eq!(canonical_lang(raw).as_deref(), Ok(canonical), "{raw}");
        }
    }

    #[test]
    fn bad_lang_codes_refused() {
        let invalid = Err(ApiError::InvalidRequestParameter);
        for raw in ["", "e", "eng", "en-", "en_", "-en", "en_USA", "e1"] {
            assert_eq!(canonical_lang(raw), invalid, "{raw:?}");
        }
        for raw in ["en-U1", "en US", "en.US", "en--U", "enUS", "1n"] {
            assert_eq!(canonical_lang(raw), invalid, "{raw:?}");
        }
        for raw in ["en-1S", "é", "éé", "en-ÜS", "en\u{0}", " en", "en "] {
            assert_eq!(canonical_lang(raw), invalid, "{raw:?}");
        }
    }

    #[test]
    fn input_keeps_supported_fields_and_turns_flags_into_strings() {
        let body = json!({
            "companyName": " Co ",
            "allowCDWithdraw": true,
            "withdrawByEmail": "FALSE",
            "copyCostPerPage": 2,
            "mustAgreeToEsign": false,
            "languageCode": "fr",
            "pdfId": "7",
            "madeUp": {"a": [1]},
        });
        let input: DisclosureInput = parse_json(body.to_string().as_bytes()).unwrap();
        let fields = serde_json::to_value(input.into_disclosure()).unwrap();
        assert_eq!(
            fields,
            json!({
                "companyName": " Co ",
                "allowCDWithdraw": "true",
                "withdrawByEmail": "false",
                "copyCostPerPage": "2",
                "mustAgreeToEsign": "false",
            })
        );
    }

    #[test]
    fn placeholder_shape() {
        let got = serde_json::to_value(placeholder()).unwrap();
        assert_eq!(
            got,
            json!({
                "languageCode": "en",
                "esignText": PLACEHOLDER_TEXT,
                "mustAgreeToEsign": "true",
                "enableEsign": "true",
            })
        );
        assert!(PLACEHOLDER_TEXT.starts_with("PLACEHOLDER"));
    }
}
