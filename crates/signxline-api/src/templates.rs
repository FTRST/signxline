//! The template operations (Plan 2.1, spec §3, §4). A template is a row of
//! `envelope` with kind `template`; its documents, recipients, tabs and custom
//! fields are the draft's, read and written with the kind `template`.

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::contract_names::ContractType;
use crate::custom_fields::{CustomFieldInput, CustomFieldsInput};
use crate::names::RequestBody;
use crate::recipients::RecipientsInput;
use crate::tabs::TabsBody;

/// The body of `Templates_PostTemplates` and `Templates_PutTemplate`:
/// `envelopeTemplate` (spec §4).
#[expect(
    dead_code,
    reason = "read by the template handlers that follow in Plan 2.1 Task 4"
)]
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EnvelopeTemplateInput {
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) description: Option<String>,
    #[serde(default)]
    pub(crate) email_subject: Option<String>,
    #[serde(default)]
    pub(crate) email_blurb: Option<String>,
    #[serde(default)]
    pub(crate) documents: Option<Vec<Value>>,
    #[serde(default)]
    pub(crate) recipients: Option<Value>,
    #[serde(default)]
    pub(crate) custom_fields: Option<Value>,
    #[serde(default)]
    pub(crate) envelope_id_stamping: Option<bool>,
    #[serde(flatten)]
    pub(crate) rest: BTreeMap<String, Value>,
}

impl RequestBody for EnvelopeTemplateInput {
    const CONTRACT: ContractType = ContractType::EnvelopeTemplate;
}

/// The body of the template recipient operations: `templateRecipients`, read
/// as the envelope recipients are.
#[expect(
    dead_code,
    reason = "read by the template handlers that follow in Plan 2.1 Task 4"
)]
#[derive(Debug, Default, serde::Deserialize)]
pub(crate) struct TemplateRecipientsInput(pub(crate) RecipientsInput);

impl RequestBody for TemplateRecipientsInput {
    const CONTRACT: ContractType = ContractType::TemplateRecipients;
}

/// The body of the template recipient tab operations: `templateTabs`, read as
/// the envelope recipient tabs are.
#[expect(
    dead_code,
    reason = "read by the template handlers that follow in Plan 2.1 Task 4"
)]
#[derive(serde::Deserialize)]
pub(crate) struct TemplateTabsInput(pub(crate) TabsBody);

impl RequestBody for TemplateTabsInput {
    const CONTRACT: ContractType = ContractType::TemplateTabs;
}

/// The body of the template custom field operations: `templateCustomFields`,
/// read as the envelope custom fields are.
#[expect(
    dead_code,
    reason = "read by the template handlers that follow in Plan 2.1 Task 4"
)]
#[derive(Debug, Default, serde::Deserialize)]
#[serde(bound(deserialize = "F: serde::Deserialize<'de> + Default"))]
pub(crate) struct TemplateCustomFieldsInput<F = CustomFieldInput>(pub(crate) CustomFieldsInput<F>);

impl<F: DeserializeOwned + Default> RequestBody for TemplateCustomFieldsInput<F> {
    const CONTRACT: ContractType = ContractType::TemplateCustomFields;
}
