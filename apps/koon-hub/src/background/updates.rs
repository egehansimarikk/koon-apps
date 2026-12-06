//! What the background check found, and what has already been announced.
//!
//! The state is stored so a restart, or the same pending update on the next
//! check, does not notify again; a newer update does.

use std::path::PathBuf;

use koon_i18n::Lang;
use koon_sys::data_dir;
use serde::{Deserialize, Serialize};

use crate::backend::UpdateCheck;

/// The outcome of one check. `None` means that source could not be read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    /// `Some(Some(id))`: an OS update, named by `id`.
    pub os: Option<Option<String>>,
    /// Flatpak application IDs with an update, sorted.
    pub flatpak: Option<Vec<String>>,
}

impl Report {
    pub fn from_check(check: &UpdateCheck) -> Self {
        let os = match &check.os_update {
            Some(Ok(Some(true))) => Some(Some(check.os_update_id.clone().unwrap_or_else(|| "update".into()))),
            Some(Ok(_)) => Some(None),
            _ => None,
        };
        let flatpak = check.flatpak.as_ref().and_then(|r| r.as_ref().ok()).map(|ids| {
            let mut ids = ids.clone();
            ids.sort();
            ids.dedup();
            ids
        });
        Self { os, flatpak }
    }

    /// Pending OS updates (0 or 1) and Flatpak updates.
    pub fn pending(&self) -> (u32, u32) {
        let os = u32::from(matches!(self.os, Some(Some(_))));
        let flatpak = self.flatpak.as_ref().map_or(0, |v| u32::try_from(v.len()).unwrap_or(u32::MAX));
        (os, flatpak)
    }

    /// Nothing could be read at all.
    pub fn failed(&self) -> bool {
        self.os.is_none() && self.flatpak.is_none()
    }
}

/// What was already announced.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notified {
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub flatpak: Vec<String>,
}

impl Notified {
    fn path() -> PathBuf {
        data_dir().join("koon/hub-notified.json")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub async fn save(&self) {
        let Ok(json) = serde_json::to_string(self) else { return };
        if let Err(err) = koon_sys::write_file(&Self::path(), &json).await {
            tracing::warn!("cannot remember the notified updates: {err}");
        }
    }

    /// Whether `report` holds an update that was not announced yet.
    pub fn is_news(&self, report: &Report) -> bool {
        let os = matches!(&report.os, Some(Some(id)) if self.os.as_ref() != Some(id));
        let flatpak =
            report.flatpak.as_ref().is_some_and(|ids| ids.iter().any(|id| !self.flatpak.contains(id)));
        os || flatpak
    }

    /// The state once `report` is announced. A source that could not be read
    /// keeps what it had; one with no update forgets it, so a later update
    /// is news again.
    pub fn after(&self, report: &Report) -> Self {
        Self {
            os: report.os.clone().unwrap_or_else(|| self.os.clone()),
            flatpak: report.flatpak.clone().unwrap_or_else(|| self.flatpak.clone()),
        }
    }
}

/// The notification text for the pending updates in `report`.
pub fn message(report: &Report, lang: Lang) -> (&'static str, String) {
    let mut lines = Vec::new();
    if matches!(report.os, Some(Some(_))) {
        lines.push(lang.t("hub.background.os_update").to_owned());
    }
    let (_, flatpak) = report.pending();
    if flatpak > 0 {
        lines.push(lang.plural("hub.background.flatpak_updates", u64::from(flatpak), &[]));
    }
    (lang.t("hub.background.updates_title"), lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(os: Option<&str>, flatpak: &[&str]) -> Report {
        Report {
            os: Some(os.map(str::to_owned)),
            flatpak: Some(flatpak.iter().map(|s| (*s).to_owned()).collect()),
        }
    }

    #[test]
    fn each_update_is_announced_once() {
        let mut seen = Notified::default();
        assert!(!seen.is_news(&report(None, &[])));

        let first = report(Some("Version: 1"), &["org.a.A"]);
        assert!(seen.is_news(&first));
        seen = seen.after(&first);
        assert!(!seen.is_news(&first), "the same updates again");

        assert!(seen.is_news(&report(Some("Version: 2"), &["org.a.A"])), "a newer image");
        assert!(seen.is_news(&report(Some("Version: 1"), &["org.a.A", "org.b.B"])), "another app");
        assert!(!seen.is_news(&report(Some("Version: 1"), &[])), "fewer updates are not news");

        // Applied, then a new one arrives.
        seen = seen.after(&report(None, &[]));
        assert!(seen.is_news(&first));
    }

    #[test]
    fn an_unreadable_source_keeps_its_state() {
        let seen = Notified::default().after(&report(Some("Version: 1"), &["org.a.A"]));
        let partial = Report { os: None, flatpak: Some(vec![]) };
        let after = seen.after(&partial);
        assert_eq!(after.os.as_deref(), Some("Version: 1"));
        assert!(after.flatpak.is_empty());
        assert!(Report::default().failed());
        assert!(!partial.failed());
    }

    #[test]
    fn counts_and_text() {
        let r = report(Some("x"), &["org.a.A", "org.b.B"]);
        assert_eq!(r.pending(), (1, 2));
        let (title, body) = message(&r, Lang::En);
        assert_eq!(title, "Updates available");
        assert_eq!(body, "A new system image is available\n2 Flatpak updates");
        assert_eq!(message(&report(None, &["org.a.A"]), Lang::En).1, "1 Flatpak update");
        assert_eq!(message(&report(None, &["org.a.A"]), Lang::Tr).0, "Güncellemeler mevcut");
    }

    #[test]
    fn state_file_is_forgiving() {
        let parsed: Notified = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed, Notified::default());
    }
}
