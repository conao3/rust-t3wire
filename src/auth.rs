//! Bearer tokens: explicit ones, and the cached read-only one of a local server.

use crate::error::{Error, Result};
use crate::input;
use crate::server::{Endpoint, env_path};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

const T3_TIMEOUT: Duration = Duration::from_secs(30);

/// What a command does on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// Shows that a command only reads. `TokenCache` needs one, and `Access::Write` never gives one.
#[derive(Debug, Clone, Copy)]
pub struct ReadOnly(());

impl Access {
    pub fn read_only(self) -> Option<ReadOnly> {
        match self {
            Self::Read => Some(ReadOnly(())),
            Self::Write => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty() && text.bytes().all(|b| b.is_ascii_graphic()))
            .then(|| Self(text.to_string()))
    }

    pub fn header(&self) -> String {
        format!("Bearer {}", self.0)
    }
}

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(..)")
    }
}

/// The token given by `--token` or `T3_TOKEN`. A literal `--token` is refused, because other
/// users can read it from the process list.
pub fn explicit_token(flag: Option<&str>) -> Result<Option<Token>> {
    if let Some(value) = flag {
        let text = input::load_file("--token", value)?.ok_or_else(|| {
            Error::usage("--token accepts only file://<path> or file:///dev/stdin")
        })?;
        return Token::parse(&text)
            .map(Some)
            .ok_or_else(|| Error::usage("--token: the file does not contain a token"));
    }
    match std::env::var("T3_TOKEN") {
        Ok(text) if !text.trim().is_empty() => Token::parse(&text)
            .map(Some)
            .ok_or_else(|| Error::usage("T3_TOKEN does not contain a token")),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(Error::usage("T3_TOKEN does not contain a token"))
        }
        _ => Ok(None),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CachedToken {
    token: String,
}

/// The read-only token of one local server, kept in `$XDG_STATE_HOME/t3wire/tokens`.
pub struct TokenCache {
    base_dir: PathBuf,
    path: PathBuf,
    /// Names the sessions of this cache entry only, so that other servers keep theirs.
    label: String,
}

impl TokenCache {
    pub fn new(_: ReadOnly, base_dir: &Path, endpoint: &Endpoint) -> Result<Self> {
        let state = env_path("XDG_STATE_HOME")
            .filter(|path| path.is_absolute())
            .or_else(|| env_path("HOME").map(|home| home.join(".local/state")))
            .ok_or_else(|| Error::internal("neither XDG_STATE_HOME nor HOME is set"))?;
        // Spellings of one directory, such as a symbolic link, share one entry.
        let directory = std::fs::canonicalize(base_dir)
            .or_else(|_| std::path::absolute(base_dir))
            .map_err(|e| Error::usage(format!("--base-dir {}: {e}", base_dir.display())))?;
        let mut hash = Sha256::new();
        hash.update(directory.as_os_str().as_encoded_bytes());
        hash.update(endpoint.display());
        let name: String = hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Self {
            base_dir: base_dir.to_path_buf(),
            path: state.join("t3wire/tokens").join(format!("{name}.json")),
            label: format!("t3wire-read-{}", &name[..12]),
        })
    }

    /// Returns the cached token, or issues one. `rejected` is a token the server refused; a cached
    /// token that differs from it was issued by another process in the meantime and is used.
    pub async fn token(&self, rejected: Option<&Token>) -> Result<Token> {
        if let Some(token) = self.read(rejected)? {
            return Ok(token);
        }
        let _lock = self.lock().await?;
        if let Some(token) = self.read(rejected)? {
            return Ok(token);
        }
        self.revoke_old_sessions().await?;
        let text = self
            .t3(
                "issue",
                &[
                    "--ttl",
                    "30d",
                    "--label",
                    &self.label,
                    "--scope",
                    "orchestration:read",
                    "--token-only",
                ],
            )
            .await?;
        let token = Token::parse(&text)
            .ok_or_else(|| Error::target("t3 auth session issue did not print a token"))?;
        self.write(&token)?;
        Ok(token)
    }

    fn failed(&self, action: &str, error: std::io::Error) -> Error {
        Error::internal(format!(
            "cannot {action} the token cache {}: {error}",
            self.path.display()
        ))
    }

    fn read(&self, rejected: Option<&Token>) -> Result<Option<Token>> {
        let text = match std::fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Ok(None),
            Err(e) => return Err(self.failed("read", e)),
        };
        Ok(serde_json::from_str::<CachedToken>(&text)
            .ok()
            .and_then(|cached| Token::parse(&cached.token))
            .filter(|token| Some(token) != rejected))
    }

    fn write(&self, token: &Token) -> Result<()> {
        let temporary = self
            .path
            .with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        let text = serde_json::to_string(&CachedToken {
            token: token.0.clone(),
        })
        .expect("a JSON value");
        let result = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)
            .and_then(|mut file| file.write_all(text.as_bytes()))
            .and_then(|()| std::fs::rename(&temporary, &self.path));
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result.map_err(|e| self.failed("write", e))
    }

    /// Serializes issuing between processes, which would otherwise revoke each other's sessions.
    async fn lock(&self) -> Result<File> {
        let directory = self.path.parent().expect("the cache directory");
        let open = || {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory)?;
            std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700))?;
            OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(self.path.with_extension("lock"))
        };
        let file = open().map_err(|e| self.failed("create", e))?;
        loop {
            // SAFETY: `file` owns the descriptor for the whole call.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(file);
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::WouldBlock {
                return Err(self.failed("lock", error));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn revoke_old_sessions(&self) -> Result<()> {
        let text = self.t3("list", &["--json"]).await?;
        let sessions: Vec<Value> = serde_json::from_str(&text)
            .map_err(|e| Error::target(format!("cannot understand t3 auth session list: {e}")))?;
        for session in sessions {
            if session["client"]["label"] == self.label.as_str()
                && let Some(id) = session["sessionId"].as_str()
            {
                self.t3("revoke", &[id]).await?;
            }
        }
        Ok(())
    }

    /// Runs `t3 auth session <action> --base-dir <dir> ...` and returns its standard output.
    async fn t3(&self, action: &str, args: &[&str]) -> Result<String> {
        let name = format!("auth session {action}");
        let mut command = tokio::process::Command::new("t3");
        command
            .args(["auth", "session", action, "--base-dir"])
            .arg(&self.base_dir)
            .args(args)
            .stdin(Stdio::null())
            .kill_on_drop(true);
        #[cfg(target_os = "linux")]
        end_with_parent(&mut command);
        let output = tokio::time::timeout(T3_TIMEOUT, command.output())
            .await
            .map_err(|_| Error::target(format!("t3 {name} did not finish")))?
            .map_err(|e| Error::target(format!("cannot run t3 {name}: {e}")))?;
        if !output.status.success() {
            return Err(Error::target(format!(
                "t3 {name} failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        String::from_utf8(output.stdout)
            .map_err(|_| Error::target(format!("t3 {name} printed invalid text")))
    }
}

/// Kills the child when this process dies without running destructors. The signal follows the
/// thread that spawns the child, which is the main thread of the current-thread runtime.
#[cfg(target_os = "linux")]
fn end_with_parent(command: &mut tokio::process::Command) {
    // SAFETY: the closure runs between fork and exec, and calls only async-signal-safe functions.
    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // The parent may have died before the call above.
            if libc::getppid() == 1 {
                libc::_exit(1);
            }
            Ok(())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reading_commands_can_reach_the_token_cache() {
        assert!(Access::Read.read_only().is_some());
        assert!(Access::Write.read_only().is_none());
    }
}
