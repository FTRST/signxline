//! Links, views, sessions, access codes, values, adoptions and mails (Plan
//! 1.5 spec §4.6, §5, §6.6, §7.3, §7.4).

use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
use signxline_core::access_code::{CodeCheck, check_code};
use signxline_core::mail::MailKind;

use super::*;
use crate::{
    AdoptedSignatureRow, CODE_CHECK_MAX, Checked, CodeAttempt, CodeLock, DELIVER_MAIL_KIND,
    LinkUse, LostCode, LostCodes, MailPlace, MailRow, MailStatus, MailTarget, RecipientAt,
    RecipientViewRow, Save, SessionGrant, Settled, SigningLinkRow, SigningSessionRow, ViewUse,
};

const IDLE: Duration = Duration::from_secs(20 * 60);
const MINUTE: i64 = 60;
const HOUR: i64 = 3600;

/// A hash of the code `right`, with the least work; another `salt`, another
/// hash.
fn code_hash(salt: &str) -> Secret {
    let params = Params::new(8, 1, 1, None).unwrap();
    let hasher = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let hash = hasher.hash_password_with_salt(b"right", format!("{salt:-<16}").as_bytes());
    Secret(hash.unwrap().to_string())
}

/// The check of the right code against `hash`, or of a wrong one.
fn check(hash: &Secret, right: bool) -> CodeCheck {
    let code = if right { "right" } else { "wrong" };
    let check = check_code(hash, &Secret(code.to_owned()));
    assert_eq!(check.is_right(), right);
    check
}

/// `n` seconds from a fixed time.
/// The recipient as the trail names them.
fn named(row: &RecipientRow) -> Actor {
    Actor::Recipient {
        guid: row.recipient_id_guid,
        name: row.name.clone(),
    }
}

fn at(n: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000 + n).unwrap()
}

/// Every store method that writes for a signer. The last two fill in the
/// envelope and need more than a session.
const SIGNER_WRITES: [&str; 8] = [
    "attempt",
    "settle",
    "read only",
    "end",
    "clear",
    "fill",
    "value",
    "adoption",
];
/// What a session that isn't asked for a code is refused.
const NO_CODE: &[&str] = &["attempt", "settle"];
const NO_CODE_FILLS_IN: &[&str] = &["attempt", "settle", "value", "adoption"];
/// What one that is asked for a code, and may not fill in, is refused.
const ASKED: &[&str] = &["settle", "value", "adoption"];

/// Runs `$body` in a transaction of its own named `$tx`, and commits it.
macro_rules! tx {
    ($s:expr, $tx:ident => $body:expr) => {{
        let mut $tx = $s.store.begin().await.unwrap();
        let out = $body.await.unwrap();
        $tx.commit().await.unwrap();
        out
    }};
}

/// A sent envelope with a document and two signers, the first of whom has
/// opened it.
struct Signing {
    store: Arc<dyn Store>,
    team: Team,
    envelope: EnvelopeRow,
    first: RecipientRow,
    second: RecipientRow,
}

async fn signing(store: Arc<dyn Store>) -> Signing {
    migrated(&store).await;
    let team = team(&store, "A").await;
    let envelope = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        status: EnvelopeStatus::Sent,
        ..envelope(&team, at(0))
    };
    let first = RecipientRow {
        template_required: None,
        status: RecipientStatus::Delivered,
        ..recipient(envelope.id, 1, 1)
    };
    let second = RecipientRow {
        template_required: None,
        status: RecipientStatus::Sent,
        ..recipient(envelope.id, 2, 1)
    };
    put_envelope(&store, &envelope).await;
    let s = Signing {
        store,
        team,
        envelope,
        first,
        second,
    };
    for r in [&s.first, &s.second] {
        s.insert(r).await;
    }
    let blob = blob_meta(&s.team.account);
    tx!(s, tx => tx.insert_blob_meta(&blob));
    let row = document(s.envelope.id, 1, 1, &blob);
    let v = s.team.sender();
    assert!(
        tx!(s, tx => tx.insert_document(s.account(), &v, s.envelope.id, &row, crate::EnvelopeKind::Envelope))
    );
    s
}

impl Signing {
    fn account(&self) -> AccountId {
        self.team.account.id
    }

    async fn insert(&self, r: &RecipientRow) {
        let v = self.team.sender();
        assert!(
            tx!(self, tx => tx.insert_recipient(self.account(), &v, self.envelope.id, r, crate::EnvelopeKind::Envelope))
        );
    }

    async fn remove(&self, recipient_id: u32) {
        let v = self.team.sender();
        assert!(
            tx!(self, tx => tx.delete_recipient(self.account(), &v, self.envelope.id, recipient_id, crate::EnvelopeKind::Envelope))
        );
    }

    /// The recipient's row as stored.
    async fn read(&self, recipient_id: u32) -> RecipientRow {
        let v = self.team.sender();
        tx!(self, tx => tx.recipients(self.account(), &v, self.envelope.id, crate::EnvelopeKind::Envelope))
            .into_iter()
            .find(|r| r.recipient_id == recipient_id)
            .unwrap()
    }

    /// Changes the recipient's row, as an envelope write does.
    async fn change(&self, recipient_id: u32, change: impl FnOnce(&mut RecipientRow)) {
        let mut row = self.read(recipient_id).await;
        change(&mut row);
        let v = self.team.sender();
        assert!(
            tx!(self, tx => tx.update_recipient(self.account(), &v, self.envelope.id, &row, crate::EnvelopeKind::Envelope))
        );
    }

    /// Where the recipient is now.
    async fn at(&self, recipient_id: u32) -> RecipientAt {
        let row = self.read(recipient_id).await;
        RecipientAt {
            account: self.account(),
            envelope: self.envelope.id,
            recipient: recipient_id,
            guid: row.recipient_id_guid,
            auth_version: row.auth_version,
        }
    }

    async fn link(&self, recipient_id: u32) -> SigningLinkRow {
        let r = self.read(recipient_id).await;
        let link = SigningLinkRow {
            member: None,
            token_hash: hash(),
            guid: r.recipient_id_guid,
            link_version: r.link_version,
            created_at: at(0),
            expires_at: at(HOUR),
        };
        tx!(self, tx => tx.insert_signing_link(&link));
        link
    }

    async fn follows(&self, link: &SigningLinkRow, now: OffsetDateTime) -> Option<RecipientAt> {
        match self.open(link, now).await {
            LinkUse::Opened(_, at) => Some(at),
            LinkUse::Ended | LinkUse::Unknown => None,
        }
    }

    async fn view(&self, recipient_id: u32) -> RecipientViewRow {
        let r = self.at(recipient_id).await;
        let view = RecipientViewRow {
            token_hash: hash(),
            guid: r.guid,
            auth_version: r.auth_version,
            return_url: "https://app.example/back?x=1".to_owned(),
            frame_ancestors: vec!["https://app.example".to_owned()],
            authentication: json!({ "method": "password", "note": "\u{0}" }),
            created_at: at(0),
            expires_at: at(5 * MINUTE),
            used_at: None,
        };
        tx!(self, tx => tx.insert_recipient_view(&view));
        view
    }

    /// A session opened at `at(0)`, by `view` or by a link, or by a view if a
    /// link can't be.
    async fn session(
        &self,
        recipient_id: u32,
        view: Option<&RecipientViewRow>,
    ) -> SigningSessionRow {
        if view.is_none() {
            let link = self.link(recipient_id).await;
            if let LinkUse::Opened(session, _) = self.open(&link, at(0)).await {
                return *session;
            }
        }
        let own = match view {
            Some(view) => view.clone(),
            None => self.view(recipient_id).await,
        };
        match self.open_view(own.token_hash, at(0)).await {
            ViewUse::Opened(_, session, _) => *session,
            other => panic!("{other:?}"),
        }
    }

    async fn holds(
        &self,
        s: &SigningSessionRow,
        now: OffsetDateTime,
    ) -> Option<(SigningSessionRow, RecipientAt)> {
        tx!(self, tx => tx.signing_session(s.id, s.secret_hash, IDLE, now))
    }

    async fn grant(&self, recipient_id: u32, s: &SigningSessionRow) -> SessionGrant {
        SessionGrant {
            member: s.member,
            hold: s.hold,
            session: s.id,
            secret_hash: s.secret_hash,
            at: self.at(recipient_id).await,
        }
    }

    async fn insert_tab(&self, tab: &TabRow) {
        let v = self.team.sender();
        assert!(
            tx!(self, tx => tx.insert_tab(self.account(), &v, self.envelope.id, tab, crate::EnvelopeKind::Envelope))
        );
    }

    /// The tab as stored.
    async fn tab(&self, tab_id: TabId) -> TabRow {
        let v = self.team.sender();
        tx!(self, tx => tx.tabs(self.account(), &v, self.envelope.id, crate::EnvelopeKind::Envelope, &TabFilter::default()))
            .into_iter()
            .find(|t| t.tab_id == tab_id)
            .unwrap()
    }

    /// A new text tab of the recipient, not stored.
    fn text_tab(&self, recipient_id: u32) -> TabRow {
        TabRow {
            recipient_id,
            ..fixed_tab(self.envelope.id, TabType::Text, 1, 1)
        }
    }

    /// The ID of a new field of the recipient; of none if there is no such
    /// recipient.
    async fn field(&self, recipient_id: u32) -> Uuid {
        let v = self.team.sender();
        let rows = tx!(self, tx => tx.recipients(self.account(), &v, self.envelope.id, crate::EnvelopeKind::Envelope));
        let tab = self.text_tab(recipient_id);
        if rows.iter().any(|r| r.recipient_id == recipient_id) {
            self.insert_tab(&tab).await;
        }
        tab.tab_id.0
    }

    async fn save(
        &self,
        grant: &SessionGrant,
        field: Uuid,
        seq: u64,
        value: Option<serde_json::Value>,
    ) -> Save {
        tx!(self, tx => tx.put_signing_value(grant, IDLE, at(1), field, seq, value.as_ref()))
    }

    async fn values(&self, at: &RecipientAt) -> Vec<(Uuid, serde_json::Value)> {
        tx!(self, tx => tx.signing_values(at))
    }

    /// A grant of a new session, opened at `at(0)`.
    async fn come_in(&self, recipient_id: u32) -> SessionGrant {
        let session = self.session(recipient_id, None).await;
        self.grant(recipient_id, &session).await
    }

    /// The same for one opened at `now`, by a view.
    async fn come_in_at(&self, recipient_id: u32, now: OffsetDateTime) -> SessionGrant {
        let view = RecipientViewRow {
            token_hash: hash(),
            expires_at: now + time::Duration::minutes(5),
            ..self.view(recipient_id).await
        };
        tx!(self, tx => tx.insert_recipient_view(&view));
        let ViewUse::Opened(_, session, at) = self.open_view(view.token_hash, now).await else {
            panic!("it opens");
        };
        SessionGrant {
            member: None,
            hold: None,
            session: session.id,
            secret_hash: session.secret_hash,
            at,
        }
    }

    async fn try_code(&self, grant: &SessionGrant, now: OffsetDateTime) -> CodeAttempt {
        tx!(self, tx => tx.begin_code_attempt(grant, IDLE, now))
    }

    /// The number of an attempt that is allowed, as the `nth` in a row.
    async fn begin(&self, grant: &SessionGrant, now: OffsetDateTime, nth: u32) -> u64 {
        match self.try_code(grant, now).await {
            CodeAttempt::Allowed {
                attempt, number, ..
            } => {
                assert_eq!(attempt, nth);
                number
            }
            other => panic!("{nth}: {other:?}"),
        }
    }

    async fn settle(
        &self,
        grant: &SessionGrant,
        now: OffsetDateTime,
        number: u64,
        right: bool,
    ) -> Settled {
        let hash = self.read(grant.at.recipient).await.access_code_hash;
        let check = check(&hash.unwrap_or_else(|| code_hash("none")), right);
        self.settle_as(grant, now, number, &check).await
    }

    async fn settle_as(
        &self,
        grant: &SessionGrant,
        now: OffsetDateTime,
        number: u64,
        check: &CodeCheck,
    ) -> Settled {
        tx!(self, tx => tx.settle_code_attempt(grant, IDLE, now, number, check))
    }

    /// Begins five attempts, the only ones in a row.
    async fn five(&self, grant: &SessionGrant, now: OffsetDateTime) -> Vec<u64> {
        let mut numbers = Vec::new();
        for nth in 1..=5 {
            numbers.push(self.begin(grant, now, nth).await);
        }
        numbers
    }

    async fn settle_lost(&self, at: &RecipientAt, now: OffsetDateTime) -> LostCodes {
        tx!(self, tx => tx.settle_lost_codes(at, now))
    }

    /// The lock of recipient 1, as they are, that began at `began_at`.
    async fn lock_of_1(&self, began_at: OffsetDateTime) -> CodeLock {
        let row = self.read(1).await;
        CodeLock {
            by: named(&row),
            auth_version: row.auth_version,
            began_at,
        }
    }

    async fn with_lost(&self, now: OffsetDateTime) -> Vec<RecipientAt> {
        tx!(self, tx => tx.recipients_with_lost_codes(now, 10))
    }

    /// Gives the right code, as the first attempt in a row.
    async fn give_code(&self, grant: &SessionGrant, now: OffsetDateTime) {
        self.give_code_as(grant, now, 1).await;
    }

    async fn give_code_as(&self, grant: &SessionGrant, now: OffsetDateTime, nth: u32) {
        let number = self.begin(grant, now, nth).await;
        assert_eq!(self.settle(grant, now, number, true).await, Settled::Right);
    }

    async fn locked_until(&self, at: &RecipientAt, now: OffsetDateTime) -> Option<OffsetDateTime> {
        tx!(self, tx => tx.code_locked_until(at, now))
    }

    /// Sets an access code: the right one is always `right`, its hash another
    /// with each `salt`.
    async fn set_code(&self, recipient_id: u32, salt: &str) {
        let hash = Some(code_hash(salt));
        self.change(recipient_id, |r| r.access_code_hash = hash)
            .await;
    }

    async fn set_envelope(&self, change: impl FnOnce(&mut EnvelopeRow)) {
        let v = self.team.sender();
        let id = self.envelope.id;
        let mut row =
            tx!(self, tx => tx.get_envelope(self.account(), id, &v, crate::EnvelopeKind::Envelope))
                .unwrap();
        change(&mut row);
        let version = row.version;
        assert!(tx!(self, tx => tx.update_envelope_if_version(self.account(), &v, &row, version)));
    }

    async fn open(&self, link: &SigningLinkRow, now: OffsetDateTime) -> LinkUse {
        tx!(self, tx => tx.open_signing_link(link.token_hash, Uuid::new_v4(), hash(), now))
    }

    async fn open_view(&self, token_hash: [u8; 32], now: OffsetDateTime) -> ViewUse {
        tx!(self, tx => tx.open_recipient_view(token_hash, Uuid::new_v4(), hash(), now))
    }

    /// A new blob of the account, and an adoption of it by `guid`, not stored.
    async fn adoption(&self, guid: RecipientIdGuid) -> AdoptedSignatureRow {
        let blob = blob_meta(&self.team.account);
        tx!(self, tx => tx.insert_blob_meta(&blob));
        AdoptedSignatureRow {
            id: Uuid::new_v4(),
            guid,
            initials: false,
            method: "drawn".to_owned(),
            font: None,
            blob: blob.id,
            sha256: hash(),
            created_at: at(0),
        }
    }

    async fn adopt(&self, grant: &SessionGrant, adopted: &AdoptedSignatureRow) {
        let done = tx!(self, tx => tx.insert_adopted_signature(grant, IDLE, at(1), adopted));
        assert_eq!(done, Checked::Done);
    }

    async fn end(&self, grant: &SessionGrant, now: OffsetDateTime) {
        let done = tx!(self, tx => tx.end_signing_session(grant, IDLE, now));
        assert_eq!(done, Checked::Done);
    }

    async fn clear(&self, grant: &SessionGrant) {
        let done = tx!(self, tx => tx.delete_signing_values(grant, IDLE, at(1)));
        assert_eq!(done, Checked::Done);
    }

    /// Whether the blob still has its row, without which the sweep deletes its
    /// object.
    async fn kept(&self, blob: BlobId) -> bool {
        let present = tx!(self, tx => tx.blob_ids_present(&[(self.account(), blob)]));
        present.contains(&blob)
    }

    /// Which of the signer's writes are refused at `now`, each tried in a
    /// transaction that is rolled back.
    async fn refused(&self, grant: &SessionGrant, now: OffsetDateTime) -> Vec<&'static str> {
        let adopted = self.adoption(grant.at.guid).await;
        let value = json!("x");
        let check = check(&code_hash("h"), true);
        let mut out = Vec::new();
        for what in SIGNER_WRITES {
            let field = self.field(grant.at.recipient).await;
            let mut tx = self.store.begin().await.unwrap();
            let refused = match what {
                "attempt" => {
                    let tried = tx.begin_code_attempt(grant, IDLE, now).await.unwrap();
                    tried == CodeAttempt::Refused
                }
                "settle" => {
                    let settled = tx.settle_code_attempt(grant, IDLE, now, 1, &check).await;
                    settled.unwrap() == Settled::Refused
                }
                "read only" => {
                    tx.grant_read_only(grant, IDLE, now).await.unwrap() == Checked::Refused
                }
                "end" => {
                    let ended = tx.end_signing_session(grant, IDLE, now).await;
                    ended.unwrap() == Checked::Refused
                }
                "clear" => {
                    let cleared = tx.delete_signing_values(grant, IDLE, now).await;
                    cleared.unwrap() == Checked::Refused
                }
                "fill" => {
                    let filled = tx.fill_tabs(grant, IDLE, now, &[]).await;
                    filled.unwrap() == Checked::Refused
                }
                "value" => {
                    let saved = tx.put_signing_value(grant, IDLE, now, field, 1, Some(&value));
                    saved.await.unwrap() == Save::Refused
                }
                _ => {
                    let stored = tx.insert_adopted_signature(grant, IDLE, now, &adopted);
                    stored.await.unwrap() == Checked::Refused
                }
            };
            tx.rollback().await.unwrap();
            if refused {
                out.push(what);
            }
        }
        out
    }

    async fn queue(&self, to: MailTarget, kind: MailKind) -> MailRow {
        let mail = MailRow {
            whatsapp: false,
            channel: signxline_core::mail::Channel::Email,
            notice: None,
            carries_warning: false,
            id: Uuid::new_v4(),
            to,
            kind,
            status: MailStatus::Queued,
        };
        tx!(self, tx => tx.insert_mail(&mail));
        mail
    }

    async fn invited(&self) -> HashSet<RecipientIdGuid> {
        tx!(self, tx => tx.invited_recipients(self.account(), self.envelope.id))
            .into_iter()
            .map(|(id, member)| {
                assert!(member.is_none());
                id
            })
            .collect()
    }
}

pub(super) async fn view_opens_once(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let view = s.view(1).await;
    assert_eq!(
        tx!(s, tx => tx.recipient_view(view.token_hash)),
        Some(view.clone())
    );
    let gate = overlap_gate(&s.store);
    let tasks: Vec<_> = (0..2)
        .map(|_| {
            let (store, gate, hash) = (s.store.clone(), gate.clone(), view.token_hash);
            tokio::spawn(async move {
                let mut tx = store.begin().await.unwrap();
                if let Some(gate) = gate {
                    gate.wait().await;
                }
                let used = tx
                    .open_recipient_view(hash, Uuid::new_v4(), [7; 32], at(10))
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
                used
            })
        })
        .collect();
    let used = RecipientViewRow {
        used_at: Some(at(10)),
        ..view
    };
    let mut results = Vec::new();
    for task in tasks {
        results.push(timeout(RACE_WAIT, task).await.expect("deadlock").unwrap());
    }
    let spent = ViewUse::Spent(used.clone());
    assert_eq!(results.iter().filter(|r| **r == spent).count(), 1);
    results.retain(|r| *r != spent);
    let [ViewUse::Opened(view, session, here)] = &results[..] else {
        panic!("{results:?}");
    };
    assert_eq!((&**view, *here), (&used, s.at(1).await));
    assert_eq!(session.view, Some(used.token_hash));
    assert_eq!((session.secret_hash, session.created_at), ([7; 32], at(10)));
    assert!(!session.access_ok && !session.read_only);
    let held = s.holds(session, at(10)).await;
    assert_eq!(held, Some(((**session).clone(), *here)));

    let late = s.view(1).await;
    assert_eq!(
        s.open_view(late.token_hash, late.expires_at).await,
        ViewUse::Spent(late)
    );
    assert_eq!(s.open_view(hash(), at(0)).await, ViewUse::Unknown);
    assert_eq!(tx!(s, tx => tx.recipient_view(hash())), None);
}

/// A view that opens when there is nothing left to sign gives the right to
/// read only.
pub(super) async fn a_late_view_only_reads(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let reads_only = async || {
        let view = s.view(1).await;
        match s.open_view(view.token_hash, at(1)).await {
            ViewUse::Opened(_, session, _) => session.read_only,
            other => panic!("{other:?}"),
        }
    };
    for (status, over) in [
        (RecipientStatus::Created, false),
        (RecipientStatus::Sent, false),
        (RecipientStatus::Delivered, false),
        (RecipientStatus::Completed, true),
    ] {
        s.change(1, |r| r.status = status).await;
        assert_eq!(reads_only().await, over, "{status:?}");
    }
    s.change(1, |r| r.status = RecipientStatus::Sent).await;
    for (status, over) in [
        (EnvelopeStatus::Delivered, false),
        (EnvelopeStatus::Completed, true),
        (EnvelopeStatus::Declined, true),
        (EnvelopeStatus::Voided, true),
    ] {
        s.set_envelope(|e| e.status = status).await;
        assert_eq!(reads_only().await, over, "{status:?}");
    }
}

pub(super) async fn link_follows_the_address(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let (one, two) = (s.link(1).await, s.link(1).await);
    let here = s.at(1).await;
    for link in [&one, &two] {
        assert_eq!(s.follows(link, at(1)).await, Some(here));
    }
    assert_eq!(s.follows(&one, one.expires_at).await, None);
    // A new access code doesn't end a link.
    s.change(1, |r| r.access_code_hash = Some(code_hash("h")))
        .await;
    assert_eq!(
        s.follows(&one, at(1)).await.map(|at| at.auth_version),
        Some(2)
    );

    let email = s.first.email.clone();
    s.change(1, |r| r.email = "new@example.test".to_owned())
        .await;
    assert_eq!(s.follows(&one, at(1)).await, None);
    s.change(1, |r| r.email = email).await;
    assert_eq!(s.follows(&one, at(1)).await, None);

    let link = s.link(1).await;
    assert!(s.follows(&link, at(1)).await.is_some());
    s.change(1, |r| r.client_user_id = Some("c".to_owned()))
        .await;
    assert_eq!(s.follows(&link, at(1)).await, None);
    // Not even one made for the recipient as they are now.
    let embedded = s.link(1).await;
    assert_eq!(s.follows(&embedded, at(1)).await, None);
    s.change(1, |r| r.client_user_id = None).await;
    assert_eq!(s.follows(&link, at(1)).await, None);

    let link = s.link(1).await;
    s.remove(1).await;
    assert_eq!(s.follows(&link, at(1)).await, None);
    s.insert(&recipient(s.envelope.id, 1, 1)).await;
    assert_eq!(s.follows(&link, at(1)).await, None);
}

/// Voiding, declining or completing the envelope ends its links, and so does
/// the end of the signer's part. A link that would be good for nothing else is
/// unknown even then.
pub(super) async fn a_link_ends_with_its_purpose(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let link = s.link(1).await;
    for status in [
        RecipientStatus::Created,
        RecipientStatus::Sent,
        RecipientStatus::Delivered,
    ] {
        s.change(1, |r| r.status = status).await;
        let LinkUse::Opened(session, here) = s.open(&link, at(1)).await else {
            panic!("{status:?}");
        };
        assert_eq!(here, s.at(1).await);
        assert_eq!((session.created_at, session.view), (at(1), None));
        assert!(!session.access_ok && !session.read_only);
        assert_eq!(s.holds(&session, at(1)).await, Some((*session, here)));
    }
    s.change(1, |r| r.status = RecipientStatus::Completed).await;
    assert_eq!(s.open(&link, at(1)).await, LinkUse::Ended);
    s.change(1, |r| r.status = RecipientStatus::Sent).await;
    for status in [
        EnvelopeStatus::Voided,
        EnvelopeStatus::Declined,
        EnvelopeStatus::Completed,
    ] {
        for folder in [Folder::SentItems, Folder::RecycleBin] {
            s.set_envelope(|e| (e.status, e.folder) = (status, folder))
                .await;
            assert_eq!(s.open(&link, at(1)).await, LinkUse::Ended, "{status:?}");
        }
        let late = s.open(&link, link.expires_at).await;
        assert_eq!(late, LinkUse::Unknown);
        for status in [EnvelopeStatus::Sent, EnvelopeStatus::Delivered] {
            s.set_envelope(|e| (e.status, e.folder) = (status, Folder::SentItems))
                .await;
            assert!(s.follows(&link, at(1)).await.is_some(), "{status:?}");
        }
    }
    assert_eq!(s.open(&link, link.expires_at).await, LinkUse::Unknown);
    s.change(1, |r| r.email = "new@example.test".to_owned())
        .await;
    assert_eq!(s.open(&link, at(1)).await, LinkUse::Unknown);
    s.set_envelope(|e| e.status = EnvelopeStatus::Voided).await;
    assert_eq!(s.open(&link, at(1)).await, LinkUse::Unknown);
    let stranger = SigningLinkRow {
        token_hash: hash(),
        ..link
    };
    assert_eq!(s.open(&stranger, at(1)).await, LinkUse::Unknown);
}

/// Whichever of a void and a link's opening commits second sees the first.
pub(super) async fn a_void_and_a_link_overlap(store: Arc<dyn Store>) {
    if store.driver() == Driver::Sqlite {
        // One writer at a time: nothing overlaps.
        return;
    }
    let s = signing(store).await;
    let (a, v, e) = (s.account(), s.team.sender(), s.envelope.id);
    let link = s.link(1).await;
    // Long enough for a statement that doesn't wait.
    let waits = Duration::from_millis(300);
    let voided = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        status: EnvelopeStatus::Voided,
        ..s.envelope.clone()
    };

    // The link first: the void waits, and leaves the session.
    let mut opening = s.store.begin().await.unwrap();
    let opened = opening.open_signing_link(link.token_hash, Uuid::new_v4(), hash(), at(1));
    let LinkUse::Opened(session, _) = opened.await.unwrap() else {
        panic!("it opens");
    };
    let voiding = async {
        let mut tx = s.store.begin().await.unwrap();
        let won = tx.update_envelope_if_version(a, &v, &voided, 1).await;
        // What a rolled-back void has seen.
        let held = tx.signing_session(session.id, session.secret_hash, IDLE, at(1));
        let seen = held.await.unwrap().is_some();
        tx.rollback().await.unwrap();
        (won.unwrap(), seen)
    };
    tokio::pin!(voiding);
    assert!(timeout(waits, &mut voiding).await.is_err(), "no wait");
    opening.commit().await.unwrap();
    let done = timeout(RACE_WAIT, voiding).await.expect("deadlock");
    assert_eq!(done, (true, true));

    // The void first: the opening waits, and finds the link ended.
    let mut voiding = s.store.begin().await.unwrap();
    assert!(
        voiding
            .lock_envelope(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    let won = voiding.update_envelope_if_version(a, &v, &voided, 1).await;
    assert!(won.unwrap());
    let opening = s.open(&link, at(1));
    tokio::pin!(opening);
    assert!(timeout(waits, &mut opening).await.is_err(), "no wait");
    voiding.commit().await.unwrap();
    let opened = timeout(RACE_WAIT, opening).await.expect("deadlock");
    assert_eq!(opened, LinkUse::Ended);
}

impl Signing {
    /// The first recipient becomes a guest of the account's `other` member.
    async fn hosted(&self) -> crate::Host {
        let member = crate::Membership {
            user_id: self.team.other.id,
            account_id: self.account(),
            is_default: true,
            profile: crate::Builtin::Sender.into(),
            status: crate::MemberStatus::Active,
            added_at: None,
            closed_at: None,
        };
        tx!(self, tx => tx.upsert_membership(&member));
        let host = crate::Host {
            user: self.team.other.id,
            name: self.team.other.name.clone(),
            email: self.team.other.email.clone(),
            handed_at: None,
            confirmed_at: None,
        };
        let row = host.clone();
        self.change(1, |r| {
            r.email = String::new();
            r.host = Some(row);
        })
        .await;
        assert!(self.read(1).await.host == Some(host.clone()));
        host
    }

    async fn hand_over(&self, grant: &SessionGrant) -> Option<SessionGrant> {
        let (id, secret) = (Uuid::new_v4(), hash());
        let given = tx!(self, tx => tx.hand_over(grant, id, secret, IDLE, at(1)));
        given.map(|(session, at)| {
            assert!(!session.host && session.id == id);
            SessionGrant {
                member: None,
                hold: None,
                session: id,
                secret_hash: secret,
                at,
            }
        })
    }

    async fn acts(&self, grant: &SessionGrant) -> bool {
        tx!(self, tx => tx.granted_session(grant, IDLE, at(1))).is_some()
    }
}

pub(super) async fn a_host_hands_over_once(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.hosted().await;
    let own = s.text_tab(1);
    s.insert_tab(&own).await;
    let field = own.tab_id.0;
    let (one, two) = (s.session(1, None).await, s.view(1).await);
    let two = s.session(1, Some(&two)).await;
    let unused = s.view(1).await;
    assert!(one.host && two.host);
    let (first, second) = (s.grant(1, &one).await, s.grant(1, &two).await);
    // The host acts for nobody.
    assert!(!s.acts(&first).await);
    assert!(tx!(s, tx => tx.host_session(&first, IDLE, at(1))).is_some());
    let given = json!("x");
    let refused = s.save(&first, field, 1, Some(given.clone())).await;
    assert_eq!(refused, Save::Refused);

    let guest = s.hand_over(&first).await.unwrap();
    for host in [&first, &second] {
        assert!(s.hand_over(host).await.is_none());
        assert!(tx!(s, tx => tx.host_session(host, IDLE, at(1))).is_none());
    }
    assert!(!matches!(
        s.open_view(unused.token_hash, at(1)).await,
        ViewUse::Opened(..)
    ));
    assert!(s.acts(&guest).await && s.hand_over(&guest).await.is_none());

    // Nothing is filled in before the guest has said who they are.
    let refused = s.save(&guest, field, 1, Some(given.clone())).await;
    assert_eq!(refused, Save::Refused);
    let confirm = async || tx!(s, tx => tx.confirm_guest(&guest, IDLE, at(1)));
    assert_eq!(confirm().await, Checked::Done);
    assert_eq!(confirm().await, Checked::Refused);
    // They haven't opened the documents, whoever did before them.
    assert_eq!(s.read(1).await.status, RecipientStatus::Sent);
    let refused = s.save(&guest, field, 1, Some(given.clone())).await;
    assert_eq!(refused, Save::Refused);
    s.change(1, |r| r.status = RecipientStatus::Delivered).await;
    let saved = s.save(&guest, field, 1, Some(given)).await;
    assert_eq!(saved, Save::Saved);
    let host = s.read(1).await.host.unwrap();
    assert_eq!(
        (host.handed_at, host.confirmed_at),
        (Some(at(1)), Some(at(1)))
    );

    // An ordinary change leaves the visit alone, a new code ends it.
    s.change(1, |r| r.note = Some("n".to_owned())).await;
    assert!(s.acts(&guest).await);
    s.change(1, |r| r.access_code_hash = Some(code_hash("1")))
        .await;
    assert!(!s.acts(&guest).await);
    let host = s.read(1).await.host.unwrap();
    assert_eq!((host.handed_at, host.confirmed_at), (None, None));

    // The link still leads the host in. The next guest gives the code first.
    let again = s.grant(1, &s.session(1, None).await).await;
    let guest = s.hand_over(&again).await.unwrap();
    let confirmed = tx!(s, tx => tx.confirm_guest(&guest, IDLE, at(1)));
    assert_eq!(confirmed, Checked::Refused);
}

pub(super) async fn a_host_who_leaves_ends_the_visit(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.hosted().await;
    let host = s.grant(1, &s.session(1, None).await).await;
    let guest = s.hand_over(&host).await.unwrap();
    let other = &s.team.other;
    for change in [
        |u: &mut User| u.status = UserStatus::Disabled,
        |u: &mut User| u.name = "Married".to_owned(),
        |u: &mut User| u.email = "moved@example.test".to_owned(),
    ] {
        let mut user = other.clone();
        change(&mut user);
        put_user(&s.store, &user).await;
        assert!(!s.acts(&guest).await);
        put_user(&s.store, other).await;
        assert!(s.acts(&guest).await);
    }
    let mut member = tx!(s, tx => tx.memberships_for_user(other.id)).remove(0);
    member.status = crate::MemberStatus::Closed;
    tx!(s, tx => tx.upsert_membership(&member));
    assert!(!s.acts(&guest).await);
    member.status = crate::MemberStatus::Active;
    tx!(s, tx => tx.upsert_membership(&member));
    assert!(s.acts(&guest).await);
    tx!(s, tx => tx.delete_membership(other.id, s.account()));
    assert!(!s.acts(&guest).await);
}

pub(super) async fn changes_end_sessions_and_views(store: Arc<dyn Store>) {
    let s = signing(store).await;
    type Change = fn(&mut RecipientRow);
    // What changes, whether that ends sessions, and whether the acceptance of
    // the disclosure goes too.
    let changes: [(&str, Change, bool, bool); 12] = [
        ("name", |r| r.name = "New".to_owned(), true, true),
        (
            "email",
            |r| r.email = "n@example.test".to_owned(),
            true,
            true,
        ),
        (
            "client set",
            |r| r.client_user_id = Some("1".to_owned()),
            true,
            true,
        ),
        (
            "client changed",
            |r| r.client_user_id = Some("2".to_owned()),
            true,
            true,
        ),
        ("client cleared", |r| r.client_user_id = None, true, true),
        (
            "code changed",
            |r| r.access_code_hash = Some(code_hash("2")),
            true,
            false,
        ),
        ("code cleared", |r| r.access_code_hash = None, true, false),
        (
            "code set",
            |r| r.access_code_hash = Some(code_hash("1")),
            true,
            false,
        ),
        ("note", |r| r.note = Some("n".to_owned()), false, false),
        ("order", |r| r.routing_order = 5, false, false),
        (
            "status",
            |r| r.status = RecipientStatus::Completed,
            false,
            false,
        ),
        ("nothing", |_| {}, false, false),
    ];
    s.set_code(1, "0").await;
    let accepted = json!({ "language": "en", "hash": "00" });
    for (what, change, ends, forgets) in changes {
        s.change(1, |r| r.disclosure = Some(accepted.clone())).await;
        let before = s.read(1).await;
        assert_eq!(before.disclosure, Some(accepted.clone()), "{what}");
        let (session, view) = (s.session(1, None).await, s.view(1).await);
        assert!(s.holds(&session, at(1)).await.is_some(), "{what}");
        let grant = s.grant(1, &session).await;
        for _ in 0..3 {
            s.try_code(&grant, at(1)).await;
        }

        s.change(1, change).await;
        let after = s.read(1).await;
        assert_eq!(
            after.auth_version,
            before.auth_version + u32::from(ends),
            "{what}"
        );
        assert_eq!(after.disclosure.is_none(), forgets, "{what}");
        assert_eq!(s.holds(&session, at(2)).await.is_none(), ends, "{what}");
        let used = s.open_view(view.token_hash, at(2)).await;
        assert_eq!(matches!(used, ViewUse::Spent(_)), ends, "{what}: {used:?}");
        // The count of wrong codes starts again with who is asked for one.
        let next = s.come_in(1).await;
        if after.access_code_hash.is_some() {
            let number = s.begin(&next, at(3), if ends { 1 } else { 4 }).await;
            assert_eq!(s.settle(&next, at(3), number, true).await, Settled::Right);
        } else {
            assert_eq!(s.try_code(&next, at(3)).await, CodeAttempt::Refused);
        }
    }

    // A new code lifts the lock.
    let old = s.come_in(1).await;
    let mut right = 0;
    for nth in 1..=5 {
        right = s.begin(&old, at(4), nth).await;
    }
    assert!(matches!(
        s.try_code(&old, at(5)).await,
        CodeAttempt::Locked { .. }
    ));
    let hash = s.read(1).await.access_code_hash.unwrap();
    s.set_code(1, "3").await;
    let new = s.come_in(1).await;
    s.begin(&new, at(6), 1).await;
    // The right old code says nothing about the new one.
    let check = check(&hash, true);
    let settled = s.settle_as(&old, at(6), right, &check).await;
    assert_eq!(settled, Settled::Over);
    let session = tx!(s, tx => tx.session_for_redirect(old.session, old.secret_hash));
    let (session, now) = session.unwrap();
    assert!(!session.access_ok);
    // Where its recipient is now.
    assert_eq!(now, new.at);
    s.begin(&new, at(7), 2).await;
}

pub(super) async fn parallel_codes_all_count(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    s.set_code(2, "h").await;
    let here = s.come_in(1).await;
    // As in `overlap_gate`: on SQLite the transactions can't overlap.
    let gate = (s.store.driver() == Driver::Postgres).then(|| Arc::new(Barrier::new(8)));
    let tasks: Vec<_> = (0..8)
        .map(|_| {
            let (store, gate) = (s.store.clone(), gate.clone());
            tokio::spawn(async move {
                let mut tx = store.begin().await.unwrap();
                if let Some(gate) = gate {
                    gate.wait().await;
                }
                let attempt = tx.begin_code_attempt(&here, IDLE, at(0)).await.unwrap();
                tx.commit().await.unwrap();
                attempt
            })
        })
        .collect();
    let mut attempts = Vec::new();
    let mut locked = 0;
    let until = at(15 * MINUTE);
    for task in tasks {
        match timeout(RACE_WAIT, task).await.expect("deadlock").unwrap() {
            CodeAttempt::Allowed { attempt, .. } => attempts.push(attempt),
            CodeAttempt::Locked { until: u } => {
                assert_eq!(u, until);
                locked += 1;
            }
            CodeAttempt::Refused => panic!("the session holds"),
        }
    }
    attempts.sort_unstable();
    assert_eq!((attempts, locked), (vec![1, 2, 3, 4, 5], 3));
    assert_eq!(
        s.try_code(&here, until - ms(1)).await,
        CodeAttempt::Locked { until }
    );
    // Another recipient isn't locked.
    s.begin(&s.come_in(2).await, at(1), 1).await;
    s.begin(&here, until, 1).await;
}

pub(super) async fn codes_count_from_the_right_one(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    let here = s.come_in(1).await;
    let mut last = 0;
    for nth in 1..=5 {
        let number = s.begin(&here, at(0), nth).await;
        assert!(number > last, "{number}");
        last = number;
    }
    // The fifth was right: it lifts the lock it set.
    assert_eq!(s.settle(&here, at(0), last, true).await, Settled::Right);
    let here = s.come_in(1).await;
    let first = s.begin(&here, at(1), 1).await;
    assert!(first > last, "{first}");
    // The first was right, and four wrong ones began while it was checked.
    for nth in 2..=5 {
        last = s.begin(&here, at(1), nth).await;
    }
    assert!(matches!(
        s.try_code(&here, at(2)).await,
        CodeAttempt::Locked { .. }
    ));
    assert_eq!(s.settle(&here, at(2), first, true).await, Settled::Right);
    let here = s.come_in(1).await;
    last = s.begin(&here, at(2), 5).await.max(last);
    assert_eq!(s.settle(&here, at(2), last, true).await, Settled::Right);
    let here = s.come_in(1).await;
    s.begin(&here, at(3), 1).await;

    s.remove(1).await;
    assert_eq!(s.try_code(&here, at(4)).await, CodeAttempt::Refused);
}

/// Two right codes and three wrong ones after them, all begun before any is
/// checked: the three stay counted, whichever right one ends first.
pub(super) async fn right_codes_at_once_leave_the_wrong_ones(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    for order in [[0, 1], [1, 0]] {
        let here = s.come_in(1).await;
        let mut numbers = Vec::new();
        for nth in 1..=5 {
            numbers.push(s.begin(&here, at(1), nth).await);
        }
        assert!(s.locked_until(&here.at, at(1)).await.is_some());
        for right in order {
            let done = s.settle(&here, at(2), numbers[right], true).await;
            assert_eq!(done, Settled::Right);
        }
        let here = s.come_in(1).await;
        assert_eq!(s.locked_until(&here.at, at(2)).await, None);
        s.begin(&here, at(3), 4).await;
        let last = s.begin(&here, at(3), 5).await;
        assert!(matches!(
            s.try_code(&here, at(3)).await,
            CodeAttempt::Locked { .. }
        ));
        assert_eq!(s.settle(&here, at(3), last, true).await, Settled::Right);
    }
}

/// A check that comes back too late: its code counts as wrong, right or not,
/// and changes nothing about a count that started anew.
pub(super) async fn a_late_check_is_wrong(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    let here = s.come_in(1).await;
    let given = async || {
        let row = tx!(s, tx => tx.session_for_redirect(here.session, here.secret_hash));
        row.unwrap().0.access_ok
    };
    let limit = CODE_CHECK_MAX;
    // Just in time, and just not. Nobody has settled either.
    let number = s.begin(&here, at(0), 1).await;
    let settled = s.settle(&here, at(0) + limit, number, true).await;
    assert_eq!(settled, Settled::Wrong { locks: None });
    assert!(!given().await);
    // The fifth: its lock is told with the time it began.
    for nth in 2..=4 {
        let number = s.begin(&here, at(0), nth).await;
        let settled = s.settle(&here, at(1), number, false).await;
        assert_eq!(settled, Settled::Wrong { locks: None });
    }
    let last = s.begin(&here, at(2), 5).await;
    let settled = s.settle(&here, at(2) + limit, last, true).await;
    let locks = Some(s.lock_of_1(at(2)).await);
    assert_eq!(settled, Settled::Wrong { locks });
    assert!(!given().await);
    let until = at(2 + 15 * MINUTE);
    assert_eq!(s.locked_until(&here.at, until - ms(1)).await, Some(until));

    // After the lock has run out, with new attempts begun. The next lock is
    // theirs.
    let number = s.begin(&here, until, 1).await;
    s.begin(&here, until, 2).await;
    let settled = s.settle(&here, until + limit, number, true).await;
    assert_eq!(settled, Settled::Wrong { locks: None });
    let number = s.begin(&here, until + limit, 3).await;
    let settled = s
        .settle(&here, until + limit * 2 - ms(1), number, true)
        .await;
    assert_eq!(settled, Settled::Right);
    assert!(given().await);
}

/// A right answer is of the hash the attempt was begun with, also once the
/// session is over. No other lifts the lock or moves the count.
pub(super) async fn a_check_of_another_hash_is_wrong(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    let wrong = Settled::Wrong { locks: None };
    let here = s.come_in(1).await;
    let number = s.begin(&here, at(0), 1).await;
    let other = check(&code_hash("other"), true);
    assert_eq!(s.settle_as(&here, at(0), number, &other).await, wrong);
    s.give_code_as(&here, at(0), 2).await;

    let here = s.come_in(1).await;
    let five = s.five(&here, at(1)).await;
    s.end(&here, at(1)).await;
    assert_eq!(s.settle_as(&here, at(2), five[4], &other).await, wrong);
    assert!(s.locked_until(&here.at, at(2)).await.is_some());
    // Nor is it one of the code that is set by now.
    s.set_code(1, "new").await;
    let new = check(&code_hash("new"), true);
    assert_eq!(s.settle_as(&here, at(3), five[3], &new).await, wrong);
    for number in &five[1..3] {
        assert_eq!(s.settle(&here, at(3), *number, false).await, wrong);
    }
    // The lock of these five was never lifted.
    let last = s.settle(&here, at(3), five[0], false).await;
    assert!(matches!(last, Settled::Wrong { locks: Some(_) }));
}

/// An attempt whose check never came back counts as wrong after a minute, and
/// the lock it is part of is told once, whoever finds it.
pub(super) async fn lost_attempts_are_settled(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    s.set_code(2, "h").await;
    let here = s.come_in(1).await;
    let limit = CODE_CHECK_MAX;
    let nothing = LostCodes::default();
    let ann = s.read(1).await;
    let lost = |attempts: &[OffsetDateTime], locks: &[OffsetDateTime]| LostCodes {
        attempts: attempts
            .iter()
            .map(|started_at| LostCode {
                by: named(&ann),
                started_at: *started_at,
            })
            .collect(),
        locks: locks
            .iter()
            .map(|began_at| CodeLock {
                by: named(&ann),
                auth_version: ann.auth_version,
                began_at: *began_at,
            })
            .collect(),
    };

    // One lost, no lock.
    let number = s.begin(&here, at(0), 1).await;
    assert!(s.with_lost(at(0) + limit - ms(1)).await.is_empty());
    assert_eq!(
        s.settle_lost(&here.at, at(0) + limit - ms(1)).await,
        nothing
    );
    assert_eq!(s.with_lost(at(0) + limit).await, [here.at]);
    assert_eq!(s.settle_lost(&s.at(2).await, at(0) + limit).await, nothing);
    assert_eq!(
        s.settle_lost(&here.at, at(0) + limit).await,
        lost(&[at(0)], &[])
    );
    assert_eq!(s.settle_lost(&here.at, at(0) + limit).await, nothing);
    assert!(s.with_lost(at(0) + limit).await.is_empty());
    // Its check was only slow: too late, and it still counts.
    let settled = s.settle(&here, at(0) + limit, number, true).await;
    assert_eq!(settled, Settled::Refused);

    // The second and the fifth of five are lost.
    let start = at(2 * MINUTE);
    let mut open = Vec::new();
    for nth in 2..=5 {
        open.push(s.begin(&here, start, nth).await);
    }
    for number in [open[1], open[2]] {
        let settled = s.settle(&here, start, number, false).await;
        assert_eq!(settled, Settled::Wrong { locks: None });
    }
    assert!(s.with_lost(start + limit - ms(1)).await.is_empty());
    assert_eq!(s.with_lost(start + limit).await, [here.at]);
    let told = s.settle_lost(&here.at, start + limit).await;
    assert_eq!(told, lost(&[start; 2], &[start]));
    assert_eq!(s.settle_lost(&here.at, start + limit).await, nothing);
    assert!(s.with_lost(start + limit).await.is_empty());
    assert!(s.locked_until(&here.at, start + limit).await.is_some());

    // A lock that is over, by time and then by a new code, is told all the
    // same, also when more attempts have begun.
    let start = at(20 * MINUTE);
    let here = s.come_in_at(1, start).await;
    let five = s.five(&here, start).await;
    let later = start + time::Duration::minutes(15);
    let new = s.begin(&here, later, 1).await;
    assert_eq!(
        s.settle_lost(&here.at, later).await,
        lost(&[start; 5], &[start])
    );
    assert_eq!(
        s.settle(&here, later, five[4], true).await,
        Settled::Refused
    );
    assert_eq!(s.settle(&here, later, new, true).await, Settled::Right);
    let here = s.come_in_at(1, later).await;
    s.five(&here, later).await;
    s.change(1, |r| {
        r.name = "Someone else".to_owned();
        r.access_code_hash = Some(code_hash("i"));
    })
    .await;
    assert_eq!(s.with_lost(later + limit).await, [s.at(1).await]);
    let told = s.settle_lost(&s.at(1).await, later + limit).await;
    assert_eq!(told, lost(&[later; 5], &[later]));

    // Nobody tells of a lock that a right code has lifted.
    let start = at(60 * MINUTE);
    let here = s.come_in_at(1, start).await;
    let five = s.five(&here, start).await;
    let settled = s.settle(&here, start, five[4], true).await;
    assert_eq!(settled, Settled::Right);
    let four = s.settle_lost(&here.at, start + limit).await;
    assert_eq!((four.attempts.len(), four.locks), (4, vec![]));
}

/// What is known of an attempt goes only once it is settled, however late, or
/// with the recipient.
pub(super) async fn open_attempts_are_kept(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    let here = s.come_in_at(1, at(0)).await;
    s.begin(&here, at(0), 1).await;
    s.end(&here, at(0)).await;
    let year = at(365 * 24 * HOUR);
    let clean = async || tx!(s, tx => tx.delete_expired_signing(year));
    // The view that `come_in_at` copies.
    assert_eq!(clean().await, 1);
    // Neither the session nor the view it came by.
    assert_eq!(clean().await, 0);
    assert_eq!(s.with_lost(year).await, [here.at]);
    assert_eq!(s.settle_lost(&here.at, year).await.attempts.len(), 1);
    assert_eq!(clean().await, 2);

    let here = s.come_in_at(1, at(1)).await;
    s.begin(&here, at(1), 2).await;
    assert_eq!(clean().await, 1);
    s.remove(1).await;
    assert!(s.with_lost(year).await.is_empty());
    assert_eq!(clean().await, 0);
}

/// Before a recipient goes, so do their attempts, each with its time, and the
/// locks. The check that is still going on has nothing left to settle.
pub(super) async fn open_attempts_are_settled(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    s.set_code(2, "h").await;
    let (here, other) = (s.come_in(1).await, s.come_in(2).await);
    let settle = async || tx!(s, tx => tx.settle_open_codes(&here.at));
    assert_eq!(settle().await, LostCodes::default());
    let kept = s.begin(&other, at(0), 1).await;
    let mut numbers = Vec::new();
    for nth in 1..=5 {
        numbers.push(s.begin(&here, at(nth.into()), nth).await);
    }
    let settled = s.settle(&here, at(5), numbers[1], false).await;
    assert_eq!(settled, Settled::Wrong { locks: None });
    let by = named(&s.read(1).await);
    let attempts = [1, 3, 4, 5].map(|n| LostCode {
        by: by.clone(),
        started_at: at(n),
    });
    let locks = vec![s.lock_of_1(at(5)).await];
    let wanted = LostCodes {
        attempts: attempts.to_vec(),
        locks,
    };
    assert_eq!(settle().await, wanted);
    assert_eq!(settle().await, LostCodes::default());
    for number in numbers {
        let late = s.settle(&here, at(5), number, true).await;
        assert_eq!(late, Settled::Refused);
    }
    assert_eq!(s.settle(&other, at(5), kept, true).await, Settled::Right);
}

/// Two at once find the same lost lock: one of them gets it.
pub(super) async fn a_lost_lock_is_found_once(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    let here = s.come_in(1).await;
    s.five(&here, at(0)).await;
    let gate = overlap_gate(&s.store);
    let tasks: Vec<_> = (0..2)
        .map(|_| {
            let (store, gate) = (s.store.clone(), gate.clone());
            tokio::spawn(async move {
                let mut tx = store.begin().await.unwrap();
                if let Some(gate) = gate {
                    gate.wait().await;
                }
                let lost = tx.settle_lost_codes(&here.at, at(0) + CODE_CHECK_MAX);
                let lost = lost.await.unwrap();
                tx.commit().await.unwrap();
                lost
            })
        })
        .collect();
    let mut found = Vec::new();
    for task in tasks {
        found.push(timeout(RACE_WAIT, task).await.expect("deadlock").unwrap());
    }
    found.sort_by_key(|lost| lost.attempts.len());
    assert_eq!(found[0], LostCodes::default());
    let locks = vec![s.lock_of_1(at(0)).await];
    assert_eq!((found[1].attempts.len(), &found[1].locks), (5, &locks));
}

/// An attempt is settled once, by the session that began it.
pub(super) async fn an_attempt_is_settled_once(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    s.set_code(2, "h").await;
    let (here, other) = (s.come_in(1).await, s.come_in(1).await);
    let given = async |grant: &SessionGrant| {
        let row = tx!(s, tx => tx.session_for_redirect(grant.session, grant.secret_hash));
        row.unwrap().0.access_ok
    };
    // There is no attempt.
    for number in [0, 1, 2] {
        for right in [true, false] {
            assert_eq!(
                s.settle(&here, at(1), number, right).await,
                Settled::Refused
            );
        }
    }
    let number = s.begin(&here, at(1), 1).await;
    // Not by another session of the recipient, nor by one of another recipient,
    // nor with a wrong secret.
    let second = s.come_in(2).await;
    let stranger = SessionGrant {
        secret_hash: hash(),
        ..here
    };
    let disguised = SessionGrant {
        at: here.at,
        ..second
    };
    for grant in [&other, &second, &stranger, &disguised] {
        for right in [true, false] {
            let settled = s.settle(grant, at(1), number, right).await;
            assert_eq!(settled, Settled::Refused);
        }
    }
    // Wrong is wrong for good.
    let wrong = s.settle(&here, at(1), number, false).await;
    assert_eq!(wrong, Settled::Wrong { locks: None });
    for right in [true, false] {
        let again = s.settle(&here, at(1), number, right).await;
        assert_eq!(again, Settled::Refused);
    }
    assert!(!given(&here).await);
    let number = s.begin(&here, at(1), 2).await;
    assert_eq!(s.settle(&here, at(1), number, true).await, Settled::Right);
    assert_eq!(s.settle(&here, at(1), number, true).await, Settled::Refused);
    assert!(given(&here).await && !given(&other).await);

    // A session that ended meanwhile gets nothing, but its code counts.
    let number = s.begin(&other, at(2), 1).await;
    let last = s.begin(&other, at(2), 2).await;
    s.end(&other, at(2)).await;
    let wrong = s.settle(&other, at(2), number, false).await;
    assert_eq!(wrong, Settled::Wrong { locks: None });
    assert_eq!(s.settle(&other, at(2), last, true).await, Settled::Over);
    assert!(!given(&other).await);
    s.begin(&s.come_in(1).await, at(2), 1).await;
}

/// Five wrong codes at once lock the recipient, and one of them says so,
/// whichever is the last to be known.
pub(super) async fn wrong_codes_lock_once(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    let here = s.come_in(1).await;
    let gate = (s.store.driver() == Driver::Postgres).then(|| Arc::new(Barrier::new(5)));
    let mut tasks = Vec::new();
    for nth in 1..=5 {
        let number = s.begin(&here, at(0), nth).await;
        let (store, gate) = (s.store.clone(), gate.clone());
        tasks.push(tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            if let Some(gate) = gate {
                gate.wait().await;
            }
            let check = check(&code_hash("h"), false);
            let settled = tx.settle_code_attempt(&here, IDLE, at(1), number, &check);
            let settled = settled.await.unwrap();
            tx.commit().await.unwrap();
            settled
        }));
    }
    let mut locks = 0;
    for task in tasks {
        match timeout(RACE_WAIT, task).await.expect("deadlock").unwrap() {
            Settled::Wrong { locks: Some(lock) } => {
                assert_eq!(lock, s.lock_of_1(at(0)).await);
                locks += 1;
            }
            Settled::Wrong { locks: None } => {}
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(locks, 1);

    // Again after the lock, one after the other, the fifth known first.
    let later = at(15 * MINUTE);
    let mut numbers = Vec::new();
    for nth in 1..=5 {
        numbers.push(s.begin(&here, later, nth).await);
    }
    let lock = s.lock_of_1(later).await;
    for (left, number) in numbers.iter().enumerate().rev() {
        let settled = s.settle(&here, later, *number, false).await;
        assert_eq!(
            settled,
            Settled::Wrong {
                locks: (left == 0).then(|| lock.clone())
            }
        );
    }

    // One of the five was right: there is no lock to tell of.
    let later = at(30 * MINUTE - 1);
    s.set_code(1, "i").await;
    let here = s.come_in_at(1, later).await;
    let mut numbers = Vec::new();
    for nth in 1..=5 {
        numbers.push(s.begin(&here, later, nth).await);
    }
    for (n, number) in numbers.iter().enumerate() {
        let settled = s.settle(&here, later, *number, n == 2).await;
        let wanted = if n == 2 {
            Settled::Right
        } else {
            Settled::Wrong { locks: None }
        };
        assert_eq!(settled, wanted, "{n}");
    }
    assert_eq!(s.locked_until(&here.at, later).await, None);
}

/// By the steps of the spec's §6: the code comes after waiting for one's turn
/// and before everything else.
pub(super) async fn a_code_only_when_asked_for(store: Arc<dyn Store>) {
    let s = signing(store).await;
    // There is none.
    let without = s.come_in(1).await;
    assert_eq!(s.try_code(&without, at(1)).await, CodeAttempt::Refused);

    s.set_code(1, "h").await;
    let here = s.come_in(1).await;
    let stranger = SessionGrant {
        secret_hash: hash(),
        ..here
    };
    assert_eq!(s.try_code(&stranger, at(1)).await, CodeAttempt::Refused);
    s.change(1, |r| r.status = RecipientStatus::Created).await;
    assert_eq!(s.try_code(&here, at(1)).await, CodeAttempt::Refused);
    // Refused, so not counted. One who has acted gives it too, before the
    // read-only view.
    let asked = [
        RecipientStatus::Sent,
        RecipientStatus::Delivered,
        RecipientStatus::Completed,
        RecipientStatus::Declined,
    ];
    for (status, nth) in asked.into_iter().zip(1..) {
        s.change(1, |r| r.status = status).await;
        s.begin(&here, at(1), nth).await;
    }
    // Also when the envelope is over.
    s.set_envelope(|e| e.status = EnvelopeStatus::Voided).await;
    let last = s.begin(&here, at(1), 5).await;
    assert_eq!(s.settle(&here, at(1), last, true).await, Settled::Right);

    // This session has given it, another one has not.
    assert_eq!(s.try_code(&here, at(1)).await, CodeAttempt::Refused);
    s.begin(&s.come_in(1).await, at(1), 1).await;
}

pub(super) async fn session_ends(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let idle = i64::try_from(IDLE.as_secs()).unwrap();
    let session = s.session(1, None).await;
    let here = s.at(1).await;
    assert_eq!(
        s.holds(&session, at(idle - 1)).await,
        Some((
            SigningSessionRow {
                last_seen_at: at(idle - 1),
                ..session.clone()
            },
            here
        ))
    );
    // A request that began earlier doesn't move it back.
    let (seen, _) = s.holds(&session, at(5)).await.unwrap();
    assert_eq!(seen.last_seen_at, at(idle - 1));
    assert_eq!(s.holds(&session, at(2 * idle - 1)).await, None);
    // Asking didn't change that: at a time a second earlier it still holds.
    assert!(s.holds(&session, at(2 * idle - 2)).await.is_some());

    let busy = s.session(1, None).await;
    let mut now = 0;
    while now + idle / 2 < 12 * HOUR {
        now += idle / 2;
        assert!(s.holds(&busy, at(now)).await.is_some(), "{now}");
    }
    assert!(s.holds(&busy, at(12 * HOUR - 1)).await.is_some());
    assert_eq!(s.holds(&busy, at(12 * HOUR)).await, None);

    let fresh = s.session(1, None).await;
    let other = SigningSessionRow {
        secret_hash: hash(),
        ..fresh.clone()
    };
    assert_eq!(s.holds(&other, at(1)).await, None);
    let unknown = SigningSessionRow {
        id: Uuid::new_v4(),
        ..fresh.clone()
    };
    assert_eq!(s.holds(&unknown, at(1)).await, None);
    assert!(s.holds(&fresh, at(1)).await.is_some());
}

pub(super) async fn a_session_can_be_ended(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    let view = s.view(1).await;
    let (framed, linked) = (s.session(1, Some(&view)).await, s.session(1, None).await);
    let wanted = &view.frame_ancestors;
    let of_view = async |hash| s.store.view_frame_ancestors(hash).await.unwrap();
    let of_session = async |id| s.store.session_frame_ancestors(id).await.unwrap();
    assert!(!wanted.is_empty());
    assert_eq!(of_view(view.token_hash).await, *wanted);
    assert!(of_view(hash()).await.is_empty());
    assert_eq!(of_session(framed.id).await, *wanted);
    assert!(of_session(linked.id).await.is_empty());
    assert!(of_session(Uuid::new_v4()).await.is_empty());

    let grant = s.grant(1, &framed).await;
    s.give_code(&grant, at(1)).await;
    let limited = tx!(s, tx => tx.grant_read_only(&grant, IDLE, at(1)));
    assert_eq!(limited, Checked::Done);
    let (row, _) = s.holds(&framed, at(30)).await.unwrap();
    assert!(row.access_ok && row.read_only);
    let (row, _) = s.holds(&linked, at(30)).await.unwrap();
    assert!(!row.access_ok && !row.read_only);

    s.end(&grant, at(30)).await;
    assert_eq!(s.holds(&framed, at(31)).await, None);
    assert!(s.holds(&linked, at(31)).await.is_some());
    let ended = SigningSessionRow {
        access_ok: true,
        read_only: true,
        ended_at: Some(at(30)),
        last_seen_at: at(30),
        ..framed.clone()
    };
    assert_eq!(
        tx!(s, tx => tx.session_for_redirect(framed.id, framed.secret_hash)),
        Some((ended, grant.at))
    );
    assert_eq!(
        tx!(s, tx => tx.session_for_redirect(framed.id, hash())),
        None
    );
}

pub(super) async fn higher_seq_wins(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let session = s.session(1, None).await;
    let grant = s.grant(1, &session).await;
    let (a, b) = (s.field(1).await, s.field(1).await);
    let (field, other) = (a.max(b), a.min(b));
    let text = |t: &str| Some(json!({ "text": t }));
    let behind = |seq| Save::Behind { seq };

    assert_eq!(s.save(&grant, field, 3, text("c")).await, Save::Saved);
    assert_eq!(s.save(&grant, field, 2, text("b")).await, behind(3));
    assert_eq!(s.save(&grant, field, 3, text("c")).await, Save::Saved);
    assert_eq!(s.save(&grant, field, 3, text("other")).await, behind(3));
    assert_eq!(s.save(&grant, field, 3, None).await, behind(3));
    assert_eq!(s.save(&grant, other, 1, text("\u{0}")).await, Save::Saved);
    // By field ID, whatever the order they came in.
    assert_eq!(
        s.values(&grant.at).await,
        [(other, text("\u{0}").unwrap()), (field, text("c").unwrap())]
    );

    // Cleared: gone, but its number still counts. A stored `null` is a value.
    assert_eq!(s.save(&grant, field, 5, None).await, Save::Saved);
    assert_eq!(s.save(&grant, field, 5, None).await, Save::Saved);
    assert_eq!(s.save(&grant, field, 4, text("late")).await, behind(5));
    assert_eq!(s.save(&grant, field, 5, Some(json!(null))).await, behind(5));
    let saved = tx!(s, tx => tx.saved_answers(&grant.at));
    assert_eq!(saved[1], (field, 5, None));
    assert_eq!(s.values(&grant.at).await, [(other, text("\u{0}").unwrap())]);

    // Two at once, in either order: the higher one stays.
    let mut tasks = Vec::new();
    for seq in [8, 7] {
        let store = s.store.clone();
        tasks.push(tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            let value = json!(seq);
            let saved = tx.put_signing_value(&grant, IDLE, at(1), field, seq, Some(&value));
            let saved = saved.await.unwrap();
            tx.commit().await.unwrap();
            saved
        }));
    }
    for (task, seq) in tasks.into_iter().zip([8, 7]) {
        let saved = timeout(RACE_WAIT, task).await.expect("deadlock").unwrap();
        assert!(
            saved == Save::Saved || (seq == 7 && saved == behind(8)),
            "{seq}: {saved:?}"
        );
    }
    assert_eq!(s.values(&grant.at).await[1], (field, json!(8)));

    s.clear(&s.come_in(2).await).await;
    assert_eq!(s.values(&grant.at).await.len(), 2);
    s.clear(&grant).await;
    assert!(s.values(&grant.at).await.is_empty());
}

/// A value belongs to a tab of the signer, and goes with it.
pub(super) async fn a_value_needs_the_signers_tab(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let grant = s.come_in(1).await;
    let (own, theirs) = (s.field(1).await, s.field(2).await);
    let value = json!("x");
    for field in [theirs, Uuid::new_v4()] {
        for value in [Some(&value), None] {
            let mut tx = s.store.begin().await.unwrap();
            let saved = tx.put_signing_value(&grant, IDLE, at(1), field, 1, value);
            assert!(saved.await.is_err(), "{field}");
            tx.rollback().await.unwrap();
        }
    }
    assert_eq!(s.save(&grant, own, 1, Some(value)).await, Save::Saved);
    assert_eq!(s.values(&grant.at).await.len(), 1);

    let v = s.team.sender();
    assert!(
        tx!(s, tx => tx.delete_tab(s.account(), &v, s.envelope.id, TabId(own), crate::EnvelopeKind::Envelope))
    );
    assert!(s.values(&grant.at).await.is_empty());
}

/// What a signer finished with goes into their tabs; what the sender had set
/// stays beside it, also when the tab is written again.
pub(super) async fn filled_tabs_keep_the_original(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let grant = s.come_in(1).await;
    let sent = TabRow {
        value: "sent".to_owned(),
        original_value: Some("not stored by an insert".to_owned()),
        ..s.text_tab(1)
    };
    let (untouched, theirs) = (s.text_tab(1), s.text_tab(2));
    for tab in [&sent, &untouched, &theirs] {
        s.insert_tab(tab).await;
    }
    let sent = s.tab(sent.tab_id).await;
    let (untouched, theirs) = (s.tab(untouched.tab_id).await, s.tab(theirs.tab_id).await);
    assert_eq!(sent.original_value, None);

    // Only the value, the props and the original are written.
    let filled = TabRow {
        value: "signed".to_owned(),
        original_value: Some("sent".to_owned()),
        props: TabProps {
            selected: Some(true),
            ..TabProps::default()
        },
        ..sent.clone()
    };
    let with_more = TabRow {
        label: "other".to_owned(),
        locked: Some(true),
        ..filled.clone()
    };
    let fill = async |tab: &TabRow| {
        let tabs = [tab.clone()];
        tx!(s, tx => tx.fill_tabs(&grant, IDLE, at(1), &tabs))
    };
    assert_eq!(fill(&with_more).await, Checked::Done);
    assert_eq!(s.tab(sent.tab_id).await, filled);
    let again = TabRow {
        value: "again".to_owned(),
        original_value: Some("signed".to_owned()),
        ..filled.clone()
    };
    let mut tx = s.store.begin().await.unwrap();
    assert!(tx.fill_tabs(&grant, IDLE, at(1), &[again]).await.is_err());
    tx.rollback().await.unwrap();
    assert_eq!(s.tab(sent.tab_id).await, filled);

    // Another's tab, or one of another type, is a fault.
    let of_another_type = TabRow {
        tab_type: TabKind::Tab(TabType::Note),
        ..untouched.clone()
    };
    for wrong in [theirs.clone(), of_another_type] {
        let mut tx = s.store.begin().await.unwrap();
        assert!(tx.fill_tabs(&grant, IDLE, at(1), &[wrong]).await.is_err());
        tx.rollback().await.unwrap();
    }
    assert_eq!(s.tab(theirs.tab_id).await, theirs);
    assert_eq!(s.tab(untouched.tab_id).await, untouched);
}

pub(super) async fn signer_writes_check_the_session(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let all = SIGNER_WRITES.to_vec();
    let good = s.come_in(1).await;
    assert_eq!(s.refused(&good, at(1)).await, NO_CODE);

    let here = good.at;
    let with = |at| SessionGrant { at, ..good };
    let wrong = [
        (
            "secret",
            SessionGrant {
                secret_hash: hash(),
                ..good
            },
        ),
        (
            "session",
            SessionGrant {
                session: Uuid::new_v4(),
                ..good
            },
        ),
        ("recipient", with(s.at(2).await)),
        (
            "account",
            with(RecipientAt {
                account: AccountId::new(),
                ..here
            }),
        ),
        (
            "envelope",
            with(RecipientAt {
                envelope: EnvelopeId::new(),
                ..here
            }),
        ),
        (
            "version",
            with(RecipientAt {
                auth_version: 2,
                ..here
            }),
        ),
    ];
    for (what, grant) in wrong {
        assert_eq!(s.refused(&grant, at(1)).await, all, "{what}");
    }
    let idle = i64::try_from(IDLE.as_secs()).unwrap();
    assert_eq!(s.refused(&good, at(idle - 1)).await, NO_CODE);
    assert_eq!(s.refused(&good, at(idle)).await, all);

    let busy = s.session(1, None).await;
    let grant = s.grant(1, &busy).await;
    let mut now = 0;
    while now + idle / 2 < 12 * HOUR {
        now += idle / 2;
        assert!(s.holds(&busy, at(now)).await.is_some());
    }
    assert_eq!(s.refused(&grant, at(12 * HOUR - 1)).await, NO_CODE);
    assert_eq!(s.refused(&grant, at(12 * HOUR)).await, all);

    let ended = s.come_in(1).await;
    s.end(&ended, at(1)).await;
    assert_eq!(s.refused(&ended, at(1)).await, all);

    s.change(1, |r| r.name = "New".to_owned()).await;
    assert_eq!(s.refused(&good, at(1)).await, all);
    // Not even with a grant that names the new version.
    let renewed = SessionGrant {
        at: s.at(1).await,
        ..good
    };
    assert_eq!(s.refused(&renewed, at(1)).await, all);
}

pub(super) async fn filling_in_needs_more_than_a_session(store: Arc<dyn Store>) {
    let s = signing(store).await;
    // The second signer hasn't opened the envelope.
    let unopened = s.come_in(2).await;
    assert_eq!(s.refused(&unopened, at(1)).await, NO_CODE_FILLS_IN);

    let reader = s.come_in(1).await;
    let limited = tx!(s, tx => tx.grant_read_only(&reader, IDLE, at(1)));
    assert_eq!(limited, Checked::Done);
    assert_eq!(s.refused(&reader, at(1)).await, NO_CODE_FILLS_IN);

    // With a code, only a session that gave it.
    s.change(1, |r| r.access_code_hash = Some(code_hash("h")))
        .await;
    let grant = s.come_in(1).await;
    assert_eq!(s.refused(&grant, at(1)).await, ASKED);
    s.give_code(&grant, at(1)).await;
    assert_eq!(s.refused(&grant, at(1)).await, NO_CODE);

    // An adoption is the signer's own.
    let other = s.adoption(s.second.recipient_id_guid).await;
    let mut tx = s.store.begin().await.unwrap();
    let stored = tx.insert_adopted_signature(&grant, IDLE, at(1), &other);
    assert!(stored.await.is_err());
    tx.rollback().await.unwrap();

    let v = s.team.sender();
    let voided = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        status: EnvelopeStatus::Voided,
        ..s.envelope.clone()
    };
    assert!(tx!(s, tx => tx.update_envelope_if_version(s.account(), &v, &voided, 1)));
    assert_eq!(s.refused(&grant, at(1)).await, NO_CODE_FILLS_IN);
}

/// The session's own secret with a recipient it isn't of: refused, and the
/// session is as idle as before.
pub(super) async fn a_refused_grant_is_no_activity(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.set_code(1, "h").await;
    let good = s.come_in(1).await;
    let wrong = [
        s.at(2).await,
        RecipientAt {
            auth_version: good.at.auth_version + 1,
            ..good.at
        },
        RecipientAt {
            envelope: EnvelopeId::new(),
            ..good.at
        },
    ];
    let last_seen = async || {
        let row = tx!(s, tx => tx.session_for_redirect(good.session, good.secret_hash));
        row.unwrap().0.last_seen_at
    };
    for at_wrong in wrong {
        let grant = SessionGrant {
            at: at_wrong,
            ..good
        };
        let now = at(MINUTE);
        let held = tx!(s, tx => tx.granted_session(&grant, IDLE, now));
        assert_eq!(held, None);
        assert_eq!(s.try_code(&grant, now).await, CodeAttempt::Refused);
        let ended = tx!(s, tx => tx.end_signing_session(&grant, IDLE, now));
        assert_eq!(ended, Checked::Refused);
        let saved = tx!(s, tx =>
            tx.put_signing_value(&grant, IDLE, now, Uuid::new_v4(), 1, None));
        assert_eq!(saved, Save::Refused);
        assert_eq!(last_seen().await, at(0), "{at_wrong:?}");
    }
    let held = tx!(s, tx => tx.granted_session(&good, IDLE, at(MINUTE)));
    assert_eq!(held.unwrap().last_seen_at, at(MINUTE));
    assert_eq!(last_seen().await, at(MINUTE));
}

/// The signer's two ways to fill in the envelope, in `tx`: whether each is
/// refused.
async fn fill_in(
    s: &Signing,
    tx: &mut dyn crate::Tx,
    grant: &SessionGrant,
    field: Uuid,
    adoption: bool,
) -> bool {
    if adoption {
        let adopted = s.adoption(grant.at.guid).await;
        let stored = tx.insert_adopted_signature(grant, IDLE, at(1), &adopted);
        stored.await.unwrap() == Checked::Refused
    } else {
        let value = json!("x");
        let saved = tx.put_signing_value(grant, IDLE, at(1), field, 1, Some(&value));
        saved.await.unwrap() == Save::Refused
    }
}

/// A void that comes while a value or an adoption is saved waits for it.
pub(super) async fn a_void_waits_for_a_save(store: Arc<dyn Store>) {
    if store.driver() == Driver::Sqlite {
        // One writer at a time: nothing overlaps.
        return;
    }
    let s = signing(store).await;
    let field = s.field(1).await;
    let (a, v) = (s.account(), s.team.sender());
    let grant = s.come_in(1).await;
    let voided = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        status: EnvelopeStatus::Voided,
        ..s.envelope.clone()
    };
    for adoption in [false, true] {
        let mut saving = s.store.begin().await.unwrap();
        assert!(!fill_in(&s, &mut *saving, &grant, field, adoption).await);
        let voiding = async {
            let mut tx = s.store.begin().await.unwrap();
            let won = tx.update_envelope_if_version(a, &v, &voided, 1).await;
            tx.rollback().await.unwrap();
            won.unwrap()
        };
        tokio::pin!(voiding);
        // Long enough for a statement that doesn't wait.
        let early = timeout(Duration::from_millis(300), &mut voiding).await;
        assert!(early.is_err(), "no wait: {adoption}");
        saving.commit().await.unwrap();
        assert!(timeout(RACE_WAIT, voiding).await.expect("deadlock"));
    }
}

/// A value or an adoption that comes while the envelope is voided waits for
/// it, and is then refused.
pub(super) async fn a_save_waits_for_a_void(store: Arc<dyn Store>) {
    if store.driver() == Driver::Sqlite {
        // One writer at a time: nothing overlaps.
        return;
    }
    let s = signing(store).await;
    let field = s.field(1).await;
    let (a, v) = (s.account(), s.team.sender());
    let grant = s.come_in(1).await;
    let voided = EnvelopeRow {
        kind: crate::EnvelopeKind::Envelope,
        status: EnvelopeStatus::Voided,
        ..s.envelope.clone()
    };
    let mut voiding = s.store.begin().await.unwrap();
    let won = voiding.update_envelope_if_version(a, &v, &voided, 1).await;
    assert!(won.unwrap());
    let save = async |adoption| {
        let mut tx = s.store.begin().await.unwrap();
        let refused = fill_in(&s, &mut *tx, &grant, field, adoption).await;
        tx.commit().await.unwrap();
        refused
    };
    let saving = async { tokio::join!(save(false), save(true)) };
    tokio::pin!(saving);
    // Long enough for statements that don't wait.
    let early = timeout(Duration::from_millis(300), &mut saving).await;
    let left = (
        s.values(&grant.at).await.len(),
        tx!(s, tx => tx.adopted_signatures(&grant.at)).len(),
    );
    voiding.commit().await.unwrap();
    assert_eq!((early.is_err(), left), (true, (0, 0)), "no wait");
    let refused = timeout(RACE_WAIT, saving).await.expect("deadlock");
    assert_eq!(refused, (true, true));
}

/// Two transactions of one signer that each look up the session and then save,
/// one of them in two steps: both go through, whichever is first. Everyone
/// takes the envelope before the recipient.
pub(super) async fn a_lookup_and_a_save_overlap(store: Arc<dyn Store>) {
    if store.driver() == Driver::Sqlite {
        // One writer at a time: nothing overlaps.
        return;
    }
    let s = signing(store).await;
    let field = s.field(1).await;
    let session = s.session(1, None).await;
    let grant = s.grant(1, &session).await;
    for adoption in [false, true] {
        let mut slow = s.store.begin().await.unwrap();
        let held = slow.signing_session(session.id, session.secret_hash, IDLE, at(1));
        assert!(held.await.unwrap().is_some());
        let other = async {
            let mut tx = s.store.begin().await.unwrap();
            let refused = fill_in(&s, &mut *tx, &grant, field, adoption).await;
            tx.commit().await.unwrap();
            refused
        };
        tokio::pin!(other);
        // Long enough for a statement that doesn't wait.
        let early = timeout(Duration::from_millis(300), &mut other).await;
        assert!(early.is_err(), "no wait: {adoption}");
        let both = async {
            let refused = fill_in(&s, &mut *slow, &grant, field, adoption).await;
            slow.commit().await.unwrap();
            refused
        };
        let done = timeout(RACE_WAIT, async { tokio::join!(both, other) });
        assert_eq!(done.await.expect("deadlock"), (false, false));
    }
}

/// Whichever of a new address and a save commits second sees the first.
pub(super) async fn a_new_address_and_a_save_overlap(store: Arc<dyn Store>) {
    if store.driver() == Driver::Sqlite {
        // One writer at a time: nothing overlaps.
        return;
    }
    let s = signing(store).await;
    let (a, v, e) = (s.account(), s.team.sender(), s.envelope.id);
    let (field, value) = (s.field(1).await, json!("x"));
    // Long enough for a statement that doesn't wait.
    let waits = Duration::from_millis(300);

    // The save first: the change waits for it, and then deletes the value.
    let grant = s.come_in(1).await;
    let moved = |email: &str, row: RecipientRow| RecipientRow {
        template_required: None,
        email: email.to_owned(),
        ..row
    };
    let row = moved("one@example.test", s.read(1).await);
    let mut saving = s.store.begin().await.unwrap();
    let saved = saving.put_signing_value(&grant, IDLE, at(1), field, 1, Some(&value));
    assert_eq!(saved.await.unwrap(), Save::Saved);
    let changing = async {
        let mut tx = s.store.begin().await.unwrap();
        assert!(
            tx.lock_envelope(a, &v, e, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        );
        assert!(
            tx.update_recipient(a, &v, e, &row, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        );
        let left = tx.signing_values(&grant.at).await.unwrap();
        tx.commit().await.unwrap();
        left
    };
    tokio::pin!(changing);
    assert!(timeout(waits, &mut changing).await.is_err(), "no wait");
    saving.commit().await.unwrap();
    let left = timeout(RACE_WAIT, changing).await.expect("deadlock");
    assert_eq!(left, []);
    assert_eq!(
        s.save(&grant, field, 2, Some(json!("late"))).await,
        Save::Refused
    );

    // The change first: the save waits for it, and is refused.
    let grant = s.come_in(1).await;
    let row = moved("two@example.test", s.read(1).await);
    let mut changing = s.store.begin().await.unwrap();
    assert!(
        changing
            .lock_envelope(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    assert!(
        changing
            .update_recipient(a, &v, e, &row, crate::EnvelopeKind::Envelope)
            .await
            .unwrap()
    );
    let saving = s.save(&grant, field, 3, Some(json!("late")));
    tokio::pin!(saving);
    assert!(timeout(waits, &mut saving).await.is_err(), "no wait");
    changing.commit().await.unwrap();
    let saved = timeout(RACE_WAIT, saving).await.expect("deadlock");
    assert_eq!(saved, Save::Refused);
    assert!(s.values(&s.at(1).await).await.is_empty());
}

pub(super) async fn no_value_after_the_finish(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let session = s.session(1, None).await;
    let grant = s.grant(1, &session).await;
    let field = s.field(1).await;
    assert_eq!(s.save(&grant, field, 1, Some(json!(1))).await, Save::Saved);

    let (finished, wait) = oneshot::channel();
    let finish = {
        let (store, account, v) = (s.store.clone(), s.account(), s.team.sender());
        let (envelope, session) = (s.envelope.id, session.clone());
        let done = RecipientRow {
            template_required: None,
            status: RecipientStatus::Completed,
            ..s.read(1).await
        };
        tokio::spawn(async move {
            let mut tx = store.begin().await.unwrap();
            assert!(
                tx.lock_envelope(account, &v, envelope, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap()
            );
            let held = tx.signing_session(session.id, session.secret_hash, IDLE, at(1));
            assert!(held.await.unwrap().is_some());
            finished.send(()).unwrap();
            // The save below waits for this transaction by now.
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(
                tx.update_recipient(account, &v, envelope, &done, crate::EnvelopeKind::Envelope)
                    .await
                    .unwrap()
            );
            let cleared = tx.delete_signing_values(&grant, IDLE, at(1)).await;
            assert_eq!(cleared.unwrap(), Checked::Done);
            tx.commit().await.unwrap();
        })
    };
    wait.await.unwrap();
    let late = timeout(RACE_WAIT, s.save(&grant, field, 2, Some(json!(2)))).await;
    assert_eq!(late.expect("deadlock"), Save::Refused);
    timeout(RACE_WAIT, finish).await.expect("deadlock").unwrap();
    assert!(s.values(&grant.at).await.is_empty());

    // Only a visible envelope can be locked.
    let mut tx = s.store.begin().await.unwrap();
    for (account, viewer, seen) in [
        (s.account(), s.team.admin(), true),
        (s.account(), s.team.other(), false),
        (AccountId::new(), s.team.sender(), false),
    ] {
        let locked = tx
            .lock_envelope(
                account,
                &viewer,
                s.envelope.id,
                crate::EnvelopeKind::Envelope,
            )
            .await;
        assert_eq!(locked.unwrap(), seen);
    }
}

pub(super) async fn old_adoptions_stay(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let guid = s.first.recipient_id_guid;
    let grant = s.come_in(1).await;
    let mut stored = Vec::new();
    for (n, method, font) in [(0, "drawn", None), (1, "typed", Some("A Script"))] {
        let adopted = AdoptedSignatureRow {
            initials: n == 1,
            method: method.to_owned(),
            font: font.map(str::to_owned),
            created_at: at(n),
            ..s.adoption(guid).await
        };
        let done = tx!(s, tx => tx.insert_adopted_signature(&grant, IDLE, at(1), &adopted));
        assert_eq!(done, Checked::Done);
        stored.insert(0, adopted);
    }
    let (here, other) = (s.at(1).await, s.at(2).await);
    assert_eq!(tx!(s, tx => tx.adopted_signatures(&here)), stored);
    assert!(tx!(s, tx => tx.adopted_signatures(&other)).is_empty());

    // The sweep deletes objects without a `blob` row; these have theirs.
    let blobs: Vec<_> = stored.iter().map(|a| (s.account(), a.blob)).collect();
    let present = tx!(s, tx => tx.blob_ids_present(&blobs));
    assert_eq!(present, stored.iter().map(|a| a.blob).collect());

    let again = AdoptedSignatureRow {
        id: Uuid::new_v4(),
        ..stored[0].clone()
    };
    let mut tx = s.store.begin().await.unwrap();
    let result = tx
        .insert_adopted_signature(&grant, IDLE, at(1), &again)
        .await;
    assert!(is_conflict(&result), "{result:?}");
    tx.rollback().await.unwrap();
    // A blob of another account can't be adopted.
    let foreign = account("B");
    put_account(&s.store, &foreign).await;
    let blob = blob_meta(&foreign);
    tx!(s, tx => tx.insert_blob_meta(&blob));
    let stolen = AdoptedSignatureRow {
        blob: blob.id,
        ..again
    };
    let mut tx = s.store.begin().await.unwrap();
    let result = tx.insert_adopted_signature(&grant, IDLE, at(1), &stolen);
    assert!(result.await.is_err());
}

/// What a signer entered goes with them, and doesn't come back with their name
/// or address.
pub(super) async fn a_new_person_finds_nothing(store: Arc<dyn Store>) {
    let s = signing(store).await;
    s.change(2, |r| r.status = RecipientStatus::Delivered).await;
    let fill_in = async |grant: &SessionGrant| {
        let (filled, cleared) = (
            s.field(grant.at.recipient).await,
            s.field(grant.at.recipient).await,
        );
        let saved = s.save(grant, filled, 1, Some(json!("x"))).await;
        assert_eq!(saved, Save::Saved);
        // A cleared field has a row too.
        let saved = s.save(grant, cleared, 1, None).await;
        assert_eq!(saved, Save::Saved);
        let adopted = s.adoption(grant.at.guid).await;
        s.adopt(grant, &adopted).await;
        adopted.blob
    };
    let entered = async |at: &RecipientAt| {
        let adopted = tx!(s, tx => tx.adopted_signatures(at));
        (s.values(at).await.len(), adopted.len())
    };
    let other = s.come_in(2).await;
    let others = fill_in(&other).await;

    type Change = fn(&mut RecipientRow);
    let people: [(&str, Change, Change); 3] = [
        (
            "name",
            |r| r.name = "New".to_owned(),
            |r| r.name = "Recipient".to_owned(),
        ),
        (
            "email",
            |r| r.email = "new@example.test".to_owned(),
            |r| r.email = "old@example.test".to_owned(),
        ),
        (
            "client",
            |r| r.client_user_id = Some("1".to_owned()),
            |r| r.client_user_id = None,
        ),
    ];
    for (what, there, back) in people {
        s.change(1, back).await;
        let old = s.come_in(1).await;
        let blob = fill_in(&old).await;
        assert_eq!(entered(&old.at).await, (1, 1), "{what}");
        assert!(s.kept(blob).await, "{what}");

        for change in [there, back] {
            s.change(1, change).await;
            assert_eq!(entered(&old.at).await, (0, 0), "{what}");
            assert!(!s.kept(blob).await, "{what}");
            assert_eq!(s.refused(&old, at(1)).await, SIGNER_WRITES, "{what}");
        }
        // Not even the numbers of cleared fields are left.
        let new = s.come_in(1).await;
        fill_in(&new).await;
        s.change(1, there).await;
        s.change(1, back).await;
    }

    // The same person with another code, note or order keeps it all.
    let same = s.come_in(1).await;
    let blob = fill_in(&same).await;
    let changes: [Change; 5] = [
        |r| r.access_code_hash = Some(code_hash("h")),
        |r| r.access_code_hash = None,
        |r| r.note = Some("n".to_owned()),
        |r| r.routing_order = 5,
        |r| r.status = RecipientStatus::Completed,
    ];
    for change in changes {
        s.change(1, change).await;
        assert_eq!(entered(&same.at).await, (1, 1));
        assert!(s.kept(blob).await);
    }
    // And nobody else loses anything.
    assert_eq!(entered(&other.at).await, (1, 1));
    assert!(s.kept(others).await);
}

/// An adoption's blob goes with it, unless a document has it too.
pub(super) async fn images_go_with_their_adoption(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let (a, v, e) = (s.account(), s.team.sender(), s.envelope.id);
    // Document 1 is there already.
    let mut document_id = 1;
    for removed in [false, true] {
        let grant = s.come_in(1).await;
        let (own, shared, source) = (
            s.adoption(grant.at.guid).await,
            blob_meta(&s.team.account),
            blob_meta(&s.team.account),
        );
        s.adopt(&grant, &own).await;
        let pdf = blob_meta(&s.team.account);
        for blob in [&shared, &source, &pdf] {
            tx!(s, tx => tx.insert_blob_meta(blob));
        }
        for blob in [&shared, &source] {
            let adopted = AdoptedSignatureRow {
                id: Uuid::new_v4(),
                blob: blob.id,
                ..own.clone()
            };
            s.adopt(&grant, &adopted).await;
            document_id += 1;
            let row = document(e, document_id, 1, blob);
            assert!(
                tx!(s, tx => tx.insert_document(a, &v, e, &row, crate::EnvelopeKind::Envelope))
            );
        }
        // The second document is converted: its first blob is the source.
        let converted = document(e, document_id, 1, &pdf);
        assert!(
            tx!(s, tx => tx.store_converted_document(a, &v, e, &converted, crate::EnvelopeKind::Envelope))
        );

        // A change nobody may make takes nothing.
        let mut tx = s.store.begin().await.unwrap();
        let strangers = RecipientRow {
            template_required: None,
            name: "New".to_owned(),
            ..s.first.clone()
        };
        let o = s.team.other();
        assert!(
            !tx.update_recipient(a, &o, e, &strangers, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        );
        assert!(
            !tx.delete_recipient(a, &o, e, 1, crate::EnvelopeKind::Envelope)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
        assert!(s.kept(own.blob).await);

        if removed {
            s.remove(1).await;
        } else {
            s.change(1, |r| r.name = "New".to_owned()).await;
        }
        assert!(!s.kept(own.blob).await, "{removed}");
        assert!(s.kept(shared.id).await, "{removed}");
        assert!(s.kept(source.id).await, "{removed}");
    }
}

pub(super) async fn recipient_actor_round_trips(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let (a, v, e) = (s.account(), s.team.sender(), s.envelope.id);
    let actors = [
        Actor::User {
            id: s.team.sender.id,
            name: "A User".to_owned(),
        },
        Actor::Recipient {
            guid: s.first.recipient_id_guid,
            name: "Ana".to_owned(),
        },
        Actor::System,
    ];
    let mut events: Vec<AuditEventRow> = Vec::new();
    for actor in actors {
        let event = audit_event(a, e, events.last(), at(0), actor, Some("192.0.2.1"));
        assert!(tx!(s, tx => tx.append_audit_event(a, &v, &event, crate::EnvelopeKind::Envelope)));
        events.push(event);
    }
    let stored = tx!(s, tx => tx.audit_events(a, &v, e, crate::EnvelopeKind::Envelope));
    assert_eq!(stored, events);
    let chain: Vec<_> = stored.iter().map(|r| (r.record.clone(), r.hash)).collect();
    assert_eq!(verify_chain(&chain), Ok(()));
}

pub(super) async fn mails_end_once(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let to_first = MailTarget::Recipient(s.first.recipient_id_guid);
    let mails = [
        s.queue(to_first, MailKind::Invitation).await,
        s.queue(to_first, MailKind::Voided).await,
        s.queue(MailTarget::Sender(s.envelope.id), MailKind::Declined)
            .await,
    ];
    for mail in &mails {
        assert_eq!(tx!(s, tx => tx.mail(mail.id)), Some(mail.clone()));
    }
    assert_eq!(tx!(s, tx => tx.mail(Uuid::new_v4())), None);

    for (mail, status) in
        mails
            .iter()
            .zip([MailStatus::Sent, MailStatus::Dropped, MailStatus::Failed])
    {
        assert!(tx!(s, tx => tx.finish_mail(mail.id, status)));
        assert!(!tx!(s, tx => tx.finish_mail(mail.id, MailStatus::Failed)));
        let ended = tx!(s, tx => tx.mail(mail.id)).unwrap();
        assert_eq!(ended.status, status);
        // The server took it after all: a fact, once.
        let news = status != MailStatus::Sent;
        assert_eq!(
            tx!(s, tx => tx.finish_mail(mail.id, MailStatus::Sent)),
            news
        );
        for status in [MailStatus::Sent, MailStatus::Dropped] {
            assert!(!tx!(s, tx => tx.finish_mail(mail.id, status)));
        }
        let ended = tx!(s, tx => tx.mail(mail.id)).unwrap();
        assert_eq!(ended.status, MailStatus::Sent);
    }
    assert!(!tx!(s, tx => tx.finish_mail(Uuid::new_v4(), MailStatus::Sent)));

    // Of the mails whose job has failed, those nobody has ended.
    let mut failed = Vec::new();
    for (fails, ends) in [(true, false), (true, true), (false, false)] {
        let mail = s.queue(to_first, MailKind::Invitation).await;
        let job = NewJob {
            kind: DELIVER_MAIL_KIND.to_owned(),
            payload: json!({ "mail": mail.id }),
            ..NewJob::default()
        };
        tx!(s, tx => tx.enqueue_job(job));
        let claimed = s.store.claim_jobs("w", &[DELIVER_MAIL_KIND], 1, IDLE).await;
        let claimed = claimed.unwrap().remove(0);
        let token = claimed.lease.unwrap();
        let result = s.store.fail_job(claimed.id, &token, "no", fails).await;
        result.unwrap();
        if ends {
            assert!(tx!(s, tx => tx.finish_mail(mail.id, MailStatus::Failed)));
        } else if fails {
            failed.push(mail);
        }
    }
    assert_eq!(tx!(s, tx => tx.mails_of_failed_jobs()), failed);

    // To nobody.
    let mut tx = s.store.begin().await.unwrap();
    let lost = MailRow {
        whatsapp: false,
        channel: signxline_core::mail::Channel::Email,
        notice: None,
        carries_warning: false,
        id: Uuid::new_v4(),
        to: MailTarget::Recipient(RecipientIdGuid::new()),
        kind: MailKind::Voided,
        status: MailStatus::Queued,
    };
    assert!(tx.insert_mail(&lost).await.is_err());
}

/// A mail leads to its envelope, and knows an address that has changed.
pub(super) async fn a_mail_knows_its_place(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let to_first = MailTarget::Recipient(s.first.recipient_id_guid);
    let to_sender = MailTarget::Sender(s.envelope.id);
    let old = s.queue(to_first, MailKind::Invitation).await;
    let sender = s.queue(to_sender, MailKind::Declined).await;
    let place = |mail: &MailRow, same_address, in_doubt| MailPlace {
        mail: mail.clone(),
        account: s.envelope.account_id,
        envelope: s.envelope.id,
        same_address,
        in_doubt,
        undelivered: false,
    };
    for mail in [&old, &sender] {
        let found = tx!(s, tx => tx.mail_place(mail.id));
        assert_eq!(found, Some(place(mail, true, false)));
    }
    s.change(1, |r| r.email = "new@example.test".to_owned())
        .await;
    let new = s.queue(to_first, MailKind::Invitation).await;
    assert!(tx!(s, tx => tx.begin_mail(old.id)));
    for (mail, same) in [(&old, false), (&sender, true), (&new, true)] {
        let found = tx!(s, tx => tx.mail_place(mail.id));
        assert_eq!(found, Some(place(mail, same, mail.id == old.id)));
    }
    assert_eq!(tx!(s, tx => tx.mail_place(Uuid::new_v4())), None);
    // Only a text has a report of the provider.
    assert!(!tx!(s, tx => tx.text_undelivered(old.id)));
    // One that has ended isn't begun.
    assert!(tx!(s, tx => tx.finish_mail(new.id, MailStatus::Dropped)));
    for id in [new.id, Uuid::new_v4()] {
        assert!(!tx!(s, tx => tx.begin_mail(id)));
    }
}

/// A mail may have arrived from the start of an attempt until that is refused,
/// or for good if nobody learns its result.
pub(super) async fn a_refusal_takes_back_one_attempt(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let to_first = MailTarget::Recipient(s.first.recipient_id_guid);
    let mail = s.queue(to_first, MailKind::Invitation).await;
    let begin = async || assert!(tx!(s, tx => tx.begin_mail(mail.id)));
    let refuse = async || tx!(s, tx => tx.refuse_mail(mail.id));
    let in_doubt = async || {
        let place = tx!(s, tx => tx.mail_place(mail.id)).unwrap();
        assert_eq!(s.invited().await.len(), usize::from(place.in_doubt));
        place.in_doubt
    };
    assert!(!in_doubt().await);
    // Nothing to take back.
    assert!(!refuse().await);
    for _ in 0..2 {
        begin().await;
        assert!(in_doubt().await);
        assert!(refuse().await);
        assert!(!in_doubt().await);
    }
    // Two at once, or one whose result is lost and another.
    begin().await;
    begin().await;
    assert!(refuse().await);
    assert!(in_doubt().await);
    // The other's comes after the mail has ended.
    assert!(tx!(s, tx => tx.finish_mail(mail.id, MailStatus::Failed)));
    assert!(in_doubt().await);
    assert!(refuse().await);
    assert!(!in_doubt().await);
    assert!(!refuse().await);
    assert!(!tx!(s, tx => tx.refuse_mail(Uuid::new_v4())));
}

/// Before a recipient goes: of their mails, those that are queued and may have
/// arrived. Not if that is rolled back.
pub(super) async fn doubtful_mails_are_dropped(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let (first, second) = (s.first.recipient_id_guid, s.second.recipient_id_guid);
    let begun = async |to, kind| {
        let mail = s.queue(to, kind).await;
        assert!(tx!(s, tx => tx.begin_mail(mail.id)));
        mail
    };
    let to_first = MailTarget::Recipient(first);
    let doubtful = begun(to_first, MailKind::Invitation).await;
    let mut others = vec![
        s.queue(to_first, MailKind::Voided).await,
        begun(MailTarget::Recipient(second), MailKind::Invitation).await,
        begun(MailTarget::Sender(s.envelope.id), MailKind::Declined).await,
    ];
    let refused = begun(to_first, MailKind::Invitation).await;
    assert!(tx!(s, tx => tx.refuse_mail(refused.id)));
    others.push(refused);
    for status in [MailStatus::Sent, MailStatus::Dropped, MailStatus::Failed] {
        let mail = begun(to_first, MailKind::Invitation).await;
        assert!(tx!(s, tx => tx.finish_mail(mail.id, status)));
        others.push(MailRow { status, ..mail });
    }

    let dropped = MailRow {
        status: MailStatus::Dropped,
        ..doubtful.clone()
    };
    let mut tx = s.store.begin().await.unwrap();
    let mails = tx.drop_doubtful_mails(first).await.unwrap();
    assert_eq!(mails, std::slice::from_ref(&dropped));
    tx.rollback().await.unwrap();
    assert_eq!(tx!(s, tx => tx.mail(doubtful.id)), Some(doubtful));

    let mails = tx!(s, tx => tx.drop_doubtful_mails(first));
    assert_eq!(mails, std::slice::from_ref(&dropped));
    assert_eq!(tx!(s, tx => tx.mail(dropped.id)), Some(dropped));
    // Once.
    assert!(tx!(s, tx => tx.drop_doubtful_mails(first)).is_empty());
    for other in others {
        assert_eq!(tx!(s, tx => tx.mail(other.id)), Some(other));
    }
}

pub(super) async fn invited_at_this_address(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let (first, second) = (s.first.recipient_id_guid, s.second.recipient_id_guid);
    assert!(s.invited().await.is_empty());
    s.queue(MailTarget::Recipient(second), MailKind::Voided)
        .await;
    s.queue(MailTarget::Sender(s.envelope.id), MailKind::Declined)
        .await;
    assert!(s.invited().await.is_empty());
    // One that is queued has told them nothing. From the start of an attempt
    // it may have arrived: the server can take a mail and the answer get lost.
    let mail = s
        .queue(MailTarget::Recipient(second), MailKind::Invitation)
        .await;
    assert!(s.invited().await.is_empty());
    assert!(tx!(s, tx => tx.finish_mail(mail.id, MailStatus::Dropped)));
    assert!(s.invited().await.is_empty());
    for status in [MailStatus::Dropped, MailStatus::Failed, MailStatus::Sent] {
        // Without the rows of the round before.
        s.remove(2).await;
        s.insert(&s.second).await;
        let mail = s
            .queue(MailTarget::Recipient(second), MailKind::Invitation)
            .await;
        assert!(tx!(s, tx => tx.begin_mail(mail.id)));
        assert_eq!(s.invited().await, HashSet::from([second]));
        assert!(tx!(s, tx => tx.finish_mail(mail.id, status)));
        assert_eq!(s.invited().await, HashSet::from([second]), "{status:?}");
        // One that was sent has arrived, whatever came of another attempt.
        assert!(tx!(s, tx => tx.refuse_mail(mail.id)));
        let sent = status == MailStatus::Sent;
        assert_eq!(s.invited().await.contains(&second), sent, "{status:?}");
    }
    // A reminder and a warning tell of the envelope as well.
    for kind in [MailKind::Reminder, MailKind::Warning] {
        s.remove(2).await;
        s.insert(&s.second).await;
        let mail = MailRow {
            whatsapp: false,
            channel: signxline_core::mail::Channel::Email,
            notice: Some(crate::NoticeStamp {
                generation: 1,
                occurrence: 1,
                address_version: 1,
            }),
            carries_warning: false,
            id: Uuid::new_v4(),
            to: MailTarget::Recipient(second),
            kind,
            status: MailStatus::Queued,
        };
        tx!(s, tx => tx.insert_mail(&mail));
        assert!(tx!(s, tx => tx.begin_mail(mail.id)));
        assert_eq!(s.invited().await, HashSet::from([second]), "{kind:?}");
    }
    s.remove(2).await;
    let mail = s
        .queue(MailTarget::Recipient(first), MailKind::Invitation)
        .await;
    assert!(tx!(s, tx => tx.begin_mail(mail.id)));
    assert_eq!(s.invited().await, HashSet::from([first]));
    let foreign = tx!(s, tx => tx.invited_recipients(AccountId::new(), s.envelope.id));
    assert!(foreign.is_empty());

    let email = s.first.email.clone();
    s.change(1, |r| r.email = "new@example.test".to_owned())
        .await;
    assert!(s.invited().await.is_empty());
    s.change(1, |r| r.email = email).await;
    assert_eq!(s.invited().await, HashSet::from([first]));
}

pub(super) async fn expired_signing_rows_go(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let clean = async |now: OffsetDateTime| tx!(s, tx => tx.delete_expired_signing(now));
    let day = 24 * HOUR;

    let link = s.link(1).await;
    assert_eq!(clean(link.expires_at - ms(1)).await, 0);
    assert_eq!(clean(link.expires_at).await, 1);

    // Ended at `at(30)`, and never ended, so over after 12 hours at the latest.
    let (ended, left) = (s.session(1, None).await, s.session(1, None).await);
    // The links they came by.
    assert_eq!(clean(at(HOUR)).await, 2);
    let row = |session: &SigningSessionRow| {
        let (id, secret) = (session.id, session.secret_hash);
        let store = s.store.clone();
        async move {
            let mut tx = store.begin().await.unwrap();
            tx.session_for_redirect(id, secret).await.unwrap()
        }
    };
    assert!(s.holds(&ended, at(30)).await.is_some());
    s.end(&s.grant(1, &ended).await, at(30)).await;
    assert_eq!(clean(at(30 + day) - ms(1)).await, 0);
    assert_eq!(clean(at(30 + day)).await, 1);
    assert!(row(&ended).await.is_none());
    assert!(row(&left).await.is_some());
    assert_eq!(clean(at(12 * HOUR + day) - ms(1)).await, 0);
    assert_eq!(clean(at(12 * HOUR + day)).await, 1);
    assert!(row(&left).await.is_none());

    let view = s.view(1).await;
    let kept = view.expires_at + time::Duration::days(30);
    assert_eq!(clean(kept - ms(1)).await, 0);
    assert!(tx!(s, tx => tx.recipient_view(view.token_hash)).is_some());
    assert_eq!(clean(kept).await, 1);
    assert!(tx!(s, tx => tx.recipient_view(view.token_hash)).is_none());
}

/// A link, a view, a session, a value, an adoption and two mails of recipient
/// 1, and an audit event by them.
async fn everything(s: &Signing) -> (SigningLinkRow, RecipientViewRow, SessionGrant, MailRow) {
    let link = s.link(1).await;
    let view = s.view(1).await;
    let session = s.session(1, Some(&view)).await;
    let grant = s.grant(1, &session).await;
    let saved = s.save(&grant, s.field(1).await, 1, Some(json!(1))).await;
    assert_eq!(saved, Save::Saved);
    let adopted = s.adoption(grant.at.guid).await;
    let done = tx!(s, tx => tx.insert_adopted_signature(&grant, IDLE, at(1), &adopted));
    assert_eq!(done, Checked::Done);
    let mail = s
        .queue(MailTarget::Recipient(grant.at.guid), MailKind::Invitation)
        .await;
    (link, view, grant, mail)
}

pub(super) async fn a_removed_recipient_leaves_only_the_trail(store: Arc<dyn Store>) {
    let s = signing(store).await;
    let (a, v, e) = (s.account(), s.team.sender(), s.envelope.id);
    let (link, view, grant, mail) = everything(&s).await;
    let to_sender = s.queue(MailTarget::Sender(e), MailKind::Declined).await;
    let actor = Actor::Recipient {
        guid: grant.at.guid,
        name: s.first.name.clone(),
    };
    let event = audit_event(a, e, None, at(0), actor, None);
    assert!(tx!(s, tx => tx.append_audit_event(a, &v, &event, crate::EnvelopeKind::Envelope)));

    s.remove(1).await;
    let mut tx = s.store.begin().await.unwrap();
    let opened = tx.open_signing_link(link.token_hash, Uuid::new_v4(), hash(), at(1));
    assert_eq!(opened.await.unwrap(), LinkUse::Unknown);
    assert_eq!(tx.recipient_view(view.token_hash).await.unwrap(), None);
    let session = tx
        .session_for_redirect(grant.session, grant.secret_hash)
        .await;
    assert_eq!(session.unwrap(), None);
    assert!(tx.signing_values(&grant.at).await.unwrap().is_empty());
    assert!(tx.adopted_signatures(&grant.at).await.unwrap().is_empty());
    assert_eq!(tx.mail(mail.id).await.unwrap(), None);
    assert_eq!(tx.mail(to_sender.id).await.unwrap(), Some(to_sender));
    // Nothing is left for the clean-up either.
    let deleted = tx.delete_expired_signing(at(400 * 24 * HOUR)).await;
    assert_eq!(deleted.unwrap(), 0);
    assert_eq!(
        tx.audit_events(a, &v, e, crate::EnvelopeKind::Envelope)
            .await
            .unwrap(),
        [event]
    );
}

/// The clean-up leaves a row that a transaction holds, so it can't deadlock
/// with one that holds the recipient and goes on to their rows.
pub(super) async fn cleanup_waits_for_nobody(store: Arc<dyn Store>) {
    if store.driver() == Driver::Sqlite {
        // One writer at a time: nothing overlaps.
        return;
    }
    let s = signing(store).await;
    let (held, free) = (s.session(1, None).await, s.session(1, None).await);
    // The links they came by.
    assert_eq!(tx!(s, tx => tx.delete_expired_signing(at(HOUR))), 2);
    let much_later = at(100 * HOUR);
    let mut tx = s.store.begin().await.unwrap();
    assert!(
        tx.signing_session(held.id, held.secret_hash, IDLE, at(1))
            .await
            .unwrap()
            .is_some()
    );
    let clean = async { tx!(s, tx => tx.delete_expired_signing(much_later)) };
    assert_eq!(timeout(RACE_WAIT, clean).await.expect("it waited"), 1);
    tx.commit().await.unwrap();
    let left = tx!(s, tx => tx.session_for_redirect(held.id, held.secret_hash));
    assert!(left.is_some());
    assert!(tx!(s, tx => tx.session_for_redirect(free.id, free.secret_hash)).is_none());
    assert_eq!(tx!(s, tx => tx.delete_expired_signing(much_later)), 1);
}

pub async fn group_hold(store: Arc<dyn Store>) {
    use crate::{GroupPlace, Hold, Member, MemberId, SigningGroup};
    let s = signing(store).await;
    let members: Vec<_> = ["Ann", "Bob"]
        .into_iter()
        .map(|name| Member {
            id: MemberId(Uuid::new_v4()),
            name: name.into(),
            email: format!("{name}@example.org"),
        })
        .collect();
    let g = SigningGroup {
        id: Default::default(),
        name: "Team".into(),
        email: String::new(),
        created_at: at(0),
        created_by: "sender".into(),
        modified_at: at(0),
        modified_by: s.team.sender.id,
        members,
    };
    let mut tx = s.store.begin().await.unwrap();
    let rights = tx.change_rights(s.account()).await.unwrap();
    let id = tx.save_signing_group(&rights, &g).await.unwrap().unwrap();
    tx.commit().await.unwrap();
    s.change(1, |r| {
        r.group = Some(GroupPlace {
            id,
            name: g.name.clone(),
            ..Default::default()
        })
    })
    .await;
    let before = s.read(1).await;
    let open = async |i: usize| {
        let link = SigningLinkRow {
            member: Some(g.members[i].id),
            token_hash: hash(),
            guid: before.recipient_id_guid,
            link_version: before.link_version,
            created_at: at(0),
            expires_at: at(HOUR),
        };
        tx!(s,t=>t.insert_signing_link(&link));
        let LinkUse::Opened(row, _) = s.open(&link, at(0)).await else {
            panic!()
        };
        s.grant(1, &row).await
    };
    let enter = async |grant: &SessionGrant| tx!(s,t=>t.enter_hold(grant,IDLE,at(1)));
    let mut a = open(0).await;
    assert_eq!(
        enter(&a).await,
        Hold::Mine {
            number: 1,
            taken_over: true
        }
    );
    a.hold = Some(1);
    let mut tab = open(0).await;
    assert_eq!(
        enter(&tab).await,
        Hold::Mine {
            number: 1,
            taken_over: false
        }
    );
    tab.hold = Some(1);
    s.end(&tab, at(1)).await;
    let b = open(1).await;
    assert_eq!(enter(&b).await, Hold::Busy);
    assert!(tx!(s,t=>t.granted_session(&b,IDLE,at(1))).is_none());
    assert_eq!(
        tx!(s,t=>t.delete_signing_values(&b,IDLE,at(1))),
        Checked::Refused
    );
    let field = s.field(1).await;
    assert_eq!(
        s.save(&a, field, 1, Some(json!({"text":"mine"}))).await,
        Save::Saved
    );
    s.adopt(&a, &s.adoption(a.at.guid).await).await;
    s.change(1, |r| {
        r.disclosure = Some(json!({"language":"en","hash":"00"}))
    })
    .await;
    s.end(&a, at(1)).await;
    let mut back = open(0).await;
    assert_eq!(
        enter(&back).await,
        Hold::Mine {
            number: 1,
            taken_over: false
        }
    );
    back.hold = Some(1);
    assert_eq!(s.values(&a.at).await.len(), 1);
    let prepared = s.read(1).await;
    assert!(prepared.disclosure.is_some());
    assert_eq!(tx!(s,t=>t.grant_read_only(&back,IDLE,at(1))), Checked::Done);
    assert_eq!(
        tx!(s,t=>t.fill_tabs(&back,IDLE,at(1),&[])),
        Checked::Refused
    );
    assert_eq!(
        tx!(s,t=>t.delete_signing_values(&back,IDLE,at(1))),
        Checked::Refused
    );
    assert_eq!(
        enter(&b).await,
        Hold::Mine {
            number: 2,
            taken_over: true
        }
    );
    assert_eq!(
        tx!(s,t=>t.sync_holds(b.at.envelope,IDLE,at(1))),
        vec![(1, true)]
    );
    let after = s.read(1).await;
    assert_eq!(
        (after.auth_version, after.link_version),
        (before.auth_version, before.link_version)
    );
    assert_eq!(after.person().name, "Bob");
    assert!(after.disclosure.is_none());
    assert!(s.values(&a.at).await.is_empty());
    assert!(tx!(s,t=>t.adopted_signatures(&a.at)).is_empty());
    assert!(tx!(s,t=>t.granted_session(&back,IDLE,at(1))).is_none());

    // A sender may have read the old disclosure before taking the lock.
    s.change(1, |row| *row = prepared).await;
    assert!(s.read(1).await.disclosure.is_none());

    let mut active = b;
    active.hold = Some(2);
    let mut next = open(0).await;
    let later = at(20 * MINUTE + 1);
    assert!(tx!(s,t=>t.challenge_session(&next,IDLE,at(MINUTE))).is_some());
    assert_eq!(
        tx!(s,t=>t.enter_hold(&next,IDLE,later)),
        Hold::Mine {
            number: 3,
            taken_over: true
        }
    );
    assert!(tx!(s,t=>t.granted_session(&active,IDLE,at(1))).is_none());
    next.hold = Some(3);
    s.change(1, |row| row.access_code_hash = Some(code_hash("new")))
        .await;
    assert!(tx!(s,t=>t.granted_session(&next,IDLE,later)).is_none());
}
