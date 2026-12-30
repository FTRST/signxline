//! Completion evidence and access to copies (Plan 1.6, §9).
use crate::StoreError;
use async_trait::async_trait;
use signxline_core::layout::{Area, Laid};
use signxline_core::{AccountId, BlobId, EnvelopeId, RecipientIdGuid, TabId, UserId};
use time::OffsetDateTime;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SealedKind {
    Document,
    Combined,
    CombinedCertificate,
    Certificate,
}

impl SealedKind {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Combined => "combined",
            Self::CombinedCertificate => "combined_certificate",
            Self::Certificate => "certificate",
        }
    }
    pub(crate) fn parse(word: &str) -> Result<Self, StoreError> {
        [
            Self::Document,
            Self::Combined,
            Self::CombinedCertificate,
            Self::Certificate,
        ]
        .into_iter()
        .find(|k| k.word() == word)
        .ok_or_else(|| StoreError::Db("unknown sealed kind".into()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedFile {
    pub envelope: EnvelopeId,
    pub kind: SealedKind,
    pub document: u32,
    pub blob: BlobId,
    pub size: u64,
    pub sha256: [u8; 32],
}

#[derive(Clone, Debug, PartialEq)]
pub struct LaidValue {
    pub envelope: EnvelopeId,
    pub tab: TabId,
    pub area: Area,
    pub laid: Laid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateSettings {
    pub date_format: String,
    pub time_zone: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadTarget {
    /// The link version for a link, the auth version for a session.
    Recipient {
        guid: RecipientIdGuid,
        version: u32,
    },
    Member {
        guid: RecipientIdGuid,
        version: u32,
        member: crate::MemberId,
    },
    Sender {
        user: UserId,
        address: String,
    },
}
impl DownloadTarget {
    pub fn recipient(guid: RecipientIdGuid, version: u32, member: Option<crate::MemberId>) -> Self {
        match member {
            Some(member) => Self::Member {
                guid,
                version,
                member,
            },
            None => Self::Recipient { guid, version },
        }
    }
    pub fn member(&self) -> Option<crate::MemberId> {
        if let Self::Member { member, .. } = self {
            Some(*member)
        } else {
            None
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownloadKind {
    Sealed,
    OwnCopy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadLink {
    pub hash: [u8; 32],
    pub envelope: EnvelopeId,
    pub target: DownloadTarget,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadSession {
    pub hash: [u8; 32],
    pub envelope: EnvelopeId,
    pub kind: DownloadKind,
    pub target: DownloadTarget,
    pub created_at: OffsetDateTime,
    pub expires_at: OffsetDateTime,
}

#[async_trait]
pub trait CompletionTx: Send {
    /// For system jobs and the local verifier only.
    async fn envelope_account(
        &mut self,
        envelope: EnvelopeId,
    ) -> Result<Option<AccountId>, StoreError>;
    /// The status and attempts of the job with this dedupe key. One that can
    /// still run goes before one that failed for good.
    async fn keyed_job(&mut self, key: &str) -> Result<Option<(String, i64)>, StoreError>;
    async fn completion_candidates(
        &mut self,
        limit: u32,
    ) -> Result<Vec<(EnvelopeId, u64)>, StoreError>;
    async fn insert_sealed_files(&mut self, files: &[SealedFile]) -> Result<(), StoreError>;
    async fn sealed_files(&mut self, envelope: EnvelopeId) -> Result<Vec<SealedFile>, StoreError>;
    async fn insert_download_link(&mut self, link: &DownloadLink) -> Result<(), StoreError>;
    async fn download_link(&mut self, hash: &[u8; 32]) -> Result<Option<DownloadLink>, StoreError>;
    async fn insert_download_session(
        &mut self,
        session: &DownloadSession,
    ) -> Result<(), StoreError>;
    async fn download_session(
        &mut self,
        hash: &[u8; 32],
    ) -> Result<Option<DownloadSession>, StoreError>;
    async fn insert_laid_values(&mut self, values: &[LaidValue]) -> Result<(), StoreError>;
    async fn laid_values(&mut self, envelope: EnvelopeId) -> Result<Vec<LaidValue>, StoreError>;
    async fn keep_font(&mut self, hash: &[u8; 32], bytes: &[u8]) -> Result<(), StoreError>;
    async fn font(&mut self, hash: &[u8; 32]) -> Result<Option<Vec<u8>>, StoreError>;
    async fn account_dates(&mut self, account: AccountId) -> Result<DateSettings, StoreError>;
    async fn set_account_dates(
        &mut self,
        account: AccountId,
        dates: &DateSettings,
    ) -> Result<(), StoreError>;
}
