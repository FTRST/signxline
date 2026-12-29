use super::ApiError;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum VisitKind {
    Sender,
    Edit,
    Correct,
    Console,
}

impl VisitKind {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Sender => "sender",
            Self::Edit => "edit",
            Self::Correct => "correct",
            Self::Console => "console",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub(super) enum Step {
    Prepare,
    Tagger,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    pub start: Step,
    pub header: bool,
    pub recipients: bool,
    pub documents: bool,
    pub back: bool,
    pub discard: bool,
    pub redirect_send: bool,
    pub redirect_back: bool,
}

pub(super) fn parse_settings(input: &Value, kind: VisitKind) -> Result<Settings, ApiError> {
    use ApiError::{InvalidSetting, UnsupportedOption};
    let mut s = Settings {
        start: Step::Prepare,
        header: true,
        recipients: true,
        documents: true,
        back: true,
        discard: true,
        redirect_send: false,
        redirect_back: false,
    };
    let object = |path: String| ApiError::InvalidRequestBody { path: Some(path) };
    let mut fields = Vec::new();
    for (key, value) in input.as_object().ok_or_else(|| object("settings".into()))? {
        match key.as_str() {
            "recipientSettings" | "documentSettings" | "taggerSettings" | "templateSettings"
                if !value.is_null() =>
            {
                for (sub, v) in value
                    .as_object()
                    .ok_or_else(|| object(format!("settings.{key}")))?
                {
                    fields.push((key.as_str(), sub.as_str(), v));
                }
            }
            _ => fields.push(("", key.as_str(), value)),
        }
    }
    // Null says nothing, as in every request.
    for (group, key, v) in fields.into_iter().filter(|(_, _, v)| !v.is_null()) {
        let path = if group.is_empty() {
            format!("settings.{key}")
        } else {
            format!("settings.{group}.{key}")
        };
        let string = || v.as_str().ok_or_else(|| object(path.clone()));
        let flag = || {
            string()?
                .parse::<bool>()
                .map_err(|_| InvalidSetting(path.clone()))
        };
        match (group, key) {
            ("", "startingScreen") => {
                s.start = match string()? {
                    "Prepare" | "recipient" => Step::Prepare,
                    "Tagger" | "tagging" => Step::Tagger,
                    _ => return Err(InvalidSetting(path)),
                }
            }
            ("", "showHeaderActions") => s.header = flag()?,
            ("", "showBackButton") => s.back = flag()?,
            ("", "showDiscardAction") => s.discard = flag()?,
            ("recipientSettings", "showEditRecipients") => s.recipients = flag()?,
            ("documentSettings", "showEditDocuments") => s.documents = flag()?,
            ("", "sendButtonAction") => {
                s.redirect_send = match string()? {
                    "send" => false,
                    "redirect" => true,
                    _ => return Err(InvalidSetting(path)),
                }
            }
            ("", "backButtonAction") => {
                s.redirect_back = match string()? {
                    "previousPage" => false,
                    "redirect" => true,
                    _ => return Err(InvalidSetting(path)),
                }
            }
            ("recipientSettings", "showContactsList" | "showBulkSend")
            | ("documentSettings", "showEditDocumentVisibility" | "showEditPages") => {
                if flag()? {
                    return Err(UnsupportedOption(path));
                }
            }
            ("templateSettings", "showMatchingTemplatesPrompt") => {
                flag()?;
            }
            ("", "lockToken") if string()?.is_empty() => {}
            ("taggerSettings", "paletteSections") if string()? == "default" => {}
            ("taggerSettings", "paletteDefault") if string()? == "custom" => {}
            _ => return Err(UnsupportedOption(path)),
        }
    }
    if s.redirect_send
        && (!matches!(kind, VisitKind::Sender | VisitKind::Edit)
            || s.start != Step::Tagger
            || s.back)
    {
        return Err(InvalidSetting("settings.sendButtonAction".into()));
    }
    if kind == VisitKind::Correct
        && s.start == Step::Tagger
        && !(s.header && s.recipients)
        && (!s.back || s.redirect_back)
    {
        return Err(InvalidSetting("settings.startingScreen".into()));
    }
    Ok(s)
}
