# apiward

> **Early stage: use test keys only, not production keys.**
> macOS only for now. This is an unsigned development build. Human confirmation (for example Touch ID) is not implemented yet, so a process running as your user can still delete keys or register new ones through the daemon. It can't read key values. Until confirmation lands, use apiward only to try out key storage and the proxy flow.

apiward is a local proxy for macOS that sends your external API calls (OpenAI, Anthropic and others) on your app's behalf. Only the daemon holds the real API keys. It runs as its own macOS account, `_apiward`, and keeps them in an encrypted vault that only that account can read. Your app's `.env`, and any AI coding agent that reads it, only ever sees a meaningless **placeholder token** and the proxy's address. If the app leaks or `.env` gets committed, the real key stays put.

```
app (.env: placeholder token + proxy URL)
   │  http://127.0.0.1:7777/openai/v1/...
   ▼
apiward daemon (account _apiward) ── check placeholder → swap in real key from the vault ──▶ api.openai.com
   ▲                                                                                      │
   └────────────────── response (any real key in it is redacted) ◀────────────────────────┘
```

## Install

If you installed Rust with Homebrew's rustup, add it to your PATH first. You also need Node.js and npm.

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
npm --prefix crates/apiward-app/ui ci
(cd crates/apiward-app && npm --prefix ui exec -- tauri build)
cargo build --release -p apiward-daemon
sudo ./target/release/apiward-daemon install --app target/release/bundle/macos/apiward.app
```

Build the app with the Tauri CLI (`tauri build`). A plain `cargo build --release` of the app is not an app bundle; use `tauri build`. The Tauri build only builds; it installs nothing. It leaves the app at `target/release/bundle/macos/apiward.app`.

`sudo apiward-daemon install` needs administrator rights and does this:

- copies the `apiward-daemon` binary to `/usr/local/libexec/apiward/apiward-daemon`, where your own account can't modify it;
- copies the app to `/usr/local/libexec/apiward/apiward.app`, also owned by root, and checks it again as root;
- creates the `_apiward` account if it doesn't exist;
- creates the data folder `/Library/Application Support/apiward` (owned by `_apiward`);
- creates the log file `/Library/Logs/apiward.log` (owned by `_apiward`);
- registers and starts the launchd daemon `dev.apiward.daemon`, which runs at boot as `_apiward`;
- registers a launch agent so the app starts at login, and starts it for you;
- adds you (the user who ran `sudo`) to the users allowed to use the daemon;
- removes the `aw` link and binary that older installs left behind.

Notes:

- Build and install in one go, as above, and don't let an AI agent touch `target/` in between. Root copies whatever is there. `apiward-daemon install` refuses a debug build.
- The install refuses to continue if any folder on the path to `/usr/local/libexec/apiward` (including `/usr/local`) or `/Library/Logs` isn't owned by root, is writable by anyone else, or is a symlink. This can happen on Intel Macs, where Homebrew owns `/usr/local`.
- To upgrade, build again and rerun the install command. Your keys and data are kept.
- The proxy listens on `127.0.0.1:7777` by default. The port and the list of allowed users are in `/Library/Application Support/apiward/config.toml`. Only root and `_apiward` can change that file, so edit it with sudo, then restart the daemon: `sudo launchctl kickstart -k system/dev.apiward.daemon`. A user you remove from the list can no longer use the daemon, and their placeholder tokens stop working.
- The app talks to the daemon through a socket and refuses to talk to a socket that `_apiward` doesn't own, so a fake daemon can't collect the keys you type into the app. The daemon only serves users listed in `config.toml`, and each user only sees their own keys.

## Use

Open apiward from the key icon in the menu bar. From there you can:

- register a key. You paste the key into a window you opened yourself, then enter the issue date, an optional expiry date and a memo. The key is checked against the service before it is stored. The clipboard is cleared if it still holds the key;
- link a project. Pick the project folder. The app shows the two lines it will write to `.env` (the placeholder token and the base URL) and asks you to confirm;
- check a key, rotate it, edit its dates and memo, or remove it;
- see recent calls and per-key usage in the call log;
- get notifications.

Key names use the form `service/label`, for example `openai/prod`.

apiward never asks for a key in a notification or pop-up. The key field only appears in a window you opened yourself.

Linking a project:

- Default host: `host.containers.internal` if the folder has a `.lerd.yaml` (a Lerd app running in a container), otherwise `127.0.0.1`.
- The base URL is `http://<host>:<port>/<service>` plus the service's suffix (see below).
- An existing `.env` keeps its file permissions, and a symlinked `.env` stays a symlink.

Notifications:

| Notification | When | How often |
| --- | --- | --- |
| Key expires soon | 14, 7 and 1 days before expiry, and on the expiry day | Once per key, expiry date and step |
| Key rejected | A check says the service no longer accepts the key | Once per check |
| Call limit | apiward's own rate limit (429) is hit | Once per key, project and day |
| More calls than usual | Today's calls are at least 5 times the daily average of the previous 7 days, and at least 100 | Once per key and day |

While the app is running, it checks all keys when the last automatic check is more than 24 hours old.

## Uninstall

```sh
sudo apiward-daemon uninstall [--purge]
```

This stops the daemon and removes the installed binary, the installed app and the launchd entries, but keeps your data. `--purge` also deletes all keys and data, the log file and the `_apiward` account. It asks you to type `purge` first. Plan 4b will move this into a button in the app.

Other logged-in users keep the menu bar app running until they log out.

## Built-in services

| id | Key variable | Base URL variable | Value written (for `127.0.0.1:7777`) |
| --- | --- | --- | --- |
| `openai` | `OPENAI_API_KEY` | `OPENAI_BASE_URL` | `http://127.0.0.1:7777/openai/v1` |
| `anthropic` | `ANTHROPIC_API_KEY` | `ANTHROPIC_BASE_URL` | `http://127.0.0.1:7777/anthropic` |
| `github` | `GITHUB_TOKEN` | `GITHUB_API_URL` | `http://127.0.0.1:7777/github` |
| `stripe` | `STRIPE_SECRET_KEY` | `STRIPE_API_BASE` | `http://127.0.0.1:7777/stripe` |
| `slack` | `SLACK_BOT_TOKEN` | `SLACK_API_URL` | `http://127.0.0.1:7777/slack/api` |

Each key is only ever sent to its own service's HTTPS host. Nothing in a request (path, `Host` header, redirects, proxy environment variables) can send it anywhere else.

## Known limits

- Any process that has a placeholder token, AI agents included, **can make API calls** through the proxy. It can't steal the key, but it can spend your quota. Use the call log in the app and the per-token rate limits (fixed at 120 per minute and 5,000 per day for now) to keep an eye on it.
- apiward only handles keys for external APIs. Secrets your app uses itself, such as `APP_KEY` or database passwords, are out of scope.
- It can't protect against a leak on the service's side, or against a compromised Mac (for example, an attacker with admin rights).
- SDKs that can't change their base URL, and non-HTTP protocols, aren't supported.
- Compressed upstream responses aren't supported. The proxy asks upstream for `accept-encoding: identity` and refuses a compressed response with a 502.
- Redaction matches the key's exact bytes: the full key, and the first 16 characters of keys 20 characters or longer, even across stream chunks. A response that returns the key encoded differently (for example JSON-escaped) won't be redacted.
- Anything that can read your clipboard, or watch your screen or keystrokes, can capture a key while you enter it. An AI agent running as you may be able to do this. Enter keys only in the window you opened yourself.
- If your account has passwordless `sudo`, an AI agent running as you can become an administrator too, and apiward can't stop that.
- An administrator (root) can always read the vault.
- This build is unsigned. Install gives the app an ad-hoc signature with the hardened runtime, which keeps other processes from injecting code into it or attaching a debugger, but no Apple Developer ID: macOS doesn't vouch for who built it, and Gatekeeper and notarization checks don't apply. Signing and notarization come in Plan 4b.
- The app lives in `/usr/local/libexec/apiward`, so Spotlight and Launchpad may not show it. To open it again, log out and back in, or run `open /usr/local/libexec/apiward/apiward.app`.
- A fake window or notification can imitate apiward. apiward never asks for a key in a notification or pop-up. Enter keys only in a window you opened from the menu bar icon.
- An agent running as your user can send management requests to the daemon, just as the app does. Until human confirmation is added (Plan 5), it can delete keys or register new ones. It can also replace a key's value with one it controls, so your linked projects' traffic goes to another account, and clear the reminder to revoke the old key. It still can't read key values.

## Not implemented yet

apiward supports macOS only for now.

- Plan 4b: signed and notarized installer (needs the Apple Developer account), and uninstall from the app
- Plan 5: security hardening (human confirmation, `lock`/`unlock`)
- Plan 6: Linux
- Plan 7: Windows
- Later: custom services (`service add`/`service edit`), `import`, and recording where a key is used by hand
