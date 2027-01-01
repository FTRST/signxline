use super::{
    client::{Answer, Delivery, Failure, JSON, PDF},
    connection::{Connection, Record},
    sent::*,
    *,
};
use crate::document::Documents;
use reqwest::Method;
use serde::{Deserialize, de::DeserializeOwned};
use signxline_core::EnvelopeId;
use std::collections::{HashMap, HashSet};
use tokio::sync::Notify;

/// The most on a page of the list, and in one question about envelopes.
const PAGE: usize = 25;
/// Everything but drafts. The server wants a date, or the IDs.
const SENT: &str = "from_date=2000-01-01&status=sent,delivered,completed,declined,voided";

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Status {
    Created,
    Sent,
    Delivered,
    Completed,
    Declined,
    Voided,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    envelope_id: EnvelopeId,
    status: Status,
    email_subject: String,
    status_changed_date_time: Option<String>,
    sent_date_time: Option<String>,
    deleted_date_time: Option<String>,
    recipients: Option<Recipients>,
    envelope_documents: Option<Vec<Document>>,
}
#[derive(Deserialize)]
struct Document {
    #[serde(rename = "documentId")]
    id: String,
}
#[derive(Deserialize)]
struct Listed {
    envelopes: Vec<Envelope>,
    #[serde(rename = "totalSetSize", deserialize_with = "number")]
    total: u32,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recipients {
    signers: Vec<Signer>,
    #[serde(default)]
    in_person_signers: Vec<Signer>,
    /// They only confirm that they got the document, but can decline too.
    #[serde(default)]
    certified_deliveries: Vec<Signer>,
}
impl Recipients {
    fn all(self) -> Vec<Signer> {
        let mut all = self.signers;
        all.extend(self.in_person_signers);
        let others = self.certified_deliveries.into_iter();
        all.extend(others.filter(|s| matches!(s.status, SignerStatus::Declined)));
        // Nobody of a signing group may have opened the document yet.
        for s in &mut all {
            let group = s.group.take();
            if s.name.as_deref().unwrap_or_default().is_empty() {
                s.name = group;
            }
        }
        all.sort_by_key(|s| s.order);
        all
    }
}
/// The app gives each signer a name and an address. Who was entered elsewhere can have
/// neither.
#[derive(Deserialize, Serialize)]
struct Signer {
    #[serde(alias = "signerName")]
    name: Option<String>,
    #[serde(alias = "signerEmail")]
    email: Option<String>,
    #[serde(rename(deserialize = "signingGroupName"), skip_serializing)]
    group: Option<String>,
    status: SignerStatus,
    /// Why they declined.
    #[serde(rename(deserialize = "declinedReason"))]
    reason: Option<String>,
    #[serde(rename(deserialize = "routingOrder"), deserialize_with = "number")]
    order: u32,
}
fn number<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    String::deserialize(d)?
        .parse()
        .map_err(serde::de::Error::custom)
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum SignerStatus {
    Created,
    Sent,
    Delivered,
    Completed,
    Declined,
    #[serde(other)]
    Other,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View {
    id: EnvelopeId,
    state: Phase,
    subject: String,
    status: Status,
    sent: Option<String>,
    changed: Option<String>,
    signers: Vec<Signer>,
    can_download: bool,
    read: String,
}
#[derive(Serialize)]
pub struct Page {
    unsettled: Vec<Item>,
    items: Vec<Item>,
    start: usize,
    total: usize,
    /// False if the server can't tell what was sent elsewhere.
    everywhere: bool,
    read: String,
}
#[derive(Serialize)]
struct Item {
    id: EnvelopeId,
    state: Phase,
    /// When it came on the list of this computer, if it is from there.
    at: Option<String>,
    envelope: Option<Summary>,
}
#[derive(Serialize)]
struct Summary {
    subject: String,
    status: Status,
    sent: Option<String>,
    changed: Option<String>,
}

impl From<Envelope> for Summary {
    fn from(e: Envelope) -> Self {
        Self {
            subject: e.email_subject,
            status: e.status,
            sent: e.sent_date_time,
            changed: e.status_changed_date_time,
        }
    }
}
impl Envelope {
    fn available(&self) -> bool {
        self.deleted_date_time.is_none()
    }
    fn sealed(&self) -> bool {
        self.available()
            && self.status == Status::Completed
            && self
                .envelope_documents
                .as_ref()
                .is_some_and(|d| d.iter().any(|v| v.id == "certificate"))
    }
}
fn decide(refused: bool, status: Option<Status>) -> Phase {
    match status {
        None => Phase::Unknown,
        Some(Status::Created) if refused => Phase::Draft,
        Some(Status::Created) => Phase::Unknown,
        _ => Phase::Sent,
    }
}
fn decode<T: DeserializeOwned>(answer: Answer, code: u16) -> Result<T, Error> {
    if answer.code != code {
        return Err(Error::Unexpected);
    }
    serde_json::from_slice(&answer.bytes).map_err(|_| Error::Unexpected)
}
pub struct Session<'a> {
    pub c: &'a Connection,
    pub r: Record,
    pub list: List,
    pub origins: &'a mut Origins,
    pub docs: &'a Documents,
}
impl Session<'_> {
    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        decode(
            self.c
                .request(self.r.id, Method::GET, path, None, JSON)
                .await
                .map_err(|e| e.0)?,
            200,
        )
    }
    async fn one(&self, id: EnvelopeId, include: &str) -> Result<Envelope, Error> {
        let e: Envelope = self.get(&format!("envelopes/{id}{include}")).await?;
        if e.envelope_id != id {
            return Err(Error::Unexpected);
        }
        if !e.available() {
            return Err(Error::NotAllowed);
        }
        Ok(e)
    }
    pub async fn upload(
        &mut self,
        body: bytes::Bytes,
        stop: &Notify,
        origin: (u32, u64),
    ) -> Result<Outcome, Error> {
        #[derive(Deserialize)]
        struct Created {
            #[serde(rename = "envelopeId")]
            id: EnvelopeId,
            status: Status,
        }
        let a = self
            .c
            .transfer(
                self.r.id,
                Method::POST,
                "envelopes",
                Some(body),
                JSON,
                Some(stop),
            )
            .await
            .map_err(|e| e.0)?;
        let created: Created = decode(a, 201)?;
        if created.status != Status::Created {
            return Err(Error::Unexpected);
        }
        // The server may have said only now who this is.
        if self.r.user.is_none()
            && let Some(now) = self.c.state().await?.current
            && now.id == self.r.id
        {
            self.r.user = now.user
        }
        self.list.add(&self.r, created.id, origin, self.origins)?;
        self.put(0, true).await
    }
    pub async fn retry(&mut self, id: EnvelopeId, send: bool) -> Result<Outcome, Error> {
        let i = self.list.index(&self.r, id)?;
        let phase = self.list.rows[i].state;
        if phase == Phase::Sent {
            return Err(Error::AlreadySent);
        }
        let clean = phase == Phase::Draft || self.list.rows[i].refused;
        if !send {
            return Ok(self.check(i, clean, None).await);
        }
        if clean {
            self.list.rows[i].refused = false;
            self.list.rows[i].state = Phase::Unknown;
            self.list.save()?;
        }
        self.put(i, clean).await
    }
    async fn put(&mut self, i: usize, clean: bool) -> Result<Outcome, Error> {
        #[derive(Deserialize)]
        struct Update {
            #[serde(rename = "envelopeId")]
            id: EnvelopeId,
        }
        let id = self.list.rows[i].id;
        let response = self
            .c
            .request(
                self.r.id,
                Method::PUT,
                &format!("envelopes/{id}"),
                Some(bytes::Bytes::from_static(br#"{"status":"sent"}"#)),
                JSON,
            )
            .await;
        let (error, refused) = match response {
            Ok(a)
                if a.code == 200
                    && serde_json::from_slice::<Update>(&a.bytes).is_ok_and(|u| u.id == id) =>
            {
                return Ok(self
                    .list
                    .finish(i, Phase::Sent, None, self.origins, self.docs));
            }
            Ok(_) => (Error::Unexpected, false),
            Err(Failure(error, delivery)) => (error, delivery == Delivery::ConfirmedRefusal),
        };
        Ok(self.check(i, clean && refused, Some(error)).await)
    }
    async fn check(&mut self, i: usize, refused: bool, reason: Option<Error>) -> Outcome {
        let result = self.one(self.list.rows[i].id, "").await;
        let state = decide(refused, result.as_ref().ok().map(|e| e.status));
        let error = if state == Phase::Sent {
            None
        } else {
            result.err().or(reason)
        };
        if let Some(e) = &error {
            client::report("send", e)
        }
        self.list.rows[i].refused = refused && state != Phase::Sent;
        self.list.finish(i, state, error, self.origins, self.docs)
    }
    pub async fn detail(&mut self, id: EnvelopeId) -> Result<View, Error> {
        self.list.known(&self.r, id, self.origins)?;
        let e = self.one(id, "?include=recipients,documents").await?;
        let can_download = e.sealed();
        let state = if let Ok(i) = self.list.index(&self.r, id) {
            let state = self.list.rows[i].state;
            let resolved = decide(
                state == Phase::Draft || self.list.rows[i].refused,
                Some(e.status),
            );
            if state != Phase::Sent && resolved != state {
                let outcome = self.list.finish(i, resolved, None, self.origins, self.docs);
                if outcome.not_recorded {
                    return Err(Error::File);
                }
                outcome.state
            } else {
                state
            }
        } else if e.status == Status::Created {
            // It was sent when it was listed, so this answer can't be right.
            return Err(Error::Unexpected);
        } else {
            Phase::Sent
        };
        Ok(View {
            id,
            state,
            subject: e.email_subject,
            status: e.status,
            sent: e.sent_date_time,
            changed: e.status_changed_date_time,
            signers: e.recipients.ok_or(Error::Unexpected)?.all(),
            can_download,
            read: now()?,
        })
    }
    pub async fn pdf(&self, id: EnvelopeId, stop: &Notify) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.list.known(&self.r, id, self.origins)?;
        let metadata = self
            .c
            .transfer(
                self.r.id,
                Method::GET,
                &format!("envelopes/{id}?include=documents"),
                None,
                JSON,
                Some(stop),
            )
            .await
            .map_err(|e| e.0)?;
        let e: Envelope = decode(metadata, 200)?;
        if e.envelope_id != id || !e.sealed() {
            return Err(Error::NoSealedFile);
        }
        let a = self
            .c
            .transfer(
                self.r.id,
                Method::GET,
                &format!("envelopes/{id}/documents/combined?certificate=true"),
                None,
                PDF,
                Some(stop),
            )
            .await
            .map_err(|e| e.0)?;
        pdf(a)
    }
    /// Asks for `ids`, which are on the list of this computer. Returns whether a record
    /// of the list changed, and which of them the server has, also in the recycle bin.
    async fn read(
        &mut self,
        ids: &[EnvelopeId],
        answers: &mut HashMap<EnvelopeId, Summary>,
    ) -> Result<(bool, HashSet<EnvelopeId>), Error> {
        #[derive(Deserialize)]
        struct Batch {
            envelopes: Vec<Envelope>,
        }
        let mut changed = false;
        let mut found = HashSet::new();
        for chunk in ids.chunks(PAGE) {
            let filter = chunk
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let batch: Batch = self
                .get(&format!("envelopes?envelope_ids={filter}"))
                .await?;
            for e in batch.envelopes {
                if !chunk.contains(&e.envelope_id) {
                    return Err(Error::Unexpected);
                }
                // The server voids what was sent when it goes to the recycle bin, and leaves a
                // draft a draft. So the status still tells whether it was sent.
                if e.available() || e.status != Status::Created {
                    let i = self.list.index(&self.r, e.envelope_id)?;
                    let row = &mut self.list.rows[i];
                    let resolved = decide(row.state == Phase::Draft || row.refused, Some(e.status));
                    if row.state != Phase::Sent && resolved != row.state {
                        row.state = resolved;
                        if resolved == Phase::Sent {
                            self.origins.mark(row, self.docs)
                        }
                        changed = true;
                    }
                }
                found.insert(e.envelope_id);
                if e.available() {
                    answers.insert(e.envelope_id, e.into());
                }
            }
        }
        Ok((changed, found))
    }
    /// Takes a record off the list whose outcome nobody can learn any more, because the server
    /// doesn't have the envelope, or has it in the recycle bin.
    pub async fn forget(&mut self, id: EnvelopeId) -> Result<(), Error> {
        let i = self.list.index(&self.r, id)?;
        if self.list.rows[i].state == Phase::Sent {
            return Err(Error::AlreadySent);
        }
        let mut answers = HashMap::new();
        let (changed, found) = self.read(&[id], &mut answers).await?;
        if changed {
            self.list.save()?
        }
        if answers.contains_key(&id) || self.list.rows[i].state == Phase::Sent {
            return Err(Error::StillThere);
        }
        // The server hides what somebody else sent. They still need the warning.
        if !found.contains(&id) && !self.list.rows[i].is_of(&self.r) {
            return Err(Error::NotAllowed);
        }
        let row = self.list.rows.remove(i);
        self.list.save()?;
        self.origins.forget(&row);
        Ok(())
    }
    /// What this person sent, from any program, newest first. `None` if the server can't
    /// tell.
    async fn everywhere(&self, start: usize) -> Result<Option<Listed>, Error> {
        // A server from before signxline 0.2.0 ignores the sender and the order. Of somebody
        // who doesn't exist, it then lists everything that this person may see.
        let nobody = UserId::new();
        let probe: Listed = self
            .get(&format!("envelopes?{SENT}&count=1&user_id={nobody}"))
            .await?;
        if probe.total != 0 {
            return Ok(None);
        }
        self.get(&format!(
            "envelopes?{SENT}&user_filter=sender&order_by=sent&order=desc\
             &count={PAGE}&start_position={start}"
        ))
        .await
        .map(Some)
    }
    pub async fn page(&mut self, start: usize) -> Result<Page, Error> {
        let of = |list: &List, r: &Record, sent: bool| -> Vec<_> {
            list.rows
                .iter()
                .filter(|row| row.belongs(r) && (row.state == Phase::Sent) == sent)
                .map(|row| row.id)
                .collect()
        };
        let mut answers = HashMap::new();
        // Resolve unsettled records first, since they may enter this page.
        let unsettled = of(&self.list, &self.r, false);
        if self.read(&unsettled, &mut answers).await?.0 {
            self.list.save()?
        }
        let Some(listed) = self.everywhere(start).await? else {
            let mut sent = of(&self.list, &self.r, true);
            sent = sent.into_iter().skip(start).take(PAGE).collect();
            sent.retain(|id| !answers.contains_key(id));
            self.read(&sent, &mut answers).await?;
            return ordered_page(&self.list, &self.r, start, answers);
        };
        let mut page = ordered_page(&self.list, &self.r, start, answers)?;
        page.everywhere = true;
        page.total = listed.total as usize;
        page.items = listed
            .envelopes
            .into_iter()
            // One can have been sent since the records were read. The next reading has it.
            .filter(|e| e.available() && page.unsettled.iter().all(|u| u.id != e.envelope_id))
            .map(|e| Item {
                id: e.envelope_id,
                state: Phase::Sent,
                at: None,
                envelope: Some(e.into()),
            })
            .collect();
        for item in &page.items {
            self.origins.list(&self.r, item.id);
        }
        Ok(page)
    }
}
fn ordered_page(
    list: &List,
    r: &Record,
    start: usize,
    mut answers: HashMap<EnvelopeId, Summary>,
) -> Result<Page, Error> {
    let mut p = Page {
        unsettled: vec![],
        items: vec![],
        start,
        total: 0,
        everywhere: false,
        read: now()?,
    };
    for r in list.rows.iter().filter(|row| row.belongs(r)) {
        let item = Item {
            id: r.id,
            state: r.state,
            at: Some(r.at.clone()),
            envelope: answers.remove(&r.id),
        };
        if r.state != Phase::Sent {
            p.unsettled.push(item)
        } else {
            if p.total >= start && p.items.len() < PAGE {
                p.items.push(item)
            }
            p.total += 1;
        }
    }
    Ok(p)
}
fn pdf(a: Answer) -> Result<Zeroizing<Vec<u8>>, Error> {
    if a.code != 200 || !a.pdf || !a.bytes.starts_with(b"%PDF-") {
        return Err(Error::Unexpected);
    }
    Ok(a.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn list_joins_by_id_and_slices_only_sent() {
        let dir = tempfile::tempdir().unwrap();
        let mut list = List::load(dir.path().join("sent.json")).unwrap();
        let r = sent::tests::record();
        let mut answers = HashMap::new();
        let mut origins = Origins::default();
        for n in 0..28 {
            let id = EnvelopeId::new();
            list.add(&r, id, (1, 1), &mut origins).unwrap();
            if n != 9 {
                list.rows[0].state = Phase::Sent
            }
            if n != 12 {
                answers.insert(
                    id,
                    Summary {
                        subject: n.to_string(),
                        status: Status::Sent,
                        sent: None,
                        changed: None,
                    },
                );
            }
        }
        let page = ordered_page(&list, &r, 0, answers).unwrap();
        assert_eq!(
            (page.total, page.items.len(), page.unsettled.len()),
            (27, 25, 1)
        );
        assert_eq!(page.items[0].envelope.as_ref().unwrap().subject, "27");
        assert!(page.items[15].envelope.is_none());
        let last = ordered_page(&list, &r, 25, HashMap::new()).unwrap();
        assert_eq!((last.items.len(), last.unsettled.len()), (2, 1));
    }
    #[test]
    fn every_decision() {
        for refused in [true, false] {
            assert!(decide(refused, None) == Phase::Unknown);
            assert!(
                decide(refused, Some(Status::Created))
                    == if refused {
                        Phase::Draft
                    } else {
                        Phase::Unknown
                    }
            );
            for status in [
                Status::Sent,
                Status::Delivered,
                Status::Completed,
                Status::Declined,
                Status::Voided,
            ] {
                assert!(decide(refused, Some(status)) == Phase::Sent);
            }
        }
    }
    #[test]
    fn sealed_only_and_pdf() {
        let mut e:Envelope=serde_json::from_value(json!({"envelopeId":EnvelopeId::new(),"status":"completed","emailSubject":"s","envelopeDocuments":[{"documentId":"1"}]})).unwrap();
        assert!(!e.sealed());
        e.envelope_documents.as_mut().unwrap().push(Document {
            id: "certificate".into(),
        });
        assert!(e.sealed());
        e.deleted_date_time = Some(now().unwrap());
        assert!(!e.sealed());
        e.deleted_date_time = None;
        e.status = Status::Sent;
        assert!(!e.sealed());
        for (code, mime, data, ok) in [
            (200, true, "%PDF-", true),
            (206, true, "%PDF-", false),
            (200, false, "%PDF-", false),
            (200, true, "<html>", false),
        ] {
            assert_eq!(
                pdf(Answer {
                    bytes: Zeroizing::new(data.as_bytes().to_vec()),
                    code,
                    pdf: mime
                })
                .is_ok(),
                ok
            );
        }
    }
    #[test]
    fn signers_from_elsewhere() {
        let all: Recipients = serde_json::from_value(json!({
            "signers": [
                {"name":"","email":"","signingGroupName":"Team","routingOrder":"3","status":"sent"},
                {"name":"A","email":"e","signingGroupName":"Team","routingOrder":"2","status":"sent"}
            ],
            "inPersonSigners": [
                {"hostName":"H","hostEmail":"h","signerName":"Guest","routingOrder":"1","status":"sent"}
            ],
            "certifiedDeliveries": [
                {"name":"Got it","email":"g","routingOrder":"4","status":"completed"},
                {"name":"No","email":"n","routingOrder":"4","status":"declined","declinedReason":"R"}
            ]
        }))
        .unwrap();
        let names: Vec<_> = all.all().into_iter().map(|s| (s.name, s.email)).collect();
        let text = |s: &str| Some(s.to_owned());
        assert_eq!(
            names,
            [
                (text("Guest"), None),
                (text("A"), text("e")),
                (text("Team"), text("")),
                (text("No"), text("n"))
            ]
        );
    }
    #[test]
    fn page_and_detail_shapes() {
        let id = EnvelopeId::new();
        let signer: Signer = serde_json::from_value(
            json!({"name":"A","email":"e","routingOrder":"2","status":"unknown","declinedReason":"R"}),
        )
        .unwrap();
        let view = View {
            id,
            state: Phase::Sent,
            subject: "S".into(),
            status: Status::Completed,
            sent: None,
            changed: None,
            signers: vec![signer],
            can_download: true,
            read: "t".into(),
        };
        assert_eq!(
            json!(view),
            json!({"id":id,"state":"sent","subject":"S","status":"completed","sent":null,"changed":null,"signers":[{"name":"A","email":"e","status":"other","reason":"R","order":2}],"canDownload":true,"read":"t"})
        );
        let page = Page {
            unsettled: vec![Item {
                id,
                state: Phase::Unknown,
                at: Some("t".into()),
                envelope: None,
            }],
            items: vec![Item {
                id,
                state: Phase::Sent,
                at: Some("t".into()),
                envelope: Some(Summary {
                    subject: "s".into(),
                    status: Status::Delivered,
                    sent: None,
                    changed: None,
                }),
            }],
            start: 0,
            total: 1,
            everywhere: true,
            read: "t".into(),
        };
        assert_eq!(
            json!(page),
            json!({"unsettled":[{"id":id,"state":"unknown","at":"t","envelope":null}],"items":[{"id":id,"state":"sent","at":"t","envelope":{"subject":"s","status":"delivered","sent":null,"changed":null}}],"start":0,"total":1,"everywhere":true,"read":"t"})
        );
    }
}
