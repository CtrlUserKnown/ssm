use assert_cmd::Command;
use predicates::str as pstr;
use std::os::unix::fs::PermissionsExt;
use tempfile::tempdir;

#[test]
fn version_flag() {
    Command::cargo_bin("ssm")
        .unwrap()
        .arg("--version")
        .assert()
        .success()
        .stdout(pstr::contains("ssm"));
}

#[test]
fn help_flag() {
    Command::cargo_bin("ssm")
        .unwrap()
        .arg("--help")
        .assert()
        .success();
}

#[test]
fn ssm_list_empty() {
    let tmp = tempdir().unwrap();
    Command::cargo_bin("ssm")
        .unwrap()
        .env("DOTS_SSM_DIR", tmp.path())
        .arg("--list")
        .assert()
        .success()
        .stdout(pstr::contains("No saved sessions"));
}

#[test]
fn ssh_keys_adds_session_with_pem_path() {
    let tmp = tempdir().unwrap();
    let pem = tmp.path().join("id.pem");
    std::fs::write(&pem, "-----BEGIN RSA PRIVATE KEY-----\nfakestuff\n-----END RSA PRIVATE KEY-----\n").unwrap();
    // 0600 so ssh won't reject it.
    std::fs::set_permissions(&pem, std::fs::Permissions::from_mode(0o600)).unwrap();

    Command::cargo_bin("ssm")
        .unwrap()
        .env("DOTS_SSM_DIR", tmp.path())
        .arg("ssh-keys")
        .arg("ec2-user@ec2.example.com")
        .arg("--key")
        .arg(&pem)
        .assert()
        .success()
        .stdout(pstr::contains("Added session"))
        .stdout(pstr::contains(pem.to_string_lossy().as_ref()));

    // The session should now appear in the list.
    Command::cargo_bin("ssm")
        .unwrap()
        .env("DOTS_SSM_DIR", tmp.path())
        .arg("--list")
        .assert()
        .success()
        .stdout(pstr::contains("ec2.example.com"));
}

#[test]
fn ssh_keys_rejects_missing_key_file() {
    let tmp = tempdir().unwrap();
    Command::cargo_bin("ssm")
        .unwrap()
        .env("DOTS_SSM_DIR", tmp.path())
        .arg("ssh-keys")
        .arg("ec2-user@ec2.example.com")
        .arg("--key")
        .arg("/nonexistent/key.pem")
        .assert()
        .failure()
        .stderr(pstr::contains("key file not found"));
}

#[test]
fn ssh_keys_expands_tilde_in_key_path() {
    let tmp = tempdir().unwrap();
    let home = std::env::var("HOME").expect("HOME must be set");
    let pem_dir = format!("{}/.ssh_test_keys_integration", home);
    let pem = format!("{}/id.pem", pem_dir);
    std::fs::create_dir_all(&pem_dir).unwrap();
    std::fs::write(&pem, "-----BEGIN RSA PRIVATE KEY-----\nfakestuff\n-----END RSA PRIVATE KEY-----\n").unwrap();
    std::fs::set_permissions(std::path::Path::new(&pem), std::fs::Permissions::from_mode(0o600)).unwrap();

    // Use ~ in the path — should be expanded to $HOME.
    Command::cargo_bin("ssm")
        .unwrap()
        .env("DOTS_SSM_DIR", tmp.path())
        .env("HOME", &home)
        .arg("ssh-keys")
        .arg("ec2-user@ec2.example.com")
        .arg("--key")
        .arg("~/.ssh_test_keys_integration/id.pem")
        .assert()
        .success()
        .stdout(pstr::contains("Added session"));

    // Clean up.
    let _ = std::fs::remove_dir_all(&pem_dir);
}
