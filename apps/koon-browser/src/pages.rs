//! The browser's own `koon://` pages, compiled into the binary.

pub const SCHEME: &str = "koon";

/// One response for a `koon://` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    pub status: i32,
    pub mime: &'static str,
    pub body: &'static [u8],
}

const fn ok(mime: &'static str, body: &'static str) -> Page {
    Page { status: 200, mime, body: body.as_bytes() }
}

const NEWTAB: Page = ok("text/html", include_str!("../ui/newtab.html"));
const STYLE: Page = ok("text/css", include_str!("../ui/koon.css"));
const NOT_FOUND: Page = Page { status: 404, ..ok("text/html", include_str!("../ui/not-found.html")) };

/// The page for `url` (`koon://<host>/<path>`); query and fragment are ignored.
pub fn resolve(url: &str) -> Page {
    let Some(rest) = url.strip_prefix("koon://") else {
        return NOT_FOUND;
    };
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    match (host.to_ascii_lowercase().as_str(), path) {
        ("newtab", "" | "index.html") => NEWTAB,
        (_, "koon.css") => STYLE,
        _ => NOT_FOUND,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing() {
        assert_eq!(resolve("koon://newtab/"), NEWTAB);
        assert_eq!(resolve("koon://newtab"), NEWTAB);
        assert_eq!(resolve("koon://NewTab/?q=1#x"), NEWTAB);
        assert_eq!(resolve("koon://newtab/koon.css").mime, "text/css");
        assert_eq!(resolve("koon://nope/").status, 404);
        assert_eq!(resolve("koon://newtab/../etc/passwd").status, 404);
        assert_eq!(resolve("https://newtab/").status, 404);
    }

    #[test]
    fn pages_link_only_their_own_style() {
        let html = std::str::from_utf8(NEWTAB.body).unwrap();
        assert!(html.contains("href=\"koon.css\""));
        assert!(html.contains("Content-Security-Policy"));
    }
}
