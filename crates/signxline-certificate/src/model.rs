//! A snapshot supplied by the completion job. Times are labelled audit events
//! in display order, including the zone. Only include hashes already known.
pub struct Facts {
    pub envelope_id: String,
    pub subject: String,
    pub sender: String,
    pub account: String,
    pub status: String,
    /// False for a provisional download.
    pub completed: bool,
    pub issued_at: time::OffsetDateTime,
    pub times: Vec<String>,
    pub audit_hash: [u8; 32],
    pub documents: Vec<DocumentFacts>,
    pub recipients: Vec<Recipient>,
}
#[derive(Clone)]
pub struct DocumentFacts {
    pub name: String,
    pub all_letter: bool,
    pub pages: u32,
    pub original: [u8; 32],
    pub sealed: Option<[u8; 32]>,
    pub omitted: u32,
}
#[derive(Clone)]
pub struct Recipient {
    pub group: Option<String>,
    pub name: String,
    pub email: String,
    pub role: String,
    pub identification: Vec<Identification>,
    pub delivery_ip: Option<String>,
    /// Where the recipient signed, or declined.
    pub signing_ip: Option<String>,
    pub declined: bool,
    pub browser: String,
    pub disclosure: Disclosure,
    pub times: Vec<String>,
    pub signature: Option<Signature>,
    /// Who handed a guest the device. The guest alone signed.
    pub host: Option<Host>,
}
#[derive(Clone)]
pub struct Host {
    pub name: String,
    pub email: String,
    pub handed_over: Option<String>,
    /// When the guest said that they are the one named.
    pub confirmed: Option<String>,
}
#[derive(Clone)]
pub enum Identification {
    EmailLink,
    /// A link sent to their phone.
    TextLink {
        email: bool,
        whatsapp: bool,
    },
    Phone {
        way: String,
        number: String,
        at: String,
    },
    /// The host pointed them out. Nobody else checked who they are.
    InPerson,
    AccessCode,
    Application(String),
}
#[derive(Clone)]
pub struct Signature {
    pub width: u32,
    pub height: u32,
    /// Rows from the top, four bytes per pixel, straight alpha.
    pub rgba: Vec<u8>,
}

#[derive(Clone, Default)]
pub struct Disclosure {
    pub time: Option<String>,
    pub language: Option<String>,
    pub ip: Option<String>,
    pub hash: Option<String>,
    /// What the record has besides these, as it is.
    pub other: Option<String>,
}
