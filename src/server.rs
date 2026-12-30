//! Which server to talk to, and what it supports.

use crate::error::{Error, Result};
use crate::policy::model::Recovery;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::time::Duration;
use url::Url;

pub const PROTOCOL: u64 = 2;
const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

/// An error together with what the reconnect loop does about it.
#[derive(Debug)]
pub struct Failure {
    pub error: Error,
    pub recovery: Recovery,
}

impl Failure {
    pub fn permanent(error: Error) -> Self {
        Self {
            error,
            recovery: Recovery::Permanent,
        }
    }

    pub fn retry(error: Error) -> Self {
        Self {
            error,
            recovery: Recovery::Retry,
        }
    }
}

/// A server origin. `local` marks one found through the runtime file of this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub origin: Url,
    pub local: bool,
}

impl Endpoint {
    /// The origin without a trailing slash, as T3 Code writes it.
    pub fn display(&self) -> &str {
        self.origin.as_str().trim_end_matches('/')
    }

    pub fn socket_url(&self) -> Url {
        let mut url = self
            .origin
            .join(&format!("/ws?orchestrationProtocol={PROTOCOL}"))
            .expect("a path joins an origin");
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).expect("a web scheme");
        url
    }

    pub fn is_loopback(&self) -> bool {
        match self.origin.host() {
            Some(url::Host::Domain(name)) => name == "localhost",
            Some(url::Host::Ipv4(address)) => address.is_loopback(),
            Some(url::Host::Ipv6(address)) => address.is_loopback(),
            None => false,
        }
    }

    /// Whether a token sent here crosses a network without encryption.
    pub fn exposes_token(&self) -> bool {
        self.origin.scheme() == "http" && !self.is_loopback()
    }
}

pub fn parse_server_url(text: &str) -> Result<Url> {
    let mut url = Url::parse(text)
        .map_err(|e| Error::usage(format!("the server URL cannot be parsed: {e}")))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Error::usage(
            "the server URL must not contain a user name or password; use --token file://...",
        ));
    }
    let scheme = match url.scheme() {
        "http" | "ws" => "http",
        "https" | "wss" => "https",
        // In `user:password@host` the user name parses as the scheme, so it is not repeated here.
        _ => {
            return Err(Error::usage(
                "the server URL must start with http://, https://, ws:// or wss://",
            ));
        }
    };
    if !url.path().trim_matches('/').is_empty() || url.query().is_some() || url.fragment().is_some()
    {
        return Err(Error::usage(
            "the server URL must be an origin such as http://127.0.0.1:3774",
        ));
    }
    // `Url` refuses to move between special and other schemes, but all four are special.
    url.set_scheme(scheme)
        .map_err(|()| Error::usage("the server URL has no usable scheme"))?;
    url.set_path("/");
    Ok(url)
}

#[derive(Deserialize)]
struct RuntimeState {
    pid: i32,
    origin: String,
}

/// Reads the origin of the running server from `<base-dir>/userdata/server-runtime.json`.
pub fn local_endpoint(base_dir: &Path) -> Result<Endpoint> {
    let path = base_dir.join("userdata/server-runtime.json");
    let text = std::fs::read_to_string(&path).map_err(|e| {
        Error::target(format!(
            "no running T3 Code server: cannot read {}: {e}",
            path.display()
        ))
    })?;
    let state: RuntimeState = serde_json::from_str(&text)
        .map_err(|e| Error::target(format!("cannot understand {}: {e}", path.display())))?;
    if !is_alive(state.pid) {
        return Err(Error::target(format!(
            "the T3 Code server of {} is not running (process {})",
            path.display(),
            state.pid
        )));
    }
    let origin = parse_server_url(&state.origin)
        .map_err(|e| Error::target(format!("{}: {e}", path.display())))?;
    Ok(Endpoint {
        origin,
        local: true,
    })
}

fn is_alive(pid: i32) -> bool {
    // SAFETY: signal 0 only checks that the process exists. Zero and negative ids name groups.
    pid > 0
        && (unsafe { libc::kill(pid, 0) } == 0
            || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
}

pub fn base_dir(flag: Option<PathBuf>) -> Result<PathBuf> {
    let dir = flag
        .or_else(|| env_path("T3CODE_HOME"))
        .or_else(|| env_path("HOME").map(|home| home.join(".t3")))
        .ok_or_else(|| Error::usage("set --base-dir, because HOME is not set"))?;
    std::path::absolute(&dir)
        .map_err(|e| Error::usage(format!("--base-dir {}: {e}", dir.display())))
}

pub fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// The parts of `/.well-known/t3/environment` that this client reads.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Descriptor {
    #[serde(default)]
    pub server_version: Option<String>,
    #[serde(default)]
    orchestration_protocol_version: Option<u64>,
    #[serde(default)]
    pub capabilities: Capabilities,
}

/// Unknown and missing capabilities count as unsupported.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    #[serde(default)]
    pub shell_thread_families: bool,
    #[serde(default)]
    pub shell_older_settled: bool,
}

pub fn http_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_TIMEOUT)
        .user_agent(concat!("t3wire/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| Error::internal(format!("cannot create the HTTP client: {e}")))
}

pub async fn describe(
    client: &reqwest::Client,
    endpoint: &Endpoint,
) -> std::result::Result<Descriptor, Failure> {
    let url = endpoint
        .origin
        .join("/.well-known/t3/environment")
        .expect("a path joins an origin");
    let response = client.get(url).send().await.map_err(|e| {
        Failure::retry(Error::target(format!(
            "cannot reach {}: {}",
            endpoint.display(),
            root_cause(&e)
        )))
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(http_failure(
            status.as_u16(),
            &format!("{} is not a T3 Code server", endpoint.display()),
        ));
    }
    let body = response.bytes().await.map_err(|e| {
        Failure::retry(Error::target(format!(
            "the answer of {} broke off: {}",
            endpoint.display(),
            root_cause(&e)
        )))
    })?;
    let descriptor: Descriptor = serde_json::from_slice(&body).map_err(|e| {
        Failure::permanent(Error::target(format!(
            "{} is not a T3 Code server: {e}",
            endpoint.display()
        )))
    })?;
    match descriptor.orchestration_protocol_version {
        Some(PROTOCOL) => Ok(descriptor),
        version => Err(Failure::permanent(Error::target(format!(
            "{} speaks orchestration protocol {}, but this client needs {PROTOCOL}",
            endpoint.display(),
            version.map_or("unknown".to_string(), |version| version.to_string())
        )))),
    }
}

/// Classifies a status for which reissuing a token is not an option.
pub fn http_failure(status: u16, message: &str) -> Failure {
    Failure {
        error: Error::http(status, format!("{message} (HTTP {status})")),
        recovery: crate::policy::model::classify_http(status, false, false),
    }
}

pub fn root_cause(error: &dyn std::error::Error) -> String {
    let mut cause = error;
    while let Some(next) = cause.source() {
        cause = next;
    }
    cause.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_urls_become_http_origins() {
        for (text, origin, socket) in [
            (
                "http://127.0.0.1:3774",
                "http://127.0.0.1:3774",
                "ws://127.0.0.1:3774/ws?orchestrationProtocol=2",
            ),
            (
                "wss://t3.example:8443/",
                "https://t3.example:8443",
                "wss://t3.example:8443/ws?orchestrationProtocol=2",
            ),
            (
                "ws://[::1]:3774",
                "http://[::1]:3774",
                "ws://[::1]:3774/ws?orchestrationProtocol=2",
            ),
        ] {
            let endpoint = Endpoint {
                origin: parse_server_url(text).unwrap(),
                local: false,
            };
            assert_eq!(endpoint.display(), origin);
            assert_eq!(endpoint.socket_url().as_str(), socket);
        }
    }

    #[test]
    fn server_urls_with_credentials_or_paths_are_rejected_without_echoing_them() {
        for text in [
            "http://user:secret@127.0.0.1:3774",
            "http://secret@127.0.0.1:3774",
            "ftp://127.0.0.1",
            "http://127.0.0.1/path",
            "http://127.0.0.1/?token=secret",
            "127.0.0.1:3774",
            "secret:password@127.0.0.1:3774",
            "secret:password@t3.example",
        ] {
            let error = parse_server_url(text).unwrap_err();
            assert_eq!(error.exit_code(), 252, "{text}");
            assert!(!error.to_string().contains("secret"), "{error}");
        }
    }

    #[test]
    fn only_plain_connections_to_other_hosts_expose_the_token() {
        for (text, exposed) in [
            ("http://t3.example", true),
            ("ws://192.0.2.1:3774", true),
            ("https://t3.example", false),
            ("wss://t3.example", false),
            ("http://localhost:3774", false),
            ("ws://127.0.0.1:3774", false),
            ("http://[::1]:3774", false),
        ] {
            let endpoint = Endpoint {
                origin: parse_server_url(text).unwrap(),
                local: false,
            };
            assert_eq!(endpoint.exposes_token(), exposed, "{text}");
        }
    }

    #[test]
    fn process_checks_reject_group_ids() {
        assert!(is_alive(std::process::id() as i32));
        assert!(!is_alive(0));
        assert!(!is_alive(-1));
    }
}
