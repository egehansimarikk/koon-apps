//! Shared translations for Kōon OS programs.
//!
//! Seven languages: English, Turkish, German, Russian, French, Spanish and
//! Japanese. Each has one JSON catalog in `locales/`, embedded at compile
//! time, with the same namespaced keys (`common.*`, `hub.*`, `browser.*`).
//! A value is a string with `{name}` placeholders, or, for a count, an
//! object of CLDR plural forms (`one`, `few`, `many`, `other`).
//!
//! The language comes from [`Lang::detect`]:
//!
//! 1. `~/.config/koon/locale.json` (`{"schema": 1, "language": "tr"}`;
//!    `"auto"` means no choice), written by [`set_choice`];
//! 2. `LANGUAGE` (its first supported entry), then the first non-empty of
//!    `LC_ALL`, `LC_MESSAGES` and `LANG`;
//! 3. `LANG` in `/etc/locale.conf`, the system default;
//! 4. English.
//!
//! A locale Kōon does not translate into (`it_IT`, `C`) gives English.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::Value;

/// A language Kōon OS is translated into.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Lang {
    #[default]
    En,
    Tr,
    De,
    Ru,
    Fr,
    Es,
    Ja,
}

/// The user's choice in `locale.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    /// Follow the system.
    Auto,
    Lang(Lang),
}

/// `~/.config/koon/locale.json`.
pub fn override_file() -> PathBuf {
    config_dir().join("koon/locale.json")
}

const SCHEMA: u64 = 1;

impl Lang {
    pub const ALL: [Self; 7] = [Self::En, Self::Tr, Self::De, Self::Ru, Self::Fr, Self::Es, Self::Ja];

    /// The ISO 639-1 code: `en`, `tr`, ...
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Tr => "tr",
            Self::De => "de",
            Self::Ru => "ru",
            Self::Fr => "fr",
            Self::Es => "es",
            Self::Ja => "ja",
        }
    }

    /// The language's name in itself, for a language menu.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::Tr => "Türkçe",
            Self::De => "Deutsch",
            Self::Ru => "Русский",
            Self::Fr => "Français",
            Self::Es => "Español",
            Self::Ja => "日本語",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.code() == code)
    }

    /// The language of a POSIX locale (`tr_TR.UTF-8`, `de`, `ja_JP@x`) or a
    /// BCP 47 tag (`es-419`); `None` for others, including `C`.
    pub fn from_locale(locale: &str) -> Option<Self> {
        let language = locale.split(['_', '.', '@', '-']).next()?;
        Self::from_code(&language.to_ascii_lowercase())
    }

    /// The language for this user and system; see the crate docs.
    pub fn detect() -> Self {
        let choice = std::fs::read_to_string(override_file()).ok().and_then(|t| parse_choice(&t));
        let system = std::fs::read_to_string("/etc/locale.conf").ok();
        resolve(choice, |key| std::env::var(key).ok(), system.as_deref())
    }

    /// The Chromium UI locale (`locales/<name>.pak`).
    pub const fn chromium_locale(self) -> &'static str {
        match self {
            Self::En => "en-US",
            other => other.code(),
        }
    }

    /// The value for `LANGUAGE` that makes GLib-based programs (Chromium
    /// among them) use this language.
    pub const fn language_env(self) -> &'static str {
        match self {
            Self::En => "en_US",
            other => other.code(),
        }
    }

    /// The `Accept-Language` list websites see, with English as fallback.
    pub const fn accept_languages(self) -> &'static str {
        match self {
            Self::En => "en-US,en",
            Self::Tr => "tr-TR,tr,en-US,en",
            Self::De => "de-DE,de,en-US,en",
            Self::Ru => "ru-RU,ru,en-US,en",
            Self::Fr => "fr-FR,fr,en-US,en",
            Self::Es => "es-ES,es,en-US,en",
            Self::Ja => "ja-JP,ja,en-US,en",
        }
    }

    /// Whether numbers are written with a decimal comma (`1,5`).
    pub const fn decimal_comma(self) -> bool {
        matches!(self, Self::Tr | Self::De | Self::Ru | Self::Fr | Self::Es)
    }

    /// The text for `key`, or English when missing, or `key` itself.
    pub fn t(self, key: &str) -> &'static str {
        match lookup(self, key).or_else(|| lookup(Self::En, key)) {
            Some(Entry::Text(text)) => text,
            Some(Entry::Plural(forms)) => forms.get("other").map_or("", String::as_str),
            None => {
                tracing::warn!("missing translation key {key}");
                static_key(key)
            }
        }
    }

    /// [`t`](Self::t) with `{name}` placeholders filled in.
    pub fn tf(self, key: &str, args: &[(&str, &str)]) -> String {
        fill(self.t(key), args)
    }

    /// The plural form of `key` for `count`, with `{count}` and `args`
    /// filled in.
    pub fn plural(self, key: &str, count: u64, args: &[(&str, &str)]) -> String {
        let entry =
            lookup(self, key).map(|e| (self, e)).or_else(|| lookup(Self::En, key).map(|e| (Self::En, e)));
        let template = match entry {
            Some((lang, Entry::Plural(forms))) => {
                let form = plural_category(lang, count);
                forms.get(form).or_else(|| forms.get("other")).map_or("", String::as_str)
            }
            Some((_, Entry::Text(text))) => text,
            None => static_key(key),
        };
        let count = count.to_string();
        let mut all = vec![("count", count.as_str())];
        all.extend_from_slice(args);
        fill(template, &all)
    }

    /// Writes `number` (`1.5`) with this language's decimal separator.
    pub fn decimal(self, number: &str) -> String {
        if self.decimal_comma() { number.replace('.', ",") } else { number.to_owned() }
    }
}

/// The CLDR plural category of a whole number.
pub fn plural_category(lang: Lang, n: u64) -> &'static str {
    match lang {
        Lang::Ja => "other",
        Lang::Fr if n <= 1 => "one",
        Lang::En | Lang::Tr | Lang::De | Lang::Es if n == 1 => "one",
        Lang::Ru => match (n % 10, n % 100) {
            (1, m) if m != 11 => "one",
            (2..=4, m) if !(12..=14).contains(&m) => "few",
            _ => "many",
        },
        _ => "other",
    }
}

/// The plural categories whole numbers use in `lang`; every plural entry of
/// its catalog has exactly these.
pub fn plural_categories(lang: Lang) -> &'static [&'static str] {
    match lang {
        Lang::Ja => &["other"],
        Lang::Ru => &["one", "few", "many"],
        _ => &["one", "other"],
    }
}

/// Picks the language: `choice`, else the environment (`env`), else the
/// system's `/etc/locale.conf` text, else English.
pub fn resolve(
    choice: Option<Choice>,
    env: impl Fn(&str) -> Option<String>,
    locale_conf: Option<&str>,
) -> Lang {
    if let Some(Choice::Lang(lang)) = choice {
        return lang;
    }
    let set = |key: &str| env(key).filter(|v| !v.is_empty());
    if let Some(lang) = set("LANGUAGE").and_then(|list| list.split(':').find_map(Lang::from_locale)) {
        return lang;
    }
    if let Some(locale) = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| set(k)) {
        return Lang::from_locale(&locale).unwrap_or_default();
    }
    locale_conf
        .and_then(|text| {
            text.lines().find_map(|l| l.trim().strip_prefix("LANG=").map(|v| v.trim_matches(['"', '\''])))
        })
        .and_then(Lang::from_locale)
        .unwrap_or_default()
}

/// Reads `locale.json`. Unknown schemas and languages mean no choice.
pub fn parse_choice(json: &str) -> Option<Choice> {
    let value: Value = serde_json::from_str(json).ok()?;
    if value["schema"].as_u64() != Some(SCHEMA) {
        return None;
    }
    match value["language"].as_str()? {
        "auto" => Some(Choice::Auto),
        code => Lang::from_code(code).map(Choice::Lang),
    }
}

/// The saved choice; [`Choice::Auto`] when there is none.
pub fn choice() -> Choice {
    std::fs::read_to_string(override_file()).ok().and_then(|t| parse_choice(&t)).unwrap_or(Choice::Auto)
}

/// Saves `choice` to `locale.json` (atomically). Programs read it when they
/// start.
pub fn set_choice(choice: Choice) -> std::io::Result<()> {
    write_choice(&override_file(), choice)
}

fn write_choice(path: &Path, choice: Choice) -> std::io::Result<()> {
    let language = match choice {
        Choice::Auto => "auto",
        Choice::Lang(lang) => lang.code(),
    };
    let json = serde_json::json!({ "schema": SCHEMA, "language": language });
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, format!("{json:#}\n"))?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn config_dir() -> PathBuf {
    let absolute = |v: std::ffi::OsString| Some(PathBuf::from(v)).filter(|p| p.is_absolute());
    std::env::var_os("XDG_CONFIG_HOME")
        .and_then(absolute)
        .or_else(|| std::env::var_os("HOME").and_then(absolute).map(|h| h.join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

/// Replaces each `{name}` in `template` with its value from `args`.
/// Unknown placeholders are kept.
pub fn fill(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let value = after
            .find('}')
            .and_then(|end| args.iter().find(|(n, _)| *n == &after[..end]).map(|(_, v)| (*v, end)));
        match value {
            Some((value, end)) => {
                out.push_str(value);
                rest = &after[end + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The `{name}` placeholders of `text`, sorted.
pub fn placeholders(text: &str) -> Vec<&str> {
    let mut names: Vec<&str> = text
        .split('{')
        .skip(1)
        .filter_map(|part| part.split_once('}').map(|(name, _)| name))
        .filter(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

// --- Catalogs ---

/// One catalog value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Text(String),
    /// CLDR category to text.
    Plural(HashMap<String, String>),
}

const PLURAL_FORMS: [&str; 6] = ["zero", "one", "two", "few", "many", "other"];

/// The JSON source of each catalog.
pub fn catalog_source(lang: Lang) -> &'static str {
    match lang {
        Lang::En => include_str!("../locales/en.json"),
        Lang::Tr => include_str!("../locales/tr.json"),
        Lang::De => include_str!("../locales/de.json"),
        Lang::Ru => include_str!("../locales/ru.json"),
        Lang::Fr => include_str!("../locales/fr.json"),
        Lang::Es => include_str!("../locales/es.json"),
        Lang::Ja => include_str!("../locales/ja.json"),
    }
}

/// Flattens a catalog to `namespace.key` entries. An object whose keys are
/// all plural forms is one plural entry.
pub fn parse_catalog(json: &str) -> Result<HashMap<String, Entry>, String> {
    fn walk(prefix: &str, value: &Value, out: &mut HashMap<String, Entry>) -> Result<(), String> {
        match value {
            Value::String(text) => {
                out.insert(prefix.to_owned(), Entry::Text(text.clone()));
            }
            Value::Object(map)
                if !map.is_empty() && map.keys().all(|k| PLURAL_FORMS.contains(&k.as_str())) =>
            {
                let forms = map
                    .iter()
                    .map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                    .collect::<Option<HashMap<_, _>>>()
                    .ok_or_else(|| format!("{prefix}: plural forms must be strings"))?;
                out.insert(prefix.to_owned(), Entry::Plural(forms));
            }
            Value::Object(map) => {
                for (key, child) in map {
                    let path = if prefix.is_empty() { key.clone() } else { format!("{prefix}.{key}") };
                    walk(&path, child, out)?;
                }
            }
            _ => return Err(format!("{prefix}: expected a string or an object")),
        }
        Ok(())
    }
    let root: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let mut out = HashMap::new();
    walk("", &root, &mut out)?;
    Ok(out)
}

/// The parsed catalog of `lang`.
pub fn catalog(lang: Lang) -> &'static HashMap<String, Entry> {
    static CATALOGS: [OnceLock<HashMap<String, Entry>>; 7] = [const { OnceLock::new() }; 7];
    CATALOGS[lang as usize].get_or_init(|| {
        parse_catalog(catalog_source(lang)).unwrap_or_else(|err| {
            tracing::error!("the {} catalog is invalid: {err}", lang.code());
            HashMap::new()
        })
    })
}

fn lookup(lang: Lang, key: &str) -> Option<&'static Entry> {
    catalog(lang).get(key)
}

/// A missing key, kept for the program's lifetime so [`Lang::t`] can
/// return it; each distinct key is stored once.
fn static_key(key: &str) -> &'static str {
    static MISSING: OnceLock<std::sync::Mutex<Vec<&'static str>>> = OnceLock::new();
    let mut missing = MISSING.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = missing.iter().find(|k| **k == key) {
        return found;
    }
    let leaked: &'static str = Box::leak(key.to_owned().into_boxed_str());
    missing.push(leaked);
    leaked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(vars: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |key| vars.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_owned())
    }

    #[test]
    fn precedence() {
        let none = None;
        assert_eq!(resolve(none, env(&[("LANG", "tr_TR.UTF-8")]), None), Lang::Tr);
        assert_eq!(resolve(none, env(&[("LANG", "tr_TR.UTF-8"), ("LC_MESSAGES", "de_DE")]), None), Lang::De);
        assert_eq!(resolve(none, env(&[("LANG", "en_US"), ("LC_ALL", "ja_JP.UTF-8")]), None), Lang::Ja);
        assert_eq!(resolve(none, env(&[("LC_ALL", ""), ("LANG", "ru")]), None), Lang::Ru);
        assert_eq!(resolve(none, env(&[("LANGUAGE", "it:fr:en"), ("LANG", "tr_TR")]), None), Lang::Fr);
        assert_eq!(resolve(none, env(&[("LANGUAGE", "it"), ("LANG", "es_MX")]), None), Lang::Es);
        assert_eq!(resolve(none, env(&[("LANG", "trv_TW")]), Some("LANG=tr_TR.UTF-8")), Lang::En);
        assert_eq!(resolve(none, env(&[("LANG", "C.UTF-8")]), None), Lang::En);
        assert_eq!(resolve(none, env(&[]), Some("# x\nLANG=\"de_DE.UTF-8\"\n")), Lang::De);
        assert_eq!(resolve(none, env(&[]), None), Lang::En);
        assert_eq!(resolve(Some(Choice::Auto), env(&[("LANG", "fr_FR")]), None), Lang::Fr);
        assert_eq!(resolve(Some(Choice::Lang(Lang::Ja)), env(&[("LANG", "fr_FR")]), None), Lang::Ja);
        assert_eq!(Lang::from_locale("es-419"), Some(Lang::Es));
    }

    #[test]
    fn choice_file() {
        assert_eq!(parse_choice(r#"{"schema": 1, "language": "tr"}"#), Some(Choice::Lang(Lang::Tr)));
        assert_eq!(parse_choice(r#"{"schema": 1, "language": "auto"}"#), Some(Choice::Auto));
        assert_eq!(parse_choice(r#"{"schema": 2, "language": "tr"}"#), None);
        assert_eq!(parse_choice(r#"{"schema": 1, "language": "it"}"#), None);
        assert_eq!(parse_choice("nope"), None);

        let path = std::env::temp_dir().join(format!("koon-i18n-{}/koon/locale.json", std::process::id()));
        write_choice(&path, Choice::Lang(Lang::De)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        write_choice(&path, Choice::Auto).unwrap();
        let auto = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_dir_all(path.parent().unwrap().parent().unwrap()).unwrap();
        assert_eq!(parse_choice(&text), Some(Choice::Lang(Lang::De)));
        assert_eq!(parse_choice(&auto), Some(Choice::Auto));
    }

    #[test]
    fn filling() {
        assert_eq!(
            fill("Free space on {mount}: {free}", &[("mount", "/"), ("free", "2 GB")]),
            "Free space on /: 2 GB"
        );
        assert_eq!(fill("{a}{a} {b} {", &[("a", "x")]), "xx {b} {");
        assert_eq!(placeholders("{b} and {a}, {a}; {not valid} {}"), ["a", "b"]);
    }

    #[test]
    fn plural_rules() {
        let ru = |n| plural_category(Lang::Ru, n);
        assert_eq!(
            [ru(1), ru(2), ru(5), ru(11), ru(21), ru(22), ru(112), ru(0)],
            ["one", "few", "many", "many", "one", "few", "many", "many"]
        );
        assert_eq!(plural_category(Lang::Fr, 0), "one");
        assert_eq!(plural_category(Lang::En, 0), "other");
        assert_eq!(plural_category(Lang::Ja, 1), "other");
    }

    /// Every catalog has the same keys as English, the same placeholders per
    /// key, and exactly its language's plural forms.
    #[test]
    fn catalogs_match_english() {
        let english = parse_catalog(catalog_source(Lang::En)).unwrap();
        let names = |entry: &Entry| -> Vec<String> {
            let mut all: Vec<String> = match entry {
                Entry::Text(t) => placeholders(t).into_iter().map(str::to_owned).collect(),
                Entry::Plural(forms) => {
                    forms.values().flat_map(|t| placeholders(t)).map(str::to_owned).collect()
                }
            };
            all.sort();
            all.dedup();
            all.retain(|n| n != "count");
            all
        };
        let mut problems = Vec::new();
        for lang in Lang::ALL {
            let catalog =
                parse_catalog(catalog_source(lang)).unwrap_or_else(|e| panic!("{}: {e}", lang.code()));
            for key in english.keys().filter(|k| !catalog.contains_key(*k)) {
                problems.push(format!("{}: missing {key}", lang.code()));
            }
            for (key, entry) in &catalog {
                let Some(en) = english.get(key) else {
                    problems.push(format!("{}: unknown {key}", lang.code()));
                    continue;
                };
                if names(entry) != names(en) {
                    problems.push(format!(
                        "{}: {key} placeholders {:?} != {:?}",
                        lang.code(),
                        names(entry),
                        names(en)
                    ));
                }
                match (entry, en) {
                    (Entry::Plural(forms), Entry::Plural(_)) => {
                        let mut have: Vec<&str> = forms.keys().map(String::as_str).collect();
                        have.sort_unstable();
                        let mut want = plural_categories(lang).to_vec();
                        want.sort_unstable();
                        if have != want {
                            problems.push(format!("{}: {key} forms {have:?}, want {want:?}", lang.code()));
                        }
                    }
                    (Entry::Text(t), Entry::Text(_)) if t.trim().is_empty() => {
                        problems.push(format!("{}: {key} is empty", lang.code()));
                    }
                    (Entry::Text(_), Entry::Text(_)) => {}
                    _ => problems.push(format!("{}: {key} plural mismatch", lang.code())),
                }
            }
        }
        problems.sort();
        assert!(problems.is_empty(), "{} problems:\n{}", problems.len(), problems.join("\n"));
    }

    #[test]
    fn lookups() {
        assert_eq!(Lang::Tr.t("common.cancel"), "Vazgeç");
        assert_eq!(Lang::En.t("no.such.key"), "no.such.key");
        assert_eq!(Lang::Ru.plural("hub.main.updates_pending", 3, &[]), "3 обновления");
        assert_eq!(Lang::En.plural("hub.main.updates_pending", 1, &[]), "1 update");
        assert_eq!(Lang::Tr.decimal("1.5 GB"), "1,5 GB");
        assert_eq!(Lang::Ja.decimal("1.5 GB"), "1.5 GB");
    }
}
