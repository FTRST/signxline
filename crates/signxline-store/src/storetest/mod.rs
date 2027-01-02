//! The shared test suite. Every driver runs it with a factory that returns a
//! fresh, empty store for each case:
//!
//! ```ignore
//! storetest::run_all(|| async { Arc::new(make_store().await) as Arc<dyn Store> }).await;
//! ```

mod account_settings;
pub mod completion;
mod connect;
pub mod hosted;
mod reflow;
mod seal;
mod signing;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use signxline_core::audit::{Actor, AuditEvent, audit_hash, next_record, verify_chain};
use signxline_core::envelope::{EnvelopeStatus, Folder, RecipientKind, RecipientStatus};
use signxline_core::tabs::{Alignment, AnchorSpec, FontSize, TabProps, TabType, Units};
use signxline_core::{
    AccountId, BlobId, EnvelopeId, IntegrationKeyId, JobId, KeyRing, MasterKey, PageId,
    RecipientIdGuid, SealedSecret, Secret, TabId, UserId,
};
use time::OffsetDateTime;
use tokio::sync::{Barrier, oneshot};
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    Account, AccountChange, AccountFieldRow, AnchorSourceRow, AuditEventRow, AuthCode, AuthRequest,
    BlobMeta, Builtin, CodeUse, Consent, CustomFieldRow, Derived, Detach, DisclosureRow,
    DocumentPrepRow, DocumentRow, Driver, EnvelopeFilter, EnvelopePrepRow, EnvelopeRow,
    InsertPages, IntegrationKey, Job, JobStatus, KeyPurpose, LoginSession, Membership, Migration,
    MismatchReason, NewJob, PageImageRow, PageRow, Placed, Purge, RecipientRow, RefreshToken,
    RefreshUse, RsaPublicKey, SchemaState, SigningKey, SourceFields, SourceState, Store,
    StoreError, TabFilter, TabKind, TabOrigin, TabPosition, TabRow, TemplateRow, Tx, User,
    UserStatus, Viewer, migration_checksum,
};

use account_settings::*;
use completion::*;
use connect::*;
use reflow::*;
use seal::*;
pub use signing::group_hold;
use signing::*;

type Case = fn(Arc<dyn Store>) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;

macro_rules! cases {
    ($($name:ident),* $(,)?) => {
        &[$((stringify!($name), |s| Box::pin($name(s)))),*]
    };
}

const CASES: &[(&str, Case)] = cases![
    workflow_trial_hold,
    a_template_is_not_an_envelope,
    template_rows_are_kept,
    templates_are_listed,
    account_roundtrip,
    read_transaction_beside_a_writer,
    account_rename_keeps_settings,
    account_settings_are_locked,
    account_lock_lets_envelopes_through,
    account_changes_in_order,
    account_field_ids_not_reused,
    account_fields_scoped_to_account,
    user_email_lookup_case_insensitive,
    duplicate_email_conflicts,
    one_default_membership_per_user,
    memberships_ordered_default_first,
    blob_meta_scoped_to_account,
    rollback_discards,
    migrate_is_idempotent,
    refuses_newer_schema,
    works_with_a_newer_schema_that_allows_it,
    an_outdated_worker_gets_no_jobs,
    edited_migration_refused,
    missing_migration_refused,
    skipped_migration_refused,
    checksum_ignores_crlf,
    concurrent_migrate_is_safe,
    concurrent_versions_never_mix,
    init_instance_once,
    enqueue_in_tx_visible_after_commit,
    rolled_back_job_never_runs,
    claim_respects_run_at_and_kind,
    expired_lease_reclaimed,
    heartbeat_after_reclaim_is_lease_lost,
    stale_claim_by_the_same_worker_is_lease_lost,
    fail_backoff_schedule,
    permanent_failure_stops,
    max_attempts_marks_failed,
    expired_last_attempt_fails,
    dedupe_key_collapses,
    concurrent_claims_are_disjoint,
    integration_key_roundtrip,
    public_keys_of_an_account,
    all_keys_of_an_account,
    integration_key_delete_cascades,
    integration_key_disable_ends_visits,
    client_secret_hash_unique,
    rsa_keys_scoped_to_integration_key,
    consent_widens_never_narrows,
    totp_secret_set_and_cleared,
    totp_step_only_moves_forward,
    totp_step_once_concurrently,
    first_signing_key_once_concurrently,
    rotate_retires_the_live_key,
    upsert_user_keeps_totp,
    client_secret_add_list_remove,
    rsa_key_remove,
    delete_membership_removes_one,
    times_compare_across_fractions,
    auth_request_bound_to_session,
    console_access_is_deleted_by_age,
    auth_code_used_once,
    auth_code_used_once_concurrently,
    expired_auth_code_unknown,
    refresh_rotation_once_concurrently,
    refresh_reuse_reported,
    revoke_family_revokes_all_members,
    refresh_family_is_read_in_every_state,
    take_auth_request_once_concurrently,
    rebind_auth_request_moves_binding,
    identity_constraints,
    oldest_live_invitation,
    one_shot_identity_rows,
    fresh_rebind,
    replay_during_redeem_leaves_no_live_token,
    reuse_during_refresh_leaves_no_live_token,
    reuse_during_other_rotation_leaves_no_live_token,
    replay_during_first_rotation_leaves_no_live_token,
    login_session_expiry,
    login_session_delete,
    delete_user_sessions_only_that_user,
    mark_totp_passed_once,
    totp_failures_count,
    delete_expired_oauth_keeps_live_rows,
    envelope_roundtrip,
    envelope_reads_filter_by_viewer,
    envelope_version_cas,
    children_scoped_to_account,
    children_filter_by_viewer,
    recipient_ids_unique_in_envelope,
    recipient_update_and_delete,
    document_insert_replace_delete,
    custom_field_name_unique,
    custom_field_update_and_delete,
    audit_roundtrip_in_order,
    last_audit_event_is_highest_seq,
    audit_seq_unique,
    envelope_times_compare_across_fractions,
    document_blob_used_once,
    list_filters_by_viewer_in_sql,
    list_orders_and_pages,
    list_filters_dates_status_ids_folders,
    list_by_sender_and_order,
    list_hides_bin_unless_named,
    blob_ids_present_scoped,
    envelope_version_cas_once_concurrently,
    custom_field_edits_cas_once_concurrently,
    disclosure_upsert_and_scope,
    purge_needs_bin_draft_and_age,
    purge_removes_children_and_blob_rows,
    purge_keeps_audit_events,
    restore_races_purge,
    prep_rows_roundtrip,
    pages_replace_and_cascade,
    tabs_roundtrip_in_seq,
    tabs_filter_by_viewer,
    tabs_cascade_with_recipient,
    fixed_tabs_cascade_with_document,
    radio_children_cascade_with_group,
    delete_placed_anchors_and_transform,
    anchored_radio_group_lifecycle,
    pages_deleted_after_document_update,
    rendered_blob_delete_refused_while_images,
    anchor_sources_state,
    derived_blobs_taken_in_order,
    page_image_insert_only_for_current_blob,
    page_image_insert_once,
    page_image_rows_filter_by_viewer,
    preparation_cas_races_tab_change,
    purge_takes_derived_blobs,
    pages_inserted_once,
    pages_insert_for_old_blob_is_refused,
    pages_insert_races_document_change,
    pages_kept_when_they_match,
    page_image_insert_races_working_copy,
    retransform_takes_old_working_copy,
    page_image_insert_races_document_change,
    tab_detached_from_source,
    group_of_absent_radios_deleted,
    pages_insert_races_preparation,
    anchor_source_lifecycle,
    tab_rows_debug_hides_values,
    radios_and_sources_need_a_radio_group,
    radio_group_never_anchor_placed,
    update_tab_keeps_the_stored_shape,
    page_lists_of_wrong_shape_refused,
    connect_config_roundtrip_and_scope,
    connect_id_never_reused,
    connect_limits_hold_concurrently,
    hmac_keys_go_by_index,
    notification_and_snapshot_scoped,
    deliveries_go_out_one_by_one,
    delivery_attempts_and_end,
    delivery_chain_never_strands,
    repair_restarts_a_stream,
    rolled_back_delivery_leaves_nothing,
    finished_deliveries_deleted,
    ended_connect_jobs_deleted,
    concurrent_config_updates_keep_both,
    lanes_share_the_workers,
    accounts_have_lanes_of_their_own,
    waiting_events_end_with_their_generation,
    some_changes_end_the_waits,
    a_transaction_holds_its_job,
    a_name_is_looked_up_and_added_at_once,
    a_backlog_does_not_go_first,
    converted_document_keeps_its_source,
    reflow_round_trip,
    reflow_replaced_and_deleted,
    purge_takes_source_blobs,
    view_opens_once,
    link_follows_the_address,
    a_link_ends_with_its_purpose,
    a_late_view_only_reads,
    an_attempt_is_settled_once,
    wrong_codes_lock_once,
    a_lookup_and_a_save_overlap,
    a_void_and_a_link_overlap,
    changes_end_sessions_and_views,
    a_host_hands_over_once,
    a_host_who_leaves_ends_the_visit,
    parallel_codes_all_count,
    codes_count_from_the_right_one,
    right_codes_at_once_leave_the_wrong_ones,
    a_late_check_is_wrong,
    a_check_of_another_hash_is_wrong,
    open_attempts_are_kept,
    open_attempts_are_settled,
    lost_attempts_are_settled,
    a_lost_lock_is_found_once,
    a_code_only_when_asked_for,
    session_ends,
    a_session_can_be_ended,
    higher_seq_wins,
    signer_writes_check_the_session,
    filling_in_needs_more_than_a_session,
    a_refused_grant_is_no_activity,
    a_new_address_and_a_save_overlap,
    a_void_waits_for_a_save,
    a_save_waits_for_a_void,
    no_value_after_the_finish,
    old_adoptions_stay,
    a_new_person_finds_nothing,
    images_go_with_their_adoption,
    recipient_actor_round_trips,
    mails_end_once,
    a_mail_knows_its_place,
    a_refusal_takes_back_one_attempt,
    doubtful_mails_are_dropped,
    invited_at_this_address,
    expired_signing_rows_go,
    a_removed_recipient_leaves_only_the_trail,
    a_value_needs_the_signers_tab,
    filled_tabs_keep_the_original,
    cleanup_waits_for_nobody,
    completion_rows,
    completion_candidates,
    seal_keys_roundtrip,
    one_seal_key_in_use,
    seal_serials_are_unique,
    seal_authority_lock,
    seal_key_replaced_and_revoked,
    seal_authority_replaced,
    seal_crl_number_only_grows,
];

/// Runs every case, each on a store from `make`. Panics on the first failure,
/// naming the case.
pub async fn run_all<F, Fut>(make: F)
where
    F: Fn() -> Fut,
    Fut: Future<Output = Arc<dyn Store>>,
{
    for (name, case) in CASES {
        let store = make().await;
        eprintln!("storetest: {name}");
        case(store).await;
    }
}

// ---------------------------------------------------------------- helpers

async fn migrated(store: &Arc<dyn Store>) {
    store.migrate().await.expect("migrate");
}

fn now() -> OffsetDateTime {
    // Whole seconds, so values survive every driver's timestamp type.
    OffsetDateTime::from_unix_timestamp(OffsetDateTime::now_utc().unix_timestamp()).unwrap()
}

fn account(name: &str) -> Account {
    let keys = KeyRing::new(MasterKey::generate());
    Account {
        id: AccountId::new(),
        name: name.to_owned(),
        wrapped_key: keys.new_account_key().1,
        settings: json!({ "k": name }),
        created_at: now(),
    }
}

fn user(email: &str) -> User {
    User {
        id: UserId::new(),
        email: email.to_owned(),
        name: "A User".to_owned(),
        password_hash: Some(Secret("$argon2id$test".to_owned())),
        status: UserStatus::Active,
        created_at: now(),
    }
}

async fn put_account(store: &Arc<dyn Store>, a: &Account) {
    let mut tx = store.begin().await.unwrap();
    tx.upsert_account(a).await.unwrap();
    tx.commit().await.unwrap();
}

async fn put_user(store: &Arc<dyn Store>, u: &User) {
    let mut tx = store.begin().await.unwrap();
    tx.upsert_user(u).await.unwrap();
    tx.commit().await.unwrap();
}

/// A migration list made of the driver's first migration and extra
/// `CREATE TABLE` steps with the given versions.
fn list(store: &Arc<dyn Store>, extra: &[i64]) -> Vec<Migration> {
    let mut out = vec![store.migrations()[0].clone()];
    for &v in extra {
        let sql: &'static str =
            Box::leak(format!("CREATE TABLE t_{v} (x INTEGER);").into_boxed_str());
        let name: &'static str = Box::leak(format!("t_{v}").into_boxed_str());
        out.push(Migration {
            version: v,
            name,
            sql,
        });
    }
    out
}

fn mismatch(result: Result<impl std::fmt::Debug, StoreError>) -> (i64, MismatchReason) {
    match result {
        Err(StoreError::MigrationMismatch { version, reason }) => (version, reason),
        other => panic!("expected MigrationMismatch, got {other:?}"),
    }
}

// ------------------------------------------------------------------ cases

async fn account_roundtrip(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = account("Example Co");
    put_account(&store, &a).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_account(a.id).await.unwrap(), Some(a.clone()));
    assert_eq!(tx.get_account(AccountId::new()).await.unwrap(), None);
    tx.rollback().await.unwrap();
}

/// A read transaction starts and reads while a writer holds its transaction
/// open, sees only what was committed, and refuses to write (#118).
async fn read_transaction_beside_a_writer(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b, c) = (account("A"), account("B"), account("C"));
    put_account(&store, &a).await;
    let mut writer = store.begin().await.unwrap();
    writer.upsert_account(&b).await.unwrap();
    let mut read = store.begin_read().await.unwrap();
    assert_eq!(read.get_account(a.id).await.unwrap(), Some(a.clone()));
    assert_eq!(read.get_account(b.id).await.unwrap(), None);
    writer.commit().await.unwrap();
    // Last: on PostgreSQL a failed statement ends the transaction.
    let write = read.upsert_account(&c).await;
    assert!(
        matches!(write, Err(StoreError::Db(_))),
        "a write in a read transaction: {write:?}"
    );
    drop(read);
    let mut tx = store.begin_read().await.unwrap();
    assert_eq!(tx.get_account(b.id).await.unwrap(), Some(b));
    assert_eq!(tx.get_account(c.id).await.unwrap(), None);
    tx.rollback().await.unwrap();
}

async fn user_email_lookup_case_insensitive(store: Arc<dyn Store>) {
    migrated(&store).await;
    let u = user("Ann@Example.test");
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.find_user_by_email("ann@example.TEST").await.unwrap(),
        Some(u.clone())
    );
    assert_eq!(tx.get_user(u.id).await.unwrap(), Some(u));
    assert_eq!(
        tx.find_user_by_email("bob@example.test").await.unwrap(),
        None
    );
}

async fn duplicate_email_conflicts(store: Arc<dyn Store>) {
    migrated(&store).await;
    put_user(&store, &user("ann@example.test")).await;
    let mut tx = store.begin().await.unwrap();
    let result = tx.upsert_user(&user("ANN@example.test")).await;
    assert!(matches!(result, Err(StoreError::Conflict(_))), "{result:?}");
}

async fn one_default_membership_per_user(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b, u) = (account("A"), account("B"), user("ann@example.test"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    for account_id in [a.id, b.id] {
        tx.upsert_membership(&Membership {
            user_id: u.id,
            account_id,
            is_default: true,
            profile: Builtin::Sender.into(),
            status: crate::MemberStatus::Active,
            added_at: None,
            closed_at: None,
        })
        .await
        .unwrap();
    }
    let lock = tx.share_rights(a.id).await.unwrap();
    let held = tx.rights_of(&lock, u.id, u.id).await.unwrap().unwrap();
    assert!(held.rights.has(signxline_core::rights::Right::Send));
    let ms = tx.memberships_for_user(u.id).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(ms.len(), 2);
    assert_eq!(ms.iter().filter(|m| m.is_default).count(), 1);
    assert!(ms[0].is_default && ms[0].account_id == b.id);
}

async fn memberships_ordered_default_first(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (z, m, a) = (account("Zed"), account("Mid"), account("Alpha"));
    let u = user("ann@example.test");
    for x in [&z, &m, &a] {
        put_account(&store, x).await;
    }
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    for (x, is_default, role) in [
        (&a, false, Builtin::Sender),
        (&z, true, Builtin::Admin),
        (&m, false, Builtin::Sender),
    ] {
        tx.upsert_membership(&Membership {
            user_id: u.id,
            account_id: x.id,
            is_default,
            profile: role.into(),
            status: crate::MemberStatus::Active,
            added_at: None,
            closed_at: None,
        })
        .await
        .unwrap();
    }
    let ids: Vec<_> = tx
        .memberships_for_user(u.id)
        .await
        .unwrap()
        .iter()
        .map(|m| m.account_id)
        .collect();
    assert_eq!(ids, [z.id, a.id, m.id]);
    let roles: Vec<_> = tx
        .memberships_for_user(u.id)
        .await
        .unwrap()
        .iter()
        .map(|m| m.profile)
        .collect();
    assert_eq!(
        roles,
        [
            Builtin::Admin.into(),
            Builtin::Sender.into(),
            Builtin::Sender.into()
        ]
    );
}

async fn blob_meta_scoped_to_account(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let id = BlobId::new();
    let meta = BlobMeta {
        id,
        account_id: a.id,
        sha256: [9u8; 32],
        size: 1234,
        content_type: "application/pdf".to_owned(),
        wrapped_dek: a.wrapped_key.clone(),
        storage_key: format!("{}/{}", a.id, id),
        created_at: now(),
    };
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&meta).await.unwrap();
    assert_eq!(tx.get_blob_meta(a.id, id).await.unwrap(), Some(meta));
    assert_eq!(tx.get_blob_meta(b.id, id).await.unwrap(), None);
}

async fn rollback_discards(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = account("A");
    let mut tx = store.begin().await.unwrap();
    tx.upsert_account(&a).await.unwrap();
    tx.rollback().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_account(a.id).await.unwrap(), None);
}

async fn migrate_is_idempotent(store: Arc<dyn Store>) {
    let n = store.migrations().len() as u32;
    let binary = store.migrations().last().unwrap().version;
    assert_eq!(
        store.check_schema(store.migrations()).await.unwrap(),
        SchemaState::Empty { binary }
    );
    assert_eq!(store.migrate().await.unwrap(), n);
    assert_eq!(store.migrate().await.unwrap(), 0);
    assert_eq!(
        store.check_schema(store.migrations()).await.unwrap(),
        SchemaState::Current { version: binary }
    );
    store.instance().await.unwrap();
}

async fn refuses_newer_schema(store: Arc<dyn Store>) {
    store.migrate_with(&list(&store, &[2])).await.unwrap();
    let older = list(&store, &[]);
    for result in [
        store.check_schema(&older).await.map(|_| ()),
        store.migrate_with(&older).await.map(|_| ()),
    ] {
        assert!(
            matches!(result, Err(StoreError::SchemaTooNew { db: 2, binary: 1 })),
            "{result:?}"
        );
    }
}

async fn works_with_a_newer_schema_that_allows_it(store: Arc<dyn Store>) {
    let mut newer = list(&store, &[2, 3, 4]);
    newer[2].sql = "-- oldest-server: 0002\nCREATE TABLE t_3 (x INTEGER);";
    newer[3].sql = "-- oldest-server: 0003\nCREATE TABLE t_4 (x INTEGER);";
    let known = |n| list(&store, &[2, 3][..n]);
    store.migrate_with(&newer[..3]).await.unwrap();
    let ahead = SchemaState::Ahead { db: 3, binary: 2 };
    assert_eq!(store.check_schema(&known(1)).await.unwrap(), ahead);
    // An older `migrate` has nothing to do.
    assert_eq!(store.migrate_with(&known(1)).await.unwrap(), 0);
    let refused = |result: Result<SchemaState, StoreError>, db| match result {
        Err(StoreError::SchemaTooNew { db: found, .. }) => assert_eq!(found, db),
        other => panic!("{other:?}"),
    };
    refused(store.check_schema(&known(0)).await, 3);
    // What it knows has to be what ran.
    let mut edited = known(1);
    edited[1].sql = "CREATE TABLE t_2 (y INTEGER);";
    assert_eq!(
        mismatch(store.check_schema(&edited).await),
        (2, MismatchReason::Changed)
    );
    // The strictest of the newer ones counts.
    store.migrate_with(&newer).await.unwrap();
    refused(store.check_schema(&known(1)).await, 4);
}

/// Another process migrates while a worker of this version runs.
async fn an_outdated_worker_gets_no_jobs(store: Arc<dyn Store>) {
    migrated(&store).await;
    let mut newer = store.migrations().to_vec();
    let latest = newer.last().unwrap().version;
    let minute = Duration::from_secs(60);
    let steps = [
        ("t_a", latest + 1, format!("{latest:0>4}"), true),
        ("t_b", latest + 2, "this".to_owned(), false),
    ];
    for (name, version, oldest, gets_it) in steps {
        let sql = format!("-- oldest-server: {oldest}\nCREATE TABLE {name} (x INTEGER);");
        newer.push(Migration {
            version,
            name,
            sql: Box::leak(sql.into_boxed_str()),
        });
        // Its worker died, and it was the last attempt.
        let last = NewJob {
            max_attempts: 1,
            ..job("dead")
        };
        let dead = enqueue(&store, last).await;
        let taken = store.claim_jobs("w", &["dead"], 1, Duration::ZERO).await;
        assert_eq!(taken.unwrap().len(), 1);
        tokio::time::sleep(Duration::from_millis(5)).await;
        store.migrate_with(&newer).await.unwrap();
        let id = enqueue(&store, job("k")).await;
        let claimed = claim_one(&store, "w", minute).await;
        let failed = get(&store, dead).await.status == JobStatus::Failed;
        assert_eq!(failed, gets_it);
        assert_eq!(claimed.map(|j| j.id), gets_it.then_some(id));
        if !gets_it {
            let left = get(&store, id).await;
            assert_eq!((left.status, left.attempts), (JobStatus::Queued, 0));
        }
    }
}

/// Two versions with a different migration 2 migrate at once: one of them wins,
/// and the other one applies nothing on top of it.
async fn concurrent_versions_never_mix(store: Arc<dyn Store>) {
    store.migrate_with(&list(&store, &[])).await.unwrap();
    let a = list(&store, &[2, 3]);
    let mut b = list(&store, &[2, 3, 4]);
    b[1].sql = "CREATE TABLE other (x INTEGER);";
    let (done_a, done_b) = tokio::join!(store.migrate_with(&a), store.migrate_with(&b));
    assert!(done_a.is_ok() != done_b.is_ok(), "{done_a:?} {done_b:?}");
    let winner = if done_a.is_ok() { &a } else { &b };
    let version = winner.last().unwrap().version;
    assert_eq!(
        store.check_schema(winner).await.unwrap(),
        SchemaState::Current { version }
    );
}

async fn edited_migration_refused(store: Arc<dyn Store>) {
    store.migrate_with(&list(&store, &[2])).await.unwrap();
    let mut edited = list(&store, &[2, 3]);
    edited[1].sql = "CREATE TABLE t_2 (x INTEGER, y INTEGER);";
    assert_eq!(
        mismatch(store.migrate_with(&edited).await),
        (2, MismatchReason::Changed)
    );
    // Nothing was applied: version 3 is still missing.
    assert_eq!(
        store.check_schema(&list(&store, &[2, 3])).await.unwrap(),
        SchemaState::Pending { db: 2, binary: 3 }
    );
}

async fn missing_migration_refused(store: Arc<dyn Store>) {
    store.migrate_with(&list(&store, &[2, 3])).await.unwrap();
    let mut without_2 = list(&store, &[3]);
    assert_eq!(
        mismatch(store.check_schema(&without_2).await),
        (2, MismatchReason::Missing)
    );
    without_2 = list(&store, &[2, 3]);
    without_2[1].name = "renamed";
    assert_eq!(
        mismatch(store.migrate_with(&without_2).await),
        (2, MismatchReason::Renamed)
    );
}

async fn skipped_migration_refused(store: Arc<dyn Store>) {
    store.migrate_with(&list(&store, &[3])).await.unwrap();
    let with_2 = list(&store, &[2, 3]);
    assert_eq!(
        mismatch(store.migrate_with(&with_2).await),
        (2, MismatchReason::Skipped)
    );
    assert_eq!(
        mismatch(store.check_schema(&with_2).await),
        (2, MismatchReason::Skipped)
    );
}

async fn checksum_ignores_crlf(_store: Arc<dyn Store>) {
    assert_eq!(migration_checksum("a\r\nb"), migration_checksum("a\nb"));
    assert_ne!(migration_checksum("a\nb"), migration_checksum("a\nc"));
    assert_eq!(migration_checksum("").len(), 64);
}

async fn concurrent_migrate_is_safe(store: Arc<dyn Store>) {
    let n = store.migrations().len() as u32;
    let (a, b) = tokio::join!(store.migrate(), store.migrate());
    assert_eq!(a.unwrap() + b.unwrap(), n);
    assert_eq!(store.migrate().await.unwrap(), 0);
    let binary = store.migrations().last().unwrap().version;
    assert_eq!(
        store.check_schema(store.migrations()).await.unwrap(),
        SchemaState::Current { version: binary }
    );
}

async fn init_instance_once(store: Arc<dyn Store>) {
    migrated(&store).await;
    assert_eq!(store.instance().await.unwrap(), None);
    store.init_instance("abc123").await.unwrap();
    assert_eq!(
        store.instance().await.unwrap().unwrap().master_key_id,
        "abc123"
    );
    let again = store.init_instance("def456").await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    assert_eq!(
        store.instance().await.unwrap().unwrap().master_key_id,
        "abc123"
    );
}

// ------------------------------------------------------------------- jobs

const LEASE: Duration = Duration::from_secs(60);
const SHORT: Duration = Duration::from_millis(100);

fn job(kind: &str) -> NewJob {
    NewJob {
        kind: kind.to_owned(),
        payload: json!({ "kind": kind }),
        ..NewJob::default()
    }
}

async fn enqueue(store: &Arc<dyn Store>, new: NewJob) -> JobId {
    let mut tx = store.begin().await.unwrap();
    let id = tx.enqueue_job(new).await.unwrap();
    tx.commit().await.unwrap();
    id
}

async fn claim_one(store: &Arc<dyn Store>, worker: &str, lease: Duration) -> Option<Job> {
    let mut jobs = store.claim_jobs(worker, &["k"], 1, lease).await.unwrap();
    assert!(jobs.len() <= 1);
    jobs.pop()
}

fn lease(job: Job) -> String {
    job.lease.expect("a claimed job has a lease")
}

/// Every lease call with `lease` fails with LeaseLost.
async fn assert_lost(store: &Arc<dyn Store>, id: JobId, lease: &str) {
    assert!(matches!(
        store.heartbeat(id, lease, LEASE).await,
        Err(StoreError::LeaseLost)
    ));
    assert!(matches!(
        store.complete_job(id, lease).await,
        Err(StoreError::LeaseLost)
    ));
    assert!(matches!(
        store.fail_job(id, lease, "late", false).await,
        Err(StoreError::LeaseLost)
    ));
}

async fn get(store: &Arc<dyn Store>, id: JobId) -> Job {
    store.get_job(id).await.unwrap().expect("job exists")
}

/// `t` is `secs` seconds from now, give or take two seconds.
fn about(t: OffsetDateTime, secs: i64) {
    let off = (t - OffsetDateTime::now_utc()).whole_milliseconds() as i64;
    assert!(
        (secs * 1000 - 2000..=secs * 1000 + 2000).contains(&off),
        "expected about {secs}s ahead, got {off}ms"
    );
}

async fn enqueue_in_tx_visible_after_commit(store: Arc<dyn Store>) {
    migrated(&store).await;
    let mut tx = store.begin().await.unwrap();
    let id = tx.enqueue_job(job("k")).await.unwrap();
    assert!(
        store.get_job(id).await.unwrap().is_none(),
        "seen before commit"
    );
    tx.commit().await.unwrap();
    let j = get(&store, id).await;
    assert_eq!(
        (j.status, j.attempts, j.max_attempts),
        (JobStatus::Queued, 0, 10)
    );
    assert_eq!(j.payload, json!({ "kind": "k" }));
    let claimed = claim_one(&store, "w1", LEASE).await.expect("claimable");
    assert_eq!(
        (claimed.id, claimed.status, claimed.attempts),
        (id, JobStatus::Running, 1)
    );
}

async fn rolled_back_job_never_runs(store: Arc<dyn Store>) {
    migrated(&store).await;
    let mut tx = store.begin().await.unwrap();
    let id = tx.enqueue_job(job("k")).await.unwrap();
    tx.rollback().await.unwrap();
    assert!(store.get_job(id).await.unwrap().is_none());
    assert!(claim_one(&store, "w1", LEASE).await.is_none());
}

async fn claim_respects_run_at_and_kind(store: Arc<dyn Store>) {
    migrated(&store).await;
    let later = enqueue(
        &store,
        NewJob {
            run_at: Some(OffsetDateTime::now_utc() + time::Duration::hours(1)),
            ..job("k")
        },
    )
    .await;
    let other = enqueue(&store, job("other")).await;
    assert!(claim_one(&store, "w1", LEASE).await.is_none());
    let both = store
        .claim_jobs("w1", &["k", "other"], 5, LEASE)
        .await
        .unwrap();
    assert_eq!(both.iter().map(|j| j.id).collect::<Vec<_>>(), vec![other]);
    assert_eq!(get(&store, later).await.status, JobStatus::Queued);
    assert!(
        store
            .claim_jobs("w1", &[], 5, LEASE)
            .await
            .unwrap()
            .is_empty()
    );
}

/// A lane with many due jobs neither takes every worker nor goes before the
/// others; jobs without a lane know no limit.
async fn lanes_share_the_workers(store: Arc<dyn Store>) {
    migrated(&store).await;
    let start = OffsetDateTime::now_utc() - time::Duration::hours(1);
    let mut name_of = std::collections::HashMap::new();
    for (n, name) in ["a1", "a2", "a3", "a4", "b1", "b2", "-1", "-2", "-3"]
        .into_iter()
        .enumerate()
    {
        let lane = name.strip_suffix(|c: char| c.is_ascii_digit()).unwrap();
        let new = NewJob {
            run_at: Some(start + time::Duration::seconds(n as i64)),
            lane: (lane != "-").then(|| lane.to_owned()),
            ..job("k")
        };
        name_of.insert(enqueue(&store, new).await, name);
    }
    let claim = |max: u32, per_lane: u32, lease: Duration| {
        let (store, name_of) = (store.clone(), &name_of);
        async move {
            let jobs = store
                .claim_jobs_shared("w", &["k"], max, per_lane, lease)
                .await;
            let jobs = jobs.unwrap();
            let names: Vec<_> = jobs.iter().map(|j| name_of[&j.id]).collect();
            (names, jobs)
        }
    };
    assert_eq!(claim(3, 2, LEASE).await.0, ["-1", "-2", "-3"]);
    // Each lane its first before any its second, in either order.
    let (names, first) = claim(2, 2, LEASE).await;
    assert_eq!(names, ["a1", "b1"]);
    let b1 = &first[1..];
    let (names, second) = claim(9, 2, LEASE).await;
    assert_eq!(names, ["a2", "b2"]);
    assert!(claim(9, 2, LEASE).await.0.is_empty());
    // One that ended, or whose lease did, makes room.
    let token = lease(b1[0].clone());
    store.complete_job(b1[0].id, &token).await.unwrap();
    assert!(claim(9, 2, LEASE).await.0.is_empty());
    for job in second {
        let token = lease(job.clone());
        store.heartbeat(job.id, &token, SHORT).await.unwrap();
    }
    tokio::time::sleep(SHORT * 3).await;
    assert_eq!(claim(9, 2, LEASE).await.0, ["a2", "b2"]);
    assert_eq!(claim(9, u32::MAX, LEASE).await.0, ["a3", "a4"]);
}

/// As many dead lanes as workers, each with a backlog older than the job of a
/// healthy one: that job goes soon, not after the backlogs.
async fn a_backlog_does_not_go_first(store: Arc<dyn Store>) {
    migrated(&store).await;
    let start = OffsetDateTime::now_utc() - time::Duration::hours(1);
    let mut tx = store.begin().await.unwrap();
    for n in 0..200 {
        let new = NewJob {
            run_at: Some(start + time::Duration::seconds(n)),
            lane: Some(format!("dead {}", n % 8)),
            ..job("k")
        };
        tx.enqueue_job(new).await.unwrap();
    }
    let new = NewJob {
        lane: Some("healthy".to_owned()),
        run_at: Some(start + time::Duration::minutes(30)),
        ..job("k")
    };
    let healthy = tx.enqueue_job(new).await.unwrap();
    tx.commit().await.unwrap();
    let claim = |max| store.claim_jobs_shared("w", &["k"], max, 4, LEASE);
    let mut running = std::collections::VecDeque::from(claim(8).await.unwrap());
    let mut ended = 0;
    while running.iter().all(|j| j.id != healthy) {
        let done = running.pop_front().unwrap();
        store
            .complete_job(done.id, &lease(done.clone()))
            .await
            .unwrap();
        ended += 1;
        running.extend(claim(1).await.unwrap());
    }
    // Each time it has one chance in nine or better: this fails once in
    // twenty million runs.
    assert!(ended < 143, "{ended} of the backlog went first");
}

async fn expired_lease_reclaimed(store: Arc<dyn Store>) {
    migrated(&store).await;
    let held = enqueue(&store, job("k")).await;
    let j = claim_one(&store, "w1", LEASE).await.unwrap();
    assert_eq!(j.id, held);
    assert!(
        claim_one(&store, "w2", LEASE).await.is_none(),
        "lease still held"
    );
    // Another with a short lease, so that nothing has to happen before a lease
    // ends.
    let id = enqueue(&store, job("k")).await;
    claim_one(&store, "w1", SHORT).await.unwrap();
    tokio::time::sleep(SHORT * 3).await;
    let j = claim_one(&store, "w2", LEASE).await.expect("reclaimed");
    assert_eq!((j.id, j.attempts), (id, 2));
    assert!(claim_one(&store, "w2", LEASE).await.is_none());
    assert_eq!(get(&store, held).await.attempts, 1);
}

async fn heartbeat_after_reclaim_is_lease_lost(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(&store, job("k")).await;
    let old = lease(claim_one(&store, "w1", SHORT).await.unwrap());
    store.heartbeat(id, &old, SHORT).await.unwrap();
    tokio::time::sleep(SHORT * 3).await;
    let new = lease(claim_one(&store, "w2", LEASE).await.expect("reclaimed"));
    assert_lost(&store, id, &old).await;
    store.heartbeat(id, &new, LEASE).await.unwrap();
    store.complete_job(id, &new).await.unwrap();
    assert_eq!(get(&store, id).await.status, JobStatus::Done);
}

async fn fail_backoff_schedule(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(&store, job("k")).await;
    let l = lease(claim_one(&store, "w", LEASE).await.unwrap());
    store.fail_job(id, &l, "first", false).await.unwrap();
    let j = get(&store, id).await;
    assert_eq!((j.status, j.attempts), (JobStatus::Queued, 1));
    assert_eq!(j.last_error.as_deref(), Some("first"));
    about(j.run_at, 5);
    assert!(claim_one(&store, "w", LEASE).await.is_none(), "backing off");

    // Attempts 2 and 3 come from leases that ran out.
    let id = enqueue(&store, job("k")).await;
    let mut l = String::new();
    for _ in 0..3 {
        l = lease(claim_one(&store, "w", SHORT).await.unwrap());
        tokio::time::sleep(SHORT * 3).await;
    }
    assert_eq!(get(&store, id).await.attempts, 3);
    store.fail_job(id, &l, "third", false).await.unwrap();
    about(get(&store, id).await.run_at, 20);
}

async fn permanent_failure_stops(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(&store, job("k")).await;
    let l = lease(claim_one(&store, "w", LEASE).await.unwrap());
    store.fail_job(id, &l, "bad input", true).await.unwrap();
    let j = get(&store, id).await;
    assert_eq!((j.status, j.attempts), (JobStatus::Failed, 1));
    assert_eq!(j.last_error.as_deref(), Some("bad input"));
    tokio::time::sleep(SHORT).await;
    assert!(claim_one(&store, "w", LEASE).await.is_none());
}

async fn max_attempts_marks_failed(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(
        &store,
        NewJob {
            max_attempts: 2,
            ..job("k")
        },
    )
    .await;
    claim_one(&store, "w", SHORT).await.unwrap();
    tokio::time::sleep(SHORT * 3).await;
    let l = lease(claim_one(&store, "w", LEASE).await.expect("second attempt"));
    store.fail_job(id, &l, "again", false).await.unwrap();
    let j = get(&store, id).await;
    assert_eq!((j.status, j.attempts), (JobStatus::Failed, 2));
}

/// A worker that dies on the last attempt leaves a lease that runs out. The
/// job is then failed, not run once more than `max_attempts` allows.
async fn expired_last_attempt_fails(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(
        &store,
        NewJob {
            max_attempts: 1,
            ..job("k")
        },
    )
    .await;
    claim_one(&store, "w1", SHORT).await.unwrap();
    tokio::time::sleep(SHORT * 3).await;
    assert!(claim_one(&store, "w2", LEASE).await.is_none());
    let j = get(&store, id).await;
    assert_eq!((j.status, j.attempts), (JobStatus::Failed, 1));
    assert!(j.last_error.is_some());
}

async fn dedupe_key_collapses(store: Arc<dyn Store>) {
    migrated(&store).await;
    let keyed = || NewJob {
        dedupe_key: Some("env-1".to_owned()),
        ..job("k")
    };
    let a = enqueue(&store, keyed()).await;
    let b = enqueue(&store, keyed()).await;
    assert_eq!(a, b, "queued: same job");
    let l = lease(claim_one(&store, "w", LEASE).await.unwrap());
    assert_eq!(enqueue(&store, keyed()).await, a, "running: same job");
    store.complete_job(a, &l).await.unwrap();
    let c = enqueue(&store, keyed()).await;
    assert_ne!(c, a, "done: a new job");
    let d = enqueue(
        &store,
        NewJob {
            dedupe_key: Some("env-2".to_owned()),
            ..job("k")
        },
    )
    .await;
    assert_ne!(d, c);
}

async fn concurrent_claims_are_disjoint(store: Arc<dyn Store>) {
    migrated(&store).await;
    let mut tx = store.begin().await.unwrap();
    for _ in 0..100 {
        tx.enqueue_job(job("k")).await.unwrap();
    }
    tx.commit().await.unwrap();
    let mut tasks = Vec::new();
    for w in 0..8 {
        let store = store.clone();
        tasks.push(tokio::spawn(async move {
            let worker = format!("w{w}");
            let mut mine = Vec::new();
            loop {
                let got = store.claim_jobs(&worker, &["k"], 5, LEASE).await.unwrap();
                if got.is_empty() {
                    return mine;
                }
                assert!(got.len() <= 5);
                mine.extend(got.into_iter().map(|j| j.id));
            }
        }));
    }
    let mut all = Vec::new();
    for t in tasks {
        all.extend(t.await.unwrap());
    }
    let distinct: HashSet<_> = all.iter().collect();
    assert_eq!((all.len(), distinct.len()), (100, 100));
}

/// A worker whose lease ran out (say, through a database outage) and that
/// claimed the same job again holds two claims: the old one must not
/// complete or extend the new one.
async fn stale_claim_by_the_same_worker_is_lease_lost(store: Arc<dyn Store>) {
    migrated(&store).await;
    let id = enqueue(&store, job("k")).await;
    let old = lease(claim_one(&store, "w", SHORT).await.unwrap());
    tokio::time::sleep(SHORT * 3).await;
    let new = lease(claim_one(&store, "w", LEASE).await.expect("reclaimed"));
    assert_ne!(old, new, "each claim has its own lease");
    assert_lost(&store, id, &old).await;
    let j = get(&store, id).await;
    assert_eq!(
        (j.status, j.lease.as_deref()),
        (JobStatus::Running, Some(new.as_str()))
    );
    store.complete_job(id, &new).await.unwrap();
    assert_eq!(get(&store, id).await.lease, None);
}

// ------------------------------------------------------------------ OAuth

/// `n` seconds from the first call: the same time for the same `n`, also when
/// a second passes between two calls.
fn secs(n: i64) -> OffsetDateTime {
    static START: std::sync::OnceLock<OffsetDateTime> = std::sync::OnceLock::new();
    *START.get_or_init(now) + time::Duration::seconds(n)
}

/// Throwaway bytes in the shape of a sealed secret; no real key or secret.
fn sealed(tag: u8) -> SealedSecret {
    SealedSecret {
        kek_id: "test-kek".to_owned(),
        sealed: vec![tag; 44],
    }
}

fn scopes(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

fn integration_key(account: AccountId) -> IntegrationKey {
    IntegrationKey {
        id: IntegrationKeyId::new(),
        account_id: account,
        name: "Test App".to_owned(),
        redirect_uris: vec![
            "https://app.example.test/callback".to_owned(),
            "http://localhost:8080/cb".to_owned(),
        ],
        allowed_scopes: vec!["signature".to_owned(), "impersonation".to_owned()],
        created_at: now(),
        disabled: false,
        members_only: false,
    }
}

/// Fake bytes in place of an SPKI DER; no real key.
fn rsa_key(key: IntegrationKeyId, created_at: OffsetDateTime) -> RsaPublicKey {
    RsaPublicKey {
        kid: Uuid::new_v4(),
        integration_key_id: key,
        spki_der: vec![0x30, 0x0a, 0x01, 0x02, 0x03, 0x04, 0x05],
        created_at,
    }
}

/// Fake key bytes; no real key.
fn signing_key(created_at: OffsetDateTime, tag: u8) -> SigningKey {
    SigningKey {
        kid: Uuid::new_v4(),
        purpose: KeyPurpose::Token,
        alg: "ES256".to_owned(),
        private_key: sealed(tag),
        public_key: vec![tag; 65],
        created_at,
        retired_at: None,
    }
}

async fn put_integration_key(store: &Arc<dyn Store>, k: &IntegrationKey) {
    let mut tx = store.begin().await.unwrap();
    tx.insert_integration_key(k).await.unwrap();
    tx.commit().await.unwrap();
}

/// A migrated store with an account, a user and an integration key of that
/// account.
async fn oauth_setup(store: &Arc<dyn Store>) -> (Account, User, IntegrationKey) {
    migrated(store).await;
    let (a, u) = (account("A"), user("ann@example.test"));
    put_account(store, &a).await;
    put_user(store, &u).await;
    let k = integration_key(a.id);
    put_integration_key(store, &k).await;
    (a, u, k)
}

async fn public_keys_of_an_account(store: Arc<dyn Store>) {
    let (a, _, first) = oauth_setup(&store).await;
    let other = account("B");
    put_account(&store, &other).await;
    let key = |account, seconds| IntegrationKey {
        created_at: plus(now(), seconds),
        ..integration_key(account)
    };
    let (third, second) = (key(a.id, 20), key(a.id, 10));
    let (secret, disabled, foreign) = (key(a.id, 5), key(a.id, 6), key(other.id, 7));
    for k in [&third, &second, &secret, &disabled, &foreign] {
        put_integration_key(&store, k).await;
    }
    let mut tx = store.begin().await.unwrap();
    let id = Uuid::new_v4();
    tx.add_client_secret(secret.id, id, [7; 32], now())
        .await
        .unwrap();
    tx.set_integration_key_disabled(disabled.id, true)
        .await
        .unwrap();
    assert_eq!(
        tx.public_integration_keys(a.id).await.unwrap(),
        [first, second, third]
    );
    assert_eq!(
        tx.public_integration_keys(other.id).await.unwrap(),
        [foreign]
    );
    assert!(tx.remove_client_secret(secret.id, id).await.unwrap());
    assert_eq!(tx.public_integration_keys(a.id).await.unwrap().len(), 4);
}

/// An admin sees every key of the account, with its secrets but not their
/// hashes.
async fn all_keys_of_an_account(store: Arc<dyn Store>) {
    let (a, _, first) = oauth_setup(&store).await;
    let other = account("B");
    let at = now();
    put_account(&store, &other).await;
    let own = IntegrationKey {
        created_at: plus(at, 5),
        members_only: true,
        ..integration_key(a.id)
    };
    put_integration_key(&store, &own).await;
    put_integration_key(&store, &integration_key(other.id)).await;
    let mut tx = store.begin().await.unwrap();
    let (old, new) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, hash, made) in [(new, [8; 32], plus(at, 9)), (old, [7; 32], at)] {
        tx.add_client_secret(own.id, id, hash, made).await.unwrap();
    }
    let keys = tx.account_integration_keys(a.id).await.unwrap();
    assert_eq!(keys, [first.clone(), own.clone()]);
    assert_eq!(
        tx.client_secrets(own.id).await.unwrap(),
        [(old, at), (new, plus(at, 9))]
    );
    assert!(tx.client_secrets(first.id).await.unwrap().is_empty());
}

async fn integration_key_roundtrip(store: Arc<dyn Store>) {
    let (_, _, k) = oauth_setup(&store).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_integration_key(k.id).await.unwrap(), Some(k.clone()));
    assert_eq!(
        tx.get_integration_key(IntegrationKeyId::new())
            .await
            .unwrap(),
        None
    );
    let again = tx.insert_integration_key(&k).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
}

async fn integration_key_disable_ends_visits(store: Arc<dyn Store>) {
    let (a, u, k) = oauth_setup(&store).await;
    let member = Membership {
        user_id: u.id,
        account_id: a.id,
        is_default: true,
        profile: Builtin::Sender.into(),
        status: crate::MemberStatus::Active,
        added_at: None,
        closed_at: None,
    };
    let mut tx = store.begin().await.unwrap();
    tx.upsert_membership(&member).await.unwrap();
    tx.commit().await.unwrap();
    let visit = |id| crate::ConsoleVisit {
        id,
        secret_hash: [7; 32],
        issuer: u.id,
        client: k.id,
        account: a.id,
        kind: "console".into(),
        target: None,
        settings: "{}".into(),
        return_url: None,
        start_step: "Prepare".into(),
        current_step: "Prepare".into(),
        started_at: now(),
        last_active_at: now(),
    };
    let ticket = |expires_at| crate::ConsoleTicket {
        issuer: u.id,
        client: k.id,
        account: a.id,
        kind: "console".into(),
        target: None,
        settings: "{}".into(),
        return_url: None,
        expires_at,
    };
    let (one, two) = (Uuid::new_v4(), Uuid::new_v4());
    let mut tx = store.begin().await.unwrap();
    tx.insert_console_visit(&visit(one)).await.unwrap();
    tx.insert_console_ticket([1; 32], &ticket(plus(now(), 600)))
        .await
        .unwrap();
    assert!(tx.end_console_visit(one, [8; 32]).await.unwrap().is_none());
    tx.touch_console_visit(one, plus(now(), 5)).await.unwrap();
    let held = tx.hold_console_visit(one).await.unwrap().unwrap();
    assert_eq!(held.last_active_at, plus(now(), 5));
    assert!(tx.set_integration_key_disabled(k.id, true).await.unwrap());
    let stored = tx.get_integration_key(k.id).await.unwrap().unwrap();
    assert!(stored.disabled);
    // One that comes later isn't let in either.
    tx.insert_console_visit(&visit(two)).await.unwrap();
    assert!(tx.hold_console_visit(two).await.unwrap().is_none());
    assert!(tx.set_integration_key_disabled(k.id, false).await.unwrap());
    assert!(tx.hold_console_visit(one).await.unwrap().is_none());
    assert!(tx.take_console_ticket([1; 32]).await.unwrap().is_none());
    assert!(tx.hold_console_visit(two).await.unwrap().is_some());
    let nobody = IntegrationKeyId::new();
    assert!(!tx.set_integration_key_disabled(nobody, true).await.unwrap());
    tx.commit().await.unwrap();

    // One that nobody came back to is recorded when it is swept away.
    let mut tx = store.begin().await.unwrap();
    let late = now() + crate::VISIT_LIMIT + crate::VISIT_EXIT;
    assert!(tx.delete_expired_oauth(late).await.unwrap() >= 1);
    assert!(tx.hold_console_visit(two).await.unwrap().is_none());
    tx.commit().await.unwrap();

    // A new membership doesn't bring back what ended with the old one.
    let three = Uuid::new_v4();
    let mut tx = store.begin().await.unwrap();
    tx.insert_console_visit(&visit(three)).await.unwrap();
    let fresh = ticket(plus(now(), 600));
    tx.insert_console_ticket([3; 32], &fresh).await.unwrap();
    assert!(tx.hold_integration_key(k.id).await.unwrap().is_some());
    assert!(tx.delete_membership(u.id, a.id).await.unwrap());
    tx.upsert_membership(&member).await.unwrap();
    assert!(tx.hold_console_visit(three).await.unwrap().is_none());
    assert!(tx.take_console_ticket([3; 32]).await.unwrap().is_none());
    tx.commit().await.unwrap();

    // Its requests and new visits wait for the key, or it for them.
    for round in 0..15 {
        let (id, hash) = (Uuid::new_v4(), [100 + round; 32]);
        let mut tx = store.begin().await.unwrap();
        tx.insert_console_visit(&visit(id)).await.unwrap();
        let fresh = ticket(plus(now(), 600));
        tx.insert_console_ticket(hash, &fresh).await.unwrap();
        tx.commit().await.unwrap();
        let race = async {
            tokio::join!(
                async {
                    for _ in 0..3 {
                        let mut tx = store.begin().await.unwrap();
                        if tx.hold_console_visit(id).await.unwrap().is_some() {
                            tx.touch_console_visit(id, now()).await.unwrap();
                        }
                        tx.commit().await.unwrap();
                    }
                },
                async {
                    let mut tx = store.begin().await.unwrap();
                    if tx.take_console_ticket(hash).await.unwrap().is_some() {
                        let other = visit(Uuid::new_v4());
                        tx.insert_console_visit(&other).await.unwrap();
                        tx.hold_console_visit(other.id).await.unwrap();
                    }
                    tx.commit().await.unwrap();
                },
                async {
                    let mut tx = store.begin().await.unwrap();
                    tx.set_integration_key_disabled(k.id, true).await.unwrap();
                    tx.commit().await.unwrap();
                }
            )
        };
        timeout(RACE_WAIT, race).await.expect("deadlock");
        let mut tx = store.begin().await.unwrap();
        tx.set_integration_key_disabled(k.id, false).await.unwrap();
        assert!(tx.hold_console_visit(id).await.unwrap().is_none());
        tx.commit().await.unwrap();
    }
}

async fn integration_key_delete_cascades(store: Arc<dyn Store>) {
    let (a, u, k) = oauth_setup(&store).await;
    let other = integration_key(a.id);
    put_integration_key(&store, &other).await;
    let (r, r_other) = (rsa_key(k.id, now()), rsa_key(other.id, now()));
    let (s, s_other) = (Uuid::new_v4(), Uuid::new_v4());
    let t = now();
    let session = hash();
    let request = auth_request(k.id, session, plus(t, 600));
    let code = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, 120));
    let token = refresh_token(k.id, u.id, Uuid::new_v4(), plus(t, 3600));
    let mut tx = store.begin().await.unwrap();
    tx.add_client_secret(k.id, s, [1; 32], now()).await.unwrap();
    tx.add_client_secret(other.id, s_other, [2; 32], now())
        .await
        .unwrap();
    tx.add_rsa_key(&r).await.unwrap();
    tx.add_rsa_key(&r_other).await.unwrap();
    for key in [k.id, other.id] {
        tx.widen_consent(u.id, key, &scopes(&["signature"]), now())
            .await
            .unwrap();
    }
    tx.insert_auth_request(&request).await.unwrap();
    tx.insert_auth_code(&code).await.unwrap();
    tx.insert_refresh_token(&token).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert!(tx.delete_integration_key(k.id).await.unwrap());
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_integration_key(k.id).await.unwrap(), None);
    assert!(tx.client_secret_hashes(k.id).await.unwrap().is_empty());
    assert!(tx.rsa_keys(k.id).await.unwrap().is_empty());
    assert_eq!(tx.get_consent(u.id, k.id).await.unwrap(), None);
    // Its pending requests, codes and refresh tokens went with it.
    assert_eq!(
        tx.get_auth_request(request.id_hash, session, t)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.take_auth_request(request.id_hash, session, t)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.use_auth_code(code.code_hash, t).await.unwrap(),
        CodeUse::Unknown
    );
    assert_eq!(
        tx.use_refresh_token(token.token_hash, t).await.unwrap(),
        RefreshUse::Unknown
    );
    assert!(!tx.delete_integration_key(k.id).await.unwrap());
    // The other key keeps its rows.
    assert_eq!(
        tx.client_secret_hashes(other.id).await.unwrap(),
        vec![(s_other, [2; 32])]
    );
    assert_eq!(tx.rsa_keys(other.id).await.unwrap(), vec![r_other]);
    assert!(tx.get_consent(u.id, other.id).await.unwrap().is_some());
    // The deleted secret's hash is free again: its row is gone.
    tx.add_client_secret(other.id, Uuid::new_v4(), [1; 32], now())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn client_secret_hash_unique(store: Arc<dyn Store>) {
    let (a, _, k1) = oauth_setup(&store).await;
    let k2 = integration_key(a.id);
    put_integration_key(&store, &k2).await;
    let hash = [7u8; 32];
    let mut tx = store.begin().await.unwrap();
    tx.add_client_secret(k1.id, Uuid::new_v4(), hash, now())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    // Another key, then the same key: each in a transaction of its own, as
    // an error ends a PostgreSQL transaction.
    for key in [k2.id, k1.id] {
        let mut tx = store.begin().await.unwrap();
        let again = tx.add_client_secret(key, Uuid::new_v4(), hash, now()).await;
        assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
        tx.rollback().await.unwrap();
    }
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.client_secret_hashes(k1.id).await.unwrap().len(), 1);
    assert!(tx.client_secret_hashes(k2.id).await.unwrap().is_empty());
}

async fn rsa_keys_scoped_to_integration_key(store: Arc<dyn Store>) {
    let (a, _, k1) = oauth_setup(&store).await;
    let k2 = integration_key(a.id);
    put_integration_key(&store, &k2).await;
    let (r1, r2) = (rsa_key(k1.id, now()), rsa_key(k2.id, now()));
    let mut tx = store.begin().await.unwrap();
    tx.add_rsa_key(&r1).await.unwrap();
    tx.add_rsa_key(&r2).await.unwrap();
    assert_eq!(tx.rsa_keys(k1.id).await.unwrap(), vec![r1.clone()]);
    assert_eq!(tx.rsa_keys(k2.id).await.unwrap(), vec![r2.clone()]);
    assert!(!tx.remove_rsa_key(k2.id, r1.kid).await.unwrap());
    assert_eq!(tx.rsa_keys(k1.id).await.unwrap(), vec![r1]);
    assert!(
        tx.rsa_keys(IntegrationKeyId::new())
            .await
            .unwrap()
            .is_empty()
    );
}

async fn consent_widens_never_narrows(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_consent(u.id, k.id).await.unwrap(), None);
    let grants: [(&[&str], i64, &[&str]); 3] = [
        (&["a", "b"], 1, &["a", "b"]),
        (&["b", "c"], 2, &["a", "b", "c"]),
        (&["a"], 3, &["a", "b", "c"]),
    ];
    for (grant, at, expected) in grants {
        tx.widen_consent(u.id, k.id, &scopes(grant), secs(at))
            .await
            .unwrap();
        assert_eq!(
            tx.get_consent(u.id, k.id).await.unwrap(),
            Some(Consent {
                user_id: u.id,
                integration_key_id: k.id,
                scopes: scopes(expected),
                granted_at: secs(at),
            }),
            "after granting {grant:?}"
        );
    }
    tx.commit().await.unwrap();
}

async fn totp_secret_set_and_cleared(store: Arc<dyn Store>) {
    migrated(&store).await;
    let u = user("ann@example.test");
    put_user(&store, &u).await;
    let (s1, s2) = (sealed(1), sealed(2));
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_totp(u.id).await.unwrap(), None);
    assert!(tx.set_totp_secret(u.id, Some(&s1)).await.unwrap());
    assert_eq!(tx.get_totp(u.id).await.unwrap(), Some((s1.clone(), None)));
    assert!(tx.accept_totp_step(u.id, 3).await.unwrap());
    assert_eq!(tx.get_totp(u.id).await.unwrap(), Some((s1, Some(3))));
    assert!(tx.set_totp_secret(u.id, Some(&s2)).await.unwrap());
    assert_eq!(
        tx.get_totp(u.id).await.unwrap(),
        Some((s2, None)),
        "a new secret forgets the last step"
    );
    assert!(tx.set_totp_secret(u.id, None).await.unwrap());
    assert_eq!(tx.get_totp(u.id).await.unwrap(), None);
    assert!(!tx.accept_totp_step(u.id, 4).await.unwrap(), "TOTP is off");
    let nobody = UserId::new();
    assert!(!tx.set_totp_secret(nobody, Some(&sealed(3))).await.unwrap());
    assert_eq!(tx.get_totp(nobody).await.unwrap(), None);
    tx.commit().await.unwrap();
}

async fn totp_step_only_moves_forward(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (u, without) = (user("ann@example.test"), user("bob@example.test"));
    put_user(&store, &u).await;
    put_user(&store, &without).await;
    let mut tx = store.begin().await.unwrap();
    assert!(tx.set_totp_secret(u.id, Some(&sealed(1))).await.unwrap());
    for (step, expected) in [(10, true), (10, false), (9, false), (11, true)] {
        assert_eq!(
            tx.accept_totp_step(u.id, step).await.unwrap(),
            expected,
            "step {step}"
        );
    }
    assert_eq!(tx.get_totp(u.id).await.unwrap().unwrap().1, Some(11));
    assert!(
        !tx.accept_totp_step(without.id, 1).await.unwrap(),
        "no TOTP secret"
    );
    assert!(!tx.accept_totp_step(UserId::new(), 1).await.unwrap());
    let huge = tx.accept_totp_step(u.id, u64::MAX).await;
    assert!(matches!(huge, Err(StoreError::Db(_))), "{huge:?}");
    assert_eq!(tx.get_totp(u.id).await.unwrap().unwrap().1, Some(11));
    tx.commit().await.unwrap();
}

async fn totp_step_once_concurrently(store: Arc<dyn Store>) {
    migrated(&store).await;
    let u = user("ann@example.test");
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    assert!(tx.set_totp_secret(u.id, Some(&sealed(1))).await.unwrap());
    tx.commit().await.unwrap();
    let user_id = u.id;
    for step in 1..=5u64 {
        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let store = store.clone();
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    let accepted = tx.accept_totp_step(user_id, step).await.unwrap();
                    tx.commit().await.unwrap();
                    accepted
                })
            })
            .collect();
        let mut wins = 0;
        for t in tasks {
            if t.await.unwrap() {
                wins += 1;
            }
        }
        assert_eq!(wins, 1, "step {step}");
    }
}

async fn first_signing_key_once_concurrently(store: Arc<dyn Store>) {
    migrated(&store).await;
    let tasks: Vec<_> = [signing_key(now(), 1), signing_key(now(), 2)]
        .into_iter()
        .map(|k| {
            let store = store.clone();
            tokio::spawn(async move {
                let mut tx = store.begin().await.unwrap();
                let inserted = tx.insert_first_signing_key(&k).await.unwrap();
                tx.commit().await.unwrap();
                (inserted, k.kid)
            })
        })
        .collect();
    let mut winners = Vec::new();
    for t in tasks {
        let (inserted, kid) = t.await.unwrap();
        if inserted {
            winners.push(kid);
        }
    }
    assert_eq!(winners.len(), 1, "{winners:?}");
    let mut tx = store.begin().await.unwrap();
    let live = tx
        .live_signing_key(KeyPurpose::Token)
        .await
        .unwrap()
        .expect("a live key");
    assert_eq!(live.kid, winners[0]);
    assert_eq!(tx.signing_keys(KeyPurpose::Token).await.unwrap().len(), 1);
}

async fn rotate_retires_the_live_key(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (old, new) = (signing_key(secs(-60), 1), signing_key(now(), 2));
    let at = secs(1);
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.live_signing_key(KeyPurpose::Token).await.unwrap(), None);
    assert!(tx.insert_first_signing_key(&old).await.unwrap());
    assert_eq!(
        tx.live_signing_key(KeyPurpose::Token).await.unwrap(),
        Some(old.clone())
    );
    tx.rotate_signing_key(&new, at).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.live_signing_key(KeyPurpose::Token).await.unwrap(),
        Some(new.clone())
    );
    let retired = SigningKey {
        retired_at: Some(at),
        ..old
    };
    assert_eq!(
        tx.signing_keys(KeyPurpose::Token).await.unwrap(),
        vec![new.clone(), retired]
    );
    assert!(
        !tx.insert_first_signing_key(&signing_key(now(), 3))
            .await
            .unwrap(),
        "a live key exists"
    );
    // A new key that is already retired is refused before anything changes.
    let stale = SigningKey {
        retired_at: Some(at),
        ..signing_key(now(), 4)
    };
    let refused = tx.rotate_signing_key(&stale, at).await;
    assert!(matches!(refused, Err(StoreError::Db(_))), "{refused:?}");
    assert_eq!(
        tx.live_signing_key(KeyPurpose::Token).await.unwrap(),
        Some(new)
    );
}

async fn upsert_user_keeps_totp(store: Arc<dyn Store>) {
    migrated(&store).await;
    let u = user("ann@example.test");
    put_user(&store, &u).await;
    let s = sealed(1);
    let mut tx = store.begin().await.unwrap();
    assert!(tx.set_totp_secret(u.id, Some(&s)).await.unwrap());
    assert!(tx.accept_totp_step(u.id, 5).await.unwrap());
    tx.commit().await.unwrap();
    let renamed = User {
        name: "Another Name".to_owned(),
        ..u.clone()
    };
    put_user(&store, &renamed).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_user(u.id).await.unwrap(), Some(renamed));
    assert_eq!(tx.get_totp(u.id).await.unwrap(), Some((s, Some(5))));
}

async fn client_secret_add_list_remove(store: Arc<dyn Store>) {
    let (a, _, k1) = oauth_setup(&store).await;
    let k2 = integration_key(a.id);
    put_integration_key(&store, &k2).await;
    let (id1, id2, id3) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (h1, h2, h3) = ([1u8; 32], [2u8; 32], [3u8; 32]);
    let mut tx = store.begin().await.unwrap();
    // The newer secret first: the list is ordered by creation, not insertion.
    tx.add_client_secret(k1.id, id2, h2, secs(1)).await.unwrap();
    tx.add_client_secret(k1.id, id1, h1, secs(0)).await.unwrap();
    tx.add_client_secret(k2.id, id3, h3, secs(0)).await.unwrap();
    assert_eq!(
        tx.client_secret_hashes(k1.id).await.unwrap(),
        vec![(id1, h1), (id2, h2)]
    );
    assert!(
        !tx.remove_client_secret(k2.id, id1).await.unwrap(),
        "another key's secret"
    );
    assert!(tx.remove_client_secret(k1.id, id1).await.unwrap());
    assert_eq!(
        tx.client_secret_hashes(k1.id).await.unwrap(),
        vec![(id2, h2)]
    );
    assert!(!tx.remove_client_secret(k1.id, id1).await.unwrap());
    assert_eq!(
        tx.client_secret_hashes(k2.id).await.unwrap(),
        vec![(id3, h3)]
    );
    tx.commit().await.unwrap();
}

async fn rsa_key_remove(store: Arc<dyn Store>) {
    let (_, _, k) = oauth_setup(&store).await;
    let (r1, r2) = (rsa_key(k.id, secs(0)), rsa_key(k.id, secs(1)));
    let mut tx = store.begin().await.unwrap();
    tx.add_rsa_key(&r2).await.unwrap();
    tx.add_rsa_key(&r1).await.unwrap();
    assert_eq!(
        tx.rsa_keys(k.id).await.unwrap(),
        vec![r1.clone(), r2.clone()]
    );
    assert!(tx.remove_rsa_key(k.id, r1.kid).await.unwrap());
    assert_eq!(tx.rsa_keys(k.id).await.unwrap(), vec![r2]);
    assert!(!tx.remove_rsa_key(k.id, r1.kid).await.unwrap());
    tx.commit().await.unwrap();
}

async fn delete_membership_removes_one(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b, u) = (account("A"), account("B"), user("ann@example.test"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    for (account_id, is_default) in [(a.id, true), (b.id, false)] {
        tx.upsert_membership(&Membership {
            user_id: u.id,
            account_id,
            is_default,
            profile: Builtin::Sender.into(),
            status: crate::MemberStatus::Active,
            added_at: None,
            closed_at: None,
        })
        .await
        .unwrap();
    }
    assert!(tx.delete_membership(u.id, a.id).await.unwrap());
    let left: Vec<_> = tx
        .memberships_for_user(u.id)
        .await
        .unwrap()
        .iter()
        .map(|m| m.account_id)
        .collect();
    assert_eq!(left, [b.id]);
    assert!(!tx.delete_membership(u.id, a.id).await.unwrap());
    tx.commit().await.unwrap();
}

/// Times with and without a fraction of a second compare as times in SQL:
/// the key created at …:01.5Z is newer than the one created at …:01Z and
/// comes first in `signing_keys`.
async fn times_compare_across_fractions(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = OffsetDateTime::now_utc().unix_timestamp();
    let minute = OffsetDateTime::from_unix_timestamp(t - t.rem_euclid(60)).unwrap();
    // Within one second, so that RFC 3339 text would sort them wrongly
    // ("…:01.5Z" < "…:01Z"): only a numeric time column orders them right.
    let one = signing_key(minute + time::Duration::seconds(1), 1);
    let later = signing_key(minute + time::Duration::milliseconds(1500), 2);
    let mut tx = store.begin().await.unwrap();
    assert!(tx.insert_first_signing_key(&one).await.unwrap());
    tx.rotate_signing_key(&later, minute + time::Duration::seconds(2))
        .await
        .unwrap();
    let keys = tx.signing_keys(KeyPurpose::Token).await.unwrap();
    let order: Vec<_> = keys.iter().map(|k| (k.kid, k.created_at)).collect();
    assert_eq!(
        order,
        [(later.kid, later.created_at), (one.kid, one.created_at)]
    );
    tx.commit().await.unwrap();
}

// ------------------------- requests, codes, refresh tokens, login sessions

/// How long a concurrency case waits for a transaction before it calls the
/// wait a deadlock.
const RACE_WAIT: Duration = Duration::from_secs(10);

const DAY: i64 = 86_400;

/// A barrier for the two tasks of a concurrency case, on PostgreSQL only.
/// Each task waits on it after `begin` and before its statement, so both
/// transactions are open at once and the second statement really meets the
/// first one's row lock. On SQLite `begin` is `BEGIN IMMEDIATE`: the second
/// task's `begin` waits until the first task commits, so a barrier after it
/// would deadlock; there the write lock already serialises the two.
fn overlap_gate(store: &Arc<dyn Store>) -> Option<Arc<Barrier>> {
    (store.driver() == Driver::Postgres).then(|| Arc::new(Barrier::new(2)))
}

/// Random bytes in the place of the SHA-256 of a secret; no real secret.
fn hash() -> [u8; 32] {
    let mut h = [0u8; 32];
    h[..16].copy_from_slice(Uuid::new_v4().as_bytes());
    h[16..].copy_from_slice(Uuid::new_v4().as_bytes());
    h
}

/// `n` seconds from `t`. Cases that test an edge take every time from one
/// `t`, so that no second boundary falls between two of them.
fn plus(t: OffsetDateTime, n: i64) -> OffsetDateTime {
    t + time::Duration::seconds(n)
}

fn auth_request(
    key: IntegrationKeyId,
    session: [u8; 32],
    expires_at: OffsetDateTime,
) -> AuthRequest {
    AuthRequest {
        force_login_at: None,
        id_hash: hash(),
        session_hash: session,
        integration_key_id: key,
        redirect_uri: "https://app.example.test/callback".to_owned(),
        scopes: scopes(&["impersonation", "signature"]),
        state: Some("state-1".to_owned()),
        code_challenge: Some("challenge-1".to_owned()),
        expires_at,
    }
}

fn auth_code(
    key: IntegrationKeyId,
    user: UserId,
    family: Uuid,
    expires_at: OffsetDateTime,
) -> AuthCode {
    AuthCode {
        code_hash: hash(),
        integration_key_id: key,
        user_id: user,
        redirect_uri: "https://app.example.test/callback".to_owned(),
        scopes: scopes(&["signature"]),
        code_challenge: Some("challenge-1".to_owned()),
        refresh_family_id: family,
        expires_at,
    }
}

fn refresh_token(
    key: IntegrationKeyId,
    user: UserId,
    family: Uuid,
    expires_at: OffsetDateTime,
) -> RefreshToken {
    RefreshToken {
        token_hash: hash(),
        family_id: family,
        integration_key_id: key,
        user_id: user,
        scopes: scopes(&["extended", "signature"]),
        expires_at,
    }
}

fn login_session(user: UserId, expires_at: OffsetDateTime) -> LoginSession {
    LoginSession {
        session_hash: hash(),
        user_id: user,
        created_at: expires_at - time::Duration::hours(8),
        expires_at,
        totp_passed: false,
        totp_failures: 0,
    }
}

async fn put_auth_code(store: &Arc<dyn Store>, c: &AuthCode) {
    let mut tx = store.begin().await.unwrap();
    tx.insert_auth_code(c).await.unwrap();
    tx.commit().await.unwrap();
}

async fn put_refresh_token(store: &Arc<dyn Store>, t: &RefreshToken) {
    let mut tx = store.begin().await.unwrap();
    tx.insert_refresh_token(t).await.unwrap();
    tx.commit().await.unwrap();
}

async fn auth_request_bound_to_session(store: Arc<dyn Store>) {
    let (_, _, k) = oauth_setup(&store).await;
    let t = now();
    let (session, other) = (hash(), hash());
    let live = auth_request(k.id, session, plus(t, 600));
    let expired = auth_request(k.id, session, plus(t, -1));
    let bare = AuthRequest {
        state: None,
        code_challenge: None,
        ..auth_request(k.id, session, plus(t, 600))
    };
    let mut tx = store.begin().await.unwrap();
    for r in [&live, &expired, &bare] {
        tx.insert_auth_request(r).await.unwrap();
    }
    assert_eq!(
        tx.get_auth_request(live.id_hash, session, t).await.unwrap(),
        Some(live.clone())
    );
    assert_eq!(
        tx.get_auth_request(bare.id_hash, session, t).await.unwrap(),
        Some(bare.clone()),
        "no state and no challenge"
    );
    assert_eq!(
        tx.get_auth_request(live.id_hash, other, t).await.unwrap(),
        None,
        "another session"
    );
    assert_eq!(
        tx.get_auth_request(expired.id_hash, session, t)
            .await
            .unwrap(),
        None,
        "expired"
    );
    assert_eq!(
        tx.get_auth_request(live.id_hash, session, live.expires_at)
            .await
            .unwrap(),
        None,
        "at expires_at it has expired"
    );
    assert_eq!(tx.get_auth_request(hash(), session, t).await.unwrap(), None);
    // A take by another session, or of an expired request, gets nothing and
    // leaves the row.
    assert_eq!(
        tx.take_auth_request(live.id_hash, other, t).await.unwrap(),
        None
    );
    assert_eq!(
        tx.get_auth_request(live.id_hash, session, t).await.unwrap(),
        Some(live.clone()),
        "the row stays"
    );
    assert_eq!(
        tx.take_auth_request(expired.id_hash, session, t)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.take_auth_request(live.id_hash, session, t)
            .await
            .unwrap(),
        Some(live.clone())
    );
    assert_eq!(
        tx.take_auth_request(live.id_hash, session, t)
            .await
            .unwrap(),
        None,
        "taken once"
    );
    assert_eq!(
        tx.get_auth_request(live.id_hash, session, t).await.unwrap(),
        None
    );
    tx.commit().await.unwrap();
    // The expired request is still there: its ID is taken.
    let mut tx = store.begin().await.unwrap();
    let again = tx.insert_auth_request(&expired).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    tx.rollback().await.unwrap();
}

async fn auth_code_used_once(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let family = Uuid::new_v4();
    let code = auth_code(k.id, u.id, family, plus(t, 120));
    put_auth_code(&store, &code).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.use_auth_code(code.code_hash, t).await.unwrap(),
        CodeUse::Issued(code.clone())
    );
    let replayed = CodeUse::Replayed {
        refresh_family_id: family,
    };
    assert_eq!(tx.use_auth_code(code.code_hash, t).await.unwrap(), replayed);
    assert_eq!(
        tx.use_auth_code(code.code_hash, plus(t, 600))
            .await
            .unwrap(),
        replayed,
        "a replay after the code's expiry is still a replay"
    );
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let again = tx.insert_auth_code(&code).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    tx.rollback().await.unwrap();
}

async fn auth_code_used_once_concurrently(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    for round in 0..5 {
        let family = Uuid::new_v4();
        let code = auth_code(k.id, u.id, family, secs(120));
        put_auth_code(&store, &code).await;
        let gate = overlap_gate(&store);
        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let (store, gate) = (store.clone(), gate.clone());
                let h = code.code_hash;
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                    let used = tx.use_auth_code(h, now()).await.unwrap();
                    tx.commit().await.unwrap();
                    used
                })
            })
            .collect();
        let mut results = Vec::new();
        for task in tasks {
            let done = timeout(RACE_WAIT, task).await.expect("deadlock");
            results.push(done.unwrap());
        }
        let issued = CodeUse::Issued(code.clone());
        let replayed = CodeUse::Replayed {
            refresh_family_id: family,
        };
        assert_eq!(
            results.iter().filter(|r| **r == issued).count(),
            1,
            "round {round}: {results:?}"
        );
        assert_eq!(
            results.iter().filter(|r| **r == replayed).count(),
            1,
            "round {round}: {results:?}"
        );
    }
}

async fn expired_auth_code_unknown(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let expired = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, -1));
    let edge = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, 60));
    let mut tx = store.begin().await.unwrap();
    tx.insert_auth_code(&expired).await.unwrap();
    tx.insert_auth_code(&edge).await.unwrap();
    for _ in 0..2 {
        assert_eq!(
            tx.use_auth_code(expired.code_hash, t).await.unwrap(),
            CodeUse::Unknown,
            "unused and expired: never a replay"
        );
    }
    assert_eq!(
        tx.use_auth_code(edge.code_hash, edge.expires_at)
            .await
            .unwrap(),
        CodeUse::Unknown,
        "at expires_at it has expired"
    );
    assert_eq!(
        tx.use_auth_code(edge.code_hash, t).await.unwrap(),
        CodeUse::Issued(edge.clone()),
        "the refused use left it unused"
    );
    assert_eq!(
        tx.use_auth_code(hash(), t).await.unwrap(),
        CodeUse::Unknown,
        "no such code"
    );
    tx.commit().await.unwrap();
}

async fn refresh_rotation_once_concurrently(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    for round in 0..5 {
        let family = Uuid::new_v4();
        let token = refresh_token(k.id, u.id, family, secs(3600));
        put_refresh_token(&store, &token).await;
        let gate = overlap_gate(&store);
        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let (store, gate) = (store.clone(), gate.clone());
                let h = token.token_hash;
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                    let used = tx.use_refresh_token(h, now()).await.unwrap();
                    tx.commit().await.unwrap();
                    used
                })
            })
            .collect();
        let mut results = Vec::new();
        for task in tasks {
            let done = timeout(RACE_WAIT, task).await.expect("deadlock");
            results.push(done.unwrap());
        }
        let live = RefreshUse::Live(token.clone());
        let reused = RefreshUse::Reused { family_id: family };
        assert_eq!(
            results.iter().filter(|r| **r == live).count(),
            1,
            "round {round}: {results:?}"
        );
        assert_eq!(
            results.iter().filter(|r| **r == reused).count(),
            1,
            "round {round}: {results:?}"
        );
    }
}

async fn refresh_reuse_reported(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let (f_used, f_revoked) = (Uuid::new_v4(), Uuid::new_v4());
    let used = refresh_token(k.id, u.id, f_used, plus(t, 3600));
    let revoked = refresh_token(k.id, u.id, f_revoked, plus(t, 3600));
    let expired = refresh_token(k.id, u.id, Uuid::new_v4(), plus(t, -1));
    let edge = refresh_token(k.id, u.id, Uuid::new_v4(), plus(t, 60));
    let mut tx = store.begin().await.unwrap();
    for token in [&used, &revoked, &expired, &edge] {
        tx.insert_refresh_token(token).await.unwrap();
    }
    assert_eq!(
        tx.use_refresh_token(used.token_hash, t).await.unwrap(),
        RefreshUse::Live(used.clone())
    );
    let reused = RefreshUse::Reused { family_id: f_used };
    assert_eq!(
        tx.use_refresh_token(used.token_hash, t).await.unwrap(),
        reused,
        "used"
    );
    assert_eq!(
        tx.use_refresh_token(used.token_hash, plus(t, 7200))
            .await
            .unwrap(),
        reused,
        "used, and since expired"
    );
    assert_eq!(tx.revoke_refresh_family(f_revoked, t).await.unwrap(), 1);
    let reused = RefreshUse::Reused {
        family_id: f_revoked,
    };
    assert_eq!(
        tx.use_refresh_token(revoked.token_hash, t).await.unwrap(),
        reused,
        "revoked"
    );
    assert_eq!(
        tx.use_refresh_token(revoked.token_hash, plus(t, 7200))
            .await
            .unwrap(),
        reused,
        "revoked, and since expired"
    );
    assert_eq!(
        tx.use_refresh_token(expired.token_hash, t).await.unwrap(),
        RefreshUse::Unknown,
        "unused and expired"
    );
    assert_eq!(
        tx.use_refresh_token(edge.token_hash, edge.expires_at)
            .await
            .unwrap(),
        RefreshUse::Unknown,
        "at expires_at it has expired"
    );
    assert_eq!(
        tx.use_refresh_token(edge.token_hash, t).await.unwrap(),
        RefreshUse::Live(edge.clone()),
        "the refused use left it unused"
    );
    assert_eq!(
        tx.use_refresh_token(hash(), t).await.unwrap(),
        RefreshUse::Unknown,
        "no such token"
    );
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let again = tx.insert_refresh_token(&used).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    tx.rollback().await.unwrap();
}

async fn revoke_family_revokes_all_members(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let (f, g) = (Uuid::new_v4(), Uuid::new_v4());
    let members: Vec<_> = (0..3)
        .map(|_| refresh_token(k.id, u.id, f, plus(t, 3600)))
        .collect();
    let other = refresh_token(k.id, u.id, g, plus(t, 3600));
    let mut tx = store.begin().await.unwrap();
    for token in members.iter().chain([&other]) {
        tx.insert_refresh_token(token).await.unwrap();
    }
    // A used member is not revoked yet, so it counts.
    assert_eq!(
        tx.use_refresh_token(members[0].token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Live(members[0].clone())
    );
    assert_eq!(tx.revoke_refresh_family(f, t).await.unwrap(), 3);
    assert_eq!(
        tx.revoke_refresh_family(f, t).await.unwrap(),
        0,
        "already revoked"
    );
    for token in &members {
        assert_eq!(
            tx.use_refresh_token(token.token_hash, t).await.unwrap(),
            RefreshUse::Reused { family_id: f }
        );
    }
    assert_eq!(
        tx.revoke_refresh_family(Uuid::new_v4(), t).await.unwrap(),
        0
    );
    assert_eq!(
        tx.use_refresh_token(other.token_hash, t).await.unwrap(),
        RefreshUse::Live(other.clone()),
        "another family is untouched"
    );
    tx.commit().await.unwrap();
}

async fn refresh_family_is_read_in_every_state(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let (f, g) = (Uuid::new_v4(), Uuid::new_v4());
    let live = refresh_token(k.id, u.id, f, plus(t, 3600));
    let used = refresh_token(k.id, u.id, f, plus(t, 3600));
    let expired = refresh_token(k.id, u.id, g, plus(t, -60));
    let mut tx = store.begin().await.unwrap();
    for token in [&live, &used, &expired] {
        tx.insert_refresh_token(token).await.unwrap();
    }
    let family = |family_id| {
        Some(crate::RefreshFamily {
            family_id,
            integration_key_id: k.id,
        })
    };
    assert_eq!(
        tx.refresh_token_family(live.token_hash).await.unwrap(),
        family(f)
    );
    assert_eq!(
        tx.refresh_token_family(live.token_hash).await.unwrap(),
        family(f),
        "reading changes nothing"
    );
    assert_eq!(
        tx.use_refresh_token(live.token_hash, t).await.unwrap(),
        RefreshUse::Live(live.clone()),
        "and leaves the token live"
    );
    assert!(matches!(
        tx.use_refresh_token(used.token_hash, t).await.unwrap(),
        RefreshUse::Live(_)
    ));
    assert_eq!(
        tx.refresh_token_family(used.token_hash).await.unwrap(),
        family(f),
        "used"
    );
    assert_eq!(
        tx.refresh_token_family(expired.token_hash).await.unwrap(),
        family(g),
        "expired"
    );
    tx.revoke_refresh_family(g, t).await.unwrap();
    assert_eq!(
        tx.refresh_token_family(expired.token_hash).await.unwrap(),
        family(g),
        "revoked"
    );
    assert_eq!(tx.refresh_token_family(hash()).await.unwrap(), None);
    tx.commit().await.unwrap();
}

async fn take_auth_request_once_concurrently(store: Arc<dyn Store>) {
    let (_, _, k) = oauth_setup(&store).await;
    let session = hash();
    for round in 0..5 {
        let request = auth_request(k.id, session, secs(600));
        let mut tx = store.begin().await.unwrap();
        tx.insert_auth_request(&request).await.unwrap();
        tx.commit().await.unwrap();
        let gate = overlap_gate(&store);
        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let (store, gate) = (store.clone(), gate.clone());
                let h = request.id_hash;
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                    let taken = tx.take_auth_request(h, session, now()).await.unwrap();
                    tx.commit().await.unwrap();
                    taken
                })
            })
            .collect();
        let mut taken = Vec::new();
        for task in tasks {
            let done = timeout(RACE_WAIT, task).await.expect("deadlock");
            taken.extend(done.unwrap());
        }
        assert_eq!(taken, vec![request], "round {round}");
    }
}

async fn rebind_auth_request_moves_binding(store: Arc<dyn Store>) {
    let (_, _, k) = oauth_setup(&store).await;
    let t = now();
    let (old, new, wrong) = (hash(), hash(), hash());
    let request = auth_request(k.id, old, plus(t, 600));
    let id = request.id_hash;
    let mut tx = store.begin().await.unwrap();
    tx.insert_auth_request(&request).await.unwrap();
    assert!(
        !tx.rebind_auth_request(id, wrong, new, t).await.unwrap(),
        "bound to another session"
    );
    assert_eq!(
        tx.get_auth_request(id, old, t).await.unwrap(),
        Some(request.clone()),
        "a refused rebind changes nothing"
    );
    assert_eq!(tx.get_auth_request(id, new, t).await.unwrap(), None);
    assert!(tx.rebind_auth_request(id, old, new, t).await.unwrap());
    let moved = AuthRequest {
        session_hash: new,
        ..request.clone()
    };
    assert_eq!(tx.get_auth_request(id, old, t).await.unwrap(), None);
    assert_eq!(
        tx.get_auth_request(id, new, t).await.unwrap(),
        Some(moved.clone())
    );
    assert!(
        !tx.rebind_auth_request(id, old, wrong, t).await.unwrap(),
        "the old session no longer holds it"
    );
    assert_eq!(tx.take_auth_request(id, old, t).await.unwrap(), None);
    assert_eq!(tx.take_auth_request(id, new, t).await.unwrap(), Some(moved));
    assert!(!tx.rebind_auth_request(hash(), old, new, t).await.unwrap());
    tx.commit().await.unwrap();
}

/// A redemption uses the code and, in the same transaction, inserts the
/// first refresh token of its family. A replay of the code races it and
/// revokes the family. The replay's first statement waits for the
/// redemption to commit (PostgreSQL: the code's row lock; SQLite: `BEGIN
/// IMMEDIATE`), so the revocation sees the new token: none stays live.
async fn replay_during_redeem_leaves_no_live_token(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let family = Uuid::new_v4();
    let code = auth_code(k.id, u.id, family, secs(120));
    put_auth_code(&store, &code).await;
    let successor = refresh_token(k.id, u.id, family, secs(3600));
    let (used, wait) = oneshot::channel();
    let redeem = {
        let (store, successor, h) = (store.clone(), successor.clone(), code.code_hash);
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_auth_code(h, now()).await.unwrap();
            used.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.insert_refresh_token(&successor).await.unwrap();
            tx.commit().await.unwrap();
            result
        })
    };
    let replay = {
        let (store, h) = (store.clone(), code.code_hash);
        tokio::spawn(async move {
            wait.await.unwrap();
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_auth_code(h, now()).await.unwrap();
            let revoked = match result {
                CodeUse::Replayed { refresh_family_id } => tx
                    .revoke_refresh_family(refresh_family_id, now())
                    .await
                    .unwrap(),
                _ => 0,
            };
            tx.commit().await.unwrap();
            (result, revoked)
        })
    };
    let redeemed = timeout(RACE_WAIT, redeem).await.expect("redeem deadlock");
    let replayed = timeout(RACE_WAIT, replay).await.expect("replay deadlock");
    assert_eq!(redeemed.unwrap(), CodeUse::Issued(code.clone()));
    assert_eq!(
        replayed.unwrap(),
        (
            CodeUse::Replayed {
                refresh_family_id: family,
            },
            1
        ),
        "the replay revoked the new token"
    );
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.use_refresh_token(successor.token_hash, now())
            .await
            .unwrap(),
        RefreshUse::Reused { family_id: family },
        "no live token is left"
    );
    tx.commit().await.unwrap();
}

/// As `replay_during_redeem_leaves_no_live_token`, for a refresh: the
/// rotation uses the token and inserts its successor in one transaction; a
/// reuse of the same token races it and revokes the family.
async fn reuse_during_refresh_leaves_no_live_token(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let family = Uuid::new_v4();
    let first = refresh_token(k.id, u.id, family, secs(3600));
    put_refresh_token(&store, &first).await;
    let successor = refresh_token(k.id, u.id, family, secs(3600));
    let (used, wait) = oneshot::channel();
    let rotate = {
        let (store, successor, h) = (store.clone(), successor.clone(), first.token_hash);
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_refresh_token(h, now()).await.unwrap();
            used.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.insert_refresh_token(&successor).await.unwrap();
            tx.commit().await.unwrap();
            result
        })
    };
    let reuse = {
        let (store, h) = (store.clone(), first.token_hash);
        tokio::spawn(async move {
            wait.await.unwrap();
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_refresh_token(h, now()).await.unwrap();
            let revoked = match result {
                RefreshUse::Reused { family_id } => {
                    tx.revoke_refresh_family(family_id, now()).await.unwrap()
                }
                _ => 0,
            };
            tx.commit().await.unwrap();
            (result, revoked)
        })
    };
    let rotated = timeout(RACE_WAIT, rotate).await.expect("rotate deadlock");
    let reused = timeout(RACE_WAIT, reuse).await.expect("reuse deadlock");
    assert_eq!(rotated.unwrap(), RefreshUse::Live(first.clone()));
    assert_eq!(
        reused.unwrap(),
        (RefreshUse::Reused { family_id: family }, 2),
        "the reuse revoked the used token and its successor"
    );
    let mut tx = store.begin().await.unwrap();
    for token in [&first, &successor] {
        assert_eq!(
            tx.use_refresh_token(token.token_hash, now()).await.unwrap(),
            RefreshUse::Reused { family_id: family },
            "no live token is left"
        );
    }
    tx.commit().await.unwrap();
}

/// A reuse of an older token of the family races the rotation of its live
/// token. On PostgreSQL the reuse does not wait (the older token is not
/// locked), and its revocation's first statement does not see the successor
/// that the rotation commits while that statement waits on the live token's
/// lock: only the repeated statement of `revoke_refresh_family` catches it.
async fn reuse_during_other_rotation_leaves_no_live_token(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let family = Uuid::new_v4();
    let old = refresh_token(k.id, u.id, family, secs(3600));
    let live = refresh_token(k.id, u.id, family, secs(3600));
    let successor = refresh_token(k.id, u.id, family, secs(3600));
    let mut tx = store.begin().await.unwrap();
    tx.insert_refresh_token(&old).await.unwrap();
    tx.insert_refresh_token(&live).await.unwrap();
    assert_eq!(
        tx.use_refresh_token(old.token_hash, now()).await.unwrap(),
        RefreshUse::Live(old.clone())
    );
    tx.commit().await.unwrap();
    let (used, wait) = oneshot::channel();
    let rotate = {
        let (store, successor, h) = (store.clone(), successor.clone(), live.token_hash);
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_refresh_token(h, now()).await.unwrap();
            used.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.insert_refresh_token(&successor).await.unwrap();
            tx.commit().await.unwrap();
            result
        })
    };
    let reuse = {
        let (store, h) = (store.clone(), old.token_hash);
        tokio::spawn(async move {
            wait.await.unwrap();
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_refresh_token(h, now()).await.unwrap();
            let revoked = match result {
                RefreshUse::Reused { family_id } => {
                    tx.revoke_refresh_family(family_id, now()).await.unwrap()
                }
                _ => 0,
            };
            tx.commit().await.unwrap();
            (result, revoked)
        })
    };
    let rotated = timeout(RACE_WAIT, rotate).await.expect("rotate deadlock");
    let reused = timeout(RACE_WAIT, reuse).await.expect("reuse deadlock");
    assert_eq!(rotated.unwrap(), RefreshUse::Live(live.clone()));
    assert_eq!(
        reused.unwrap(),
        (RefreshUse::Reused { family_id: family }, 3),
        "the reuse revoked the old token, the rotated one and its successor"
    );
    let mut tx = store.begin().await.unwrap();
    for token in [&old, &live, &successor] {
        assert_eq!(
            tx.use_refresh_token(token.token_hash, now()).await.unwrap(),
            RefreshUse::Reused { family_id: family },
            "no live token is left"
        );
    }
    tx.commit().await.unwrap();
}

/// A replay of a redeemed code races the rotation of the family's first
/// refresh token. As in `reuse_during_other_rotation_leaves_no_live_token`,
/// the replay does not wait (the code is not locked), so only the repeated
/// statement of `revoke_refresh_family` sees the rotation's successor.
async fn replay_during_first_rotation_leaves_no_live_token(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let family = Uuid::new_v4();
    let code = auth_code(k.id, u.id, family, secs(120));
    let first = refresh_token(k.id, u.id, family, secs(3600));
    let successor = refresh_token(k.id, u.id, family, secs(3600));
    // The redemption: the code used and the first token inserted together.
    let mut tx = store.begin().await.unwrap();
    tx.insert_auth_code(&code).await.unwrap();
    assert_eq!(
        tx.use_auth_code(code.code_hash, now()).await.unwrap(),
        CodeUse::Issued(code.clone())
    );
    tx.insert_refresh_token(&first).await.unwrap();
    tx.commit().await.unwrap();
    let (used, wait) = oneshot::channel();
    let rotate = {
        let (store, successor, h) = (store.clone(), successor.clone(), first.token_hash);
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_refresh_token(h, now()).await.unwrap();
            used.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.insert_refresh_token(&successor).await.unwrap();
            tx.commit().await.unwrap();
            result
        })
    };
    let replay = {
        let (store, h) = (store.clone(), code.code_hash);
        tokio::spawn(async move {
            wait.await.unwrap();
            let mut tx = store.begin().await.unwrap();
            let result = tx.use_auth_code(h, now()).await.unwrap();
            let revoked = match result {
                CodeUse::Replayed { refresh_family_id } => tx
                    .revoke_refresh_family(refresh_family_id, now())
                    .await
                    .unwrap(),
                _ => 0,
            };
            tx.commit().await.unwrap();
            (result, revoked)
        })
    };
    let rotated = timeout(RACE_WAIT, rotate).await.expect("rotate deadlock");
    let replayed = timeout(RACE_WAIT, replay).await.expect("replay deadlock");
    assert_eq!(rotated.unwrap(), RefreshUse::Live(first.clone()));
    assert_eq!(
        replayed.unwrap(),
        (
            CodeUse::Replayed {
                refresh_family_id: family,
            },
            2
        ),
        "the replay revoked the rotated token and its successor"
    );
    let mut tx = store.begin().await.unwrap();
    for token in [&first, &successor] {
        assert_eq!(
            tx.use_refresh_token(token.token_hash, now()).await.unwrap(),
            RefreshUse::Reused { family_id: family },
            "no live token is left"
        );
    }
    tx.commit().await.unwrap();
}

async fn login_session_expiry(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let t = now();
    let session = LoginSession {
        totp_passed: true,
        totp_failures: 2,
        ..login_session(u.id, plus(t, 3600))
    };
    let expired = login_session(u.id, plus(t, -1));
    let mut tx = store.begin().await.unwrap();
    tx.insert_login_session(&session).await.unwrap();
    tx.insert_login_session(&expired).await.unwrap();
    let h = session.session_hash;
    for at in [t, plus(t, 3599)] {
        assert_eq!(
            tx.get_login_session(h, at).await.unwrap(),
            Some(session.clone())
        );
    }
    assert_eq!(
        tx.get_login_session(h, session.expires_at).await.unwrap(),
        None,
        "at expires_at it has expired"
    );
    assert_eq!(tx.get_login_session(h, plus(t, 3601)).await.unwrap(), None);
    assert_eq!(
        tx.get_login_session(expired.session_hash, t).await.unwrap(),
        None
    );
    assert_eq!(tx.get_login_session(hash(), t).await.unwrap(), None);
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let again = tx.insert_login_session(&session).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
    tx.rollback().await.unwrap();
}

async fn login_session_delete(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let t = now();
    let (gone, kept) = (
        login_session(u.id, plus(t, 3600)),
        login_session(u.id, plus(t, 3600)),
    );
    let mut tx = store.begin().await.unwrap();
    tx.insert_login_session(&gone).await.unwrap();
    tx.insert_login_session(&kept).await.unwrap();
    assert!(tx.delete_login_session(gone.session_hash).await.unwrap());
    assert_eq!(
        tx.get_login_session(gone.session_hash, t).await.unwrap(),
        None
    );
    assert!(!tx.delete_login_session(gone.session_hash).await.unwrap());
    assert_eq!(
        tx.get_login_session(kept.session_hash, t).await.unwrap(),
        Some(kept.clone())
    );
    tx.commit().await.unwrap();
}

async fn delete_user_sessions_only_that_user(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let other = user("other-sessions@example.com");
    put_user(&store, &other).await;
    let t = now();
    let (a, b, expired, kept) = (
        login_session(u.id, plus(t, 3600)),
        login_session(u.id, plus(t, 3600)),
        login_session(u.id, plus(t, -1)),
        login_session(other.id, plus(t, 3600)),
    );
    let mut tx = store.begin().await.unwrap();
    for s in [&a, &b, &expired, &kept] {
        tx.insert_login_session(s).await.unwrap();
    }
    assert_eq!(tx.delete_user_sessions(u.id).await.unwrap(), 3);
    for s in [&a, &b] {
        assert_eq!(tx.get_login_session(s.session_hash, t).await.unwrap(), None);
    }
    assert!(
        !tx.delete_login_session(expired.session_hash).await.unwrap(),
        "the expired session must be deleted too"
    );
    assert_eq!(
        tx.get_login_session(kept.session_hash, t).await.unwrap(),
        Some(kept.clone())
    );
    assert_eq!(tx.delete_user_sessions(u.id).await.unwrap(), 0);
    tx.commit().await.unwrap();
}

async fn mark_totp_passed_once(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let t = now();
    let session = login_session(u.id, plus(t, 3600));
    let h = session.session_hash;
    let mut tx = store.begin().await.unwrap();
    tx.insert_login_session(&session).await.unwrap();
    assert_eq!(tx.mark_totp_passed(h).await.unwrap(), Some(true));
    assert_eq!(
        tx.mark_totp_passed(h).await.unwrap(),
        Some(false),
        "only the first time"
    );
    assert_eq!(
        tx.get_login_session(h, t).await.unwrap(),
        Some(LoginSession {
            totp_passed: true,
            ..session
        })
    );
    assert_eq!(
        tx.mark_totp_passed(hash()).await.unwrap(),
        None,
        "no such session"
    );
    tx.commit().await.unwrap();
}

async fn totp_failures_count(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let t = now();
    let (session, other) = (
        login_session(u.id, plus(t, 3600)),
        login_session(u.id, plus(t, 3600)),
    );
    let h = session.session_hash;
    let mut tx = store.begin().await.unwrap();
    tx.insert_login_session(&session).await.unwrap();
    tx.insert_login_session(&other).await.unwrap();
    for expected in 1..=3 {
        assert_eq!(tx.count_totp_failure(h).await.unwrap(), Some(expected));
    }
    assert_eq!(
        tx.get_login_session(h, t)
            .await
            .unwrap()
            .unwrap()
            .totp_failures,
        3
    );
    assert_eq!(
        tx.count_totp_failure(other.session_hash).await.unwrap(),
        Some(1),
        "each session counts its own"
    );
    assert_eq!(
        tx.count_totp_failure(hash()).await.unwrap(),
        None,
        "no such session"
    );
    tx.commit().await.unwrap();
}

async fn delete_expired_oauth_keeps_live_rows(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let t = now();
    let session = hash();
    let live_request = auth_request(k.id, session, plus(t, 600));
    let old_request = auth_request(k.id, session, plus(t, -1));
    let edge_request = auth_request(k.id, session, t);
    let live_code = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, 120));
    let old_code = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, -1));
    let edge_code = auth_code(k.id, u.id, Uuid::new_v4(), t);
    // Used two minutes ago and expired since: kept, so a replay still shows.
    let recent_used = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, -60));
    // Used exactly a day ago, and two days ago: both go.
    let day_used = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, 60 - DAY));
    let old_used = auth_code(k.id, u.id, Uuid::new_v4(), plus(t, 60 - 2 * DAY));
    let live_session = login_session(u.id, plus(t, 3600));
    let old_session = login_session(u.id, plus(t, -1));
    let edge_session = login_session(u.id, t);
    let (family, revoked) = (Uuid::new_v4(), Uuid::new_v4());
    let live_token = refresh_token(k.id, u.id, family, plus(t, 3600));
    let used_token = refresh_token(k.id, u.id, family, plus(t, 3600));
    let old_token = refresh_token(k.id, u.id, Uuid::new_v4(), plus(t, -1));
    let edge_token = refresh_token(k.id, u.id, Uuid::new_v4(), t);
    // Used, then expired: it goes.
    let used_old_token = refresh_token(k.id, u.id, Uuid::new_v4(), plus(t, -1));
    let revoked_token = refresh_token(k.id, u.id, revoked, plus(t, 3600));

    let mut tx = store.begin().await.unwrap();
    for r in [&live_request, &old_request, &edge_request] {
        tx.insert_auth_request(r).await.unwrap();
    }
    for c in [
        &live_code,
        &old_code,
        &edge_code,
        &recent_used,
        &day_used,
        &old_used,
    ] {
        tx.insert_auth_code(c).await.unwrap();
    }
    for (c, used_at) in [
        (&recent_used, plus(t, -120)),
        (&day_used, plus(t, -DAY)),
        (&old_used, plus(t, -2 * DAY)),
    ] {
        assert_eq!(
            tx.use_auth_code(c.code_hash, used_at).await.unwrap(),
            CodeUse::Issued(c.clone())
        );
    }
    for s in [&live_session, &old_session, &edge_session] {
        tx.insert_login_session(s).await.unwrap();
    }
    for token in [
        &live_token,
        &used_token,
        &old_token,
        &edge_token,
        &used_old_token,
        &revoked_token,
    ] {
        tx.insert_refresh_token(token).await.unwrap();
    }
    assert_eq!(
        tx.use_refresh_token(used_token.token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Live(used_token.clone())
    );
    assert_eq!(
        tx.use_refresh_token(used_old_token.token_hash, plus(t, -120))
            .await
            .unwrap(),
        RefreshUse::Live(used_old_token.clone())
    );
    assert_eq!(tx.revoke_refresh_family(revoked, t).await.unwrap(), 1);
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    // Requests: old, edge. Codes: old, edge, day_used, old_used. Sessions:
    // old, edge. Refresh tokens: old, edge, used_old, revoked.
    assert_eq!(tx.delete_expired_oauth(t).await.unwrap(), 12);
    assert_eq!(
        tx.delete_expired_oauth(t).await.unwrap(),
        0,
        "nothing left to delete"
    );
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_auth_request(live_request.id_hash, session, t)
            .await
            .unwrap(),
        Some(live_request.clone())
    );
    assert_eq!(
        tx.get_login_session(live_session.session_hash, t)
            .await
            .unwrap(),
        Some(live_session.clone())
    );
    // The deleted rows' hashes are free again.
    tx.insert_auth_request(&old_request).await.unwrap();
    tx.insert_auth_request(&edge_request).await.unwrap();
    tx.insert_login_session(&old_session).await.unwrap();
    tx.insert_auth_code(&old_code).await.unwrap();
    tx.insert_refresh_token(&old_token).await.unwrap();
    tx.insert_login_session(&edge_session).await.unwrap();
    tx.insert_auth_code(&edge_code).await.unwrap();
    tx.insert_refresh_token(&edge_token).await.unwrap();
    // Before the clean-up it was a reuse; its row is gone now.
    assert_eq!(
        tx.use_refresh_token(used_old_token.token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Unknown
    );
    // A code used under a day ago is still a replay; older used codes are
    // gone.
    assert_eq!(
        tx.use_auth_code(recent_used.code_hash, t).await.unwrap(),
        CodeUse::Replayed {
            refresh_family_id: recent_used.refresh_family_id,
        }
    );
    for c in [&day_used, &old_used] {
        assert_eq!(
            tx.use_auth_code(c.code_hash, t).await.unwrap(),
            CodeUse::Unknown
        );
    }
    assert_eq!(
        tx.use_auth_code(live_code.code_hash, t).await.unwrap(),
        CodeUse::Issued(live_code.clone())
    );
    // A used, live refresh token is kept, so its reuse still shows; the
    // revoked one is gone.
    assert_eq!(
        tx.use_refresh_token(used_token.token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Reused { family_id: family }
    );
    assert_eq!(
        tx.use_refresh_token(revoked_token.token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Unknown
    );
    assert_eq!(
        tx.use_refresh_token(live_token.token_hash, t)
            .await
            .unwrap(),
        RefreshUse::Live(live_token.clone())
    );
    tx.commit().await.unwrap();
}

// -------------------------------------------------------------- envelopes

fn ms(n: i64) -> time::Duration {
    time::Duration::milliseconds(n)
}

/// An account with a sender, an admin and another member who is neither.
struct Team {
    account: Account,
    sender: User,
    admin: User,
    other: User,
}

impl Team {
    fn sender(&self) -> Viewer {
        Viewer::new(self.sender.id, false)
    }

    fn admin(&self) -> Viewer {
        Viewer::new(self.admin.id, true)
    }

    fn other(&self) -> Viewer {
        Viewer::new(self.other.id, false)
    }
}

async fn team(store: &Arc<dyn Store>, name: &str) -> Team {
    let email = || format!("{}@example.test", Uuid::new_v4());
    let t = Team {
        account: account(name),
        sender: user(&email()),
        admin: user(&email()),
        other: user(&email()),
    };
    put_account(store, &t.account).await;
    for u in [&t.sender, &t.admin, &t.other] {
        put_user(store, u).await;
    }
    t
}

/// A draft with every optional field empty.
fn envelope(t: &Team, at: OffsetDateTime) -> EnvelopeRow {
    EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        id: EnvelopeId::new(),
        account_id: t.account.id,
        sender_user_id: t.sender.id,
        status: EnvelopeStatus::Created,
        version: 1,
        folder: Folder::Draft,
        deleted_at: None,
        created_at: at,
        sent_at: None,
        delivered_at: None,
        completed_at: None,
        declined_at: None,
        voided_at: None,
        last_status_at: at,
        email_subject: "Please sign".to_owned(),
        email_blurb: "A blurb".to_owned(),
        current_routing_order: None,
        voided_reason: None,
        brand: None,
        brand_locked: false,
        purge_state: "unpurged".to_owned(),
        transform_pdf_fields: false,
    }
}

async fn put_envelope(store: &Arc<dyn Store>, e: &EnvelopeRow) {
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(e.account_id, e).await.unwrap();
    tx.commit().await.unwrap();
}

fn recipient(envelope: EnvelopeId, recipient_id: u32, routing_order: u32) -> RecipientRow {
    RecipientRow {
        delivery: Default::default(),
        access_result: None,
        phone_result: None,
        final_proof: None,
        phone: None,
        also: None,
        check: None,
        group: None,
        template_required: None,
        envelope_id: envelope,
        recipient_id,
        recipient_id_guid: RecipientIdGuid::new(),
        kind: RecipientKind::Signer,
        routing_order,
        name: format!("Recipient {recipient_id}"),
        email: format!("r{recipient_id}@example.test"),
        client_user_id: None,
        access_code_hash: None,
        note: None,
        email_subject: None,
        role_name: None,
        email_body: None,
        status: RecipientStatus::Created,
        sent_at: None,
        delivered_at: None,
        completed_at: None,
        declined_at: None,
        auth_version: 1,
        link_version: 1,
        delivery_ip: None,
        signing_ip: None,
        user_agent: None,
        disclosure: None,
        decline_reason: None,
        signed_hash: None,
        host: None,
    }
}

fn blob_meta(a: &Account) -> BlobMeta {
    let id = BlobId::new();
    BlobMeta {
        id,
        account_id: a.id,
        sha256: hash(),
        size: 4321,
        content_type: "application/pdf".to_owned(),
        wrapped_dek: a.wrapped_key.clone(),
        storage_key: format!("{}/{}", a.id, id),
        created_at: now(),
    }
}

fn document(envelope: EnvelopeId, document_id: u32, order: u32, blob: &BlobMeta) -> DocumentRow {
    DocumentRow {
        envelope_id: envelope,
        document_id,
        order,
        name: format!("Document {document_id}"),
        file_extension: "pdf".to_owned(),
        blob_id: blob.id,
        size: blob.size,
        sha256: blob.sha256,
        source: None,
        reflow: None,
    }
}

fn custom_field(envelope: EnvelopeId, field_id: u32, name: &str) -> CustomFieldRow {
    CustomFieldRow {
        envelope_id: envelope,
        field_id,
        kind: "text".to_owned(),
        name: name.to_owned(),
        value: "a value".to_owned(),
        show: true,
        required: false,
        list_items: Vec::new(),
    }
}

/// The next event of a valid chain, after `prev`.
fn audit_event(
    account: AccountId,
    envelope: EnvelopeId,
    prev: Option<&AuditEventRow>,
    at: OffsetDateTime,
    actor: Actor,
    client_ip: Option<&str>,
) -> AuditEventRow {
    let record = next_record(
        prev.map(|p| (&p.record, p.hash)),
        AuditEvent {
            envelope_id: envelope,
            at,
            actor,
            action: "Changed".to_owned(),
            details: BTreeMap::from([
                ("documentId".to_owned(), "1".to_owned()),
                ("recipientId".to_owned(), "2".to_owned()),
            ]),
            client_ip: client_ip.map(str::to_owned),
            envelope_status: EnvelopeStatus::Created,
        },
    );
    AuditEventRow {
        account_id: account,
        hash: audit_hash(&record).unwrap(),
        record,
    }
}

fn system_event(
    account: AccountId,
    envelope: EnvelopeId,
    prev: Option<&AuditEventRow>,
) -> AuditEventRow {
    audit_event(account, envelope, prev, now(), Actor::System, None)
}

fn is_conflict<T>(result: &Result<T, StoreError>) -> bool {
    matches!(result, Err(StoreError::Conflict(_)))
}

async fn envelope_roundtrip(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    // Millisecond fractions, so that a column that dropped them would show.
    let base = now() + ms(123);
    let mut full = envelope(&t, base);
    full.status = EnvelopeStatus::Voided;
    full.folder = Folder::RecycleBin;
    full.deleted_at = Some(base + ms(7_007));
    full.sent_at = Some(base + ms(1_001));
    full.delivered_at = Some(base + ms(2_002));
    full.completed_at = Some(base + ms(3_003));
    full.declined_at = Some(base + ms(4_004));
    full.voided_at = Some(base + ms(5_005));
    full.last_status_at = base + ms(5_005);
    full.current_routing_order = Some(2);
    full.voided_reason = Some("Deleted by sender".to_owned());
    full.transform_pdf_fields = true;
    // Ignored: a new envelope starts at version 1.
    full.version = 9;
    let empty = envelope(&t, base);

    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(t.account.id, &full).await.unwrap();
    tx.insert_envelope(t.account.id, &empty).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_envelope(
            t.account.id,
            full.id,
            &t.sender(),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        Some(EnvelopeRow {
            kind: crate::EnvelopeKind::Envelope,
            version: 1,
            ..full.clone()
        })
    );
    assert_eq!(
        tx.get_envelope(
            t.account.id,
            empty.id,
            &t.sender(),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        Some(empty.clone())
    );
    // A row of another account than the call's is refused.
    let result = tx
        .insert_envelope(AccountId::new(), &envelope(&t, base))
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    let result = tx.insert_envelope(t.account.id, &empty).await;
    assert!(is_conflict(&result), "{result:?}");
}

async fn envelope_reads_filter_by_viewer(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (t, o) = (team(&store, "A").await, team(&store, "B").await);
    let e = envelope(&t, now());
    put_envelope(&store, &e).await;
    let mut tx = store.begin().await.unwrap();
    for (account, viewer, visible) in [
        (t.account.id, t.sender(), true),
        (t.account.id, t.admin(), true),
        (t.account.id, t.other(), false),
        // Another account's ID: nothing, for its admin or for the sender.
        (o.account.id, o.admin(), false),
        (o.account.id, t.sender(), false),
    ] {
        assert_eq!(
            tx.get_envelope(account, e.id, &viewer, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            visible.then(|| e.clone()),
            "{viewer:?}"
        );
    }
    assert_eq!(
        tx.get_envelope(
            t.account.id,
            EnvelopeId::new(),
            &t.admin(),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        None
    );
}

async fn envelope_version_cas(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (t, o) = (team(&store, "A").await, team(&store, "B").await);
    let base = now();
    let e = envelope(&t, base);
    put_envelope(&store, &e).await;

    let mut sent = e.clone();
    sent.status = EnvelopeStatus::Sent;
    sent.folder = Folder::SentItems;
    sent.sent_at = Some(base + ms(250));
    sent.last_status_at = base + ms(250);
    sent.current_routing_order = Some(1);
    sent.email_subject = "Changed".to_owned();
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_envelope_if_version(t.account.id, &t.sender(), &sent, 1)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let v2 = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        version: 2,
        ..sent.clone()
    };
    assert_eq!(
        tx.get_envelope(
            t.account.id,
            e.id,
            &t.sender(),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        Some(v2.clone())
    );
    let mut third = sent.clone();
    third.email_subject = "Third".to_owned();
    // A stale version, a member who may not see it, another account.
    assert!(
        !tx.update_envelope_if_version(t.account.id, &t.sender(), &third, 1)
            .await
            .unwrap()
    );
    assert!(
        !tx.update_envelope_if_version(t.account.id, &t.other(), &third, 2)
            .await
            .unwrap()
    );
    let foreign = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        account_id: o.account.id,
        ..third.clone()
    };
    assert!(
        !tx.update_envelope_if_version(o.account.id, &o.admin(), &foreign, 2)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.get_envelope(
            t.account.id,
            e.id,
            &t.sender(),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        Some(v2)
    );
    // An admin may; the sender and the creation time never change.
    let mut moved = third.clone();
    moved.sender_user_id = t.other.id;
    moved.created_at = base + ms(9_000);
    assert!(
        tx.update_envelope_if_version(t.account.id, &t.admin(), &moved, 2)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.get_envelope(
            t.account.id,
            e.id,
            &t.sender(),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        Some(EnvelopeRow {
            kind: crate::EnvelopeKind::Envelope,
            version: 3,
            sender_user_id: t.sender.id,
            created_at: e.created_at,
            ..third
        })
    );
    tx.commit().await.unwrap();
}

/// An envelope with one row of each child kind, stored by its sender.
struct Children {
    team: Team,
    envelope: EnvelopeRow,
    recipient: RecipientRow,
    document: DocumentRow,
    blob: BlobMeta,
    /// A second blob of the account, which no document uses.
    spare: BlobMeta,
    field: CustomFieldRow,
    event: AuditEventRow,
}

async fn children(store: &Arc<dyn Store>, name: &str) -> Children {
    let team = team(store, name).await;
    let envelope = envelope(&team, now());
    let (blob, spare) = (blob_meta(&team.account), blob_meta(&team.account));
    let c = Children {
        recipient: recipient(envelope.id, 1, 1),
        document: document(envelope.id, 1, 1, &blob),
        field: custom_field(envelope.id, 1, "Field"),
        event: system_event(team.account.id, envelope.id, None),
        team,
        envelope,
        blob,
        spare,
    };
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &c.envelope).await.unwrap();
    tx.insert_blob_meta(&c.blob).await.unwrap();
    tx.insert_blob_meta(&c.spare).await.unwrap();
    assert!(
        tx.insert_recipient(a, &v, e, &c.recipient, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_document(a, &v, e, &c.document, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_custom_field(a, &v, e, &c.field, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.append_audit_event(a, &v, &c.event, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    c
}

/// The children read back unchanged through the sender.
async fn assert_children_unchanged(store: &Arc<dyn Store>, c: &Children) {
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.recipients(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&c.recipient)
    );
    assert_eq!(
        tx.documents(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&c.document)
    );
    assert_eq!(
        tx.custom_fields(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&c.field)
    );
    assert_eq!(
        tx.audit_events(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&c.event)
    );
    assert_eq!(
        tx.last_audit_event(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(c.event.clone())
    );
    assert_eq!(
        tx.get_blob_meta(a, c.blob.id).await.unwrap(),
        Some(c.blob.clone())
    );
    assert_eq!(
        tx.get_blob_meta(a, c.spare.id).await.unwrap(),
        Some(c.spare.clone())
    );
    assert_eq!(
        tx.get_envelope(a, e, &v, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(c.envelope.clone())
    );
    tx.commit().await.unwrap();
}

/// Every child read with `account` and `viewer` finds nothing, and every
/// child write changes nothing.
async fn assert_children_hidden(
    store: &Arc<dyn Store>,
    c: &Children,
    account: AccountId,
    viewer: Viewer,
) {
    let e = c.envelope.id;
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.recipients(account, &viewer, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        tx.documents(account, &viewer, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        tx.custom_fields(account, &viewer, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        tx.audit_events(account, &viewer, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        tx.last_audit_event(account, &viewer, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );

    let new_recipient = recipient(e, 2, 1);
    assert!(
        !tx.insert_recipient(
            account,
            &viewer,
            e,
            &new_recipient,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    let mut renamed = c.recipient.clone();
    renamed.name = "Changed".to_owned();
    assert!(
        !tx.update_recipient(account, &viewer, e, &renamed, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        !tx.delete_recipient(account, &viewer, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );

    assert!(
        !tx.insert_document(
            account,
            &viewer,
            e,
            &document(e, 2, 2, &c.spare),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert_eq!(
        tx.replace_document(
            account,
            &viewer,
            e,
            &document(e, 1, 1, &c.spare),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        None
    );
    assert_eq!(
        tx.delete_document(account, &viewer, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );

    assert!(
        !tx.insert_custom_field(
            account,
            &viewer,
            e,
            &custom_field(e, 2, "Other"),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    let mut changed = c.field.clone();
    changed.value = "changed".to_owned();
    assert!(
        !tx.update_custom_field(account, &viewer, e, &changed, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        !tx.delete_custom_field(account, &viewer, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );

    let next = system_event(account, e, Some(&c.event));
    assert!(
        !tx.append_audit_event(account, &viewer, &next, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_children_unchanged(store, c).await;
}

async fn children_scoped_to_account(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let o = team(&store, "B").await;
    assert_children_unchanged(&store, &c).await;
    // Another account's admin, and the sender himself, under the other
    // account's ID: only the account filter stops them.
    assert_children_hidden(&store, &c, o.account.id, o.admin()).await;
    assert_children_hidden(&store, &c, o.account.id, c.team.sender()).await;
}

async fn children_filter_by_viewer(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    // A member of the account who is neither the sender nor an admin.
    assert_children_hidden(&store, &c, c.team.account.id, c.team.other()).await;
    // An admin sees them.
    let (a, v, e) = (c.team.account.id, c.team.admin(), c.envelope.id);
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.recipients(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&c.recipient)
    );
    assert_eq!(
        tx.documents(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&c.document)
    );
    assert_eq!(
        tx.custom_fields(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&c.field)
    );
    assert_eq!(
        tx.audit_events(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&c.event)
    );
    tx.commit().await.unwrap();
}

async fn recipient_ids_unique_in_envelope(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let (e1, e2) = (envelope(&t, now()), envelope(&t, now()));
    let (a, v) = (t.account.id, t.sender());
    let first = recipient(e1.id, 1, 1);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e1).await.unwrap();
    tx.insert_envelope(a, &e2).await.unwrap();
    assert!(
        tx.insert_recipient(a, &v, e1.id, &first, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    // Each conflict in a transaction of its own: on PostgreSQL an error
    // ends the transaction.
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .insert_recipient(
            a,
            &v,
            e1.id,
            &recipient(e1.id, 1, 2),
            crate::EnvelopeKind::Envelope,
        )
        .await;
    assert!(is_conflict(&result), "same recipient ID: {result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let same_guid = RecipientRow {
        template_required: None,
        recipient_id_guid: first.recipient_id_guid,
        ..recipient(e2.id, 7, 1)
    };
    let result = tx
        .insert_recipient(a, &v, e2.id, &same_guid, crate::EnvelopeKind::Envelope)
        .await;
    assert!(is_conflict(&result), "same GUID: {result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let elsewhere = recipient(e2.id, 1, 1);
    assert!(
        tx.insert_recipient(a, &v, e2.id, &elsewhere, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.recipients(a, &v, e2.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [elsewhere]
    );
    assert_eq!(
        tx.recipients(a, &v, e1.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [first]
    );
    tx.commit().await.unwrap();
}

async fn recipient_update_and_delete(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let e = envelope(&t, now());
    let (a, v) = (t.account.id, t.sender());
    let (r1, r2, r3) = (
        recipient(e.id, 1, 2),
        recipient(e.id, 2, 1),
        recipient(e.id, 3, 1),
    );
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    for r in [&r1, &r2, &r3] {
        assert!(
            tx.insert_recipient(a, &v, e.id, r, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        );
    }
    // By routing order, then recipient ID.
    assert_eq!(
        tx.recipients(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [r2.clone(), r3.clone(), r1.clone()]
    );

    let mut changed = r1.clone();
    changed.recipient_id_guid = RecipientIdGuid::new();
    changed.kind = RecipientKind::CarbonCopy;
    changed.routing_order = 1;
    changed.name = "Changed".to_owned();
    changed.email = "changed@example.test".to_owned();
    changed.client_user_id = Some("client-1".to_owned());
    changed.access_code_hash = Some(Secret("$argon2id$test-hash".to_owned()));
    changed.note = Some("A note".to_owned());
    changed.email_subject = Some("Subject".to_owned());
    changed.email_body = Some("Body".to_owned());
    changed.status = RecipientStatus::Completed;
    changed.sent_at = Some(now() + ms(111));
    changed.delivered_at = Some(now() + ms(222));
    changed.completed_at = Some(now() + ms(333));
    changed.declined_at = Some(now() + ms(444));
    changed.delivery_ip = Some("192.0.2.1".to_owned());
    changed.signing_ip = Some("2001:db8::1".to_owned());
    changed.user_agent = Some("A browser".to_owned());
    changed.decline_reason = Some("A reason".to_owned());
    changed.signed_hash = Some(hash());
    // The store counts these.
    changed.auth_version = 7;
    changed.link_version = 7;
    assert!(
        tx.update_recipient(a, &v, e.id, &changed, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    // The GUID stays.
    let updated = RecipientRow {
        template_required: None,
        recipient_id_guid: r1.recipient_id_guid,
        auth_version: 2,
        link_version: 2,
        ..changed.clone()
    };
    assert_eq!(
        tx.recipients(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [updated.clone(), r2.clone(), r3.clone()]
    );
    assert!(
        !tx.update_recipient(
            a,
            &v,
            e.id,
            &recipient(e.id, 9, 1),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );

    assert!(
        tx.delete_recipient(a, &v, e.id, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        !tx.delete_recipient(a, &v, e.id, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.recipients(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [updated, r3]
    );
    tx.commit().await.unwrap();
}

async fn document_insert_replace_delete(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (t, o) = (team(&store, "A").await, team(&store, "B").await);
    let e = envelope(&t, now());
    let (a, v) = (t.account.id, t.sender());
    let (b1, b2, b3) = (
        blob_meta(&t.account),
        blob_meta(&t.account),
        blob_meta(&t.account),
    );
    let foreign = blob_meta(&o.account);
    let (d1, d2) = (document(e.id, 1, 2, &b1), document(e.id, 2, 1, &b2));
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    for b in [&b1, &b2, &b3, &foreign] {
        tx.insert_blob_meta(b).await.unwrap();
    }
    assert!(
        tx.insert_document(a, &v, e.id, &d1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_document(a, &v, e.id, &d2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    // A blob of another account is never a document of this one.
    assert!(
        !tx.insert_document(
            a,
            &v,
            e.id,
            &document(e.id, 3, 3, &foreign),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    // By order, then document ID.
    assert_eq!(
        tx.documents(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [d2.clone(), d1.clone()]
    );

    assert!(
        tx.order_document(a, &v, e.id, 1, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.order_document(a, &v, e.id, 2, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        !tx.order_document(a, &v, e.id, 9, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    let ids = |rows: Vec<DocumentRow>| rows.iter().map(|d| d.document_id).collect::<Vec<_>>();
    assert_eq!(
        ids(tx
            .documents(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()),
        [1, 2]
    );
    for d in [&d1, &d2] {
        tx.order_document(
            a,
            &v,
            e.id,
            d.document_id,
            d.order,
            crate::EnvelopeKind::Envelope,
        )
        .await
        .unwrap();
    }

    let mut new1 = document(e.id, 1, 3, &b3);
    new1.name = "Replaced".to_owned();
    new1.file_extension = "docx".to_owned();
    assert_eq!(
        tx.replace_document(a, &v, e.id, &new1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(vec![b1.clone()])
    );
    assert_eq!(tx.get_blob_meta(a, b1.id).await.unwrap(), None);
    assert_eq!(
        tx.documents(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [d2.clone(), new1.clone()]
    );
    assert_eq!(
        tx.replace_document(
            a,
            &v,
            e.id,
            &document(e.id, 9, 1, &b1),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        None
    );
    // A new blob of another account: nothing changes.
    assert_eq!(
        tx.replace_document(
            a,
            &v,
            e.id,
            &document(e.id, 2, 1, &foreign),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        None
    );
    assert_eq!(tx.get_blob_meta(a, b2.id).await.unwrap(), Some(b2.clone()));

    assert_eq!(
        tx.delete_document(a, &v, e.id, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(vec![b2.clone()])
    );
    assert_eq!(tx.get_blob_meta(a, b2.id).await.unwrap(), None);
    assert_eq!(
        tx.delete_document(a, &v, e.id, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.delete_document(a, &v, e.id, 9, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.documents(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&new1)
    );
    assert_eq!(tx.get_blob_meta(a, b3.id).await.unwrap(), Some(b3.clone()));
    // Replacing a document with the blob it has is refused.
    let result = tx
        .replace_document(a, &v, e.id, &new1, crate::EnvelopeKind::Envelope)
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
}

async fn custom_field_name_unique(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let (e1, e2) = (envelope(&t, now()), envelope(&t, now()));
    let (a, v) = (t.account.id, t.sender());
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e1).await.unwrap();
    tx.insert_envelope(a, &e2).await.unwrap();
    assert!(
        tx.insert_custom_field(
            a,
            &v,
            e1.id,
            &custom_field(e1.id, 1, "Color"),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert!(
        tx.insert_custom_field(
            a,
            &v,
            e1.id,
            &custom_field(e1.id, 2, "Size"),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();

    for (field, what) in [
        (custom_field(e1.id, 3, "Color"), "same name"),
        (custom_field(e1.id, 1, "Weight"), "same field ID"),
    ] {
        let mut tx = store.begin().await.unwrap();
        let result = tx
            .insert_custom_field(a, &v, e1.id, &field, crate::EnvelopeKind::Envelope)
            .await;
        assert!(is_conflict(&result), "{what}: {result:?}");
        tx.rollback().await.unwrap();
    }
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .update_custom_field(
            a,
            &v,
            e1.id,
            &custom_field(e1.id, 2, "Color"),
            crate::EnvelopeKind::Envelope,
        )
        .await;
    assert!(is_conflict(&result), "renamed to a taken name: {result:?}");
    tx.rollback().await.unwrap();

    // The same name and ID in another envelope are free.
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.insert_custom_field(
            a,
            &v,
            e2.id,
            &custom_field(e2.id, 1, "Color"),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
}

async fn custom_field_update_and_delete(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let e = envelope(&t, now());
    let (a, v) = (t.account.id, t.sender());
    let (f1, f2) = (custom_field(e.id, 1, "A"), custom_field(e.id, 2, "B"));
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    // Inserted out of order: they read back by field ID.
    assert!(
        tx.insert_custom_field(a, &v, e.id, &f2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_custom_field(a, &v, e.id, &f1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.custom_fields(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [f1.clone(), f2.clone()]
    );

    let changed = CustomFieldRow {
        kind: "list".to_owned(),
        name: "A2".to_owned(),
        value: "y".to_owned(),
        show: false,
        required: true,
        list_items: vec!["x".to_owned(), "y".to_owned()],
        ..f1.clone()
    };
    assert!(
        tx.update_custom_field(a, &v, e.id, &changed, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        !tx.update_custom_field(
            a,
            &v,
            e.id,
            &custom_field(e.id, 9, "Z"),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert_eq!(
        tx.custom_fields(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [changed.clone(), f2.clone()]
    );
    assert!(
        tx.delete_custom_field(a, &v, e.id, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        !tx.delete_custom_field(a, &v, e.id, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.custom_fields(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [changed]
    );
    tx.commit().await.unwrap();
}

async fn audit_roundtrip_in_order(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let e = envelope(&t, now());
    let (a, v) = (t.account.id, t.sender());
    let base = now();
    let sender = Actor::User {
        id: t.sender.id,
        name: "A Sender".to_owned(),
    };
    let ev1 = audit_event(a, e.id, None, base + ms(100), sender, Some("192.0.2.7"));
    let ev2 = audit_event(
        a,
        e.id,
        Some(&ev1),
        base + ms(1_250),
        Actor::System,
        Some("2001:db8::1"),
    );
    let ev3 = audit_event(
        a,
        e.id,
        Some(&ev2),
        base + ms(2_999),
        Actor::User {
            id: t.admin.id,
            name: "An Admin".to_owned(),
        },
        None,
    );
    assert_eq!(ev2.record.actor, Actor::System);
    assert_eq!(ev3.record.client_ip, None);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    for ev in [&ev2, &ev1, &ev3] {
        assert!(
            tx.append_audit_event(a, &v, ev, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        );
    }
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let events = tx
        .audit_events(a, &v, e.id, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    assert_eq!(events, [ev1, ev2, ev3]);
    let chain: Vec<_> = events.iter().map(|r| (r.record.clone(), r.hash)).collect();
    assert_eq!(verify_chain(&chain), Ok(()));
    tx.commit().await.unwrap();
}

async fn last_audit_event_is_highest_seq(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let (e, other) = (envelope(&t, now()), envelope(&t, now()));
    let (a, v) = (t.account.id, t.sender());
    let ev1 = system_event(a, e.id, None);
    let ev2 = system_event(a, e.id, Some(&ev1));
    let ev3 = system_event(a, e.id, Some(&ev2));
    // A longer chain on another envelope, which must not count.
    let mut others = vec![system_event(a, other.id, None)];
    for _ in 0..4 {
        let next = system_event(a, other.id, others.last());
        others.push(next);
    }
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    tx.insert_envelope(a, &other).await.unwrap();
    assert_eq!(
        tx.last_audit_event(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    for ev in [&ev1, &ev3, &ev2] {
        assert!(
            tx.append_audit_event(a, &v, ev, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        );
    }
    for ev in &others {
        assert!(
            tx.append_audit_event(a, &v, ev, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        );
    }
    assert_eq!(
        tx.last_audit_event(a, &v, e.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(ev3)
    );
    assert_eq!(
        tx.last_audit_event(a, &v, other.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        others.last().cloned()
    );
    tx.commit().await.unwrap();
}

async fn audit_seq_unique(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let (e1, e2) = (envelope(&t, now()), envelope(&t, now()));
    let (a, v) = (t.account.id, t.sender());
    let first = system_event(a, e1.id, None);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e1).await.unwrap();
    tx.insert_envelope(a, &e2).await.unwrap();
    assert!(
        tx.append_audit_event(a, &v, &first, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    // Another event with seq 1 on the same envelope.
    let again = audit_event(
        a,
        e1.id,
        None,
        now() + ms(5),
        Actor::System,
        Some("192.0.2.9"),
    );
    assert_eq!(again.record.seq, 1);
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .append_audit_event(a, &v, &again, crate::EnvelopeKind::Envelope)
        .await;
    assert!(is_conflict(&result), "{result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let elsewhere = system_event(a, e2.id, None);
    assert!(
        tx.append_audit_event(a, &v, &elsewhere, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.audit_events(a, &v, e1.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [first]
    );
    assert_eq!(
        tx.audit_events(a, &v, e2.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [elsewhere]
    );
    tx.commit().await.unwrap();
}

/// `last_status_at` keeps fractions of a second on both drivers, so the
/// column compares as time: T+0.9 s reads back before T+1.1 s, each exactly.
/// (No method of this task compares it in SQL yet; the lists of the next
/// task do.)
async fn envelope_times_compare_across_fractions(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let base = now();
    let mut early = envelope(&t, base);
    early.last_status_at = base + ms(900);
    let mut late = envelope(&t, base);
    late.last_status_at = base + ms(1_100);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(t.account.id, &late).await.unwrap();
    tx.insert_envelope(t.account.id, &early).await.unwrap();
    let read = |e: Option<EnvelopeRow>| e.unwrap().last_status_at;
    let got_early = read(
        tx.get_envelope(
            t.account.id,
            early.id,
            &t.sender(),
            crate::EnvelopeKind::Envelope,
        )
        .await
        .unwrap(),
    );
    let got_late = read(
        tx.get_envelope(
            t.account.id,
            late.id,
            &t.sender(),
            crate::EnvelopeKind::Envelope,
        )
        .await
        .unwrap(),
    );
    assert_eq!(got_early, early.last_status_at);
    assert_eq!(got_late, late.last_status_at);
    assert!(got_early < got_late);
    tx.commit().await.unwrap();
}

/// A blob backs at most one document: neither an insert nor a replace can
/// point a second document, in another envelope of the same account and
/// sender, at a blob already in use.
async fn document_blob_used_once(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let (x, y) = (envelope(&t, now()), envelope(&t, now()));
    let (a, v) = (t.account.id, t.sender());
    let (blob_a, blob_b) = (blob_meta(&t.account), blob_meta(&t.account));
    let in_x = document(x.id, 1, 1, &blob_a);
    let in_y = document(y.id, 1, 1, &blob_b);
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &x).await.unwrap();
    tx.insert_envelope(a, &y).await.unwrap();
    tx.insert_blob_meta(&blob_a).await.unwrap();
    tx.insert_blob_meta(&blob_b).await.unwrap();
    assert!(
        tx.insert_document(a, &v, x.id, &in_x, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_document(a, &v, y.id, &in_y, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    // Each conflict in a transaction of its own: on PostgreSQL an error
    // ends the transaction.
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .insert_document(
            a,
            &v,
            y.id,
            &document(y.id, 2, 2, &blob_a),
            crate::EnvelopeKind::Envelope,
        )
        .await;
    assert!(is_conflict(&result), "insert: {result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let result = tx
        .replace_document(
            a,
            &v,
            y.id,
            &document(y.id, 1, 1, &blob_a),
            crate::EnvelopeKind::Envelope,
        )
        .await;
    assert!(is_conflict(&result), "replace: {result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_blob_meta(a, blob_b.id).await.unwrap(),
        Some(blob_b.clone())
    );
    assert_eq!(
        tx.get_blob_meta(a, blob_a.id).await.unwrap(),
        Some(blob_a.clone())
    );
    assert_eq!(
        tx.documents(a, &v, y.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [in_y]
    );
    assert_eq!(
        tx.documents(a, &v, x.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [in_x]
    );
    tx.commit().await.unwrap();
}

// ------------------------------------------ lists, disclosure and the purge

/// Every envelope outside the recycle bin, up to 100.
fn all() -> EnvelopeFilter {
    EnvelopeFilter {
        kind: crate::EnvelopeKind::Envelope,
        newest_first: false,
        senders: Vec::new(),
        order: Default::default(),
        descending: false,
        from: None,
        to: None,
        statuses: None,
        ids: None,
        folders: None,
        start: 0,
        count: 100,
    }
}

/// The IDs `list_envelopes` returns, in its order, and its total.
async fn list_ids(
    store: &Arc<dyn Store>,
    account: AccountId,
    viewer: &Viewer,
    filter: &EnvelopeFilter,
) -> (Vec<EnvelopeId>, u64) {
    let mut tx = store.begin().await.unwrap();
    let (rows, total) = tx.list_envelopes(account, viewer, filter).await.unwrap();
    tx.commit().await.unwrap();
    (rows.iter().map(|e| e.id).collect(), total)
}

async fn list_filters_by_viewer_in_sql(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (t, o) = (team(&store, "A").await, team(&store, "B").await);
    let base = now();
    let s1 = envelope(&t, base + ms(100));
    let s2 = envelope(&t, base + ms(200));
    let by_admin = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        sender_user_id: t.admin.id,
        ..envelope(&t, base + ms(300))
    };
    let foreign = envelope(&o, base + ms(150));
    for e in [&s1, &s2, &by_admin, &foreign] {
        put_envelope(&store, e).await;
    }
    for (account, viewer, expected) in [
        (t.account.id, t.sender(), vec![s1.id, s2.id]),
        (t.account.id, t.admin(), vec![s1.id, s2.id, by_admin.id]),
        (t.account.id, t.other(), vec![]),
        (o.account.id, o.admin(), vec![foreign.id]),
        (o.account.id, o.sender(), vec![foreign.id]),
        // Under another account's ID the sender sees nothing: that
        // account's envelopes are not his, and his are not under that ID.
        (o.account.id, t.sender(), vec![]),
    ] {
        let total = expected.len() as u64;
        assert_eq!(
            list_ids(&store, account, &viewer, &all()).await,
            (expected, total),
            "{viewer:?}"
        );
    }
    // The filter is in the statement, before the page: the sender's first
    // row, and a total that counts only the sender's two.
    let first = EnvelopeFilter { count: 1, ..all() };
    assert_eq!(
        list_ids(&store, t.account.id, &t.sender(), &first).await,
        (vec![s1.id], 2)
    );
    let second = EnvelopeFilter {
        start: 1,
        count: 1,
        ..all()
    };
    assert_eq!(
        list_ids(&store, t.account.id, &t.sender(), &second).await,
        (vec![s2.id], 2)
    );
    // The rows come back whole.
    let mut tx = store.begin().await.unwrap();
    let listed = tx
        .list_envelopes(t.account.id, &t.admin(), &all())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(listed, (vec![s1, s2, by_admin], 3));
}

async fn list_orders_and_pages(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let base = now();
    // Two share a time: their IDs order them.
    let mut rows: Vec<EnvelopeRow> = [900, 100, 500, 500, 1_100]
        .into_iter()
        .map(|n| envelope(&t, base + ms(n)))
        .collect();
    for e in &rows {
        put_envelope(&store, e).await;
    }
    rows.sort_by_key(|e| (e.last_status_at, e.id));
    assert_eq!(rows[1].last_status_at, rows[2].last_status_at);
    assert!(rows[1].id < rows[2].id);
    let order: Vec<EnvelopeId> = rows.iter().map(|e| e.id).collect();
    let (a, v) = (t.account.id, t.sender());
    let page = |start, count| EnvelopeFilter {
        start,
        count,
        ..all()
    };
    assert_eq!(list_ids(&store, a, &v, &all()).await, (order.clone(), 5));
    assert_eq!(
        list_ids(&store, a, &v, &page(0, 2)).await,
        (order[0..2].to_vec(), 5)
    );
    assert_eq!(
        list_ids(&store, a, &v, &page(2, 2)).await,
        (order[2..4].to_vec(), 5)
    );
    assert_eq!(
        list_ids(&store, a, &v, &page(4, 2)).await,
        (order[4..].to_vec(), 5)
    );
    assert_eq!(list_ids(&store, a, &v, &page(5, 2)).await, (vec![], 5));
    assert_eq!(
        list_ids(&store, a, &v, &page(0, 0)).await,
        (vec![], 5),
        "no rows, the total still counted"
    );
}

async fn list_filters_dates_status_ids_folders(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let base = now();
    let at = |n| base + ms(n);
    let state = |n, status, folder| EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        status,
        folder,
        ..envelope(&t, at(n))
    };
    // 0.9 s and 1.1 s: only a time column orders them across the second.
    let draft = state(900, EnvelopeStatus::Created, Folder::Draft);
    let sent = state(1_100, EnvelopeStatus::Sent, Folder::SentItems);
    let completed = state(2_000, EnvelopeStatus::Completed, Folder::SentItems);
    let restored = state(3_000, EnvelopeStatus::Voided, Folder::Inbox);
    let in_bin = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        deleted_at: Some(at(1_000)),
        ..state(1_000, EnvelopeStatus::Created, Folder::RecycleBin)
    };
    for e in [&draft, &sent, &completed, &restored, &in_bin] {
        put_envelope(&store, e).await;
    }
    let expect = |list: &[&EnvelopeRow]| -> (Vec<EnvelopeId>, u64) {
        (list.iter().map(|e| e.id).collect(), list.len() as u64)
    };
    let cases = [
        (
            "from is inclusive",
            EnvelopeFilter {
                from: Some(at(1_100)),
                ..all()
            },
            expect(&[&sent, &completed, &restored]),
        ),
        (
            "to is exclusive",
            EnvelopeFilter {
                to: Some(at(2_000)),
                ..all()
            },
            expect(&[&draft, &sent]),
        ),
        (
            "from and to",
            EnvelopeFilter {
                from: Some(at(900)),
                to: Some(at(1_100)),
                ..all()
            },
            expect(&[&draft]),
        ),
        (
            "statuses",
            EnvelopeFilter {
                statuses: Some(vec![EnvelopeStatus::Sent, EnvelopeStatus::Completed]),
                ..all()
            },
            expect(&[&sent, &completed]),
        ),
        (
            "no status",
            EnvelopeFilter {
                statuses: Some(vec![]),
                ..all()
            },
            expect(&[]),
        ),
        (
            "ids",
            EnvelopeFilter {
                ids: Some(vec![restored.id, EnvelopeId::new(), draft.id]),
                ..all()
            },
            expect(&[&draft, &restored]),
        ),
        (
            "no id",
            EnvelopeFilter {
                ids: Some(vec![]),
                ..all()
            },
            expect(&[]),
        ),
        (
            "folder",
            EnvelopeFilter {
                folders: Some(vec![Folder::SentItems]),
                ..all()
            },
            expect(&[&sent, &completed]),
        ),
        (
            "two folders",
            EnvelopeFilter {
                folders: Some(vec![Folder::Draft, Folder::Inbox]),
                ..all()
            },
            expect(&[&draft, &restored]),
        ),
        (
            "no folder",
            EnvelopeFilter {
                folders: Some(vec![]),
                ..all()
            },
            expect(&[]),
        ),
        (
            "all at once",
            EnvelopeFilter {
                from: Some(at(1_000)),
                to: Some(at(3_000)),
                statuses: Some(vec![EnvelopeStatus::Created, EnvelopeStatus::Completed]),
                ids: Some(vec![in_bin.id, completed.id, sent.id]),
                folders: Some(vec![Folder::RecycleBin, Folder::SentItems]),
                ..all()
            },
            expect(&[&in_bin, &completed]),
        ),
    ];
    for (what, filter, expected) in cases {
        assert_eq!(
            list_ids(&store, t.account.id, &t.admin(), &filter).await,
            expected,
            "{what}"
        );
    }
}

async fn list_by_sender_and_order(store: Arc<dyn Store>) {
    use crate::{EnvelopeOrder as O, SenderFilter as S};
    migrated(&store).await;
    let t = team(&store, "A").await;
    let named = |name: &str| User {
        name: name.to_owned(),
        ..user(&format!("{}@Example.test", Uuid::new_v4()))
    };
    // Byte by byte, "Zoe" comes before "ann", and both before "Éva".
    let (zoe, ann, mut eva) = (named("Zoe"), named("ann"), named("Éva"));
    // Only ASCII letters are the same in both cases, on both databases.
    eva.email.insert(0, 'É');
    for u in [&zoe, &ann, &eva] {
        put_user(&store, u).await;
    }
    let base = now();
    let at = |n| base + ms(n);
    let row = |u: &User, subject: &str, created, sent: Option<i64>, done: Option<i64>, last| {
        EnvelopeRow {
            sender_user_id: u.id,
            email_subject: subject.to_owned(),
            status: match (sent, done) {
                (None, _) => EnvelopeStatus::Created,
                (_, None) => EnvelopeStatus::Sent,
                _ => EnvelopeStatus::Completed,
            },
            created_at: at(created),
            sent_at: sent.map(at),
            completed_at: done.map(at),
            last_status_at: at(last),
            ..envelope(&t, at(created))
        }
    };
    let a = row(&ann, "b", 300, None, None, 300);
    let b = row(&zoe, "É", 200, Some(700), None, 700);
    let c = row(&eva, "B", 100, Some(600), Some(900), 900);
    let d = row(&ann, "a", 400, Some(500), Some(1_000), 1_000);
    for e in [&a, &b, &c, &d] {
        put_envelope(&store, e).await;
    }
    // An edit moves the draft in the order of `Modified` only.
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_versioned(t.account.id, &t.admin(), &a, 1, None, Some(at(800)))
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    for (order, up, down) in [
        (O::StatusChanged, [&a, &b, &c, &d], [&d, &c, &b, &a]),
        (O::Modified, [&b, &a, &c, &d], [&d, &c, &a, &b]),
        (O::Created, [&c, &b, &a, &d], [&d, &a, &b, &c]),
        // The draft has no such time and stays last.
        (O::Sent, [&d, &c, &b, &a], [&b, &c, &d, &a]),
        (O::Subject, [&c, &d, &a, &b], [&b, &a, &d, &c]),
    ] {
        for (descending, expected) in [(false, up), (true, down)] {
            let filter = EnvelopeFilter {
                order,
                descending,
                ..all()
            };
            let (got, total) = list_ids(&store, t.account.id, &t.admin(), &filter).await;
            assert_eq!(got, expected.map(|e| e.id), "{order:?} {descending}");
            assert_eq!(total, 4);
        }
    }
    // Equal values go by ID, and pages neither repeat nor lose one.
    let by_id = |list: &[&EnvelopeRow]| {
        let mut ids: Vec<_> = list.iter().map(|e| e.id).collect();
        ids.sort_by_key(ToString::to_string);
        ids
    };
    let completed = [vec![c.id, d.id], by_id(&[&a, &b])].concat();
    let status = [by_id(&[&c, &d]), vec![a.id, b.id]].concat();
    let sender = [vec![b.id], by_id(&[&a, &d]), vec![c.id]].concat();
    for (order, expected) in [
        (O::Completed, completed),
        (O::Status, status),
        (O::Sender, sender),
    ] {
        let mut got = Vec::new();
        for start in 0..4 {
            let filter = EnvelopeFilter {
                order,
                start,
                count: 1,
                ..all()
            };
            got.extend(list_ids(&store, t.account.id, &t.admin(), &filter).await.0);
        }
        assert_eq!(got, expected, "{order:?}");
    }

    let address = |u: &User, name: &str| S::Named {
        email: u.email.to_ascii_uppercase(),
        name: name.to_owned(),
    };
    for (senders, expected) in [
        (vec![S::User(ann.id)], vec![a.id, d.id]),
        (vec![address(&ann, "ann")], vec![a.id, d.id]),
        (vec![address(&eva, "Éva")], vec![c.id]),
        (vec![address(&ann, "Ann")], vec![]),
        (vec![address(&ann, "Zoe")], vec![]),
        (vec![S::User(UserId::new())], vec![]),
        (vec![S::User(zoe.id), address(&zoe, "Zoe")], vec![b.id]),
        (vec![S::User(zoe.id), address(&ann, "ann")], vec![]),
    ] {
        let filter = EnvelopeFilter { senders, ..all() };
        let n = expected.len() as u64;
        assert_eq!(
            list_ids(&store, t.account.id, &t.admin(), &filter).await,
            (expected, n),
            "{filter:?}"
        );
        // It never shows a viewer more than they may see.
        let (got, total) = list_ids(&store, t.account.id, &t.other(), &filter).await;
        assert_eq!((got.len(), total), (0, 0), "{filter:?}");
    }
}

async fn list_hides_bin_unless_named(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let base = now();
    let draft = envelope(&t, base + ms(100));
    let bin_draft = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        folder: Folder::RecycleBin,
        deleted_at: Some(base + ms(200)),
        ..envelope(&t, base + ms(200))
    };
    let bin_voided = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        status: EnvelopeStatus::Voided,
        folder: Folder::RecycleBin,
        voided_at: Some(base + ms(300)),
        voided_reason: Some("Deleted by sender".to_owned()),
        ..envelope(&t, base + ms(300))
    };
    for e in [&draft, &bin_draft, &bin_voided] {
        put_envelope(&store, e).await;
    }
    let bin = Some(vec![Folder::RecycleBin]);
    for (filter, expected) in [
        (all(), vec![draft.id]),
        (
            EnvelopeFilter {
                folders: bin.clone(),
                ..all()
            },
            vec![bin_draft.id, bin_voided.id],
        ),
        (
            EnvelopeFilter {
                folders: Some(vec![Folder::Draft, Folder::RecycleBin]),
                ..all()
            },
            vec![draft.id, bin_draft.id, bin_voided.id],
        ),
        // Named by ID, or by status, an envelope in the bin stays hidden.
        (
            EnvelopeFilter {
                ids: Some(vec![bin_draft.id, draft.id]),
                ..all()
            },
            vec![draft.id],
        ),
        (
            EnvelopeFilter {
                statuses: Some(vec![EnvelopeStatus::Voided]),
                ..all()
            },
            vec![],
        ),
        (
            EnvelopeFilter {
                ids: Some(vec![bin_draft.id]),
                folders: bin.clone(),
                ..all()
            },
            vec![bin_draft.id],
        ),
    ] {
        let total = expected.len() as u64;
        assert_eq!(
            list_ids(&store, t.account.id, &t.sender(), &filter).await,
            (expected, total),
            "{filter:?}"
        );
    }
}

async fn blob_ids_present_scoped(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let (a1, a2, b1) = (blob_meta(&a), blob_meta(&a), blob_meta(&b));
    let mut tx = store.begin().await.unwrap();
    for m in [&a1, &a2, &b1] {
        tx.insert_blob_meta(m).await.unwrap();
    }
    tx.commit().await.unwrap();

    let absent = BlobId::new();
    let mut tx = store.begin().await.unwrap();
    for (asked, expected) in [
        (
            vec![(a.id, a1.id), (a.id, a2.id), (a.id, absent)],
            vec![a1.id, a2.id],
        ),
        // A present ID of another account is not present for this one.
        (vec![(a.id, b1.id)], vec![]),
        (vec![(b.id, a1.id), (b.id, a2.id)], vec![]),
        (vec![(a.id, b1.id), (b.id, b1.id)], vec![b1.id]),
        (vec![], vec![]),
    ] {
        assert_eq!(
            tx.blob_ids_present(&asked).await.unwrap(),
            expected.into_iter().collect::<HashSet<_>>(),
            "{asked:?}"
        );
    }
    // More pairs than one statement checks.
    let many: Vec<_> = (0..1_000)
        .map(|_| (a.id, BlobId::new()))
        .chain([(b.id, a1.id), (a.id, a2.id)])
        .collect();
    assert_eq!(
        tx.blob_ids_present(&many).await.unwrap(),
        HashSet::from([a2.id])
    );
    tx.commit().await.unwrap();
}

async fn envelope_version_cas_once_concurrently(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let e = envelope(&t, now());
    put_envelope(&store, &e).await;
    let (a, v) = (t.account.id, t.sender());
    for version in 1..=5u64 {
        let gate = overlap_gate(&store);
        let tasks: Vec<_> = (0..2)
            .map(|n| {
                let (store, gate) = (store.clone(), gate.clone());
                let row = EnvelopeRow {
                    kind: crate::EnvelopeKind::Envelope,
                    email_subject: format!("version {version}, writer {n}"),
                    ..e.clone()
                };
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                    let won = tx
                        .update_envelope_if_version(a, &v, &row, version)
                        .await
                        .unwrap();
                    tx.commit().await.unwrap();
                    (won, row.email_subject)
                })
            })
            .collect();
        let mut winners = Vec::new();
        for task in tasks {
            let (won, subject) = timeout(RACE_WAIT, task).await.expect("deadlock").unwrap();
            if won {
                winners.push(subject);
            }
        }
        assert_eq!(winners.len(), 1, "version {version}: {winners:?}");
        let mut tx = store.begin().await.unwrap();
        let stored = tx
            .get_envelope(a, e.id, &v, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            (stored.version, &stored.email_subject),
            (version + 1, &winners[0])
        );
    }
}

/// Two edits of one custom field, each with the envelope's compare-and-set
/// in its transaction (spec §8.1): one commits, the other's set fails and
/// it rolls back, so the stored field is the winner's.
async fn custom_field_edits_cas_once_concurrently(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let e = envelope(&t, now());
    let field = custom_field(e.id, 1, "Field");
    let (a, v) = (t.account.id, t.sender());
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(a, &e).await.unwrap();
    assert!(
        tx.insert_custom_field(a, &v, e.id, &field, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    for version in 1..=5u64 {
        let gate = overlap_gate(&store);
        let tasks: Vec<_> = (0..2)
            .map(|n| {
                let (store, gate, row) = (store.clone(), gate.clone(), e.clone());
                let edit = CustomFieldRow {
                    value: format!("version {version}, writer {n}"),
                    ..field.clone()
                };
                tokio::spawn(async move {
                    let mut tx = store.begin().await.unwrap();
                    if let Some(gate) = gate {
                        gate.wait().await;
                    }
                    assert!(
                        tx.update_custom_field(a, &v, row.id, &edit, crate::EnvelopeKind::Envelope)
                            .await
                            .unwrap()
                    );
                    let won = tx
                        .update_envelope_if_version(a, &v, &row, version)
                        .await
                        .unwrap();
                    if won {
                        tx.commit().await.unwrap();
                    } else {
                        tx.rollback().await.unwrap();
                    }
                    (won, edit.value)
                })
            })
            .collect();
        let mut winners = Vec::new();
        for task in tasks {
            let (won, value) = timeout(RACE_WAIT, task).await.expect("deadlock").unwrap();
            if won {
                winners.push(value);
            }
        }
        assert_eq!(winners.len(), 1, "version {version}: {winners:?}");
        let mut tx = store.begin().await.unwrap();
        assert_eq!(
            tx.custom_fields(a, &v, e.id, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            [CustomFieldRow {
                value: winners[0].clone(),
                ..field.clone()
            }]
        );
        assert_eq!(
            tx.get_envelope(a, e.id, &v, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
                .unwrap()
                .version,
            version + 1
        );
        tx.commit().await.unwrap();
    }
}

async fn disclosure_upsert_and_scope(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let base = now();
    let row = |account: AccountId, lang: &str, company: &str, at: OffsetDateTime| DisclosureRow {
        account_id: account,
        lang: lang.to_owned(),
        fields: json!({ "companyName": company, "mustAgreeToEsign": "true" }),
        updated_at: at,
    };
    let a_en = row(a.id, "en", "A Co", base + ms(100));
    let a_de = row(a.id, "de", "A GmbH", base + ms(200));
    let b_en = row(b.id, "en", "B Co", base + ms(300));
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.get_disclosure(a.id, "en").await.unwrap(), None);
    for d in [&a_en, &a_de, &b_en] {
        tx.put_disclosure(d.account_id, d).await.unwrap();
    }
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_disclosure(a.id, "en").await.unwrap(),
        Some(a_en.clone())
    );
    assert_eq!(
        tx.get_disclosure(a.id, "de").await.unwrap(),
        Some(a_de.clone())
    );
    assert_eq!(
        tx.get_disclosure(b.id, "en").await.unwrap(),
        Some(b_en.clone())
    );
    // Each account has its own: B has no German one, A no French one.
    assert_eq!(tx.get_disclosure(b.id, "de").await.unwrap(), None);
    assert_eq!(tx.get_disclosure(a.id, "fr").await.unwrap(), None);
    // The upsert replaces A's English one, and only that.
    let a_en_again = row(a.id, "en", "A Company", base + ms(1_400));
    tx.put_disclosure(a.id, &a_en_again).await.unwrap();
    assert_eq!(
        tx.get_disclosure(a.id, "en").await.unwrap(),
        Some(a_en_again)
    );
    assert_eq!(tx.get_disclosure(a.id, "de").await.unwrap(), Some(a_de));
    assert_eq!(
        tx.get_disclosure(b.id, "en").await.unwrap(),
        Some(b_en.clone())
    );
    // A row of another account than the call's is refused.
    let result = tx
        .put_disclosure(a.id, &row(b.id, "en", "Taken over", base))
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    assert_eq!(tx.get_disclosure(b.id, "en").await.unwrap(), Some(b_en));
    tx.commit().await.unwrap();
}

/// The draft retention the purge cases use.
const RETENTION: Duration = Duration::from_secs(30 * DAY as u64);

/// `deleted_at` plus [`RETENTION`]: the first time the purge is due.
fn due(deleted_at: OffsetDateTime) -> OffsetDateTime {
    deleted_at + time::Duration::days(30)
}

/// [`children`], with the draft moved to the recycle bin at `deleted_at` by
/// its sender. Its `envelope` is the stored row (version 2).
async fn binned(store: &Arc<dyn Store>, name: &str, deleted_at: OffsetDateTime) -> Children {
    let mut c = children(store, name).await;
    let moved = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        folder: Folder::RecycleBin,
        deleted_at: Some(deleted_at),
        ..c.envelope.clone()
    };
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_envelope_if_version(c.team.account.id, &c.team.sender(), &moved, 1)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    c.envelope = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        version: 2,
        ..moved
    };
    c
}

/// Runs `purge_draft` with [`RETENTION`] in a transaction of its own.
async fn purge(
    store: &Arc<dyn Store>,
    account: AccountId,
    envelope: EnvelopeId,
    deleted_at: OffsetDateTime,
    now: OffsetDateTime,
) -> Purge {
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .purge_draft(account, envelope, deleted_at, RETENTION, now)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    result
}

async fn purge_needs_bin_draft_and_age(store: Arc<dyn Store>) {
    migrated(&store).await;
    // A millisecond fraction, which both drivers keep.
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let o = team(&store, "B").await;
    assert_eq!(
        purge(&store, a, e, d, due(d) - ms(1)).await,
        Purge::NotDue { deleted_at: d },
        "one millisecond early"
    );
    assert_eq!(
        purge(&store, o.account.id, e, d, due(d)).await,
        Purge::Gone,
        "another account's ID"
    );
    // The job of an earlier deletion, due for its own time: this deletion
    // is not due yet, and it is not that job's.
    let earlier = d - time::Duration::days(1);
    assert_eq!(
        purge(&store, a, e, earlier, due(earlier)).await,
        Purge::Gone,
        "an earlier deletion's job"
    );
    assert_children_unchanged(&store, &c).await;

    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Purged(vec![c.blob.clone()]),
        "exactly due"
    );
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_envelope(a, e, &v, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    tx.commit().await.unwrap();
    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Gone,
        "purged already"
    );

    // Anything but a draft in the bin with a deletion time is never purged,
    // however late.
    let late = due(d) + time::Duration::days(365);
    let t = &c.team;
    let kept = [
        envelope(t, now()),
        EnvelopeRow {
            kind: crate::EnvelopeKind::Envelope,
            deleted_at: Some(d),
            ..envelope(t, now())
        },
        EnvelopeRow {
            kind: crate::EnvelopeKind::Envelope,
            folder: Folder::RecycleBin,
            ..envelope(t, now())
        },
        EnvelopeRow {
            kind: crate::EnvelopeKind::Envelope,
            status: EnvelopeStatus::Voided,
            folder: Folder::RecycleBin,
            deleted_at: Some(d),
            voided_at: Some(d),
            voided_reason: Some("Deleted by sender".to_owned()),
            ..envelope(t, now())
        },
        EnvelopeRow {
            kind: crate::EnvelopeKind::Envelope,
            status: EnvelopeStatus::Completed,
            folder: Folder::RecycleBin,
            deleted_at: Some(d),
            completed_at: Some(d),
            ..envelope(t, now())
        },
    ];
    for x in &kept {
        put_envelope(&store, x).await;
        assert_eq!(purge(&store, a, x.id, d, late).await, Purge::Gone, "{x:?}");
        let mut tx = store.begin().await.unwrap();
        assert_eq!(
            tx.get_envelope(a, x.id, &v, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            Some(x.clone())
        );
        tx.commit().await.unwrap();
    }
}

async fn purge_removes_children_and_blob_rows(store: Arc<dyn Store>) {
    migrated(&store).await;
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    // A second document, recipient and field; and another envelope whose
    // document stays.
    let second_blob = blob_meta(&c.team.account);
    let other = envelope(&c.team, now());
    let other_blob = blob_meta(&c.team.account);
    let other_doc = document(other.id, 1, 1, &other_blob);
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&second_blob).await.unwrap();
    assert!(
        tx.insert_document(
            a,
            &v,
            e,
            &document(e, 2, 2, &second_blob),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert!(
        tx.insert_recipient(a, &v, e, &recipient(e, 2, 1), crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_custom_field(
            a,
            &v,
            e,
            &custom_field(e, 2, "Other"),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.insert_envelope(a, &other).await.unwrap();
    tx.insert_blob_meta(&other_blob).await.unwrap();
    assert!(
        tx.insert_document(a, &v, other.id, &other_doc, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    let settings = json!({"url": "https://hooks.example/"});
    assert!(tx.insert_event_notification(a, e, &settings).await.unwrap());
    tx.commit().await.unwrap();

    // The metas of both documents, by document ID.
    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Purged(vec![c.blob.clone(), second_blob.clone()])
    );
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_envelope(a, e, &v, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(tx.get_blob_meta(a, c.blob.id).await.unwrap(), None);
    assert_eq!(tx.get_blob_meta(a, second_blob.id).await.unwrap(), None);
    // The account's unused blob and the other envelope's stay.
    assert_eq!(
        tx.get_blob_meta(a, c.spare.id).await.unwrap(),
        Some(c.spare.clone())
    );
    assert_eq!(
        tx.get_blob_meta(a, other_blob.id).await.unwrap(),
        Some(other_blob.clone())
    );
    assert_eq!(
        tx.documents(a, &v, other.id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [other_doc]
    );
    // An envelope with the purged ID has no children: they went with it.
    let same_id = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        id: e,
        ..envelope(&c.team, now())
    };
    tx.insert_envelope(a, &same_id).await.unwrap();
    assert!(
        tx.recipients(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        tx.documents(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        tx.custom_fields(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(tx.get_event_notification(a, e).await.unwrap(), None);
    tx.rollback().await.unwrap();
}

async fn purge_keeps_audit_events(store: Arc<dyn Store>) {
    migrated(&store).await;
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let ev2 = system_event(a, e, Some(&c.event));
    let ev3 = system_event(a, e, Some(&ev2));
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.append_audit_event(a, &v, &ev2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.append_audit_event(a, &v, &ev3, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Purged(vec![c.blob.clone()])
    );
    let mut tx = store.begin().await.unwrap();
    // Without the envelope no read finds them...
    assert!(
        tx.audit_events(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    // ...but they are stored still: an envelope with the same ID in the
    // same account reads them back, unchanged and still a valid chain.
    let same_id = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        id: e,
        ..envelope(&c.team, now())
    };
    tx.insert_envelope(a, &same_id).await.unwrap();
    let events = tx
        .audit_events(a, &v, e, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    assert_eq!(events, [c.event.clone(), ev2, ev3]);
    let chain: Vec<_> = events.iter().map(|r| (r.record.clone(), r.hash)).collect();
    assert_eq!(verify_chain(&chain), Ok(()));
    tx.rollback().await.unwrap();
}

/// A restore that commits first makes the purge, due by then, find nothing
/// to do. The purge starts while the restore's transaction is open: on
/// SQLite its `BEGIN IMMEDIATE` waits for the restore's commit; on
/// PostgreSQL it waits on the envelope's row lock and then sees the restore.
async fn restore_races_purge(store: Arc<dyn Store>) {
    migrated(&store).await;
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let (a, v, e) = (c.team.account.id, c.team.sender(), c.envelope.id);
    let restored = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        folder: Folder::Draft,
        deleted_at: None,
        ..c.envelope.clone()
    };
    let (updated, wait) = oneshot::channel();
    let restore = {
        let (store, restored) = (store.clone(), restored.clone());
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let won = tx
                .update_envelope_if_version(a, &v, &restored, 2)
                .await
                .unwrap();
            updated.send(()).unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.commit().await.unwrap();
            won
        })
    };
    let purging = {
        let store = store.clone();
        tokio::spawn(async move {
            wait.await.unwrap();
            let mut tx = store.begin().await.unwrap();
            let result = tx.purge_draft(a, e, d, RETENTION, due(d)).await.unwrap();
            tx.commit().await.unwrap();
            result
        })
    };
    let restored_first = timeout(RACE_WAIT, restore).await.expect("restore deadlock");
    let purged = timeout(RACE_WAIT, purging).await.expect("purge deadlock");
    assert!(restored_first.unwrap(), "the restore's compare-and-set");
    assert_eq!(purged.unwrap(), Purge::Gone, "the restore committed first");
    // The draft is back, with every child and blob row.
    let back = Children {
        envelope: EnvelopeRow {
            kind: crate::EnvelopeKind::Envelope,
            version: 3,
            ..restored
        },
        ..c
    };
    assert_children_unchanged(&store, &back).await;
}

// ------------------------------------------- Plan 1.4b: pages, tabs, images

/// The account, the sender's view and the envelope of a case.
type Ids = (AccountId, Viewer, EnvelopeId);

fn ids(c: &Children) -> Ids {
    (c.team.account.id, c.team.sender(), c.envelope.id)
}

/// A4 in points: neither number is exact in binary.
const A4: (f64, f64) = (595.28, 841.89);
const LETTER: (f64, f64) = (612.0, 792.0);

/// The document's pages, of these sizes, each with a new `pageId`.
fn page_list(document: u32, sizes: &[(f64, f64)]) -> Vec<PageRow> {
    sizes
        .iter()
        .zip(1..)
        .map(|(&(width, height), page)| PageRow {
            document_id: document,
            page,
            page_id: PageId::new(),
            width,
            height,
            rotation: 0,
        })
        .collect()
}

fn page_ids(pages: &[PageRow]) -> Vec<PageId> {
    pages.iter().map(|p| p.page_id).collect()
}

fn bare_prep(document_id: u32) -> DocumentPrepRow {
    DocumentPrepRow {
        document_id,
        transform_pdf_fields: false,
        assign_tabs_to_recipient_id: None,
        working_blob_id: None,
        omitted_files: None,
        prepared_build: None,
        page_count: None,
    }
}

/// A cached page image's blob.
fn png_meta(a: &Account) -> BlobMeta {
    BlobMeta {
        content_type: "image/png".to_owned(),
        ..blob_meta(a)
    }
}

/// The image of `page` of `rendered`, 800 pixels wide, stored as `blob`.
fn image(
    e: EnvelopeId,
    document: u32,
    rendered: BlobId,
    page: u32,
    blob: &BlobMeta,
) -> PageImageRow {
    PageImageRow {
        envelope_id: e,
        document_id: document,
        rendered_blob_id: rendered,
        page,
        width: 800,
        height: 1132,
        blob_id: blob.id,
    }
}

/// A fixed tab of recipient 1 on `page` of `document`.
fn fixed_tab(e: EnvelopeId, kind: TabType, document: u32, page: u32) -> TabRow {
    TabRow {
        envelope_id: e,
        tab_id: TabId::new(),
        recipient_id: 1,
        tab_type: TabKind::Tab(kind),
        parent_tab_id: None,
        origin: TabOrigin::Fixed,
        document_id: Some(document),
        position: Some(TabPosition {
            page,
            x: 72,
            y: 144,
            width: 100,
            height: 20,
        }),
        label: "Label".to_owned(),
        value: String::new(),
        original_value: None,
        locked: None,
        required: Some(true),
        tab_order: None,
        props: TabProps::default(),
        seq: 0,
    }
}

/// A radio group of the recipient on `document`: no position of its own.
fn radio_group(e: EnvelopeId, recipient: u32, document: u32, name: &str) -> TabRow {
    TabRow {
        recipient_id: recipient,
        position: None,
        props: TabProps {
            group_name: name.to_owned(),
            ..TabProps::default()
        },
        ..fixed_tab(e, TabType::RadioGroup, document, 1)
    }
}

/// A radio of `group` on `page` of the group's document.
fn radio(group: &TabRow, page: u32, origin: TabOrigin) -> TabRow {
    TabRow {
        tab_id: TabId::new(),
        tab_type: TabKind::Radio,
        parent_tab_id: Some(group.tab_id),
        origin,
        position: Some(TabPosition {
            page,
            x: 10,
            y: 20,
            width: 12,
            height: 12,
        }),
        value: "Yes".to_owned(),
        props: TabProps::default(),
        ..group.clone()
    }
}

/// A tab placed from `source` on `page` of document 1.
fn anchored(source: &AnchorSourceRow, page: u32) -> TabRow {
    TabRow {
        recipient_id: source.recipient_id,
        origin: TabOrigin::Anchor {
            source_id: source.source_id,
        },
        ..fixed_tab(source.envelope_id, TabType::SignHere, 1, page)
    }
}

fn with_seq(t: &TabRow, seq: u64) -> TabRow {
    TabRow { seq, ..t.clone() }
}

fn anchor_spec(text: &str) -> AnchorSpec {
    AnchorSpec {
        text: text.to_owned(),
        x_offset: 0.5,
        y_offset: -1.25,
        units: Units::Points,
        ignore_if_not_present: false,
        case_sensitive: false,
        whole_word: true,
        allow_white_space: false,
        alignment: Alignment::Left,
        only_document: None,
    }
}

/// An anchor source of recipient 1 with a new ID.
fn source_row(
    e: EnvelopeId,
    group: Option<TabId>,
    kind: TabKind,
    state: SourceState,
) -> AnchorSourceRow {
    AnchorSourceRow {
        envelope_id: e,
        source_id: TabId::new(),
        recipient_id: 1,
        group_tab_id: group,
        tab_type: kind,
        anchor: anchor_spec("Sign here"),
        fields: SourceFields {
            width: Some(100),
            height: Some(20),
            label: "Label".to_owned(),
            value: String::new(),
            locked: None,
            required: Some(true),
            tab_order: None,
            props: TabProps::default(),
            meets_field: false,
        },
        state,
    }
}

fn sign_here() -> TabKind {
    TabKind::Tab(TabType::SignHere)
}

async fn put_tabs(store: &Arc<dyn Store>, (a, v, e): Ids, tabs: &[&TabRow]) {
    let mut tx = store.begin().await.unwrap();
    for t in tabs {
        assert!(
            tx.insert_tab(a, &v, e, t, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            "{t:?}"
        );
    }
    tx.commit().await.unwrap();
}

async fn put_sources(store: &Arc<dyn Store>, (a, v, e): Ids, sources: &[&AnchorSourceRow]) {
    let mut tx = store.begin().await.unwrap();
    for s in sources {
        assert!(
            tx.insert_anchor_source(a, &v, e, s, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            "{s:?}"
        );
    }
    tx.commit().await.unwrap();
}

async fn read_tabs(store: &Arc<dyn Store>, (a, v, e): Ids) -> Vec<TabRow> {
    let mut tx = store.begin().await.unwrap();
    let tabs = tx
        .tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &TabFilter::default(),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    tabs
}

async fn read_sources(store: &Arc<dyn Store>, (a, v, e): Ids) -> Vec<AnchorSourceRow> {
    let mut tx = store.begin().await.unwrap();
    let sources = tx
        .anchor_sources(a, &v, e, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    sources
}

async fn find_source(store: &Arc<dyn Store>, ids: Ids, source: TabId) -> Option<AnchorSourceRow> {
    read_sources(store, ids)
        .await
        .into_iter()
        .find(|s| s.source_id == source)
}

async fn state_of(store: &Arc<dyn Store>, ids: Ids, source: TabId) -> Option<SourceState> {
    find_source(store, ids, source).await.map(|s| s.state)
}

async fn read_pages(store: &Arc<dyn Store>, (a, v, e): Ids, document: u32) -> Vec<PageRow> {
    let mut tx = store.begin().await.unwrap();
    let pages = tx
        .pages(a, &v, e, document, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    pages
}

/// The 800-pixel image of `page` of `rendered`.
async fn read_image(
    store: &Arc<dyn Store>,
    (a, v, e): Ids,
    rendered: BlobId,
    page: u32,
) -> Option<PageImageRow> {
    let mut tx = store.begin().await.unwrap();
    let image = tx
        .page_image(a, &v, e, rendered, page, 800, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    image
}

async fn read_blob(store: &Arc<dyn Store>, a: AccountId, id: BlobId) -> Option<BlobMeta> {
    let mut tx = store.begin().await.unwrap();
    let meta = tx.get_blob_meta(a, id).await.unwrap();
    tx.commit().await.unwrap();
    meta
}

async fn read_document_preps(store: &Arc<dyn Store>, (a, v, e): Ids) -> Vec<DocumentPrepRow> {
    let mut tx = store.begin().await.unwrap();
    let preps = tx
        .document_preps(a, &v, e, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    preps
}

/// With `ready`, tells the other task that this one has run its
/// statements, and keeps its transaction open 100 ms longer.
async fn hold(ready: Option<oneshot::Sender<()>>) {
    if let Some(ready) = ready {
        ready.send(()).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Runs `first` and `second` on two connections: `second` starts once
/// `first` has run its statements, while `first`'s transaction is still
/// open (`first` gets the sender for [`hold`]). On SQLite `second`'s
/// `begin` waits for `first`'s commit; on PostgreSQL its statements meet
/// `first`'s row locks.
async fn overlapped<A, B>(
    first: impl FnOnce(oneshot::Sender<()>) -> A,
    second: B,
) -> (A::Output, B::Output)
where
    A: Future + Send + 'static,
    A::Output: Send + 'static,
    B: Future + Send + 'static,
    B::Output: Send + 'static,
{
    let (ready, wait) = oneshot::channel();
    let one = tokio::spawn(first(ready));
    let two = tokio::spawn(async move {
        wait.await.unwrap();
        second.await
    });
    let one = timeout(RACE_WAIT, one)
        .await
        .expect("first: deadlock")
        .unwrap();
    let two = timeout(RACE_WAIT, two)
        .await
        .expect("second: deadlock")
        .unwrap();
    (one, two)
}

/// Stores the image's blob and then the image, in a transaction of its
/// own that, as a read does, rolls back when the insert is refused.
async fn put_image(
    store: &Arc<dyn Store>,
    ids: Ids,
    image: &PageImageRow,
    blob: &BlobMeta,
) -> bool {
    insert_image(store.clone(), ids, image.clone(), blob.clone(), None).await
}

async fn insert_image(
    store: Arc<dyn Store>,
    (a, v, e): Ids,
    image: PageImageRow,
    blob: BlobMeta,
    ready: Option<oneshot::Sender<()>>,
) -> bool {
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&blob).await.unwrap();
    let stored = tx
        .insert_page_image_if_current(a, &v, e, &image, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    hold(ready).await;
    if stored {
        tx.commit().await.unwrap();
    } else {
        tx.rollback().await.unwrap();
    }
    stored
}

/// Gives document 1 the working copy `w`.
async fn set_working(store: &Arc<dyn Store>, (a, v, e): Ids, w: &BlobMeta) {
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(w).await.unwrap();
    let prep = DocumentPrepRow {
        working_blob_id: Some(w.id),
        ..bare_prep(1)
    };
    assert!(
        tx.set_document_prep(a, &v, e, &prep, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
}

/// A preparation of document 1 in Task 9c's order: it takes the cached
/// images and the working copy, then points the document at the working
/// copy `next`. Returns the metas it took.
async fn prepare(tx: &mut (dyn Tx + '_), (a, v, e): Ids, next: &BlobMeta) -> Vec<BlobMeta> {
    let taken = tx
        .take_derived_blobs(a, &v, e, 1, Derived::All, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    tx.insert_blob_meta(next).await.unwrap();
    let prep = DocumentPrepRow {
        working_blob_id: Some(next.id),
        ..bare_prep(1)
    };
    assert!(
        tx.set_document_prep(a, &v, e, &prep, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    taken
}

async fn prepare_in_tx(
    store: Arc<dyn Store>,
    ids: Ids,
    next: BlobMeta,
    ready: Option<oneshot::Sender<()>>,
) -> Vec<BlobMeta> {
    let mut tx = store.begin().await.unwrap();
    let taken = prepare(&mut *tx, ids, &next).await;
    hold(ready).await;
    tx.commit().await.unwrap();
    taken
}

/// A read's `insert_pages_if_none` of document 1, opened as `opened`.
async fn read_inserts_pages(
    store: Arc<dyn Store>,
    (a, v, e): Ids,
    opened: BlobId,
    pages: Vec<PageRow>,
    ready: Option<oneshot::Sender<()>>,
) -> InsertPages {
    let mut tx = store.begin().await.unwrap();
    let done = tx
        .insert_pages_if_none(a, &v, e, 1, opened, &pages, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    hold(ready).await;
    tx.commit().await.unwrap();
    done
}

async fn prep_rows_roundtrip(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let o = team(&store, "B").await;
    let (a, v, e) = ids(&c);
    let w = blob_meta(&c.team.account);
    let foreign = blob_meta(&o.account);
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&w).await.unwrap();
    tx.insert_blob_meta(&foreign).await.unwrap();
    // A new draft and document: nothing set.
    assert_eq!(
        tx.envelope_prep(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(EnvelopePrepRow::default())
    );
    assert_eq!(
        tx.document_preps(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [bare_prep(1)]
    );

    let env = EnvelopePrepRow {
        envelope_id_stamping: true,
        preparation_error: Some(("INVALID_REQUEST_PARAMETER".to_owned(), 1)),
        preparation_blocked: true,
        completion_budget: Some(100),
    };
    assert!(
        tx.set_envelope_prep(a, &v, e, &env, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.envelope_prep(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(env.clone())
    );
    let doc = DocumentPrepRow {
        document_id: 1,
        transform_pdf_fields: true,
        assign_tabs_to_recipient_id: Some(1),
        working_blob_id: Some(w.id),
        omitted_files: None,
        prepared_build: Some("build-1".to_owned()),
        page_count: Some(3),
    };
    assert!(
        tx.set_document_prep(a, &v, e, &doc, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.document_preps(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&doc)
    );
    // No such document; a working copy of another account.
    assert!(
        !tx.set_document_prep(a, &v, e, &bare_prep(9), crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    let foreign_copy = DocumentPrepRow {
        working_blob_id: Some(foreign.id),
        ..doc.clone()
    };
    assert!(
        !tx.set_document_prep(a, &v, e, &foreign_copy, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    // The document's own original is never its working copy.
    let own_original = DocumentPrepRow {
        working_blob_id: Some(c.blob.id),
        ..doc.clone()
    };
    assert!(
        !tx.set_document_prep(a, &v, e, &own_original, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.document_preps(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&doc)
    );

    // Another member and another account read nothing and change nothing.
    for (account, viewer) in [(a, c.team.other()), (o.account.id, o.admin())] {
        assert_eq!(
            tx.envelope_prep(account, &viewer, e, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            None
        );
        assert!(
            tx.document_preps(account, &viewer, e, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            !tx.set_envelope_prep(
                account,
                &viewer,
                e,
                &EnvelopePrepRow::default(),
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        assert!(
            !tx.set_document_prep(
                account,
                &viewer,
                e,
                &bare_prep(1),
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
    }
    assert_eq!(
        tx.envelope_prep(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(env)
    );

    // Cleared again; the admin reads them.
    assert!(
        tx.set_envelope_prep(
            a,
            &v,
            e,
            &EnvelopePrepRow::default(),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    let admin = c.team.admin();
    assert_eq!(
        tx.envelope_prep(a, &admin, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(EnvelopePrepRow::default())
    );
    assert_eq!(
        tx.document_preps(a, &admin, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [doc]
    );
    tx.commit().await.unwrap();
}

async fn pages_replace_and_cascade(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let (a, v, e) = ids(&c);
    let b2 = blob_meta(&c.team.account);
    let first = page_list(1, &[A4, LETTER]);
    let second = page_list(2, &[LETTER]);
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&b2).await.unwrap();
    assert!(
        tx.insert_document(
            a,
            &v,
            e,
            &document(e, 2, 2, &b2),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert!(
        tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        tx.keep_or_replace_pages(a, &v, e, 1, &first, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.keep_or_replace_pages(a, &v, e, 2, &second, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        first
    );
    // Other sizes replace the list.
    let changed = page_list(1, &[LETTER, A4, A4]);
    assert!(
        tx.keep_or_replace_pages(a, &v, e, 1, &changed, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        changed
    );
    // A list of the wrong shape; a document that is not there.
    let result = tx
        .keep_or_replace_pages(a, &v, e, 1, &[], crate::EnvelopeKind::Envelope)
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    let result = tx
        .keep_or_replace_pages(a, &v, e, 1, &second, crate::EnvelopeKind::Envelope)
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    assert!(
        !tx.keep_or_replace_pages(
            a,
            &v,
            e,
            9,
            &page_list(9, &[A4]),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert!(
        tx.pages(a, &v, e, 9, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        changed
    );

    // Pages go with their document.
    assert_eq!(
        tx.delete_document(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(vec![c.blob.clone()])
    );
    assert!(
        tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        tx.pages(a, &v, e, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        second
    );
    // A new document with the same ID has none.
    assert!(
        tx.insert_document(
            a,
            &v,
            e,
            &document(e, 1, 1, &c.spare),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert!(
        tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    tx.commit().await.unwrap();
}

async fn tabs_roundtrip_in_seq(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let (a, v, e) = ids(&c);
    let mut full = fixed_tab(e, TabType::Text, 1, 2);
    full.recipient_id = 2;
    full.position = Some(TabPosition {
        page: 2,
        x: -5,
        y: 9_000_000_000,
        width: 300,
        height: 40,
    });
    full.value = "A value".to_owned();
    full.locked = Some(false);
    full.required = Some(false);
    full.tab_order = Some(7);
    full.props = TabProps {
        name: "Name".to_owned(),
        tooltip: "Tip".to_owned(),
        font: Some("Arial".to_owned()),
        font_size: Some(FontSize::Size12),
        bold: Some(true),
        max_length: Some(40),
        ..TabProps::default()
    };
    let transformed = TabRow {
        origin: TabOrigin::Transform { document_id: 1 },
        ..fixed_tab(e, TabType::Checkbox, 1, 1)
    };
    let placed = TabRow {
        origin: TabOrigin::Anchor {
            source_id: TabId::new(),
        },
        ..fixed_tab(e, TabType::SignHere, 1, 1)
    };
    let group = radio_group(e, 1, 1, "Choice");
    let one = radio(&group, 3, TabOrigin::Fixed);
    let made = [full, transformed, placed, group, one];
    let stored: Vec<TabRow> = made.iter().zip(1..).map(|(t, n)| with_seq(t, n)).collect();

    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.insert_recipient(a, &v, e, &recipient(e, 2, 1), crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    for t in &made {
        // The row's own seq is not stored.
        assert!(
            tx.insert_tab(a, &v, e, &with_seq(t, 99), crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        );
    }
    assert_eq!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &TabFilter::default()
        )
        .await
        .unwrap(),
        stored
    );
    let filter = |recipient, document, pages| TabFilter {
        recipient,
        document,
        pages,
    };
    assert_eq!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &filter(Some(2), None, None)
        )
        .await
        .unwrap(),
        [stored[0].clone()]
    );
    assert_eq!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &filter(Some(1), Some(1), None)
        )
        .await
        .unwrap(),
        &stored[1..]
    );
    assert!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &filter(None, Some(2), None)
        )
        .await
        .unwrap()
        .is_empty()
    );
    // A tab on one of the pages, and a group with a radio on one.
    assert_eq!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &filter(None, None, Some(vec![3]))
        )
        .await
        .unwrap(),
        &stored[3..]
    );
    assert_eq!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &filter(None, None, Some(vec![1, 2]))
        )
        .await
        .unwrap(),
        &stored[..3]
    );
    assert!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &filter(None, None, Some(Vec::new()))
        )
        .await
        .unwrap()
        .is_empty()
    );
    assert_eq!(
        tx.find_radio_group(a, &v, e, 1, "Choice", 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(stored[3].clone())
    );
    tx.commit().await.unwrap();

    // A repeated tab ID is a conflict.
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .insert_tab(a, &v, e, &made[0], crate::EnvelopeKind::Envelope)
        .await;
    assert!(is_conflict(&result), "{result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    // Rows of the wrong shape are refused before any write.
    let unplaced = TabRow {
        position: None,
        ..fixed_tab(e, TabType::Text, 1, 1)
    };
    let placed_group = TabRow {
        position: made[0].position,
        ..radio_group(e, 1, 1, "Placed")
    };
    let parentless = TabRow {
        parent_tab_id: None,
        ..radio(&made[3], 1, TabOrigin::Fixed)
    };
    for bad in [&unplaced, &placed_group, &parentless] {
        let result = tx
            .insert_tab(a, &v, e, bad, crate::EnvelopeKind::Envelope)
            .await;
        assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    }
    // A radio of a group that is not a tab of the envelope stores nothing.
    let orphan = radio(&radio_group(e, 1, 1, "Elsewhere"), 1, TabOrigin::Fixed);
    assert!(
        !tx.insert_tab(a, &v, e, &orphan, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );

    // An update writes the fields; the seq and the origin stay.
    let moved = TabRow {
        position: Some(TabPosition {
            page: 1,
            x: 10,
            y: 20,
            width: 30,
            height: 40,
        }),
        label: "Other".to_owned(),
        value: "New".to_owned(),
        locked: Some(true),
        ..stored[0].clone()
    };
    assert!(
        tx.update_tab(a, &v, e, &moved, Detach::No, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    let kept = TabRow {
        value: "x".to_owned(),
        ..stored[2].clone()
    };
    assert!(
        tx.update_tab(a, &v, e, &kept, Detach::No, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        !tx.update_tab(
            a,
            &v,
            e,
            &fixed_tab(e, TabType::Text, 1, 1),
            Detach::No,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert!(
        tx.delete_tab(a, &v, e, stored[1].tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        !tx.delete_tab(a, &v, e, stored[1].tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &TabFilter::default()
        )
        .await
        .unwrap(),
        [moved, kept, stored[3].clone(), stored[4].clone()]
    );
    tx.commit().await.unwrap();
}

async fn tabs_filter_by_viewer(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let o = team(&store, "B").await;
    let (a, v, e) = ids(&c);
    let tab = fixed_tab(e, TabType::SignHere, 1, 1);
    let group = radio_group(e, 1, 1, "G");
    let source = source_row(e, None, sign_here(), SourceState::Pending);
    let pages = page_list(1, &[A4]);
    put_tabs(&store, (a, v, e), &[&tab, &group]).await;
    put_sources(&store, (a, v, e), &[&source]).await;
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.keep_or_replace_pages(a, &v, e, 1, &pages, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    let stored = vec![with_seq(&tab, 1), with_seq(&group, 2)];

    for viewer in [c.team.sender(), c.team.admin()] {
        let mut tx = store.begin().await.unwrap();
        assert_eq!(
            tx.tabs(
                a,
                &viewer,
                e,
                crate::EnvelopeKind::Envelope,
                &TabFilter::default()
            )
            .await
            .unwrap(),
            stored
        );
        assert_eq!(
            tx.find_radio_group(a, &viewer, e, 1, "G", 1, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            Some(stored[1].clone())
        );
        assert_eq!(
            tx.anchor_sources(a, &viewer, e, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            std::slice::from_ref(&source)
        );
        assert_eq!(
            tx.pages(a, &viewer, e, 1, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            pages
        );
        tx.commit().await.unwrap();
    }

    // Another member, another account's admin, and the sender under the
    // other account's ID: they read nothing and change nothing.
    let hidden = [
        (a, c.team.other()),
        (o.account.id, o.admin()),
        (o.account.id, c.team.sender()),
    ];
    for (account, viewer) in hidden {
        let mut tx = store.begin().await.unwrap();
        assert!(
            tx.tabs(
                account,
                &viewer,
                e,
                crate::EnvelopeKind::Envelope,
                &TabFilter::default()
            )
            .await
            .unwrap()
            .is_empty()
        );
        assert_eq!(
            tx.find_radio_group(
                account,
                &viewer,
                e,
                1,
                "G",
                1,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap(),
            None
        );
        assert!(
            tx.anchor_sources(account, &viewer, e, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            tx.pages(account, &viewer, e, 1, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            !tx.insert_tab(
                account,
                &viewer,
                e,
                &fixed_tab(e, TabType::Text, 1, 1),
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        let changed = TabRow {
            value: "changed".to_owned(),
            ..stored[0].clone()
        };
        assert!(
            !tx.update_tab(
                account,
                &viewer,
                e,
                &changed,
                Detach::No,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        assert!(
            !tx.delete_tab(
                account,
                &viewer,
                e,
                tab.tab_id,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        assert!(
            !tx.delete_tab(
                account,
                &viewer,
                e,
                group.tab_id,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        for placed in [Placed::Anchors, Placed::Transform(1), Placed::AllTransform] {
            assert_eq!(
                tx.delete_placed_tabs(account, &viewer, e, placed, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap(),
                0
            );
        }
        let new_source = source_row(e, None, sign_here(), SourceState::Pending);
        assert!(
            !tx.insert_anchor_source(
                account,
                &viewer,
                e,
                &new_source,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        assert!(
            !tx.update_anchor_source(
                account,
                &viewer,
                e,
                source.source_id,
                &source,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        assert!(
            !tx.set_anchor_source_state(
                account,
                &viewer,
                e,
                source.source_id,
                SourceState::Placed,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        assert!(
            !tx.delete_anchor_source(
                account,
                &viewer,
                e,
                source.source_id,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        let other_pages = page_list(1, &[LETTER]);
        assert!(
            !tx.keep_or_replace_pages(
                account,
                &viewer,
                e,
                1,
                &other_pages,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        assert_eq!(
            tx.insert_pages_if_none(
                account,
                &viewer,
                e,
                1,
                c.blob.id,
                &other_pages,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap(),
            InsertPages::BlobNotCurrent
        );
        assert_eq!(
            tx.delete_pages(account, &viewer, e, 1, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            0
        );
        tx.commit().await.unwrap();
    }

    assert_eq!(read_tabs(&store, (a, v, e)).await, stored);
    assert_eq!(read_sources(&store, (a, v, e)).await, [source]);
    assert_eq!(read_pages(&store, (a, v, e), 1).await, pages);
}

async fn tabs_cascade_with_recipient(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let (a, v, e) = ids(&c);
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.insert_recipient(a, &v, e, &recipient(e, 2, 1), crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    let mine = fixed_tab(e, TabType::SignHere, 1, 1);
    let theirs = TabRow {
        recipient_id: 2,
        ..fixed_tab(e, TabType::Text, 1, 1)
    };
    let group = radio_group(e, 2, 1, "G");
    let one = radio(&group, 1, TabOrigin::Fixed);
    let my_source = source_row(e, None, sign_here(), SourceState::Pending);
    let their_source = AnchorSourceRow {
        recipient_id: 2,
        ..source_row(e, None, sign_here(), SourceState::Pending)
    };
    put_tabs(&store, (a, v, e), &[&mine, &theirs, &group, &one]).await;
    put_sources(&store, (a, v, e), &[&my_source, &their_source]).await;

    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.delete_recipient(a, &v, e, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(read_tabs(&store, (a, v, e)).await, [with_seq(&mine, 1)]);
    assert_eq!(read_sources(&store, (a, v, e)).await, [my_source]);
}

async fn fixed_tabs_cascade_with_document(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let (a, v, e) = ids(&c);
    let b2 = blob_meta(&c.team.account);
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&b2).await.unwrap();
    assert!(
        tx.insert_document(
            a,
            &v,
            e,
            &document(e, 2, 2, &b2),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    let kept = fixed_tab(e, TabType::SignHere, 1, 1);
    let gone = fixed_tab(e, TabType::SignHere, 2, 1);
    let transformed = TabRow {
        origin: TabOrigin::Transform { document_id: 2 },
        ..fixed_tab(e, TabType::Text, 2, 1)
    };
    let group = radio_group(e, 1, 2, "G");
    let one = radio(&group, 1, TabOrigin::Fixed);
    put_tabs(
        &store,
        (a, v, e),
        &[&kept, &gone, &transformed, &group, &one],
    )
    .await;

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.delete_document(a, &v, e, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(vec![b2])
    );
    tx.commit().await.unwrap();
    assert_eq!(read_tabs(&store, (a, v, e)).await, [with_seq(&kept, 1)]);
}

async fn radio_children_cascade_with_group(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let (a, v, e) = ids(&c);
    let other = fixed_tab(e, TabType::SignHere, 1, 1);
    let group = radio_group(e, 1, 1, "G");
    let (r1, r2) = (
        radio(&group, 1, TabOrigin::Fixed),
        radio(&group, 2, TabOrigin::Fixed),
    );
    put_tabs(&store, (a, v, e), &[&other, &group, &r1, &r2]).await;
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.delete_tab(a, &v, e, group.tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(read_tabs(&store, (a, v, e)).await, [with_seq(&other, 1)]);

    // A group whose radios are deleted one by one goes with its last one.
    // `seq` is one more than the highest left: 2, 3 and 4 again.
    let g2 = radio_group(e, 1, 1, "H");
    let (r3, r4) = (
        radio(&g2, 1, TabOrigin::Fixed),
        radio(&g2, 2, TabOrigin::Fixed),
    );
    put_tabs(&store, (a, v, e), &[&g2, &r3, &r4]).await;
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.delete_tab(a, &v, e, r3.tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        read_tabs(&store, (a, v, e)).await,
        [with_seq(&other, 1), with_seq(&g2, 2), with_seq(&r4, 4)]
    );
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.delete_tab(a, &v, e, r4.tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(read_tabs(&store, (a, v, e)).await, [with_seq(&other, 1)]);
}

async fn delete_placed_anchors_and_transform(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let (a, v, e) = ids(&c);
    let b2 = blob_meta(&c.team.account);
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&b2).await.unwrap();
    assert!(
        tx.insert_document(
            a,
            &v,
            e,
            &document(e, 2, 2, &b2),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    let fixed = fixed_tab(e, TabType::SignHere, 1, 1);
    let source = source_row(e, None, sign_here(), SourceState::Placed);
    let placed = anchored(&source, 1);
    let t1 = TabRow {
        origin: TabOrigin::Transform { document_id: 1 },
        ..fixed_tab(e, TabType::Text, 1, 1)
    };
    let t2 = TabRow {
        origin: TabOrigin::Transform { document_id: 2 },
        ..fixed_tab(e, TabType::Text, 2, 1)
    };
    put_sources(&store, (a, v, e), &[&source]).await;
    put_tabs(&store, (a, v, e), &[&fixed, &placed, &t1, &t2]).await;
    let (fixed, placed, t2) = (with_seq(&fixed, 1), with_seq(&placed, 2), with_seq(&t2, 4));

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.delete_placed_tabs(
            a,
            &v,
            e,
            Placed::Transform(1),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &TabFilter::default()
        )
        .await
        .unwrap(),
        [fixed.clone(), placed.clone(), t2]
    );
    assert_eq!(
        tx.delete_placed_tabs(
            a,
            &v,
            e,
            Placed::AllTransform,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        1
    );
    assert_eq!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &TabFilter::default()
        )
        .await
        .unwrap(),
        [fixed.clone(), placed]
    );
    assert_eq!(
        tx.anchor_sources(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&source)
    );
    assert_eq!(
        tx.delete_placed_tabs(a, &v, e, Placed::Anchors, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &TabFilter::default()
        )
        .await
        .unwrap(),
        [fixed]
    );
    assert_eq!(
        tx.anchor_sources(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [AnchorSourceRow {
            state: SourceState::Pending,
            ..source
        }]
    );
    assert_eq!(
        tx.delete_placed_tabs(a, &v, e, Placed::Anchors, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        0
    );
    tx.commit().await.unwrap();
}

async fn anchored_radio_group_lifecycle(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let b2 = blob_meta(&c.team.account);
    let mut tx = store.begin().await.unwrap();
    tx.insert_blob_meta(&b2).await.unwrap();
    assert!(
        tx.insert_document(
            a,
            &v,
            e,
            &document(e, 2, 2, &b2),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();

    // A group with two anchored radios, placed.
    let group = radio_group(e, 1, 1, "G");
    let s1 = source_row(e, Some(group.tab_id), TabKind::Radio, SourceState::Placed);
    let s2 = source_row(e, Some(group.tab_id), TabKind::Radio, SourceState::Placed);
    let placed = |s: &AnchorSourceRow| {
        radio(
            &group,
            1,
            TabOrigin::Anchor {
                source_id: s.source_id,
            },
        )
    };
    put_tabs(&store, ids, &[&group]).await;
    put_sources(&store, ids, &[&s1, &s2]).await;
    put_tabs(&store, ids, &[&placed(&s1), &placed(&s2)]).await;

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.delete_placed_tabs(a, &v, e, Placed::Anchors, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        2
    );
    tx.commit().await.unwrap();
    assert_eq!(read_tabs(&store, ids).await, [with_seq(&group, 1)]);
    assert_eq!(
        state_of(&store, ids, s1.source_id).await,
        Some(SourceState::Pending)
    );
    assert_eq!(
        state_of(&store, ids, s2.source_id).await,
        Some(SourceState::Pending)
    );

    // Placed again; the caller then deletes both radios. The group goes
    // once no source of it is pending or placed (its sources with it).
    let (r3, r4) = (placed(&s1), placed(&s2));
    let mut tx = store.begin().await.unwrap();
    for s in [&s1, &s2] {
        assert!(
            tx.set_anchor_source_state(
                a,
                &v,
                e,
                s.source_id,
                SourceState::Placed,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
    }
    assert!(
        tx.insert_tab(a, &v, e, &r3, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_tab(a, &v, e, &r4, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.delete_tab(a, &v, e, r3.tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        state_of(&store, ids, s1.source_id).await,
        Some(SourceState::Deleted)
    );
    assert_eq!(
        state_of(&store, ids, s2.source_id).await,
        Some(SourceState::Placed)
    );
    // Seq 2 and 3 again: the radios that had them are gone.
    assert_eq!(
        read_tabs(&store, ids).await,
        [with_seq(&group, 1), with_seq(&r4, 3)]
    );
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.delete_tab(a, &v, e, r4.tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert!(read_tabs(&store, ids).await.is_empty());
    assert!(read_sources(&store, ids).await.is_empty());

    // Another such group, on document 2: deleting the document takes the
    // group, its radios and their sources.
    let g2 = radio_group(e, 1, 2, "H");
    let s3 = source_row(e, Some(g2.tab_id), TabKind::Radio, SourceState::Placed);
    let r5 = radio(
        &g2,
        1,
        TabOrigin::Anchor {
            source_id: s3.source_id,
        },
    );
    put_tabs(&store, ids, &[&g2]).await;
    put_sources(&store, ids, &[&s3]).await;
    put_tabs(&store, ids, &[&r5]).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.delete_document(a, &v, e, 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(vec![b2])
    );
    tx.commit().await.unwrap();
    assert!(read_tabs(&store, ids).await.is_empty());
    assert!(read_sources(&store, ids).await.is_empty());

    // A group named `G` is not found as `g`, nor on another document or
    // for another recipient.
    let g3 = radio_group(e, 1, 1, "G");
    put_tabs(&store, ids, &[&g3]).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.find_radio_group(a, &v, e, 1, "g", 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.find_radio_group(a, &v, e, 1, "G", 2, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.find_radio_group(a, &v, e, 2, "G", 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        tx.find_radio_group(a, &v, e, 1, "G", 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .map(|t| t.tab_id),
        Some(g3.tab_id)
    );
    tx.commit().await.unwrap();
}

/// `delete_pages` after the document row's `UPDATE` leaves no page row; a
/// read's `insert_pages_if_none` for the old blob racing it, in both
/// orders, leaves none either.
async fn pages_deleted_after_document_update(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.insert_pages_if_none(
            a,
            &v,
            e,
            1,
            c.blob.id,
            &page_list(1, &[A4]),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        InsertPages::Inserted
    );
    tx.commit().await.unwrap();
    let mut current = blob_meta(&c.team.account);
    let mut tx = store.begin().await.unwrap();
    prepare(&mut *tx, ids, &current).await;
    assert_eq!(
        tx.delete_pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        1
    );
    tx.commit().await.unwrap();
    assert!(read_pages(&store, ids, 1).await.is_empty());

    for update_first in [true, false] {
        let old = current.id;
        let next = blob_meta(&c.team.account);
        let update = |ready: Option<oneshot::Sender<()>>| {
            let (store, next) = (store.clone(), next.clone());
            async move {
                let mut tx = store.begin().await.unwrap();
                prepare(&mut *tx, ids, &next).await;
                let deleted = tx
                    .delete_pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap();
                hold(ready).await;
                tx.commit().await.unwrap();
                deleted
            }
        };
        let read = |ready| read_inserts_pages(store.clone(), ids, old, page_list(1, &[A4]), ready);
        let (deleted, inserted) = if update_first {
            overlapped(|r| update(Some(r)), read(None)).await
        } else {
            let (inserted, deleted) = overlapped(|r| read(Some(r)), update(None)).await;
            (deleted, inserted)
        };
        assert!(
            read_pages(&store, ids, 1).await.is_empty(),
            "update first: {update_first}"
        );
        if update_first {
            assert_eq!(inserted, InsertPages::BlobNotCurrent);
            assert_eq!(deleted, 0);
        } else {
            assert_eq!(inserted, InsertPages::Inserted);
            assert_eq!(deleted, 1);
        }
        current = next;
    }
}

async fn rendered_blob_delete_refused_while_images(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let png = png_meta(&c.team.account);
    assert!(put_image(&store, ids, &image(e, 1, c.blob.id, 1, &png), &png).await);
    // Replacing the document deletes its original's `blob` row, which an
    // image still names: the database refuses.
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .replace_document(
            a,
            &v,
            e,
            &document(e, 1, 1, &c.spare),
            crate::EnvelopeKind::Envelope,
        )
        .await;
    // The foreign key of `page_image.rendered_blob_id`, which the store
    // maps to a `Db` error ("FOREIGN KEY constraint failed" on SQLite,
    // "violates foreign key constraint" on PostgreSQL).
    assert!(
        matches!(&result, Err(StoreError::Db(m)) if m.to_lowercase().contains("foreign key")),
        "{result:?}"
    );
    tx.rollback().await.unwrap();
    assert_eq!(read_blob(&store, a, c.blob.id).await, Some(c.blob.clone()));

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.take_derived_blobs(a, &v, e, 1, Derived::Images, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        std::slice::from_ref(&png)
    );
    assert_eq!(
        tx.replace_document(
            a,
            &v,
            e,
            &document(e, 1, 1, &c.spare),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        Some(vec![c.blob.clone()])
    );
    tx.commit().await.unwrap();
    assert_eq!(read_blob(&store, a, c.blob.id).await, None);
    assert_eq!(read_blob(&store, a, png.id).await, None);
}

async fn anchor_sources_state(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let group = radio_group(e, 1, 1, "G");
    let plain = source_row(e, None, sign_here(), SourceState::Pending);
    let of_group = AnchorSourceRow {
        anchor: AnchorSpec {
            only_document: Some(1),
            units: Units::Mms,
            alignment: Alignment::Right,
            ..anchor_spec("Choose")
        },
        fields: SourceFields {
            value: "Yes".to_owned(),
            locked: Some(true),
            tab_order: Some(3),
            ..plain.fields.clone()
        },
        ..source_row(e, Some(group.tab_id), TabKind::Radio, SourceState::Absent)
    };
    put_tabs(&store, ids, &[&group]).await;
    put_sources(&store, ids, &[&plain, &of_group]).await;
    let mut both = vec![plain.clone(), of_group.clone()];
    both.sort_by_key(|s| s.source_id);
    assert_eq!(read_sources(&store, ids).await, both);

    // A repeated source ID is a conflict.
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .insert_anchor_source(a, &v, e, &plain, crate::EnvelopeKind::Envelope)
        .await;
    assert!(is_conflict(&result), "{result:?}");
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    // A source of a group that is not a tab of the envelope stores nothing.
    let orphan = source_row(e, Some(TabId::new()), TabKind::Radio, SourceState::Pending);
    assert!(
        !tx.insert_anchor_source(a, &v, e, &orphan, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    for state in [
        SourceState::Placed,
        SourceState::Absent,
        SourceState::Pending,
        SourceState::Placed,
        SourceState::Deleted,
    ] {
        assert!(
            tx.set_anchor_source_state(
                a,
                &v,
                e,
                plain.source_id,
                state,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        let read = tx
            .anchor_sources(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap();
        let found = read.iter().find(|s| s.source_id == plain.source_id);
        assert_eq!(found.map(|s| s.state), Some(state));
    }
    // A deleted source stays deleted.
    assert!(
        !tx.set_anchor_source_state(
            a,
            &v,
            e,
            plain.source_id,
            SourceState::Pending,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert!(
        !tx.set_anchor_source_state(
            a,
            &v,
            e,
            TabId::new(),
            SourceState::Placed,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        state_of(&store, ids, plain.source_id).await,
        Some(SourceState::Deleted)
    );
    assert_eq!(
        find_source(&store, ids, of_group.source_id).await,
        Some(of_group)
    );
}

async fn derived_blobs_taken_in_order(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let w = blob_meta(&c.team.account);
    set_working(&store, ids, &w).await;
    let (p1, p2) = (png_meta(&c.team.account), png_meta(&c.team.account));
    assert!(put_image(&store, ids, &image(e, 1, w.id, 2, &p2), &p2).await);
    assert!(put_image(&store, ids, &image(e, 1, w.id, 1, &p1), &p1).await);

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.take_derived_blobs(a, &v, e, 1, Derived::All, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [p1.clone(), p2.clone(), w.clone()]
    );
    assert!(
        tx.take_derived_blobs(a, &v, e, 1, Derived::All, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    tx.commit().await.unwrap();
    assert_eq!(read_image(&store, ids, w.id, 1).await, None);
    assert_eq!(read_image(&store, ids, w.id, 2).await, None);
    for gone in [&p1, &p2, &w] {
        assert_eq!(read_blob(&store, a, gone.id).await, None);
    }
    assert_eq!(read_blob(&store, a, c.blob.id).await, Some(c.blob.clone()));
    assert_eq!(read_document_preps(&store, ids).await, [bare_prep(1)]);
}

async fn page_image_insert_only_for_current_blob(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let e = c.envelope.id;
    let w = blob_meta(&c.team.account);
    set_working(&store, ids, &w).await;
    let (p1, p2, p3) = (
        png_meta(&c.team.account),
        png_meta(&c.team.account),
        png_meta(&c.team.account),
    );
    assert!(!put_image(&store, ids, &image(e, 1, c.blob.id, 1, &p1), &p1).await);
    assert_eq!(read_image(&store, ids, c.blob.id, 1).await, None);
    assert_eq!(read_blob(&store, ids.0, p1.id).await, None);
    let current = image(e, 1, w.id, 1, &p2);
    assert!(put_image(&store, ids, &current, &p2).await);
    assert_eq!(read_image(&store, ids, w.id, 1).await, Some(current));
    // A document that is not there.
    assert!(!put_image(&store, ids, &image(e, 9, w.id, 2, &p3), &p3).await);
    // The image's blob is never the document's original or working copy.
    let (a, v, _) = ids;
    let mut tx = store.begin().await.unwrap();
    for own in [&c.blob, &w] {
        let row = image(e, 1, w.id, 3, own);
        assert!(
            !tx.insert_page_image_if_current(a, &v, e, &row, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        );
    }
    tx.rollback().await.unwrap();
    assert_eq!(read_image(&store, ids, w.id, 3).await, None);
}

async fn page_image_insert_once(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let e = c.envelope.id;
    let (p1, p2) = (png_meta(&c.team.account), png_meta(&c.team.account));
    let first = image(e, 1, c.blob.id, 1, &p1);
    assert!(put_image(&store, ids, &first, &p1).await);
    assert!(!put_image(&store, ids, &image(e, 1, c.blob.id, 1, &p2), &p2).await);
    assert_eq!(read_image(&store, ids, c.blob.id, 1).await, Some(first));
    assert_eq!(read_blob(&store, ids.0, p2.id).await, None);

    // Two at once, for page 2: one is stored.
    let gate = overlap_gate(&store);
    let tasks: Vec<_> = (0..2)
        .map(|_| {
            let (store, gate) = (store.clone(), gate.clone());
            let png = png_meta(&c.team.account);
            let row = image(e, 1, c.blob.id, 2, &png);
            tokio::spawn(async move {
                let (a, v, e) = ids;
                let mut tx = store.begin().await.unwrap();
                tx.insert_blob_meta(&png).await.unwrap();
                if let Some(gate) = gate {
                    gate.wait().await;
                }
                let stored = tx
                    .insert_page_image_if_current(a, &v, e, &row, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap();
                if stored {
                    tx.commit().await.unwrap();
                } else {
                    tx.rollback().await.unwrap();
                }
                (stored, row)
            })
        })
        .collect();
    let mut stored = Vec::new();
    for task in tasks {
        let (won, row) = timeout(RACE_WAIT, task).await.expect("deadlock").unwrap();
        if won {
            stored.push(row);
        }
    }
    assert_eq!(stored.len(), 1, "{stored:?}");
    assert_eq!(
        read_image(&store, ids, c.blob.id, 2).await,
        Some(stored[0].clone())
    );
}

async fn page_image_rows_filter_by_viewer(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let o = team(&store, "B").await;
    let ids = ids(&c);
    let (a, _, e) = ids;
    let png = png_meta(&c.team.account);
    let stored = image(e, 1, c.blob.id, 1, &png);
    assert!(put_image(&store, ids, &stored, &png).await);
    for viewer in [c.team.sender(), c.team.admin()] {
        let mut tx = store.begin().await.unwrap();
        assert_eq!(
            tx.page_image(
                a,
                &viewer,
                e,
                c.blob.id,
                1,
                800,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap(),
            Some(stored.clone())
        );
        tx.commit().await.unwrap();
    }
    let hidden = [
        (a, c.team.other()),
        (o.account.id, o.admin()),
        (o.account.id, c.team.sender()),
    ];
    for (account, viewer) in hidden {
        let mut tx = store.begin().await.unwrap();
        assert_eq!(
            tx.page_image(
                account,
                &viewer,
                e,
                c.blob.id,
                1,
                800,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap(),
            None
        );
        let other = png_meta(&c.team.account);
        tx.insert_blob_meta(&other).await.unwrap();
        assert!(
            !tx.insert_page_image_if_current(
                account,
                &viewer,
                e,
                &image(e, 1, c.blob.id, 2, &other),
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        assert!(
            tx.take_derived_blobs(
                account,
                &viewer,
                e,
                1,
                Derived::All,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
            .is_empty()
        );
        tx.rollback().await.unwrap();
    }
    assert_eq!(read_image(&store, ids, c.blob.id, 1).await, Some(stored));
    assert_eq!(read_image(&store, ids, c.blob.id, 2).await, None);
    assert_eq!(read_blob(&store, a, png.id).await, Some(png));
}

/// A preparation and a tab insert, each with the envelope's
/// compare-and-set at the same version in its transaction: exactly one
/// commits, and only its change is stored.
async fn preparation_cas_races_tab_change(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let gate = overlap_gate(&store);
    let tab = fixed_tab(e, TabType::SignHere, 1, 1);
    let prepared = DocumentPrepRow {
        omitted_files: None,
        prepared_build: Some("build-1".to_owned()),
        page_count: Some(1),
        ..bare_prep(1)
    };
    let stamped = EnvelopePrepRow {
        envelope_id_stamping: true,
        ..EnvelopePrepRow::default()
    };
    let preparation = {
        let (store, gate, row) = (store.clone(), gate.clone(), c.envelope.clone());
        let (prepared, stamped) = (prepared.clone(), stamped.clone());
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            if let Some(gate) = gate {
                gate.wait().await;
            }
            assert!(
                tx.set_document_prep(a, &v, e, &prepared, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap()
            );
            assert!(
                tx.set_envelope_prep(a, &v, e, &stamped, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap()
            );
            let won = tx.update_envelope_if_version(a, &v, &row, 1).await.unwrap();
            if won {
                tx.commit().await.unwrap();
            } else {
                tx.rollback().await.unwrap();
            }
            won
        })
    };
    let tab_change = {
        let (store, gate, row, tab) =
            (store.clone(), gate.clone(), c.envelope.clone(), tab.clone());
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            if let Some(gate) = gate {
                gate.wait().await;
            }
            assert!(
                tx.insert_tab(a, &v, e, &tab, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap()
            );
            let won = tx.update_envelope_if_version(a, &v, &row, 1).await.unwrap();
            if won {
                tx.commit().await.unwrap();
            } else {
                tx.rollback().await.unwrap();
            }
            won
        })
    };
    let prep_won = timeout(RACE_WAIT, preparation)
        .await
        .expect("deadlock")
        .unwrap();
    let tab_won = timeout(RACE_WAIT, tab_change)
        .await
        .expect("deadlock")
        .unwrap();
    assert!(prep_won != tab_won, "preparation {prep_won}, tab {tab_won}");

    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.get_envelope(a, e, &v, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .unwrap()
            .version,
        2
    );
    let (doc, env, tabs) = if prep_won {
        (prepared, stamped, Vec::new())
    } else {
        (
            bare_prep(1),
            EnvelopePrepRow::default(),
            vec![with_seq(&tab, 1)],
        )
    };
    assert_eq!(
        tx.document_preps(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [doc]
    );
    assert_eq!(
        tx.envelope_prep(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        Some(env)
    );
    assert_eq!(
        tx.tabs(
            a,
            &v,
            e,
            crate::EnvelopeKind::Envelope,
            &TabFilter::default()
        )
        .await
        .unwrap(),
        tabs
    );
    tx.commit().await.unwrap();
}

async fn purge_takes_derived_blobs(store: Arc<dyn Store>) {
    migrated(&store).await;
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let ids = ids(&c);
    let (a, _, e) = ids;
    let w = blob_meta(&c.team.account);
    set_working(&store, ids, &w).await;
    let (p1, p2) = (png_meta(&c.team.account), png_meta(&c.team.account));
    assert!(put_image(&store, ids, &image(e, 1, w.id, 2, &p2), &p2).await);
    assert!(put_image(&store, ids, &image(e, 1, w.id, 1, &p1), &p1).await);
    // The document's original, then its working copy, then its images.
    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Purged(vec![c.blob.clone(), w.clone(), p1.clone(), p2.clone()])
    );
    for gone in [&c.blob, &w, &p1, &p2] {
        assert_eq!(read_blob(&store, a, gone.id).await, None);
    }
    assert_eq!(
        read_blob(&store, a, c.spare.id).await,
        Some(c.spare.clone())
    );
}

async fn pages_inserted_once(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let first = page_list(1, &[A4, LETTER]);
    let second = page_list(1, &[A4, LETTER]);
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.insert_pages_if_none(
            a,
            &v,
            e,
            1,
            c.blob.id,
            &first,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        InsertPages::Inserted
    );
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.insert_pages_if_none(
            a,
            &v,
            e,
            1,
            c.blob.id,
            &second,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        InsertPages::ListExists
    );
    tx.commit().await.unwrap();
    let stored = read_pages(&store, ids, 1).await;
    assert_eq!(stored, first);
    assert_eq!(page_ids(&stored), page_ids(&first));
    // The envelope (its version included) and its audit rows are unchanged.
    assert_children_unchanged(&store, &c).await;
}

async fn pages_insert_for_old_blob_is_refused(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let pages = page_list(1, &[A4]);
    // Replaced after the open.
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.replace_document(
            a,
            &v,
            e,
            &document(e, 1, 1, &c.spare),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        Some(vec![c.blob.clone()])
    );
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.insert_pages_if_none(
            a,
            &v,
            e,
            1,
            c.blob.id,
            &pages,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        InsertPages::BlobNotCurrent
    );
    tx.commit().await.unwrap();
    assert!(read_pages(&store, ids, 1).await.is_empty());

    // Given a working copy after the open.
    let w = blob_meta(&c.team.account);
    set_working(&store, ids, &w).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.insert_pages_if_none(
            a,
            &v,
            e,
            1,
            c.spare.id,
            &pages,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        InsertPages::BlobNotCurrent
    );
    assert!(
        tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    // A document that is not there.
    assert_eq!(
        tx.insert_pages_if_none(
            a,
            &v,
            e,
            9,
            w.id,
            &page_list(9, &[A4]),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        InsertPages::BlobNotCurrent
    );
    // The current blob's list is stored.
    assert_eq!(
        tx.insert_pages_if_none(a, &v, e, 1, w.id, &pages, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        InsertPages::Inserted
    );
    assert_eq!(
        tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        pages
    );
    tx.commit().await.unwrap();
}

/// One connection replaces document 1's blob (and then deletes its pages,
/// as `keep_or_replace_pages` callers do) while the other's
/// `insert_pages_if_none` for the old blob runs: in both orders no page
/// row of the old blob remains.
async fn pages_insert_races_document_change(store: Arc<dyn Store>) {
    migrated(&store).await;
    for change_first in [true, false] {
        let c = children(&store, "A").await;
        let ids = ids(&c);
        let (a, v, e) = ids;
        let old = c.blob.clone();
        let change = |ready: Option<oneshot::Sender<()>>| {
            let (store, spare, old) = (store.clone(), c.spare.clone(), old.clone());
            async move {
                let mut tx = store.begin().await.unwrap();
                assert_eq!(
                    tx.replace_document(
                        a,
                        &v,
                        e,
                        &document(e, 1, 1, &spare),
                        crate::EnvelopeKind::Envelope
                    )
                    .await
                    .unwrap(),
                    Some(vec![old])
                );
                let deleted = tx
                    .delete_pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap();
                hold(ready).await;
                tx.commit().await.unwrap();
                deleted
            }
        };
        let read =
            |ready| read_inserts_pages(store.clone(), ids, old.id, page_list(1, &[A4]), ready);
        let (inserted, deleted) = if change_first {
            let (deleted, inserted) = overlapped(|r| change(Some(r)), read(None)).await;
            (inserted, deleted)
        } else {
            overlapped(|r| read(Some(r)), change(None)).await
        };
        assert!(
            read_pages(&store, ids, 1).await.is_empty(),
            "change first: {change_first}"
        );
        if change_first {
            assert_eq!(inserted, InsertPages::BlobNotCurrent);
            assert_eq!(deleted, 0);
        } else {
            assert_eq!(inserted, InsertPages::Inserted);
            assert_eq!(deleted, 1);
        }
    }
}

async fn pages_kept_when_they_match(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let stored = page_list(1, &[A4, A4]);
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.insert_pages_if_none(
            a,
            &v,
            e,
            1,
            c.blob.id,
            &stored,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap(),
        InsertPages::Inserted
    );
    // An A4 page reads back with the exact `f64`s.
    let read = tx
        .pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    assert_eq!(read, stored);
    assert_eq!(read[0].width.to_bits(), 595.28f64.to_bits());
    assert_eq!(read[0].height.to_bits(), 841.89f64.to_bits());
    // The same count and sizes with new IDs: kept, IDs unchanged.
    assert!(
        !tx.keep_or_replace_pages(
            a,
            &v,
            e,
            1,
            &page_list(1, &[A4, A4]),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert_eq!(
        page_ids(
            &tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        ),
        page_ids(&stored)
    );
    // Another count: replaced, with the new IDs.
    let three = page_list(1, &[A4, A4, LETTER]);
    assert!(
        tx.keep_or_replace_pages(a, &v, e, 1, &three, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert_eq!(
        tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        three
    );
    // A width one unit in the last place off: replaced.
    let off = page_list(1, &[(595.2800000000001, 841.89), A4, LETTER]);
    assert!(
        tx.keep_or_replace_pages(a, &v, e, 1, &off, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    let read = tx
        .pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
        .await
        .unwrap();
    assert_eq!(read, off);
    assert_eq!(read[0].width.to_bits(), 595.2800000000001f64.to_bits());
    tx.commit().await.unwrap();
}

/// An image insert for the document's current blob and a preparation that
/// takes the images and then sets a working copy, in both orders: once for
/// a document without a working copy, once for one with W1 (the image
/// keyed by W1). Afterwards no image of the old blob is left, and every
/// image or working-copy `blob` row deleted was returned as a meta.
async fn page_image_insert_races_working_copy(store: Arc<dyn Store>) {
    migrated(&store).await;
    for (with_w1, image_first) in [(false, true), (false, false), (true, true), (true, false)] {
        let c = children(&store, "A").await;
        let ids = ids(&c);
        let (a, _, e) = ids;
        let w1 = blob_meta(&c.team.account);
        let rendered = if with_w1 {
            set_working(&store, ids, &w1).await;
            w1.id
        } else {
            c.blob.id
        };
        let png = png_meta(&c.team.account);
        let row = image(e, 1, rendered, 1, &png);
        let next = blob_meta(&c.team.account);
        let insert = |ready| insert_image(store.clone(), ids, row.clone(), png.clone(), ready);
        let preparation = |ready| prepare_in_tx(store.clone(), ids, next.clone(), ready);
        let (stored, taken) = if image_first {
            overlapped(|r| insert(Some(r)), preparation(None)).await
        } else {
            let (taken, stored) = overlapped(|r| preparation(Some(r)), insert(None)).await;
            (stored, taken)
        };
        let case = format!("working copy: {with_w1}, image first: {image_first}");
        assert_eq!(stored, image_first, "{case}");
        assert_eq!(read_image(&store, ids, rendered, 1).await, None, "{case}");
        assert_eq!(read_image(&store, ids, c.blob.id, 1).await, None, "{case}");
        assert_eq!(read_blob(&store, a, png.id).await, None, "{case}");
        assert_eq!(taken.contains(&png), stored, "{case}: {taken:?}");
        if with_w1 {
            assert_eq!(read_blob(&store, a, w1.id).await, None, "{case}");
            assert!(taken.contains(&w1), "{case}: {taken:?}");
        }
        assert_eq!(
            read_document_preps(&store, ids).await[0].working_blob_id,
            Some(next.id),
            "{case}"
        );
    }
}

async fn retransform_takes_old_working_copy(store: Arc<dyn Store>) {
    migrated(&store).await;
    let d = now() + ms(250);
    let c = binned(&store, "A", d).await;
    let ids = ids(&c);
    let (a, _, e) = ids;
    let w1 = blob_meta(&c.team.account);
    set_working(&store, ids, &w1).await;
    let png = png_meta(&c.team.account);
    assert!(put_image(&store, ids, &image(e, 1, w1.id, 1, &png), &png).await);
    let w2 = blob_meta(&c.team.account);
    let mut tx = store.begin().await.unwrap();
    let taken = prepare(&mut *tx, ids, &w2).await;
    tx.commit().await.unwrap();
    assert_eq!(taken, [png.clone(), w1.clone()]);
    assert_eq!(read_blob(&store, a, png.id).await, None);
    assert_eq!(read_blob(&store, a, w1.id).await, None);

    assert_eq!(
        purge(&store, a, e, d, due(d)).await,
        Purge::Purged(vec![c.blob.clone(), w2.clone()])
    );
    for gone in [&c.blob, &w2, &w1, &png] {
        assert_eq!(read_blob(&store, a, gone.id).await, None);
    }
}

/// An image insert for document 1's current blob against a document write
/// (`take_derived_blobs(All)`, then `replace_document` or
/// `delete_document`), in both orders. The write always commits; no image
/// names the old blob or the deleted document; every image `blob` row
/// deleted was returned as a meta, and none of the document's is left.
async fn page_image_insert_races_document_change(store: Arc<dyn Store>) {
    migrated(&store).await;
    for (replace, image_first) in [(true, true), (true, false), (false, true), (false, false)] {
        let c = children(&store, "A").await;
        let ids = ids(&c);
        let (a, v, e) = ids;
        let png = png_meta(&c.team.account);
        let row = image(e, 1, c.blob.id, 1, &png);
        let write = |ready: Option<oneshot::Sender<()>>| {
            let (store, spare) = (store.clone(), c.spare.clone());
            async move {
                let mut tx = store.begin().await.unwrap();
                let taken = tx
                    .take_derived_blobs(a, &v, e, 1, Derived::All, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap();
                let old = if replace {
                    tx.replace_document(
                        a,
                        &v,
                        e,
                        &document(e, 1, 1, &spare),
                        crate::EnvelopeKind::Envelope,
                    )
                    .await
                    .unwrap()
                } else {
                    tx.delete_document(a, &v, e, 1, crate::EnvelopeKind::Envelope)
                        .await
                        .unwrap()
                };
                hold(ready).await;
                tx.commit().await.unwrap();
                (taken, old)
            }
        };
        let insert = |ready| insert_image(store.clone(), ids, row.clone(), png.clone(), ready);
        let (stored, (taken, old)) = if image_first {
            overlapped(|r| insert(Some(r)), write(None)).await
        } else {
            let (written, stored) = overlapped(|r| write(Some(r)), insert(None)).await;
            (stored, written)
        };
        let case = format!("replace: {replace}, image first: {image_first}");
        assert_eq!(old, Some(vec![c.blob.clone()]), "{case}");
        assert_eq!(stored, image_first, "{case}");
        assert_eq!(read_image(&store, ids, c.blob.id, 1).await, None, "{case}");
        assert_eq!(taken.contains(&png), stored, "{case}: {taken:?}");
        assert_eq!(read_blob(&store, a, png.id).await, None, "{case}");
        assert_eq!(read_blob(&store, a, c.blob.id).await, None, "{case}");
    }
}

async fn tab_detached_from_source(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    // The first match holds the source's ID.
    let source = source_row(e, None, sign_here(), SourceState::Placed);
    let first = TabRow {
        tab_id: source.source_id,
        ..anchored(&source, 1)
    };
    let second = anchored(&source, 2);
    put_sources(&store, ids, &[&source]).await;
    put_tabs(&store, ids, &[&first, &second]).await;
    let new_id = TabId::new();
    let moved = TabRow {
        position: Some(TabPosition {
            page: 1,
            x: 300,
            y: 400,
            width: 100,
            height: 20,
        }),
        ..with_seq(&first, 1)
    };
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_tab(
            a,
            &v,
            e,
            &moved,
            Detach::Yes {
                new_source_id: new_id
            },
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    let detached = TabRow {
        origin: TabOrigin::Fixed,
        ..moved
    };
    let follows = TabRow {
        origin: TabOrigin::Anchor { source_id: new_id },
        ..with_seq(&second, 2)
    };
    assert_eq!(read_tabs(&store, ids).await, [detached.clone(), follows]);
    assert_eq!(
        read_sources(&store, ids).await,
        [AnchorSourceRow {
            source_id: new_id,
            ..source.clone()
        }]
    );
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.delete_placed_tabs(a, &v, e, Placed::Anchors, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        1
    );
    tx.commit().await.unwrap();
    let tabs = read_tabs(&store, ids).await;
    assert_eq!(tabs, std::slice::from_ref(&detached));
    let sources = read_sources(&store, ids).await;
    assert_eq!(
        sources,
        [AnchorSourceRow {
            source_id: new_id,
            state: SourceState::Pending,
            ..source
        }]
    );
    assert_ne!(sources[0].source_id, tabs[0].tab_id);

    // Detaching the second match changes no source ID.
    let other = source_row(e, None, sign_here(), SourceState::Placed);
    let holder = TabRow {
        tab_id: other.source_id,
        ..anchored(&other, 1)
    };
    let later = anchored(&other, 2);
    put_sources(&store, ids, &[&other]).await;
    // Seq 2 and 3: the tab that had 2 is gone.
    put_tabs(&store, ids, &[&holder, &later]).await;
    let moved = TabRow {
        position: Some(TabPosition {
            page: 2,
            x: 1,
            y: 2,
            width: 100,
            height: 20,
        }),
        ..with_seq(&later, 3)
    };
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_tab(
            a,
            &v,
            e,
            &moved,
            Detach::Yes {
                new_source_id: TabId::new()
            },
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        read_tabs(&store, ids).await,
        [
            detached,
            with_seq(&holder, 2),
            TabRow {
                origin: TabOrigin::Fixed,
                ..moved
            }
        ]
    );
    assert_eq!(find_source(&store, ids, other.source_id).await, Some(other));
}

/// A read's `insert_pages_if_none` for the current blob and a preparation
/// that updates the document row and calls `keep_or_replace_pages` with the
/// same sizes (no working copy), in both orders: one page list, with the
/// IDs of whichever committed first.
async fn pages_insert_races_preparation(store: Arc<dyn Store>) {
    migrated(&store).await;
    for read_first in [true, false] {
        let c = children(&store, "A").await;
        let ids = ids(&c);
        let (a, v, e) = ids;
        let read_list = page_list(1, &[A4, LETTER]);
        let prepared_list = page_list(1, &[A4, LETTER]);
        let preparation = |ready: Option<oneshot::Sender<()>>| {
            let (store, pages) = (store.clone(), prepared_list.clone());
            async move {
                let mut tx = store.begin().await.unwrap();
                let prep = DocumentPrepRow {
                    omitted_files: None,
                    prepared_build: Some("build-1".to_owned()),
                    page_count: Some(2),
                    ..bare_prep(1)
                };
                assert!(
                    tx.set_document_prep(a, &v, e, &prep, crate::EnvelopeKind::Envelope)
                        .await
                        .unwrap()
                );
                let replaced = tx
                    .keep_or_replace_pages(a, &v, e, 1, &pages, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap();
                hold(ready).await;
                tx.commit().await.unwrap();
                replaced
            }
        };
        let read =
            |ready| read_inserts_pages(store.clone(), ids, c.blob.id, read_list.clone(), ready);
        let (inserted, replaced) = if read_first {
            overlapped(|r| read(Some(r)), preparation(None)).await
        } else {
            let (replaced, inserted) = overlapped(|r| preparation(Some(r)), read(None)).await;
            (inserted, replaced)
        };
        let stored = read_pages(&store, ids, 1).await;
        if read_first {
            assert_eq!(inserted, InsertPages::Inserted);
            assert!(!replaced);
            assert_eq!(stored, read_list);
        } else {
            assert!(replaced);
            assert_eq!(inserted, InsertPages::ListExists);
            assert_eq!(stored, prepared_list);
        }
    }
}

async fn anchor_source_lifecycle(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;

    // A pending source, updated and then deleted.
    let pending = source_row(e, None, sign_here(), SourceState::Pending);
    put_sources(&store, ids, &[&pending]).await;
    let changed = AnchorSourceRow {
        fields: SourceFields {
            width: Some(150),
            label: "Changed".to_owned(),
            ..pending.fields.clone()
        },
        ..pending.clone()
    };
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_anchor_source(
            a,
            &v,
            e,
            pending.source_id,
            &changed,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        find_source(&store, ids, pending.source_id).await,
        Some(changed.clone())
    );
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.delete_anchor_source(a, &v, e, pending.source_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        !tx.delete_anchor_source(a, &v, e, pending.source_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        !tx.update_anchor_source(
            a,
            &v,
            e,
            pending.source_id,
            &pending,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        find_source(&store, ids, pending.source_id).await,
        Some(AnchorSourceRow {
            state: SourceState::Deleted,
            ..changed
        })
    );

    // A placed source, updated, whose two tabs are deleted one by one.
    let mut placed = source_row(e, None, sign_here(), SourceState::Placed);
    let (t1, t2) = (anchored(&placed, 1), anchored(&placed, 2));
    put_sources(&store, ids, &[&placed]).await;
    put_tabs(&store, ids, &[&t1, &t2]).await;
    let before = read_tabs(&store, ids).await;
    placed.fields.label = "Changed".to_owned();
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_anchor_source(
            a,
            &v,
            e,
            placed.source_id,
            &placed,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        find_source(&store, ids, placed.source_id).await,
        Some(placed.clone())
    );
    assert_eq!(read_tabs(&store, ids).await, before);
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.delete_tab(a, &v, e, t1.tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        state_of(&store, ids, placed.source_id).await,
        Some(SourceState::Placed)
    );
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.delete_tab(a, &v, e, t2.tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        state_of(&store, ids, placed.source_id).await,
        Some(SourceState::Deleted)
    );

    // One tab detached, the other deleted: the detached tab does not keep
    // the source.
    let third = source_row(e, None, sign_here(), SourceState::Placed);
    let (t3, t4) = (anchored(&third, 1), anchored(&third, 2));
    put_sources(&store, ids, &[&third]).await;
    put_tabs(&store, ids, &[&t3, &t4]).await;
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_tab(
            a,
            &v,
            e,
            &t3,
            Detach::Yes {
                new_source_id: TabId::new()
            },
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert!(
        tx.delete_tab(a, &v, e, t4.tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(
        state_of(&store, ids, third.source_id).await,
        Some(SourceState::Deleted)
    );

    // The only tab detached, with its source's ID or another: the source
    // ends, under its new ID if the tab had its old one.
    let kept = source_row(e, None, sign_here(), SourceState::Placed);
    let renamed = source_row(e, None, sign_here(), SourceState::Placed);
    let t6 = anchored(&kept, 1);
    let t7 = TabRow {
        tab_id: renamed.source_id,
        ..anchored(&renamed, 1)
    };
    put_sources(&store, ids, &[&kept, &renamed]).await;
    put_tabs(&store, ids, &[&t6, &t7]).await;
    let new_source_id = TabId::new();
    let mut tx = store.begin().await.unwrap();
    for tab in [&t6, &t7] {
        assert!(
            tx.update_tab(
                a,
                &v,
                e,
                tab,
                Detach::Yes { new_source_id },
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
    }
    tx.commit().await.unwrap();
    assert_eq!(state_of(&store, ids, renamed.source_id).await, None);
    for source in [kept.source_id, new_source_id] {
        assert_eq!(
            state_of(&store, ids, source).await,
            Some(SourceState::Deleted)
        );
    }

    // Through `delete_placed_tabs(Anchors)` a deleted source stays deleted
    // and a placed one becomes pending.
    let fourth = source_row(e, None, sign_here(), SourceState::Placed);
    let t5 = anchored(&fourth, 1);
    put_sources(&store, ids, &[&fourth]).await;
    put_tabs(&store, ids, &[&t5]).await;
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.delete_placed_tabs(a, &v, e, Placed::Anchors, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        1
    );
    tx.commit().await.unwrap();
    for (source, state) in [
        (pending.source_id, SourceState::Deleted),
        (placed.source_id, SourceState::Deleted),
        (third.source_id, SourceState::Deleted),
        (fourth.source_id, SourceState::Pending),
    ] {
        assert_eq!(state_of(&store, ids, source).await, Some(state));
    }
}

async fn tab_rows_debug_hides_values(_store: Arc<dyn Store>) {
    const MARKER: &str = "MARKER-6";
    let e = EnvelopeId::new();
    let props = TabProps {
        name: MARKER.to_owned(),
        tooltip: MARKER.to_owned(),
        group_name: MARKER.to_owned(),
        ..TabProps::default()
    };
    let tab = TabRow {
        label: MARKER.to_owned(),
        value: MARKER.to_owned(),
        props: props.clone(),
        ..fixed_tab(e, TabType::Text, 1, 1)
    };
    let source = AnchorSourceRow {
        anchor: anchor_spec(MARKER),
        fields: SourceFields {
            label: MARKER.to_owned(),
            value: MARKER.to_owned(),
            props,
            ..SourceFields::default()
        },
        ..source_row(e, None, TabKind::Tab(TabType::Text), SourceState::Pending)
    };
    for text in [format!("{tab:?}"), format!("{source:?}")] {
        assert!(!text.contains(MARKER), "{text}");
    }
}

/// A radio's group must be a radio group of the radio's recipient on its
/// document, and a source's group a radio group: a radio or source that
/// names another tab is refused, so that deleting it can never take that
/// tab with it.
async fn radios_and_sources_need_a_radio_group(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let plain = fixed_tab(e, TabType::Text, 1, 1);
    let group = radio_group(e, 1, 1, "G");
    put_tabs(&store, ids, &[&plain, &group]).await;
    let stored = vec![with_seq(&plain, 1), with_seq(&group, 2)];

    let mut tx = store.begin().await.unwrap();
    // A radio whose group is a tab of another type.
    let of_plain = TabRow {
        parent_tab_id: Some(plain.tab_id),
        ..radio(&group, 1, TabOrigin::Fixed)
    };
    // A radio of the group for another recipient, or on another document.
    let other_recipient = TabRow {
        recipient_id: 2,
        ..radio(&group, 1, TabOrigin::Fixed)
    };
    let other_document = TabRow {
        document_id: Some(2),
        ..radio(&group, 1, TabOrigin::Fixed)
    };
    for bad in [&of_plain, &other_recipient, &other_document] {
        assert!(
            !tx.insert_tab(a, &v, e, bad, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            "{bad:?}"
        );
    }
    // A source whose group is a tab of another type.
    let source = source_row(e, Some(plain.tab_id), TabKind::Radio, SourceState::Pending);
    assert!(
        !tx.insert_anchor_source(a, &v, e, &source, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(read_tabs(&store, ids).await, stored);
    assert!(read_sources(&store, ids).await.is_empty());

    // The last radio of the real group takes the group, never the other
    // tab.
    let one = radio(&group, 1, TabOrigin::Fixed);
    put_tabs(&store, ids, &[&one]).await;
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.delete_tab(a, &v, e, one.tab_id, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(read_tabs(&store, ids).await, [stored[0].clone()]);
}

/// A radio group is never anchor-placed: such a row is refused on insert
/// and on update, and `delete_placed_tabs(Anchors)` never takes a group.
async fn radio_group_never_anchor_placed(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let anchored_group = TabRow {
        origin: TabOrigin::Anchor {
            source_id: TabId::new(),
        },
        ..radio_group(e, 1, 1, "G")
    };
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .insert_tab(a, &v, e, &anchored_group, crate::EnvelopeKind::Envelope)
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    tx.commit().await.unwrap();
    assert!(read_tabs(&store, ids).await.is_empty());

    let group = radio_group(e, 1, 1, "G");
    let source = source_row(e, Some(group.tab_id), TabKind::Radio, SourceState::Placed);
    let one = radio(
        &group,
        1,
        TabOrigin::Anchor {
            source_id: source.source_id,
        },
    );
    put_tabs(&store, ids, &[&group]).await;
    put_sources(&store, ids, &[&source]).await;
    put_tabs(&store, ids, &[&one]).await;
    let mut tx = store.begin().await.unwrap();
    let to_anchored = TabRow {
        origin: anchored_group.origin,
        ..with_seq(&group, 1)
    };
    let result = tx
        .update_tab(
            a,
            &v,
            e,
            &to_anchored,
            Detach::No,
            crate::EnvelopeKind::Envelope,
        )
        .await;
    assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    assert_eq!(
        tx.delete_placed_tabs(a, &v, e, Placed::Anchors, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        1
    );
    tx.commit().await.unwrap();
    assert_eq!(read_tabs(&store, ids).await, [with_seq(&group, 1)]);
}

/// A group whose anchored radios are all set `absent` goes with the last
/// one, and only then; one with a radio of its own stays.
async fn group_of_absent_radios_deleted(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let empty = radio_group(e, 1, 1, "G");
    let kept = radio_group(e, 1, 1, "H");
    let one = radio(&kept, 1, TabOrigin::Fixed);
    let source =
        |group: &TabRow| source_row(e, Some(group.tab_id), TabKind::Radio, SourceState::Pending);
    let (s1, s2, s3) = (source(&empty), source(&empty), source(&kept));
    put_tabs(&store, ids, &[&empty, &kept, &one]).await;
    put_sources(&store, ids, &[&s1, &s2, &s3]).await;
    for (source, left) in [(&s1, 3), (&s3, 3), (&s2, 2)] {
        let mut tx = store.begin().await.unwrap();
        assert!(
            tx.set_anchor_source_state(
                a,
                &v,
                e,
                source.source_id,
                SourceState::Absent,
                crate::EnvelopeKind::Envelope
            )
            .await
            .unwrap()
        );
        tx.commit().await.unwrap();
        assert_eq!(read_tabs(&store, ids).await.len(), left);
    }
    assert_eq!(
        read_tabs(&store, ids).await,
        [with_seq(&kept, 2), with_seq(&one, 3)]
    );
}

/// `update_tab` changes only a stored tab of the row's type, group and
/// recipient: a row of another shape with a stored tab's ID changes
/// nothing (it cannot, say, clear a tab's position as a group would).
async fn update_tab_keeps_the_stored_shape(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let plain = fixed_tab(e, TabType::Text, 1, 1);
    let group = radio_group(e, 1, 1, "G");
    let one = radio(&group, 1, TabOrigin::Fixed);
    put_tabs(&store, ids, &[&plain, &group, &one]).await;
    let stored = read_tabs(&store, ids).await;
    assert_eq!(
        stored,
        [with_seq(&plain, 1), with_seq(&group, 2), with_seq(&one, 3)]
    );

    let as_group = TabRow {
        tab_type: TabKind::Tab(TabType::RadioGroup),
        position: None,
        ..stored[0].clone()
    };
    let as_checkbox = TabRow {
        tab_type: TabKind::Tab(TabType::Checkbox),
        value: "changed".to_owned(),
        ..stored[0].clone()
    };
    let as_radio = TabRow {
        tab_type: TabKind::Radio,
        parent_tab_id: Some(group.tab_id),
        ..stored[0].clone()
    };
    let other_recipient = TabRow {
        recipient_id: 2,
        value: "changed".to_owned(),
        ..stored[0].clone()
    };
    let other_group = TabRow {
        parent_tab_id: Some(TabId::new()),
        value: "changed".to_owned(),
        ..stored[2].clone()
    };
    let mut tx = store.begin().await.unwrap();
    for bad in [
        &as_group,
        &as_checkbox,
        &as_radio,
        &other_recipient,
        &other_group,
    ] {
        assert!(
            !tx.update_tab(a, &v, e, bad, Detach::No, crate::EnvelopeKind::Envelope)
                .await
                .unwrap(),
            "{bad:?}"
        );
    }
    tx.commit().await.unwrap();
    assert_eq!(read_tabs(&store, ids).await, stored);

    // A row of the stored shape still updates.
    let changed = TabRow {
        value: "changed".to_owned(),
        ..stored[0].clone()
    };
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.update_tab(
            a,
            &v,
            e,
            &changed,
            Detach::No,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();
    assert_eq!(read_tabs(&store, ids).await[0], changed);
}

/// A page list must be numbered 1 to n in order with distinct `pageId`s;
/// otherwise both writes refuse it before any write. A list whose row
/// clashes with a stored page is an error, and nothing of it is stored.
async fn page_lists_of_wrong_shape_refused(store: Arc<dyn Store>) {
    migrated(&store).await;
    let c = children(&store, "A").await;
    let ids = ids(&c);
    let (a, v, e) = ids;
    let good = page_list(1, &[A4, LETTER, A4]);
    let from_two: Vec<PageRow> = good
        .iter()
        .map(|p| PageRow {
            page: p.page + 1,
            ..*p
        })
        .collect();
    let gap = vec![good[0], PageRow { page: 3, ..good[1] }];
    let reversed: Vec<PageRow> = good.iter().rev().copied().collect();
    let same_id = vec![
        good[0],
        PageRow {
            page_id: good[0].page_id,
            ..good[1]
        },
    ];
    let mut tx = store.begin().await.unwrap();
    for bad in [&from_two, &gap, &reversed, &same_id] {
        let result = tx
            .keep_or_replace_pages(a, &v, e, 1, bad, crate::EnvelopeKind::Envelope)
            .await;
        assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
        let result = tx
            .insert_pages_if_none(a, &v, e, 1, c.blob.id, bad, crate::EnvelopeKind::Envelope)
            .await;
        assert!(matches!(result, Err(StoreError::Db(_))), "{result:?}");
    }
    assert!(
        tx.pages(a, &v, e, 1, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        tx.insert_pages_if_none(a, &v, e, 1, c.blob.id, &good, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        InsertPages::Inserted
    );
    let b2 = blob_meta(&c.team.account);
    tx.insert_blob_meta(&b2).await.unwrap();
    assert!(
        tx.insert_document(
            a,
            &v,
            e,
            &document(e, 2, 2, &b2),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    tx.commit().await.unwrap();

    // Document 2's list, whose second page has a `pageId` of document 1:
    // an error, never skipped.
    let mut clash = page_list(2, &[A4, A4]);
    clash[1].page_id = good[0].page_id;
    let mut tx = store.begin().await.unwrap();
    let result = tx
        .keep_or_replace_pages(a, &v, e, 2, &clash, crate::EnvelopeKind::Envelope)
        .await;
    assert!(is_conflict(&result), "{result:?}");
    tx.rollback().await.unwrap();
    assert!(read_pages(&store, ids, 2).await.is_empty());
    assert_eq!(read_pages(&store, ids, 1).await, good);
}

pub async fn new_account_rights(store: Arc<dyn Store>) {
    let a = account("A");
    put_account(&store, &a).await;
    put_account(&store, &a).await;
    let u = user("member@example.test");
    put_user(&store, &u).await;
    let mut tx = store.begin().await.unwrap();
    for builtin in [
        crate::Builtin::Admin,
        crate::Builtin::Sender,
        crate::Builtin::Viewer,
    ] {
        let m = Membership {
            account_id: a.id,
            user_id: u.id,
            is_default: true,
            status: crate::MemberStatus::Active,
            profile: builtin.into(),
            added_at: Some(now()),
            closed_at: None,
        };
        tx.upsert_membership(&m).await.unwrap();
        assert_eq!(tx.memberships_for_user(u.id).await.unwrap(), [m]);
    }
}

pub async fn closed_host(store: Arc<dyn Store>) {
    a_host_who_leaves_ends_the_visit(store).await;
}

/// Upgrade fixtures need an account before the rights tables exist.
pub async fn legacy_account(url: &str, a: &Account) {
    use sqlx::Connection;
    const INSERT: &str = "INSERT INTO account (id, name, wrapped_key, settings, created_at)
                   VALUES ($1, $2, $3, $4, $5)";
    if url.starts_with("sqlite:") {
        let mut conn = sqlx::SqliteConnection::connect(url).await.unwrap();
        sqlx::query(INSERT)
            .bind(a.id.to_string())
            .bind(&a.name)
            .bind(crate::time_text::to_json(&a.wrapped_key))
            .bind(crate::time_text::to_json(&a.settings))
            .bind(crate::time_text::format(a.created_at))
            .execute(&mut conn)
            .await
            .unwrap();
    } else {
        let mut conn = sqlx::PgConnection::connect(url).await.unwrap();
        sqlx::query(INSERT)
            .bind(a.id.to_string())
            .bind(&a.name)
            .bind(sqlx::types::Json(&a.wrapped_key))
            .bind(sqlx::types::Json(&a.settings))
            .bind(a.created_at)
            .execute(&mut conn)
            .await
            .unwrap();
    }
}
/// Plan 2.1 §11: a template is a row of `envelope` with kind `template`.
/// Envelope checks and reads find nothing for it; a template list finds it;
/// its status never changes; a live one is not purged.
async fn a_template_is_not_an_envelope(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let at = now();
    let draft = envelope(&t, at);
    let mut tpl = envelope(&t, at + ms(1));
    tpl.kind = crate::EnvelopeKind::Template;

    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(t.account.id, &draft).await.unwrap();
    tx.insert_envelope(t.account.id, &tpl).await.unwrap();
    let (a, v, e, k) = (t.account.id, t.sender(), tpl.id, tpl.kind);
    let blob = blob_meta(&t.account);
    tx.insert_blob_meta(&blob).await.unwrap();
    assert!(
        tx.insert_recipient(a, &v, e, &recipient(e, 1, 1), k)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_document(a, &v, e, &document(e, 1, 1, &blob), k)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_custom_field(a, &v, e, &custom_field(e, 1, "Field"), k)
            .await
            .unwrap()
    );
    assert!(
        tx.insert_tab(a, &v, e, &fixed_tab(e, TabType::Text, 1, 1), k)
            .await
            .unwrap()
    );
    assert!(
        tx.append_audit_event(a, &v, &system_event(a, e, None), k)
            .await
            .unwrap()
    );
    let own = TemplateRow {
        envelope_id: e,
        name: "Contract".into(),
        description: String::new(),
        changed_by: v.actor,
        changed_at: at,
        last_used_at: None,
    };
    assert!(tx.insert_template_row(a, &v, e, k, &own).await.unwrap());
    tx.commit().await.unwrap();

    // The CHECK refuses a template with any status but created.
    let mut sent = tpl.clone();
    sent.id = EnvelopeId::new();
    assert_ne!(sent.id, tpl.id);
    sent.status = EnvelopeStatus::Sent;
    let mut tx = store.begin().await.unwrap();
    let Err(StoreError::Db(message)) = tx.insert_envelope(t.account.id, &sent).await else {
        panic!("expected a CHECK violation")
    };
    assert!(
        message.to_lowercase().contains("check constraint"),
        "{message}"
    );
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    // The visibility check takes the kind: each finds only its own.
    assert!(
        tx.get_envelope(
            t.account.id,
            tpl.id,
            &t.sender(),
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(
        tx.get_envelope(
            t.account.id,
            tpl.id,
            &t.sender(),
            crate::EnvelopeKind::Template
        )
        .await
        .unwrap()
        .is_some()
    );
    assert!(
        tx.get_envelope(
            t.account.id,
            draft.id,
            &t.sender(),
            crate::EnvelopeKind::Template
        )
        .await
        .unwrap()
        .is_none()
    );
    let wrong = crate::EnvelopeKind::Envelope;
    assert_eq!(tx.recipients(a, &v, e, k).await.unwrap().len(), 1);
    assert_eq!(tx.documents(a, &v, e, k).await.unwrap().len(), 1);
    assert_eq!(tx.custom_fields(a, &v, e, k).await.unwrap().len(), 1);
    assert_eq!(tx.audit_events(a, &v, e, k).await.unwrap().len(), 1);
    assert!(tx.last_audit_event(a, &v, e, k).await.unwrap().is_some());
    assert_eq!(
        tx.tabs(a, &v, e, k, &TabFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(tx.custom_fields(a, &v, e, wrong).await.unwrap().is_empty());
    assert!(
        tx.last_audit_event(a, &v, e, wrong)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        tx.tabs(a, &v, e, wrong, &TabFilter::default())
            .await
            .unwrap()
            .is_empty()
    );
    // Child reads and locks find nothing under the wrong kind.
    assert!(
        tx.recipients(
            t.account.id,
            &t.sender(),
            tpl.id,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
        .is_empty()
    );
    assert!(
        tx.documents(
            t.account.id,
            &t.sender(),
            tpl.id,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
        .is_empty()
    );
    assert!(
        tx.audit_events(
            t.account.id,
            &t.sender(),
            tpl.id,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
        .is_empty()
    );
    assert!(
        !tx.lock_envelope(
            t.account.id,
            &t.sender(),
            tpl.id,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
    );
    assert!(
        tx.lock_envelope(
            t.account.id,
            &t.sender(),
            tpl.id,
            crate::EnvelopeKind::Template
        )
        .await
        .unwrap()
    );
    // A template's status cannot change through update_with_policy.
    let mut moved = tpl.clone();
    moved.status = EnvelopeStatus::Sent;
    assert!(
        !tx.update_with_policy(t.account.id, &t.sender(), &moved, 1, None)
            .await
            .unwrap()
    );
    // A live template is not purged.
    let live = tx
        .purge_draft(t.account.id, tpl.id, at, Duration::ZERO, at + ms(3))
        .await
        .unwrap();
    assert!(matches!(live, Purge::Gone));
    tx.commit().await.unwrap();

    // Lists never mix the kinds.
    let envelope_filter = EnvelopeFilter {
        kind: crate::EnvelopeKind::Envelope,
        ..all()
    };
    let template_filter = EnvelopeFilter {
        kind: crate::EnvelopeKind::Template,
        ..all()
    };
    let (ids, total) = list_ids(&store, t.account.id, &t.sender(), &envelope_filter).await;
    assert_eq!((ids, total), (vec![draft.id], 1));
    let (ids, total) = list_ids(&store, t.account.id, &t.sender(), &template_filter).await;
    assert_eq!((ids, total), (vec![tpl.id], 1));

    // A template moves to the bin like a draft (D-0212).
    let mut tx = store.begin().await.unwrap();
    let mut binned = tpl.clone();
    binned.folder = Folder::RecycleBin;
    binned.deleted_at = Some(at + ms(2));
    assert!(
        tx.update_with_policy(t.account.id, &t.sender(), &binned, 1, None)
            .await
            .unwrap()
    );
    tx.commit().await.unwrap();

    // A template in the bin is purged as a draft (D-0212).
    let mut tx = store.begin().await.unwrap();
    assert!(!tx.use_template(a, &v, e, k, at + ms(3)).await.unwrap());
    assert!(
        tx.template_row(a, &v, e, k)
            .await
            .unwrap()
            .unwrap()
            .last_used_at
            .is_none()
    );
    let purged = tx
        .purge_draft(t.account.id, tpl.id, at + ms(2), Duration::ZERO, at + ms(3))
        .await
        .unwrap();
    assert!(matches!(purged, Purge::Purged(_)));
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert!(
        tx.get_envelope(
            t.account.id,
            tpl.id,
            &t.sender(),
            crate::EnvelopeKind::Template
        )
        .await
        .unwrap()
        .is_none()
    );
    tx.rollback().await.unwrap();
}

/// Plan 2.1 §4, §7: the `template` row is written on create, read back, its
/// fields updated without `last_used_at`, and only `last_used_at` on use.
async fn template_rows_are_kept(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let o = team(&store, "B").await;
    let at = now();
    let mut tpl = envelope(&t, at);
    tpl.kind = crate::EnvelopeKind::Template;
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(t.account.id, &tpl).await.unwrap();
    let row = TemplateRow {
        envelope_id: tpl.id,
        name: "Contract".to_owned(),
        description: String::new(),
        changed_by: t.sender.id,
        changed_at: at,
        last_used_at: None,
    };
    // The wrong kind finds nothing and writes nothing.
    assert!(
        !tx.insert_template_row(
            t.account.id,
            &t.sender(),
            tpl.id,
            crate::EnvelopeKind::Envelope,
            &row
        )
        .await
        .unwrap()
    );
    assert!(
        tx.template_row(
            t.account.id,
            &t.sender(),
            tpl.id,
            crate::EnvelopeKind::Envelope
        )
        .await
        .unwrap()
        .is_none()
    );
    assert!(
        tx.insert_template_row(
            t.account.id,
            &t.sender(),
            tpl.id,
            crate::EnvelopeKind::Template,
            &row
        )
        .await
        .unwrap()
    );
    assert_eq!(
        tx.template_row(
            t.account.id,
            &t.sender(),
            tpl.id,
            crate::EnvelopeKind::Template
        )
        .await
        .unwrap(),
        Some(row.clone())
    );
    // An update writes name, description, who changed it and when, never
    // last_used_at.
    let mut edited = row.clone();
    edited.name = "Contract 2".to_owned();
    edited.description = "A description".to_owned();
    edited.changed_by = t.admin.id;
    edited.changed_at = at + ms(1);
    edited.last_used_at = Some(at + ms(99));
    assert!(
        tx.update_template_row(
            t.account.id,
            &t.admin(),
            tpl.id,
            crate::EnvelopeKind::Template,
            &edited
        )
        .await
        .unwrap()
    );
    let read = tx
        .template_row(
            t.account.id,
            &t.admin(),
            tpl.id,
            crate::EnvelopeKind::Template,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read.name, "Contract 2");
    assert_eq!(read.description, "A description");
    assert_eq!(read.changed_by, t.admin.id);
    assert_eq!(read.changed_at, at + ms(1));
    assert_eq!(read.last_used_at, None);
    // Use writes only last_used_at. A slower create that began earlier
    // doesn't put it back.
    for used in [at + ms(2), at + ms(1)] {
        assert!(
            tx.use_template(
                t.account.id,
                &t.sender(),
                tpl.id,
                crate::EnvelopeKind::Template,
                used
            )
            .await
            .unwrap()
        );
    }
    let read = tx
        .template_row(
            t.account.id,
            &t.sender(),
            tpl.id,
            crate::EnvelopeKind::Template,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read.last_used_at, Some(at + ms(2)));
    assert_eq!(read.name, "Contract 2");
    assert_eq!(read.changed_at, at + ms(1));
    // Another account sees nothing.
    assert!(
        tx.template_row(
            o.account.id,
            &o.sender(),
            tpl.id,
            crate::EnvelopeKind::Template
        )
        .await
        .unwrap()
        .is_none()
    );
    tx.commit().await.unwrap();
}

async fn templates_are_listed(store: Arc<dyn Store>) {
    use crate::{TemplateFilter, TemplateOrder};
    migrated(&store).await;
    let t = team(&store, "A").await;
    let o = team(&store, "B").await;
    let at = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
    // (name, changed, used, in the bin, account)
    let specs: [(&str, i64, Option<i64>, bool, &Team); 6] = [
        ("Beta NDA", 3, Some(5), false, &t),
        ("alpha nda", 1, None, false, &t),
        ("Gamma", 2, Some(9), false, &t),
        ("Nda Ünïcode", 4, None, false, &t),
        ("Deleted NDA", 5, None, true, &t),
        ("Other NDA", 6, None, false, &o),
    ];
    // An envelope is never listed as a template.
    let plain = envelope(&t, at);
    let mut ids = Vec::new();
    let mut tx = store.begin().await.unwrap();
    tx.insert_envelope(t.account.id, &plain).await.unwrap();
    for (name, changed, used, bin, team) in specs {
        let mut tpl = envelope(team, at);
        tpl.kind = crate::EnvelopeKind::Template;
        if bin {
            tpl.folder = Folder::RecycleBin;
            tpl.deleted_at = Some(at);
        }
        tx.insert_envelope(team.account.id, &tpl).await.unwrap();
        let row = TemplateRow {
            envelope_id: tpl.id,
            name: name.to_owned(),
            description: String::new(),
            changed_by: team.sender.id,
            changed_at: at + ms(changed),
            last_used_at: used.map(|u| at + ms(u)),
        };
        assert!(
            tx.insert_template_row(
                team.account.id,
                &team.sender(),
                tpl.id,
                crate::EnvelopeKind::Template,
                &row
            )
            .await
            .unwrap()
        );
        ids.push(tpl.id);
    }
    let filter = |search: Option<&str>, order, descending, bin| TemplateFilter {
        search: search.map(str::to_owned),
        recycle_bin: bin,
        order,
        descending,
        start: 0,
        count: 100,
    };
    let names = |rows: &[(EnvelopeRow, TemplateRow)]| {
        rows.iter().map(|(_, r)| r.name.clone()).collect::<Vec<_>>()
    };
    // By name, byte by byte: capitals first.
    let (rows, total) = tx
        .list_templates(
            t.account.id,
            &t.sender(),
            &filter(None, TemplateOrder::Name, false, false),
        )
        .await
        .unwrap();
    assert_eq!(
        names(&rows),
        ["Beta NDA", "Gamma", "Nda Ünïcode", "alpha nda"]
    );
    assert_eq!(total, 4);
    assert!(
        rows.iter()
            .all(|(e, r)| e.id == r.envelope_id && e.kind == crate::EnvelopeKind::Template)
    );
    let (rows, _) = tx
        .list_templates(
            t.account.id,
            &t.sender(),
            &filter(None, TemplateOrder::Name, true, false),
        )
        .await
        .unwrap();
    assert_eq!(
        names(&rows),
        ["alpha nda", "Nda Ünïcode", "Gamma", "Beta NDA"]
    );
    // By change, and by use with never used last in both directions.
    let (rows, _) = tx
        .list_templates(
            t.account.id,
            &t.sender(),
            &filter(None, TemplateOrder::Modified, true, false),
        )
        .await
        .unwrap();
    assert_eq!(
        names(&rows),
        ["Nda Ünïcode", "Beta NDA", "Gamma", "alpha nda"]
    );
    let (rows, _) = tx
        .list_templates(
            t.account.id,
            &t.sender(),
            &filter(None, TemplateOrder::Used, false, false),
        )
        .await
        .unwrap();
    assert_eq!(names(&rows)[..2], ["Beta NDA", "Gamma"]);
    let (rows, _) = tx
        .list_templates(
            t.account.id,
            &t.sender(),
            &filter(None, TemplateOrder::Used, true, false),
        )
        .await
        .unwrap();
    assert_eq!(names(&rows)[..2], ["Gamma", "Beta NDA"]);
    // Search: ASCII letters in any case, the text taken as it is (no
    // wildcards), only outside the bin unless the bin is asked for.
    let (rows, total) = tx
        .list_templates(
            t.account.id,
            &t.sender(),
            &filter(Some("nDa"), TemplateOrder::Name, false, false),
        )
        .await
        .unwrap();
    assert_eq!(names(&rows), ["Beta NDA", "Nda Ünïcode", "alpha nda"]);
    assert_eq!(total, 3);
    for nothing in ["%", "_", "ÜNÏ", "nda%"] {
        let (rows, total) = tx
            .list_templates(
                t.account.id,
                &t.sender(),
                &filter(Some(nothing), TemplateOrder::Name, false, false),
            )
            .await
            .unwrap();
        assert!(rows.is_empty(), "{nothing}");
        assert_eq!(total, 0);
    }
    let (rows, _) = tx
        .list_templates(
            t.account.id,
            &t.sender(),
            &filter(Some("Ünï"), TemplateOrder::Name, false, false),
        )
        .await
        .unwrap();
    assert_eq!(names(&rows), ["Nda Ünïcode"]);
    let (rows, total) = tx
        .list_templates(
            t.account.id,
            &t.sender(),
            &filter(None, TemplateOrder::Name, false, true),
        )
        .await
        .unwrap();
    assert_eq!(names(&rows), ["Deleted NDA"]);
    assert_eq!(total, 1);
    // start and count; the total ignores them.
    let mut paged = filter(None, TemplateOrder::Name, false, false);
    paged.start = 1;
    paged.count = 2;
    let (rows, total) = tx
        .list_templates(t.account.id, &t.sender(), &paged)
        .await
        .unwrap();
    assert_eq!(names(&rows), ["Gamma", "Nda Ünïcode"]);
    assert_eq!(total, 4);
    // Another member sees none of the sender's; an admin sees all; another
    // account sees only its own.
    let all = filter(None, TemplateOrder::Name, false, false);
    let (rows, total) = tx
        .list_templates(t.account.id, &t.other(), &all)
        .await
        .unwrap();
    assert!(rows.is_empty());
    assert_eq!(total, 0);
    let (_, total) = tx
        .list_templates(t.account.id, &t.admin(), &all)
        .await
        .unwrap();
    assert_eq!(total, 4);
    let (rows, _) = tx
        .list_templates(o.account.id, &o.sender(), &all)
        .await
        .unwrap();
    assert_eq!(names(&rows), ["Other NDA"]);
    let (rows, _) = tx
        .list_templates(o.account.id, &t.sender(), &all)
        .await
        .unwrap();
    assert!(rows.is_empty());
    assert_eq!(ids.len(), 6);
    tx.commit().await.unwrap();
}

async fn identity_constraints(store: Arc<dyn Store>) {
    let (_, a, _) = oauth_setup(&store).await;
    let b = user("bob@example.test");
    put_user(&store, &b).await;
    let mut tx = store.begin().await.unwrap();
    let mut i = crate::Identity {
        issuer: "https://id.test".into(),
        subject: "Alice".into(),
        user_id: a.id,
        linked_at: now(),
    };
    assert!(tx.insert_identity(&i).await.unwrap());
    assert_eq!(
        tx.identity(&i.issuer, "Alice").await.unwrap(),
        Some(i.clone())
    );
    i.user_id = b.id;
    assert!(!tx.insert_identity(&i).await.unwrap());
    i.subject = "alice".into();
    assert!(tx.insert_identity(&i).await.unwrap());
    i.subject = "other".into();
    assert!(!tx.insert_identity(&i).await.unwrap());
    i.issuer.push('/');
    assert!(tx.insert_identity(&i).await.unwrap());
    assert_eq!(tx.identities_of(b.id).await.unwrap().len(), 2);
    assert!(tx.delete_identity(&i.issuer, b.id).await.unwrap());
    assert!(
        tx.invitation_for("missing@test", now())
            .await
            .unwrap()
            .is_none()
    );
}
async fn one_shot_identity_rows(store: Arc<dyn Store>) {
    let (_, u, _) = oauth_setup(&store).await;
    let (state, pre, request, old, t) = (hash(), hash(), hash(), hash(), now());
    let mut tx = store.begin().await.unwrap();
    tx.permit_identity(u.id, t).await.unwrap();
    assert!(!tx.take_identity_permit(u.id, t).await.unwrap());
    tx.permit_identity(u.id, plus(t, 1)).await.unwrap();
    tx.put_oidc_attempt(old, request, pre, None, t)
        .await
        .unwrap();
    assert_eq!(tx.take_oidc_attempt(old, pre, t).await.unwrap(), None);
    assert_eq!(tx.delete_expired_oauth(t).await.unwrap(), 1);
    tx.put_oidc_attempt(old, request, pre, None, plus(t, 1))
        .await
        .unwrap();
    tx.put_oidc_attempt(state, request, pre, None, plus(t, 1))
        .await
        .unwrap();
    assert_eq!(tx.take_oidc_attempt(old, pre, t).await.unwrap(), None);
    assert_eq!(tx.take_oidc_attempt(state, hash(), t).await.unwrap(), None);
    tx.commit().await.unwrap();
    let take = || async {
        let mut tx = store.begin().await.unwrap();
        let p = tx.take_identity_permit(u.id, t).await.unwrap();
        tx.commit().await.unwrap();
        p
    };
    let (a, b) = tokio::join!(take(), take());
    assert_ne!(a, b);

    let callback = || async {
        let mut tx = store.begin().await.unwrap();
        let request = tx.take_oidc_attempt(state, pre, t).await.unwrap();
        tx.commit().await.unwrap();
        request
    };
    let (a, b) = tokio::join!(callback(), callback());
    assert_ne!(a, b);
    assert_eq!(a.or(b), Some(request));
}
async fn fresh_rebind(store: Arc<dyn Store>) {
    let (_, u, k) = oauth_setup(&store).await;
    let (old, t) = (hash(), now());
    let mut tx = store.begin().await.unwrap();
    let mut a = auth_request(k.id, old, plus(t, 1));
    a.force_login_at = Some(t);
    tx.insert_auth_request(&a).await.unwrap();
    assert_eq!(
        tx.get_auth_request(a.id_hash, old, t).await.unwrap(),
        Some(a.clone())
    );
    let mut s = login_session(u.id, plus(t, 60));
    tx.insert_login_session(&s).await.unwrap();
    assert!(
        !tx.rebind_auth_request(a.id_hash, old, s.session_hash, t)
            .await
            .unwrap()
    );
    s.session_hash = hash();
    s.created_at = t;
    tx.insert_login_session(&s).await.unwrap();
    tx.insert_console_pending(a.id_hash, old, plus(t, 1))
        .await
        .unwrap();
    assert!(
        !tx.rebind_console_pending(a.id_hash, old, s.session_hash, plus(t, 1))
            .await
            .unwrap()
    );
    assert!(
        !tx.rebind_auth_request(a.id_hash, old, s.session_hash, plus(t, 1))
            .await
            .unwrap()
    );
    assert!(
        tx.rebind_auth_request(a.id_hash, old, s.session_hash, t)
            .await
            .unwrap()
    );
}

async fn oldest_live_invitation(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = now();
    let mut expected = vec![];
    for day in [1, 0] {
        let a = account("Inviting account");
        put_account(&store, &a).await;
        let mut tx = store.begin().await.unwrap();
        let lock = tx.change_rights(a.id).await.unwrap();
        let profile = tx.profiles(a.id).await.unwrap()[0].id;
        let mail = crate::InvitationMail {
            user: crate::DirectoryUser {
                expires: None,
                id: UserId::new().to_string(),
                name: "A".into(),
                email: "Invite@example.test".into(),
                status: "invited".into(),
                profile,
                added: None,
                invited: true,
                elsewhere: false,
                groups: BTreeSet::new(),
            },
            hash: hash(),
            nonce: "test".into(),
            access: None,
        };
        expected.push((a.id, mail.hash));
        tx.insert_invitation(&lock, &[mail], t + time::Duration::days(day), true)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    let mut tx = store.begin().await.unwrap();
    for (day, want) in [(2, Some(expected[1])), (7, Some(expected[0])), (8, None)] {
        assert_eq!(
            tx.invitation_for("invite@example.test", t + time::Duration::days(day))
                .await
                .unwrap(),
            want
        );
    }
}

pub async fn brand_scope(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = account("A");
    let b = account("B");
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let mut brand = crate::Brand::new(now());
    brand.name = "Example".into();
    let mut tx = store.begin().await.unwrap();
    let lock = tx.change_rights(a.id).await.unwrap();
    tx.save_brand(&lock, &brand).await.unwrap();
    tx.set_brand_default(&lock, crate::BrandKind::Signing, Some(brand.id))
        .await
        .unwrap();
    let all = crate::DirectoryQuery {
        page: Some((0, 9)),
        kinds: vec!["everyone".into(), "administrators".into()],
        ..Default::default()
    };
    let groups = tx.directory_groups(a.id, &all).await.unwrap().rows;
    let of = |kind: &str| {
        let found = groups
            .iter()
            .find(|(g, _)| g.builtin.as_deref() == Some(kind));
        found.unwrap().0.id
    };
    let (everyone, admins) = (of("everyone"), of("administrators"));
    let user = UserId::new();
    let brands = [brand.id];
    tx.change_group_brands(&lock, admins, &brands, &[])
        .await
        .unwrap();
    assert_eq!(tx.group_brands(a.id).await.unwrap(), [(admins, brand.id)]);
    // The default is open, whatever groups it has.
    assert!(
        tx.closed_brands(a.id, user, false)
            .await
            .unwrap()
            .is_empty()
    );
    tx.set_brand_default(&lock, crate::BrandKind::Signing, None)
        .await
        .unwrap();
    assert_eq!(tx.closed_brands(a.id, user, false).await.unwrap(), brands);
    assert!(tx.closed_brands(a.id, user, true).await.unwrap().is_empty());
    tx.change_group_brands(&lock, everyone, &brands, &[])
        .await
        .unwrap();
    assert!(
        tx.closed_brands(a.id, user, false)
            .await
            .unwrap()
            .is_empty()
    );
    tx.set_brand_default(&lock, crate::BrandKind::Signing, Some(brand.id))
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let lock = tx.change_rights(b.id).await.unwrap();
    assert!(tx.brands(b.id).await.unwrap().is_empty());
    assert!(tx.group_brands(b.id).await.unwrap().is_empty());
    for (group, brands) in [(everyone, &[][..]), (everyone, &brands[..])] {
        assert!(matches!(
            tx.change_group_brands(&lock, group, brands, &[]).await,
            Err(StoreError::NotFound)
        ));
    }
    assert!(matches!(
        tx.set_brand_default(&lock, crate::BrandKind::Sending, Some(brand.id))
            .await,
        Err(StoreError::NotFound)
    ));
    assert!(matches!(
        tx.delete_brand(&lock, brand.id).await,
        Err(StoreError::NotFound)
    ));
    assert!(matches!(
        tx.save_brand(&lock, &brand).await,
        Err(StoreError::NotFound)
    ));
    tx.rollback().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    let lock = tx.change_rights(a.id).await.unwrap();
    assert_eq!(
        tx.brand_defaults(a.id).await.unwrap().signing,
        Some(brand.id)
    );
    tx.delete_brand(&lock, brand.id).await.unwrap();
    assert!(tx.brand_defaults(a.id).await.unwrap().signing.is_none());
    assert!(tx.group_brands(a.id).await.unwrap().is_empty());
    tx.commit().await.unwrap();
}

/// The console's access rows go once they are older than the retention
/// (#107): a row recorded exactly at `before` stays.
async fn console_access_is_deleted_by_age(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap();
    let row = |at: OffsetDateTime, outcome: &'static str| crate::ConsoleAccess {
        owner: None,
        client: None,
        visit_kind: None,
        envelope: None,
        affected_ids: Vec::new(),
        version: None,
        request_id: None,
        at,
        kind: "login",
        outcome,
        actor: None,
        account: None,
    };
    let mut tx = store.begin().await.unwrap();
    for (days, outcome) in [(10, "denied"), (5, "success"), (0, "denied")] {
        let at = t - time::Duration::days(days);
        tx.append_console_access(&row(at, outcome)).await.unwrap();
    }
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let before = t - time::Duration::days(5);
    assert_eq!(tx.delete_console_access(before).await.unwrap(), 1);
    assert_eq!(tx.delete_console_access(before).await.unwrap(), 0);
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let before = t + time::Duration::milliseconds(1);
    assert_eq!(tx.delete_console_access(before).await.unwrap(), 2);
    tx.commit().await.unwrap();
}

/// A send whose completion trial fell back to a job waits in `armed` with
/// the trial as its only reason, and the job's counts are kept (#83).
pub async fn workflow_trial_hold(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let a = t.account.id;
    let at = OffsetDateTime::from_unix_timestamp(2678400).unwrap();
    let mut e = envelope(&t, at);
    e.status = EnvelopeStatus::Sent;
    e.sent_at = Some(at);
    e.folder = Folder::SentItems;
    put_envelope(&store, &e).await;
    let row = crate::WorkflowRow {
        account_id: a,
        envelope_id: e.id,
        generation: 1,
        definition: json!({"version":1}),
        phase: "armed".into(),
        current_step_id: None,
        manual_hold: false,
        schedule_ready: false,
        armed_at: Some(1),
        send_due: None,
        released_at: None,
        expires_at: None,
        notification: None,
        visibility_enabled: false,
        failure_code: None,
        trial_since: Some(7),
        trial_runs: 3,
        trial_timeouts: 2,
    };
    // A schedule that came due while the trial ran waits for the job.
    let ready = crate::WorkflowRow {
        send_due: Some(5),
        schedule_ready: true,
        ..row.clone()
    };
    ready.validate().unwrap();
    // The trial is the only reason to wait only in `armed`.
    for bad in [
        crate::WorkflowRow {
            trial_since: None,
            ..row.clone()
        },
        crate::WorkflowRow {
            phase: "routing".into(),
            released_at: Some(2),
            ..row.clone()
        },
        crate::WorkflowRow {
            phase: "voided".into(),
            ..row.clone()
        },
    ] {
        assert!(bad.validate().is_err(), "{bad:?}");
    }
    let mut tx = store.begin().await.unwrap();
    let wrong = crate::WorkflowRow {
        phase: "routing".into(),
        released_at: Some(2),
        ..row.clone()
    };
    assert!(matches!(
        tx.put_workflow(&wrong).await,
        Err(StoreError::Db(_))
    ));
    tx.put_workflow(&row).await.unwrap();
    assert_eq!(
        tx.workflow_at(a, e.id, Some(1)).await.unwrap(),
        Some(row.clone())
    );
    // The job's pass clears the hold and keeps the counts.
    let passed = crate::WorkflowRow {
        generation: 2,
        phase: "routing".into(),
        released_at: Some(9),
        trial_since: None,
        ..row.clone()
    };
    tx.put_workflow(&passed).await.unwrap();
    assert_eq!(
        tx.workflow_at(a, e.id, Some(2)).await.unwrap(),
        Some(passed)
    );
    tx.commit().await.unwrap();
}
