//! Keeps secrets out of the clipboard history.
//!
//! Password managers (KeePassXC, Bitwarden, …) mark copies with the
//! `x-kde-passwordManagerHint` MIME type, which wl-clipboard also reports as
//! `CLIPBOARD_STATE=sensitive`. On top of that a few text heuristics catch
//! private keys, API tokens and password-looking strings.

/// MIME type password managers offer alongside secret clipboard contents.
pub const PASSWORD_HINT_MIME: &str = "x-kde-passwordManagerHint";

/// The offered MIME types mark the selection as secret.
pub fn mime_marks_secret(types: &[String]) -> bool {
    types.iter().any(|t| t.trim().eq_ignore_ascii_case(PASSWORD_HINT_MIME))
}

/// Text that should not be recorded.
pub fn looks_sensitive(text: &str) -> bool {
    let t = text.trim();
    is_private_key(t) || is_api_token(t) || is_jwt(t) || is_password_like(t)
}

fn is_private_key(t: &str) -> bool {
    t.contains("-----BEGIN") && t.contains("PRIVATE KEY")
}

fn is_api_token(t: &str) -> bool {
    if t.contains(char::is_whitespace) {
        return false;
    }
    const PREFIXES: [(&str, usize); 9] = [
        ("ghp_", 30),
        ("gho_", 30),
        ("ghs_", 30),
        ("github_pat_", 40),
        ("glpat-", 20),
        ("xoxb-", 20),
        ("xoxp-", 20),
        ("sk-", 20),
        ("AIza", 35),
    ];
    if PREFIXES.iter().any(|(p, min)| t.starts_with(p) && t.len() >= *min) {
        return true;
    }
    // AWS access key id.
    t.len() == 20
        && (t.starts_with("AKIA") || t.starts_with("ASIA"))
        && t.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

fn is_jwt(t: &str) -> bool {
    let parts: Vec<&str> = t.split('.').collect();
    parts.len() == 3
        && t.starts_with("eyJ")
        && parts
            .iter()
            .all(|p| p.len() >= 4 && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'))
}

fn is_url_path_or_email(t: &str) -> bool {
    if t.contains("://") || t.starts_with("www.") {
        return true;
    }
    if t.starts_with('/') || t.starts_with("~/") || t.starts_with("./") || t.starts_with("../") {
        return true;
    }
    if let Some((local, domain)) = t.split_once('@') {
        let ok =
            |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c));
        if ok(local) && ok(domain) && domain.contains('.') {
            return true;
        }
    }
    false
}

/// A single 8–64 character token mixing at least three of lower/upper/
/// digit/symbol classes that is not obviously a URL, path, e-mail or code.
fn is_password_like(t: &str) -> bool {
    let len = t.chars().count();
    if !(8..=64).contains(&len) || t.contains(char::is_whitespace) || is_url_path_or_email(t) {
        return false;
    }
    // Common code fragments.
    if ["::", "->", "()", "=>", "</"].iter().any(|s| t.contains(s)) {
        return false;
    }
    let lower = t.chars().any(|c| c.is_lowercase());
    let upper = t.chars().any(|c| c.is_uppercase());
    let digit = t.chars().any(|c| c.is_ascii_digit());
    let symbol = t.chars().any(|c| !c.is_alphanumeric());
    let classes = [lower, upper, digit, symbol].iter().filter(|&&b| b).count();
    classes >= 3 && digit
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_manager_hint() {
        let types = vec!["text/plain;charset=utf-8".to_owned(), "x-kde-passwordManagerHint".to_owned()];
        assert!(mime_marks_secret(&types));
        assert!(!mime_marks_secret(&["text/plain".to_owned(), "UTF8_STRING".to_owned()]));
    }

    #[test]
    fn private_keys_and_tokens() {
        assert!(looks_sensitive(
            "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXk=\n-----END OPENSSH PRIVATE KEY-----"
        ));
        assert!(looks_sensitive("-----BEGIN RSA PRIVATE KEY-----\nMIIE"));
        assert!(!looks_sensitive("-----BEGIN CERTIFICATE-----\nMIIB"));
        assert!(looks_sensitive("ghp_abcdefghijklmnopqrstuvwxyz0123456789"));
        assert!(looks_sensitive("github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuv"));
        assert!(looks_sensitive("sk-proj-abcdefghijklmnopqrstuvwx"));
        assert!(looks_sensitive("xoxb-1234567890-abcdefghij"));
        assert!(looks_sensitive("AKIAIOSFODNN7EXAMPLE"));
        assert!(!looks_sensitive("sk-short"));
    }

    #[test]
    fn jwt() {
        assert!(looks_sensitive(
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"
        ));
        assert!(!looks_sensitive("eyJ.a.b"));
    }

    #[test]
    fn password_like_tokens() {
        assert!(looks_sensitive("Tr0ub4dor&3"));
        assert!(looks_sensitive("hunter2Hunter"));
        assert!(looks_sensitive("  x9!kq#mZ2  "));
        // Not passwords.
        assert!(!looks_sensitive("hello"));
        assert!(!looks_sensitive("correcthorsebatterystaple"));
        assert!(!looks_sensitive("The meeting is at 10:30 Tomorrow!"));
        assert!(!looks_sensitive("https://example.com/Page?id=42"));
        assert!(!looks_sensitive("/home/user/Projects/Koon2"));
        assert!(!looks_sensitive("Jane.Doe42@example.com"));
        assert!(!looks_sensitive("std::fs::File2"));
        assert!(!looks_sensitive("2026-12-03"));
        assert!(!looks_sensitive("v0.1.0"));
    }
}
