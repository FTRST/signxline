//! Positive permissions granted by a profile.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Builtin {
    Admin,
    Sender,
    Viewer,
}

impl Builtin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Sender => "sender",
            Self::Viewer => "viewer",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSettings {
    pub allow_envelope_sending: bool,
    pub allow_bulk_sending: bool,
    pub allow_api_access: bool,
    pub allow_api_access_to_account: bool,
    pub disable_document_upload: bool,
    pub allow_api_sending_on_behalf_of_others: bool,
    pub allow_account_management: bool,
    #[serde(flatten)]
    pub kept: BTreeMap<String, serde_json::Value>,
}
impl ProfileSettings {
    pub fn builtin(profile: Builtin) -> Self {
        let admin = profile == Builtin::Admin;
        let send = profile != Builtin::Viewer;
        Self {
            allow_envelope_sending: send,
            allow_bulk_sending: send,
            allow_api_access: true,
            allow_api_access_to_account: true,
            disable_document_upload: !send,
            allow_api_sending_on_behalf_of_others: admin,
            allow_account_management: admin,
            kept: BTreeMap::new(),
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Right {
    Send,
    Bulk,
    Api,
    Upload,
    ActForOthers,
    Admin,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rights(u8);
impl Rights {
    pub fn has(self, right: Right) -> bool {
        self.0 & (1 << right as u8) != 0
    }
    pub fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    pub fn of(s: &ProfileSettings) -> Self {
        use Right::*;
        let mut result = Self::default();
        for (right, enabled) in [
            (Send, s.allow_envelope_sending),
            (Bulk, s.allow_bulk_sending && s.allow_envelope_sending),
            (Api, s.allow_api_access && s.allow_api_access_to_account),
            (Upload, !s.disable_document_upload),
            (ActForOthers, s.allow_api_sending_on_behalf_of_others),
            (Admin, s.allow_account_management),
        ] {
            if enabled || s.allow_account_management {
                result.0 |= 1 << right as u8;
            }
        }
        result
    }
}
#[test]
fn builtin_rights() {
    use Right::*;
    for (profile, expected) in [
        (Builtin::Admin, [true; 6]),
        (Builtin::Sender, [true, true, true, true, false, false]),
        (Builtin::Viewer, [false, false, true, false, false, false]),
    ] {
        let rights = Rights::of(&ProfileSettings::builtin(profile));
        assert_eq!(
            [Send, Bulk, Api, Upload, ActForOthers, Admin].map(|r| rights.has(r)),
            expected
        );
    }
    let mut settings = ProfileSettings::builtin(Builtin::Sender);
    settings.allow_envelope_sending = false;
    settings.allow_api_access_to_account = false;
    let rights = Rights::of(&settings);
    assert!(!rights.has(Bulk) && !rights.has(Api));
    assert!(
        rights
            .union(Rights::of(&ProfileSettings::builtin(Builtin::Viewer)))
            .has(Api)
    );
}
