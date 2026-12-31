//! `$ENV_VAR` and `${ENV_VAR}` placeholder detection and runtime-only resolution.
//!
//! Secrets referenced via environment placeholders are NEVER expanded when saving
//! `config.json` back to disk (`HANDOFF.md` §4 & `docs/rewrite-plan.md` §4.2).

use std::env;

/// Returns `true` when `raw` is a `$ENV_VAR` or `${ENV_VAR}` placeholder.
pub fn is_env_placeholder(raw: &str) -> bool {
    parse_env_var_name(raw).is_some()
}

/// Extracts the variable name from `$VAR` or `${VAR}` (ASCII letter/underscore followed by
/// ASCII alphanumeric/underscore).
pub fn parse_env_var_name(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let rest = trimmed.strip_prefix('$')?;
    let name = if let Some(inner) = rest.strip_prefix('{') {
        inner.strip_suffix('}')?
    } else {
        rest
    };
    if name.is_empty() {
        return None;
    }
    let mut chars = name.chars();
    let first = chars.next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    Some(name)
}

/// Resolves a `$ENV_VAR` / `${ENV_VAR}` placeholder using `lookup`, returning the raw trimmed
/// value if it is not a placeholder, or an empty string if the referenced env var is unset.
pub fn resolve_env_with<F>(raw: &str, lookup: F) -> String
where
    F: Fn(&str) -> Option<String>,
{
    let trimmed = raw.trim();
    if let Some(var_name) = parse_env_var_name(trimmed) {
        lookup(var_name).unwrap_or_default().trim().to_string()
    } else {
        trimmed.to_string()
    }
}

/// Resolves a `$ENV_VAR` / `${ENV_VAR}` placeholder against the current process environment.
pub fn resolve_env(raw: &str) -> String {
    resolve_env_with(raw, |name| env::var(name).ok())
}

/// Returns a log/UI-safe display value for a secret field:
/// - Empty remains `""`
/// - `$ENV_VAR` / `${ENV_VAR}` placeholders are preserved verbatim (no secret material)
/// - Raw plaintext secrets are redacted as `"***"`
pub fn redact_secret_for_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        String::new()
    } else if is_env_placeholder(trimmed) {
        trimmed.to_string()
    } else {
        "***".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_placeholder_parsing_and_resolution() {
        assert_eq!(
            parse_env_var_name("$MEAPET_API_KEY"),
            Some("MEAPET_API_KEY")
        );
        assert_eq!(
            parse_env_var_name("${AGENT_LINK_TOKEN}"),
            Some("AGENT_LINK_TOKEN")
        );
        assert_eq!(parse_env_var_name("  $FOO_1  "), Some("FOO_1"));
        assert_eq!(parse_env_var_name("$1INVALID"), None);
        assert_eq!(parse_env_var_name("${UNCLOSED"), None);
        assert_eq!(parse_env_var_name("sk-literal-key"), None);

        let resolved = resolve_env_with("${MY_SECRET}", |k| {
            (k == "MY_SECRET").then(|| "  s3cr3t  ".to_string())
        });
        assert_eq!(resolved, "s3cr3t");

        let missing = resolve_env_with("$MISSING_VAR", |_| None);
        assert_eq!(missing, "");

        let literal = resolve_env_with("plain-token", |_| Some("ignored".to_string()));
        assert_eq!(literal, "plain-token");
    }

    #[test]
    fn redact_preserves_env_placeholder_and_masks_plaintext() {
        assert_eq!(redact_secret_for_display(""), "");
        assert_eq!(
            redact_secret_for_display("$MEAPET_API_KEY"),
            "$MEAPET_API_KEY"
        );
        assert_eq!(redact_secret_for_display("${TOKEN}"), "${TOKEN}");
        assert_eq!(redact_secret_for_display("sk-live-secret"), "***");
    }
}
