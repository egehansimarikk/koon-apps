//! English/Turkish text selection, following Kōon OS: `tr_*` locales get
//! Turkish, everything else English.

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Lang {
    #[default]
    En,
    Tr,
}

impl Lang {
    pub fn detect() -> Self {
        Self::from_env(|key| std::env::var(key).ok())
    }

    /// POSIX precedence: the first non-empty of `LC_ALL`, `LC_MESSAGES`, `LANG`.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Self {
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| get(k).filter(|v| !v.is_empty()));
        let language = locale.as_deref().and_then(|l| l.split(['_', '.', '@', '-']).next());
        if language == Some("tr") { Self::Tr } else { Self::En }
    }

    pub fn pick<'a>(self, en: &'a str, tr: &'a str) -> &'a str {
        match self {
            Self::En => en,
            Self::Tr => tr,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lang(vars: &[(&str, &str)]) -> Lang {
        Lang::from_env(|key| vars.iter().find(|(k, _)| *k == key).map(|(_, v)| (*v).to_owned()))
    }

    #[test]
    fn locale_precedence() {
        assert_eq!(lang(&[("LANG", "tr_TR.UTF-8")]), Lang::Tr);
        assert_eq!(lang(&[("LANG", "en_US.UTF-8")]), Lang::En);
        assert_eq!(lang(&[("LANG", "tr_TR.UTF-8"), ("LC_MESSAGES", "de_DE")]), Lang::En);
        assert_eq!(lang(&[("LANG", "en_US"), ("LC_ALL", "tr_CY")]), Lang::Tr);
        assert_eq!(lang(&[("LC_ALL", ""), ("LANG", "tr")]), Lang::Tr);
        assert_eq!(lang(&[("LANG", "trv_TW")]), Lang::En);
        assert_eq!(lang(&[]), Lang::En);
    }
}
