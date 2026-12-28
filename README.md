# gitlab-web-app

A desktop app for Linux and macOS that wraps a self-hosted GitLab and adds a fast "jump to" search.

Press Ctrl+K (Cmd+K on macOS) anywhere to find a project, group, issue or merge request by title, number or path.

| Type | To find |
| --- | --- |
| `login page` | Anything with those words in its title or path |
| `#123` or `!45` | An issue or merge request by number |
| `shop#123` | Issue 123 in a project whose path contains `shop` |
| nothing | What you opened recently |

Enter opens the selected result. Tab on a project lists its Issues, Merge requests, Pipelines, Boards and Wiki. Alt+Left and Alt+Right (Cmd+[ and Cmd+] on macOS) go back and forward.

## Setup

On first start, enter your GitLab's address and a personal access token with only the `read_api` scope. The token is kept in the system keychain (Secret Service on Linux) and is only used to read the search index. You sign in to GitLab itself in the window as usual; tick "Remember me" to stay signed in after closing the app.

The index holds everything you can see on that GitLab, so gitlab.com is not supported. It updates at launch and every 5 minutes. Deleted items, and ones you can no longer see, disappear with the weekly full sync, or when you choose "Sync everything again" in the settings.

`GITLAB_URL` overrides the configured address for one run.

## Install

- NixOS: `nix run github:markdlabrecque/gitlab-web-app`
- Other Linux and macOS: see the releases page.

## Develop

```sh
nix develop
bun install
cargo tauri dev
cd src-tauri && cargo test
```

`bun run tauri` does the same outside Nix; its prebuilt binary doesn't run on NixOS. After changing `bun.lock`, update `outputHash` in `flake.nix`.

The GitLab page is untrusted: it has no access to the app's commands, and its only signal is `window.open("gwa-palette://toggle")`. The palette is a separate local webview. Never commit real GitLab data; test fixtures are made up.

## Release

Pushing a `v*` tag builds everything and publishes a GitHub release. Bump the version in `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json` first.

This needs a GitHub environment named `release`, limited to `v*` tags and with required reviewers, holding these secrets:

| Secret | Value |
| --- | --- |
| `APPLE_CERTIFICATE` | Developer ID Application certificate (`.p12`), base64-encoded |
| `APPLE_CERTIFICATE_PASSWORD` | Its password |
| `APPLE_API_KEY_P8` | Contents of the App Store Connect API key file |
| `APPLE_API_KEY_ID` | The key's ID |
| `APPLE_API_ISSUER` | The issuer ID |

Also restrict who can create `v*` tags, and turn on secret scanning and push protection.
