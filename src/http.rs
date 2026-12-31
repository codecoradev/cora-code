//! How cora makes HTTP clients, so that all of them trust the same certificates
//! (#927).

/// A client builder that trusts the bundled Mozilla roots, the certificate store
/// of the system (or `SSL_CERT_FILE` / `SSL_CERT_DIR`, both through a feature of
/// reqwest) and every certificate in the file `REQUESTS_CA_BUNDLE`, which Python
/// and other tools use for company proxies.
pub fn builder() -> reqwest::ClientBuilder {
    let mut builder = reqwest::Client::builder();
    if let Ok(path) = std::env::var("REQUESTS_CA_BUNDLE")
        && !path.is_empty()
    {
        match certificates(&path) {
            Ok(certs) => {
                for cert in certs {
                    builder = builder.add_root_certificate(cert);
                }
            }
            Err(e) => tracing::warn!("cannot use REQUESTS_CA_BUNDLE {path}: {e}"),
        }
    }
    builder
}

fn certificates(path: &str) -> anyhow::Result<Vec<reqwest::Certificate>> {
    Ok(reqwest::Certificate::from_pem_bundle(&std::fs::read(
        path,
    )?)?)
}

/// The error with its causes. reqwest itself only says that sending failed.
pub fn explain(error: &reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut cause = std::error::Error::source(error);
    while let Some(e) = cause {
        let e_text = e.to_string();
        if !text.contains(&e_text) {
            text.push_str(": ");
            text.push_str(&e_text);
        }
        cause = e.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_certificate_of_a_bundle_is_read() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let cert = "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n";
        std::fs::write(file.path(), cert.repeat(3)).unwrap();
        assert_eq!(
            certificates(file.path().to_str().unwrap()).unwrap().len(),
            3
        );
        assert!(certificates("/nonexistent/ca.pem").is_err());
    }

    #[tokio::test]
    async fn an_error_is_explained_with_its_cause() {
        // Nothing listens on the port of a listener that is gone.
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let client = builder().no_proxy().build().unwrap();
        let sent = client.get(format!("http://127.0.0.1:{port}/")).send().await;
        let e = sent.unwrap_err();
        assert!(explain(&e).len() > e.to_string().len(), "{}", explain(&e));
    }
}
