use std::{
    collections::HashMap,
    fs::File,
    io::{BufReader, ErrorKind},
    path::{Path, PathBuf},
    sync::Arc,
};

use rustls::{
    ServerConfig,
    crypto::aws_lc_rs,
    pki_types::{CertificateDer, PrivateKeyDer},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
    version::{TLS12, TLS13},
};
use tokio::net::TcpStream;
use tokio_rustls::{TlsAcceptor, server::TlsStream};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TlsFilePair {
    pub cert: PathBuf,
    pub key: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TlsMinVersion {
    Tls12,
    Tls13,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TlsOptions {
    pub default: TlsFilePair,
    pub hosts: HashMap<String, TlsFilePair>,
    pub min_version: TlsMinVersion,
    pub alpn: Vec<String>,
    pub reject_sni_host_mismatch: bool,
}

#[derive(Clone)]
pub struct ConfiguredTls {
    acceptor: TlsAcceptor,
    reject_sni_host_mismatch: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TlsHandshakeMeta {
    pub sni: Option<String>,
    pub alpn: Option<String>,
}

impl ConfiguredTls {
    pub fn from_options(options: &TlsOptions) -> Result<Self, String> {
        let default_key = load_certified_key(&options.default)?;
        let mut exact = HashMap::new();
        let mut wildcard = Vec::new();

        for (raw_host, pair) in &options.hosts {
            let normalized = crate::routes::normalize_declared_host(raw_host)
                .map_err(|err| format!("invalid tls.hosts entry '{}': {err}", raw_host))?;
            let certified = load_certified_key(pair)?;
            if normalized.starts_with("*.") {
                wildcard.push((normalized, certified));
            } else if exact.insert(normalized.clone(), certified).is_some() {
                return Err(format!(
                    "duplicate normalized tls.hosts entry '{}'",
                    normalized
                ));
            }
        }

        wildcard.sort_by(|(left, _), (right, _)| {
            wildcard_suffix_len(right).cmp(&wildcard_suffix_len(left))
        });

        let versions: &[&rustls::SupportedProtocolVersion] = match options.min_version {
            TlsMinVersion::Tls12 => &[&TLS13, &TLS12],
            TlsMinVersion::Tls13 => &[&TLS13],
        };

        let resolver = Arc::new(SniCertResolver {
            default: default_key,
            exact,
            wildcard,
        });

        let mut server_config = ServerConfig::builder_with_protocol_versions(versions)
            .with_no_client_auth()
            .with_cert_resolver(resolver);
        server_config.alpn_protocols = options
            .alpn
            .iter()
            .map(|proto| proto.as_bytes().to_vec())
            .collect();

        Ok(Self {
            acceptor: TlsAcceptor::from(Arc::new(server_config)),
            reject_sni_host_mismatch: options.reject_sni_host_mismatch,
        })
    }

    pub fn acceptor(&self) -> TlsAcceptor {
        self.acceptor.clone()
    }

    pub fn reject_sni_host_mismatch(&self) -> bool {
        self.reject_sni_host_mismatch
    }
}

pub async fn accept_with_meta(
    acceptor: &TlsAcceptor,
    stream: TcpStream,
) -> Result<(TlsStream<TcpStream>, TlsHandshakeMeta), std::io::Error> {
    let tls_stream = acceptor.accept(stream).await?;
    let (_, conn) = tls_stream.get_ref();
    let sni = conn.server_name().and_then(normalize_sni_name);
    let alpn = conn
        .alpn_protocol()
        .and_then(|proto| std::str::from_utf8(proto).ok())
        .map(|proto| proto.to_string());
    Ok((tls_stream, TlsHandshakeMeta { sni, alpn }))
}

#[derive(Debug)]
struct SniCertResolver {
    default: Arc<CertifiedKey>,
    exact: HashMap<String, Arc<CertifiedKey>>,
    wildcard: Vec<(String, Arc<CertifiedKey>)>,
}

impl ResolvesServerCert for SniCertResolver {
    fn resolve(&self, client_hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let selected = client_hello
            .server_name()
            .and_then(|name| select_sni_mapping(name, &self.exact, &self.wildcard).cloned());
        Some(selected.unwrap_or_else(|| self.default.clone()))
    }
}

fn load_certified_key(pair: &TlsFilePair) -> Result<Arc<CertifiedKey>, String> {
    let cert_chain = load_cert_chain(&pair.cert)?;
    let private_key = load_private_key(&pair.key)?;
    let provider = aws_lc_rs::default_provider();
    let certified = CertifiedKey::from_der(cert_chain, private_key, &provider)
        .map_err(|err| format!("failed to load TLS keypair: {err}"))?;
    Ok(Arc::new(certified))
}

fn load_cert_chain(path: &Path) -> Result<Vec<CertificateDer<'static>>, String> {
    let file = File::open(path).map_err(|err| format_io_error(path, err))?;
    let mut reader = BufReader::new(file);
    let certs = rustls_pemfile::certs(&mut reader)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| {
            format!(
                "failed to parse certificate PEM '{}': {err}",
                path.display()
            )
        })?;
    if certs.is_empty() {
        return Err(format!(
            "failed to parse certificate PEM '{}': no certificates found",
            path.display()
        ));
    }
    Ok(certs)
}

fn load_private_key(path: &Path) -> Result<PrivateKeyDer<'static>, String> {
    let file = File::open(path).map_err(|err| format_io_error(path, err))?;
    let mut reader = BufReader::new(file);
    rustls_pemfile::private_key(&mut reader)
        .map_err(|err| {
            format!(
                "failed to parse private key PEM '{}': {err}",
                path.display()
            )
        })?
        .ok_or_else(|| {
            format!(
                "failed to parse private key PEM '{}': no private key found",
                path.display()
            )
        })
}

fn format_io_error(path: &Path, err: std::io::Error) -> String {
    if err.kind() == ErrorKind::NotFound {
        format!("TLS file not found: {}", path.display())
    } else {
        format!("failed to read TLS file '{}': {err}", path.display())
    }
}

fn normalize_sni_name(raw: &str) -> Option<String> {
    crate::routes::normalize_declared_host(raw)
        .ok()
        .filter(|host| !host.starts_with("*."))
}

fn wildcard_suffix_len(pattern: &str) -> usize {
    pattern.strip_prefix("*.").map(str::len).unwrap_or(0)
}

fn wildcard_match_len(pattern: &str, host: &str) -> Option<usize> {
    let suffix = pattern.strip_prefix("*.")?;
    let want = format!(".{suffix}");
    if host.ends_with(&want) {
        let prefix = &host[..host.len() - want.len()];
        if !prefix.is_empty() {
            return Some(suffix.len());
        }
    }
    None
}

fn select_sni_mapping<'a, T>(
    server_name: &str,
    exact: &'a HashMap<String, T>,
    wildcard: &'a [(String, T)],
) -> Option<&'a T> {
    let normalized = normalize_sni_name(server_name)?;
    if let Some(exact_match) = exact.get(&normalized) {
        return Some(exact_match);
    }

    wildcard
        .iter()
        .filter_map(|(pattern, value)| {
            wildcard_match_len(pattern, &normalized).map(|len| (len, value))
        })
        .max_by_key(|(len, _)| *len)
        .map(|(_, value)| value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_sni_mapping_prefers_exact_match() {
        let exact = HashMap::from([("api.example.com".to_string(), "exact")]);
        let wildcard = vec![("*.example.com".to_string(), "wildcard")];

        let picked = select_sni_mapping("api.example.com", &exact, &wildcard);

        assert_eq!(picked, Some(&"exact"));
    }

    #[test]
    fn select_sni_mapping_prefers_longest_wildcard() {
        let exact = HashMap::<String, &str>::new();
        let wildcard = vec![
            ("*.example.com".to_string(), "shallow"),
            ("*.service.example.com".to_string(), "deep"),
        ];

        let picked = select_sni_mapping("api.service.example.com", &exact, &wildcard);

        assert_eq!(picked, Some(&"deep"));
    }

    #[test]
    fn select_sni_mapping_ignores_invalid_names() {
        let exact = HashMap::from([("api.example.com".to_string(), "exact")]);
        let wildcard = vec![("*.example.com".to_string(), "wildcard")];

        let picked = select_sni_mapping("https://api.example.com", &exact, &wildcard);

        assert!(picked.is_none());
    }
}
