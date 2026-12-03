# apiward (`aw`)

> **보안 강화(계획 3) 전 단계 — 실제 운영 키 대신 테스트용 키로만 사용하세요.**
> 아직 Keychain 접근 제어(ACL), Touch ID 확인, 코드 서명이 없습니다. 같은 사용자 권한으로 도는 다른 프로세스가 Keychain의 키를 직접 읽는 것을 막지 못합니다. 이 단계에서는 키 보관과 프록시 흐름만 검증하세요.

apiward는 외부 API(OpenAI, Anthropic 등) 호출을 대신 보내 주는 macOS용 로컬 프록시입니다. 진짜 API 키는 로컬 데몬만 macOS Keychain에 보관하고, 앱(과 AI 에이전트)의 `.env`에는 아무 의미 없는 **가짜 토큰**과 프록시 주소만 둡니다. 앱이 유출되거나 `.env`가 커밋돼도 진짜 키는 나가지 않습니다.

```
앱 (.env: 가짜 토큰 + 프록시 주소)
   │  http://127.0.0.1:7777/openai/v1/...
   ▼
aw 데몬 ── 가짜 토큰 확인 → Keychain의 진짜 키로 교체 ──▶ api.openai.com
   ▲                                                         │
   └──────── 응답 (응답에 섞인 진짜 키는 가림 처리) ◀────────┘
```

## 빌드와 실행

Homebrew rustup을 쓰면 PATH에 먼저 추가합니다.

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
cargo build --release
./target/release/aw daemon run      # 터미널 하나를 열어 둔 채로 실행 (Ctrl-C로 종료)
```

- 프록시 기본 포트는 7777이며 `APIWARD_PORT`로 바꿀 수 있습니다 (`aw` 명령과 데몬 모두 같은 값을 써야 합니다).
- 설정과 호출 기록은 `APIWARD_HOME`(없으면 `~/.config/apiward`)에 저장됩니다.
- 다른 `aw` 명령은 데몬이 떠 있어야 동작합니다.

## 사용법

키 이름은 `서비스/이름` 형식입니다 (예: `openai/prod`).

| 명령 | 설명 |
| --- | --- |
| `aw add <NAME> [--skip-check]` | 키를 등록합니다. 키는 프롬프트로 입력하며, 등록 전에 유효한지 확인합니다 (`--skip-check`로 건너뜀). |
| `aw list` | 등록된 키 목록 |
| `aw show <NAME>` | 키 하나의 자세한 정보 (진짜 키는 표시하지 않음) |
| `aw check [NAME] [--all]` | 키가 아직 유효한지 서비스에 확인합니다. 이름이 없거나 `--all`이면 모든 키. |
| `aw link <NAME> [--env-file .env] [--host H] [--yes]` | 현재 폴더의 `.env`에 가짜 토큰과 base URL 두 줄을 씁니다. |
| `aw unlink <NAME> [--env-file .env]` | 연결을 끊고 `.env`에서 그 두 줄을 지웁니다. |
| `aw log [--key K] [--project P] [-n 50]` | 최근 호출 기록 |

### link

`aw link openai/prod`는 쓸 두 줄을 먼저 보여 주고 `[y/N]`로 확인합니다. 대화형 터미널이 아니면 `--yes`가 필요합니다.

- 호스트 기본값: 현재 폴더에 `.lerd.yaml`이 있으면(컨테이너 안에서 도는 Lerd 앱) `host.containers.internal`, 없으면 `127.0.0.1`.
- `--host`로 직접 지정할 수 있습니다.
- base URL은 `http://<host>:<port>/<서비스>` 뒤에 서비스별 접미사를 붙인 형태입니다.

## 내장 서비스

| id | 키 환경변수 | base URL 환경변수 | 쓰는 값 (`127.0.0.1:7777` 기준) |
| --- | --- | --- | --- |
| `openai` | `OPENAI_API_KEY` | `OPENAI_BASE_URL` | `http://127.0.0.1:7777/openai/v1` |
| `anthropic` | `ANTHROPIC_API_KEY` | `ANTHROPIC_BASE_URL` | `http://127.0.0.1:7777/anthropic` |
| `github` | `GITHUB_TOKEN` | `GITHUB_API_URL` | `http://127.0.0.1:7777/github` |
| `stripe` | `STRIPE_SECRET_KEY` | `STRIPE_API_BASE` | `http://127.0.0.1:7777/stripe` |
| `slack` | `SLACK_BOT_TOKEN` | `SLACK_API_URL` | `http://127.0.0.1:7777/slack/api` |

## 남는 한계

- 가짜 토큰을 가진 프로세스(에이전트 포함)는 프록시를 통해 API를 **호출할 수 있습니다.** 키를 훔칠 수는 없지만 비용은 쓸 수 있습니다. 호출 기록(`aw log`)과 한도로 보완합니다.
- 외부 API 키가 아닌 비밀값(`APP_KEY`, DB 비밀번호 등)은 다루지 않습니다.
- 서비스 쪽 유출, Mac 자체가 장악된 경우(관리자 권한 탈취 등)는 막지 못합니다.
- 사람이 macOS의 Keychain 접근 요청 창이나 Touch ID 창을 확인하지 않고 승인하면 막지 못합니다.
- base URL을 바꿀 수 없는 SDK와 HTTP가 아닌 프로토콜은 지원하지 않습니다.
- 압축된 업스트림 응답은 지원하지 않습니다. 업스트림에는 `accept-encoding: identity`를 보내며, 그래도 압축 응답이 오면 502로 거부합니다.
- 응답에서 진짜 키를 가리는 처리는 바이트가 정확히 일치할 때만 동작합니다. 키를 변형해서(인코딩, 쪼개기 등) 되돌려 주는 응답은 가리지 못합니다.
- 위 "보안 강화 전" 한계(Keychain ACL, Touch ID, 서명 없음)도 그대로 남아 있습니다.

## 아직 구현되지 않은 것

- 계획 2: `rotate`, `edit`, `rm`, `import`, `usage add`, `service add`, `lock`/`unlock`, `daemon install`(launchd 자동 실행)
- 계획 3: Touch ID 확인, Keychain 접근 제어(ACL), 코드 서명
