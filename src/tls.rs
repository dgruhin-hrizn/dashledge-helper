//! The helper's own certificate authority and server certificate.
//!
//! The CA is made once, at the first start or pairing, and never leaves this machine except as
//! its public certificate, which the user pastes into Dashledge's connection. The server
//! certificate is made again at every start, for the machine's current names and addresses.
use rcgen::{
    BasicConstraints, CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa,
    Issuer, KeyPair, KeyUsagePurpose,
};
use sha2::{Digest, Sha256};
use std::io;
use std::net::IpAddr;
use std::path::Path;

pub struct Material {
    pub ca_pem: String,
    pub cert_pem: String,
    pub key_pem: String,
    /// SHA-256 of the CA certificate, as colon-separated hex.
    pub fingerprint: String,
}

fn err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

fn year_now() -> i32 {
    1970 + (crate::now_ms() / 1000 / 31_556_952) as i32
}

/// How long a server certificate lasts. macOS refuses a TLS server certificate valid for
/// more than 825 days, even one from a private CA, so Dashledge on a Mac couldn't connect
/// to a longer one. The helper makes a new one at every start.
pub const SERVER_DAYS: i64 = 800;

/// From a day back, for a clock a little behind, to `SERVER_DAYS` ahead.
fn server_validity(now_ms: u64) -> (time::OffsetDateTime, time::OffsetDateTime) {
    let now = time::OffsetDateTime::from_unix_timestamp((now_ms / 1000) as i64)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    (
        now - time::Duration::days(1),
        now + time::Duration::days(SERVER_DAYS),
    )
}

fn ca_params() -> CertificateParams {
    let mut params = CertificateParams::default();
    let mut name = DistinguishedName::new();
    name.push(DnType::CommonName, "Dashledge Host Helper CA");
    name.push(DnType::OrganizationName, "Dashledge Host Helper");
    params.distinguished_name = name;
    // It signs only this machine's server certificates, so no CA below it.
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let year = year_now();
    params.not_before = rcgen::date_time_ymd(year - 1, 1, 1);
    params.not_after = rcgen::date_time_ymd(year + 20, 1, 1);
    params
}

/// Loads the CA from `dir`, or makes it.
pub fn ensure_ca(dir: &Path) -> io::Result<(String, KeyPair)> {
    let (cert, key) = (dir.join("ca.pem"), dir.join("ca.key"));
    if let (Ok(pem), Ok(key_pem)) = (
        std::fs::read_to_string(&cert),
        std::fs::read_to_string(&key),
    ) {
        return Ok((pem, KeyPair::from_pem(&key_pem).map_err(err)?));
    }
    crate::paths::ensure_private_dir(dir)?;
    let key_pair = KeyPair::generate().map_err(err)?;
    let pem = ca_params().self_signed(&key_pair).map_err(err)?.pem();
    crate::paths::write_private(&key, key_pair.serialize_pem().as_bytes())?;
    crate::paths::write_private(&cert, pem.as_bytes())?;
    Ok((pem, key_pair))
}

/// The names and addresses a server certificate covers.
pub fn subject_names(
    host_name: Option<&str>,
    extra: &[String],
    addresses: &[IpAddr],
) -> Vec<String> {
    let mut names = vec!["localhost".to_string()];
    if let Some(host) = host_name
        .map(|h| h.trim_end_matches('.'))
        .filter(|h| !h.is_empty())
    {
        names.push(host.to_string());
        if !host.contains('.') {
            names.push(format!("{host}.local"));
        }
    }
    names.extend(extra.iter().cloned());
    names.extend(addresses.iter().map(|a| a.to_string()));
    names.extend(["127.0.0.1".to_string(), "::1".to_string()]);
    let mut seen = std::collections::HashSet::new();
    names.retain(|n| seen.insert(n.to_ascii_lowercase()));
    names
}

/// Loads or makes the CA, then makes a server certificate for `names`.
pub fn ensure(dir: &Path, names: Vec<String>) -> io::Result<Material> {
    let (ca_pem, ca_key) = ensure_ca(dir)?;
    let issuer = Issuer::new(ca_params(), ca_key);
    let mut params = CertificateParams::new(names).map_err(err)?;
    params
        .distinguished_name
        .push(DnType::CommonName, "Dashledge Host Helper");
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    (params.not_before, params.not_after) = server_validity(crate::now_ms());
    let key = KeyPair::generate().map_err(err)?;
    let cert = params.signed_by(&key, &issuer).map_err(err)?;
    let fingerprint = fingerprint(&ca_pem)?;
    Ok(Material {
        ca_pem,
        cert_pem: cert.pem(),
        key_pem: key.serialize_pem(),
        fingerprint,
    })
}

pub fn pem_to_der(pem: &str) -> io::Result<Vec<u8>> {
    use base64::Engine;
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).collect();
    base64::engine::general_purpose::STANDARD
        .decode(body.trim())
        .map_err(err)
}

pub fn fingerprint(ca_pem: &str) -> io::Result<String> {
    let digest = Sha256::digest(pem_to_der(ca_pem)?);
    Ok(digest
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ca_is_made_once_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let first = ensure(dir.path(), subject_names(Some("nas"), &[], &[])).unwrap();
        let second = ensure(dir.path(), subject_names(Some("nas"), &[], &[])).unwrap();
        assert_eq!(first.ca_pem, second.ca_pem);
        assert_eq!(first.fingerprint, second.fingerprint);
        assert_ne!(
            first.key_pem, second.key_pem,
            "each start has a fresh server key"
        );
        assert_eq!(first.fingerprint.len(), 32 * 3 - 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.path().join("ca.key"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "the CA key is readable only by its owner");
        }
    }

    #[test]
    fn a_server_certificate_lasts_less_than_macos_allows() {
        let (from, to) = server_validity(1_796_000_000_000);
        let days = (to - from).whole_days();
        assert!(days <= 825, "{days} days: macOS refuses more than 825");
        assert!(
            days >= 400,
            "{days} days: long enough for a machine that rarely restarts"
        );
        assert!(
            from.unix_timestamp() < 1_796_000_000,
            "valid from before now"
        );
    }

    #[test]
    fn names_cover_the_host_and_its_addresses() {
        let names = subject_names(
            Some("nas"),
            &["nas.example".into()],
            &["192.168.1.8".parse().unwrap()],
        );
        for n in [
            "localhost",
            "nas",
            "nas.local",
            "nas.example",
            "192.168.1.8",
            "127.0.0.1",
            "::1",
        ] {
            assert!(names.contains(&n.to_string()), "{n}");
        }
        assert_eq!(
            subject_names(Some("nas.lan"), &[], &[])
                .iter()
                .filter(|n| n.ends_with(".local"))
                .count(),
            0
        );
    }
}
