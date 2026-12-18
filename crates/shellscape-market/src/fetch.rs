//! Downloading: https and http through ureq (system certificates, proxy
//! from the environment), `file://` URLs and plain paths from disk.

use std::io::Read;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::{Error, err};

/// Read `url`, refusing more than `limit` bytes.
pub fn fetch(url: &str, limit: u64) -> Result<Vec<u8>, Error> {
    if url.starts_with("https://") || url.starts_with("http://") {
        return http(url, limit);
    }
    let path = url.strip_prefix("file://").unwrap_or(url);
    let file = std::fs::File::open(path).map_err(|e| err(format!("读取 {path} 失败：{e}")))?;
    let mut out = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut out)
        .map_err(|e| err(format!("读取 {path} 失败：{e}")))?;
    if out.len() as u64 > limit {
        return Err(err(format!("{path} 太大了")));
    }
    Ok(out)
}

// ring has no post-quantum key exchange (hence the deprecation), but
// unlike aws-lc-rs it builds without cmake/nasm on Windows, like russh.
#[allow(deprecated)]
fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::PlatformVerifier)
            .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .build();
        ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(Duration::from_secs(60)))
            .user_agent(concat!("Shellscape/", env!("CARGO_PKG_VERSION")))
            .build()
            .new_agent()
    })
}

fn http(url: &str, limit: u64) -> Result<Vec<u8>, Error> {
    let response = agent().get(url).call().map_err(|e| match e {
        ureq::Error::StatusCode(404) => err(format!("找不到 {url}（404）")),
        ureq::Error::StatusCode(code) => err(format!("下载 {url} 失败：服务器返回 {code}")),
        e => err(format!("连不上市场：{e}")),
    })?;
    response
        .into_body()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| err(format!("下载 {url} 失败：{e}")))
}
