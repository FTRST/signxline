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
use std::collections::HashMap;
use tokio::sync::Notify;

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
struct Recipients {
    signers: Vec<Signer>,
}
#[derive(Deserialize, Serialize)]
struct Signer {
    name: String,
    email: String,
    status: SignerStatus,
    #[serde(rename(deserialize = "routingOrder"), deserialize_with = "order")]
    order: u32,
}
fn order<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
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
    read: String,
}
#[derive(Serialize)]
struct Item {
    id: EnvelopeId,
    state: Phase,
    at: String,
    envelope: Option<Summary>,
}
#[derive(Serialize)]
struct Summary {
    subject: String,
    status: Status,
    sent: Option<String>,
    changed: Option<String>,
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
        let i = self.list.index(&self.r, id)?;
        let e = self.one(id, "?include=recipients,documents").await?;
        let can_download = e.sealed();
        let state = self.list.rows[i].state;
        let resolved = decide(
            state == Phase::Draft || self.list.rows[i].refused,
            Some(e.status),
        );
        let state = if state != Phase::Sent && resolved != state {
            let outcome = self.list.finish(i, resolved, None, self.origins, self.docs);
            if outcome.not_recorded {
                return Err(Error::File);
            }
            outcome.state
        } else {
            state
        };
        Ok(View {
            id,
            state,
            subject: e.email_subject,
            status: e.status,
            sent: e.sent_date_time,
            changed: e.status_changed_date_time,
            signers: e.recipients.ok_or(Error::Unexpected)?.signers,
            can_download,
            read: now()?,
        })
    }
    pub async fn pdf(&self, id: EnvelopeId, stop: &Notify) -> Result<Zeroizing<Vec<u8>>, Error> {
        self.list.index(&self.r, id)?;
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
    pub async fn page(&mut self, start: usize) -> Result<Page, Error> {
        #[derive(Deserialize)]
        struct Batch {
            envelopes: Vec<Envelope>,
        }
        let mut answers = HashMap::new();
        let mut changed = false;
        // Resolve unsettled records before slicing, since they may enter this page.
        for unsettled in [true, false] {
            let ids: Vec<_> = self
                .list
                .rows
                .iter()
                .filter(|r| r.belongs(&self.r) && (r.state != Phase::Sent) == unsettled)
                .skip(if unsettled { 0 } else { start })
                .take(if unsettled { 1000 } else { 25 })
                .map(|r| r.id)
                .filter(|id| !answers.contains_key(id))
                .collect();
            for chunk in ids.chunks(25) {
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
                    if e.available() {
                        let i = self.list.index(&self.r, e.envelope_id)?;
                        let row = &mut self.list.rows[i];
                        let resolved =
                            decide(row.state == Phase::Draft || row.refused, Some(e.status));
                        if row.state != Phase::Sent && resolved != row.state {
                            row.state = resolved;
                            if resolved == Phase::Sent {
                                self.origins.mark(row, self.docs)
                            }
                            changed = true;
                        }
                        answers.insert(
                            e.envelope_id,
                            Summary {
                                subject: e.email_subject,
                                status: e.status,
                                sent: e.sent_date_time,
                                changed: e.status_changed_date_time,
                            },
                        );
                    }
                }
            }
        }
        if changed {
            self.list.save()?
        }
        ordered_page(&self.list, &self.r, start, answers)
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
        read: now()?,
    };
    for r in list.rows.iter().filter(|row| row.belongs(r)) {
        let item = Item {
            id: r.id,
            state: r.state,
            at: r.at.clone(),
            envelope: answers.remove(&r.id),
        };
        if r.state != Phase::Sent {
            p.unsettled.push(item)
        } else {
            if p.total >= start && p.items.len() < 25 {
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
    fn page_and_detail_shapes() {
        let id = EnvelopeId::new();
        let signer: Signer = serde_json::from_value(
            json!({"name":"A","email":"e","routingOrder":"2","status":"unknown"}),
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
            json!({"id":id,"state":"sent","subject":"S","status":"completed","sent":null,"changed":null,"signers":[{"name":"A","email":"e","status":"other","order":2}],"canDownload":true,"read":"t"})
        );
        let page = Page {
            unsettled: vec![Item {
                id,
                state: Phase::Unknown,
                at: "t".into(),
                envelope: None,
            }],
            items: vec![Item {
                id,
                state: Phase::Sent,
                at: "t".into(),
                envelope: Some(Summary {
                    subject: "s".into(),
                    status: Status::Delivered,
                    sent: None,
                    changed: None,
                }),
            }],
            start: 0,
            total: 1,
            read: "t".into(),
        };
        assert_eq!(
            json!(page),
            json!({"unsettled":[{"id":id,"state":"unknown","at":"t","envelope":null}],"items":[{"id":id,"state":"sent","at":"t","envelope":{"subject":"s","status":"delivered","sent":null,"changed":null}}],"start":0,"total":1,"read":"t"})
        );
    }
}
