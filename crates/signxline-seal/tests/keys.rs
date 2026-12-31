#![cfg(feature = "server")]
//! Authorities, seal keys and revocation lists (Plan 1.6 spec §6.2), on SQLite and, with
//! `SIGNXLINE_TEST_PG_URL`, on PostgreSQL. All clocks are set by the test.

use std::sync::Arc;

use der::{Decode, Encode};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use p256::pkcs8::DecodePrivateKey;
use signxline_core::{AccountId, KeyRing, MasterKey, SealAuthorityId, SecretPurpose};
use signxline_oauth::FixedClock;
use signxline_seal::{Keys, KeysError, Reset, SealIdentity, WrongClock};
use signxline_store::{Account, SealAuthority, SealKey, Store, store_from_url};
use time::{Duration, OffsetDateTime};
use tracing_test::traced_test;
use x509_cert::Certificate;
use x509_cert::crl::CertificateList;
use x509_cert::ext::pkix::name::{DistributionPointName, GeneralName};
use x509_cert::ext::pkix::{
    AuthorityInfoAccessSyntax, AuthorityKeyIdentifier, BasicConstraints, CrlDistributionPoints,
    CrlNumber, KeyUsage, KeyUsages, SubjectKeyIdentifier,
};

const URL: &str = "https://sign.example.test";
const YEAR: Duration = Duration::days(365);
const LIST_AGE: Duration = Duration::minutes(5);

fn start() -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
}

/// A database with one account, and what its servers share.
struct Db {
    url: String,
    master: String,
    account: AccountId,
    clock: Arc<FixedClock>,
    keys: Keys,
    store: Arc<dyn Store>,
    schema: Option<(String, String)>,
    _dir: tempfile::TempDir,
}

impl Db {
    async fn new(schema: Option<(String, String)>) -> Db {
        let dir = tempfile::tempdir().unwrap();
        let url = match &schema {
            Some((base, name)) => {
                run(base, &format!("CREATE SCHEMA {name}")).await;
                let sep = if base.contains('?') { '&' } else { '?' };
                format!("{base}{sep}application_name={name}&options=-c%20search_path%3D{name}")
            }
            None => format!("sqlite://{}?mode=rwc", dir.path().join("db").display()),
        };
        let store = store_from_url(&url).await.unwrap();
        store.migrate().await.unwrap();
        let master = MasterKey::generate().to_base64();
        let clock = Arc::new(FixedClock::new(start()));
        let keys = keys(store.clone(), &master, clock.clone());
        let mut db = Db {
            url,
            master,
            account: AccountId::new(),
            clock,
            keys,
            store,
            schema,
            _dir: dir,
        };
        db.account = db.add_account().await;
        db
    }

    async fn execute(&self, sql: String) {
        if self.schema.is_some() {
            run(&self.url, &sql).await;
        } else {
            let pool = sqlx::SqlitePool::connect(&self.url).await.unwrap();
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&pool)
                .await
                .unwrap();
        }
    }

    /// Waits until `other`, which another connection to this database runs, waits for a lock.
    /// On SQLite there is nothing to see: a transaction under way keeps out every other one
    /// from its start.
    async fn waits_for_a_lock<T>(&self, other: &tokio::task::JoinHandle<T>) {
        let Some((base, name)) = &self.schema else {
            return;
        };
        let pool = sqlx::PgPool::connect(base).await.unwrap();
        let waiting = || {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS (SELECT FROM pg_stat_activity
                 WHERE application_name = $1 AND wait_event_type = 'Lock')",
            )
            .bind(name)
            .fetch_one(&pool)
        };
        while !waiting().await.unwrap() {
            assert!(!other.is_finished(), "it didn't wait for a lock");
            tokio::task::yield_now().await;
        }
    }

    async fn add_account(&self) -> AccountId {
        let account = Account {
            id: AccountId::new(),
            name: "A".into(),
            wrapped_key: self.ring().new_account_key().1,
            settings: serde_json::json!({}),
            created_at: start(),
        };
        let mut tx = self.store.begin().await.unwrap();
        tx.upsert_account(&account).await.unwrap();
        tx.commit().await.unwrap();
        account.id
    }

    fn ring(&self) -> KeyRing {
        KeyRing::new(MasterKey::from_base64(&self.master).unwrap())
    }

    /// Another server on the same database, whose clock shows `now`.
    async fn server(&self, now: OffsetDateTime) -> Arc<Keys> {
        let store = store_from_url(&self.url).await.unwrap();
        Arc::new(keys(store, &self.master, Arc::new(FixedClock::new(now))))
    }

    /// Sets the clock to `after` the start.
    fn at(&self, after: Duration) {
        self.clock.set(start() + after);
    }

    async fn current(&self) -> Result<SealIdentity, KeysError> {
        self.keys.current(self.account).await
    }

    async fn authorities(&self) -> Vec<SealAuthority> {
        let mut tx = self.store.begin().await.unwrap();
        tx.seal_authorities().await.unwrap()
    }

    /// The only authority.
    async fn authority(&self) -> SealAuthority {
        let mut all = self.authorities().await;
        assert_eq!(all.len(), 1);
        all.remove(0)
    }

    async fn key(&self) -> SealKey {
        self.key_of(self.account).await.expect("a key in use")
    }

    async fn key_of(&self, account: AccountId) -> Option<SealKey> {
        let mut tx = self.store.begin().await.unwrap();
        tx.seal_key_current(account).await.unwrap()
    }

    async fn still_good(&self, identity: &SealIdentity) -> bool {
        let mut tx = self.store.begin().await.unwrap();
        self.keys.still_good(&mut *tx, identity).await.unwrap()
    }

    async fn end(self) {
        if let Some((base, name)) = &self.schema {
            run(base, &format!("DROP SCHEMA {name} CASCADE")).await;
        }
    }
}

fn keys(store: Arc<dyn Store>, master: &str, clock: Arc<FixedClock>) -> Keys {
    let ring = KeyRing::new(MasterKey::from_base64(master).unwrap());
    Keys::new(store, ring, clock, Some(URL.into()), None)
}

async fn run(base: &str, sql: &str) {
    use sqlx::Connection;
    let mut c = sqlx::PgConnection::connect(base).await.unwrap();
    let sql = sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_owned()));
    sql.execute(&mut c).await.unwrap();
}

/// Runs `case` on each database there is.
async fn on_each<F: AsyncFn(&Db)>(case: F) {
    let mut schemas = vec![None];
    match std::env::var("SIGNXLINE_TEST_PG_URL") {
        Ok(base) => {
            let name = format!("seal_{}", uuid::Uuid::new_v4().simple());
            schemas.push(Some((base, name)));
        }
        Err(_) => println!("skipped on PostgreSQL: SIGNXLINE_TEST_PG_URL unset"),
    }
    for schema in schemas {
        let db = Db::new(schema).await;
        case(&db).await;
        db.end().await;
    }
}

/// The metrics of this thread, which is the whole of a `#[tokio::test]`.
fn metrics() -> (PrometheusHandle, metrics::LocalRecorderGuard<'static>) {
    let recorder = Box::leak(Box::new(PrometheusBuilder::new().build_recorder()));
    let handle = recorder.handle();
    (handle, metrics::set_default_local_recorder(recorder))
}

fn failed(metrics: &PrometheusHandle) -> Option<bool> {
    let text = metrics.render();
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("signxline_crl_renewal_failed "))?;
    Some(line != "0")
}

fn wrong_clock<T: std::fmt::Debug>(result: Result<T, KeysError>) -> WrongClock {
    match result {
        Err(KeysError::WrongClock(clock)) => clock,
        other => panic!("expected WrongClock, got {other:?}"),
    }
}

fn list(authority: &SealAuthority) -> CertificateList {
    let list = authority.crl.as_ref().expect("a list");
    let parsed = CertificateList::from_der(&list.der).unwrap();
    let tbs = &parsed.tbs_cert_list;
    assert_eq!(time(&tbs.this_update), list.this_update);
    assert_eq!(time(tbs.next_update.as_ref().unwrap()), list.next_update);
    assert_eq!(number(&parsed), authority.crl_number);
    parsed
}

fn number(list: &CertificateList) -> u64 {
    let extensions = list.tbs_cert_list.crl_extensions.as_ref().unwrap();
    let found = extensions
        .iter()
        .find(|e| e.extn_id == <CrlNumber as const_oid::AssociatedOid>::OID);
    let number = CrlNumber::from_der(found.unwrap().extn_value.as_bytes()).unwrap();
    let bytes = number.0.as_bytes();
    bytes.iter().fold(0, |n, b| n << 8 | u64::from(*b))
}

/// The serial numbers on the authority's list.
fn revoked(authority: &SealAuthority) -> Vec<Vec<u8>> {
    let entries = list(authority).tbs_cert_list.revoked_certificates;
    let entries = entries.unwrap_or_default();
    let serials = entries.iter().map(|e| e.serial_number.as_bytes().to_vec());
    serials.collect()
}

fn time(time: &x509_cert::time::Time) -> OffsetDateTime {
    OffsetDateTime::UNIX_EPOCH + time.to_unix_duration()
}

fn this_update(authority: &SealAuthority) -> OffsetDateTime {
    authority.crl.as_ref().expect("a list").this_update
}

fn starts(identity: &SealIdentity) -> OffsetDateTime {
    let certificate = Certificate::from_der(&identity.chain()[0]).unwrap();
    time(&certificate.tbs_certificate().validity().not_before)
}

fn verify(issuer: &Certificate, signed: &[u8], signature: &[u8]) {
    use p256::ecdsa::signature::Verifier;
    use p256::ecdsa::{DerSignature, VerifyingKey};
    let info = issuer.tbs_certificate().subject_public_key_info();
    let key = VerifyingKey::from_sec1_bytes(info.subject_public_key.raw_bytes()).unwrap();
    let signature = DerSignature::try_from(signature).unwrap();
    key.verify(signed, &signature).unwrap();
}

// ------------------------------------------------------- making and choosing

#[tokio::test]
async fn two_servers_make_one_authority_and_one_key() {
    on_each(async |db| {
        let (a, b) = (db.server(start()).await, db.server(start()).await);
        let account = db.account;
        let one = tokio::spawn(async move { a.current(account).await.unwrap() });
        let other = tokio::spawn(async move { b.current(account).await.unwrap() });
        let (one, other) = (one.await.unwrap(), other.await.unwrap());
        assert_eq!(one.chain(), other.chain());
        let authority = db.authority().await;
        assert_eq!(authority.crl_number, 1);
        assert_eq!(one.chain()[1], authority.certificate);
        // And it stays.
        assert_eq!(db.current().await.unwrap().chain(), one.chain());
        assert_eq!(db.authority().await, authority);
    })
    .await;
}

#[tokio::test]
async fn an_unknown_account_gets_no_key() {
    on_each(async |db| {
        let result = db.keys.current(AccountId::new()).await;
        assert!(matches!(result, Err(KeysError::Store(_))), "{result:?}");
        assert_eq!(db.authorities().await, []);
    })
    .await;
}

#[tokio::test]
async fn what_certificates_and_lists_hold() {
    on_each(async |db| {
        let identity = db.current().await.unwrap();
        let stored = db.authority().await;
        let [leaf, authority] = identity.chain() else {
            panic!("{} certificates", identity.chain().len())
        };
        let leaf = Certificate::from_der(leaf).unwrap();
        let authority = Certificate::from_der(authority).unwrap();
        for certificate in [&leaf, &authority] {
            let signed = certificate.tbs_certificate().to_der().unwrap();
            verify(&authority, &signed, certificate.signature().raw_bytes());
            let validity = certificate.tbs_certificate().validity();
            assert_eq!(time(&validity.not_before), start() - Duration::HOUR);
            let serial = certificate.tbs_certificate().serial_number().as_bytes();
            assert_eq!(serial.len(), 16);
            assert_eq!(serial[0] & 0xC0, 0x40);
        }
        let from = start() - Duration::HOUR;
        let (leaf, authority) = (leaf.tbs_certificate(), authority.tbs_certificate());
        assert_eq!(time(&leaf.validity().not_after), from + YEAR * 5);
        assert_eq!(time(&authority.validity().not_after), from + YEAR * 20);

        assert_eq!(authority.extensions().unwrap().len(), 3);
        let basic = authority.get_extension::<BasicConstraints>().unwrap();
        let ca = BasicConstraints {
            ca: true,
            path_len_constraint: Some(0),
        };
        assert_eq!(basic, Some((true, ca)));
        let usage = authority.get_extension::<KeyUsage>().unwrap();
        let ca = KeyUsage(KeyUsages::KeyCertSign | KeyUsages::CRLSign);
        assert_eq!(usage, Some((true, ca)));
        let id = authority.get_extension::<SubjectKeyIdentifier>().unwrap();
        let (_, id) = id.unwrap();

        assert_eq!(leaf.extensions().unwrap().len(), 5);
        assert_eq!(leaf.issuer(), authority.subject());
        let (_, basic) = leaf.get_extension::<BasicConstraints>().unwrap().unwrap();
        assert!(!basic.ca);
        let usage = leaf.get_extension::<KeyUsage>().unwrap();
        let signing = KeyUsage(KeyUsages::DigitalSignature | KeyUsages::NonRepudiation);
        assert_eq!(usage, Some((true, signing)));
        let aki = leaf.get_extension::<AuthorityKeyIdentifier>().unwrap();
        assert_eq!(aki.unwrap().1.key_identifier.as_ref(), Some(&id.0));
        let address = format!("{URL}/seal/{}", stored.id);
        let points = leaf.get_extension::<CrlDistributionPoints>().unwrap();
        let point = points.unwrap().1.0.remove(0).distribution_point;
        let Some(DistributionPointName::FullName(names)) = point else {
            panic!("{point:?}")
        };
        let uri = |name: &GeneralName| match name {
            GeneralName::UniformResourceIdentifier(uri) => uri.to_string(),
            other => panic!("{other:?}"),
        };
        assert_eq!(uri(&names[0]), format!("{address}.crl"));
        let access = leaf.get_extension::<AuthorityInfoAccessSyntax>().unwrap();
        let access = access.unwrap().1.0.remove(0);
        assert_eq!(
            access.access_method,
            const_oid::db::rfc5280::ID_AD_CA_ISSUERS
        );
        assert_eq!(uri(&access.access_location), format!("{address}.cer"));

        let list = list(&stored);
        let signed = list.tbs_cert_list.to_der().unwrap();
        let issuer = Certificate::from_der(&stored.certificate).unwrap();
        verify(&issuer, &signed, list.signature.raw_bytes());
        let tbs = &list.tbs_cert_list;
        assert_eq!(tbs.version, x509_cert::Version::V2);
        assert_eq!(&tbs.issuer, authority.subject());
        assert_eq!(time(&tbs.this_update), start() - LIST_AGE);
        let next = tbs.next_update.as_ref().map(time);
        assert_eq!(next, Some(start() - LIST_AGE + Duration::days(30)));
        assert_eq!(tbs.revoked_certificates, None);
        let extensions = tbs.crl_extensions.as_ref().unwrap();
        assert_eq!(extensions.len(), 2);
        let aki = AuthorityKeyIdentifier::from_der(extensions[0].extn_value.as_bytes()).unwrap();
        assert_eq!(aki.key_identifier, Some(id.0));
        assert_eq!(number(&list), 1);
    })
    .await;
}

#[tokio::test]
async fn without_an_address_certificates_name_none() {
    on_each(async |db| {
        let keys = Keys::new(db.store.clone(), db.ring(), db.clock.clone(), None, None);
        let identity = keys.current(db.account).await.unwrap();
        let leaf = Certificate::from_der(&identity.chain()[0]).unwrap();
        let leaf = leaf.tbs_certificate();
        assert_eq!(leaf.extensions().unwrap().len(), 3);
        let points = leaf.get_extension::<CrlDistributionPoints>().unwrap();
        assert_eq!(points, None);
        let access = leaf.get_extension::<AuthorityInfoAccessSyntax>().unwrap();
        assert_eq!(access, None);
    })
    .await;
}

#[tokio::test]
async fn a_certificate_is_renewed_a_year_before_its_end() {
    on_each(async |db| {
        let first = db.current().await.unwrap();
        let end = YEAR * 5 - Duration::HOUR;
        db.at(end - Duration::days(366));
        assert_eq!(db.current().await.unwrap().chain(), first.chain());
        db.at(end - Duration::days(364));
        let second = db.current().await.unwrap();
        assert_ne!(second.chain()[0], first.chain()[0]);
        assert_eq!(second.chain()[1], first.chain()[1]);
        let authority = db.authority().await;
        assert_eq!(authority.crl_number, 2);
        // Replaced, not revoked: a job that began with the old key may finish.
        assert_eq!(revoked(&authority), Vec::<Vec<u8>>::new());
        assert!(db.still_good(&first).await);
        db.at(end + Duration::SECOND);
        assert!(!db.still_good(&first).await);
        assert!(db.still_good(&second).await);
    })
    .await;
}

#[tokio::test]
async fn an_authority_near_its_end_is_replaced() {
    on_each(async |db| {
        db.current().await.unwrap();
        // With a little over 5 years left it still issues, and its certificate ends with it at
        // the latest.
        let end = YEAR * 20 - Duration::HOUR;
        db.at(end - YEAR * 5);
        let last = db.current().await.unwrap();
        let old = db.authority().await;
        let key = db.key().await;
        assert!(key.not_after <= old.not_after);

        db.at(end - YEAR * 5 + Duration::days(1));
        db.keys
            .rotate(db.account, false)
            .await
            .unwrap()
            .new
            .unwrap();
        let new = db.current().await.unwrap();
        assert_ne!(new.chain()[1], last.chain()[1]);
        let all = db.authorities().await;
        assert_eq!(all.len(), 2);
        assert!(all[0].replaced_at.is_some() && all[1].replaced_at.is_none());
        assert!(this_update(&all[1]) >= all[1].not_before);

        // The old one's list is still renewed.
        let number = all[0].crl_number;
        db.clock.advance(Duration::days(8));
        assert!(db.keys.renew_lists().await.unwrap());
        let found = db.keys.find_authority(Some(old.id)).await.unwrap().unwrap();
        assert_eq!(found.crl_number, number + 1);
        assert!(found.crl.is_some());
    })
    .await;
}

// ---------------------------------------------------------------- revocation

#[tokio::test]
async fn a_revoked_key_is_listed_at_once() {
    on_each(async |db| {
        let job = db.current().await.unwrap();
        let old = db.key().await;
        assert!(db.still_good(&job).await);
        db.at(Duration::HOUR);
        let done = db.keys.rotate(db.account, true).await.unwrap();
        assert_eq!(done.revoked.as_ref(), Some(&old.serial));
        assert_eq!(done.clock, None);
        let new = done.new.unwrap().unwrap();
        assert_eq!(db.key().await.id, new);
        assert!(!db.still_good(&job).await);
        assert!(db.still_good(&db.current().await.unwrap()).await);
        let authority = db.authority().await;
        assert_eq!(revoked(&authority), [old.serial]);
        assert_eq!(authority.crl_number, 3);
        assert_eq!(this_update(&authority), start() + Duration::HOUR - LIST_AGE);
        let entries = list(&authority).tbs_cert_list.revoked_certificates;
        let date = time(&entries.unwrap()[0].revocation_date);
        assert_eq!(date, start() + Duration::HOUR);

        // Without --revoke the old one stays off the list.
        db.keys
            .rotate(db.account, false)
            .await
            .unwrap()
            .new
            .unwrap();
        assert_ne!(db.key().await.id, new);
        assert_eq!(revoked(&db.authority().await).len(), 1);

        let nobody = db.keys.rotate(AccountId::new(), true).await;
        assert!(matches!(nobody, Err(KeysError::NoAccount(_))));
    })
    .await;
}

/// Whatever comes first, the last list has the revocation and the highest number.
#[tokio::test]
async fn nothing_overwrites_a_revocation() {
    #[derive(Clone, Copy, Debug)]
    enum Other {
        Renewal,
        Reset,
        Certificate,
    }
    async fn other(keys: &Keys, what: Other, account: AccountId) {
        match what {
            Other::Renewal => assert!(keys.renew_lists().await.unwrap()),
            Other::Reset => {
                keys.reset_lists().await.unwrap();
            }
            Other::Certificate => {
                keys.current(account).await.unwrap();
            }
        }
    }
    for what in [Other::Renewal, Other::Reset, Other::Certificate] {
        for revoke_first in [Some(true), Some(false), None] {
            on_each(async |db| {
                db.current().await.unwrap();
                let serial = db.key().await.serial;
                let later = start() + Duration::days(8);
                let (a, b) = (db.server(later).await, db.server(later).await);
                let (account, second) = (db.account, db.add_account().await);
                let revoke = async move {
                    let done = a.rotate(account, true).await.unwrap();
                    assert!(done.revoked.is_some());
                    done.new.unwrap();
                };
                let other = async move { other(&b, what, second).await };
                match revoke_first {
                    Some(true) => {
                        revoke.await;
                        other.await;
                    }
                    Some(false) => {
                        other.await;
                        revoke.await;
                    }
                    // At once.
                    None => {
                        let (one, two) = (tokio::spawn(revoke), tokio::spawn(other));
                        one.await.unwrap();
                        two.await.unwrap();
                    }
                }
                let authority = db.authority().await;
                assert_eq!(revoked(&authority), [serial], "{what:?} {revoke_first:?}");
                // The first list, the revocation's and the new certificate's, and the other's
                // unless that had nothing to do.
                let number = authority.crl_number;
                assert!(number == 4 || matches!(what, Other::Renewal) && number == 3);
            })
            .await;
        }
    }
}

/// Each kind of list waits for a revocation that is under way, and then has it.
#[tokio::test]
async fn a_list_waits_for_the_lock() {
    for what in ["renewal", "reset", "certificate"] {
        on_each(async |db| {
            db.current().await.unwrap();
            let (authority, key) = (db.authority().await, db.key().await);
            let second = db.add_account().await;
            let server = db.server(start() + Duration::days(8)).await;
            let mut tx = db.store.begin().await.unwrap();
            tx.lock_seal_authority(authority.id).await.unwrap();
            assert!(tx.revoke_seal_key(key.id, start()).await.unwrap());
            let other = tokio::spawn(async move {
                match what {
                    "renewal" => assert!(server.renew_lists().await.unwrap()),
                    "reset" => drop(server.reset_lists().await.unwrap()),
                    _ => drop(server.current(second).await.unwrap()),
                }
            });
            db.waits_for_a_lock(&other).await;
            let list = authority.crl.unwrap();
            tx.put_seal_crl(authority.id, 2, &list).await.unwrap();
            tx.commit().await.unwrap();
            other.await.unwrap();
            let after = db.authority().await;
            assert_eq!(after.crl_number, 3, "{what}");
            assert_eq!(revoked(&after), [key.serial], "{what}");
        })
        .await;
    }
}

// -------------------------------------------------------------- wrong clocks

#[tokio::test]
async fn clocks_may_differ_by_four_minutes() {
    on_each(async |db| {
        let ahead = start() + Duration::minutes(4);
        let (a, b) = (db.server(ahead).await, db.server(start()).await);
        let (one, two) = (db.account, db.add_account().await);
        let one = tokio::spawn(async move { a.current(one).await.unwrap() });
        let two = tokio::spawn(async move { b.current(two).await.unwrap() });
        let (one, two) = (one.await.unwrap(), two.await.unwrap());
        let listed = this_update(&db.authority().await);
        assert!(listed >= starts(&one).max(starts(&two)));
        assert!(listed <= start());
    })
    .await;
}

#[tokio::test]
async fn a_small_correction_of_the_clock_does_no_harm() {
    on_each(async |db| {
        db.current().await.unwrap();
        let before = this_update(&db.authority().await);
        db.at(-Duration::seconds(10));
        let second = db.add_account().await;
        db.keys.current(second).await.unwrap();
        assert_eq!(this_update(&db.authority().await), before);
        assert!(db.keys.renew_lists().await.unwrap());
    })
    .await;
}

#[tokio::test]
async fn a_clock_that_was_six_minutes_ahead() {
    let (metrics, _guard) = metrics();
    on_each(async |db| {
        db.current().await.unwrap();
        assert!(db.keys.renew_lists().await.unwrap());
        assert_eq!(failed(&metrics), Some(false));
        let before = db.authority().await;
        let second = db.add_account().await;
        db.at(-Duration::minutes(6));
        let error = db.keys.current(second).await.unwrap_err();
        let text = error.to_string();
        let clock = wrong_clock(Err::<(), _>(error));
        assert_eq!(clock.ours, start() - Duration::minutes(6));
        assert_eq!(clock.stored, start() - LIST_AGE);
        for part in [
            "2027-01-15T07:54:00Z",
            "2027-01-15T07:55:00Z",
            "signxline keys reset-crl",
        ] {
            assert!(text.contains(part), "{text}");
        }
        assert_eq!(failed(&metrics), Some(true));
        assert_eq!(db.authority().await, before);
        assert_eq!(db.key_of(second).await, None);
        // The account that has a key isn't held up.
        db.current().await.unwrap();

        db.at(-Duration::minutes(4));
        db.keys.current(second).await.unwrap();
        assert!(db.keys.renew_lists().await.unwrap());
        assert_eq!(failed(&metrics), Some(false));
    })
    .await;
}

#[tokio::test]
async fn a_clock_that_was_three_days_ahead() {
    on_each(async |db| {
        // An authority and a revoked key from before, and a key from the wrong time.
        db.current().await.unwrap();
        let bad = db.key().await.serial;
        db.keys.rotate(db.account, true).await.unwrap().new.unwrap();
        db.at(Duration::days(3));
        let second = db.add_account().await;
        let early = db.keys.current(second).await.unwrap();
        for back in [Duration::ZERO, Duration::minutes(10)] {
            db.at(back);
            let third = db.add_account().await;
            for account in [second, third] {
                let clock = wrong_clock(db.keys.current(account).await);
                assert_eq!(clock.ours, start() + back);
                assert!(clock.stored > start() + Duration::days(2));
            }
            assert!(!db.keys.renew_lists().await.unwrap());
            assert!(!db.still_good(&early).await);
        }
        let number = db.authority().await.crl_number;
        let now = start() + Duration::minutes(10);
        let (ours, done) = db.keys.reset_lists().await.unwrap();
        assert_eq!(ours, now);
        let authority = db.authority().await;
        assert_eq!(done, [(authority.id, Reset::List(number + 1))]);
        assert_eq!(authority.crl_number, number + 1);
        assert_eq!(this_update(&authority), now - LIST_AGE);
        assert_eq!(revoked(&authority), [bad]);
        assert_eq!(db.key_of(second).await, None);
        assert!(db.keys.renew_lists().await.unwrap());
        let new = db.keys.current(second).await.unwrap();
        assert_ne!(new.chain()[0], early.chain()[0]);
        assert_eq!(starts(&new), now - Duration::HOUR);
        assert_eq!(new.chain()[1], authority.certificate);
    })
    .await;
}

#[tokio::test]
async fn an_authority_from_the_future() {
    let (metrics, _guard) = metrics();
    on_each(async |db| {
        db.at(YEAR);
        let early = db.current().await.unwrap();
        let future = db.authority().await;
        let key = db.key().await;
        db.at(Duration::ZERO);
        wrong_clock(db.current().await);
        assert!(!db.keys.renew_lists().await.unwrap());
        assert_eq!(failed(&metrics), Some(true));

        let (_, done) = db.keys.reset_lists().await.unwrap();
        assert_eq!(done, [(future.id, Reset::NotStarted)]);
        let new = db.current().await.unwrap();
        assert_ne!(new.chain()[1], early.chain()[1]);
        let find = async || {
            db.keys
                .find_authority(Some(future.id))
                .await
                .unwrap()
                .unwrap()
        };
        // It has no list until it starts, nothing warns, and a revocation marks its key.
        assert!(db.keys.renew_lists().await.unwrap());
        assert_eq!(failed(&metrics), Some(false));
        let mut tx = db.store.begin().await.unwrap();
        assert!(tx.revoke_seal_key(key.id, start()).await.unwrap());
        tx.commit().await.unwrap();
        assert!(db.keys.renew_lists().await.unwrap());
        assert_eq!(find().await.crl, None);
        assert_eq!(find().await.crl_number, future.crl_number);
        // Another reset changes nothing for it.
        let (_, done) = db.keys.reset_lists().await.unwrap();
        assert!(done.contains(&(future.id, Reset::NotStarted)));

        db.at(YEAR);
        assert!(db.keys.renew_lists().await.unwrap());
        let started = find().await;
        assert_eq!(started.crl_number, future.crl_number + 1);
        assert_eq!(revoked(&started), std::slice::from_ref(&key.serial));
        assert_eq!(this_update(&started), db_now(db) - LIST_AGE);
        db.at(YEAR + Duration::days(7));
        assert!(db.keys.renew_lists().await.unwrap());
        assert_eq!(find().await.crl_number, future.crl_number + 2);
    })
    .await;
}

fn db_now(db: &Db) -> OffsetDateTime {
    use signxline_oauth::Clock;
    db.clock.now()
}

/// A revocation that waited for the lock while `keys reset-crl` put its key out of use still
/// marks it.
#[tokio::test]
async fn a_replaced_key_can_be_revoked() {
    on_each(async |db| {
        db.at(YEAR);
        db.current().await.unwrap();
        let (authority, key) = (db.authority().await, db.key().await);
        db.at(Duration::ZERO);
        let mut tx = db.store.begin().await.unwrap();
        tx.lock_seal_authority(authority.id).await.unwrap();
        tx.replace_seal_key(key.id, start()).await.unwrap();
        tx.replace_seal_authority(authority.id, start())
            .await
            .unwrap();
        tx.remove_seal_crl(authority.id).await.unwrap();
        tx.commit().await.unwrap();
        let done = db.keys.revoke_key(db.account, key.id, true).await.unwrap();
        assert_eq!(done.revoked, Some(key.serial));
        assert_eq!(done.new.unwrap(), None);
        let mut tx = db.store.begin().await.unwrap();
        let stored = tx.seal_key(key.id).await.unwrap().unwrap();
        assert!(stored.revoked_at.is_some());
        let old = tx.lock_seal_authority(authority.id).await.unwrap().unwrap();
        assert_eq!(old.crl, None);
    })
    .await;
}

#[traced_test]
#[tokio::test]
async fn a_list_from_the_future_is_reported_every_time() {
    let (metrics, _guard) = metrics();
    on_each(async |db| {
        db.current().await.unwrap();
        let made = db.authority().await;
        let store_list = async |this_update: OffsetDateTime| {
            let mut tx = db.store.begin().await.unwrap();
            let now = tx.lock_seal_authority(made.id).await.unwrap().unwrap();
            let mut list = now.crl.unwrap();
            list.this_update = this_update;
            let number = now.crl_number + 1;
            tx.put_seal_crl(made.id, number, &list).await.unwrap();
            tx.commit().await.unwrap();
        };
        store_list(start() - LIST_AGE).await;
        assert!(db.keys.renew_lists().await.unwrap());
        assert_eq!(failed(&metrics), Some(false));
        store_list(start() + YEAR).await;
        for hour in 0..2 {
            db.at(Duration::hours(hour));
            assert!(!db.keys.renew_lists().await.unwrap());
            assert_eq!(failed(&metrics), Some(true));
            let line = format!("2027-01-15T{:02}:00:00Z", 8 + hour);
            assert!(logs_contain(&line));
        }
        assert!(logs_contain("2028-01-15T08:00:00Z"));
        assert!(logs_contain("keys reset-crl"));
        assert_eq!(db.authority().await.crl_number, 3);
    })
    .await;
}

#[tokio::test]
async fn a_revocation_works_with_a_wrong_clock() {
    on_each(async |db| {
        db.current().await.unwrap();
        let old = db.key().await;
        db.at(Duration::days(1));
        let second = db.add_account().await;
        db.keys
            .rotate(db.account, false)
            .await
            .unwrap()
            .new
            .unwrap();
        let key = db.key().await;
        assert_ne!(key.id, old.id);
        db.at(Duration::ZERO);
        let job = db.keys.rotate(db.account, true).await.unwrap();
        let ahead = start() + Duration::days(1) - LIST_AGE;
        let clock = job.clock.expect("a warning");
        assert_eq!((clock.ours, clock.stored), (start(), ahead));
        assert!(clock.to_string().contains("keys reset-crl"));
        assert_eq!(job.revoked.as_ref(), Some(&key.serial));
        wrong_clock(job.new);
        let authority = db.authority().await;
        assert_eq!(revoked(&authority), std::slice::from_ref(&key.serial));
        assert_eq!((authority.crl_number, this_update(&authority)), (3, ahead));
        let entries = list(&authority).tbs_cert_list.revoked_certificates;
        assert_eq!(time(&entries.unwrap()[0].revocation_date), start());
        for account in [db.account, second] {
            wrong_clock(db.keys.current(account).await);
        }

        db.keys.reset_lists().await.unwrap();
        let authority = db.authority().await;
        assert_eq!(this_update(&authority), start() - LIST_AGE);
        assert_eq!(revoked(&authority), [key.serial]);
        db.current().await.unwrap();
    })
    .await;
}

// ------------------------------------------------------------------- renewal

#[tokio::test]
async fn a_list_is_renewed_after_a_week() {
    on_each(async |db| {
        db.current().await.unwrap();
        db.at(Duration::days(7) - Duration::minutes(6));
        assert!(db.keys.renew_lists().await.unwrap());
        assert_eq!(db.authority().await.crl_number, 1);
        db.at(Duration::days(7));
        assert!(db.keys.renew_lists().await.unwrap());
        let authority = db.authority().await;
        assert_eq!(authority.crl_number, 2);
        let made = start() + Duration::days(7) - LIST_AGE;
        assert_eq!(this_update(&authority), made);
    })
    .await;
}

#[traced_test]
#[tokio::test]
async fn a_failed_renewal_is_reported() {
    let (metrics, _guard) = metrics();
    on_each(async |db| {
        db.current().await.unwrap();
        db.at(Duration::days(8));
        let ring = KeyRing::new(MasterKey::generate());
        let other = Keys::new(db.store.clone(), ring, db.clock.clone(), None, None);
        assert!(!other.renew_lists().await.unwrap());
        assert_eq!(failed(&metrics), Some(true));
        assert!(logs_contain("revocation list can't be kept up to date"));
        assert!(db.keys.renew_lists().await.unwrap());
        assert_eq!(failed(&metrics), Some(false));
    })
    .await;
}

// ------------------------------------------------------------------- secrets

#[traced_test]
#[tokio::test]
async fn keys_are_stored_sealed_and_never_shown() {
    on_each(async |db| {
        let identity = db.current().await.unwrap();
        let (authority, key) = (db.authority().await, db.key().await);
        let ring = db.ring();
        let secrets = [
            (
                SecretPurpose::SealAuthority,
                authority.id.to_string(),
                &authority.private_key,
            ),
            (
                SecretPurpose::SealKey,
                format!("{}:{}", key.account, key.id),
                &key.private_key,
            ),
        ];
        let shown = format!("{identity:?} {:?} {authority:?} {key:?}", db.keys);
        for (purpose, owner, sealed) in secrets {
            let plain = ring.open_secret(purpose, &owner, sealed).unwrap();
            let number = p256::SecretKey::from_pkcs8_der(&plain).unwrap().to_bytes();
            let stored = serde_json::to_vec(sealed).unwrap();
            assert!(!stored.windows(32).any(|w| w == number.as_slice()));
            let hex: String = number.iter().map(|b| format!("{b:02x}")).collect();
            for form in [hex, format!("{:?}", number.as_slice())] {
                assert!(!shown.contains(form.trim_matches(['[', ']'])));
                assert!(!logs_contain(form.trim_matches(['[', ']'])));
            }
            let other = KeyRing::new(MasterKey::generate());
            assert!(other.open_secret(purpose, &owner, sealed).is_err());
        }
        let ring = KeyRing::new(MasterKey::generate());
        let other = Keys::new(db.store.clone(), ring, db.clock.clone(), None, None);
        let error = other.current(db.account).await.unwrap_err();
        assert!(matches!(error, KeysError::Damaged(_)), "{error}");
    })
    .await;
}

#[tokio::test]
async fn an_unknown_authority_is_not_found() {
    on_each(async |db| {
        let none = db.keys.find_authority(None).await.unwrap();
        assert_eq!(none, None);
        let none = db.keys.find_authority(Some(SealAuthorityId::new())).await;
        assert_eq!(none.unwrap(), None);
        db.current().await.unwrap();
        let found = db.keys.find_authority(None).await.unwrap();
        assert_eq!(found, Some(db.authority().await));
    })
    .await;
}

#[tokio::test]
async fn current_pointer_cannot_borrow_or_restore_a_key() {
    on_each(async |db| {
        db.current().await.unwrap();
        let key = db.key().await;
        let other = db.add_account().await;
        let set = |account: AccountId| {
            format!(
                "UPDATE account SET seal_key_id = '{}' WHERE id = '{}'",
                key.id, account
            )
        };
        db.execute(set(other)).await;
        assert!(db.key_of(other).await.is_none());
        db.keys.rotate(db.account, false).await.unwrap();
        db.execute(set(db.account)).await;
        assert!(db.key_of(db.account).await.is_none());
    })
    .await;
}

#[tokio::test]
async fn lookup_ignores_unrelated_damaged_authorities() {
    on_each(async |db| {
        db.current().await.unwrap();
        let old = db.authority().await;
        db.at(YEAR * 16);
        db.current().await.unwrap();
        let sql = format!(
            "UPDATE seal_authority SET private_key = '{{}}' WHERE id = '{}'",
            old.id
        );
        db.execute(sql).await;
        assert!(
            db.keys
                .find_authority(Some(signxline_core::SealAuthorityId::new()))
                .await
                .unwrap()
                .is_none()
        );
    })
    .await;
}

#[tokio::test]
async fn named_revocation_is_scoped_and_repeatable() {
    on_each(async |db| {
        let identity = db.current().await.unwrap();
        let old = db.key().await;
        let other = db.add_account().await;
        assert!(matches!(
            db.keys.revoke_key(other, old.id, true).await,
            Err(KeysError::NoKey)
        ));
        assert!(db.still_good(&identity).await);
        db.keys
            .rotate(db.account, false)
            .await
            .unwrap()
            .new
            .unwrap();
        let current = db.key().await;
        let result = db.keys.revoke_key(db.account, old.id, true).await.unwrap();
        assert_eq!(result.revoked, Some(old.serial));
        assert!(!db.still_good(&identity).await);
        let number = db.authority().await.crl_number;
        let again = db.keys.revoke_key(db.account, old.id, true).await.unwrap();
        assert!(again.revoked.is_none());
        assert_eq!(db.authority().await.crl_number, number);
        assert_eq!(db.key().await.id, current.id);
        db.keys
            .revoke_key(db.account, current.id, false)
            .await
            .unwrap();
        assert!(db.key_of(db.account).await.is_none());
    })
    .await;
}

#[tokio::test]
async fn final_check_excludes_revocation_until_commit() {
    on_each(async |db| {
        let identity = db.current().await.unwrap();
        let key = db.key().await;
        let mut tx = db.store.begin().await.unwrap();
        assert!(db.keys.still_good(&mut *tx, &identity).await.unwrap());
        if db.schema.is_some() {
            let pool = sqlx::PgPool::connect(&db.url).await.unwrap();
            let lock = || {
                sqlx::query("SELECT id FROM seal_key WHERE id=$1 FOR UPDATE NOWAIT")
                    .bind(key.id.to_string())
                    .execute(&pool)
            };
            let e = lock().await.unwrap_err();
            assert_eq!(
                e.as_database_error().unwrap().code().as_deref(),
                Some("55P03")
            );
            tx.commit().await.unwrap();
            lock().await.unwrap();
        } else {
            tx.commit().await.unwrap();
        }
        db.keys.revoke_key(db.account, key.id, false).await.unwrap();
        assert!(!db.still_good(&identity).await);
    })
    .await;
}

/// Two commands at once: the second finds the key revoked, and names it.
#[tokio::test]
async fn the_second_of_two_revocations_names_the_key() {
    on_each(async |db| {
        if db.schema.is_none() {
            // The second command would start after the first and see no key in use.
            return;
        }
        db.current().await.unwrap();
        let (authority, key) = (db.authority().await, db.key().await);
        let server = db.server(start()).await;
        let account = db.account;
        let mut tx = db.store.begin().await.unwrap();
        tx.lock_seal_authority(authority.id).await.unwrap();
        let second = tokio::spawn(async move { server.rotate(account, true).await.unwrap() });
        db.waits_for_a_lock(&second).await;
        assert!(tx.revoke_seal_key(key.id, start()).await.unwrap());
        tx.commit().await.unwrap();
        let second = second.await.unwrap();
        assert_eq!((second.old, second.revoked), (Some(key.id), None));
        assert_eq!(second.new.unwrap(), None);
    })
    .await;
}

#[tokio::test]
async fn an_accounts_keys_are_listed_oldest_first() {
    on_each(async |db| {
        assert_eq!(db.keys.list(db.account).await.unwrap(), []);
        db.current().await.unwrap();
        let first = db.key().await;
        db.at(Duration::HOUR);
        let done = db.keys.rotate(db.account, false).await.unwrap();
        assert_eq!((done.old, done.revoked), (Some(first.id), None));
        let second = db.key().await;
        assert_eq!(done.new.unwrap(), Some(second.id));
        db.at(Duration::HOUR * 2);
        let done = db.keys.rotate(db.account, true).await.unwrap();
        assert_eq!(done.old, Some(second.id));
        let third = db.key().await;
        db.keys.current(db.add_account().await).await.unwrap();

        let all = db.keys.list(db.account).await.unwrap();
        let ids: Vec<_> = all.iter().map(|k| k.id).collect();
        assert_eq!(ids, [first.id, second.id, third.id]);
        let states: Vec<_> = all.iter().map(|k| (k.replaced_at, k.revoked_at)).collect();
        let (one, two) = (start() + Duration::HOUR, start() + Duration::HOUR * 2);
        let want = [(Some(one), None), (Some(two), Some(two)), (None, None)];
        assert_eq!(states, want);
        let nobody = db.keys.list(AccountId::new()).await;
        assert!(matches!(nobody, Err(KeysError::NoAccount(_))));
    })
    .await;
}
