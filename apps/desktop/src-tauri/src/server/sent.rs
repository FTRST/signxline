//! Clear refusal evidence before PUT, so a crash can only leave uncertainty.
use super::{connection::Record, *};
use crate::document::Documents;
use serde::Deserialize;
use signxline_core::EnvelopeId;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    Sent,
    Draft,
    Unknown,
}
#[derive(Serialize, Deserialize)]
pub struct Row {
    server: Address,
    account: AccountId,
    /// Who sent it. None in a list from before this was kept.
    #[serde(default)]
    pub user: Option<UserId>,
    pub id: EnvelopeId,
    pub at: String,
    pub state: Phase,
    // A refusal can be followed by a failed GET. Keep it for Check again.
    #[serde(default)]
    pub refused: bool,
}
impl Row {
    /// Two people can use the same account on this computer. If it isn't known whose a record
    /// is, everybody of the account sees it: a warning too many is better than one too few.
    pub fn belongs(&self, r: &Record) -> bool {
        self.server == r.server
            && self.account == r.account
            && (self.user.is_none() || r.user.is_none() || self.user == r.user)
    }
    /// Whether it is known that this person sent it.
    pub fn is_of(&self, r: &Record) -> bool {
        self.belongs(r) && self.user.is_some() && self.user == r.user
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub id: EnvelopeId,
    pub state: Phase,
    pub error: Option<Error>,
    pub not_recorded: bool,
}

pub fn now() -> Result<String, Error> {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map_err(|_| Error::Unexpected)
}
/// What lasts until the app ends.
#[derive(Default)]
pub struct Origins {
    /// The open document that an envelope was made from.
    made: HashMap<(String, AccountId, EnvelopeId), (u32, u64)>,
    /// What the server listed as sent by the person of a connection.
    listed: HashSet<(IntegrationKeyId, EnvelopeId)>,
}
impl Origins {
    fn key(row: &Row) -> (String, AccountId, EnvelopeId) {
        (row.server.as_str().into(), row.account, row.id)
    }
    pub fn list(&mut self, r: &Record, id: EnvelopeId) {
        self.listed.insert((r.id, id));
    }
    pub fn forget(&mut self, row: &Row) {
        self.made.remove(&Self::key(row));
    }
    pub fn mark(&mut self, row: &Row, docs: &Documents) {
        if let Some(origin) = self.made.remove(&Self::key(row)) {
            docs.sent(origin)
        }
    }
}
pub struct List {
    pub rows: Vec<Row>,
    path: PathBuf,
}
impl List {
    pub fn load(path: PathBuf) -> Result<Self, Error> {
        let rows: Vec<Row> = files::read(&path)
            .map_err(|_| Error::SentListUnreadable)?
            .unwrap_or_default();
        let mut seen = HashSet::new();
        if rows.len() > 1000
            || rows.iter().any(|r| {
                !seen.insert(Origins::key(r))
                    || time::OffsetDateTime::parse(
                        &r.at,
                        &time::format_description::well_known::Rfc3339,
                    )
                    .is_err()
            })
        {
            return Err(Error::SentListUnreadable);
        }
        Ok(Self { rows, path })
    }
    pub fn save(&self) -> Result<(), Error> {
        files::write(&self.path, &self.rows)
    }
    pub fn index(&self, r: &Record, id: EnvelopeId) -> Result<usize, Error> {
        self.rows
            .iter()
            .position(|row| row.belongs(r) && row.id == id)
            .ok_or(Error::NotAllowed)
    }
    /// The page can name only what it was told of: what is on this list, or was on the
    /// server's.
    pub fn known(&self, r: &Record, id: EnvelopeId, origins: &Origins) -> Result<(), Error> {
        if origins.listed.contains(&(r.id, id)) {
            return Ok(());
        }
        self.index(r, id).map(drop)
    }
    pub fn prepare(&mut self, r: &Record, anyway: bool) -> Result<(), Error> {
        if self.rows.len() >= 1000 {
            let index = self
                .rows
                .iter()
                .rposition(|row| row.state == Phase::Sent)
                .ok_or(Error::SentListFull)?;
            self.rows.remove(index);
        }
        if !anyway
            && self
                .rows
                .iter()
                .any(|row| row.belongs(r) && row.state == Phase::Unknown)
        {
            return Err(Error::Unsettled);
        }
        Ok(())
    }
    pub fn add(
        &mut self,
        r: &Record,
        id: EnvelopeId,
        origin: (u32, u64),
        origins: &mut Origins,
    ) -> Result<(), Error> {
        if self.index(r, id).is_ok() {
            return Err(Error::Unexpected);
        }
        self.rows.insert(
            0,
            Row {
                server: r.server.clone(),
                account: r.account,
                user: r.user,
                id,
                at: now()?,
                state: Phase::Unknown,
                refused: false,
            },
        );
        self.save()?;
        origins.made.insert(Origins::key(&self.rows[0]), origin);
        Ok(())
    }
    pub fn finish(
        &mut self,
        i: usize,
        state: Phase,
        error: Option<Error>,
        origins: &mut Origins,
        docs: &Documents,
    ) -> Outcome {
        let row = &mut self.rows[i];
        let changed = row.state != state || (state == Phase::Unknown && row.refused);
        row.state = state;
        if state == Phase::Sent {
            origins.mark(row, docs)
        }
        Outcome {
            id: row.id,
            state,
            error,
            not_recorded: changed && self.save().is_err(),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use serde_json::json;
    pub fn record() -> Record {
        serde_json::from_value(json!({"id":IntegrationKeyId::new(),"server":"https://example.org","account":AccountId::new(),"key":IntegrationKeyId::new(),"account_name":"Account","name":"Person","email":"private"})).unwrap()
    }
    #[test]
    fn restart_and_limits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sent.json");
        let mut l = List::load(path.clone()).unwrap();
        let r = record();
        let mut origins = Origins::default();
        for _ in 0..2 {
            l.add(&r, EnvelopeId::new(), (1, 1), &mut origins).unwrap()
        }
        let mut l = List::load(path.clone()).unwrap();
        assert_eq!(l.prepare(&r, false), Err(Error::Unsettled));
        l.prepare(&r, true).unwrap();
        let mut other = r.clone();
        other.account = AccountId::new();
        l.prepare(&other, false).unwrap();
        assert!(l.index(&other, l.rows[0].id).is_err());
        other.account = r.account;
        other.server = Address::parse("https://other.org").unwrap();
        assert!(l.index(&other, l.rows[0].id).is_err());
        l.prepare(&other, false).unwrap();
        // Two people with the same account, and a list from before the person was kept.
        let (mut first, mut second) = (r.clone(), r.clone());
        (first.user, second.user) = (Some(UserId::new()), Some(UserId::new()));
        for row in &mut l.rows {
            row.user = first.user
        }
        l.save().unwrap();
        let mut l = List::load(path.clone()).unwrap();
        assert_eq!(l.prepare(&first, false), Err(Error::Unsettled));
        l.prepare(&second, false).unwrap();
        assert!(l.index(&second, l.rows[0].id).is_err());
        let mut old = serde_json::to_value(&l.rows).unwrap();
        for row in old.as_array_mut().unwrap() {
            row.as_object_mut().unwrap().remove("user").unwrap();
        }
        std::fs::write(&path, old.to_string()).unwrap();
        let mut l = List::load(path.clone()).unwrap();
        assert_eq!(l.prepare(&second, false), Err(Error::Unsettled));
        while l.rows.len() < 1000 {
            l.rows.push(Row {
                server: r.server.clone(),
                account: r.account,
                user: r.user,
                id: EnvelopeId::new(),
                at: now().unwrap(),
                state: Phase::Draft,
                refused: true,
            })
        }
        assert_eq!(l.prepare(&r, true), Err(Error::SentListFull));
        l.rows[3].state = Phase::Sent;
        l.rows[5].state = Phase::Sent;
        let oldest = l.rows[5].id;
        l.prepare(&r, true).unwrap();
        assert!(l.index(&r, oldest).is_err() && l.rows[3].state == Phase::Sent);
        std::fs::write(&path, b"invalid").unwrap();
        assert!(matches!(
            List::load(path.clone()),
            Err(Error::SentListUnreadable)
        ));
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(l.add(&r, EnvelopeId::new(), (1, 1), &mut origins).is_err());
        let result = l.finish(0, Phase::Sent, None, &mut origins, &Documents::default());
        assert_eq!(
            json!(result),
            json!({"id":result.id,"state":"sent","error":null,"notRecorded":true})
        );
    }
}
