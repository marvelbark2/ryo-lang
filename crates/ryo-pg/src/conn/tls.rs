//! TLS: which certificates are trusted, and how the server is verified.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rustls::client::Resumption;
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::{self, PemObject};
use rustls::{CertificateError, ClientConfig, RootCertStore};

use super::error::{CertificateFault, ConnectError, TrustError, TrustSource};

/// The usual files of trusted certificates, in the order they are tried.
const SYSTEM_BUNDLES: &[&str] = &[
    // Debian, Ubuntu, Arch, Gentoo, Alpine, NixOS.
    "/etc/ssl/certs/ca-certificates.crt",
    // Fedora, RHEL and their family.
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    // openSUSE.
    "/etc/ssl/ca-bundle.pem",
    // macOS, Alpine, the BSDs.
    "/etc/ssl/cert.pem",
];

/// The file to trust, and where it was named.
struct Source {
    path: PathBuf,
    named_by: TrustSource,
}

/// Chooses the one file: `sslrootcert`, else `SSL_CERT_FILE` (unless it is
/// empty), else the first bundle that exists. A file that is named and cannot
/// be used is an error, never a reason to look further.
fn choose(
    parameter: Option<&Path>,
    variable: Option<OsString>,
    bundles: &[&'static str],
) -> Result<Source, TrustError> {
    if let Some(path) = parameter {
        return Ok(Source {
            path: path.to_owned(),
            named_by: TrustSource::Parameter,
        });
    }
    if let Some(path) = variable.filter(|path| !path.is_empty()) {
        return Ok(Source {
            path: path.into(),
            named_by: TrustSource::Variable,
        });
    }
    bundles
        .iter()
        .find(|path| Path::new(path).is_file())
        .map(|path| Source {
            path: path.into(),
            named_by: TrustSource::System(path),
        })
        .ok_or(TrustError::NoBundle)
}

/// Reads the trust anchors of `source`.
///
/// A certificate of a file the user named must be usable: a mistake there is
/// reported. A system bundle may hold a few that the verifier does not
/// accept; those are passed over, as long as one is left.
fn load(source: &Source) -> Result<RootCertStore, TrustError> {
    let named_by = source.named_by;
    let unreadable = |reason: String| TrustError::Unreadable {
        source: named_by,
        reason: reason.into(),
    };
    let mut roots = RootCertStore::empty();
    let certificates =
        CertificateDer::pem_file_iter(&source.path).map_err(|e| unreadable(pem_reason(&e)))?;
    for certificate in certificates {
        let certificate = certificate.map_err(|e| unreadable(pem_reason(&e)))?;
        match (roots.add(certificate), named_by) {
            (Ok(()), _) | (Err(_), TrustSource::System(_)) => {}
            (Err(error), _) => {
                return Err(unreadable(format!(
                    "one of its certificates cannot be an authority: {error}"
                )));
            }
        }
    }
    if roots.is_empty() {
        return Err(TrustError::Empty { source: named_by });
    }
    Ok(roots)
}

/// The reason, without the file's content (a file named by mistake may hold a
/// private key).
fn pem_reason(error: &pem::Error) -> String {
    match error {
        pem::Error::Io(error) => error.to_string(),
        _ => "it is not a well-formed PEM file".to_owned(),
    }
}

/// The TLS settings for every connection of a [`Connector`](super::Connector).
///
/// The crypto provider is given, not taken from the process: another part of
/// the program that installs a default changes nothing here. Resumption is
/// off: PostgreSQL issues no session tickets, and so every connection
/// verifies the certificate in full.
pub(super) fn client_config(parameter: Option<&Path>) -> Result<Arc<ClientConfig>, ConnectError> {
    let source = choose(parameter, std::env::var_os("SSL_CERT_FILE"), SYSTEM_BUNDLES)?;
    let roots = load(&source)?;
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| ConnectError::TlsSettings(e.to_string().into()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.resumption = Resumption::disabled();
    Ok(Arc::new(config))
}

/// Classifies a failed handshake.
pub(super) fn handshake_error(error: &io::Error) -> ConnectError {
    let tls = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>());
    let Some(rustls::Error::InvalidCertificate(certificate)) = tls else {
        return ConnectError::Handshake(error.to_string().into());
    };
    let fault = match certificate {
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
            CertificateFault::Expired
        }
        CertificateError::NotValidYet | CertificateError::NotValidYetContext { .. } => {
            CertificateFault::NotYetValid
        }
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            CertificateFault::WrongName
        }
        CertificateError::UnknownIssuer => CertificateFault::UnknownIssuer,
        _ => CertificateFault::Invalid,
    };
    ConnectError::Certificate {
        fault,
        detail: certificate.to_string().into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named_by(
        parameter: Option<&str>,
        variable: Option<&str>,
        bundles: &[&'static str],
    ) -> Result<(PathBuf, TrustSource), TrustError> {
        choose(
            parameter.map(Path::new),
            variable.map(OsString::from),
            bundles,
        )
        .map(|source| (source.path, source.named_by))
    }

    /// Every file of this list exists wherever the tests run.
    const MANIFEST: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");

    #[test]
    fn the_parameter_is_the_only_source_when_it_is_given() {
        let found = named_by(Some("missing.pem"), Some("other.pem"), &[MANIFEST]);
        let expected = (PathBuf::from("missing.pem"), TrustSource::Parameter);
        assert_eq!(found, Ok(expected));
    }

    #[test]
    fn the_variable_comes_before_the_system() {
        let found = named_by(None, Some("other.pem"), &[MANIFEST]);
        assert_eq!(
            found,
            Ok((PathBuf::from("other.pem"), TrustSource::Variable))
        );
        let found = named_by(None, Some(""), &[MANIFEST]);
        assert_eq!(
            found,
            Ok((PathBuf::from(MANIFEST), TrustSource::System(MANIFEST)))
        );
    }

    #[test]
    fn the_first_system_file_that_exists_is_taken() {
        const MISSING: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/no-such-file");
        let found = named_by(None, None, &[MISSING, MANIFEST]);
        assert_eq!(
            found,
            Ok((PathBuf::from(MANIFEST), TrustSource::System(MANIFEST)))
        );
        let none = named_by(None, None, &[MISSING]);
        assert_eq!(none, Err(TrustError::NoBundle));
        let text = TrustError::NoBundle.to_string();
        assert!(text.contains("sslrootcert") && text.contains("SSL_CERT_FILE"));
    }
}
