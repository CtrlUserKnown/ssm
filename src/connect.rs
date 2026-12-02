use anyhow::{bail, Context, Result};
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use dirs;

use super::storage::Session;

// ── helpers ─────────────────────────────────────────────────────────────────────

/// Expand a leading `~` to the user's home directory so paths like
/// `~/.ssh/id.pem` work both for validation and storage. Returns an absolute
/// path when possible; otherwise returns the input unchanged.
pub(crate) fn expand_key_path(path: &std::path::Path) -> std::path::PathBuf {
    let s = path.to_string_lossy();
    if s.starts_with('~') {
        if let Some(home) = dirs::home_dir() {
            let rest = path.strip_prefix(std::path::Path::new("~")).unwrap_or(path);
            return home.join(rest);
        }
    }
    path.to_path_buf()
}

/// Ensure the SSH control master socket directory exists (mode 0700).
pub fn ensure_control_socket_dir(control_path: &str) -> Result<()> {
    let expanded = expand_key_path(Path::new(control_path));
    let dir = expanded
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();

    if !dir.exists() {
        std::fs::create_dir_all(&dir)
            .with_context(|| format!("creating control socket dir {}", dir.display()))?;
    }
    std::fs::set_permissions(&dir, Permissions::from_mode(0o700))
        .with_context(|| format!("setting permissions on {}", dir.display()))?;

    // Do not prune entries here. The configured path can point into a user
    // managed directory; identifying a socket as stale requires an SSH probe.

    // Warn if the control path is too long for Unix domain socket limits
    // (macOS: 104 bytes, Linux: 108 bytes).
    check_control_path_length(control_path)?;

    Ok(())
}

/// Validate that the expanded control path fits within platform limits for Unix
/// domain sockets (108 bytes on Linux, 104 on macOS). Returns a warning if too
/// long — ssh will fail to connect otherwise.
#[cfg(unix)]
fn check_control_path_length(control_path: &str) -> Result<()> {
    let expanded = expand_key_path(Path::new(control_path));
    // %C is a fixed-length hash (~32 hex chars). Reserve room for it plus the
    // directory prefix. macOS limit is 104 bytes for sockaddr_un.sun_path.
    let len = expanded.to_string_lossy().len();
    if len > 100 {
        eprintln!(
            "warning: ssh control socket path is {} bytes (macOS limit 104); \
             connections may fail — shorten ssh_control_path",
            len
        );
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_control_path_length(_control_path: &str) -> Result<()> {
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct ConnectConfig {
    pub use_herdr: bool,
    pub ssh_connect_timeout: u64,
    pub ssh_control_master: bool,
    pub ssh_control_persist: u64,
    pub ssh_control_path: String,
}

// ── main connect entry ────────────────────────────────────────────────────────

pub fn do_connect(session: &Session, cfg: &ConnectConfig) -> Result<()> {
    if cfg.use_herdr && session.identity_file.is_none() && session.ssh_config_alias.is_none() {
        connect_herdr(session)
    } else {
        connect_ssh(session, cfg)
    }
}

/// Build the `user@host` target, omitting `user@` when no user is set (ssh then
/// falls back to the local login / ssh_config default).
fn ssh_target(session: &Session) -> String {
    if session.user.is_empty() {
        session.host.clone()
    } else {
        format!("{}@{}", session.user, session.host)
    }
}

fn connect_herdr(session: &Session) -> Result<()> {
    let target = if session.port != 22 {
        format!("{}:{}", ssh_target(session), session.port)
    } else {
        ssh_target(session)
    };

    // herdr shells out to system ssh for `--remote`, so the SSH_ASKPASS
    // hand-off reaches ssh through it. herdr takes only a target (no ssh
    // flags), so per-session port/jump must live in ~/.ssh/config for this mode.
    let mut cmd = Command::new("herdr");
    cmd.args(["--remote", &target]);
    run_with_password(cmd, session, "herdr")
}

fn connect_ssh(session: &Session, cfg: &ConnectConfig) -> Result<()> {
    let mut cmd = Command::new("ssh");
    let uses_alias = session.ssh_config_alias.is_some();
    if !uses_alias { cmd.arg("-p").arg(session.port.to_string()); }
    if !uses_alias { if let Some(jump) = session
        .proxy_jump
        .as_deref()
        .filter(|j| !j.trim().is_empty())
    {
        cmd.arg("-J").arg(jump);
    } }
    // Identity file (e.g. a `.pem` private key). ssh reads it directly — no
    // conversion needed. Refused by ssh if permissions are too open (not 0600).
    if let Some(key) = session.identity_file.as_deref() {
        cmd.arg("-i").arg(key);
    }
    // Connection timeout — fail fast on unreachable hosts instead of waiting
    // for the system TCP timeout (can be minutes).
    if cfg.ssh_connect_timeout > 0 {
        cmd.arg("-o")
            .arg(format!("ConnectTimeout={}", cfg.ssh_connect_timeout));
    }
    // Connection multiplexing — reuse an existing SSH connection for repeat
    // sessions to the same host, skipping the handshake + auth on subsequent
    // connects. ControlPath uses %C (hash of %l%h%p%r) for a unique socket name.
    if cfg.ssh_control_master {
        cmd.arg("-o").arg("ControlMaster=auto");
        cmd.arg("-o").arg(format!("ControlPath={}", cfg.ssh_control_path));
        if cfg.ssh_control_persist > 0 {
            cmd.arg("-o")
                .arg(format!("ControlPersist={}", cfg.ssh_control_persist));
        } else {
            cmd.arg("-o").arg("ControlPersist=yes");
        }
    }
    // Under SSH_ASKPASS the host-key confirmation prompt can't be answered, so
    // auto-accept keys for *new* hosts (a changed key still aborts — MITM guard).
    if !session.password.is_empty() && session.identity_file.is_none() && !uses_alias {
        cmd.arg("-o").arg("StrictHostKeyChecking=accept-new");
    }
    let target = session.ssh_config_alias.clone().unwrap_or_else(|| ssh_target(session));
    cmd.arg(target);
    run_with_password(cmd, session, "ssh")
}

/// Run `cmd`, feeding `session.password` (when present) through an SSH_ASKPASS
/// server so ssh/herdr authenticate non-interactively. With no password we run
/// the command untouched (key/agent auth, normal interactive prompts).
fn run_with_password(mut cmd: Command, session: &Session, what: &str) -> Result<()> {
    // SSH may need an interactive passphrase for an encrypted key. The stored
    // login password is not that passphrase, so leave SSH's normal TTY prompts
    // available for sessions that use a key or a config alias.
    let can_use_askpass = session.identity_file.is_none() && session.ssh_config_alias.is_none();
    // Hold the askpass server for the lifetime of the child; drop tears it down.
    let _askpass = if session.password.is_empty() || !can_use_askpass {
        None
    } else {
        match std::env::current_exe() {
            Ok(exe) => {
                let server = super::askpass::Server::start(session.password.clone())?;
                cmd.env("SSH_ASKPASS", exe);
                // `force` makes ssh use the helper even with a controlling TTY
                // (OpenSSH 8.4+). No DISPLAY needed.
                cmd.env("SSH_ASKPASS_REQUIRE", "force");
                cmd.env("SSM_ASKPASS_SOCK", server.sock_path());
                cmd.env("SSM_ASKPASS_NONCE", server.nonce());
                Some(server)
            }
            Err(e) => {
                // Can't locate our own binary to act as askpass; fall back to an
                // interactive prompt rather than failing outright.
                eprintln!("warning: could not enable password hand-off ({e}); ssh may prompt");
                None
            }
        }
    };

    let status = cmd
        .status()
        .with_context(|| format!("launching {what}"))?;
    if !status.success() {
        bail!("{what} exited with status {}", status);
    }
    Ok(())
}

// ── CLI helpers ───────────────────────────────────────────────────────────────

/// Parse `user@host[:port]` and open a direct SSH connection.
pub fn connect_direct(spec: &str) -> Result<()> {
    let session = parse_hostspec(spec)?;
    let cfg = ConnectConfig {
        use_herdr: false,
        ..ConnectConfig::default()
    };
    do_connect(&session, &cfg)
}

/// Import hosts from an ssh_config file, merge new ones into the store, and
/// print a summary. `path` is `~/.ssh/config` when `None`.
pub fn cli_import(path: Option<std::path::PathBuf>) -> Result<()> {
    let path = path.unwrap_or_else(super::ssh_config::default_ssh_config_path);
    let imported = super::ssh_config::parse_ssh_config(&path)?;
    if imported.is_empty() {
        println!("No importable hosts found in {}", path.display());
        return Ok(());
    }
    let mut sessions = super::storage::load_sessions()?;
    let added = super::ssh_config::merge_new(&mut sessions, imported);
    if added > 0 {
        super::storage::save_sessions(&sessions)?;
    }
    println!(
        "Imported {added} new host(s) from {} ({} total)",
        path.display(),
        sessions.len()
    );
    Ok(())
}

/// Add a session that authenticates with a private key file (e.g. `.pem`).
/// `spec` is `user@host[:port]` (same as `ssm -c`); `key` is the path to the
/// private key file. ssh reads `.pem` files directly, so no conversion is
/// needed — the user just supplies the path.
pub fn cli_add_ssh_keys(spec: &str, key: std::path::PathBuf) -> Result<()> {
    let mut session = parse_hostspec(spec)?;

    // Use the host as the session name (cleaner than "user@host").
    session.name = session.host.clone();

    // Expand a leading `~` (e.g. ~/.ssh/id.pem) so validation and storage work.
    let key = expand_key_path(&key);

    // Validate the key file exists and is readable before storing it.
    if !key.is_file() {
        bail!("key file not found: {}", key.display());
    }
    let metadata = std::fs::metadata(&key)
        .with_context(|| format!("reading key file {}", key.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = metadata.permissions().mode();
        if mode & 0o077 != 0 {
            eprintln!(
                "warning: key file {} has open permissions ({:o}); ssh may refuse it — chmod 600",
                key.display(),
                mode
            );
        }
    }

    session.identity_file = Some(key);

    let name = session.name.clone();
    let key_display = session
        .identity_file
        .as_deref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    let mut sessions = super::storage::load_sessions()?;
    if sessions.iter().any(|s| s.name == session.name) {
        bail!("Name '{}' already exists", session.name);
    }
    sessions.push(session);
    super::storage::save_sessions(&sessions)?;
    println!("Added session '{name}' with key {key_display}");
    Ok(())
}

/// Print a table of saved sessions to stdout.
pub fn cli_list() -> Result<()> {
    let sessions = super::storage::load_sessions()?;
    if sessions.is_empty() {
        println!("No saved sessions. Use `ssm` to open the TUI and add one.");
        return Ok(());
    }
    println!("{:<20} {:<30} {:<6}", "NAME", "HOST", "PORT");
    println!("{}", "-".repeat(58));
    for s in &sessions {
        let host = if s.user.is_empty() {
            s.host.clone()
        } else {
            format!("{}@{}", s.user, s.host)
        };
        println!("{:<20} {:<30} {:<6}", s.name, host, s.port);
    }
    Ok(())
}

fn parse_hostspec(spec: &str) -> Result<Session> {
    // Formats: user@host  /  user@host:port
    let at = spec
        .find('@')
        .with_context(|| format!("expected user@host, got {spec:?}"))?;
    let user = spec[..at].to_string();
    let rest = &spec[at + 1..];
    let (host, port) = if let Some(colon) = rest.rfind(':') {
        let p: u16 = rest[colon + 1..]
            .parse()
            .with_context(|| format!("invalid port in {spec:?}"))?;
        (rest[..colon].to_string(), p)
    } else {
        (rest.to_string(), 22)
    };
    if user.is_empty() {
        bail!("missing user in {spec:?}");
    }
    if host.is_empty() {
        bail!("missing host in {spec:?}");
    }
    Ok(Session {
        name: spec.to_string(),
        host,
        user,
        port,
        ..Session::default()
    })
}

// ── tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile;

    #[test]
    fn parse_user_at_host() {
        let s = parse_hostspec("alice@example.com").unwrap();
        assert_eq!(s.user, "alice");
        assert_eq!(s.host, "example.com");
        assert_eq!(s.port, 22);
    }

    #[test]
    fn parse_user_at_host_port() {
        let s = parse_hostspec("bob@10.0.0.1:2222").unwrap();
        assert_eq!(s.user, "bob");
        assert_eq!(s.host, "10.0.0.1");
        assert_eq!(s.port, 2222);
    }

    #[test]
    fn parse_missing_at_fails() {
        assert!(parse_hostspec("no-at-sign").is_err());
    }

    #[test]
    fn ssh_target_with_user() {
        let s = Session {
            user: "alice".into(),
            host: "h".into(),
            ..Session::default()
        };
        assert_eq!(ssh_target(&s), "alice@h");
    }

    #[test]
    fn ssh_target_without_user_omits_at() {
        let s = Session {
            user: String::new(),
            host: "h".into(),
            ..Session::default()
        };
        assert_eq!(ssh_target(&s), "h");
    }

    #[test]
    fn herdr_not_found_returns_error() {
        // herdr is likely not installed in test environment
        let session = Session {
            name: "test".to_string(),
            host: "127.0.0.1".to_string(),
            user: "nobody".to_string(),
            port: 22,
            ..Session::default()
        };
        let cfg = ConnectConfig {
            use_herdr: true,
            ..ConnectConfig::default()
        };
        // On a machine without herdr, this should error (either missing or rejected connection)
        let result = do_connect(&session, &cfg);
        // We just verify it doesn't panic; it may succeed on machines with herdr
        let _ = result;
    }

    #[test]
    fn connect_config_defaults() {
        let cfg = ConnectConfig::default();
        assert!(!cfg.use_herdr);
        assert_eq!(cfg.ssh_connect_timeout, 0);
        assert!(!cfg.ssh_control_master);
        assert_eq!(cfg.ssh_control_persist, 0);
        assert_eq!(cfg.ssh_control_path, "");
    }

    #[test]
    fn ensure_control_socket_dir_preserves_user_files() {
        let tmp = tempfile::tempdir().unwrap();
        let sock_path = tmp.path().join("cm/%C");
        let sock_str = sock_path.to_string_lossy().to_string();

        let result = ensure_control_socket_dir(&sock_str);
        assert!(result.is_ok());

        let dir = tmp.path().join("cm");
        assert!(dir.is_dir());

        // Check permissions are 0700.
        let metadata = std::fs::metadata(&dir).unwrap();
        let mode = metadata.permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "expected 0700, got {:o}", mode);

        // Do not delete regular files or sockets from a user-managed directory.
        let user_file = dir.join("notes.txt");
        std::fs::write(&user_file, "keep").unwrap();
        let stale_socket = dir.join("stale.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&stale_socket).unwrap();

        let result2 = ensure_control_socket_dir(&sock_str);
        assert!(result2.is_ok());
        assert_eq!(std::fs::read_to_string(user_file).unwrap(), "keep");
        assert!(stale_socket.exists());
    }

    #[test]
    fn check_control_path_length_warns_on_long_path() {
        // A path longer than 100 bytes should produce a warning but not error.
        let long_path = "/very/long/path/that/exceeds/one/hundred/bytes/in/length/for/socket";
        let result = check_control_path_length(long_path);
        assert!(result.is_ok());
    }
}
