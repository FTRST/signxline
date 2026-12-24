//! The REST API's errors (spec §7, D-0006). Every error with a code answers
//! `{"errorCode": "<CODE>", "message": "<text>"}` as `application/json`,
//! the contract's `errorDetails`. Each message is signxline's own fixed
//! wording; the only request values it may hold are an ID the caller sent
//! (`documentId`, `recipientId`, `fieldId`) or the path of a field in the
//! request body, never a field's value.

use std::fmt;

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

/// Every code an [`ApiError`] answers with (spec §7.2): the sixteen the
/// public pages list, then signxline's own nine (D-0006).
pub const ALL_CODES: &[&str] = &[
    // Listed on the public pages.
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
    "NO_DOCUMENT_RECEIVED",
    "UNABLE_TO_LOAD_DOCUMENT",
    "PDF_VALIDATION_FAILED",
    "USER_AUTHENTICATION_FAILED",
    "USER_LACKS_PERMISSIONS",
    "RESOURCE_NOT_FOUND",
    // signxline's own (D-0006).
    "INVALID_REQUEST_BODY",
    "VOIDED_REASON_REQUIRED",
    "DUPLICATE_DOCUMENT_ID",
    "ENVELOPE_IS_INCOMPLETE",
    "FOLDER_DOES_NOT_EXIST",
    "CUSTOM_FIELD_DOES_NOT_EXIST",
    "UNSUPPORTED_FILE_TYPE",
    "REQUEST_TOO_LARGE",
    "NOT_IMPLEMENTED_IN_THIS_RELEASE",
];

/// The code [`ApiError::Internal`] reports through [`ApiError::code`]. It
/// is never sent (a server fault answers `500` with an empty body) and is
/// not in [`ALL_CODES`].
pub const INTERNAL_CODE: &str = "INTERNAL_SERVER_ERROR";

/// An error of the REST API (spec §7.2): one variant per code, plus
/// [`ApiError::Internal`]. `INVALID_REQUEST_BODY` has two variants, one per
/// status (`400`, `415`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    /// `ENVELOPE_DOES_NOT_EXIST`: no such envelope, or one the caller may
    /// not see (spec §7.3, D-0130).
    EnvelopeDoesNotExist,
    /// `ENVELOPE_INVALID_STATUS`: the envelope's status does not allow the
    /// operation.
    EnvelopeInvalidStatus,
    /// `ENVELOPE_CANNOT_VOID_INVALID_STATE`.
    EnvelopeCannotVoidInvalidState,
    /// `INVALID_REQUEST_PARAMETER`.
    InvalidRequestParameter,
    /// `INVALID_RECIPIENT_ID`, with the ID the caller sent.
    InvalidRecipientId { recipient_id: String },
    /// `INVALID_EMAIL_ADDRESS_FOR_RECIPIENT`, with the recipient's ID (never
    /// the address).
    InvalidEmailAddressForRecipient { recipient_id: String },
    /// `ENVELOPE_HAS_DUPLICATE_RECIPIENTS`.
    EnvelopeHasDuplicateRecipients,
    /// `DOCUMENT_DOES_NOT_EXIST`, with the caller's `documentId`.
    DocumentDoesNotExist { document_id: u32 },
    /// `DOCUMENT_UPLOAD_NOT_ALLOWED`.
    DocumentUploadNotAllowed,
    /// `UNKNOWN_ENVELOPE_RECIPIENT`, with the caller's `recipientId`.
    UnknownEnvelopeRecipient { recipient_id: String },
    /// `NO_DOCUMENT_RECEIVED`, with the `documentId` that has no content
    /// (D-0006).
    NoDocumentReceived { document_id: u32 },
    /// `UNABLE_TO_LOAD_DOCUMENT`, with the `documentId` (D-0006).
    UnableToLoadDocument { document_id: u32 },
    /// `PDF_VALIDATION_FAILED`, with the `documentId` (spec §8.4).
    PdfValidationFailed { document_id: u32 },
    /// `USER_AUTHENTICATION_FAILED`, `401` with this body: the account
    /// guard's refusal (Plan 1.2 §9), a token without `signature` (D-0131).
    UserAuthenticationFailed,
    /// `USER_LACKS_PERMISSIONS`, `403`: a member without the role the
    /// operation needs.
    UserLacksPermissions,
    /// `RESOURCE_NOT_FOUND`, `404`: no operation under `/restapi` matches.
    ResourceNotFound,
    /// `INVALID_REQUEST_BODY`, `400`: the body is not valid JSON or
    /// multipart, or a field has the wrong type. `path` is the field's path
    /// (`recipients.signers[0].routingOrder`) when one is known.
    InvalidRequestBody { path: Option<String> },
    /// `INVALID_REQUEST_BODY`, `415`: a `Content-Type` this operation does
    /// not take, or none.
    UnsupportedMediaType,
    /// `VOIDED_REASON_REQUIRED`.
    VoidedReasonRequired,
    /// `DUPLICATE_DOCUMENT_ID`, with the repeated `documentId`.
    DuplicateDocumentId { document_id: u32 },
    /// `ENVELOPE_IS_INCOMPLETE`.
    EnvelopeIsIncomplete,
    /// `FOLDER_DOES_NOT_EXIST`.
    FolderDoesNotExist,
    /// `CUSTOM_FIELD_DOES_NOT_EXIST`, with the caller's `fieldId`.
    CustomFieldDoesNotExist { field_id: String },
    /// `UNSUPPORTED_FILE_TYPE` (design §7).
    UnsupportedFileType,
    /// `REQUEST_TOO_LARGE`, `413` (spec §9.3).
    RequestTooLarge,
    /// `NOT_IMPLEMENTED_IN_THIS_RELEASE`, naming the field or the option
    /// (D-0005).
    NotImplementedInThisRelease { field: &'static str },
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

    /// The `errorCode` (spec §7.2). [`ApiError::Internal`] gives
    /// [`INTERNAL_CODE`], which is never sent.
    pub fn code(&self) -> &'static str {
        match self {
            ApiError::EnvelopeDoesNotExist => "ENVELOPE_DOES_NOT_EXIST",
            ApiError::EnvelopeInvalidStatus => "ENVELOPE_INVALID_STATUS",
            ApiError::EnvelopeCannotVoidInvalidState => "ENVELOPE_CANNOT_VOID_INVALID_STATE",
            ApiError::InvalidRequestParameter => "INVALID_REQUEST_PARAMETER",
            ApiError::InvalidRecipientId { .. } => "INVALID_RECIPIENT_ID",
            ApiError::InvalidEmailAddressForRecipient { .. } => {
                "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT"
            }
            ApiError::EnvelopeHasDuplicateRecipients => "ENVELOPE_HAS_DUPLICATE_RECIPIENTS",
            ApiError::DocumentDoesNotExist { .. } => "DOCUMENT_DOES_NOT_EXIST",
            ApiError::DocumentUploadNotAllowed => "DOCUMENT_UPLOAD_NOT_ALLOWED",
            ApiError::UnknownEnvelopeRecipient { .. } => "UNKNOWN_ENVELOPE_RECIPIENT",
            ApiError::NoDocumentReceived { .. } => "NO_DOCUMENT_RECEIVED",
            ApiError::UnableToLoadDocument { .. } => "UNABLE_TO_LOAD_DOCUMENT",
            ApiError::PdfValidationFailed { .. } => "PDF_VALIDATION_FAILED",
            ApiError::UserAuthenticationFailed => "USER_AUTHENTICATION_FAILED",
            ApiError::UserLacksPermissions => "USER_LACKS_PERMISSIONS",
            ApiError::ResourceNotFound => "RESOURCE_NOT_FOUND",
            ApiError::InvalidRequestBody { .. } | ApiError::UnsupportedMediaType => {
                "INVALID_REQUEST_BODY"
            }
            ApiError::VoidedReasonRequired => "VOIDED_REASON_REQUIRED",
            ApiError::DuplicateDocumentId { .. } => "DUPLICATE_DOCUMENT_ID",
            ApiError::EnvelopeIsIncomplete => "ENVELOPE_IS_INCOMPLETE",
            ApiError::FolderDoesNotExist => "FOLDER_DOES_NOT_EXIST",
            ApiError::CustomFieldDoesNotExist { .. } => "CUSTOM_FIELD_DOES_NOT_EXIST",
            ApiError::UnsupportedFileType => "UNSUPPORTED_FILE_TYPE",
            ApiError::RequestTooLarge => "REQUEST_TOO_LARGE",
            ApiError::NotImplementedInThisRelease { .. } => "NOT_IMPLEMENTED_IN_THIS_RELEASE",
            ApiError::Internal => INTERNAL_CODE,
        }
    }

    /// The status (spec §7.1): `401`, `403`, `404`, `413`, `415` and `500`
    /// where the spec names them, `400` for every other code.
    pub fn status(&self) -> StatusCode {
        match self {
            ApiError::UserAuthenticationFailed => StatusCode::UNAUTHORIZED,
            ApiError::UserLacksPermissions => StatusCode::FORBIDDEN,
            ApiError::ResourceNotFound => StatusCode::NOT_FOUND,
            ApiError::RequestTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            ApiError::UnsupportedMediaType => StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ApiError::Internal => StatusCode::INTERNAL_SERVER_ERROR,
            ApiError::EnvelopeDoesNotExist
            | ApiError::EnvelopeInvalidStatus
            | ApiError::EnvelopeCannotVoidInvalidState
            | ApiError::InvalidRequestParameter
            | ApiError::InvalidRecipientId { .. }
            | ApiError::InvalidEmailAddressForRecipient { .. }
            | ApiError::EnvelopeHasDuplicateRecipients
            | ApiError::DocumentDoesNotExist { .. }
            | ApiError::DocumentUploadNotAllowed
            | ApiError::UnknownEnvelopeRecipient { .. }
            | ApiError::NoDocumentReceived { .. }
            | ApiError::UnableToLoadDocument { .. }
            | ApiError::PdfValidationFailed { .. }
            | ApiError::InvalidRequestBody { .. }
            | ApiError::VoidedReasonRequired
            | ApiError::DuplicateDocumentId { .. }
            | ApiError::EnvelopeIsIncomplete
            | ApiError::FolderDoesNotExist
            | ApiError::CustomFieldDoesNotExist { .. }
            | ApiError::UnsupportedFileType
            | ApiError::NotImplementedInThisRelease { .. } => StatusCode::BAD_REQUEST,
        }
    }

    /// The `message`: fixed text of signxline's own, plus at most the ID
    /// the caller sent or a field's path.
    pub fn message(&self) -> String {
        match self {
            ApiError::EnvelopeDoesNotExist => "The envelope does not exist.".to_owned(),
            ApiError::EnvelopeInvalidStatus => {
                "The envelope's status does not allow this operation.".to_owned()
            }
            ApiError::EnvelopeCannotVoidInvalidState => {
                "Only a sent or delivered envelope can be voided.".to_owned()
            }
            ApiError::InvalidRequestParameter => {
                "A request parameter is missing or not valid.".to_owned()
            }
            ApiError::InvalidRecipientId { recipient_id } => {
                format!("The recipient ID is not valid: {recipient_id}")
            }
            ApiError::InvalidEmailAddressForRecipient { recipient_id } => {
                format!("Recipient {recipient_id} has an email address that is not valid.")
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
            ApiError::NoDocumentReceived { document_id } => {
                format!("No content was received for document {document_id}.")
            }
            ApiError::UnableToLoadDocument { document_id } => {
                format!("Document {document_id} could not be loaded.")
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
            ApiError::CustomFieldDoesNotExist { field_id } => {
                format!("The custom field does not exist: {field_id}")
            }
            ApiError::UnsupportedFileType => {
                "This server does not accept documents of this file type.".to_owned()
            }
            ApiError::RequestTooLarge => {
                "The request, or a document in it, is larger than this server accepts.".to_owned()
            }
            ApiError::NotImplementedInThisRelease { field } => {
                format!("This release does not implement: {field}")
            }
            ApiError::Internal => "The server could not complete the request.".to_owned(),
        }
    }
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
        if *error == ApiError::Internal {
            return Err(ApiError::Internal);
        }
        Ok(ErrorDetails::new(error))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if self == ApiError::Internal {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        (self.status(), Json(ErrorDetails::new(&self))).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::{ApiError, ErrorDetails};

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
}
