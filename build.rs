fn main() {
    // CI supplies the public release tag. Local builds normalize Cargo's
    // required three-part package version to the public major.minor format.
    let version = std::env::var("SSM_VERSION")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap_or_default());
    let version = public_version(&version);
    println!("cargo:rustc-env=SSM_VERSION={version}");
    let update_pubkey = std::env::var("SSM_UPDATE_PUBKEY").unwrap_or_default();
    println!("cargo:rustc-env=SSM_UPDATE_PUBKEY={update_pubkey}");
    println!("cargo:rerun-if-env-changed=SSM_UPDATE_PUBKEY");

    // Target triple (e.g. x86_64-unknown-linux-gnu) — matches the release asset
    // name, so the self-updater knows exactly which tarball to fetch.
    if let Ok(target) = std::env::var("TARGET") {
        println!("cargo:rustc-env=SSM_TARGET={target}");
    }

    println!("cargo:rerun-if-env-changed=SSM_VERSION");
}

fn public_version(version: &str) -> String {
    let version = version.trim().trim_start_matches('v');
    let (core, suffix) = version
        .split_once("-beta.")
        .map(|(core, n)| (core, Some(n)))
        .unwrap_or((version, None));
    let components: Vec<_> = core.split('.').collect();
    let (Some(major), Some(minor)) = (components.first(), components.get(1)) else {
        return version.to_string();
    };
    if components.len() < 2 || components.len() > 3 {
        return version.to_string();
    }
    let valid_number = |part: &str| {
        !part.is_empty()
            && part.bytes().all(|b| b.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
    };
    if !valid_number(major)
        || !valid_number(minor)
        || components.get(2).is_some_and(|patch| !valid_number(patch))
        || suffix.is_some_and(|n| !valid_number(n))
    {
        return version.to_string();
    }
    match suffix {
        Some(n) => format!("{major}.{minor}-beta.{n}"),
        None => format!("{major}.{minor}"),
    }
}
