//! Filename rules for files whose contents must never reach an agent.

const EXACT: &[&str] = &[
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".pgpass",
    ".htpasswd",
    "credentials",
    "credentials.json",
    "service-account.json",
    "secrets.json",
    "secrets.yaml",
    "secrets.yml",
    "secrets.toml",
    "id_rsa",
    "id_dsa",
    "id_ecdsa",
    "id_ed25519",
];

const EXTENSIONS: &[&str] = &["pem", "key", "p12", "pfx", "jks", "keystore", "kdbx"];

pub fn is_secret(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    name.starts_with(".env")
        || EXACT.contains(&name.as_str())
        || name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| EXTENSIONS.contains(&ext))
}

#[cfg(test)]
mod tests {
    use super::is_secret;

    #[test]
    fn matches_secrets_only() {
        for s in [
            ".env",
            "app/.env.local",
            "certs/server.PEM",
            "a.key",
            "id_rsa",
        ] {
            assert!(is_secret(s), "{s}");
        }
        for s in ["src/env.ts", "src/key.rs", "secrets.ts", "keyboard.go"] {
            assert!(!is_secret(s), "{s}");
        }
    }
}
