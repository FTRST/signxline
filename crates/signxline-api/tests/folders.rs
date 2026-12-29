//! Folders and the recycle bin (Plan 1.3 Task 10; spec §7.3, §8.5; D-0004,
//! D-0130, D-0136): the four system folders, the envelopes of one as the
//! caller may see them, moves to the bin and back, and the checks before any
//! move.

mod common;

use std::collections::BTreeSet;

use axum::http::{Method, StatusCode};
use common::{Env, account_path, assert_code, env, inline_doc, pdf, person, t0};
use serde_json::{Value, json};
use signxline_api::jobs::{PURGE_KIND, draft_retention};
use signxline_api::list::MAX_IDS;
use signxline_core::EnvelopeId;
use signxline_core::envelope::{EnvelopeStatus, Folder};
use signxline_store::Purge;
use time::Duration;
use time::format_description::well_known::Rfc3339;

const FOLDERS: &str = "Folders_GetFolders";
const ITEMS: &str = "Folders_GetFolderItems";
const MOVE: &str = "Folders_PutFolderById";
const LIST: &str = "Envelopes_GetEnvelopes";

// ----------------------------------------------------------------- helpers

/// A draft with a document and a signer.
fn draft() -> Value {
    json!({
        "emailSubject": "Subject",
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)]},
    })
}

/// The same, sent.
fn sent() -> Value {
    let mut definition = draft();
    definition["status"] = json!("sent");
    definition
}

/// `PUT /folders/{folder}` with these `envelopeIds`.
async fn move_to(e: &Env, token: &str, folder: &str, ids: &[String]) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/folders/{folder}"));
    let body = json!({ "envelopeIds": ids });
    let (status, _, body) = e
        .call(MOVE, Method::PUT, &path, Some(token), Some(&body))
        .await;
    (status, body)
}

/// [`move_to`], which must succeed.
async fn moved(e: &Env, token: &str, folder: &str, ids: &[EnvelopeId]) -> Value {
    let ids: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let (status, body) = move_to(e, token, folder, &ids).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body
}

/// `GET /folders/{folder}{query}`.
async fn items(e: &Env, token: &str, folder: &str, query: &str) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/folders/{folder}{query}"));
    let (status, _, body) = e.call(ITEMS, Method::GET, &path, Some(token), None).await;
    (status, body)
}

/// The envelope IDs of the one folder of a `folderItemsResponse`.
fn item_ids(body: &Value) -> BTreeSet<String> {
    assert_eq!(body["folders"].as_array().map(Vec::len), Some(1), "{body}");
    body["folders"][0]["folderItems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["envelopeId"].as_str().unwrap().to_owned())
        .collect()
}

/// [`items`], which must succeed: the IDs it lists.
async fn listed(e: &Env, token: &str, folder: &str) -> BTreeSet<String> {
    let (status, body) = items(e, token, folder, "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    item_ids(&body)
}

/// The IDs of `GET /envelopes{query}`.
async fn list(e: &Env, token: &str, query: &str) -> BTreeSet<String> {
    let path = account_path(e.a.id, &format!("/envelopes{query}"));
    let (status, _, body) = e.call(LIST, Method::GET, &path, Some(token), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["envelopes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|env| env["envelopeId"].as_str().unwrap().to_owned())
        .collect()
}

fn ids(list: &[EnvelopeId]) -> BTreeSet<String> {
    list.iter().map(ToString::to_string).collect()
}

fn rfc(t: time::OffsetDateTime) -> String {
    t.format(&Rfc3339).unwrap()
}

/// The action and the `from` and `to` of the envelope's last audit event.
async fn last_move(e: &Env, id: EnvelopeId) -> (String, String, String) {
    let records = e.audit_records(id).await;
    let last = records.last().unwrap();
    (
        last.action.clone(),
        last.details.get("from").cloned().unwrap_or_default(),
        last.details.get("to").cloned().unwrap_or_default(),
    )
}

// ------------------------------------------------------------------- tests

#[tokio::test]
async fn folders_list() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, "/folders");
    let (status, _, body) = e
        .call(FOLDERS, Method::GET, &path, Some(&token), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let got: Vec<(&str, &str, &str, &str)> = body["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            (
                f["folderId"].as_str().unwrap(),
                f["name"].as_str().unwrap(),
                f["type"].as_str().unwrap(),
                f["uri"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            ("draft", "Draft", "draft", "/folders/draft"),
            ("inbox", "Inbox", "inbox", "/folders/inbox"),
            ("sentitems", "Sent Items", "sentitems", "/folders/sentitems"),
            (
                "recyclebin",
                "Deleted Items",
                "recyclebin",
                "/folders/recyclebin"
            ),
        ]
    );

    // A token for another account gets nothing.
    let other = e.token(&e.sender_a, e.b.id, &["signature"]).await;
    let path = account_path(e.b.id, "/folders");
    let (status, _, _) = e
        .call(FOLDERS, Method::GET, &path, Some(&other), None)
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn folder_items_visible_only() {
    let e = env().await;
    let sender = e.token_a(&e.sender_a).await;
    let admin = e.token_a(&e.admin_a).await;
    let other = e.other_sender().await;
    let mine = e.create_envelope(&sender, &draft()).await;
    let theirs = e.create_envelope(&other, &draft()).await;
    let out = e.create_envelope(&sender, &sent()).await;

    let (status, body) = items(&e, &sender, "draft", "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(item_ids(&body), ids(&[mine]));
    assert_eq!(body["resultSetSize"], "1");
    assert_eq!(body["totalSetSize"], "1");
    assert_eq!(body["startPosition"], "0");
    assert_eq!(body["endPosition"], "0");
    let folder = &body["folders"][0];
    assert_eq!(folder["folderId"], "draft");
    assert_eq!(folder["uri"], "/folders/draft");

    assert_eq!(listed(&e, &other, "draft").await, ids(&[theirs]));
    assert_eq!(listed(&e, &admin, "draft").await, ids(&[mine, theirs]));
    assert_eq!(listed(&e, &other, "sentitems").await, ids(&[]));
    assert_eq!(listed(&e, &sender, "inbox").await, ids(&[]));

    // An item's fields.
    let (status, body) = items(&e, &sender, "SentItems", "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(item_ids(&body), ids(&[out]));
    let item = &body["folders"][0]["folderItems"][0];
    assert_eq!(item["envelopeId"], out.to_string());
    assert_eq!(item["envelopeUri"], format!("/envelopes/{out}"));
    assert_eq!(
        item["recipientsUri"],
        format!("/envelopes/{out}/recipients")
    );
    assert_eq!(item["folderId"], "sentitems");
    assert_eq!(item["folderUri"], "/folders/sentitems");
    assert_eq!(item["status"], "sent");
    assert_eq!(item["subject"], "Subject");
    assert_eq!(item["senderUserId"], e.sender_a.id.to_string());
    assert_eq!(item["createdDateTime"], rfc(t0()));
    assert_eq!(item["sentDateTime"], rfc(t0()));
    assert!(item.get("completedDateTime").is_none(), "{item}");

    // Paging, as for the envelope list.
    let (status, body) = items(&e, &admin, "draft", "?start_position=1&count=1").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(item_ids(&body).len(), 1);
    assert_eq!(body["resultSetSize"], "1");
    assert_eq!(body["totalSetSize"], "2");
    assert_eq!(body["startPosition"], "1");
    assert_eq!(body["endPosition"], "1");
    let (status, body) = items(&e, &admin, "draft", "?count=0").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(item_ids(&body).len(), 0);
    assert_eq!(body["totalSetSize"], "2");
    for query in ["?count=-1", "?start_position=x", "?count=1&count=2"] {
        assert_code(
            &items(&e, &admin, "draft", query).await,
            "INVALID_REQUEST_PARAMETER",
        );
    }
}

/// A folder is addressed by its ID, never by its name (D-0183).
#[tokio::test]
async fn move_by_name_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &sent()).await;
    for name in ["Deleted%20Items", "Sent%20Items", "Recycle%20Bin"] {
        let got = move_to(&e, &token, name, &[id.to_string()]).await;
        assert_code(&got, "FOLDER_DOES_NOT_EXIST");
    }
    moved(&e, &token, "recyclebin", &[id]).await;
    assert_eq!(listed(&e, &token, "recyclebin").await, ids(&[id]));
}

#[tokio::test]
async fn move_draft_to_bin_and_back() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &draft()).await;

    let body = moved(&e, &token, "recyclebin", &[id]).await;
    assert_eq!(
        body,
        json!({"envelopes": [{
            "envelopeId": id.to_string(),
            "status": "created",
            "statusDateTime": rfc(t0()),
            "uri": format!("/envelopes/{id}"),
        }]})
    );
    let row = e.read_envelope(id).await;
    assert_eq!(row.status, EnvelopeStatus::Created);
    assert_eq!(row.folder, Folder::RecycleBin);
    assert_eq!(row.deleted_at, Some(t0()));
    assert_eq!(
        last_move(&e, id).await,
        ("move".into(), "draft".into(), "recyclebin".into())
    );
    assert_eq!(listed(&e, &token, "draft").await, ids(&[]));
    assert_eq!(listed(&e, &token, "recyclebin").await, ids(&[id]));

    // A draft in the bin is read-only until it is restored.
    let (status, body) = e
        .on_envelope(
            ("Envelopes_PutEnvelope", Method::PUT),
            id,
            "",
            &token,
            Some(&json!({"emailSubject": "Other"})),
        )
        .await;
    assert_code(&(status, body), "ENVELOPE_INVALID_STATUS");

    // Restored to `sentitems`, a draft returns to `draft`.
    e.clock.advance(Duration::minutes(10));
    let body = moved(&e, &token, "sentitems", &[id]).await;
    assert_eq!(body["envelopes"][0]["status"], "created");
    let row = e.read_envelope(id).await;
    assert_eq!(row.status, EnvelopeStatus::Created);
    assert_eq!(row.folder, Folder::Draft);
    assert_eq!(row.deleted_at, None);
    assert_eq!(
        last_move(&e, id).await,
        ("move".into(), "recyclebin".into(), "draft".into())
    );
    assert_eq!(listed(&e, &token, "draft").await, ids(&[id]));

    // A move to the folder it is in changes nothing.
    let records = e.audit_records(id).await.len();
    let version = e.read_envelope(id).await.version;
    moved(&e, &token, "recyclebin", &[id]).await;
    let version_in_bin = e.read_envelope(id).await.version;
    moved(&e, &token, "recyclebin", &[id]).await;
    assert_eq!(e.read_envelope(id).await.version, version_in_bin);
    assert_eq!(version_in_bin, version + 1);
    assert_eq!(e.audit_records(id).await.len(), records + 1);

    // Purge jobs: one from the first move to the bin, none from the restore,
    // one from the move to the bin after it, none from the move that changed
    // nothing: 1 + 0 + 1 + 0 = 2.
    assert_eq!(e.faults.enqueued(PURGE_KIND).len(), 2);
}

#[tokio::test]
async fn move_skips_envelope_purged_after_check() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let first = e.create_envelope(&token, &draft()).await;
    let second = e.create_envelope(&token, &draft()).await;
    moved(&e, &token, "recyclebin", &[first, second]).await;
    let deleted_at = e.read_envelope(first).await.deleted_at.unwrap();

    // Right after the check's read, the first is purged, as its purge job
    // would when it is due. The first rollback of the request reads the
    // caller's account, the second ends the check's read (`check_moves`).
    let (store, account) = (e.store.clone(), e.a.id);
    let retention = draft_retention(&e.api.config);
    let due = deleted_at + Duration::days(31);
    e.faults.set_after_rollback(1, async move {
        let mut tx = store.begin().await.unwrap();
        let outcome = tx
            .purge_draft(account, first, deleted_at, retention, due)
            .await
            .unwrap();
        assert!(matches!(outcome, Purge::Purged(_)));
        tx.commit().await.unwrap();
    });

    e.clock.advance(Duration::minutes(10));
    let body = moved(&e, &token, "sentitems", &[first, second]).await;
    let moved_ids: Vec<String> = body["envelopes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|env| env["envelopeId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(moved_ids, vec![second.to_string()], "{body}");

    // The second was restored: a restored draft returns to `draft`.
    let row = e.read_envelope(second).await;
    assert_eq!(row.status, EnvelopeStatus::Created);
    assert_eq!((row.folder, row.deleted_at), (Folder::Draft, None));

    // The first is gone.
    let mut tx = e.store.begin().await.unwrap();
    let gone = tx
        .get_envelope(
            e.a.id,
            first,
            &e.admin_viewer(),
            signxline_store::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(gone.is_none());
}

#[tokio::test]
async fn move_sent_to_bin_voids() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &sent()).await;
    let before = e.audit_records(id).await.len();

    e.clock.advance(Duration::minutes(5));
    let body = moved(&e, &token, "recyclebin", &[id]).await;
    let at = t0() + Duration::minutes(5);
    assert_eq!(body["envelopes"][0]["status"], "voided");
    assert_eq!(body["envelopes"][0]["statusDateTime"], rfc(at));
    let row = e.read_envelope(id).await;
    assert_eq!(row.status, EnvelopeStatus::Voided);
    assert_eq!(row.voided_reason.as_deref(), Some("Deleted by sender"));
    assert_eq!(row.voided_at, Some(at));
    assert_eq!(row.last_status_at, at);
    assert_eq!(row.folder, Folder::RecycleBin);
    assert_eq!(row.deleted_at, Some(at));
    let actions: Vec<String> = e
        .audit_after(id, before)
        .await
        .into_iter()
        .map(|(action, _)| action)
        .collect();
    assert_eq!(actions, ["void", "move"]);
    // Only a draft is purged.
    assert!(e.faults.enqueued(PURGE_KIND).is_empty());
}

#[tokio::test]
async fn restore_voided_stays_voided() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let first = e.create_envelope(&token, &sent()).await;
    let second = e.create_envelope(&token, &sent()).await;
    moved(&e, &token, "recyclebin", &[first, second]).await;

    e.clock.advance(Duration::minutes(10));
    let body = moved(&e, &token, "sentitems", &[first]).await;
    assert_eq!(body["envelopes"][0]["status"], "voided");
    // Its status did not change with the restore.
    assert_eq!(body["envelopes"][0]["statusDateTime"], rfc(t0()));
    let row = e.read_envelope(first).await;
    assert_eq!(row.status, EnvelopeStatus::Voided);
    assert_eq!(row.folder, Folder::SentItems);
    assert_eq!(row.deleted_at, None);
    assert_eq!(row.voided_at, Some(t0()));

    moved(&e, &token, "inbox", &[second]).await;
    let row = e.read_envelope(second).await;
    assert_eq!(row.status, EnvelopeStatus::Voided);
    assert_eq!(row.folder, Folder::Inbox);
    assert_eq!(row.deleted_at, None);
    assert_eq!(listed(&e, &token, "inbox").await, ids(&[second]));
    assert_eq!(
        last_move(&e, second).await,
        ("move".into(), "recyclebin".into(), "inbox".into())
    );
}

#[tokio::test]
async fn move_to_draft_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let binned = e.create_envelope(&token, &draft()).await;
    let kept = e.create_envelope(&token, &draft()).await;
    moved(&e, &token, "recyclebin", &[binned]).await;
    let version = e.read_envelope(binned).await.version;

    for folder in ["draft", "Draft"] {
        let got = move_to(&e, &token, folder, &[binned.to_string()]).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    let got = move_to(&e, &token, "draft", &[kept.to_string()]).await;
    assert_code(&got, "INVALID_REQUEST_PARAMETER");

    // A move the rules do not name (a draft outside the bin to
    // `sentitems`) refuses the whole call: the binned draft is not restored.
    let got = move_to(
        &e,
        &token,
        "sentitems",
        &[binned.to_string(), kept.to_string()],
    )
    .await;
    assert_code(&got, "INVALID_REQUEST_PARAMETER");

    let row = e.read_envelope(binned).await;
    assert_eq!((row.folder, row.version), (Folder::RecycleBin, version));
    assert_eq!(e.read_envelope(kept).await.folder, Folder::Draft);
}

#[tokio::test]
async fn unknown_folder_refused() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &draft()).await;
    let version = e.read_envelope(id).await.version;

    let guid = EnvelopeId::new().to_string();
    for folder in ["archive", "drafts", guid.as_str()] {
        assert_code(
            &items(&e, &token, folder, "").await,
            "FOLDER_DOES_NOT_EXIST",
        );
        assert_code(
            &move_to(&e, &token, folder, &[id.to_string()]).await,
            "FOLDER_DOES_NOT_EXIST",
        );
    }
    let row = e.read_envelope(id).await;
    assert_eq!((row.folder, row.version), (Folder::Draft, version));
}

#[tokio::test]
async fn move_with_unknown_id_moves_nothing() {
    let e = env().await;
    let sender = e.token_a(&e.sender_a).await;
    let other = e.other_sender().await;
    let mine = e.create_envelope(&sender, &draft()).await;
    let theirs = e.create_envelope(&other, &draft()).await;

    for unknown in [
        theirs.to_string(),
        EnvelopeId::new().to_string(),
        "not-a-guid".to_owned(),
    ] {
        let got = move_to(&e, &sender, "recyclebin", &[mine.to_string(), unknown]).await;
        assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
    }
    // Neither moved.
    for id in [mine, theirs] {
        let row = e.read_envelope(id).await;
        assert_eq!((row.folder, row.deleted_at), (Folder::Draft, None));
    }
    assert!(e.faults.enqueued(PURGE_KIND).is_empty());

    // No ID, no list, or too many.
    assert_code(
        &move_to(&e, &sender, "recyclebin", &[]).await,
        "INVALID_REQUEST_PARAMETER",
    );
    let path = account_path(e.a.id, "/folders/recyclebin");
    let (status, _, body) = e
        .call(MOVE, Method::PUT, &path, Some(&sender), Some(&json!({})))
        .await;
    assert_code(&(status, body), "INVALID_REQUEST_PARAMETER");
    let many: Vec<String> = (0..=MAX_IDS).map(|_| mine.to_string()).collect();
    assert_code(
        &move_to(&e, &sender, "recyclebin", &many).await,
        "INVALID_REQUEST_PARAMETER",
    );

    // The same ID twice moves it once; the admin may move the other's.
    let admin = e.token_a(&e.admin_a).await;
    let body = moved(&e, &admin, "recyclebin", &[mine, mine, theirs]).await;
    assert_eq!(body["envelopes"].as_array().unwrap().len(), 2);
    for id in [mine, theirs] {
        assert_eq!(e.read_envelope(id).await.folder, Folder::RecycleBin);
    }
}

#[tokio::test]
async fn bin_listed_only_when_named() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let binned = e.create_envelope(&token, &draft()).await;
    let kept = e.create_envelope(&token, &draft()).await;
    moved(&e, &token, "recyclebin", &[binned]).await;

    assert_eq!(
        list(&e, &token, "?from_date=2000-01-01").await,
        ids(&[kept])
    );
    let by_id = format!("?envelope_ids={binned},{kept}");
    assert_eq!(list(&e, &token, &by_id).await, ids(&[kept]));
    assert_eq!(
        list(&e, &token, "?from_date=2000-01-01&folder_ids=recyclebin").await,
        ids(&[binned])
    );
    assert_eq!(
        list(&e, &token, "?folder_ids=draft,recyclebin").await,
        ids(&[binned, kept])
    );
    assert_eq!(listed(&e, &token, "draft").await, ids(&[kept]));
    assert_eq!(listed(&e, &token, "recyclebin").await, ids(&[binned]));
}
