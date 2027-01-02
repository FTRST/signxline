use super::*;
use crate::{
    CallCount, CallWindow, SendLimits, SendReservation::*, Signup, SignupProvider, Suspension,
    SuspensionLevel,
};

pub async fn hosted_upgrade(store: Arc<dyn Store>, url: &str) {
    let all = store.migrations();
    // 0017 also has the name hosted.
    let before = all.iter().rposition(|m| m.name == "hosted").unwrap();
    assert_eq!(all[before].oldest_server(), all[before].version);
    store.migrate_with(&all[..before]).await.unwrap();
    let t = team(&store, "A").await;
    let a = t.account.id;
    let jan = OffsetDateTime::from_unix_timestamp(2678400).unwrap() - ms(1);
    let feb = jan + ms(1);
    let mut ids = Vec::new();
    for phase in ["routing", "armed", "waiting", "draft"] {
        let mut e = envelope(&t, jan - time::Duration::days(2));
        e.status = EnvelopeStatus::Sent;
        e.sent_at = Some(jan - time::Duration::DAY);
        e.folder = Folder::SentItems;
        put_envelope(&store, &e).await;
        ids.push(e.id);
        let mut tx = store.begin().await.unwrap();
        let policy = crate::WorkflowRow {
            account_id: a,
            envelope_id: e.id,
            generation: 1,
            definition: json!({"version":1}),
            phase: phase.into(),
            current_step_id: (phase == "waiting").then(|| "step".into()),
            manual_hold: phase == "armed",
            schedule_ready: false,
            armed_at: (phase == "armed").then_some(1),
            send_due: None,
            released_at: matches!(phase, "waiting" | "routing").then_some(1),
            expires_at: None,
            notification: None,
            visibility_enabled: false,
            failure_code: None,
            trial_since: None,
            trial_runs: 0,
            trial_timeouts: 0,
        };
        if phase == "draft" {
            e.sent_at = None;
            e.status = EnvelopeStatus::Created;
            e.folder = Folder::Draft;
            assert!(
                tx.update_with_policy(a, &t.sender(), &e, 1, None)
                    .await
                    .unwrap()
            );
        }
        for n in 1..=4 {
            let mut r = recipient(e.id, n, n);
            if phase == "routing" && n != 3 {
                r.status = RecipientStatus::Sent;
                r.sent_at = Some(match n {
                    1 => feb,
                    2 => jan,
                    _ => jan - time::Duration::DAY,
                });
            }
            assert!(
                tx.insert_recipient(a, &t.sender(), e.id, &r, e.kind)
                    .await
                    .unwrap()
            );
        }
        assert!(
            tx.delete_recipient(a, &t.sender(), e.id, 4, e.kind)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
        // The store's writes name columns of later migrations: seed the
        // policy as the server of this schema did.
        seed_old_workflow(url, &policy).await;
    }
    store.migrate().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let u = tx.usage(a, jan.date()).await.unwrap();
    assert_eq!((u.month_envelopes, u.day_recipients), (1, 3));
    let u = tx.usage(a, feb.date()).await.unwrap();
    assert_eq!((u.month_envelopes, u.day_recipients), (0, 0));
    for (i, id) in ids.into_iter().enumerate() {
        assert_eq!(
            tx.reserve_send(a, id, 3, SendLimits::default(), feb)
                .await
                .unwrap(),
            if i == 0 { AlreadyCounted } else { Counted }
        );
    }
}

/// Writes `p` with the columns of migration 0011 only.
async fn seed_old_workflow(url: &str, p: &crate::WorkflowRow) {
    use sqlx::Connection;
    const INSERT: &str = "INSERT INTO workflow (envelope_id, generation, definition, phase,
            current_step_id, manual_hold, schedule_ready, armed_at, send_due, released_at,
            expires_at, notification, visibility_enabled, failure_code)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, NULL, $12, $13)";
    const VERSION: &str = "UPDATE envelope SET policy_version = $1 WHERE id = $2";
    macro_rules! seed {
        ($conn:expr) => {{
            let mut conn = $conn;
            let generation = i64::try_from(p.generation).unwrap();
            sqlx::query(INSERT)
                .bind(p.envelope_id.to_string())
                .bind(generation)
                .bind(p.definition.to_string())
                .bind(&p.phase)
                .bind(&p.current_step_id)
                .bind(p.manual_hold)
                .bind(p.schedule_ready)
                .bind(p.armed_at)
                .bind(p.send_due)
                .bind(p.released_at)
                .bind(p.expires_at)
                .bind(p.visibility_enabled)
                .bind(&p.failure_code)
                .execute(&mut conn)
                .await
                .unwrap();
            sqlx::query(VERSION)
                .bind(generation)
                .bind(p.envelope_id.to_string())
                .execute(&mut conn)
                .await
                .unwrap();
        }};
    }
    if url.starts_with("sqlite:") {
        seed!(sqlx::SqliteConnection::connect(url).await.unwrap());
    } else {
        seed!(sqlx::PgConnection::connect(url).await.unwrap());
    }
}

/// The operator's list, and who may open it.
pub async fn operators(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "Zürich 10%").await;
    let other = team(&store, "acme").await;
    let at = OffsetDateTime::UNIX_EPOCH;
    let mut tx = store.begin().await.unwrap();
    let lock = tx.change_rights(other.account.id).await.unwrap();
    let s = Suspension {
        level: SuspensionLevel::All,
        reason: "test".into(),
        since: at,
    };
    tx.set_suspension(&lock, Some(&s)).await.unwrap();
    let all = crate::AccountSearch {
        text: None,
        suspended: false,
        day: at.date(),
        offset: 0,
        limit: 10,
    };
    let (rows, total) = tx.search_accounts(&all).await.unwrap();
    let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!((names, total), (vec!["acme", "Zürich 10%"], 2));
    assert_eq!(rows[0].suspended, Some(SuspensionLevel::All));
    assert_eq!((rows[1].suspended, rows[1].envelopes), (None, 0));
    let id = t.account.id.to_string();
    for (text, suspended, expected) in [
        ("ZÜRICH", false, 1),
        ("10%", false, 1),
        ("%", false, 1),
        ("_", false, 0),
        (id.as_str(), false, 1),
        (&id[..8], false, 0),
        ("acme", true, 1),
        ("zürich", true, 0),
    ] {
        let query = crate::AccountSearch {
            text: Some(text.into()),
            suspended,
            ..all.clone()
        };
        let (rows, total) = tx.search_accounts(&query).await.unwrap();
        assert_eq!((rows.len(), total), (expected, expected as i64), "{text}");
    }
    let second = crate::AccountSearch {
        offset: 1,
        limit: 1,
        ..all
    };
    let (rows, total) = tx.search_accounts(&second).await.unwrap();
    assert_eq!((rows[0].id, rows.len(), total), (t.account.id, 1, 2));
    let past = crate::AccountSearch {
        offset: 2,
        ..second
    };
    assert_eq!(tx.search_accounts(&past).await.unwrap(), (vec![], 2));

    let user = t.sender.id;
    assert!(!tx.is_operator(user).await.unwrap());
    assert!(tx.set_operator(user, Some(at)).await.unwrap());
    assert!(!tx.set_operator(user, Some(at + ms(5))).await.unwrap());
    assert_eq!(tx.operators().await.unwrap(), [(user, at)]);
    assert!(tx.is_operator(user).await.unwrap());
    assert!(!tx.is_operator(other.sender.id).await.unwrap());
    assert!(tx.set_operator(user, None).await.unwrap());
    assert!(!tx.set_operator(user, None).await.unwrap());
    assert!(!tx.is_operator(user).await.unwrap());
}

pub async fn hosted_accounts(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let a = t.account.id;
    let b = team(&store, "B").await.account.id;
    let at = OffsetDateTime::UNIX_EPOCH;
    let e = envelope(&t, at);
    let f = envelope(&t, at);
    put_envelope(&store, &e).await;
    put_envelope(&store, &f).await;
    let mut tx = store.begin().await.unwrap();
    let lock = tx.change_rights(a).await.unwrap();
    tx.upsert_membership(&Membership {
        account_id: a,
        user_id: t.sender.id,
        is_default: true,
        status: crate::MemberStatus::Active,
        profile: Builtin::Sender.into(),
        added_at: Some(at),
        closed_at: None,
    })
    .await
    .unwrap();
    let invitation = crate::InvitationMail {
        user: crate::DirectoryUser {
            expires: None,
            id: Uuid::new_v4().to_string(),
            name: "Sam".into(),
            email: "sam@example.test".into(),
            status: "ActivationSent".into(),
            profile: tx.profiles(a).await.unwrap()[0].id,
            added: Some(at),
            invited: true,
            elsewhere: false,
            groups: BTreeSet::new(),
        },
        nonce: "test".into(),
        hash: hash(),
        access: None,
    };
    tx.insert_invitation(&lock, &[invitation], at, true)
        .await
        .unwrap();
    assert_eq!(tx.users_in_use(a).await.unwrap(), 2);
    let field = "envelopes_per_month";
    tx.set_quota(&lock, field, Some(Some(0))).await.unwrap();
    assert_eq!(tx.account_limits(a).await.unwrap()[field], Some(0));
    tx.set_quota(&lock, field, Some(None)).await.unwrap();
    assert_eq!(tx.account_limits(a).await.unwrap()[field], None);
    let s = Suspension {
        level: SuspensionLevel::Sending,
        reason: "test".into(),
        since: at,
    };
    tx.set_suspension(&lock, Some(&s)).await.unwrap();
    assert_eq!(tx.suspension(a).await.unwrap(), Some(s.clone()));
    let all = Suspension {
        level: SuspensionLevel::All,
        ..s
    };
    tx.set_suspension(&lock, Some(&all)).await.unwrap();
    assert_eq!(tx.suspension(a).await.unwrap(), Some(all));
    tx.insert_blob_meta(&blob_meta(&t.account)).await.unwrap();
    assert_eq!(tx.stored_bytes(a).await.unwrap(), 4321);
    let zero = SendLimits {
        envelopes_per_month: Some(0),
        recipients_per_day: None,
    };
    assert_eq!(
        tx.reserve_send(a, e.id, 1, zero, at).await.unwrap(),
        EnvelopesPerMonth
    );
    let zero = SendLimits {
        envelopes_per_month: None,
        recipients_per_day: Some(0),
    };
    assert_eq!(
        tx.reserve_send(a, e.id, 1, zero, at).await.unwrap(),
        RecipientsPerDay
    );
    let limits = SendLimits {
        envelopes_per_month: Some(1),
        recipients_per_day: Some(2),
    };
    assert!(matches!(
        tx.reserve_send(b, e.id, 1, limits, at).await,
        Err(StoreError::NotFound)
    ));
    assert_eq!(
        tx.reserve_send(a, e.id, 3, limits, at).await.unwrap(),
        RecipientsPerDay
    );
    assert_eq!(
        tx.reserve_send(a, e.id, 2, limits, at).await.unwrap(),
        Counted
    );
    tx.add_recipients(a, 1, at).await.unwrap();
    assert_eq!(
        tx.reserve_send(
            a,
            f.id,
            1,
            SendLimits {
                envelopes_per_month: None,
                ..limits
            },
            at
        )
        .await
        .unwrap(),
        RecipientsPerDay
    );
    let next = at + time::Duration::DAY;
    assert_eq!(
        tx.reserve_send(a, e.id, 4, limits, next).await.unwrap(),
        AlreadyCounted
    );
    assert_eq!(
        tx.reserve_send(a, f.id, 1, limits, next).await.unwrap(),
        EnvelopesPerMonth
    );
    let u = tx.usage(a, at.date()).await.unwrap();
    assert_eq!(
        (u.month_envelopes, u.day_recipients, u.month_recipients),
        (1, 3, 3)
    );
    assert_eq!(tx.usage(a, next.date()).await.unwrap().day_recipients, 0);
    assert_eq!(
        tx.reserve_send(a, f.id, 2, limits, at + time::Duration::days(31))
            .await
            .unwrap(),
        Counted
    );
    let u = tx.usage(a, at.date()).await.unwrap();
    assert_eq!((u.total_envelopes, u.total_recipients), (2, 5));
    let rows = tx.account_metrics().await.unwrap();
    let row = &rows[&a];
    assert_eq!(
        (row.envelopes, row.recipients, row.users, row.storage),
        (2, 5, 2, 4321)
    );
    assert_eq!(row.level.as_deref(), Some("all"));
    assert_eq!(row.limits[field], None);
    let other = &rows[&b];
    assert_eq!(
        (
            other.envelopes,
            other.recipients,
            other.users,
            other.storage
        ),
        (0, 0, 0, 0)
    );
    assert!(other.level.is_none() && other.limits.is_empty());
    assert!(tx.account_limits(b).await.unwrap().is_empty());
    assert!(tx.suspension(b).await.unwrap().is_none());
    assert_eq!(
        tx.usage(b, at.date()).await.unwrap(),
        crate::AccountUsage::default()
    );
    tx.set_quota(&lock, field, None).await.unwrap();
    tx.set_suspension(&lock, None).await.unwrap();
    assert!(tx.account_limits(a).await.unwrap().is_empty());
    assert!(tx.suspension(a).await.unwrap().is_none());
}

fn signup(at: OffsetDateTime) -> Signup {
    Signup {
        id: Uuid::new_v4(),
        email: "jo@example.test".into(),
        token_hash: hash(),
        created_at: at,
        expires_at: at + time::Duration::DAY,
        used_at: None,
        provider: None,
    }
}

pub async fn hosted_signup(store: Arc<dyn Store>) {
    migrated(&store).await;
    let mut tx = store.begin().await.unwrap();
    let at = now();
    let old = signup(at);
    let mut row = signup(at);
    tx.insert_signup(&old).await.unwrap();
    let provider = SignupProvider {
        issuer: "issuer".into(),
        subject: "id".into(),
        binding: hash(),
        expires_at: plus(at, 600),
    };
    assert!(tx.set_signup_provider(old.id, &provider, at).await.unwrap());
    row.email = "Jo@example.test".into();
    tx.insert_signup(&row).await.unwrap();
    assert!(!tx.use_signup(old.id, at).await.unwrap());
    assert!(tx.signup(old.token_hash).await.unwrap().is_none());
    assert!(tx.signup(row.token_hash).await.unwrap() == Some(row.clone()));
    assert!(tx.set_signup_provider(row.id, &provider, at).await.unwrap());
    assert!(tx.signup_by_id(row.id).await.unwrap().unwrap().provider == Some(provider.clone()));
    assert!(!tx.use_signup(row.id, row.expires_at).await.unwrap());
    assert!(tx.use_signup(row.id, at).await.unwrap());
    assert!(!tx.use_signup(row.id, at).await.unwrap());
    assert!(!tx.set_signup_provider(row.id, &provider, at).await.unwrap());
    let new = signup(at);
    tx.insert_signup(&new).await.unwrap();
    assert_eq!(
        tx.signup(row.token_hash).await.unwrap().unwrap().used_at,
        Some(at)
    );
    let d = at.date();
    let key = hash();
    assert!(!tx.raise_day(d, "mail", &key, 0).await.unwrap());
    assert!(tx.raise_day(d, "mail", &key, 1).await.unwrap());
    assert!(!tx.raise_day(d, "mail", &key, 1).await.unwrap());
    assert!(tx.raise_day(d, "mail", &[], 1).await.unwrap());
    assert!(tx.raise_day(d, "accounts", &key, 1).await.unwrap());
    tx.cleanup_signups(at + time::Duration::days(3))
        .await
        .unwrap();
    assert!(tx.raise_day(d, "mail", &key, 1).await.unwrap());
    assert!(tx.signup(new.token_hash).await.unwrap().is_some());
    tx.cleanup_signups(at + time::Duration::days(8))
        .await
        .unwrap();
    assert!(tx.signup(new.token_hash).await.unwrap().is_none());
    assert!(tx.signup(row.token_hash).await.unwrap().is_none());
}

pub async fn hosted_races(store: Arc<dyn Store>) {
    migrated(&store).await;
    let t = team(&store, "A").await;
    let a = t.account.id;
    let at = OffsetDateTime::UNIX_EPOCH;
    let row = signup(at);
    let mut tx = store.begin().await.unwrap();
    tx.insert_signup(&row).await.unwrap();
    tx.commit().await.unwrap();
    for race in 0..4 {
        let gate = overlap_gate(&store);
        let left = envelope(&t, at);
        let right = envelope(&t, at);
        put_envelope(&store, &left).await;
        put_envelope(&store, &right).await;
        let compete = async |id, day| {
            let mut tx = store.begin().await.unwrap();
            if let Some(g) = &gate {
                g.wait().await;
            }
            let won = match race {
                0 | 1 => {
                    let limits = SendLimits {
                        envelopes_per_month: Some(race + 1),
                        recipients_per_day: None,
                    };
                    match tx.reserve_send(a, id, 1, limits, day).await.unwrap() {
                        Counted => true,
                        EnvelopesPerMonth => false,
                        other => panic!("{other:?}"),
                    }
                }
                2 => tx.raise_day(at.date(), "accounts", &[], 1).await.unwrap(),
                _ => tx.use_signup(row.id, at).await.unwrap(),
            };
            tx.commit().await.unwrap();
            won
        };
        let other = if race == 1 {
            at + time::Duration::DAY
        } else {
            at
        };
        let (x, y) = timeout(RACE_WAIT, async {
            tokio::join!(compete(left.id, at), compete(right.id, other))
        })
        .await
        .expect("deadlock");
        assert_ne!(x, y);
    }
}

fn window(seconds: u32, end: i64, limit: u32, returned: u32) -> CallWindow {
    CallWindow {
        seconds,
        end,
        limit,
        returned,
    }
}

pub async fn hosted_calls(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = team(&store, "A").await.account.id;
    let b = team(&store, "B").await.account.id;
    let take = async |account, windows: &[CallWindow], want| {
        let mut tx = store.begin().await.unwrap();
        let r = tx.take_calls(account, windows, want).await.unwrap();
        tx.commit().await.unwrap();
        r
    };
    let count = |end, taken, full| CallCount { end, taken, full };
    // The smallest room of the windows bounds what is granted.
    let (hour, burst) = (window(3600, 3600, 10, 0), window(30, 30, 4, 0));
    assert_eq!(
        take(a, &[hour, burst], 3).await,
        (3, vec![count(3600, 3, false), count(30, 3, false)])
    );
    assert_eq!(
        take(a, &[hour, burst], 3).await,
        (1, vec![count(3600, 4, false), count(30, 4, false)])
    );
    // A refused call counts in the windows that have room.
    assert_eq!(
        take(a, &[hour, burst], 3).await,
        (0, vec![count(3600, 5, false), count(30, 4, true)])
    );
    // Another account has its own count.
    assert_eq!(take(b, &[burst], 1).await, (1, vec![count(30, 1, false)]));
    // A new burst window starts at zero; unused calls go back to the hour.
    let burst = window(30, 60, 4, 0);
    let hour_back = window(3600, 3600, 10, 2);
    assert_eq!(
        take(a, &[hour_back, burst], 8).await,
        (4, vec![count(3600, 7, false), count(60, 4, false)])
    );
    // A process whose clock is behind counts in the open window and gives nothing back.
    let late = window(30, 30, 4, 4);
    assert_eq!(take(a, &[late], 1).await, (0, vec![count(60, 4, true)]));
    // More given back than taken stops at zero; a limit of 0 grants nothing.
    assert_eq!(
        take(a, &[window(3600, 3600, 10, 99)], 0).await,
        (0, vec![count(3600, 0, false)])
    );
    assert_eq!(
        take(a, &[window(3600, 3600, 0, 0)], 5).await,
        (0, vec![count(3600, 0, true)])
    );
    // A new hour starts at zero even with calls given back.
    assert_eq!(
        take(a, &[window(3600, 7200, 10, 3)], 10).await,
        (10, vec![count(7200, 10, false)])
    );
}

/// Two processes at once never take more calls than the limit, also when
/// the account's row doesn't exist yet.
pub async fn hosted_calls_race(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = team(&store, "A").await.account.id;
    for end in [30, 60] {
        let gate = overlap_gate(&store);
        let compete = async || {
            let mut tx = store.begin().await.unwrap();
            if let Some(g) = &gate {
                g.wait().await;
            }
            let (n, _) = tx
                .take_calls(a, &[window(3600, 3600, 100, 0), window(30, end, 3, 0)], 2)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            n
        };
        let (x, y) = timeout(RACE_WAIT, async { tokio::join!(compete(), compete()) })
            .await
            .expect("deadlock");
        assert_eq!((x.min(y), x.max(y)), (1, 2));
    }
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.take_calls(a, &[window(3600, 3600, 100, 0)], 0)
            .await
            .unwrap(),
        (
            0,
            vec![CallCount {
                end: 3600,
                taken: 6,
                full: false
            }]
        )
    );
}

pub async fn account_providers(store: Arc<dyn Store>) {
    migrated(&store).await;
    let a = team(&store, "A").await;
    let b = team(&store, "B").await;
    let at = OffsetDateTime::UNIX_EPOCH;
    let domain = crate::email_domain(&a.sender.email);
    let mut p = crate::AccountProvider {
        account: a.account.id,
        name: "Acme".into(),
        issuer: "https://login.acme.test/".into(),
        client_id: "signxline".into(),
        client_secret: signxline_core::SealedSecret {
            kek_id: "k".into(),
            sealed: vec![1, 2],
        },
        secret_in_body: true,
        required: true,
        domains: vec!["acme.test".into(), domain.clone()],
        revision: uuid::Uuid::new_v4(),
    };
    let mut tx = store.begin().await.unwrap();
    assert!(!tx.has_providers().await.unwrap());
    let lock = tx.change_rights(a.account.id).await.unwrap();
    assert!(tx.set_account_provider(&lock, &p).await.unwrap());
    tx.commit().await.unwrap();

    let mut tx = store.begin().await.unwrap();
    assert!(tx.has_providers().await.unwrap());
    p.domains.sort();
    for email in ["X@ACME.test", a.sender.email.as_str()] {
        assert_eq!(tx.provider_of(email).await.unwrap(), Some(p.clone()));
    }
    for email in ["x@sub.acme.test", "x@acme.test.example", "acme.test", ""] {
        assert_eq!(tx.provider_of(email).await.unwrap(), None, "{email}");
    }
    let users = tx.provider_users(a.account.id).await.unwrap();
    assert!(users.contains(&a.sender.id));
    assert!(tx.provider_users(b.account.id).await.unwrap().is_empty());
    // A domain has one provider.
    let lock = tx.change_rights(b.account.id).await.unwrap();
    let other = crate::AccountProvider {
        account: b.account.id,
        domains: vec!["b.test".into(), "acme.test".into()],
        ..p.clone()
    };
    assert!(!tx.set_account_provider(&lock, &other).await.unwrap());
    tx.rollback().await.unwrap();

    // Setting it again drops the domains that aren't named any more.
    let mut tx = store.begin().await.unwrap();
    let lock = tx.change_rights(a.account.id).await.unwrap();
    p.domains = vec!["new.test".into()];
    p.revision = uuid::Uuid::new_v4();
    p.required = false;
    p.secret_in_body = false;
    assert!(tx.set_account_provider(&lock, &p).await.unwrap());
    assert_eq!(tx.provider_of("x@acme.test").await.unwrap(), None);
    let found = tx.account_provider(a.account.id).await.unwrap();
    assert_eq!(found, Some(p));

    // An attempt belongs to the revision that was asked.
    let [state, request, pre] = [[1; 32], [2; 32], [3; 32]];
    let until = at + time::Duration::minutes(1);
    let [one, two] = [(); 2].map(|_| Some(uuid::Uuid::new_v4()));
    for (stored, others) in [(None, [one, two]), (one, [None, two])] {
        tx.put_oidc_attempt(state, request, pre, stored, until)
            .await
            .unwrap();
        let matches = tx.oidc_attempt_matches(state, request, pre, stored).await;
        assert!(matches.unwrap());
        for other in others {
            let matches = tx.oidc_attempt_matches(state, request, pre, other).await;
            assert!(!matches.unwrap());
        }
    }
    assert!(tx.delete_account_provider(&lock).await.unwrap());
    assert!(!tx.delete_account_provider(&lock).await.unwrap());
    assert_eq!(tx.provider_of("x@new.test").await.unwrap(), None);
    tx.commit().await.unwrap();
}
