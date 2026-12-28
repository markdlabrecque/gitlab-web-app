//! The API token, kept in the system keychain. These calls can block on an unlock prompt.

use keyring::{Entry, Error};
use url::Url;

const SERVICE: &str = "com.markdlabrecque.gitlab-web-app";

fn entry(gitlab: &Url) -> Result<Entry, String> {
    Entry::new(SERVICE, gitlab.as_str()).map_err(describe)
}

fn describe(error: Error) -> String {
    format!("The system keychain isn't available. {error}")
}

pub fn load(gitlab: &Url) -> Result<Option<String>, String> {
    match entry(gitlab)?.get_password() {
        Ok(token) => Ok(Some(token)),
        Err(Error::NoEntry) => Ok(None),
        Err(error) => Err(describe(error)),
    }
}

pub fn save(gitlab: &Url, token: &str) -> Result<(), String> {
    entry(gitlab)?.set_password(token).map_err(describe)
}
