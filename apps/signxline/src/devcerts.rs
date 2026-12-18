//! `signxline dev certs` (spec §8.2): a throwaway CA and a TLS certificate
//! signed by it, for local testing only, with ECDSA P-256 keys.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, bail};
use rcgen::{
    BasicConstraints, CertificateParams, CidrSubnet, DistinguishedName, DnType,
    ExtendedKeyUsagePurpose, GeneralSubtree, IsCa, Issuer, KeyPair, KeyUsagePurpose,
    NameConstraints, SanType,
};
use signxline_core::Secret;
use time::{Duration, OffsetDateTime};

/// The names the certificate is for when none is given.
pub const DEFAULT_NAMES: [&str; 2] = ["localhost", "127.0.0.1"];

/// The four files `dev certs` writes into its `--out` folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevCertFiles {
    /// `ca.crt`: the CA certificate clients trust.
    pub ca_cert: PathBuf,
    /// `ca.key`: the CA's private key (mode 0600 on Unix).
    pub ca_key: PathBuf,
    /// `tls.crt`: the server certificate, for `server.tls.cert_file`.
    pub cert: PathBuf,
    /// `tls.key`: its private key (mode 0600 on Unix), for
    /// `server.tls.key_file`.
    pub key: PathBuf,
}

impl DevCertFiles {
    /// The files' paths in `dir`.
    pub fn in_dir(dir: &Path) -> DevCertFiles {
        DevCertFiles {
            ca_cert: dir.join("ca.crt"),
            ca_key: dir.join("ca.key"),
            cert: dir.join("tls.crt"),
            key: dir.join("tls.key"),
        }
    }

    fn all(&self) -> [&Path; 4] {
        [&self.ca_cert, &self.ca_key, &self.cert, &self.key]
    }
}

/// The PEM texts of a new CA and server certificate; the keys hidden from
/// `Debug`.
struct Generated {
    ca_cert: String,
    ca_key: Secret,
    cert: String,
    key: Secret,
}

/// Makes a CA and a server certificate for `names` (the
/// [`DEFAULT_NAMES`] when empty) and writes them into `out`, which is
/// created when missing. Without `force` it refuses, writing nothing, when
/// any of the four files exists; with it, it replaces them. The key files
/// get mode 0600 on Unix. A name is used as given: an IP address becomes
/// an IP SAN, anything else a DNS SAN; an empty one is refused.
pub fn write_dev_certs(out: &Path, names: &[String], force: bool) -> anyhow::Result<DevCertFiles> {
    let names: Vec<String> = if names.is_empty() {
        DEFAULT_NAMES.iter().map(|n| (*n).to_owned()).collect()
    } else {
        names.to_vec()
    };
    if names.iter().any(String::is_empty) {
        bail!("a --name is empty; give a host name or an IP address");
    }
    if let Some(name) = names.iter().find(|n| n.contains('*')) {
        bail!(
            "the --name {name:?} is a wildcard, which the CA's name constraints cannot \
             permit; give each host name on its own"
        );
    }
    let files = DevCertFiles::in_dir(out);
    if !force {
        for path in files.all() {
            // `symlink_metadata`, so that a dangling link counts as there.
            if fs::symlink_metadata(path).is_ok() {
                bail!(
                    "{} exists; nothing was written. Pass --force to replace the files",
                    path.display()
                );
            }
        }
    }
    let generated = generate(&names)?;
    fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;
    let dir = fs::canonicalize(out).unwrap_or_else(|_| out.to_path_buf());
    let files = DevCertFiles::in_dir(&dir);
    write_file(&files.ca_key, generated.ca_key.expose(), true, force)?;
    write_file(&files.ca_cert, &generated.ca_cert, false, force)?;
    write_file(&files.key, generated.key.expose(), true, force)?;
    write_file(&files.cert, &generated.cert, false, force)?;
    Ok(files)
}

/// A CA, valid from a day ago for 10 years, and a server certificate it
/// signs for `names`, valid from a day ago for 1 year. The day before now
/// allows for clocks that are behind.
fn generate(names: &[String]) -> anyhow::Result<Generated> {
    let now = OffsetDateTime::now_utc();
    let not_before = now - Duration::days(1);

    let ca_key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|e| anyhow!("cannot make the CA key: {e}"))?;
    let mut ca = CertificateParams::default();
    // The CA signs server certificates only, and only for `names`: path
    // length 0, and name constraints on both kinds of name ([`constraints`]),
    // so its key cannot make a certificate a client trusts for another host.
    ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    ca.name_constraints = Some(constraints(names));
    ca.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    ca.distinguished_name = common_name("signxline dev CA");
    ca.not_before = not_before;
    ca.not_after = now + Duration::days(3650);
    let ca_cert = ca
        .self_signed(&ca_key)
        .map_err(|e| anyhow!("cannot make the CA certificate: {e}"))?;
    let ca_key_pem = Secret(ca_key.serialize_pem());
    let issuer = Issuer::new(ca, ca_key);

    let key = KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|e| anyhow!("cannot make the TLS key: {e}"))?;
    let mut leaf = CertificateParams::default();
    leaf.is_ca = IsCa::ExplicitNoCa;
    leaf.distinguished_name = common_name("signxline dev server");
    leaf.subject_alt_names = names
        .iter()
        .map(|n| subject_alt_name(n))
        .collect::<anyhow::Result<_>>()?;
    leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf.not_before = not_before;
    leaf.not_after = now + Duration::days(365);
    let cert = leaf
        .signed_by(&key, &issuer)
        .map_err(|e| anyhow!("cannot make the TLS certificate: {e}"))?;

    Ok(Generated {
        ca_cert: ca_cert.pem(),
        ca_key: ca_key_pem,
        cert: cert.pem(),
        key: Secret(key.serialize_pem()),
    })
}

fn common_name(name: &str) -> DistinguishedName {
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, name);
    dn
}

/// Name constraints that permit exactly `names`. A permitted list limits
/// only names of its own kind (RFC 5280 §4.2.1.10), so a kind that `names`
/// lacks is closed too: no IP address is given → every IPv4 and IPv6
/// address is excluded; no DNS name is given → only `invalid` (RFC 6761,
/// which no real host has) is permitted.
fn constraints(names: &[String]) -> NameConstraints {
    let mut permitted_subtrees: Vec<GeneralSubtree> = names.iter().map(|n| permitted(n)).collect();
    let mut excluded_subtrees = Vec::new();
    let is_ip = |n: &String| n.parse::<IpAddr>().is_ok();
    if !names.iter().any(is_ip) {
        excluded_subtrees.push(GeneralSubtree::IpAddress(CidrSubnet::V4([0; 4], [0; 4])));
        excluded_subtrees.push(GeneralSubtree::IpAddress(CidrSubnet::V6([0; 16], [0; 16])));
    }
    if names.iter().all(is_ip) {
        permitted_subtrees.push(GeneralSubtree::DnsName("invalid".to_owned()));
    }
    NameConstraints {
        permitted_subtrees,
        excluded_subtrees,
    }
}

/// The name constraint that permits exactly `name`: one address, or one
/// DNS name (with the names under it, as RFC 5280 §4.2.1.10 defines).
fn permitted(name: &str) -> GeneralSubtree {
    match name.parse::<IpAddr>() {
        Ok(ip @ IpAddr::V4(_)) => GeneralSubtree::IpAddress(CidrSubnet::from_addr_prefix(ip, 32)),
        Ok(ip @ IpAddr::V6(_)) => GeneralSubtree::IpAddress(CidrSubnet::from_addr_prefix(ip, 128)),
        Err(_) => GeneralSubtree::DnsName(name.to_owned()),
    }
}

/// An IP SAN for an address, a DNS SAN for anything else.
fn subject_alt_name(name: &str) -> anyhow::Result<SanType> {
    if let Ok(ip) = name.parse::<IpAddr>() {
        return Ok(SanType::IpAddress(ip));
    }
    Ok(SanType::DnsName(name.to_owned().try_into().map_err(
        |_| anyhow!("the name {name:?} is not usable as a DNS name (ASCII only)"),
    )?))
}

/// Writes `contents` to a new file at `path`; with `force`, an existing one
/// is removed first. A key file gets mode 0600 on Unix from its creation.
fn write_file(path: &Path, contents: &str, key: bool, force: bool) -> anyhow::Result<()> {
    if force {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(anyhow!("cannot replace {}: {e}", path.display())),
        }
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if key {
            options.mode(0o600);
        }
    }
    #[cfg(not(unix))]
    let _ = key;
    let mut file = options
        .open(path)
        .map_err(|e| anyhow!("cannot create {}: {e}", path.display()))?;
    file.write_all(contents.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| anyhow!("cannot write {}: {e}", path.display()))
}

/// What `dev certs` prints after writing `files` for `names`: the paths,
/// the `server.tls` settings and how to trust the CA in each runtime.
/// It holds no key.
pub fn instructions(files: &DevCertFiles, names: &[String]) -> String {
    let names = if names.is_empty() {
        DEFAULT_NAMES.join(", ")
    } else {
        names.join(", ")
    };
    let ca = files.ca_cert.display();
    let mut text = String::new();
    let _ = writeln!(
        text,
        "Wrote a throwaway CA and a TLS certificate for: {names}\n\
         \x20 CA certificate:  {ca}\n\
         \x20 CA key:          {}  (keep it private: it signs certificates your clients will trust)\n\
         \x20 TLS certificate: {}\n\
         \x20 TLS key:         {}\n\
         \n\
         Serve with them (signxline configuration):\n\
         \x20 server:\n\
         \x20   tls:\n\
         \x20     cert_file: {}\n\
         \x20     key_file: {}\n\
         \n\
         Trust the CA in your client, for local testing only:\n\
         \x20 Node:   NODE_EXTRA_CA_CERTS={ca}\n\
         \x20 Python: append {ca} to certifi's cacert.pem (\"python -m certifi\" prints its path):\n\
         \x20           cat {ca} >> \"$(python -m certifi)\"\n\
         \x20         The Python SDK ignores REQUESTS_CA_BUNDLE and SSL_CERT_FILE.\n\
         \x20 Java:   keytool -importcert -storetype PKCS12 -keystore truststore.p12 -alias signxline-dev -file {ca}\n\
         \x20         then run java with -Djavax.net.ssl.trustStore=truststore.p12 \
         -Djavax.net.ssl.trustStorePassword=<the password you chose>\n\
         \x20 .NET and other tools: add {ca} to the system store, on Debian or Ubuntu with\n\
         \x20           sudo cp {ca} /usr/local/share/ca-certificates/signxline-dev.crt && sudo update-ca-certificates\n\
         \x20         or with the platform's equivalent.",
        files.ca_key.display(),
        files.cert.display(),
        files.key.display(),
        files.cert.display(),
        files.key.display(),
    );
    text
}
