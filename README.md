# apiward (`aw`)

> **Early stage: use test keys only, not production keys.**
> macOS only for now. Human confirmation (for example Touch ID) is not implemented yet, so a process running as your user can still delete keys or register new ones through the daemon. It can't read key values. Until confirmation lands, use apiward only to try out key storage and the proxy flow.

apiward is a local proxy for macOS that sends your external API calls (OpenAI, Anthropic and others) on your app's behalf. Only the daemon holds the real API keys. It runs as its own macOS account, `_apiward`, and keeps them in an encrypted vault that only that account can read. Your app's `.env`, and any AI coding agent that reads it, only ever sees a meaningless **placeholder token** and the proxy's address. If the app leaks or `.env` gets committed, the real key stays put.

```
app (.env: placeholder token + proxy URL)
   │  http://127.0.0.1:7777/openai/v1/...
   ▼
aw daemon (account _apiward) ── check placeholder → swap in real key from the vault ──▶ api.openai.com
   ▲                                                                                      │
   └────────────────── response (any real key in it is redacted) ◀────────────────────────┘
```

## Install

If you installed Rust with Homebrew's rustup, add it to your PATH first.

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
cargo build --release && sudo ./target/release/aw install
```

`sudo aw install` needs administrator rights and does this:

- copies the `aw` binary to `/usr/local/libexec/apiward/aw`, where your own account can't modify it;
- links `/usr/local/bin/aw` to that copy (a root-owned symlink). If `/usr/local/bin/aw` already exists and is anything else, the install stops and leaves it alone;
- creates the `_apiward` account if it doesn't exist;
- creates the data folder `/Library/Application Support/apiward` (owned by `_apiward`);
- creates the log file `/Library/Logs/apiward.log` (owned by `_apiward`);
- registers and starts the launchd daemon `dev.apiward.daemon`, which runs at boot as `_apiward`;
- adds you (the user who ran `sudo`) to the users allowed to use the daemon.

Notes:

- Build and install in one go, as above, and don't let an AI agent touch `target/` in between. Root copies whatever binary is there. `aw install` refuses a debug build.
- The install refuses to continue if any folder on the path to `/usr/local/libexec/apiward` or `/usr/local/bin` (including `/usr/local`), or `/Library/Logs`, isn't owned by root, is writable by anyone else, or is a symlink. This can happen on Intel Macs, where Homebrew owns `/usr/local`.
- After installing, run `aw` as `/usr/local/bin/aw`, the installed copy (make sure `which aw` prints that path), not `./target/release/aw` or a copy in `~/.cargo/bin`. Your own account, and so an AI agent running as you, can replace those copies, and a replaced `aw` can capture the key you type at `aw add`. `aw add` prints a warning when an unmodified `aw` runs from somewhere other than the installed copy; a malicious replacement will not warn you, so check the path yourself.
- To upgrade, build again and rerun `sudo aw install`. Your keys and data are kept.
- `sudo aw uninstall` stops the daemon and removes the binary, the `/usr/local/bin/aw` link (only if it is apiward's) and the launchd entry, but keeps your data. `sudo aw uninstall --purge` also deletes all keys and data, the log file and the `_apiward` account. It asks you to type `purge` first.
- After installing, `aw` commands run as you, without sudo. The proxy listens on `127.0.0.1:7777` by default. The port and the list of allowed users are in `/Library/Application Support/apiward/config.toml`. Only root and `_apiward` can change that file, so edit it with sudo, then restart the daemon: `sudo launchctl kickstart -k system/dev.apiward.daemon`. A user you remove from the list can no longer use the daemon, and their placeholder tokens stop working.
- `aw` talks to the daemon through a socket and refuses to talk to a socket that `_apiward` doesn't own, so a fake daemon can't collect the keys you type into the installed `aw`. That doesn't help if the `aw` you run has itself been replaced (see the note above and Known limits). The daemon only serves users listed in `config.toml`, and each user only sees their own keys.

## Usage

Key names use the form `service/label`, for example `openai/prod`.

| Command | What it does |
| --- | --- |
| `aw add <NAME> [--skip-check]` | Registers a key. You paste the key at a hidden prompt, then enter the issue date, an optional expiry date and a memo. The key is checked against the service before it is stored (skip with `--skip-check`). The clipboard is cleared if it still holds the key. |
| `aw list` | Lists registered keys: age, days until expiry, last check result. |
| `aw show <NAME>` | Shows one key's details and history. The real key is never shown. |
| `aw check [NAME] [--all]` | Asks the service whether the key still works. With no name, or with `--all`, checks every key. Exits with code 1 if any key fails. |
| `aw link <NAME> [--env-file .env] [--host H] [--yes]` | Issues a placeholder token for the current folder and writes two lines to `.env`: the token and the base URL. |
| `aw unlink <NAME> [--env-file .env]` | Revokes the folder's placeholder token and removes those two lines from `.env`. |
| `aw log [--key K] [--project P] [-n 50]` | Shows recent proxied calls. |

### link

`aw link openai/prod` shows the two lines it will write and asks `[y/N]`. Outside an interactive terminal you must pass `--yes`.

- Default host: `host.containers.internal` if the current folder has a `.lerd.yaml` (a Lerd app running in a container), otherwise `127.0.0.1`.
- Use `--host` to set it yourself.
- The base URL is `http://<host>:<port>/<service>` plus the service's suffix (see below).
- An existing `.env` keeps its file permissions, and a symlinked `.env` stays a symlink.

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

- Any process that has a placeholder token, AI agents included, **can make API calls** through the proxy. It can't steal the key, but it can spend your quota. Use the call log (`aw log`) and the per-token rate limits (fixed at 120 per minute and 5,000 per day for now) to keep an eye on it.
- apiward only handles keys for external APIs. Secrets your app uses itself, such as `APP_KEY` or database passwords, are out of scope.
- It can't protect against a leak on the service's side, or against a compromised Mac (for example, an attacker with admin rights).
- SDKs that can't change their base URL, and non-HTTP protocols, aren't supported.
- Compressed upstream responses aren't supported. The proxy asks upstream for `accept-encoding: identity` and refuses a compressed response with a 502.
- Redaction matches the key's exact bytes: the full key, and the first 16 characters of keys 20 characters or longer, even across stream chunks. A response that returns the key encoded differently (for example JSON-escaped) won't be redacted.
- Anything that can change your shell setup or `PATH` (for example `~/.zshrc`, an alias, or a folder early in `PATH`), or read your clipboard, can capture a key while you enter it. An AI agent running as you can do both. Type `/usr/local/bin/aw add` in a terminal you trust, and clear the clipboard after pasting (`aw add` clears it if it still holds the key).
- If your account has passwordless `sudo`, an AI agent running as you can become an administrator too, and apiward can't stop that.
- An administrator (root) can always read the vault.
- Until human confirmation is added (Plan 5), an agent running as your user can delete keys or register new ones through the daemon. It can also replace a key's value with one it controls, so your linked projects' traffic goes to another account, and clear the reminder to revoke the old key. It still can't read key values.

## Not implemented yet

apiward supports macOS only for now.

- Plan 4a: macOS GUI app (menu bar, notifications, windows)
- Plan 4b: signed and notarized installer (needs the Apple Developer account)
- Plan 5: security hardening (human confirmation, `lock`/`unlock`)
- Plan 6: Linux
- Plan 7: Windows
- Later: custom services (`service add`/`service edit`), `import`, and recording where a key is used by hand

The daemon can already rotate, edit and remove keys and report usage stats, but there are no `aw` commands for these. The GUI will cover them, and the `aw` commands will be removed once it does.
