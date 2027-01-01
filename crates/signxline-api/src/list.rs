//! `GET /envelopes` and `PUT /envelopes/status` (spec §8.2, plan Task 8):
//! the envelopes the caller may see that match the filters, by last status
//! change, then ID, with their count.
//!
//! The handlers only turn the request into an [`EnvelopeFilter`]; the store
//! filters in SQL, by the account and the caller too, so an envelope the
//! caller may not see is left out of the list and of its count without a
//! trace (spec §7.3, D-0130). The recycle bin is listed only when
//! `folder_ids` names it (D-0004). The list, the count and what `include`
//! embeds are read in one transaction.
//!
//! **Filters.** `from_date` is inclusive and `to_date` exclusive, both on the
//! last status change: the formats of [`parse_date`], in
//! UTC. `status` is a comma list of statuses; with `any` in it there is no
//! status filter. `envelope_ids` is a comma list of at most [`MAX_IDS`]
//! items, where one that is no GUID names no envelope and is left out, as one
//! the caller may not see is. `folder_ids` is a comma list of folder names
//! (D-0136). `count` is [`DEFAULT_COUNT`] when absent and [`MAX_COUNT`] at
//! most; `start_position` counts from 0.
//!
//! **Sender and order** (D-0139). `user_id`, `user_filter=sender`, and
//! `email` with `user_name` each limit the list to one sender; one that is
//! nobody's, or whose envelopes the caller may not see, gives an empty list.
//! `order_by` and `order` sort it, by default by the last status change,
//! ascending.
//!
//! A value that does not parse, or a
//! parameter given twice, is `INVALID_REQUEST_PARAMETER`; an unknown folder
//! is `FOLDER_DOES_NOT_EXIST`.

use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, Request, State};
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_core::{EnvelopeId, UserId};
use signxline_store::{EnvelopeFilter, EnvelopeKind, EnvelopeOrder, SenderFilter};
use time::format_description::well_known::Rfc3339;
use time::{Date, Duration, Month, OffsetDateTime, UtcOffset};

use crate::envelopes::{embedded_response, optional_json_body, store_error};
use crate::error::ApiError;
use crate::guard::Caller;
use crate::json::parse_json;
use crate::model::{EnvelopeIdsRequest, EnvelopesInformation, Includes, ListQuery, StatusQuery};
use crate::state::ApiState;

/// `count` when the request has none.
pub const DEFAULT_COUNT: u32 = 100;

/// The largest `count`; a larger one is read as this.
pub const MAX_COUNT: u32 = 1000;

/// The most envelope IDs one request may name.
pub const MAX_IDS: usize = 1000;

/// The one value of `envelope_ids` that `PUT /envelopes/status` takes.
const REQUEST_BODY: &str = "request_body";

/// The status word that stands for every status.
const ANY: &str = "any";

/// `Envelopes_GetEnvelopes`: needs `from_date`, `envelope_ids` or
/// `folder_ids`.
pub async fn list_envelopes(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    uri: axum::http::Uri,
    query: Result<Query<ListQuery>, QueryRejection>,
) -> Result<Json<EnvelopesInformation>, ApiError> {
    crate::fields::check_query(uri.query(), crate::routes::Operation::EnvelopesGetEnvelopes)?;
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    let filter = list_filter(&query, caller.viewer.owner)?;
    let includes = Includes::parse(query.include.as_deref());
    respond(&state, &caller, &filter, includes).await.map(Json)
}

/// `Envelopes_PutStatus`: the list for the `envelopeIds` of the body. Only
/// the form with `envelope_ids=request_body` is built (D-0005).
pub async fn status_of_many(
    State(state): State<Arc<ApiState>>,
    caller: Caller,
    query: Result<Query<StatusQuery>, QueryRejection>,
    req: Request,
) -> Result<Json<EnvelopesInformation>, ApiError> {
    let Query(query) = query.map_err(|_| ApiError::InvalidRequestParameter)?;
    if query.envelope_ids.as_deref() != Some(REQUEST_BODY) {
        return Err(ApiError::InvalidRequestParameter);
    }
    let mut filter = common_filter(
        query.from_date.as_deref(),
        query.to_date.as_deref(),
        query.status.as_deref(),
        query.count.as_deref(),
        query.start_position.as_deref(),
    )?;
    let body: EnvelopeIdsRequest = parse_json(&optional_json_body(req).await?)?;
    filter.ids = Some(parse_ids(&body.envelope_ids.unwrap_or_default())?);
    respond(&state, &caller, &filter, Includes::default())
        .await
        .map(Json)
}

/// Runs the list of `filter` and embeds what `includes` names.
async fn respond(
    state: &ApiState,
    caller: &Caller,
    filter: &EnvelopeFilter,
    includes: Includes,
) -> Result<EnvelopesInformation, ApiError> {
    // Read first without the write lock (#118). Only a hold that may change
    // needs it: then the list is read again under the lock, and each open
    // envelope of that list is observed, as a list read that way always was.
    let mut tx = state.store.begin_read().await.map_err(store_error)?;
    let (mut rows, mut total) = tx
        .list_envelopes(caller.account.id, &caller.viewer, filter)
        .await
        .map_err(store_error)?;
    if includes.recipients {
        let writer = caller.writer();
        let targets = |rows: &[signxline_store::EnvelopeRow]| {
            let mut ids: Vec<_> = rows
                .iter()
                .filter(|r| r.status.is_open())
                .map(|r| r.id)
                .collect();
            ids.sort_unstable();
            ids.into_iter()
                .map(|id| crate::write::Target::new(state, &writer, id, None))
                .collect::<Vec<_>>()
        };
        if crate::signing_groups::any_observe_due(&mut *tx, &targets(&rows)).await? {
            tx.rollback().await.map_err(store_error)?;
            tx = state.store.begin().await.map_err(store_error)?;
            (rows, total) = tx
                .list_envelopes(caller.account.id, &caller.viewer, filter)
                .await
                .map_err(store_error)?;
            for target in &targets(&rows) {
                crate::signing_groups::observe(&mut *tx, target).await?;
            }
        }
    }
    let mut envelopes = Vec::with_capacity(rows.len());
    for row in &rows {
        // Under READ COMMITTED a purge may commit after the list was read:
        // that envelope is gone and is left out, as one the caller may not
        // see is.
        match embedded_response(&mut *tx, caller, row, includes).await {
            Ok(envelope) => envelopes.push(envelope),
            Err(ApiError::EnvelopeDoesNotExist) => {}
            Err(e) => return Err(e),
        }
    }
    tx.commit().await.map_err(store_error)?;

    Ok(EnvelopesInformation {
        result_set_size: envelopes.len().to_string(),
        total_set_size: total.to_string(),
        start_position: filter.start.to_string(),
        end_position: end_position(filter.start, envelopes.len()).to_string(),
        envelopes,
    })
}

/// The position of the last of `returned` envelopes from `start`, or `start`
/// when there is none.
pub(crate) fn end_position(start: u32, returned: usize) -> u64 {
    u64::from(start) + (returned as u64).saturating_sub(1)
}

/// The filter of `GET /envelopes`; `user` is the caller, or whom they act for.
fn list_filter(query: &ListQuery, user: UserId) -> Result<EnvelopeFilter, ApiError> {
    if query.from_date.is_none() && query.envelope_ids.is_none() && query.folder_ids.is_none() {
        return Err(ApiError::InvalidRequestParameter);
    }
    // Bytes that are not UTF-8 decode to the replacement character. The other
    // parameters refuse it anyway; these would leave the item out or name it
    // an unknown folder.
    for value in [
        &query.envelope_ids,
        &query.folder_ids,
        &query.include,
        &query.email,
        &query.user_name,
    ] {
        if value
            .as_deref()
            .is_some_and(|v| v.contains(char::REPLACEMENT_CHARACTER))
        {
            return Err(ApiError::InvalidRequestParameter);
        }
    }
    let mut filter = common_filter(
        query.from_date.as_deref(),
        query.to_date.as_deref(),
        query.status.as_deref(),
        query.count.as_deref(),
        query.start_position.as_deref(),
    )?;
    filter.ids = query
        .envelope_ids
        .as_deref()
        .map(parse_id_list)
        .transpose()?;
    filter.folders = query.folder_ids.as_deref().map(parse_folders).transpose()?;
    filter.senders = senders(query, user)?;
    filter.order = query
        .order_by
        .as_deref()
        .map_or(Ok(EnvelopeOrder::default()), parse_order)?;
    filter.descending = match query.order.as_deref().map(str::trim) {
        None => false,
        Some(o) if o.eq_ignore_ascii_case("asc") => false,
        Some(o) if o.eq_ignore_ascii_case("desc") => true,
        Some(_) => return Err(ApiError::InvalidRequestParameter),
    };
    Ok(filter)
}

/// The senders the list is limited to. `email` and `user_name` go together.
fn senders(query: &ListQuery, user: UserId) -> Result<Vec<SenderFilter>, ApiError> {
    let mut senders = Vec::new();
    if let Some(id) = &query.user_id {
        let id = id.trim().parse();
        senders.push(SenderFilter::User(
            id.map_err(|_| ApiError::InvalidRequestParameter)?,
        ));
    }
    match query.user_filter.as_deref().map(str::trim) {
        None => {}
        Some(f) if f.eq_ignore_ascii_case("sender") => senders.push(SenderFilter::User(user)),
        Some(_) => return Err(ApiError::InvalidRequestParameter),
    }
    match (&query.email, &query.user_name) {
        (None, None) => {}
        (Some(email), Some(name)) => {
            // PostgreSQL takes no NUL in a text.
            if email.contains('\0') || name.contains('\0') {
                return Err(ApiError::InvalidRequestParameter);
            }
            senders.push(SenderFilter::Named {
                email: email.trim().to_owned(),
                name: name.clone(),
            });
        }
        _ => return Err(ApiError::InvalidRequestParameter),
    }
    Ok(senders)
}

/// A word of `order_by`, in any case. `check_query` has refused the
/// published ones that aren't built.
fn parse_order(raw: &str) -> Result<EnvelopeOrder, ApiError> {
    Ok(match raw.trim().to_ascii_lowercase().as_str() {
        "status_changed" => EnvelopeOrder::StatusChanged,
        "last_modified" => EnvelopeOrder::Modified,
        "created" => EnvelopeOrder::Created,
        "sent" => EnvelopeOrder::Sent,
        "completed" => EnvelopeOrder::Completed,
        "status" => EnvelopeOrder::Status,
        "subject" => EnvelopeOrder::Subject,
        "user_name" => EnvelopeOrder::Sender,
        _ => return Err(ApiError::InvalidRequestParameter),
    })
}

/// The filters both operations have.
pub(crate) fn common_filter(
    from: Option<&str>,
    to: Option<&str>,
    status: Option<&str>,
    count: Option<&str>,
    start: Option<&str>,
) -> Result<EnvelopeFilter, ApiError> {
    Ok(EnvelopeFilter {
        kind: EnvelopeKind::Envelope,
        newest_first: false,
        senders: Vec::new(),
        order: Default::default(),
        descending: false,
        from: from.map(parse_date).transpose()?,
        to: to.map(parse_date).transpose()?,
        statuses: match status {
            Some(raw) => parse_statuses(raw)?,
            None => None,
        },
        ids: None,
        folders: None,
        start: start.map_or(Ok(0), parse_number)?,
        count: count
            .map_or(Ok(DEFAULT_COUNT), parse_number)?
            .min(MAX_COUNT),
    })
}

/// Digits only, up to the largest `u32`.
pub(crate) fn parse_number(raw: &str) -> Result<u32, ApiError> {
    // `parse` alone would take a leading `+`.
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::InvalidRequestParameter);
    }
    raw.parse().map_err(|_| ApiError::InvalidRequestParameter)
}

/// An RFC 3339 time or a calendar day, including the UTC forms used by example 43. In
/// UTC and rounded up to a whole millisecond. Status times are whole
/// milliseconds, so for both bounds the rounding changes no comparison, and
/// the drivers, which keep different precisions, list the same envelopes.
fn parse_date(raw: &str) -> Result<OffsetDateTime, ApiError> {
    // Java uses slashes, Python omits the UTC suffix and C# omits seconds.
    let normalized;
    let raw = if raw.len() == 10 && raw.as_bytes()[4] == b'/' && raw.as_bytes()[7] == b'/' {
        normalized = raw.replace('/', "-");
        &normalized
    } else if raw.len() == 17 && raw.ends_with('Z') {
        normalized = format!("{}:00Z", raw.trim_end_matches('Z'));
        &normalized
    } else if raw.get(10..11) == Some("T")
        && raw.get(19..).is_some_and(|s| {
            s.is_empty()
                || s.strip_prefix('.')
                    .is_some_and(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()))
        })
    {
        normalized = format!("{raw}Z");
        &normalized
    } else {
        raw
    };
    let at = match date_alone(raw) {
        Some(date) => date.midnight().assume_utc(),
        None => OffsetDateTime::parse(raw, &Rfc3339)
            .ok()
            // An offset can put the time outside the years UTC can hold.
            .and_then(|t| t.checked_to_offset(UtcOffset::UTC))
            .ok_or(ApiError::InvalidRequestParameter)?,
    };
    let over = i64::from(at.nanosecond() % 1_000_000);
    if over == 0 {
        return Ok(at);
    }
    // Only the last millisecond of year 9999 cannot be rounded up.
    Ok(at
        .checked_add(Duration::nanoseconds(1_000_000 - over))
        .unwrap_or(at))
}

/// `YYYY-MM-DD`, if `raw` is exactly that and a day of the calendar.
fn date_alone(raw: &str) -> Option<Date> {
    let mut parts = raw.split('-');
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let digits = |s: &str, len: usize| s.len() == len && s.bytes().all(|b| b.is_ascii_digit());
    if !(digits(year, 4) && digits(month, 2) && digits(day, 2)) {
        return None;
    }
    let month = Month::try_from(month.parse::<u8>().ok()?).ok()?;
    Date::from_calendar_date(year.parse().ok()?, month, day.parse().ok()?).ok()
}

/// A comma list of statuses, in any case; `None` (no filter) with `any` in
/// it. Every item must be a status or `any`.
fn parse_statuses(raw: &str) -> Result<Option<Vec<EnvelopeStatus>>, ApiError> {
    let mut any = false;
    let mut statuses = Vec::new();
    for item in raw.split(',') {
        let item = item.trim().to_ascii_lowercase();
        if item == ANY {
            any = true;
            continue;
        }
        let status = EnvelopeStatus::parse(&item).ok_or(ApiError::InvalidRequestParameter)?;
        if !statuses.contains(&status) {
            statuses.push(status);
        }
    }
    Ok((!any).then_some(statuses))
}

/// A comma list of folder names, in any case.
fn parse_folders(raw: &str) -> Result<Vec<Folder>, ApiError> {
    let mut folders = Vec::new();
    for item in raw.split(',') {
        let folder =
            Folder::parse(&item.trim().to_ascii_lowercase()).ok_or(ApiError::FolderDoesNotExist)?;
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    Ok(folders)
}

/// The comma list of `envelope_ids`; an empty parameter is refused.
fn parse_id_list(raw: &str) -> Result<Vec<EnvelopeId>, ApiError> {
    if raw.trim().is_empty() {
        return Err(ApiError::InvalidRequestParameter);
    }
    // One more than the limit is enough to see that it is passed.
    let items: Vec<&str> = raw.split(',').take(MAX_IDS + 1).collect();
    parse_ids(&items)
}

/// The envelope IDs among `items`, each once. No item, or more than
/// [`MAX_IDS`], is refused before any is parsed. One that is no GUID names
/// no envelope and is left out; the result may then be empty, which matches
/// nothing.
fn parse_ids<S: AsRef<str>>(items: &[S]) -> Result<Vec<EnvelopeId>, ApiError> {
    if items.is_empty() || items.len() > MAX_IDS {
        return Err(ApiError::InvalidRequestParameter);
    }
    let mut seen = HashSet::new();
    Ok(items
        .iter()
        .filter_map(|item| item.as_ref().trim().parse::<EnvelopeId>().ok())
        .filter(|id| seen.insert(*id))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REFUSED: ApiError = ApiError::InvalidRequestParameter;

    /// 2027-01-15T00:00:00Z.
    fn day() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_799_971_200).unwrap()
    }

    #[test]
    fn dates_parse() {
        for (raw, expected) in [
            ("2027-01-15", day()),
            ("2027/01/15", day()),
            ("2027-01-15T00:00Z", day()),
            ("2027-01-15T00:00:00", day()),
            (
                "2027-01-15T00:00:00.000001",
                day() + Duration::milliseconds(1),
            ),
            ("2027-01-15T00:00:00Z", day()),
            ("2027-01-15T02:00:00+02:00", day()),
            ("2027-01-14T19:00:00-05:00", day()),
            (
                "2027-01-15T00:00:00.250Z",
                day() + Duration::milliseconds(250),
            ),
            // Rounded up to the next whole millisecond.
            (
                "2027-01-15T00:00:00.2500001Z",
                day() + Duration::milliseconds(251),
            ),
            ("2027-01-15T00:00:00.9999999Z", day() + Duration::seconds(1)),
        ] {
            let got = parse_date(raw).unwrap();
            assert_eq!(got, expected, "{raw}");
            assert_eq!(got.offset(), UtcOffset::UTC, "{raw}");
        }
        // The edges of the calendar: refused or taken, never a panic.
        assert!(parse_date("0000-01-01").is_ok());
        assert!(parse_date("9999-12-31").is_ok());
        assert!(parse_date("9999-12-31T23:59:59.9999999Z").is_ok());
        for raw in ["9999-12-31T23:59:59-23:59", "0000-01-01T00:00:00+23:59"] {
            let _ = parse_date(raw);
        }
    }

    #[test]
    fn other_dates_refused() {
        for raw in [
            "",
            " ",
            "yesterday",
            "2027",
            "2027-01",
            "2027-1-5",
            "2027-02-29",
            "2027-13-01",
            "2027-00-01",
            "2027-01-00",
            "2027-01-15 ",
            "+027-01-15",
            "-2027-01-15",
            "2027-01-15T00:00:00.",
            "2027-01-15T25:00:00Z",
            "2027-01-15T00:00:00 02:00",
            "01/15/2027",
            "1799971200",
            "２０２７-01-15",
        ] {
            assert_eq!(parse_date(raw).unwrap_err(), REFUSED, "{raw:?}");
        }
    }

    #[test]
    fn count_and_start() {
        let parse = |count, start| common_filter(None, None, None, count, start);
        let f = parse(None, None).unwrap();
        assert_eq!((f.count, f.start), (100, 0));
        for (raw, expected) in [
            ("0", 0),
            ("1", 1),
            ("1000", 1000),
            ("1001", 1000),
            ("4294967295", 1000),
        ] {
            assert_eq!(parse(Some(raw), None).unwrap().count, expected, "{raw}");
        }
        assert_eq!(parse(None, Some("4294967295")).unwrap().start, u32::MAX);
        for raw in ["", "-1", "+1", " 1", "1.5", "ten", "4294967296"] {
            assert_eq!(parse(Some(raw), None).unwrap_err(), REFUSED, "{raw:?}");
            assert_eq!(parse(None, Some(raw)).unwrap_err(), REFUSED, "{raw:?}");
        }
    }

    #[test]
    fn end_positions() {
        assert_eq!(end_position(0, 0), 0);
        assert_eq!(end_position(7, 0), 7);
        assert_eq!(end_position(0, 1), 0);
        assert_eq!(end_position(10, 5), 14);
        assert_eq!(end_position(u32::MAX, 2), 4_294_967_296);
    }

    #[test]
    fn statuses_parse() {
        assert_eq!(
            parse_statuses("Sent, voided ,SENT").unwrap(),
            Some(vec![EnvelopeStatus::Sent, EnvelopeStatus::Voided])
        );
        for raw in ["any", "ANY", "sent, Any", "any,created"] {
            assert_eq!(parse_statuses(raw).unwrap(), None, "{raw}");
        }
        for raw in ["", " ", "sent,", ",sent", "draft", "any,draft", "any,"] {
            assert_eq!(parse_statuses(raw).unwrap_err(), REFUSED, "{raw:?}");
        }
    }

    #[test]
    fn folders_parse() {
        assert_eq!(
            parse_folders("Draft, recyclebin,draft,SentItems,inbox").unwrap(),
            vec![
                Folder::Draft,
                Folder::RecycleBin,
                Folder::SentItems,
                Folder::Inbox
            ]
        );
        for raw in ["", "draft,", "archive"] {
            assert_eq!(
                parse_folders(raw).unwrap_err(),
                ApiError::FolderDoesNotExist,
                "{raw:?}"
            );
        }
    }

    #[test]
    fn ids_parse() {
        let (a, b) = (EnvelopeId::new(), EnvelopeId::new());
        let raw = format!("{a}, {b},{},not-a-guid,", a.to_string().to_uppercase());
        assert_eq!(parse_id_list(&raw).unwrap(), vec![a, b]);
        // Only items that name nothing: a filter that matches nothing.
        assert_eq!(parse_id_list("x,y").unwrap(), vec![]);
        for raw in ["", "  "] {
            assert_eq!(parse_id_list(raw).unwrap_err(), REFUSED, "{raw:?}");
        }
        // Items are counted, whatever they are.
        let thousand = format!("{}x", "x,".repeat(999));
        assert!(parse_id_list(&thousand).is_ok());
        assert_eq!(
            parse_id_list(&format!("{thousand},x")).unwrap_err(),
            REFUSED
        );
        assert_eq!(parse_ids::<String>(&[]).unwrap_err(), REFUSED);
    }

    #[test]
    fn the_list_needs_a_filter() {
        let some = || Some("2027-01-15".to_owned());
        assert_eq!(
            list_filter(
                &ListQuery {
                    to_date: some(),
                    status: Some("any".to_owned()),
                    ..ListQuery::default()
                },
                UserId::new()
            )
            .unwrap_err(),
            REFUSED
        );
        let f = list_filter(
            &ListQuery {
                from_date: some(),
                ..ListQuery::default()
            },
            UserId::new(),
        )
        .unwrap();
        assert_eq!(
            f,
            EnvelopeFilter {
                kind: EnvelopeKind::Envelope,
                newest_first: false,
                senders: Vec::new(),
                order: Default::default(),
                descending: false,
                from: Some(day()),
                to: None,
                statuses: None,
                ids: None,
                folders: None,
                start: 0,
                count: 100,
            }
        );
        // IDs that name nothing stay a filter.
        let f = list_filter(
            &ListQuery {
                envelope_ids: Some("x".to_owned()),
                ..ListQuery::default()
            },
            UserId::new(),
        )
        .unwrap();
        assert_eq!(f.ids, Some(vec![]));
        // Bytes that were not UTF-8.
        assert_eq!(
            list_filter(
                &ListQuery {
                    envelope_ids: Some("\u{FFFD}".to_owned()),
                    ..ListQuery::default()
                },
                UserId::new()
            )
            .unwrap_err(),
            REFUSED
        );
    }
}
