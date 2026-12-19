//! **The install's CA** (design, "Building it"): made once by the harness,
//! kept beside the other secrets, and trusted only inside agents' sandboxes,
//! through the variables step 3 sets. The system store is never changed.
//!
//! The proxy is handed the CA's key at start and makes a leaf certificate
//! for each connection host on demand, kept in memory only.

use crate::protocol::Secret;
use anyhow::{Context as _, Result};
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa,
    KeyPair, KeyUsagePurpose, SanType,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::ServerConfig;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use time::OffsetDateTime;

/// How long the CA is good for. Step 3's harness makes a new one before it
/// ends, and agents' bundles are rebuilt from it.
const CA_YEARS: i64 = 5;
/// A leaf lives a week, and is made again after a day.
const LEAF_DAYS: i64 = 7;
const LEAF_KEPT: Duration = Duration::from_secs(24 * 3600);
/// A bound on the leaves kept, against a turn that names many hosts.
const LEAVES_KEPT: usize = 1024;

pub(crate) fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// The install's CA, loaded from what the harness handed over.
pub struct Ca {
    cert: Certificate,
    key: KeyPair,
    leaves: Mutex<HashMap<String, (Instant, Arc<ServerConfig>)>>,
}

impl Ca {
    /// **A new CA for an install**: its certificate and its private key, as
    /// PEM. The harness keeps both; only the certificate goes in a sandbox.
    pub fn generate() -> Result<(String, Secret)> {
        Self::generate_for(365 * CA_YEARS)
    }

    /// [`Ca::generate`], good for `days` from now.
    pub fn generate_for(days: i64) -> Result<(String, Secret)> {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        params
            .distinguished_name
            .push(DnType::CommonName, "vilago connections CA");
        let now = OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::hours(1);
        params.not_after = now + time::Duration::days(days);
        let key = KeyPair::generate().context("generating the CA's key")?;
        let cert = params.self_signed(&key).context("signing the CA")?;
        Ok((cert.pem(), Secret::new(key.serialize_pem())))
    }

    /// **When `cert_pem` stops being good**, in Unix seconds: the harness
    /// makes a new CA before then.
    pub fn not_after(cert_pem: &str) -> Result<i64> {
        let params = CertificateParams::from_ca_cert_pem(cert_pem)
            .context("the CA's certificate is not a PEM certificate")?;
        Ok(params.not_after.unix_timestamp())
    }

    pub fn load(cert_pem: &str, key_pem: &Secret) -> Result<Ca> {
        let key = KeyPair::from_pem(key_pem.expose()).context("the CA's key is not a PEM key")?;
        let params = CertificateParams::from_ca_cert_pem(cert_pem)
            .context("the CA's certificate is not a PEM certificate")?;
        // rcgen signs leaves with a `Certificate`; one made again from the
        // same name and key issues the same chain the sandbox trusts.
        let cert = params.self_signed(&key).context("loading the CA")?;
        Ok(Ca {
            cert,
            key,
            leaves: Mutex::new(HashMap::new()),
        })
    }

    /// The TLS config that presents a certificate for `host`, made on first
    /// use and kept for a day.
    pub(crate) fn server_config(&self, host: &str) -> Result<Arc<ServerConfig>> {
        {
            let leaves = self.leaves.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((made, cfg)) = leaves.get(host) {
                if made.elapsed() < LEAF_KEPT {
                    return Ok(cfg.clone());
                }
            }
        }
        let cfg = Arc::new(self.leaf(host)?);
        let mut leaves = self.leaves.lock().unwrap_or_else(|e| e.into_inner());
        if leaves.len() >= LEAVES_KEPT {
            leaves.clear();
        }
        leaves.insert(host.to_string(), (Instant::now(), cfg.clone()));
        Ok(cfg)
    }

    fn leaf(&self, host: &str) -> Result<ServerConfig> {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.subject_alt_names = vec![match host.parse::<std::net::IpAddr>() {
            Ok(ip) => SanType::IpAddress(ip),
            Err(_) => SanType::DnsName(host.to_string().try_into()?),
        }];
        params.distinguished_name.push(DnType::CommonName, host);
        params.is_ca = IsCa::ExplicitNoCa;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        let now = OffsetDateTime::now_utc();
        params.not_before = now - time::Duration::hours(1);
        params.not_after = now + time::Duration::days(LEAF_DAYS);
        let key = KeyPair::generate()?;
        let cert = params.signed_by(&key, &self.cert, &self.key)?;
        let der: CertificateDer<'static> = cert.der().clone();
        let mut cfg = ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![der],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )?;
        // **HTTP/1.1 only, for now** (design, step 2). MEASURED: every client
        // that prefers HTTP/2 (curl, Go, gh, Node) fell back to it.
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(cfg)
    }
}
