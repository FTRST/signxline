//! The address guard (Plan 1.7 spec §7.7).

use std::net::IpAddr;

use signxline_connect::guard::{MAX_URL_BYTES, UrlError, allowed, check_url};

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

/// For each refused range: its first and last address, and the nearest
/// allowed neighbour on each side where there is one.
#[test]
fn ranges_have_exact_edges() {
    let cases: &[(&str, &[&str], &[&str])] = &[
        ("0.0.0.0/8", &["0.0.0.0", "0.255.255.255"], &["1.0.0.0"]),
        (
            "10.0.0.0/8",
            &["10.0.0.0", "10.255.255.255"],
            &["9.255.255.255", "11.0.0.0"],
        ),
        (
            "100.64.0.0/10",
            &["100.64.0.0", "100.127.255.255"],
            &["100.63.255.255", "100.128.0.0"],
        ),
        (
            "127.0.0.0/8",
            &["127.0.0.0", "127.255.255.255"],
            &["126.255.255.255", "128.0.0.0"],
        ),
        (
            "169.254.0.0/16",
            &["169.254.0.0", "169.254.169.254", "169.254.255.255"],
            &["169.253.255.255", "169.255.0.0"],
        ),
        (
            "172.16.0.0/12",
            &["172.16.0.0", "172.31.255.255"],
            &["172.15.255.255", "172.32.0.0"],
        ),
        (
            "192.0.0.0/24",
            &["192.0.0.0", "192.0.0.255"],
            &["191.255.255.255", "192.0.1.0"],
        ),
        (
            "192.0.2.0/24",
            &["192.0.2.0", "192.0.2.255"],
            &["192.0.1.255", "192.0.3.0"],
        ),
        (
            "192.88.99.0/24",
            &["192.88.99.0", "192.88.99.255"],
            &["192.88.98.255", "192.88.100.0"],
        ),
        (
            "192.168.0.0/16",
            &["192.168.0.0", "192.168.255.255"],
            &["192.167.255.255", "192.169.0.0"],
        ),
        (
            "198.18.0.0/15",
            &["198.18.0.0", "198.19.255.255"],
            &["198.17.255.255", "198.20.0.0"],
        ),
        (
            "198.51.100.0/24",
            &["198.51.100.0", "198.51.100.255"],
            &["198.51.99.255", "198.51.101.0"],
        ),
        (
            "203.0.113.0/24",
            &["203.0.113.0", "203.0.113.255"],
            &["203.0.112.255", "203.0.114.0"],
        ),
        (
            "224.0.0.0/3",
            &[
                "224.0.0.0",
                "239.255.255.255",
                "240.0.0.0",
                "255.255.255.255",
            ],
            &["223.255.255.255"],
        ),
        // IPv6: only 2000::/3, less four ranges.
        (
            "below 2000::/3",
            &[
                "::",
                "::1",
                "::7f00:1",
                "64:ff9b::a00:1",
                "64:ff9b:1::1",
                "100::1",
                "1fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            ],
            &["2000::"],
        ),
        (
            "above 2000::/3",
            &[
                "4000::", "5f00::1", "fc00::1", "fdff::1", "fe80::1", "fec0::1", "ff02::1",
            ],
            &["3fff:1000::"],
        ),
        (
            "2001::/23",
            &["2001::", "2001:1ff:ffff:ffff:ffff:ffff:ffff:ffff"],
            &["2000:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "2001:200::"],
        ),
        (
            "2001:db8::/32",
            &["2001:db8::", "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff"],
            &["2001:db7:ffff:ffff:ffff:ffff:ffff:ffff", "2001:db9::"],
        ),
        (
            "2002::/16",
            &[
                "2002::",
                "2002:7f00:1::",
                "2002:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            ],
            &["2001:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "2003::"],
        ),
        (
            "3fff::/20",
            &["3fff::", "3fff:fff:ffff:ffff:ffff:ffff:ffff:ffff"],
            &["3ffe:ffff:ffff:ffff:ffff:ffff:ffff:ffff", "3fff:1000::"],
        ),
        // IPv4 written as IPv6 is refused whatever it holds.
        ("::ffff:0:0/96", &["::ffff:10.0.0.1", "::ffff:8.8.8.8"], &[]),
    ];
    for (range, refused, fine) in cases {
        for a in *refused {
            assert!(!allowed(ip(a)), "{range}: {a} is let through");
        }
        for a in *fine {
            assert!(allowed(ip(a)), "{range}: {a} is refused");
        }
    }
}

#[test]
fn public_addresses_are_allowed() {
    for a in [
        "8.8.8.8",
        "93.184.215.14",
        "2606:4700:4700::1111",
        "2a00:1450:4001:80b::200e",
    ] {
        assert!(allowed(ip(a)), "{a}");
    }
}

#[test]
fn public_urls_pass() {
    for url in [
        "https://hooks.example.com/docusign?token=abc",
        "https://hooks.example.com:8443/",
        "https://8.8.8.8/",
        "https://[2606:4700:4700::1111]/",
    ] {
        assert_eq!(check_url(url, false).unwrap().as_str(), url);
    }
}

#[test]
fn private_hosts_are_refused_however_they_are_written() {
    for url in [
        "https://127.0.0.1/",
        "https://127.0.0.1./",
        "https://127.1/",
        "https://2130706433/",
        "https://0x7f000001/",
        "https://0177.0.0.1/",
        "https://%31%32%37.0.0.1/",
        "https://\u{ff11}\u{ff12}\u{ff17}.0.0.1/",
        "https://169.254.169.254/latest/meta-data/",
        "https://[::]/",
        "https://[::1]/",
        "https://[::ffff:10.0.0.1]/",
        "https://[::ffff:a00:1]/",
    ] {
        assert_eq!(
            check_url(url, false),
            Err(UrlError::PrivateAddress),
            "{url}"
        );
        assert!(check_url(url, true).is_ok(), "{url} with private targets");
    }
}

#[test]
fn only_https_unless_private_targets_are_allowed() {
    assert_eq!(
        check_url("http://hooks.example.com/", false),
        Err(UrlError::Scheme)
    );
    assert!(check_url("http://hooks.example.com/", true).is_ok());
    for url in [
        "ftp://hooks.example.com/",
        "file:///etc/passwd",
        "mailto:a@example.com",
    ] {
        for private in [false, true] {
            assert_eq!(check_url(url, private), Err(UrlError::Scheme), "{url}");
        }
    }
}

#[test]
fn malformed_urls_are_refused() {
    for url in [
        "",
        "hooks.example.com",
        "/hook",
        "https://",
        "https://[::1/",
    ] {
        assert_eq!(check_url(url, true), Err(UrlError::Malformed), "{url:?}");
    }
    for url in [
        "https://ann@hooks.example.com/",
        "https://ann:pw@hooks.example.com/",
        "https://:pw@hooks.example.com/",
    ] {
        assert_eq!(check_url(url, true), Err(UrlError::UserInfo), "{url}");
    }
}

#[test]
fn a_url_has_at_most_4096_bytes() {
    let base = "https://hooks.example.com/";
    let longest = format!("{base}{}", "a".repeat(MAX_URL_BYTES - base.len()));
    assert_eq!(longest.len(), 4096);
    assert!(check_url(&longest, false).is_ok());
    assert_eq!(
        check_url(&format!("{longest}a"), false),
        Err(UrlError::TooLong)
    );
}

#[test]
fn errors_do_not_repeat_the_url() {
    for url in [
        "http://hooks.example.com/?token=marker",
        "https://marker:marker@example.com/",
        "https://10.0.0.1/marker",
    ] {
        let e = check_url(url, false).unwrap_err();
        assert!(!format!("{e} {e:?}").contains("marker"));
    }
}
