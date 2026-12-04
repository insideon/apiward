# apiward 계획 4a: macOS GUI 앱 (서명 없음) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 터미널 없이 키 등록·확인·교체·수정·삭제·프로젝트 연결·호출 기록·알림을 쓰는 메뉴 막대 앱을 만들고, `aw` 사용자 명령어를 없앤다.

**Architecture:**
- 크레이트를 워크스페이스로 나눈다.
  - `apiward-core`: 앱과 데몬이 함께 쓰는 프로토콜, 모델, 소켓 클라이언트.
  - `apiward-daemon`: 데몬, 프록시, 설치. 실행 파일 이름은 `apiward-daemon`.
  - `apiward-app`: Tauri 2 앱.
- 앱의 Rust 쪽만 관리 소켓과 대화한다. 웹 화면(Svelte)은 앱 명령을 부르고 결과만 받는다.
- 알림 규칙, 메뉴 막대 요약, 키 상태는 Rust의 순수 함수로 만들어 테스트한다.

**Tech Stack:**
- 기존: Rust 2024, tokio, serde, zeroize, nix
- Tauri 2.x, 플러그인 `tauri-plugin-notification`, `tauri-plugin-dialog`, `tauri-plugin-opener`
- 웹 화면: Svelte 5 + Vite + TypeScript. 검사는 `svelte-check`. 라우터 없이 hash 경로를 쓴다.
- Node 22, npm

**Spec:** `docs/superpowers/specs/2026-12-04-apiward-gui-design.md` (바탕 문서: `2026-12-03-apiward-design.md`)

**Branch:** `plan-4a-gui-macos`. 계획 2와 3이 아직 머지 전이라 `plan-3-key-management`에서 딴다.

## Global Constraints

- 사용자에게 보이는 문구, 코드 주석, README는 영어로 쓴다. 계획과 스펙 문서는 한국어로 둔다.
- 키 값이 남으면 안 되는 곳:
  - 화면 재표시
  - 오류 문구
  - 앱 로그와 stdout/stderr
  - 웹 화면 저장소(localStorage, sessionStorage, IndexedDB, Svelte store)
  - 앱 설정이나 상태 파일
  - 클립보드 잔류
- Rust 쪽 앱 명령은 키를 `Zeroizing<String>`으로 바로 역직렬화한다. 웹 화면은 `invoke` 직후 입력칸 값을 `""`로 지운다. 결과가 성공이든 실패든 지운다.
- 관리 소켓 요청은 항상 `apiward_core::ipc::send_checked`를 거친다. 상대가 `_apiward`인지 확인하지 않고 보내는 경로는 없다.
- 웹 화면은 앱에 묶인 파일만 연다. 원격 URL은 열지 않는다.
- 외부 링크는 Rust가 기본 제공 서비스의 `issue_page`만 OS 브라우저로 연다. 웹 화면은 URL을 넘기지 못한다.
- 웹 화면에는 플러그인 권한을 하나도 주지 않는다. 폴더 선택, 알림, 링크 열기는 모두 Rust 쪽 명령 안에서 한다.
- apiward는 알림이나 팝업으로 키 입력을 요구하지 않는다. 키 입력칸은 사용자가 연 창 안에만 둔다. 아래 문구를 첫 실행 안내, 키 입력 화면, README에 그대로 쓴다.
  - "apiward never asks for a key in a notification or pop-up."
- 알림 기준:

  | 알림 | 기준 | 횟수 |
  |---|---|---|
  | 만료 임박 | 만료 14, 7, 1일 전과 만료 당일(0) | 같은 키, 같은 만료일, 같은 단계는 한 번 |
  | 키 거부 | `last_check.status == Invalid` | 확인 한 번당 한 번 |
  | 호출 한도 | apiward 자체 429 | 키·프로젝트·날짜당 한 번 |
  | 평소보다 많은 호출 | 오늘 호출 ≥ 직전 7일 일평균 × 5 이고 ≥ 100 | 키·날짜당 한 번 |

- 자동 확인은 앱이 켜져 있을 때만 한다. 마지막 자동 확인에서 24시간이 지나면 `Check { name: None }`을 보낸다.
- 서브에이전트가 하지 말아야 할 것:
  - `sudo`, `launchctl` 쓰기, `dscl` 쓰기
  - `apiward-daemon install`/`uninstall` 실행
  - 시스템 경로 chown
  - 실제 운영 키 사용. 테스트는 가짜 데몬이나 wiremock으로 한다.
- 기존 의존성 버전은 그대로 둔다. Tauri는 2.x 최신 안정판을 쓴다.

## Review Focus

1. **데몬이 없을 때.** 미설치, 데몬 꺼짐, 허용되지 않은 사용자인 경우에도 앱이 죽지 않아야 한다. 창에는 원인 문구 한 화면을 보여 주고, 메뉴 막대에는 회색 아이콘과 원인 한 줄을 보여 준다. 테스트는 Task 4 `api_maps_unreachable_daemon`, Task 7 `tray_shows_daemon_problem`.
2. **키 등록이나 교체가 실패할 때.** 확인 실패, 보낼 수 없는 문자, 같은 키 같은 경우다. 오류 문구에 키 값이 없어야 하고, 앱 상태 파일에도 키 값이 없어야 한다. 테스트는 Task 5 `add_failure_never_echoes_secret`.
3. **프로젝트 연결에서 `.env`를 쓰지 못할 때.** 데몬 Link는 성공했는데 `.env` 쓰기가 실패하면(읽기 전용 폴더 등), 새로 만든 연결이면 Unlink로 되돌리고 토큰은 어디에도 보여 주지 않는다. 테스트는 Task 5 `link_rolls_back_when_env_write_fails`.
4. **Mac이 잠자다 깨서 단계를 건너뛸 때.** 남은 일수가 7에서 바로 5가 되는 경우다. 지나간 단계 중 가장 가까운 것을 한 번 알리고, 이미 알린 단계는 다시 알리지 않는다. 테스트는 Task 6 `expiry_stage_after_sleep`.
5. **알림이 한꺼번에 많을 때.** 한 번에 알릴 것이 3개를 넘으면 2개만 알리고 나머지는 "N more items need attention" 한 개로 묶는다. 묶인 것도 알린 것으로 기록한다. 테스트는 Task 6 `burst_is_capped`.

---

### Task 1: 호출 기록 상한·로테이션·스트리밍 읽기

후속 항목 "계획 4a 착수 전 필수"에 해당한다.

**Files:**
- Modify: `src/calllog.rs`, `src/proxy.rs`
- Test: `src/calllog.rs` (unit), `tests/proxy.rs`

**Interfaces:**
- Produces:
  - `CallLog::open_with_limit(dir: &Path, max_bytes: u64) -> io::Result<CallLog>`. `open`은 `DEFAULT_MAX_BYTES = 10 * 1024 * 1024`를 쓴다.
  - 파일 구성은 `calls.jsonl`, `calls.jsonl.1`, `calls.jsonl.2`다. 최대 3개라서 상한은 약 30MB다.
  - `read`와 `read_since`는 `BufReader::lines()`로 `.2`, `.1`, 현재 파일 순서로 스트리밍한다. 소유자를 거른 뒤에만 메모리에 담는다.
- `proxy`: 거절 기록은 토큰마다 1분에 최대 `REFUSED_LOG_PER_MIN = 60`개만 쓴다. 넘는 것은 기록하지 않지만 응답은 그대로 돌려준다.

- [ ] **Step 1: Write failing tests**
  - `calllog::tests::rotates_when_over_limit`
    - `max_bytes = 2000`으로 열고 레코드 40개를 append한다.
    - `calls.jsonl.1`이 있어야 하고, 어떤 파일도 2000 + 한 줄 길이를 넘지 않아야 한다.
    - `read(&LogFilter::default() owner 포함, 1000)`은 최신순이고, 가장 오래된 일부가 빠질 수 있어야 한다.
    - 개수는 `.2`가 지워진 만큼 줄어야 한다. 정확한 값은 `> 0`이고 `<= 40`이다.
  - `calllog::tests::read_since_spans_rotated_files`
    - 로테이션이 일어나도록 append한다.
    - `read_since(owner, epoch)`가 모든 남은 파일의 레코드를 시간순으로 돌려줘야 한다.
  - `calllog::tests::third_rotation_drops_oldest`
    - `.2`가 이미 있는 상태에서 로테이션이 한 번 더 일어나면, 옛 `.2` 내용이 사라져야 한다.
  - `tests/proxy.rs::refused_logging_is_capped_per_token`
    - 분당 한도가 1인 토큰으로 요청 70번을 보낸다.
    - 응답은 1번째가 200, 나머지가 429여야 한다.
    - 로그의 refused 레코드는 정확히 60개여야 한다.
- [ ] **Step 2:** `cargo test calllog refused_logging` → FAIL.
- [ ] **Step 3: Implement.**
  - append 전에 현재 파일 크기 + 새 줄이 `max_bytes`를 넘으면 로테이션한다.
  - 로테이션은 `.2`를 지우고 `.1`→`.2`, 현재→`.1`로 rename하고 새 파일을 만든다. 파일 모드는 기존과 같다.
  - 같은 프로세스 안의 동시 append는 기존 잠금 방식을 따른다.
  - 거절 상한은 `ProxyState`에 `Mutex<HashMap<String /*token*/, (minute: i64, count: u32)>>`로 둔다.
- [ ] **Step 4:** `cargo test`, `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check` 통과.
- [ ] **Step 5: Commit.**
  - 후속 문서의 해당 항목에 "(계획 4a에서 해결)"을 표시한다.
  - 메시지: `fix: cap and rotate the call log, stream reads, cap refused-request logging`

### Task 2: 워크스페이스 분리와 `apiward-daemon` 실행 파일

**Files:**
- Create:
  - `Cargo.toml` (workspace)
  - `crates/apiward-core/{Cargo.toml,src/lib.rs}`
  - `crates/apiward-daemon/{Cargo.toml,src/main.rs}`
- Move (`git mv`):
  - `src/*`와 `tests/*`를 알맞은 크레이트로 옮긴다.
  - `src/cli/install.rs`의 설치/제거/실행 진입점은 `crates/apiward-daemon/src/main.rs`로 간다.
- Modify: `platform/macos_install.rs`의 `BINARY_PATH`, `launchd_plist`, link 단계

**Interfaces:**
- **`apiward-core`가 가져가는 모듈:**
  - `model`, `ipc`, `services`, `dotenv`, `clipboard`, `stats`
  - `calllog`에서는 `CallRecord`, `LogFilter` 타입만
  - `paths`에서는 `client_socket`, `write_atomic`, `ensure_dir`
  - `platform::macos`에서는 `service_account`, `lookup_uid`, `current_uid`, `system_paths`
- **나머지는 모두 `apiward-daemon`으로 간다.** 여기에는 `CallLog` 저장소와 `cli`가 포함된다. `cli`는 Task 12까지 남는다.
- **`apiward-core`의 의존성 제한:** `cargo tree -p apiward-core -e normal`에 `axum`, `reqwest`, `tokio`, `chacha20poly1305`, `clap`이 나오면 안 된다.
- **`apiward-daemon` 실행 파일**
  - 서브커맨드: `install`, `uninstall [--purge]`, 숨긴 `run`.
  - `run`은 지금의 `aw daemon run`이다.
  - debug 빌드로 install하면 거절하는 동작은 그대로 둔다.
- **임시로 남는 `aw` 실행 파일**
  - 같은 크레이트의 두 번째 bin으로, 사용자 명령(`add`, `list`, `show`, `check`, `link`, `unlink`, `log`)만 남는다.
  - `install`, `uninstall`, `daemon` 서브커맨드는 `aw`에서 뺀다.
- **설치 경로 변경**
  - `BINARY_PATH = /usr/local/libexec/apiward/apiward-daemon`.
  - plist `ProgramArguments`는 `[BINARY_PATH, "run"]`.
- **설치와 업그레이드**
  - `/usr/local/bin/aw` 링크를 더 이상 만들지 않는다.
  - 대신 `RemoveSymlink { path: /usr/local/bin/aw, target: /usr/local/libexec/apiward/aw }`로 옛 링크를 지운다. 우리 링크일 때만 지운다.
  - 옛 `/usr/local/libexec/apiward/aw` 파일은 `Remove`로 지운다.
  - 제거(uninstall)도 같은 두 단계를 갖는다.

- [ ] **Step 1: Write failing tests** (`macos_install` 단위 테스트를 고친다)
  - `install_steps_use_daemon_binary`
    - plist에 `/usr/local/libexec/apiward/apiward-daemon`과 `run`이 들어 있어야 한다.
    - `CheckLinkFree`나 `Symlink` 단계가 없어야 한다.
    - `RemoveSymlink`(옛 aw)와 `Remove(/usr/local/libexec/apiward/aw)`가 bootstrap보다 앞에 있어야 한다.
  - `tests/cli.rs`의 install/uninstall 관련 테스트는 `apiward-daemon` bin을 대상으로 옮긴다.
    - `cargo_bin("apiward-daemon")`로 `install`을 debug 빌드에서 실행하면 거절되어야 한다.
    - 이때 기존 메시지는 그대로다.
- [ ] **Step 2:** `cargo test --workspace` → FAIL (컴파일 또는 단언).
- [ ] **Step 3: Implement.**
  - 파일은 `git mv`로 옮긴다.
  - 경로는 `use apiward_core::…`로 바꾼다.
  - `crates/apiward-daemon`에서 core 타입을 쓰기 쉽게 `pub use apiward_core::{model, ipc, services, …}`를 둔다. 이렇게 하면 기존 `crate::model` 경로를 최소한으로만 고쳐도 된다.
  - `.gitignore`의 `target/`는 그대로 둔다.
- [ ] **Step 4:** 아래가 모두 통과해야 한다.
  - `cargo test --workspace`
  - `cargo test --workspace --release`
  - `cargo clippy --workspace --all-targets -- -D warnings`
  - `cargo fmt --all --check`
  - `cargo tree -p apiward-core -e normal | grep -E "axum|reqwest|tokio|chacha|clap"` 결과가 비어 있음
- [ ] **Step 5: Commit.** `refactor: split into apiward-core and apiward-daemon; daemon binary is apiward-daemon`

### Task 3: core에 앱용 클라이언트와 연결 도우미

**Files:**
- Create: `crates/apiward-core/src/client.rs`, `crates/apiward-core/src/link.rs`
- Modify: `crates/apiward-daemon/src/cli/{mod.rs,link.rs}` (core 함수를 쓰도록)

**Interfaces:**
- Produces (`apiward_core::client`):
  ```rust
  pub enum ClientError { NotInstalled, NotRunning, NotAllowed(String), Daemon(String), Io(String) }
  impl Display  // 아래 문구
  pub fn call(req: &Request) -> Result<Response, ClientError>   // system socket + send_checked
  pub fn call_at(socket: &Path, expected_uid: Option<u32>, req: &Request) -> Result<Response, ClientError>
  ```
  - 문구:
    - `NotInstalled` → "apiward is not installed."
    - `NotRunning` → "The apiward daemon is not running."
    - `NotAllowed(m)`, `Daemon(m)`, `Io(m)` → `m` 그대로.
  - 분류:
    - `Response::Error { message }`가 "this user is not allowed to use apiward"로 시작하면 `NotAllowed`, 아니면 `Daemon`.
    - 연결 실패는 `cli::unreachable_means_not_installed`와 같은 규칙으로 `NotInstalled`/`NotRunning`으로 나눈다. plist 파일이 있으면 `NotRunning`이다.
- Produces (`apiward_core::link`):
  - `CONTAINER_HOST`, `host_for(dir, explicit) -> String`, `base_url(svc, host, port) -> String`, `preview_lines(svc, host) -> [String; 2]`
  - 모두 `cli/link.rs`에서 옮긴다.
  - `preview_lines`는 `["OPENAI_API_KEY=<placeholder token>", "OPENAI_BASE_URL=http://127.0.0.1:<port>/openai/v1"]` 꼴이다.
  - `pub fn env_path(project: &Path) -> PathBuf`는 `project.join(".env")`.
- CLI의 `call()`과 `link`/`unlink`는 이 함수들을 쓰도록 바꾸고, 동작은 그대로 둔다.

- [ ] **Step 1: Write failing tests**
  - `client::tests::maps_errors`
    - 없는 소켓 경로에 `expected_uid = None`이면 `NotInstalled`여야 한다.
    - 가짜 소켓 서버가 `Response::Error{"this user is not allowed to use apiward"}`를 주면 `NotAllowed`여야 한다.
    - 다른 메시지는 `Daemon`이어야 한다.
    - 가짜 서버는 기존 ipc 테스트의 방식을 따른다.
  - `link::tests::preview_lines_hide_port_and_token`
    - openai에 `127.0.0.1`이면 위 두 줄이 정확히 나와야 한다.
  - 기존 `lerd_projects_use_container_host`, `base_url_uses_suffix`는 core로 옮긴다.
- [ ] **Step 2:** `cargo test -p apiward-core` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** workspace 전체 test, clippy, fmt 통과.
- [ ] **Step 5: Commit.** `refactor: move the socket client and link helpers into apiward-core`

### Task 4: Tauri 앱 뼈대, 읽기 명령, 메뉴 막대 기본

**Files:**
- Create `crates/apiward-app/`:
  - `Cargo.toml`, `build.rs`, `tauri.conf.json`
  - `capabilities/main.json`
  - `icons/` (앱 아이콘, `tray-normal.png`, `tray-warn.png`, `tray-alert.png`)
  - `src/{main.rs, lib.rs, daemon.rs, api.rs, views.rs, commands.rs}`
  - `ui/` (Vite + Svelte 5 + TS: `package.json`, `vite.config.ts`, `index.html`, `src/main.ts`, `src/App.svelte`, `src/lib/api.ts`)
- 루트 `Cargo.toml`의 workspace members에 추가한다.

**Interfaces:**
- **`daemon.rs`**
  - `pub trait Daemon: Send + Sync { fn call(&self, req: &Request) -> Result<Response, ClientError>; }`
  - `pub struct SocketDaemon;`는 `apiward_core::client::call`을 쓴다.
  - 테스트용 `pub struct FakeDaemon`은 `cfg(test)` 또는 `test-util` feature로 둔다. 요청을 기록하고, 미리 정한 응답을 순서대로 돌려준다.
- **`views.rs`** (순수 함수)
  ```rust
  #[derive(Serialize)] #[serde(tag = "kind", rename_all = "snake_case")]
  pub enum KeyStatus { Ok, ExpiringSoon { days: i64 }, Expired, Rejected, CheckFailed, Unchecked }
  #[derive(Serialize)] pub struct KeyView { name: String, service: String, status: KeyStatus,
      days_left: Option<i64>, age_days: i64, projects: usize, last_check: Option<DateTime<Utc>>,
      old_key_pending: bool, hint: String }
  pub fn key_status(meta: &KeyMeta, today: NaiveDate) -> KeyStatus
  pub fn key_view(meta: &KeyMeta, today: NaiveDate) -> KeyView
  ```
  - 상태는 위에서부터 먼저 맞는 것을 쓴다.
    1. `last_check`가 `Invalid` → `Rejected`
    2. 만료일이 지남 → `Expired`
    3. 남은 일수 ≤ 14 → `ExpiringSoon`
    4. `last_check`가 `Error` → `CheckFailed`
    5. `last_check`가 없음 → `Unchecked`
    6. 그 밖 → `Ok`
  - `projects`는 `Usage::Project` 개수다. `age_days`는 `today - issued_at`이다.
- **`api.rs`**: 테스트 가능한 본체로, `&dyn Daemon`을 받는다.
  - `list_keys(d, today) -> Result<Vec<KeyView>, String>`
  - `show_key(d, name) -> Result<KeyDetail, String>`
    - `KeyDetail`은 `{ meta: KeyMeta, tokens: Vec<TokenBindingView>, view: KeyView }`다.
  - `call_log(d, key: Option<String>, project: Option<PathBuf>, limit: usize) -> Result<Vec<CallRecord>, String>`
  - `stats(d, days) -> Result<Vec<KeyStats>, String>`
  - 오류는 `ClientError`의 `Display` 문구다.
- **`commands.rs`**: `#[tauri::command]` 얇은 래퍼다. 이름은 `list_keys`, `show_key`, `call_log`, `stats`이고, `State<Arc<dyn Daemon>>`을 쓴다.
- **`lib.rs` `run()`**
  - Tauri 빌더를 쓰고, 창 `main`은 처음에 숨긴다.
  - 창 닫기는 숨기기로 바꾼다.
  - `ActivationPolicy::Accessory`로 Dock 아이콘을 없앤다.
  - 트레이 아이콘은 `tray-normal.png`(template)이다. 메뉴는 "Open apiward…"와 "Quit apiward" 두 항목이고, Task 7에서 채운다.
- **`tauri.conf.json`**
  - `productName "apiward"`, `identifier "dev.apiward.app"`
  - `frontendDist "ui/dist"`, `devUrl "http://localhost:5173"`
  - `beforeBuildCommand "npm --prefix ui run build"`
  - CSP: `default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src ipc: http://ipc.localhost`
  - `withGlobalTauri false`
- **`capabilities/main.json`**: 창 `main`에 `core:default`만 주고, 플러그인 권한은 주지 않는다.
- **`ui/`**
  - `src/lib/api.ts`가 각 명령을 타입 있는 함수로 감싼다.
  - 이 Task의 `App.svelte`는 키 목록을 표로만 보여 준다. 화면은 Task 8~10에서 만든다.
  - `package.json` 스크립트는 `dev`, `build`, `check`(svelte-check), `tauri`.
- 아이콘은 단순한 열쇠 모양이면 된다. 표준 라이브러리 Python으로 PNG를 만들어도 되고, 앱 아이콘은 `npm --prefix … run tauri icon`으로 만든다.

- [ ] **Step 1: Write failing tests** (`crates/apiward-app/src/views.rs`, `api.rs`)
  - `views::tests::status_priority`
    - Invalid이면서 만료일이 지난 키는 `Rejected`여야 한다.
    - 만료 3일 전에 마지막 확인이 Error인 키는 `ExpiringSoon{3}`이어야 한다.
    - 만료일이 없고 확인 기록이 없으면 `Unchecked`여야 한다.
    - 만료 당일은 `ExpiringSoon{0}`, 하루 지나면 `Expired`여야 한다.
  - `api::tests::list_keys_maps_views`
    - FakeDaemon이 `Keys`를 주면 `KeyView`의 projects와 days_left가 맞아야 한다.
  - `api::tests::api_maps_unreachable_daemon` (Review Focus 1)
    - FakeDaemon이 `Err(NotInstalled)`를 주면 `Err("apiward is not installed.")`여야 한다.
    - `Ok(Response::Ok)`처럼 엉뚱한 응답이면 `Err("invalid daemon response")`여야 한다.
- [ ] **Step 2:** 아래 명령으로 테스트가 FAIL해야 한다.
  ```
  npm --prefix crates/apiward-app/ui ci && npm --prefix crates/apiward-app/ui run build && cargo test -p apiward-app
  ```
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** 아래가 모두 통과해야 한다.
  - `cargo test --workspace`
  - clippy, fmt
  - `npm --prefix crates/apiward-app/ui run check`
  - `cargo build -p apiward-app --release`
- [ ] **Step 5: Commit.** `feat: Tauri app skeleton with read-only commands and a menu bar icon`

### Task 5: 상태를 바꾸는 앱 명령 (키 입력 경로 포함)

**Files:**
- Modify: `crates/apiward-app/src/{api.rs, commands.rs, lib.rs}`, `Cargo.toml` (`tauri-plugin-dialog`, `tauri-plugin-opener`)
- Test: `api.rs` 단위 테스트

**Interfaces (api.rs, 모두 `&dyn Daemon`):**
- `add_key(d, AddInput { service, label, secret: Zeroizing<String>, issued_at: NaiveDate, expires_at: Option<NaiveDate>, memo: String }) -> Result<(), String>`
  - 이름은 `"{service}/{label}"`이다. `KeyName::parse`가 실패하면 `"invalid name: use letters, digits, - and _"`를 돌려준다.
  - 요청이 끝나면 성공이든 실패든 `apiward_core::clipboard::clear_if_equals(&secret)`를 부른다.
- `rotate_key(d, name, secret: Zeroizing<String>, expires_at: Option<NaiveDate>) -> Result<RotateDone, String>`
  - `RotateDone { projects: usize }`는 교체 전 Show에서 센 `Usage::Project` 개수다.
  - 클립보드는 `add_key`와 같이 지운다.
- `mark_old_key_revoked(d, name)`, `edit_key(d, name, issued_at, expires_at: ExpiryEdit, memo)`
- `remove_key(d, name) -> Result<Vec<PathBuf>, String>`
- `clean_env(projects: &[PathBuf], service: &str) -> Vec<(PathBuf, Result<(), String>)>`
  - 각 `project/.env`에서 서비스의 두 변수를 `dotenv::remove`로 지운다.
- `check_keys(d, name: Option<String>) -> Result<Vec<(String, CheckRecord)>, String>`
- `link_preview(project: &Path, service: &str) -> [String; 2]`
- `link_project(d, name, project: &Path) -> Result<LinkDone, String>`
  - 데몬에 Link를 보내고, `dotenv::upsert(env_path(project), …)`로 쓴다.
  - 쓰기가 실패하고 `created == true`면 Unlink를 보내 되돌린다. 오류 문구는 `"cannot write {path}: {io error}"`이고, 토큰은 넣지 않는다.
  - `LinkDone { created: bool }`. 토큰은 웹 화면으로 돌려주지 않는다.
- `unlink_project(d, name, project) -> Result<bool, String>`
  - Unlink를 보내고, `.env`의 두 줄을 지운다.
- `commands.rs` 추가 명령:
  - 위 함수마다 하나씩 둔다. 비밀값 인자는 `secret: Zeroizing<String>` 타입으로 받는다.
  - `pick_project_folder() -> Option<PathBuf>`: dialog 플러그인의 blocking 폴더 선택. 선택한 경로는 canonicalize한다.
  - `open_issue_page(service: String) -> Result<(), String>`: `services::builtin(&service)`의 `issue_page`만 opener 플러그인으로 연다. 모르는 서비스면 `Err("unknown service")`.

- [ ] **Step 1: Write failing tests**
  - `add_failure_never_echoes_secret` (Review Focus 2)
    - FakeDaemon이 `Error{"key check failed, not registered (openai/x): 401"}`을 준다.
    - 결과 오류 문자열에 secret `"sk-test-SECRET-123"`이 없어야 한다.
    - FakeDaemon이 받은 요청의 `Debug` 출력에도 secret이 없어야 한다.
  - `add_rejects_bad_label`: label `"a b"`면 요청 없이 오류여야 한다.
  - `link_rolls_back_when_env_write_fails` (Review Focus 3)
    - project는 읽기 전용 tempdir이다. 기존 테스트의 `read_only` guard를 쓰고, root면 건너뛴다.
    - Fake 응답은 `Linked{created:true}`와 `Unlinked(true)`다.
    - 결과가 Err여야 한다.
    - 기록된 요청이 `[Link, Unlink]`여야 한다.
    - 오류 문구에 토큰이 없어야 한다.
  - `link_relink_failure_keeps_binding`
    - `created:false`일 때 쓰기가 실패하면 Unlink를 보내지 않아야 한다.
  - `remove_then_clean_env`
    - Removed가 `[p1]`이고, `p1/.env`에 `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `OTHER=1`이 있다.
    - `clean_env` 뒤에는 `OTHER=1`만 남아야 한다.
  - `open_issue_page_rejects_unknown`: 이 검사는 순수 함수 `issue_url(service) -> Option<&'static str>`로 테스트한다.
- [ ] **Step 2:** `cargo test -p apiward-app` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** workspace test, clippy, fmt, `cargo build -p apiward-app --release` 통과.
- [ ] **Step 5: Commit.** `feat: app commands for add, rotate, edit, remove, check and project linking`

### Task 6: 알림 규칙, 이미 알린 것 기록, 앱 설정

**Files:**
- Create: `crates/apiward-app/src/{rules.rs, state.rs, settings.rs}`

**Interfaces:**
- **`rules.rs`** (순수 함수)
  ```rust
  #[derive(Debug, Clone, PartialEq, Eq, Serialize)]
  pub enum Notice {
      Expiry { key: String, stage: u8 /*14|7|1|0*/, days_left: i64 },
      Rejected { key: String },
      RateLimited { key: String, project: PathBuf },
      Unusual { key: String, today: u64, avg: u64 },
      More { count: usize },
  }
  impl Notice { pub fn id(&self, keys: &[KeyMeta], today: NaiveDate) -> String; pub fn title(&self) -> String; pub fn body(&self) -> String; pub fn key(&self) -> Option<&str> }
  /// (보낼 알림, 기록할 id 전부). 묶인 알림의 id도 두 번째 값에 들어 있다.
  pub fn due(keys: &[KeyMeta], stats: &[KeyStats], today: NaiveDate, sent: &Sent, on: &NotifySettings) -> (Vec<Notice>, Vec<String>)
  ```
- **id 규칙.** 이미 알렸는지는 id로 판단하고, id에 키 값은 없다.
  - `expiry:{key}:{expires_at}:{stage}`
  - `rejected:{key}:{last_check.at RFC3339}`
  - `ratelimit:{key}:{project}:{date}`
  - `unusual:{key}:{date}`
- **만료 단계.** `d = expires_at - today`일 때 다음 순서로 정한다.
  - `d < 0`이면 0단계다. 만료일 당일을 알리지 못한 경우를 위한 것이다.
  - 아니면 `d` 이상인 단계 중 가장 작은 것이다. 예: `d=5`→7, `d=0`→0, `d=1`→1, `d=14`→14.
  - `d > 14`면 알리지 않는다.
  - 단계 id가 이미 보낸 기록에 있으면 다시 알리지 않는다.
- **평소보다 많은 호출.** stats는 `days = 8`이고 마지막 항목이 오늘이다.
  - `avg = floor(sum(앞 7일)/7)`이다.
  - `today >= 100 && today >= avg * 5`이면 알린다.
  - `avg == 0`이면 `today >= 100`만 본다.
- **호출 한도.** 오늘 `rate_limited_projects` 각 항목이 하나의 알림이다.
- **순서.** Rejected, Expiry(단계 0, 1, 7, 14 순), RateLimited, Unusual. 키 이름순으로 정렬한다.
- **묶기.** 3개를 넘으면 앞 2개와 `More{count: 나머지 수}`를 돌려준다. 호출자는 `due`가 돌려준 id를 묶인 것까지 전부 기록한다.
- **문구.**

  | 알림 | 제목 | 본문 |
  |---|---|---|
  | Expiry (stage>0) | `"{key} expires in {d} day(s)"` | `"Open apiward to rotate it."` |
  | Expiry (stage 0, d==0) | `"{key} expires today"` | 위와 같음 |
  | Expiry (d<0) | `"{key} has expired"` | 위와 같음 |
  | Rejected | `"{key} was rejected by the service"` | `"It may have been revoked or leaked. Open apiward to rotate it."` |
  | RateLimited | `"{key} hit its rate limit"` | 프로젝트 폴더 이름 |
  | Unusual | `"{key}: unusually many calls today"` | `"{today} calls (usual: about {avg} a day)"` |
  | More | `"{count} more items need attention"` | `"Open apiward to see them."` |

  - "day(s)"는 1이면 day, 아니면 days로 쓴다.
- **`state.rs`**
  - `pub struct State { sent: Sent, last_auto_check: Option<DateTime<Utc>>, last_notice_key: Option<(String, DateTime<Utc>)>, welcomed: bool }`, `pub struct Sent { ids: BTreeMap<String, NaiveDate> }`. `State::load(path) -> State`, `State::save(&self, path) -> io::Result<()>`.
  - 파일은 앱 데이터 폴더의 `state.json`이고, `paths::write_atomic`으로 모드 0600으로 쓴다.
  - 읽기 실패나 형식 오류면 빈 상태로 시작한다.
  - `prune(today)`는 40일 넘은 id를 지운다.
- **`settings.rs`**
  - `Settings { notify: NotifySettings { expiry, rejected, rate_limit, unusual: bool }, auto_check: bool }`. 기본값은 모두 true다.
  - 파일은 앱 설정 폴더의 `settings.json`이다.
  - 명령은 `get_settings`, `set_settings`.

- [ ] **Step 1: Write failing tests** (`rules.rs`, `state.rs`)
  - `expiry_stages`
    - 만료일이 today+14, +7, +1, +0인 키들에 대해 stage가 14, 7, 1, 0이어야 한다.
    - today+15면 알리지 않아야 한다.
  - `expiry_stage_after_sleep` (Review Focus 4)
    - 7단계 id가 이미 보낸 기록에 있고 `d=5`면 알리지 않아야 한다.
    - 아무것도 안 보냈고 `d=5`면 7단계 하나만 알려야 한다.
    - 그 뒤 `d=1`이면 1단계를 알려야 한다.
  - `expiry_resets_after_rotate`: expires_at이 바뀌면 id가 달라 다시 알려야 한다.
  - `rejected_once_per_check`: 같은 last_check.at이면 한 번만, 새 확인이면 다시 알려야 한다.
  - `rate_limit_per_project_per_day`: 프로젝트 2개면 알림 2개여야 하고, 다음 실행에서는 0개여야 한다.
  - `unusual_threshold`
    - 앞 7일 각 30회, 오늘 150회면 알려야 한다.
    - 오늘 149회면 알리지 않아야 한다.
    - 앞 7일 0회, 오늘 99회면 알리지 않아야 한다. 100회면 알려야 한다.
  - `burst_is_capped` (Review Focus 5)
    - 알릴 것이 5개면 반환은 `[a, b, More{count:3}]`이어야 한다.
    - 기록할 id는 5개여야 한다.
  - `settings_filter`: `rejected=false`면 Rejected를 알리지 않아야 한다.
  - `state_roundtrip_and_prune`: 저장하고 읽으면 같아야 하고, 41일 지난 id는 지워져야 한다. 깨진 파일은 기본값이어야 한다.
  - `titles`: 위 문구 표의 예시를 하나씩 확인한다.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** test, clippy, fmt 통과.
- [ ] **Step 5: Commit.** `feat: notification rules with de-duplication and app settings`

### Task 7: 백그라운드 확인, 메뉴 막대 요약, 알림 보내기, 로그인 시 실행

**Files:**
- Create: `crates/apiward-app/src/{tray.rs, scheduler.rs, login.rs}`
- Modify: `lib.rs`, `Cargo.toml` (`tauri-plugin-notification`)

**Interfaces:**
- **`tray.rs`** (순수 함수 + 적용 함수)
  ```rust
  pub enum TrayLevel { Normal, Warn, Alert }
  pub struct TraySummary { level: TrayLevel, lines: Vec<TrayLine>, calls_today: Option<(u64, bool /*unusual*/)>, problem: Option<String> }
  pub struct TrayLine { key: String, text: String }
  pub fn summarize(views: &[KeyView], stats: &[KeyStats]) -> TraySummary
  pub fn summarize_error(message: &str) -> TraySummary   // problem = Some(message), level Normal
  ```
  - **주의가 필요한 키**의 상태는 `Rejected`, `Expired`, `ExpiringSoon`, `CheckFailed`이거나 `old_key_pending`이다.
  - **줄 문구.** 최대 5줄이고, 넘으면 6번째 줄은 `"and {n} more"`다.
    - Rejected → `"✕ {key}  key rejected"`
    - Expired → `"✕ {key}  expired"`
    - ExpiringSoon → `"⚠ {key}  expires in {d}d"` (d==0이면 `"expires today"`)
    - CheckFailed → `"⚠ {key}  check failed"`
    - old_key_pending → `"⚠ {key}  revoke the old key"`
    - 나머지 키 수 → `"✓ {n} other keys OK"`. 주의할 키가 없으면 `"✓ {n} keys OK"`, 키가 없으면 `"No keys yet"`.
  - **호출 수 줄.** `"{n} calls today · normal"` 또는 `"{n} calls today · unusual"`. 판단 기준은 rules와 같다.
  - **level.** Rejected나 Expired가 있으면 Alert, 그 밖에 주의할 키가 있으면 Warn, 없으면 Normal.
  - **메뉴 구성.** 줄들, 구분선, 호출 수, "Open apiward…", "Settings…", "Quit apiward".
    - 줄을 누르면 창을 열고 `#/keys/{key}`로 간다.
    - `problem`이 있으면 줄 대신 문제 문구 한 줄만 보여 준다.
  - **아이콘.** Normal은 `tray-normal.png`(template), Warn은 `tray-warn.png`, Alert는 `tray-alert.png`.
- **`scheduler.rs`**
  - 앱 시작 직후와 이후 15분마다, 별도 스레드에서 아래 순서로 돈다.
    1. List와 Stats(days 8)를 가져온다.
    2. 자동 확인이 켜져 있고 `last_auto_check`가 없거나 24시간이 지났으면, `Check{None}`을 보내고 `last_auto_check`를 저장한 뒤 List를 다시 가져온다.
    3. `rules::due`로 알림을 만들고 보낸다. 보낸 id는 `state.json`에 기록한다.
    4. 트레이를 갱신한다.
  - 데몬 오류면 `summarize_error`를 쓰고 알림은 보내지 않는다.
  - 창에서 키를 바꾸면(Task 5 명령 성공 시) 즉시 한 번 다시 돈다. 채널로 신호를 보낸다.
- **알림 누르기.** macOS 데스크톱 알림은 누르면 앱이 활성화된다.
  - 앱이 활성화되면(`RunEvent::Reopen` 또는 창 표시 요청) 처리한다.
  - `state.last_notice_key`가 1시간 안이면 그 키 화면으로 연다. 아니면 목록을 연다.
  - 웹 화면에는 `navigate` 이벤트로 `"#/keys/{key}"`를 보낸다.
- **`login.rs`**
  - `pub fn launch_at_login() -> Option<bool>`, `pub fn set_launch_at_login(on: bool) -> Result<(), String>`.
  - `/Library/LaunchAgents/dev.apiward.app.plist`가 없으면 `None`이다. 개발 실행 중이라 설정할 수 없다는 뜻이다.
  - 있으면 `/bin/launchctl print-disabled gui/{uid}`의 `"dev.apiward.app" => disabled` 여부로 판단한다.
  - 설정은 `launchctl disable|enable gui/{uid}/dev.apiward.app`으로 한다. 사용자 권한으로 된다.
  - 명령은 `get_launch_at_login`, `set_launch_at_login`.

- [ ] **Step 1: Write failing tests**
  - `tray::tests::summary_lines`
    - Rejected 1개, ExpiringSoon(7) 1개, Ok 4개면 줄이 `["✕ stripe/live  key rejected", "⚠ openai/prod  expires in 7d", "✓ 4 other keys OK"]`여야 하고 level은 Alert여야 한다.
  - `tray::tests::summary_caps_lines`: 주의할 키가 7개면 5줄과 `"and 2 more"`여야 한다.
  - `tray::tests::tray_shows_daemon_problem` (Review Focus 1)
    - `summarize_error("The apiward daemon is not running.")`는 problem을 담아야 하고, lines는 비고, level은 Normal이어야 한다.
  - `tray::tests::calls_today_line`: stats로 `"312 calls today · normal"`이 나와야 한다.
  - `login::tests::parse_disabled`
    - `print-disabled` 출력 예시를 파싱한다. 파싱은 순수 함수로 분리한다.
    - `"dev.apiward.app" => disabled`면 false, `enabled`이거나 줄이 없으면 true여야 한다.
  - `scheduler::tests::tick_sends_and_records`
    - 스케줄러의 한 회차를 `fn tick(d: &dyn Daemon, state: &mut State, settings: &Settings, now) -> TickResult`로 분리한다.
    - FakeDaemon으로 Rejected 키 하나를 준다.
    - 첫 tick에서 알림 1개, 두 번째 tick에서 0개여야 한다.
    - 자동 확인 조건이면 Check 요청이 기록돼야 한다.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implement.
  - 알림은 `tauri-plugin-notification`의 Rust API로 보낸다.
  - `tick`은 Tauri에 의존하지 않는다.
- [ ] **Step 4:** test, clippy, fmt, release 빌드 통과.
- [ ] **Step 5: Commit.** `feat: menu bar summary, background checks and notifications`

### Task 8: 창 화면 1: 레이아웃, 키 목록, 키 상세, 호출 기록

**Files:**
- Create: `crates/apiward-app/ui/src/{routes.ts, lib/format.ts, components/*.svelte, pages/{Keys.svelte, KeyDetail.svelte, CallLog.svelte, Problem.svelte}}`

**시각 디자인.** 사용자가 승인한 시안(2026-12-04)을 따른다. 시안은 `docs/superpowers/mockups/4a/`에 있다.
- `Main.dc.html`: 키 목록
- `KeyDetail.dc.html`: 키 상세와 옛 키 배너
- `AddKey.dc.html`: 키 등록
- `MenuBar.dc.html`: 메뉴 막대, 알림, 아이콘 색

시안의 HTML 구조와 인라인 스타일을 Svelte 컴포넌트와 CSS로 옮긴다. 공통 값은 CSS 변수로 둔다.
- 시스템 글꼴, 13px
- 강조색 `#0a64d8`
- 배지 색: Rejected `#fde8e6`/`#a3241a`, 주의 `#fff1dc`/`#8a4600`, OK `#e6f4ea`/`#1b6b32`, 미확인 `#f0f0f3`/`#4a4a4f`
- 사이드바 190px `#f5f5f7`

창 크기와 테두리 장식(가짜 신호등 버튼)은 시안 전용이라 옮기지 않는다. 실제 창은 OS가 그린다. 다크 모드(`prefers-color-scheme: dark`)에서는 같은 구성에 어두운 값을 쓴다. 창 기본 크기는 900×600, 최소 720×480이다.

**화면 (스펙 5.4의 1, 2, 6):**
- **경로:** `#/keys`, `#/keys/{name}`, `#/log`, `#/settings`, `#/add`, `#/keys/{name}/rotate`. 이름 속 `/`는 `encodeURIComponent`로 처리한다.
- **키 목록**
  - 열: 이름, 서비스, 상태 배지, 만료까지, 나이, 프로젝트 수, 마지막 확인.
  - 이름으로 검색하고, 열 머리를 눌러 정렬한다.
  - 키가 없으면 "No keys yet. Add your first key." 안내와 버튼을 보여 준다.
- **키 상세**
  - 발급일, 만료일, 메모, 끝 4자리 힌트.
  - 이력: 시간, 종류, 내용.
  - 연결된 프로젝트: 각 줄에 "Unlink" 버튼.
  - 최근 호출 20개.
  - 버튼: Check now, Rotate key, Link a project, Edit, Remove.
  - `old_key_pending`이면 위쪽에 "You rotated this key. Revoke the old key at {service}, then mark it done." 배너를 두고, 버튼 "Open {service} key page"와 "Mark as revoked"를 넣는다.
- **호출 기록**
  - 열: 시간(로컬), 프로젝트(폴더 이름 + 툴팁으로 전체 경로), 키, 메서드, 경로, 상태.
  - refused는 "(blocked)"로 표시한다.
  - 키와 프로젝트로 거르고, 최대 200개를 보여 준다.
- **Problem**: `list_keys`가 데몬 오류면 전체 화면에 오류 문구와 "Try again" 버튼을 보여 준다.
- `navigate` 이벤트를 받으면 hash를 바꾼다.

- [ ] **Step 1:** `ui/src/lib/format.ts`의 순수 함수에 vitest 테스트를 쓴다. `vitest`를 devDependency로 추가하고 `npm run test`를 만든다.
  - `daysLabel(3) === "in 3 days"`, `daysLabel(0) === "today"`, `daysLabel(-2) === "2 days ago"`
  - `ageLabel(400) === "1 year"`, `ageLabel(45) === "1 month"`, `ageLabel(3) === "3 days"`
  - `routeOf("#/keys/openai%2Fprod") → {page:"key", name:"openai/prod"}`
- [ ] **Step 2:** `npm --prefix crates/apiward-app/ui run test` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `npm run test`, `npm run check`, `npm run build`, `cargo build -p apiward-app --release` 통과.
- [ ] **Step 5: Commit.** `feat: app windows for key list, key detail and call log`

### Task 9: 창 화면 2: 키 등록, 교체, 수정, 삭제, 프로젝트 연결

**Files:**
- Create: `ui/src/pages/{AddKey.svelte, RotateKey.svelte}`, `ui/src/components/{SecretInput.svelte, EditDialog.svelte, RemoveDialog.svelte, LinkDialog.svelte}`

**화면 (스펙 5.4의 3, 4, 5):**
- **`SecretInput.svelte`**
  - `<input type="password" autocomplete="off" autocorrect="off" autocapitalize="off" spellcheck="false" data-1p-ignore data-lpignore="true">`.
  - 값은 컴포넌트 안 지역 변수에만 둔다. 부모에는 `submit(secret)` 콜백으로만 넘긴다.
  - 부모는 `invoke` 직후 성공이든 실패든 `clear()`를 부른다.
  - 아래에 고정 문구 "apiward never asks for a key in a notification or pop-up."을 둔다.
- **키 등록**
  - 서비스 선택(openai, anthropic, github, stripe, slack), 라벨, 키, 발급일(기본 오늘), 만료일(선택), 메모.
  - "Save"를 누르면 "Checking the key…" 상태가 된다. 성공하면 상세 화면으로 가고, 실패하면 오류 문구를 보여 주며 입력칸은 빈 채로 둔다.
- **키 교체**
  - 1단계: "Open {service} key page" 버튼.
  - 2단계: 새 키, 새 만료일(선택), "Rotate".
  - 성공하면 "{n} linked projects keep working — no .env changes needed."를 보여 주고, 체크 "I revoked the old key at {service}"를 둔다. 체크하면 MarkOldKeyRevoked를 보낸다.
- **수정 대화상자**: 발급일, 만료일, 메모를 고친다. 만료일 지우기는 체크박스 "No expiry date"로 한다.
- **삭제 대화상자**
  - "Remove {key}? Linked projects stop working immediately."
  - 연결된 프로젝트 목록을 보여 주고, "Remove" 버튼을 둔다.
  - 끝나면 영향받은 프로젝트 목록과 "Remove the two lines from these .env files" 버튼(`clean_env`)을 보여 준다.
- **연결 대화상자**
  - "Choose folder…"(`pick_project_folder`) 다음에 미리보기 두 줄(`link_preview`)과 "{folder}/.env will be updated"를 보여 주고, "Link" 버튼을 둔다.
  - `.lerd.yaml`이 있으면 "Lerd project detected: using host.containers.internal"을 보여 준다.

- [ ] **Step 1:** vitest를 쓴다.
  - `lib/forms.ts`의 `keyName("openai", "prod") === "openai/prod"`
  - `validLabel("a b") === false`
  - `parseDateInput("") === null`
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implement.
  - 모든 변경 명령이 성공하면 목록과 상세를 다시 읽는다. 스케줄러 신호는 Rust 쪽이 보낸다.
- [ ] **Step 4:** test, check, build, release 빌드 통과.
- [ ] **Step 5: Commit.** `feat: app screens for adding, rotating, editing, removing keys and linking projects`

### Task 10: 창 화면 3: 설정, 첫 실행 안내

**Files:**
- Create: `ui/src/pages/{Settings.svelte, Welcome.svelte}`
- Modify: 명령 `get_welcome`, `set_welcomed` (`State.welcomed`는 Task 6에서 정의)

**화면 (스펙 5.4의 7):**
- **설정**
  - "Open at login" 토글. `get_launch_at_login`이 `None`이면 비활성화하고 "Available after installing apiward"를 보여 준다.
  - 알림 종류별 토글 4개(Expiry reminders, Rejected keys, Rate limits, Unusual call volume).
  - "Check all keys once a day" 토글.
- **첫 실행 안내** (`welcomed == false`일 때 창을 처음 열면 보여 준다)
  - 세 줄 설명:
    - "apiward keeps your API keys out of your projects."
    - "Your apps get a placeholder; apiward adds the real key when they call the service."
    - "apiward never asks for a key in a notification or pop-up."
  - 버튼 "Add your first key"는 `#/add`로, "Later"는 목록으로 간다.

- [ ] **Step 1:** Rust `state::tests::welcomed_default_false`. vitest는 없어도 된다. 화면 로직이 없기 때문이다.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** 전체 test, check, build 통과.
- [ ] **Step 5: Commit.** `feat: settings and first-run screens`

### Task 11: 설치 명령이 앱도 설치

**Files:**
- Modify: `crates/apiward-daemon/src/platform/macos_install.rs`, `crates/apiward-daemon/src/main.rs`

**Interfaces:**
- `apiward-daemon install [--app <PATH>]`
  - `--app` 경로는 `.app` 폴더이고, 안에 `Contents/MacOS/apiward`가 있어야 한다. 없으면 `"not an apiward app bundle: {path}"`.
  - `--app`이 없으면 앱 단계는 건너뛴다. 이미 설치된 앱은 그대로 둔다.
- 상수:
  - `APP_PATH = /usr/local/libexec/apiward/apiward.app`
  - `AGENT_PLIST = /Library/LaunchAgents/dev.apiward.app.plist`
  - `AGENT_LABEL = dev.apiward.app`
- **앱 단계.** 데몬 단계 뒤에 붙는다.
  1. `CheckRootOnly(BINARY_DIR)`
  2. `Remove(APP_PATH.tmp)`
  3. `Run(/usr/bin/ditto <src> APP_PATH.tmp)`
  4. `Run(/usr/sbin/chown -R root:wheel APP_PATH.tmp)`
  5. `Run(/bin/chmod -R go-w APP_PATH.tmp)`
  6. `Remove(APP_PATH)`
  7. `Run(/bin/mv APP_PATH.tmp APP_PATH)`
  8. `CheckRootOnly(/Library/LaunchAgents)`
  9. `WriteFile(AGENT_PLIST, agent_plist(), 0644, root, wheel)`
- **`agent_plist()`**
  - `ProgramArguments [APP_PATH/Contents/MacOS/apiward]`
  - `RunAtLoad true`, `KeepAlive { SuccessfulExit false }`
  - `LimitLoadToSessionType Aqua`, `ProcessType Interactive`
- **지금 로그인한 사용자 쪽에서 앱 시작.** 환경변수 `SUDO_UID`가 숫자일 때만 한다.
  - `RunIf(print gui/{uid}/dev.apiward.app → bootout)`
  - `WaitUntilFails(print gui/{uid}/dev.apiward.app)`
  - `RunIf(print gui/{uid} → bootstrap gui/{uid} AGENT_PLIST)`
- **제거(uninstall)**
  - `SUDO_UID`가 있으면 bootout과 wait를 한다.
  - `Remove(AGENT_PLIST)`, `Remove(APP_PATH)`를 한다. 데몬 단계 앞에서 한다.
- **완료 문구.** 앱을 설치했으면 다음 두 줄을 출력한다.
  - `"apiward app installed at /usr/local/libexec/apiward/apiward.app and starts at login."`
  - `"Look for the key icon in the menu bar."`

- [ ] **Step 1: Write failing tests** (기존 install_steps 테스트 방식)
  - `install_with_app_steps`: 위 앱 단계가 순서대로 있어야 하고, 데몬 단계 뒤여야 한다.
  - `install_without_app_has_no_app_steps`
  - `install_starts_agent_for_sudo_uid`
    - uid를 인자로 받는 함수 `install_steps(account, binary, config, app: Option<&Path>, sudo_uid: Option<u32>)`로 테스트한다.
  - `uninstall_removes_app_and_agent`
  - `agent_plist_contents`: 위 키들이 있어야 한다.
  - `rejects_non_bundle`: `--app`이 일반 폴더면 오류여야 한다. 단계를 만들기 전에 검사한다.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** workspace test(debug, release), clippy, fmt 통과.
- [ ] **Step 5: Commit.** `feat: apiward-daemon install also installs the menu bar app`

### Task 12: `aw` 사용자 명령어 제거와 문서

**Files:**
- Delete:
  - `crates/apiward-daemon/src/cli/`
  - `aw` bin
  - `aw` 전용 테스트(`tests/cli.rs` 중 aw 대상)
  - `installed_copy_warning` 관련 코드
- Modify:
  - `README.md`
  - `docs/superpowers/plans/2026-12-03-plan-1-followups.md`
  - `crates/apiward-core/src/client.rs`의 `NotRunning` 안내. kickstart 문구는 유지해도 된다.

**Interfaces:**
- 남는 실행 파일은 `apiward-daemon`(install, uninstall, run)과 앱 `apiward`뿐이다.
- **README (영어)**
  - **Install:**
    ```
    npm --prefix crates/apiward-app/ui ci
    (cd crates/apiward-app && npm --prefix ui run tauri build)
    sudo ./target/release/apiward-daemon install --app target/release/bundle/macos/apiward.app
    ```
    - 빌드 출력 경로는 실제 결과에 맞춘다.
  - **Use:** 메뉴 막대 아이콘에서 키 등록, 연결, 교체, 삭제, 호출 기록, 알림을 쓴다.
  - **Uninstall:** `sudo apiward-daemon uninstall [--purge]`. 4b에서 앱 버튼으로 바뀐다.
  - **Known limits:**
    - 서명이 없는 개발 빌드라는 점.
    - 앱이 `/usr/local/libexec/apiward`에 있어서 Spotlight나 Launchpad에 안 나올 수 있다는 점. 다시 열려면 로그아웃/로그인하거나 `open /usr/local/libexec/apiward/apiward.app`.
    - 가짜 창이나 알림 규칙("apiward never asks for a key in a notification or pop-up.").
    - 같은 사용자로 도는 에이전트가 관리 요청을 보낼 수 있다는 점. 계획 5에서 다룬다.
  - **Not implemented yet:** 4b, 5, 6, 7, 그리고 Later 항목.
- **followups**
  - 4a에서 해결된 항목을 표시한다.
  - "계획 4a 리뷰에서 미룬 항목" 절을 비워 둔다. 최종 리뷰가 채운다.

- [ ] **Step 1:** `tests/`에 `no_aw_binary` 테스트를 추가한다. `assert_cmd::Command::cargo_bin("aw")`가 Err여야 한다. 작업 전에는 실패해야 한다.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implement.
  - core의 `dotenv`/`clipboard` 테스트는 유지한다.
  - CLI 출력 형식 테스트는 지운다. 같은 정보를 앱 views가 테스트한다.
- [ ] **Step 4:** workspace test(debug, release), clippy, fmt, 앱 release 빌드 통과.
- [ ] **Step 5: Commit.** `feat!: remove the aw command line; the menu bar app is the interface`

### Task 13: 수동 확인 (사용자와 함께)

sudo가 필요하므로 컨트롤러가 사용자에게 단계를 안내한다. 서브에이전트는 하지 않는다.

- [ ] 빌드: Task 12 README의 Install 두 줄을 실행한다.
- [ ] `sudo ./target/release/apiward-daemon install --app …` 다음을 확인한다.
  - 메뉴 막대에 회색 열쇠 아이콘이 있다.
  - 옛 `/usr/local/bin/aw` 링크가 사라졌다.
- [ ] 첫 실행 안내가 나온다. **테스트 키**로 키를 등록한다. 클립보드가 비워지는지 확인한다.
- [ ] 테스트 프로젝트 폴더를 연결한다. `.env` 두 줄을 확인하고, 실제 호출 1회를 보낸 뒤 호출 기록에 나오는지 본다.
- [ ] Lerd 프로젝트를 연결하면 container host로 들어가는지 확인한다.
- [ ] 만료일을 오늘+7로 수정한다. 15분 안에, 또는 앱을 재시작하면 알림이 오는지 확인한다. 메뉴 막대가 주황색인지 본다.
- [ ] 키를 교체한다. 연결된 프로젝트가 계속 동작하는지 보고, 옛 키 배너와 "Mark as revoked"를 확인한다.
- [ ] 키를 삭제한다. 프로젝트 목록이 나오는지, `.env` 정리 버튼이 동작하는지 본다.
- [ ] 설정에서 로그인 시 실행을 끄고 켜 본다. 로그아웃 후 다시 로그인해 동작을 확인한다.
- [ ] `sudo apiward-daemon install`(업그레이드)을 해도 키가 유지되는지 확인한다.
- [ ] `sudo apiward-daemon uninstall`을 하면 앱이 꺼지는지 확인한다. 이어서 남은 계획 2·3·4a 브랜치를 차례로 머지한다. 머지는 사용자 승인을 받는다.
