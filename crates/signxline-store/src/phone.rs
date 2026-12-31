//! Phone checks. The caller holds the envelope lock after locating the session.
use crate::{RecipientAt, StoreError};
use signxline_core::{JobId, RecipientIdGuid, SealedSecret};
use time::OffsetDateTime;
use uuid::Uuid;

pub struct PhoneLimits {
    pub failures: i32,
    pub locked_until: Option<OffsetDateTime>,
    pub requests: Vec<i64>,
}

pub struct PhoneCode {
    pub guid: RecipientIdGuid,
    pub version: u32,
    pub number: String,
    pub way: String,
    pub encrypted: Option<SealedSecret>,
    pub expires: OffsetDateTime,
    pub job: JobId,
    pub status: String,
    pub download: Option<[u8; 32]>,
}

#[async_trait::async_trait]
pub trait PhoneTx: Send {
    async fn phone_place(
        &mut self,
        session: Uuid,
    ) -> Result<Option<(RecipientAt, [u8; 32])>, StoreError>;
    async fn phone_limits(&mut self, at: &RecipientAt) -> Result<PhoneLimits, StoreError>;
    async fn save_phone_limits(
        &mut self,
        at: &RecipientAt,
        limits: &PhoneLimits,
    ) -> Result<(), StoreError>;
    async fn phone_code(&mut self, session: Uuid) -> Result<Option<PhoneCode>, StoreError>;
    async fn save_phone_code(&mut self, session: Uuid, code: &PhoneCode) -> Result<(), StoreError>;
    async fn forget_phone_code(&mut self, session: Uuid) -> Result<(), StoreError>;
    async fn forget_phone_codes(&mut self, at: &RecipientAt) -> Result<(), StoreError>;
    async fn prove_phone(
        &mut self,
        session: Uuid,
        now: OffsetDateTime,
        proof: &str,
    ) -> Result<(), StoreError>;
    async fn keep_phone_proof(
        &mut self,
        session: Uuid,
        at: &RecipientAt,
        download: Option<[u8; 32]>,
        finish: bool,
    ) -> Result<(), StoreError>;
    async fn download_proved(&mut self, hash: &[u8; 32]) -> Result<bool, StoreError>;
    async fn authentication_result(
        &mut self,
        at: &RecipientAt,
        phone: bool,
        result: &str,
    ) -> Result<(), StoreError>;
}
