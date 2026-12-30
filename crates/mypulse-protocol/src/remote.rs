//! Git remote URL normalization and stable repository identifiers.
//!
//! Both client and server derive `repository_id` from the *normalized* remote so
//! that the same GitHub repository cloned over SSH or HTTPS on different
//! machines resolves to the same identifier. Credentials embedded in a remote
//! URL are always stripped and never returned.

use sha2::{Digest, Sha256};

/// Canonical form of a git remote URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CanonicalRemote {
    /// `host/owner/name` (no scheme, no credentials, no `.git` suffix).
    pub canonical: String,
    pub host: String,
    pub owner: String,
    pub name: String,
}

impl CanonicalRemote {
    pub fn repository_id(&self) -> String {
        repository_id_for(&self.canonical)
    }
}

/// Parse `git@github.com:Owner/Repo.git`, `ssh://git@github.com/owner/repo.git`,
/// `https://user:token@github.com/owner/repo.git` and similar into a canonical
/// form. Returns `None` for local paths, file URLs and malformed URLs.
pub fn normalize_remote_url(raw: &str) -> Option<CanonicalRemote> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (host, path): (String, String) = if trimmed.starts_with("file://") {
        return None;
    } else if let Some(idx) = trimmed.find("://") {
        let scheme = &trimmed[..idx];
        let scheme_lower = scheme.to_ascii_lowercase();
        if scheme_lower == "file" {
            return None;
        }
        let rest = &trimmed[idx + 3..];
        // Split authority from path at first '/'.
        let (authority, path) = rest.split_once('/')?;
        // Strip credentials (`user:pass@`) and port.
        let hostport = authority.rsplit('@').next().unwrap_or(authority);
        let host = strip_port(hostport);
        (host.to_string(), path.to_string())
    } else if trimmed.starts_with('/') {
        return None;
    } else if let Some((authority, path)) = trimmed.split_once(':') {
        // scp-like syntax: [user@]host:path
        if authority.contains('/') || path.starts_with('/') {
            return None;
        }
        let host = authority.rsplit('@').next().unwrap_or(authority);
        (host.to_string(), path.to_string())
    } else {
        return None;
    };

    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() || host.contains(' ') {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut segments = path.split('/').filter(|s| !s.is_empty());
    let owner = segments.next()?.to_string();
    let name = segments.next()?.to_string();
    if segments.next().is_some() {
        // GitHub repositories are exactly owner/name. Deeper paths (e.g. GitLab
        // subgroups) are not supported by v0.1; keep the last two segments to
        // remain deterministic instead of silently rejecting.
        let mut parts: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        parts.drain(..parts.len() - 2);
        let owner = parts[0].to_string();
        let name = parts[1].to_string();
        let canonical = format!("{host}/{owner}/{name}");
        return Some(CanonicalRemote {
            canonical,
            host,
            owner,
            name,
        });
    }
    // GitHub treats owner/repo case-insensitively; lowercasing the whole path
    // yields a stable id across URL casing variants.
    let owner = owner.to_ascii_lowercase();
    let name = name.to_ascii_lowercase();
    let canonical = format!("{host}/{owner}/{name}");
    Some(CanonicalRemote {
        canonical,
        host,
        owner,
        name,
    })
}

fn strip_port(hostport: &str) -> &str {
    if let Some(stripped) = hostport.strip_prefix('[') {
        // IPv6 literal, keep as-is up to closing bracket.
        if let Some(end) = stripped.find(']') {
            return &hostport[..end + 2];
        }
    }
    match hostport.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => hostport,
    }
}

/// Remove credentials from an arbitrary remote URL for safe display/storage.
/// Returns `None` for local filesystem paths (never shared).
pub fn sanitize_remote_url(raw: &str) -> Option<String> {
    normalize_remote_url(raw).map(|c| format!("https://{}.git", c.canonical))
}

/// Stable repository identifier derived from the canonical remote.
pub fn repository_id_for(canonical: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"mypulse-repository-v1:");
    hasher.update(canonical.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("repo_{}", &digest[..16])
}

/// True when `remote` looks like a GitHub remote.
pub fn is_github_remote(raw: &str) -> bool {
    normalize_remote_url(raw)
        .map(|c| c.host == "github.com" || c.host == "www.github.com")
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_and_https_normalize_to_same_id() {
        let ssh = normalize_remote_url("git@github.com:OuyangWenyu/MyRuntime.git").unwrap();
        let https = normalize_remote_url("https://github.com/ouyangwenyu/myruntime.git").unwrap();
        let creds =
            normalize_remote_url("https://user:ghp_secret@github.com/OuyangWenyu/MyRuntime.git")
                .unwrap();
        assert_eq!(ssh.canonical, "github.com/ouyangwenyu/myruntime");
        assert_eq!(ssh, https);
        assert_eq!(ssh, creds);
        assert_eq!(ssh.repository_id(), https.repository_id());
        assert_eq!(ssh.owner, "ouyangwenyu");
        assert_eq!(ssh.name, "myruntime");
    }

    #[test]
    fn ssh_url_syntax() {
        let a = normalize_remote_url("ssh://git@github.com/Owner/Repo.git").unwrap();
        assert_eq!(a.canonical, "github.com/owner/repo");
    }

    #[test]
    fn sanitize_strips_credentials() {
        let clean = sanitize_remote_url("https://x-access-token:ghs_abc@github.com/Owner/Repo.git")
            .unwrap();
        assert_eq!(clean, "https://github.com/owner/repo.git");
        assert!(!clean.contains("ghs_"));
    }

    #[test]
    fn local_paths_are_not_remotes() {
        assert!(normalize_remote_url("/Users/me/repo").is_none());
        assert!(normalize_remote_url("file:///Users/me/repo").is_none());
        assert!(normalize_remote_url("../relative").is_none());
        assert!(normalize_remote_url("").is_none());
    }

    #[test]
    fn non_github_hosts_work() {
        let r = normalize_remote_url("git@gitlab.example.com:team/proj.git").unwrap();
        assert_eq!(r.canonical, "gitlab.example.com/team/proj");
        assert!(!is_github_remote("git@gitlab.example.com:team/proj.git"));
        assert!(is_github_remote("git@github.com:team/proj.git"));
    }
}
