//! Pure decisions, kept apart from the Tauri wiring so they can be unit-tested.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use url::Url;

/// Scheme the injected script uses to ask for the palette. It carries no data.
pub const TOGGLE_SCHEME: &str = "gwa-palette";

#[derive(Debug, PartialEq)]
pub enum NewWindow {
    TogglePalette,
    /// Same GitLab: load it in the main view.
    Internal,
    /// Another site: hand it to the system browser.
    External,
    Ignore,
}

pub fn classify(gitlab: &Url, target: &Url) -> NewWindow {
    match target.scheme() {
        TOGGLE_SCHEME => NewWindow::TogglePalette,
        "http" | "https" if target.origin() == gitlab.origin() => NewWindow::Internal,
        "http" | "https" | "mailto" => NewWindow::External,
        _ => NewWindow::Ignore,
    }
}

/// `GITLAB_URL` wins over the config file's `{"url": "…"}`.
pub fn gitlab_url(env: Option<String>, config: Option<String>) -> Option<Url> {
    let from_config = config
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|json| json["url"].as_str().map(str::to_owned));
    env.into_iter()
        .chain(from_config)
        .find_map(|text| parse_gitlab_url(&text).ok())
}

/// The base address of a GitLab as typed by a person, ending in `/` so paths can be joined to it.
pub fn parse_gitlab_url(text: &str) -> Result<Url, &'static str> {
    const INVALID: &str = "Enter the address of your GitLab, such as https://gitlab.example.com.";
    let text = text.trim();
    let text = if text.contains("://") {
        text.to_owned()
    } else {
        format!("https://{text}")
    };
    let mut url = Url::parse(&text).map_err(|_| INVALID)?;
    if !matches!(url.scheme(), "http" | "https") || !url.username().is_empty() {
        return Err(INVALID);
    }
    if url.host_str() == Some("gitlab.com") {
        return Err("This app indexes everything you can see, so it can't work with gitlab.com.");
    }
    url.set_query(None);
    url.set_fragment(None);
    let path = format!("{}/", url.path().trim_end_matches('/'));
    url.set_path(&path);
    Ok(url)
}

/// Where the index says a page is, but never on another host.
pub fn resolve_path(gitlab: &Url, path: &str) -> Option<Url> {
    let url = gitlab.join(path).ok()?;
    (url.origin() == gitlab.origin()).then_some(url)
}

/// A project's sub-pages, by the name the palette uses.
pub fn project_page(name: &str) -> Option<&'static str> {
    Some(match name {
        "issues" => "/-/issues",
        "merge_requests" => "/-/merge_requests",
        "pipelines" => "/-/pipelines",
        "boards" => "/-/boards",
        "wiki" => "/-/wikis/home",
        _ => return None,
    })
}

/// A path in `folder` that doesn't overwrite an earlier download: `name (1).ext` and so on.
pub fn free_path(folder: &Path, name: &OsStr) -> PathBuf {
    let name = Path::new(name);
    let stem = name.file_stem().unwrap_or_default().to_string_lossy();
    let extension = name
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()));
    let extension = extension.unwrap_or_default();
    std::iter::once(folder.join(name))
        .chain((1..).map(|n| folder.join(format!("{stem} ({n}){extension}"))))
        .find(|path| !path.exists())
        .expect("endless candidates")
}

/// Palette rectangle `(x, y, width, height)` in logical pixels.
pub fn palette_rect(width: f64, height: f64) -> (f64, f64, f64, f64) {
    let w = (width - 32.0).clamp(1.0, 640.0);
    let h = (height - 32.0).clamp(1.0, 420.0);
    let x = ((width - w) / 2.0).max(0.0);
    let y = (height * 0.12).min((height - h).max(0.0));
    (x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    #[test]
    fn classifies_new_window_requests() {
        let gitlab = url("https://git.example.com");
        let cases = [
            ("gwa-palette://toggle", NewWindow::TogglePalette),
            ("https://git.example.com/a/b", NewWindow::Internal),
            ("https://example.com/", NewWindow::External),
            ("http://git.example.com/", NewWindow::External),
            ("file:///etc/passwd", NewWindow::Ignore),
        ];
        for (target, expected) in cases {
            assert_eq!(classify(&gitlab, &url(target)), expected, "{target}");
        }
    }

    #[test]
    fn picks_the_gitlab_url() {
        let config = Some(r#"{"url":"https://from.config"}"#.to_owned());
        let host = |env: Option<&str>, config| {
            gitlab_url(env.map(str::to_owned), config)?
                .host_str()
                .map(str::to_owned)
        };
        assert_eq!(
            host(Some("https://from.env"), config.clone()).unwrap(),
            "from.env"
        );
        assert_eq!(
            host(Some("ftp://nonsense"), config.clone()).unwrap(),
            "from.config"
        );
        assert_eq!(host(None, config).unwrap(), "from.config");
        assert_eq!(host(None, None), None);
    }

    #[test]
    fn tidies_typed_addresses() {
        let tidy = |text| parse_gitlab_url(text).map(String::from);
        assert_eq!(
            tidy(" git.example.com ").unwrap(),
            "https://git.example.com/"
        );
        assert_eq!(
            tidy("http://localhost:8080/git?a#b").unwrap(),
            "http://localhost:8080/git/"
        );
        for bad in [
            "",
            "ftp://x.example",
            "https://user:pw@x.example",
            "https://gitlab.com",
        ] {
            assert!(tidy(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn paths_cannot_leave_gitlab() {
        let gitlab = url("https://git.example.com");
        assert!(resolve_path(&gitlab, "/dashboard").is_some());
        assert!(resolve_path(&gitlab, "//evil.example/x").is_none());
    }

    #[test]
    fn downloads_never_overwrite() {
        let folder = std::env::temp_dir().join(format!("gwa-test-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let name = OsStr::new("log.txt");
        assert_eq!(free_path(&folder, name), folder.join("log.txt"));
        std::fs::write(folder.join("log.txt"), "").unwrap();
        assert_eq!(free_path(&folder, name), folder.join("log (1).txt"));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn palette_fits_inside_small_windows() {
        for (width, height) in [(1280.0, 800.0), (400.0, 300.0)] {
            let (x, y, w, h) = palette_rect(width, height);
            assert!(x >= 0.0 && y >= 0.0 && x + w <= width && y + h <= height);
        }
    }
}
