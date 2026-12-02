//! Explicit, SSM-managed entries in the system hosts file.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::IpAddr;
use std::path::Path;

use anyhow::{bail, Context, Result};

const MARKER: &str = "# ssm-managed-by-ssm";

/// Add or replace the marked hosts-file mapping for an alias.
pub fn add_entry(address: &str, alias: &str) -> Result<()> {
    add_entry_at(Path::new("/etc/hosts"), address, alias)
}

/// Remove the SSM-managed mapping for an alias, leaving all other lines intact.
pub fn remove_entry(alias: &str) -> Result<()> {
    remove_entry_at(Path::new("/etc/hosts"), alias)
}

fn add_entry_at(path: &Path, address: &str, alias: &str) -> Result<()> {
    let ip: IpAddr = address
        .parse()
        .with_context(|| format!("Host must be an IPv4 or IPv6 address: {address}"))?;
    validate_alias(alias)?;

    let path = fs::canonicalize(path).with_context(|| format!("resolving {}", path.display()))?;
    let original = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let mut kept: Vec<String> = Vec::new();
    for line in original.lines() {
        if line_has_alias(line, alias) {
            if line.contains(MARKER) {
                continue;
            }
            bail!("alias '{alias}' already exists in an unmanaged hosts-file entry");
        }
        kept.push(line.to_string());
    }
    kept.push(format!("{ip}\t{alias}\t{MARKER}"));
    let mut contents = kept.join("\n");
    contents.push('\n');
    replace_file(&path, &contents)
}

fn remove_entry_at(path: &Path, alias: &str) -> Result<()> {
    validate_alias(alias)?;
    let path = fs::canonicalize(path).with_context(|| format!("resolving {}", path.display()))?;
    let original = fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    let mut removed = false;
    let kept: Vec<&str> = original
        .lines()
        .filter(|line| {
            let managed = line.contains(MARKER) && line_has_alias(line, alias);
            removed |= managed;
            !managed
        })
        .collect();
    if !removed {
        bail!("no SSM-managed hosts-file entry found for '{alias}'");
    }
    let mut contents = kept.join("\n");
    if original.ends_with('\n') || !contents.is_empty() {
        contents.push('\n');
    }
    replace_file(&path, &contents)
}

fn line_has_alias(line: &str, alias: &str) -> bool {
    let fields = line.split('#').next().unwrap_or_default();
    fields.split_whitespace().skip(1).any(|name| name == alias)
}

fn validate_alias(alias: &str) -> Result<()> {
    if alias.is_empty() || alias.len() > 253 {
        bail!("session name must be a valid hostname alias (1–253 characters)");
    }
    let valid = alias.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label.as_bytes()[0].is_ascii_alphanumeric()
            && label.as_bytes()[label.len() - 1].is_ascii_alphanumeric()
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    });
    if !valid {
        bail!("session name '{alias}' is not a valid hostname alias");
    }
    Ok(())
}

fn replace_file(path: &Path, contents: &str) -> Result<()> {
    let metadata = fs::metadata(path).with_context(|| format!("checking {}", path.display()))?;
    let parent = path.parent().context("hosts file has no parent directory")?;
    let temp = parent.join(format!(".hosts.ssm.{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .with_context(|| format!("creating {}", temp.display()))?;
    let result = (|| -> Result<()> {
        file.set_permissions(metadata.permissions())
            .with_context(|| format!("setting permissions on {}", temp.display()))?;
        file.write_all(contents.as_bytes())
            .with_context(|| format!("writing {}", temp.display()))?;
        file.sync_all()
            .with_context(|| format!("syncing {}", temp.display()))?;
        fs::rename(&temp, path)
            .with_context(|| format!("replacing {}", path.display()))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn add_replaces_only_ssm_managed_entry_and_keeps_other_lines() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("hosts");
        fs::write(
            &path,
            "127.0.0.1 localhost\n10.0.0.1 prod-api # ssm-managed-by-ssm\n",
        )
        .unwrap();
        add_entry_at(&path, "10.0.0.2", "prod-api").unwrap();
        let text = fs::read_to_string(path).unwrap();
        assert!(text.starts_with("127.0.0.1 localhost\n"));
        assert_eq!(text.matches("prod-api").count(), 1);
        assert!(text.contains("10.0.0.2\tprod-api\t# ssm-managed-by-ssm"));
    }

    #[test]
    fn refuses_to_overwrite_unmanaged_alias() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("hosts");
        fs::write(&path, "10.0.0.1 prod-api\n").unwrap();
        assert!(add_entry_at(&path, "10.0.0.2", "prod-api").is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "10.0.0.1 prod-api\n");
    }

    #[test]
    fn remove_deletes_only_ssm_managed_alias() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("hosts");
        fs::write(
            &path,
            "127.0.0.1 localhost\n10.0.0.1 prod-api # ssm-managed-by-ssm\n",
        )
        .unwrap();
        remove_entry_at(&path, "prod-api").unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "127.0.0.1 localhost\n");
    }

    #[test]
    fn rejects_non_ip_addresses_and_invalid_aliases() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("hosts");
        fs::write(&path, "127.0.0.1 localhost\n").unwrap();
        assert!(add_entry_at(&path, "server.example.com", "server").is_err());
        assert!(add_entry_at(&path, "10.0.0.2", "prod api").is_err());
    }
}
