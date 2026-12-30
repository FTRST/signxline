//! A brand as seen by a recipient.
use crate::state::PageBrand;
use signxline_core::look::Look;
use signxline_store::{Brand, LandingPage, Logo};

pub fn company<'a>(b: &'a Brand, account: &'a str) -> &'a str {
    if b.overrides_company && !b.company.trim().is_empty() {
        b.company.trim()
    } else {
        account
    }
}

pub fn look(b: &Brand, account: &str, logo: Option<&Logo>) -> Look {
    Look::new(company(b, account), &b.colors, logo.is_some())
}

pub fn page(b: &Brand, account: &str, links: bool) -> PageBrand {
    let l = look(b, account, b.logos[0].as_ref());
    PageBrand {
        name: l.company,
        header: l.header,
        button: l.button,
        logo: l.logo,
        links: b
            .links
            .iter()
            .filter(|(_, v)| links && v.show && !v.address.is_empty() && !v.text.is_empty())
            .map(|(k, v)| {
                (
                    k.clone(),
                    crate::state::PageLink {
                        text: v.text.clone(),
                        address: v.address.clone(),
                    },
                )
            })
            .collect(),
    }
}

pub fn landing(event: &str, read_only: bool) -> Option<LandingPage> {
    use LandingPage::*;
    Some(match event {
        "signing_complete" => Completed,
        "cancel" if read_only => ViewedExit,
        "cancel" => FinishLater,
        "decline" => Decline,
        "access_code_failed" => AuthenticationFailure,
        _ => return None,
    })
}

#[test]
fn blank_company_uses_account() {
    let mut brand = Brand::new(time::OffsetDateTime::UNIX_EPOCH);
    brand.overrides_company = true;
    brand.company = "   ".into();
    assert_eq!(company(&brand, "Farm"), "Farm");
}

#[test]
fn each_landing_page() {
    for (event, read, name) in [
        ("cancel", false, "Finish Later"),
        ("cancel", true, "Viewed Exit"),
        ("signing_complete", false, "Signing Completed"),
        ("decline", false, "Decline"),
        ("access_code_failed", false, "Authentication Failure"),
    ] {
        assert_eq!(landing(event, read).unwrap().name(), name);
    }
    assert!(landing("exception", false).is_none());
}
