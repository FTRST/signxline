//! Until acceptance the directory knows only what this account supplied.
use crate::{
    envelopes::{hash_access_code, store_error},
    error::ApiError,
    users::{BAD, Directory, entries, failure, number, recorded},
};
use serde_json::{Value, json};
use signxline_core::{AccountId, KeyRing, Secret, UserId, email::email_is_valid};
use signxline_oauth::{activate, random};
use signxline_store::{DirectoryUser, InvitationMail, RightsLock, Tx};
use std::collections::{BTreeMap, BTreeSet};
use time::OffsetDateTime;

pub async fn codes(input: &Value) -> Result<Vec<Option<Secret>>, ApiError> {
    let mut codes = vec![];
    for v in entries(input, "newUsers")? {
        codes.push(match v["activationAccessCode"].as_str() {
            Some(s) if (1..=100).contains(&s.len()) => {
                Some(hash_access_code(Secret(s.into())).await?)
            }
            _ => None,
        });
    }
    Ok(codes)
}

fn mail(keys: &KeyRing, user: DirectoryUser, access: Option<Secret>) -> InvitationMail {
    let nonce = random::token().expose().to_owned();
    let hash = random::hash(activate::token(keys, &nonce).expose());
    InvitationMail {
        user,
        nonce,
        hash,
        access,
    }
}
fn validate(d: &Directory, v: &Value, code: bool) -> Result<DirectoryUser, &'static str> {
    let name = v["userName"].as_str().ok_or(BAD)?.trim();
    let email = v["email"].as_str().ok_or(BAD)?;
    if name.chars().count() > 100 {
        return Err("USER_NAME_TOO_LONG");
    }
    if name.is_empty()
        || name.contains('\0')
        || email.contains('\0')
        || !email_is_valid(email)
        || v.get("password").is_some()
        || v.get("apiPassword").is_some()
        || v.get("activationAccessCode").is_some() != code
    {
        return Err(BAD);
    }
    let p = match v.get("permissionProfileId") {
        None => d.profiles.values().find(|p| p.sender),
        Some(id) => d.profiles.get(&number(id).ok_or(BAD)?),
    }
    .ok_or(BAD)?;
    let mut groups = BTreeSet::new();
    if let Some(list) = v.get("groupList") {
        for g in list.as_array().ok_or(BAD)? {
            let id = number(&g["groupId"]).ok_or(BAD)?;
            if d.groups.get(&id).ok_or(BAD)?.builtin.is_some() {
                return Err(BAD);
            }
            groups.insert(id);
        }
    }
    Ok(DirectoryUser {
        id: UserId::new().to_string(),
        name: name.into(),
        email: email.into(),
        status: "ActivationSent".into(),
        profile: p.id,
        groups,
        invited: true,
        elsewhere: false,
        added: None,
        expires: None,
    })
}

pub struct Batch<'a> {
    pub account: AccountId,
    pub lock: &'a RightsLock,
    pub keys: &'a KeyRing,
    pub at: OffsetDateTime,
}
impl Batch<'_> {
    pub async fn create(
        &self,
        tx: &mut dyn Tx,
        d: &Directory,
        input: &Value,
        codes: Vec<Option<Secret>>,
        mut seats: i64,
    ) -> Result<(Value, &'static str, Vec<Value>), ApiError> {
        let rows = entries(input, "newUsers")?;
        let validated: Vec<_> = rows
            .iter()
            .zip(codes)
            .map(|(v, access)| validate(d, v, access.is_some()).map(|u| (v, u, access)))
            .collect();
        let emails: Vec<_> = validated
            .iter()
            .filter_map(|r| r.as_ref().ok().map(|(_, u, _)| u.email.clone()))
            .collect();
        let addresses: BTreeMap<_, _> = tx
            .invited_emails_any_status(self.account, &emails)
            .await
            .map_err(store_error)?
            .into_iter()
            .map(|(email, key, exists)| (email, (key, exists)))
            .collect();
        let mut taken = BTreeSet::new();
        let mut left = tx
            .invitation_budget(self.lock, self.at)
            .await
            .map_err(store_error)?;
        let mut answers = vec![];
        let mut audit = vec![];
        let mut mails = vec![];
        for entry in validated {
            let (v, u, access) = match entry {
                Ok(fields) => fields,
                Err(reason) => {
                    answers.push(failure(reason, "userId", &Value::Null));
                    continue;
                }
            };
            if let Some(settings) = v.get("userSettings") {
                let send = d.profiles[&u.profile].send;
                let bad = settings.as_object().map_or(Some("userSettings"), |o| {
                    o.iter().find_map(|(key, value)| match key.as_str() {
                        "canSendEnvelope" if value == send || value == &send.to_string() => None,
                        "locale" if value == "en" => None,
                        _ => Some(key.as_str()),
                    })
                });
                if let Some(key) = bad {
                    let mut error =
                        failure("NOT_IMPLEMENTED_IN_THIS_RELEASE", "userId", &Value::Null);
                    error["errorDetails"]["message"] =
                        json!(format!("Unsupported user setting: {key}."));
                    answers.push(error);
                    continue;
                }
            }
            let (address, exists) = &addresses[&u.email];
            if *exists || taken.contains(address) {
                answers.push(failure(
                    "USER_ALREADY_EXISTS_IN_ACCOUNT",
                    "userId",
                    &Value::Null,
                ));
                continue;
            }
            if seats <= 0 {
                answers.push(failure("USER_LIMIT_EXCEEDED", "userId", &Value::Null));
                continue;
            }
            if left <= 0 {
                answers.push(failure("RATE_LIMIT_EXCEEDED", "userId", &Value::Null));
                continue;
            }
            seats -= 1;
            left -= 1;
            taken.insert(address.clone());
            answers.push(d.show(&u, true)?);
            audit.push(json!({"userId":u.id,"old":null,"new":recorded(&u)}));
            mails.push(mail(self.keys, u, access));
        }
        tx.insert_invitation(self.lock, &mails, self.at, true)
            .await
            .map_err(store_error)?;
        let grouped: Vec<_> = mails
            .into_iter()
            .map(|m| m.user)
            .filter(|u| !u.groups.is_empty())
            .collect();
        if !grouped.is_empty() {
            tx.save_users(self.lock, &grouped, &[], self.at)
                .await
                .map_err(store_error)?;
        }
        Ok((json!({"newUsers":answers}), "user.invite", audit))
    }
    pub async fn resend(&self, tx: &mut dyn Tx, users: Vec<DirectoryUser>) -> Result<(), ApiError> {
        let mails: Vec<_> = users
            .into_iter()
            .map(|u| mail(self.keys, u, None))
            .collect();
        tx.insert_invitation(self.lock, &mails, self.at, false)
            .await
            .map_err(store_error)
    }
}
