//! WorkOS-specific code (ABOUT.md, Auth: "WorkOS-specific code stays in one
//! small module"). Everything else is plain OIDC, so any OIDC provider can
//! replace WorkOS for self-hosting.
//!
//! WorkOS AuthKit issues two kinds of access tokens:
//!
//! - OAuth and MCP tokens: `iss` is the AuthKit domain (for example
//!   `https://example.authkit.app`), `aud` is the requested resource
//!   indicator (or the environment client ID), keys at
//!   `{issuer}/oauth2/jwks`. The issuer's discovery document names that
//!   JWKS, so the generic OIDC path needs nothing from this module.
//! - Session tokens: `iss` is `https://api.workos.com` (or a custom auth
//!   domain), keys at `https://api.workos.com/sso/jwks/{client_id}`. The
//!   URL comes from the official `workos` crate.

use crate::config::AuthConfig;

/// The WorkOS API host, the issuer of session tokens.
const WORKOS_API: &str = "https://api.workos.com";

/// The JWKS URL of WorkOS session tokens, when the issuer is the WorkOS API
/// and a client ID is configured. `None`: use OIDC discovery.
pub fn jwks_url(cfg: &AuthConfig) -> Option<String> {
    let client_id = cfg.workos_client_id.as_deref()?;
    (cfg.issuer.trim_end_matches('/') == WORKOS_API)
        .then(|| workos::helpers::jwks_url(WORKOS_API, client_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(issuer: &str, client: Option<&str>) -> AuthConfig {
        AuthConfig {
            issuer: issuer.into(),
            audiences: vec!["a".into()],
            jwks_url: None,
            workos_client_id: client.map(Into::into),
            scopes_supported: vec![],
        }
    }

    #[test]
    fn session_tokens_use_the_client_jwks() {
        assert_eq!(
            jwks_url(&cfg("https://api.workos.com/", Some("client_1"))).as_deref(),
            Some("https://api.workos.com/sso/jwks/client_1")
        );
        assert_eq!(
            jwks_url(&cfg("https://x.authkit.app", Some("client_1"))),
            None
        );
        assert_eq!(jwks_url(&cfg("https://api.workos.com", None)), None);
    }
}
