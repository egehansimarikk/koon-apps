//! The browser's language.
//!
//! Kōon pages and notifications use `koon-i18n`. Chromium's own interface
//! ignores `CefSettings.locale` on Linux and follows `LANGUAGE`, `LC_ALL`,
//! `LC_MESSAGES` and `LANG`, so when the user's Kōon choice differs from
//! what Chromium would pick, [`apply`] sets `LANGUAGE` and re-execs once.
//! The session's own `LANGUAGE` is kept in [`SESSION_LANGUAGE`], so that
//! "system language" still means the system's and other programs get it back.

use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

use koon_i18n::{Choice, Lang};

/// The session's `LANGUAGE` before the re-exec; empty when it was unset.
const SESSION_LANGUAGE: &str = "KOON_BROWSER_SESSION_LANGUAGE";

fn env_var(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// The environment as the session set it.
fn session_env(get: impl Fn(&str) -> Option<String>) -> impl Fn(&str) -> Option<String> {
    move |key| match (key, get(SESSION_LANGUAGE)) {
        ("LANGUAGE", Some(original)) => Some(original),
        _ => get(key),
    }
}

fn locale_conf() -> Option<String> {
    std::fs::read_to_string("/etc/locale.conf").ok()
}

/// The language to use now, following `locale.json` changes.
pub fn current() -> Lang {
    koon_i18n::resolve(Some(koon_i18n::choice()), session_env(env_var), locale_conf().as_deref())
}

/// What "system language" resolves to.
pub fn system() -> Lang {
    koon_i18n::resolve(Some(Choice::Auto), session_env(env_var), locale_conf().as_deref())
}

/// The `LANGUAGE` to re-exec with, when Chromium (which reads only the
/// environment) would not pick `chosen` by itself.
fn language_override(chosen: Lang, get: impl Fn(&str) -> Option<String>) -> Option<&'static str> {
    (koon_i18n::resolve(None, get, None) != chosen).then(|| chosen.language_env())
}

/// Makes Chromium use [`current`]. Call in the browser process only, before
/// any thread starts and before `initialize`. Returns if no re-exec is
/// needed, or if it failed (Chromium then keeps the session's language).
pub fn apply() {
    let Some(language) = language_override(current(), env_var) else {
        return;
    };
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let original = env_var(SESSION_LANGUAGE).or_else(|| env_var("LANGUAGE")).unwrap_or_default();
    let error = Command::new(exe)
        .args(std::env::args_os().skip(1))
        .env(SESSION_LANGUAGE, original)
        .env("LANGUAGE", language)
        .exec();
    eprintln!("koon-browser: could not restart for the chosen language: {error}");
}

/// Starts another program with the session's language environment.
pub fn spawn_in_session(program: &str, args: &[&str]) -> std::io::Result<()> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(original) = env_var(SESSION_LANGUAGE) {
        command.env_remove(SESSION_LANGUAGE);
        if original.is_empty() {
            command.env_remove("LANGUAGE");
        } else {
            command.env("LANGUAGE", original);
        }
    }
    let mut child = command.spawn()?;
    // Reap it in the background so it never lingers as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| vars.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_owned())
    }

    #[test]
    fn override_only_when_chromium_would_differ() {
        assert_eq!(language_override(Lang::Tr, env(&[("LANG", "tr_TR.UTF-8")])), None);
        assert_eq!(language_override(Lang::Es, env(&[("LANG", "es_MX.UTF-8")])), None);
        assert_eq!(language_override(Lang::De, env(&[("LANG", "tr_TR.UTF-8")])), Some("de"));
        assert_eq!(language_override(Lang::En, env(&[("LANG", "tr_TR.UTF-8")])), Some("en_US"));
        // After the re-exec it is settled.
        assert_eq!(language_override(Lang::De, env(&[("LANGUAGE", "de"), ("LANG", "tr_TR")])), None);
        // Only /etc/locale.conf set the language: Chromium cannot see that.
        assert_eq!(language_override(Lang::Tr, env(&[])), Some("tr"));
    }

    #[test]
    fn session_language_is_remembered() {
        let vars = [("LANGUAGE", "de"), (SESSION_LANGUAGE, ""), ("LANG", "tr_TR.UTF-8")];
        let session = session_env(env(&vars));
        assert_eq!(koon_i18n::resolve(None, session, None), Lang::Tr);
        let vars = [("LANGUAGE", "de"), (SESSION_LANGUAGE, "fr:en"), ("LANG", "tr_TR")];
        assert_eq!(koon_i18n::resolve(None, session_env(env(&vars)), None), Lang::Fr);
    }
}
