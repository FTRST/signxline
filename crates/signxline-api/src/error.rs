//! The REST API's errors (spec §7, D-0006). Every error with a code answers
//! `{"errorCode": "<CODE>", "message": "<text>"}` as `application/json`,
//! the contract's `errorDetails`. Each message is signxline's own fixed
//! wording; the only request values it may hold are an ID the caller sent
//! (`documentId`, `recipientId`, `fieldId`, a programmatic `tabLabel`) or the path of a field in the
//! request body, never a field's value.

use std::fmt;

use axum::Json;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tokio::task::JoinError;

/// The most characters of an HTML reader's text in a message.
const MAX_SOURCE_TEXT: usize = 300;

/// Every public REST code an [`ApiError`] answers with (spec §7.2; Plan 1.4b spec
/// §11.2): the codes the public pages list, the ones public DocuSign
/// repositories show, then signxline's own ten (D-0006).
pub const ALL_CODES: &[&str] = &[
    // Listed on the public pages.
    "BULK_SEND_ACCOUNT_HAS_TOO_MANY_QUEUED_ENVELOPES",
    "BULK_SEND_TAB_LABEL_DOES_NOT_EXIST_IN_ENVELOPE",
    "BULK_SEND_RECIPIENT_ID_DOES_NOT_EXIST_IN_ENVELOPE",
    "BULK_SEND_ENVELOPE_LIST_CONTAINS_NO_COPIES",
    "BULK_SEND_ENVELOPE_NOT_IN_SENDABLE_STATE",
    "BULK_SEND_LIST_NOT_FOUND",
    "BULK_SEND_ENVELOPE_NOT_FOUND",
    "BULK_SEND_EMAIL_ADDRESS_NOT_VALID",
    "BULK_SEND_PHONE_NUMBER_REQURED_FOR_SMS_AUTH",
    "BULK_SEND_PHONE_NUMBER_INVALID_FOR_SMS_AUTH",
    "BULK_SEND_INVALID_ID_CHECK_CONFIGURATION",
    "BULK_SEND_RECIPIENT_IDS_MUST_BE_UNIQUE",
    "BULK_SEND_MAX_COPIES_EXCEEDED",
    "WORKFLOW_UPDATE_NOT_ALLOWED",
    "ENVELOPE_DOES_NOT_EXIST",
    "ENVELOPE_INVALID_STATUS",
    "ENVELOPE_CANNOT_VOID_INVALID_STATE",
    "INVALID_REQUEST_PARAMETER",
    "INVALID_RECIPIENT_ID",
    "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT",
    "ENVELOPE_HAS_DUPLICATE_RECIPIENTS",
    "DOCUMENT_DOES_NOT_EXIST",
    "DOCUMENT_UPLOAD_NOT_ALLOWED",
    "UNKNOWN_ENVELOPE_RECIPIENT",
    "RECIPIENT_NOT_IN_SEQUENCE",
    "ACCOUNT_NOT_AUTHORIZED_FOR_ENVELOPE",
    "RECIPIENT_UPDATE_FAILED",
    "NO_DOCUMENT_RECEIVED",
    "UNABLE_TO_LOAD_DOCUMENT",
    "PDF_VALIDATION_FAILED",
    "USER_AUTHENTICATION_FAILED",
    "USER_LACKS_PERMISSIONS",
    "ACCOUNT_LACKS_PERMISSIONS",
    "RESOURCE_NOT_FOUND",
    "ANCHOR_TAG_PROCESSING_FAILURE",
    "PAGE_IMAGE_NOT_FOUND",
    // Shown by a public DocuSign repository (Plan 1.4b spec §6.4, §11.2).
    "ANCHOR_TAB_STRING_NOT_FOUND",
    // Shared access (D-0326).
    "USER_NOT_FOUND",
    // signxline's own (D-0006; Plan 1.4b spec §11.2).
    "TAB_DOES_NOT_EXIST",
    "INVALID_REQUEST_BODY",
    "VOIDED_REASON_REQUIRED",
    "DUPLICATE_DOCUMENT_ID",
    "ENVELOPE_IS_INCOMPLETE",
    "FOLDER_DOES_NOT_EXIST",
    "CUSTOM_FIELD_DOES_NOT_EXIST",
    "UNSUPPORTED_FILE_TYPE",
    "REQUEST_TOO_LARGE",
    "NOT_IMPLEMENTED_IN_THIS_RELEASE",
    // Plan 2.1 (D-0217): the public pages list no code for a missing template.
    "TEMPLATE_DOES_NOT_EXIST",
    // Listed on the troubleshooting page (Plan 2.1 spec §5.1).
    "INVALID_USERNAME_FOR_RECIPIENT",
];

/// The code [`ApiError::Internal`] and [`ApiError::Busy`] report through
/// [`ApiError::code`]. It is never sent (they answer `500` and `503` with an
/// empty body) and is not in [`ALL_CODES`].
pub const INTERNAL_CODE: &str = "INTERNAL_SERVER_ERROR";

/// An error of the REST API (spec §7.2): one variant per code, plus
/// [`ApiError::Internal`] and [`ApiError::Busy`]. `INVALID_REQUEST_BODY` has two
/// variants, one per status (`400`, `415`), and `UNKNOWN_ENVELOPE_RECIPIENT`
/// two, one per message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    BulkSendAccountHasTooManyQueuedEnvelopes,
    BulkSendTabLabelDoesNotExistInEnvelope,
    BulkSendRecipientIdDoesNotExistInEnvelope,
    BulkSendEnvelopeListContainsNoCopies,
    BulkSendEnvelopeNotInSendableState,
    BulkSendListNotFound,
    BulkSendEnvelopeNotFound,
    BulkSendEmailAddressNotValid,
    BulkSendPhoneNumberRequired,
    BulkSendPhoneNumberInvalid,
    BulkSendInvalidIdCheck,
    BulkSendRecipientIdsMustBeUnique,
    BulkSendMaxCopiesExceeded,
    UnsupportedOption(String),
    WorkflowUpdateNotAllowed,
    Unprintable(uuid::Uuid),
    /// `ENVELOPE_DOES_NOT_EXIST`: no such envelope, or one the caller may
    /// not see (spec §7.3, D-0130).
    EnvelopeDoesNotExist,
    /// `TEMPLATE_DOES_NOT_EXIST`, `404`: no such template, or one the caller
    /// may not see (Plan 2.1 spec §4, D-0217). Ours: the public pages list
    /// no code.
    TemplateDoesNotExist,
    /// `ENVELOPE_INVALID_STATUS`: the envelope's status does not allow the
    /// operation.
    EnvelopeInvalidStatus,
    /// `ENVELOPE_CANNOT_VOID_INVALID_STATE`.
    EnvelopeCannotVoidInvalidState,
    /// `INVALID_REQUEST_PARAMETER`.
    InvalidRequestParameter,
    InvalidSetting(String),
    /// `INVALID_RECIPIENT_ID`, with the ID the caller sent.
    InvalidRecipientId {
        recipient_id: String,
    },
    /// `INVALID_EMAIL_ADDRESS_FOR_RECIPIENT`, with the recipient's ID (never
    /// the address).
    InvalidEmailAddressForRecipient {
        recipient_id: String,
    },
    /// `INVALID_USERNAME_FOR_RECIPIENT`, with the template recipient's ID:
    /// a role with an address and no name, a required role without either,
    /// or a name that isn't the template's (Plan 2.1 spec §5.1).
    InvalidUserNameForRecipient {
        recipient_id: String,
    },
    /// `ENVELOPE_HAS_DUPLICATE_RECIPIENTS`.
    EnvelopeHasDuplicateRecipients,
    /// `INVALID_REQUEST_PARAMETER`: a form field of this document gave its value
    /// to a tab in a document that other people see.
    ValueOfOtherViewers {
        document_id: u32,
    },
    /// `DOCUMENT_DOES_NOT_EXIST`, with the caller's `documentId`.
    DocumentDoesNotExist {
        document_id: u32,
    },
    /// `DOCUMENT_UPLOAD_NOT_ALLOWED`.
    DocumentUploadNotAllowed,
    /// `UNKNOWN_ENVELOPE_RECIPIENT`, with the caller's `recipientId`.
    UnknownEnvelopeRecipient {
        recipient_id: String,
    },
    /// `UNKNOWN_ENVELOPE_RECIPIENT`: no recipient is the person a view is asked
    /// for (D-0151).
    NoSuchPerson,
    /// `RECIPIENT_NOT_IN_SEQUENCE`: a view for a recipient whose turn has not
    /// come (D-0151).
    RecipientNotInSequence,
    /// `ACCOUNT_NOT_AUTHORIZED_FOR_ENVELOPE`: a view for a recipient without a
    /// `clientUserId`, who signs by email (D-0151).
    AccountNotAuthorizedForEnvelope,
    /// `RECIPIENT_UPDATE_FAILED`: a change of a recipient who has opened,
    /// signed or declined (Plan 1.5 spec §4.3).
    RecipientUpdateFailed,
    /// `NO_DOCUMENT_RECEIVED`, with the `documentId` that has no content
    /// (D-0006).
    NoDocumentReceived {
        document_id: u32,
    },
    /// `UNABLE_TO_LOAD_DOCUMENT`, with the `documentId` (D-0006).
    UnableToLoadDocument {
        document_id: u32,
    },
    /// `PDF_VALIDATION_FAILED`, with the `documentId` (spec §8.4).
    PdfValidationFailed {
        document_id: u32,
    },
    /// Send trial failed to place a server-supplied value.
    FieldDoesNotFit {
        document_id: u32,
        label: signxline_core::Secret,
    },
    /// `USER_AUTHENTICATION_FAILED`, `401` with this body: the account
    /// guard's refusal (Plan 1.2 §9), a token without `signature` (D-0131).
    UserAuthenticationFailed,
    /// `USER_LACKS_PERMISSIONS`, `403`: a member without the role the
    /// operation needs.
    UserLacksPermissions,
    /// An account setting or quota prevents this operation.
    AccountLacksPermissions {
        setting: &'static str,
    },
    /// No active member of this account has this ID.
    UserNotFound,
    /// `RESOURCE_NOT_FOUND`, `404`: no operation under `/restapi` matches.
    ResourceNotFound,
    /// `INVALID_REQUEST_BODY`, `400`: the body is not valid JSON or
    /// multipart, or a field has the wrong type. `path` is the field's path
    /// (`recipients.signers[0].routingOrder`) when one is known.
    InvalidRequestBody {
        path: Option<String>,
    },
    /// `INVALID_REQUEST_BODY`, `415`: a `Content-Type` this operation does
    /// not take, or none.
    UnsupportedMediaType,
    /// `VOIDED_REASON_REQUIRED`.
    VoidedReasonRequired,
    /// `DUPLICATE_DOCUMENT_ID`, with the repeated `documentId`.
    DuplicateDocumentId {
        document_id: u32,
    },
    /// `ENVELOPE_IS_INCOMPLETE`.
    EnvelopeIsIncomplete,
    /// `ENVELOPE_IS_INCOMPLETE`: a custom field that the account requires has no
    /// value. With the account's `fieldId`.
    RequiredFieldEmpty {
        field_id: u32,
    },
    /// `FOLDER_DOES_NOT_EXIST`.
    FolderDoesNotExist,
    /// `CUSTOM_FIELD_DOES_NOT_EXIST`, with the caller's `fieldId`.
    CustomFieldDoesNotExist {
        field_id: String,
    },
    /// `UNSUPPORTED_FILE_TYPE` (design §7).
    UnsupportedFileType,
    /// `REQUEST_TOO_LARGE`, `413` (spec §9.3).
    RequestTooLarge,
    /// `NOT_IMPLEMENTED_IN_THIS_RELEASE`, naming the field or the option
    /// (D-0005).
    NotImplementedInThisRelease {
        field: &'static str,
    },
    /// `ANCHOR_TAG_PROCESSING_FAILURE`: the anchor search of the document
    /// failed or passed a limit (Plan 1.4b spec §6.4).
    AnchorTagProcessingFailure {
        document_id: u32,
    },
    /// `PAGE_IMAGE_NOT_FOUND`: no such page, or its render failed (Plan 1.4b
    /// spec §8.1).
    PageImageNotFound,
    /// `ANCHOR_TAB_STRING_NOT_FOUND`: an anchor with no match, naming the
    /// first document only, never the anchor string (Plan 1.4b spec §6.4).
    AnchorTabStringNotFound {
        document_id: u32,
    },
    /// `TAB_DOES_NOT_EXIST`: `path` is the item's path in the request
    /// (`textTabs[2]`), never a `tabId` or `groupName` it sent (Plan 1.4b
    /// spec §11.2).
    TabDoesNotExist {
        path: String,
    },
    /// `INVALID_REQUEST_PARAMETER`, naming the field's path in the request
    /// (`radioGroupTabs[0].value`), never its value (Plan 1.4b spec §5.3).
    InvalidParameterAt {
        path: String,
    },
    /// `INVALID_REQUEST_PARAMETER` for an HTML source the reader refused
    /// (Plan 2.4 spec §4): the place in the source or the request, and the
    /// reader's own text, which names the tag, attribute, kind or label.
    SourceRefused {
        path: String,
        text: String,
    },
    /// No render worker slot was free in time: `503` with `Retry-After` and
    /// an empty body, as for a page image (Plan 1.4b spec §8.4, D-0149).
    Busy,
    RevisionRequired,
    ReceiptConflict,
    RevisionChanged,
    /// What would happen isn't what the caller has confirmed.
    ReviewChanged,
    /// A server fault: `500` with an empty body. Make it with
    /// [`ApiError::internal`], which logs the cause.
    Internal,
}

impl ApiError {
    /// Logs why the request could not be completed, then answers `500` with
    /// an empty body. The app's request span carries the request ID. Each
    /// caller makes sure `err` quotes no request value: a database error
    /// can quote the value of a statement's parameter, so pass only values
    /// the server parsed or made itself.
    pub fn internal(what: &'static str, err: &dyn fmt::Display) -> ApiError {
        tracing::error!(source = what, error = %err, "request failed");
        ApiError::Internal
    }

    /// The `errorCode` (spec §7.2). [`ApiError::Internal`] and
    /// [`ApiError::Busy`] give [`INTERNAL_CODE`], which is never sent.
    pub fn code(&self) -> &'static str {
        match self {
            ApiError::EnvelopeDoesNotExist => "ENVELOPE_DOES_NOT_EXIST",
            ApiError::TemplateDoesNotExist => "TEMPLATE_DOES_NOT_EXIST",
            ApiError::EnvelopeInvalidStatus => "ENVELOPE_INVALID_STATUS",
            ApiError::EnvelopeCannotVoidInvalidState => "ENVELOPE_CANNOT_VOID_INVALID_STATE",
            ApiError::InvalidSetting(_)
            | ApiError::InvalidRequestParameter
            | ApiError::ValueOfOtherViewers { .. } => "INVALID_REQUEST_PARAMETER",
            ApiError::InvalidRecipientId { .. } => "INVALID_RECIPIENT_ID",
            ApiError::InvalidEmailAddressForRecipient { .. } => {
                "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT"
            }
            ApiError::InvalidUserNameForRecipient { .. } => "INVALID_USERNAME_FOR_RECIPIENT",
            ApiError::EnvelopeHasDuplicateRecipients => "ENVELOPE_HAS_DUPLICATE_RECIPIENTS",
            ApiError::DocumentDoesNotExist { .. } => "DOCUMENT_DOES_NOT_EXIST",
            ApiError::DocumentUploadNotAllowed => "DOCUMENT_UPLOAD_NOT_ALLOWED",
            ApiError::UnknownEnvelopeRecipient { .. } | ApiError::NoSuchPerson => {
                "UNKNOWN_ENVELOPE_RECIPIENT"
            }
            ApiError::RecipientNotInSequence => "RECIPIENT_NOT_IN_SEQUENCE",
            ApiError::AccountNotAuthorizedForEnvelope => "ACCOUNT_NOT_AUTHORIZED_FOR_ENVELOPE",
            ApiError::RecipientUpdateFailed => "RECIPIENT_UPDATE_FAILED",
            ApiError::NoDocumentReceived { .. } => "NO_DOCUMENT_RECEIVED",
            ApiError::UnableToLoadDocument { .. } => "UNABLE_TO_LOAD_DOCUMENT",
            ApiError::PdfValidationFailed { .. } | ApiError::FieldDoesNotFit { .. } => {
                "PDF_VALIDATION_FAILED"
            }
            ApiError::UserAuthenticationFailed => "USER_AUTHENTICATION_FAILED",
            ApiError::UserLacksPermissions => "USER_LACKS_PERMISSIONS",
            ApiError::AccountLacksPermissions { setting } => match *setting {
                "suspended" => "ACCOUNT_SUSPENDED",
                "quotas.envelopes_per_month" | "quotas.recipients_per_day" => crate::limits::SEND,
                "quotas.users" => "USER_LIMIT_EXCEEDED",
                "quotas.storage_mib" => "STORAGE_LIMIT_EXCEEDED",
                "quotas.api_calls_per_hour" => "HOURLY_APIINVOCATION_LIMIT_EXCEEDED",
                "quotas.api_calls_per_30_seconds" => "BURST_APIINVOCATION_LIMIT_EXCEEDED",
                _ => "ACCOUNT_LACKS_PERMISSIONS",
            },
            ApiError::UserNotFound => "USER_NOT_FOUND",
            ApiError::ResourceNotFound => "RESOURCE_NOT_FOUND",
            ApiError::InvalidRequestBody { .. } | ApiError::UnsupportedMediaType => {
                "INVALID_REQUEST_BODY"
            }
            ApiError::VoidedReasonRequired => "VOIDED_REASON_REQUIRED",
            ApiError::DuplicateDocumentId { .. } => "DUPLICATE_DOCUMENT_ID",
            ApiError::EnvelopeIsIncomplete | ApiError::RequiredFieldEmpty { .. } => {
                "ENVELOPE_IS_INCOMPLETE"
            }
            ApiError::FolderDoesNotExist => "FOLDER_DOES_NOT_EXIST",
            ApiError::CustomFieldDoesNotExist { .. } => "CUSTOM_FIELD_DOES_NOT_EXIST",
            ApiError::UnsupportedFileType => "UNSUPPORTED_FILE_TYPE",
            ApiError::RequestTooLarge => "REQUEST_TOO_LARGE",
            ApiError::UnsupportedOption(_) | ApiError::NotImplementedInThisRelease { .. } => {
                "NOT_IMPLEMENTED_IN_THIS_RELEASE"
            }
            ApiError::BulkSendAccountHasTooManyQueuedEnvelopes => {
                "BULK_SEND_ACCOUNT_HAS_TOO_MANY_QUEUED_ENVELOPES"
            }
            ApiError::BulkSendTabLabelDoesNotExistInEnvelope => {
                "BULK_SEND_TAB_LABEL_DOES_NOT_EXIST_IN_ENVELOPE"
            }
            ApiError::BulkSendRecipientIdDoesNotExistInEnvelope => {
                "BULK_SEND_RECIPIENT_ID_DOES_NOT_EXIST_IN_ENVELOPE"
            }
            ApiError::BulkSendEnvelopeListContainsNoCopies => {
                "BULK_SEND_ENVELOPE_LIST_CONTAINS_NO_COPIES"
            }
            ApiError::BulkSendEnvelopeNotInSendableState => {
                "BULK_SEND_ENVELOPE_NOT_IN_SENDABLE_STATE"
            }
            ApiError::BulkSendListNotFound => "BULK_SEND_LIST_NOT_FOUND",
            ApiError::BulkSendEnvelopeNotFound => "BULK_SEND_ENVELOPE_NOT_FOUND",
            ApiError::BulkSendEmailAddressNotValid => "BULK_SEND_EMAIL_ADDRESS_NOT_VALID",
            // Spelled as the published contract spells it.
            ApiError::BulkSendPhoneNumberRequired => "BULK_SEND_PHONE_NUMBER_REQURED_FOR_SMS_AUTH",
            ApiError::BulkSendPhoneNumberInvalid => "BULK_SEND_PHONE_NUMBER_INVALID_FOR_SMS_AUTH",
            ApiError::BulkSendInvalidIdCheck => "BULK_SEND_INVALID_ID_CHECK_CONFIGURATION",
            ApiError::BulkSendRecipientIdsMustBeUnique => "BULK_SEND_RECIPIENT_IDS_MUST_BE_UNIQUE",
            ApiError::BulkSendMaxCopiesExceeded => "BULK_SEND_MAX_COPIES_EXCEEDED",
            ApiError::WorkflowUpdateNotAllowed => "WORKFLOW_UPDATE_NOT_ALLOWED",
            ApiError::AnchorTagProcessingFailure { .. } => "ANCHOR_TAG_PROCESSING_FAILURE",
            ApiError::PageImageNotFound => "PAGE_IMAGE_NOT_FOUND",
            ApiError::AnchorTabStringNotFound { .. } => "ANCHOR_TAB_STRING_NOT_FOUND",
            ApiError::TabDoesNotExist { .. } => "TAB_DOES_NOT_EXIST",
            ApiError::InvalidParameterAt { .. } => "INVALID_REQUEST_PARAMETER",
            ApiError::SourceRefused { .. } => "INVALID_REQUEST_PARAMETER",
            ApiError::RevisionRequired => "REVISION_REQUIRED",
            ApiError::ReceiptConflict => "REQUEST_ID_REUSED",
            ApiError::ReviewChanged => "REVIEW_CHANGED",
            ApiError::RevisionChanged => "REVISION_CHANGED",
            ApiError::Unprintable(_) | ApiError::Busy | ApiError::Internal => INTERNAL_CODE,
        }
    }

    /// The status (spec §7.1): `401`, `403`, `404`, `413`, `415`, `500`
    /// and `503` where the specs name them, `400` for every other code.
    pub fn status(&self) -> StatusCode {
        match self {
            ApiError::UserAuthenticationFailed => StatusCode::UNAUTHORIZED,
            ApiError::AccountLacksPermissions {
                setting: "suspended",
            }
            | ApiError::UserLacksPermissions => StatusCode::FORBIDDEN,
            ApiError::UserNotFound => StatusCode::BAD_REQUEST,
            ApiError::ResourceNotFound | ApiError::TemplateDoesNotExist => StatusCode::NOT_FOUND,
            ApiError::RequestTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ApiError::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ApiError::Unprintable(_) => StatusCode::UNPROCESSABLE_ENTITY,
            ApiError::RevisionRequired => StatusCode::PRECONDITION_REQUIRED,
            ApiError::ReceiptConflict | ApiError::ReviewChanged => StatusCode::CONFLICT,
            ApiError::RevisionChanged => StatusCode::PRECONDITION_FAILED,
            ApiError::AccountLacksPermissions {
                setting: "quotas.api_calls_per_hour" | "quotas.api_calls_per_30_seconds",
            } => StatusCode::TOO_MANY_REQUESTS,
            ApiError::Busy => StatusCode::SERVICE_UNAVAILABLE,
            ApiError::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            ApiError::EnvelopeDoesNotExist
            | ApiError::EnvelopeInvalidStatus
            | ApiError::EnvelopeCannotVoidInvalidState
            | ApiError::InvalidRequestParameter
            | ApiError::InvalidSetting(_)
            | ApiError::ValueOfOtherViewers { .. }
            | ApiError::InvalidRecipientId { .. }
            | ApiError::InvalidEmailAddressForRecipient { .. }
            | ApiError::InvalidUserNameForRecipient { .. }
            | ApiError::EnvelopeHasDuplicateRecipients
            | ApiError::DocumentDoesNotExist { .. }
            | ApiError::DocumentUploadNotAllowed
            | ApiError::UnknownEnvelopeRecipient { .. }
            | ApiError::NoSuchPerson
            | ApiError::RecipientNotInSequence
            | ApiError::AccountNotAuthorizedForEnvelope
            | ApiError::RecipientUpdateFailed
            | ApiError::NoDocumentReceived { .. }
            | ApiError::UnableToLoadDocument { .. }
            | ApiError::PdfValidationFailed { .. }
            | ApiError::FieldDoesNotFit { .. }
            | ApiError::InvalidRequestBody { .. }
            | ApiError::VoidedReasonRequired
            | ApiError::DuplicateDocumentId { .. }
            | ApiError::EnvelopeIsIncomplete
            | ApiError::RequiredFieldEmpty { .. }
            | ApiError::FolderDoesNotExist
            | ApiError::CustomFieldDoesNotExist { .. }
            | ApiError::UnsupportedFileType
            | ApiError::UnsupportedOption(_)
            | ApiError::NotImplementedInThisRelease { .. }
            | ApiError::BulkSendAccountHasTooManyQueuedEnvelopes
            | ApiError::BulkSendTabLabelDoesNotExistInEnvelope
            | ApiError::BulkSendRecipientIdDoesNotExistInEnvelope
            | ApiError::BulkSendEnvelopeListContainsNoCopies
            | ApiError::BulkSendEnvelopeNotInSendableState
            | ApiError::BulkSendListNotFound
            | ApiError::BulkSendEnvelopeNotFound
            | ApiError::BulkSendEmailAddressNotValid
            | ApiError::BulkSendPhoneNumberRequired
            | ApiError::BulkSendPhoneNumberInvalid
            | ApiError::BulkSendInvalidIdCheck
            | ApiError::BulkSendRecipientIdsMustBeUnique
            | ApiError::BulkSendMaxCopiesExceeded
            | ApiError::WorkflowUpdateNotAllowed
            | ApiError::AccountLacksPermissions { .. }
            | ApiError::AnchorTagProcessingFailure { .. }
            | ApiError::PageImageNotFound
            | ApiError::AnchorTabStringNotFound { .. }
            | ApiError::TabDoesNotExist { .. }
            | ApiError::InvalidParameterAt { .. }
            | ApiError::SourceRefused { .. } => StatusCode::BAD_REQUEST,
        }
    }

    /// The `message`: fixed text of signxline's own, plus at most the ID
    /// the caller sent or a field's path; for an HTML source, the reader's
    /// text naming a tag, attribute, kind or the sender's own tab label.
    pub fn message(&self) -> String {
        match self {
            ApiError::BulkSendAccountHasTooManyQueuedEnvelopes => {
                "The account has too many queued envelopes.".to_owned()
            }
            ApiError::BulkSendTabLabelDoesNotExistInEnvelope => {
                "The envelope has no such tab label.".to_owned()
            }
            ApiError::BulkSendRecipientIdDoesNotExistInEnvelope => {
                "The envelope has no such recipient ID.".to_owned()
            }
            ApiError::BulkSendEnvelopeListContainsNoCopies => {
                "The list contains no copies.".to_owned()
            }
            ApiError::BulkSendEnvelopeNotInSendableState => {
                "The envelope cannot be sent in its current state.".to_owned()
            }
            ApiError::BulkSendListNotFound => "The bulk send list was not found.".to_owned(),
            ApiError::BulkSendEnvelopeNotFound => {
                "The bulk send envelope was not found.".to_owned()
            }
            ApiError::BulkSendEmailAddressNotValid => "An email address is invalid.".to_owned(),
            ApiError::BulkSendPhoneNumberRequired => {
                "A phone number is needed for the check of a recipient.".to_owned()
            }
            ApiError::BulkSendPhoneNumberInvalid => {
                "A phone number for the check of a recipient is invalid.".to_owned()
            }
            ApiError::BulkSendInvalidIdCheck => {
                "The check of a recipient is incomplete or not available.".to_owned()
            }
            ApiError::BulkSendRecipientIdsMustBeUnique => {
                "Recipient IDs must be unique.".to_owned()
            }
            ApiError::AccountLacksPermissions { setting } if setting.starts_with("quotas.") => {
                "The account limit was reached.".into()
            }
            ApiError::BulkSendMaxCopiesExceeded => "The list contains too many copies.".to_owned(),
            ApiError::WorkflowUpdateNotAllowed => "The workflow cannot be updated now.".to_owned(),
            ApiError::EnvelopeDoesNotExist => "The envelope does not exist.".to_owned(),
            ApiError::TemplateDoesNotExist => "The template does not exist.".to_owned(),
            ApiError::EnvelopeInvalidStatus => {
                "The envelope's status does not allow this operation.".to_owned()
            }
            ApiError::EnvelopeCannotVoidInvalidState => {
                "Only a sent or delivered envelope can be voided.".to_owned()
            }
            ApiError::ValueOfOtherViewers { document_id } => format!(
                "A form field of document {document_id} fills a tab in a document with other \
                 viewers."
            ),
            ApiError::InvalidSetting(path) => format!("Invalid setting: {path}"),
            ApiError::InvalidRequestParameter => {
                "A request parameter is missing or not valid.".to_owned()
            }
            ApiError::InvalidRecipientId { recipient_id } => {
                format!("The recipient ID is not valid: {recipient_id}")
            }
            ApiError::InvalidEmailAddressForRecipient { recipient_id } => {
                format!("Recipient {recipient_id} has an email address that is not valid.")
            }
            ApiError::InvalidUserNameForRecipient { recipient_id } => {
                format!("Recipient {recipient_id} has no user name, or not the template's.")
            }
            ApiError::EnvelopeHasDuplicateRecipients => {
                "The envelope names a recipient ID more than once.".to_owned()
            }
            ApiError::DocumentDoesNotExist { document_id } => {
                format!("The document does not exist: {document_id}")
            }
            ApiError::DocumentUploadNotAllowed => {
                "The envelope's documents cannot be changed in its status.".to_owned()
            }
            ApiError::UnknownEnvelopeRecipient { recipient_id } => {
                format!("The recipient is not in the envelope: {recipient_id}")
            }
            ApiError::NoSuchPerson => {
                "No recipient of the envelope matches the person given.".to_owned()
            }
            ApiError::RecipientNotInSequence => {
                "The recipient cannot open the envelope yet.".to_owned()
            }
            ApiError::AccountNotAuthorizedForEnvelope => {
                "The recipient has no clientUserId and signs by email.".to_owned()
            }
            ApiError::RecipientUpdateFailed => {
                "The recipient has opened, signed or declined the envelope and cannot be changed."
                    .to_owned()
            }
            ApiError::NoDocumentReceived { document_id } => {
                format!("No content was received for document {document_id}.")
            }
            ApiError::UnableToLoadDocument { document_id } => {
                format!("Document {document_id} could not be loaded.")
            }
            ApiError::FieldDoesNotFit { document_id, label } => {
                format!(
                    "The value cannot be drawn in field {} of document {document_id}.",
                    label.expose()
                )
            }
            ApiError::PdfValidationFailed { document_id } => {
                format!("Document {document_id} is not a valid PDF.")
            }
            ApiError::UserAuthenticationFailed => {
                "The user could not be authenticated for this account.".to_owned()
            }
            ApiError::UserLacksPermissions => {
                "The user lacks the permission this operation needs.".to_owned()
            }
            ApiError::AccountLacksPermissions {
                setting: "suspended",
            } => "This account cannot be used now.".into(),
            ApiError::AccountLacksPermissions { setting } => {
                format!("The account's settings do not allow this: {setting}")
            }
            ApiError::UserNotFound => "No active member has this ID.".to_owned(),
            ApiError::ResourceNotFound => "No resource exists at this address.".to_owned(),
            ApiError::InvalidRequestBody { path: Some(path) } => {
                format!("The request body is not valid JSON or a field has the wrong type: {path}")
            }
            ApiError::InvalidRequestBody { path: None } => {
                "The request body is not valid JSON or a field has the wrong type.".to_owned()
            }
            ApiError::UnsupportedMediaType => {
                "The request body's content type is not accepted here.".to_owned()
            }
            ApiError::VoidedReasonRequired => {
                "Voiding an envelope needs a voidedReason that is not empty.".to_owned()
            }
            ApiError::DuplicateDocumentId { document_id } => {
                format!("The document ID is used twice in the envelope: {document_id}")
            }
            ApiError::EnvelopeIsIncomplete => {
                "The envelope needs a document and a recipient who can act before it is sent."
                    .to_owned()
            }
            ApiError::FolderDoesNotExist => "The folder does not exist.".to_owned(),
            ApiError::RequiredFieldEmpty { field_id } => {
                format!("The account requires a value in the custom field {field_id}.")
            }
            ApiError::CustomFieldDoesNotExist { field_id } => {
                format!("The custom field does not exist: {field_id}")
            }
            ApiError::UnsupportedFileType => {
                "This server does not accept documents of this file type.".to_owned()
            }
            ApiError::RequestTooLarge => {
                "The request, or a document in it, is larger than this server accepts.".to_owned()
            }
            ApiError::UnsupportedOption(field) => {
                format!("This release does not implement: {field}")
            }
            ApiError::NotImplementedInThisRelease { field } => {
                format!("This release does not implement: {field}")
            }
            ApiError::AnchorTagProcessingFailure { document_id } => {
                format!("The text of document {document_id} could not be searched for anchors.")
            }
            ApiError::PageImageNotFound => "The page image was not found.".to_owned(),
            ApiError::AnchorTabStringNotFound { document_id } => {
                format!("An anchor string was not found, from document {document_id} on.")
            }
            ApiError::TabDoesNotExist { path } => {
                format!("The recipient does not hold this tab: {path}")
            }
            ApiError::InvalidParameterAt { path } => {
                format!("A request parameter is missing or not valid: {path}")
            }
            ApiError::SourceRefused { path, text } => {
                // The path holds the source's tag names, as long as the
                // sender wrote them.
                let path: String = path.chars().take(MAX_SOURCE_TEXT).collect();
                let text: String = text.chars().take(MAX_SOURCE_TEXT).collect();
                format!("The HTML source can't be used: {path}: {text}")
            }
            ApiError::RevisionRequired => "Supply the edit revision.".into(),
            ApiError::ReceiptConflict => "Request ID already used.".into(),
            ApiError::ReviewChanged => "The effects differ from the ones confirmed.".into(),
            ApiError::RevisionChanged => "The envelope has changed.".into(),
            ApiError::Unprintable(_) | ApiError::Busy | ApiError::Internal => {
                "The server could not complete the request.".to_owned()
            }
        }
    }
}

/// For a task that did not finish: [`ApiError::internal`] without the text of
/// its panic, which could quote a request value.
pub(crate) fn unfinished(what: &'static str) -> impl FnOnce(JoinError) -> ApiError {
    move |_| ApiError::internal(what, &"the task did not finish")
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for ApiError {}

/// The contract's `errorDetails`: the body of an error answer, and what a
/// multi-item answer says of an item that failed (D-0006).
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorDetails {
    pub error_code: &'static str,
    pub message: String,
}

impl ErrorDetails {
    fn new(error: &ApiError) -> ErrorDetails {
        ErrorDetails {
            error_code: error.code(),
            message: error.message(),
        }
    }

    /// What an answer says of an item that failed with `error`. A server
    /// fault is never one item's error: it comes back as the call's.
    pub(crate) fn of_item(error: &ApiError) -> Result<ErrorDetails, ApiError> {
        if matches!(error, ApiError::Busy | ApiError::Internal) {
            return Err(error.clone());
        }
        Ok(ErrorDetails::new(error))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        match self {
            ApiError::Internal => return self.status().into_response(),
            ApiError::Busy => {
                return (self.status(), [(header::RETRY_AFTER, "5")]).into_response();
            }
            _ => {}
        }
        (self.status(), Json(ErrorDetails::new(&self))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::{ApiError, ErrorDetails, unfinished};

    /// The text of a panic can quote what the task worked on.
    #[tokio::test]
    #[tracing_test::traced_test]
    async fn a_panic_is_not_quoted() {
        let name = "Marigold Fenwick".to_owned();
        let task = tokio::spawn(async move { assert!(name.is_empty(), "no code for {name}") });
        let error = task.await.map_err(unfinished("a task")).unwrap_err();
        assert_eq!(error, ApiError::Internal);
        assert!(logs_contain("a task"));
        assert!(!logs_contain("Marigold"));
    }

    #[test]
    fn a_server_fault_is_no_items_error() {
        assert_eq!(
            ErrorDetails::of_item(&ApiError::Internal),
            Err(ApiError::Internal)
        );
        let details = ErrorDetails::of_item(&ApiError::UnsupportedFileType).unwrap();
        assert_eq!(details.error_code, "UNSUPPORTED_FILE_TYPE");
        assert_eq!(details.message, ApiError::UnsupportedFileType.message());
    }

    /// The path and the text of a refused HTML source are cut alike: both
    /// can hold what the sender wrote, at any length.
    #[test]
    fn a_refused_source_is_cut() {
        let long = "x".repeat(5000);
        let message = ApiError::SourceRefused {
            path: format!("documents[0].htmlDefinition.source /html[1]/{long}"),
            text: long.clone(),
        }
        .message();
        assert!(message.chars().count() < 700, "{}", message.len());
        assert!(message.starts_with("The HTML source can't be used: documents[0]"));
    }
}
