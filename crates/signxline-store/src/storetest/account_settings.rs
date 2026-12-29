//! What an admin sets for an account (Plan 3.5 spec §9).
use super::*;

pub async fn account_rename_keeps_settings(store: Arc<dyn Store>) {
    migrated(&store).await;
    let mut a = account("A");
    put_account(&store, &a).await;
    let changed = json!({"version": 1, "settings": {"allowBulkSend": false}});
    let mut tx = store.begin().await.unwrap();
    assert_eq!(tx.lock_account_settings(a.id).await.unwrap(), a.settings);
    tx.set_account_settings(a.id, &changed).await.unwrap();
    tx.commit().await.unwrap();

    // `a` still has the settings from before the change.
    a.name = "Renamed".to_owned();
    put_account(&store, &a).await;
    let mut tx = store.begin().await.unwrap();
    let stored = tx.get_account(a.id).await.unwrap().unwrap();
    assert_eq!(stored.name, "Renamed");
    assert_eq!(stored.settings, changed);

    let nobody = AccountId::new();
    let locked = tx.lock_account_settings(nobody).await;
    assert!(matches!(locked, Err(StoreError::NotFound)), "{locked:?}");
    let set = tx.set_account_settings(nobody, &changed).await;
    assert!(matches!(set, Err(StoreError::NotFound)), "{set:?}");
}

/// Two writers that read, change and write lose nothing of each other.
pub async fn account_settings_are_locked(store: Arc<dyn Store>) {
    const ROUNDS: u64 = 25;
    async fn count(store: Arc<dyn Store>, id: AccountId, key: &str) {
        for _ in 0..ROUNDS {
            let mut tx = store.begin().await.unwrap();
            let mut settings = tx.lock_account_settings(id).await.unwrap();
            for key in [key, "both"] {
                settings[key] = json!(settings[key].as_u64().unwrap_or(0) + 1);
            }
            tx.set_account_settings(id, &settings).await.unwrap();
            let change = change(id, "test");
            tx.append_account_change(&change).await.unwrap();
            tx.commit().await.unwrap();
        }
    }
    migrated(&store).await;
    let a = account("A");
    put_account(&store, &a).await;
    tokio::join!(
        count(store.clone(), a.id, "first"),
        count(store.clone(), a.id, "second")
    );
    let mut tx = store.begin().await.unwrap();
    let settings = tx.lock_account_settings(a.id).await.unwrap();
    for (key, expected) in [("first", ROUNDS), ("second", ROUNDS), ("both", 2 * ROUNDS)] {
        assert_eq!(settings[key], expected, "{key}");
    }
    let numbers: Vec<u64> = tx
        .account_changes(a.id)
        .await
        .unwrap()
        .iter()
        .map(|(seq, _)| *seq)
        .collect();
    assert_eq!(numbers, Vec::from_iter(1..=2 * ROUNDS));
}

/// On PostgreSQL, rows that refer to the account can be added while its settings
/// are locked. SQLite has one writer anyway.
pub async fn account_lock_lets_envelopes_through(store: Arc<dyn Store>) {
    if store.driver() != Driver::Postgres {
        return;
    }
    migrated(&store).await;
    let (a, u) = (account("A"), user("ann@example.test"));
    put_account(&store, &a).await;
    put_user(&store, &u).await;
    let mut locked = store.begin().await.unwrap();
    locked.lock_account_settings(a.id).await.unwrap();
    let insert = async {
        let mut tx = store.begin().await.unwrap();
        tx.upsert_membership(&Membership {
            user_id: u.id,
            account_id: a.id,
            is_default: true,
            profile: Builtin::Sender.into(),
            status: crate::MemberStatus::Active,
            added_at: None,
            closed_at: None,
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
    };
    // Only ends a test that hangs.
    timeout(Duration::from_secs(60), insert)
        .await
        .expect("the insert waits for the lock");
    locked.commit().await.unwrap();
}

fn change(account_id: AccountId, action: &str) -> AccountChange {
    AccountChange {
        account_id,
        at: now(),
        actor: None,
        client_ip: None,
        action: action.to_owned(),
        details: json!({}),
    }
}

pub async fn account_changes_in_order(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let by_user = AccountChange {
        actor: Some((UserId::new(), "Ann".to_owned())),
        client_ip: Some("192.0.2.1".to_owned()),
        details: json!({"signDateFormat": {"old": "MM/dd/yyyy", "new": "yyyy-MM-dd"}}),
        ..change(a.id, "settings")
    };
    let by_operator = change(a.id, "settings");
    let elsewhere = change(b.id, "settings");
    let mut tx = store.begin().await.unwrap();
    for (change, seq) in [(&by_user, 1), (&by_operator, 2), (&elsewhere, 1)] {
        assert_eq!(tx.append_account_change(change).await.unwrap(), seq);
    }
    tx.commit().await.unwrap();
    let mut tx = store.begin().await.unwrap();
    assert_eq!(
        tx.account_changes(a.id).await.unwrap(),
        [(1, by_user), (2, by_operator)]
    );
    assert_eq!(tx.account_changes(b.id).await.unwrap(), [(1, elsewhere)]);
    let nobody = tx
        .append_account_change(&change(AccountId::new(), "settings"))
        .await;
    assert!(matches!(nobody, Err(StoreError::NotFound)), "{nobody:?}");
}

/// A text field without an ID.
fn field(account_id: AccountId, name: &str) -> AccountFieldRow {
    AccountFieldRow {
        account_id,
        field_id: 0,
        kind: "text".to_owned(),
        name: name.to_owned(),
        value: String::new(),
        show: false,
        required: true,
        list_items: vec![],
    }
}

pub async fn account_field_ids_not_reused(store: Arc<dyn Store>) {
    const FIRST: u32 = crate::FIRST_ACCOUNT_FIELD_ID;
    assert_eq!(FIRST, 1_000_000_000, "as the migration has it");
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let mut tx = store.begin().await.unwrap();
    for (name, id) in [("One", FIRST), ("Two", FIRST + 1)] {
        let given = tx.insert_account_field(&field(a.id, name)).await.unwrap();
        assert_eq!(given, id, "{name}");
    }
    assert!(tx.delete_account_field(a.id, FIRST + 1).await.unwrap());
    tx.commit().await.unwrap();
    // A rename of the account doesn't start again either.
    put_account(&store, &a).await;
    let mut tx = store.begin().await.unwrap();
    let given = tx.insert_account_field(&field(a.id, "Two")).await.unwrap();
    assert_eq!(given, FIRST + 2);
    // Each account counts for itself.
    let given = tx.insert_account_field(&field(b.id, "One")).await.unwrap();
    assert_eq!(given, FIRST);
    // The deleted one stays among those given out.
    let fields = tx.account_fields(a.id).await.unwrap();
    let ids: Vec<_> = fields.rows.iter().map(|f| f.field_id).collect();
    assert_eq!(ids, [FIRST, FIRST + 2]);
    assert_eq!(fields.ids, FIRST..FIRST + 3);
    // Together with what the other methods read one by one.
    let setup = tx.account_setup(a.id).await.unwrap();
    let row = tx.get_account(a.id).await.unwrap().unwrap();
    assert_eq!((setup.name, setup.settings), (row.name, row.settings));
    assert_eq!(setup.dates, tx.account_dates(a.id).await.unwrap());
    assert_eq!(setup.fields, fields);
    let none = tx.account_fields(AccountId::new()).await;
    assert!(matches!(none, Err(StoreError::NotFound)), "{none:?}");
}

pub async fn account_fields_scoped_to_account(store: Arc<dyn Store>) {
    migrated(&store).await;
    let (a, b) = (account("A"), account("B"));
    put_account(&store, &a).await;
    put_account(&store, &b).await;
    let mut tx = store.begin().await.unwrap();
    let mut ours = AccountFieldRow {
        kind: "list".to_owned(),
        value: "North".to_owned(),
        show: true,
        list_items: vec!["North".to_owned(), "South".to_owned()],
        ..field(a.id, "Region")
    };
    ours.field_id = tx.insert_account_field(&ours).await.unwrap();
    let mut theirs = field(b.id, "Region");
    theirs.field_id = tx.insert_account_field(&theirs).await.unwrap();
    assert_eq!(ours.field_id, theirs.field_id);

    theirs.name = "Area".to_owned();
    theirs.required = false;
    assert!(tx.update_account_field(&theirs).await.unwrap());
    assert_eq!(tx.account_fields(a.id).await.unwrap().rows, [ours.clone()]);
    assert_eq!(
        tx.account_fields(b.id).await.unwrap().rows,
        [theirs.clone()]
    );
    let unknown = AccountFieldRow {
        field_id: ours.field_id + 1,
        ..ours.clone()
    };
    assert!(!tx.update_account_field(&unknown).await.unwrap());
    assert!(
        tx.delete_account_field(b.id, theirs.field_id)
            .await
            .unwrap()
    );
    assert!(
        !tx.delete_account_field(b.id, theirs.field_id)
            .await
            .unwrap()
    );
    assert_eq!(tx.account_fields(a.id).await.unwrap().rows, [ours.clone()]);
    tx.commit().await.unwrap();

    // A name is there once. PostgreSQL ends the transaction with the error.
    let mut tx = store.begin().await.unwrap();
    let again = tx.insert_account_field(&field(a.id, "Region")).await;
    assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");
}
