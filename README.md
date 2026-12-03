# apiward (`aw`)

> **Early stage: use test keys only, not production keys.**
> Keychain access control (ACL), Touch ID confirmation and code signing are not implemented yet. Until they are, another process running as your user can read keys from the Keychain directly. For now, use apiward only to try out key storage and the proxy flow.

apiward is a local proxy for macOS that sends your external API calls (OpenAI, Anthropic and others) on your app's behalf. Only the local daemon holds the real API keys, in the macOS Keychain. Your app's `.env`, and any AI coding agent that reads it, only ever sees a meaningless **placeholder token** and the proxy's address. If the app leaks or `.env` gets committed, the real key stays put.

```
app (.env: placeholder token + proxy URL)
   │  http://127.0.0.1:7777/openai/v1/...
   ▼
aw daemon ── check placeholder → swap in real key from Keychain ──▶ api.openai.com
   ▲                                                                  │
   └────────── response (any real key in it is redacted) ◀────────────┘
```

## Build and run

If you installed Rust with Homebrew's rustup, add it to your PATH first.

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
cargo build --release
./target/release/aw daemon run      # keep this terminal open; Ctrl-C to stop
```

- The proxy listens on `127.0.0.1:7777` by default. Change the port with `APIWARD_PORT` or `aw daemon run --port`. The `aw` commands and the daemon must use the same port.
- Settings and the call log are stored in `APIWARD_HOME` (default `~/.config/apiward`).
- Every other `aw` command needs the daemon to be running.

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
- It can't protect you if you approve a macOS Keychain or Touch ID prompt without reading it.
- SDKs that can't change their base URL, and non-HTTP protocols, aren't supported.
- Compressed upstream responses aren't supported. The proxy asks upstream for `accept-encoding: identity` and refuses a compressed response with a 502.
- Redaction matches the key's exact bytes: the full key, and the first 16 characters of keys 20 characters or longer, even across stream chunks. A response that returns the key encoded differently (for example JSON-escaped) won't be redacted.
- The early-stage limits above (no Keychain ACL, no Touch ID, no code signing) still apply.

## Not implemented yet

- Plan 2: `rotate`, `edit`, `rm`, `import`, `usage add`, `service add` (custom services)
- Plan 3: Touch ID confirmation, Keychain access control (ACL), code signing, `lock`/`unlock`, `daemon install` (run at login with launchd)
