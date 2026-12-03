# apiward 계획 2: 전용 계정 데몬 (macOS) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 데몬이 `_apiward` 전용 계정으로 launchd 시스템 데몬으로 돌고, 키는 그 계정만 읽을 수 있는 암호화 보관 파일에 OS 사용자별로 들어 있으며, 개발자 계정의 프로세스는 관리 소켓으로만 데몬과 대화하는 상태를 macOS에서 끝까지 동작하게 만든다.

**Architecture:** 계획 1의 사용자 Keychain(`KeychainStore`), `APIWARD_HOME`, 사용자 권한 데몬을 없앤다. 데몬은 고정된 시스템 경로(`DaemonPaths`)에서 설정, 보관 파일, 메타데이터, 토큰, 호출 기록을 읽는다. 모든 요청은 "누가 보냈는가"(owner uid)를 갖고, 키, 메타데이터, 토큰, 기록은 owner별로 나뉜다. OS 종속 부분은 `src/platform/` 뒤로 숨기고 이번 계획에서는 macOS만 구현한다.

**Tech Stack:** 계획 1 그대로 + `chacha20poly1305`(보관 파일 암호화), `nix`(getpeereid, getuid, 사용자 조회). `security-framework` 의존성은 제거.

**Spec:** `docs/superpowers/specs/2026-12-03-apiward-design.md` (7장이 앞 장보다 우선)

**Base:** 브랜치 `cross-platform-design` (영어 UI 전환 포함). 이 계획의 작업 브랜치는 그 위에서 만든다.

## Global Constraints

- 진짜 키 값은 데몬 밖 어디에도 나타나면 안 된다: 파일(보관 파일은 암호문만), CLI 출력, 로그, 에러 메시지, 호출 기록, 관리 소켓 응답. (스펙 2 반목표)
- 사용자에게 보이는 문구와 코드 주석은 영어. (스펙 3)
- 관리자 권한 필수. 권한 없이 쓰는 모드를 만들지 않는다. (스펙 7.3)
- 운영 바이너리에는 데몬 위치를 바꾸는 환경변수나 플래그가 없다. 테스트 전용 경로는 라이브러리 API(`Daemon::with_paths`)와 `#[cfg(debug_assertions)]`로만 열린다. (스펙 7.4.2)
- macOS 경로 *(계획에서 정함)*:
  - 데이터 폴더 `/Library/Application Support/apiward` (소유자 `_apiward:_apiward`, 0700)
  - 소켓 폴더 `/Library/Application Support/apiward-run` (소유자 `_apiward`, 0755), 소켓 `aw.sock` (0666, 접근 제어는 상대 uid 확인으로)
  - 데몬 바이너리 `/usr/local/libexec/apiward/aw` (root:wheel, 0755, 상위 폴더 모두 root 소유이고 group/other 쓰기 금지)
  - launchd plist `/Library/LaunchDaemons/dev.apiward.daemon.plist`, Label `dev.apiward.daemon`, `UserName`/`GroupName` `_apiward`
  - 전용 계정 `_apiward`, uid/gid는 300~499 중 비어 있는 첫 번호, shell `/usr/bin/false`, home `/var/empty`, `IsHidden 1`
- 데이터 폴더 안 구성 *(계획에서 정함)*: `config.toml`(allowed_uids, port), `vault.key`(32바이트, 0600), `vault.bin`(암호문, 0600), `tokens.toml`(owner 포함), `calls.jsonl`(owner 포함), `users/<uid>/keys.toml`(메타데이터).
- 보관 파일 형식: `b"AWV1" || nonce(24) || XChaCha20-Poly1305(key, nonce, plaintext=JSON {"<uid>": {"<key name>": "<value>"}})`. 저장할 때마다 새 nonce. *(계획에서 정함)*
- 프록시는 `127.0.0.1`에만, 기본 포트 7777 (config로 변경). 호출 한도 분당 120, 일당 5000.

## Review Focus

1. **허용되지 않은 uid의 관리 요청.** 허용 목록에 없는 사용자의 연결은 요청을 읽기 전에 `Error { message: "this user is not allowed to use apiward" }`로 끊어야 한다. → Task 5 `disallowed_peer_is_refused_before_reading`
2. **다른 사용자의 키 접근.** uid A가 발급한 토큰으로는 A의 키만, A의 관리 요청으로는 A의 메타데이터, 토큰, 기록만 보여야 한다. → Task 4 `owners_are_isolated`, Task 5 `log_and_list_are_scoped_to_peer`
3. **가짜 데몬.** CLI는 소켓 상대방이 `_apiward` uid가 아니면 요청을 보내지 않고 `refusing to talk to a socket not owned by _apiward`로 끝나야 한다 (특히 `aw add`는 키를 보내기 전에). → Task 6 `cli_refuses_wrong_peer_uid`
4. **보관 파일 손상이나 키 불일치.** 복호화에 실패하면 빈 보관 파일로 덮어쓰지 말고 데몬 시작을 실패시켜야 한다(키를 날리지 않게). → Task 2 `corrupt_vault_fails_without_overwrite`
5. **설치 경로의 쓰기 권한.** 바이너리 설치 경로의 어느 상위 폴더라도 root 소유가 아니거나 group/other 쓰기가 가능하면 `aw install`은 멈춰야 한다 (예: Intel Mac의 Homebrew가 `/usr/local`을 사용자 소유로 바꾼 경우). → Task 7 `install_path_must_be_root_only`

---

### Task 1: 플랫폼 모듈과 고정 경로

**Files:**
- Create: `src/platform/mod.rs`, `src/platform/macos.rs`
- Modify: `src/paths.rs` (계획 1의 `home`, `home_from`, `ensure_home`, `socket_path`, `APIWARD_HOME` 제거; `ensure_dir`, `write_atomic`은 유지), `src/lib.rs`
- Test: `src/platform/macos.rs`, `src/paths.rs` `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `paths::DaemonPaths { data_dir: PathBuf, run_dir: PathBuf }` + 메서드 `config()`, `vault_key()`, `vault()`, `tokens()`, `calls()`, `user_dir(uid: u32)`, `socket()` (위 Global Constraints의 파일 이름)
  - `platform::system_paths() -> DaemonPaths` (macOS 값)
  - `platform::service_account() -> &'static str` (`"_apiward"`)
  - `platform::lookup_uid(name: &str) -> io::Result<Option<u32>>` (`nix::unistd::User::from_name`)
  - `platform::current_uid() -> u32`
  - `#[cfg(debug_assertions)] paths::client_socket_override() -> Option<PathBuf>` — 환경변수 `APIWARD_TEST_SOCKET`. 릴리스 빌드에는 없다.
  - `paths::client_socket() -> PathBuf` — 디버그 빌드는 override 우선, 아니면 `system_paths().socket()`
- 다른 OS: `src/platform/mod.rs`에서 `#[cfg(target_os = "macos")] mod macos; pub use macos::*;`, 그 외 OS는 `compile_error!("apiward currently supports macOS only; Linux and Windows are planned")`.

- [ ] **Step 1: 테스트 작성** — `daemon_paths_layout`(각 메서드가 정한 이름을 돌려줌), `system_paths_are_macos_locations`, `client_socket_uses_override_in_debug`, `lookup_uid_root_is_zero`, `lookup_uid_unknown_is_none`
- [ ] **Step 2: FAIL 확인** — `cargo test --lib paths platform`
- [ ] **Step 3: 구현.** 계획 1 경로 함수를 쓰던 곳은 컴파일이 깨지는데, 이 작업에서 `DaemonPaths`를 받도록 최소한으로 고친다(데몬은 Task 5에서 다시 손본다). 테스트들의 `APIWARD_HOME` 사용은 임시 `DaemonPaths`로 바꾼다.
- [ ] **Step 4: PASS 확인** — `cargo test`, clippy
- [ ] **Step 5: 커밋** `refactor: fixed system paths behind a platform module`

---

### Task 2: 암호화 보관 파일

**Files:**
- Create: `src/vault.rs`
- Modify: `src/secret_store.rs` (`KeychainStore` 삭제, 트레이트에 owner 추가), `Cargo.toml` (`security-framework` 제거, `chacha20poly1305` 추가)
- Test: `src/vault.rs`, `src/secret_store.rs` `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `trait SecretStore: Send + Sync { fn get(&self, owner: u32, name: &KeyName) -> Result<Option<Zeroizing<String>>, StoreError>; fn set(&self, owner: u32, name: &KeyName, value: &str) -> Result<(), StoreError>; fn delete(&self, owner: u32, name: &KeyName) -> Result<(), StoreError>; }`
  - `MemoryStore` (owner별 맵)
  - `VaultStore::open(key_path: &Path, vault_path: &Path) -> Result<VaultStore, StoreError>` — 키 파일이 없으면 32바이트 `OsRng`/`SysRng`로 만들고(0600), 보관 파일이 없으면 빈 보관소. 메모리에는 복호화된 맵을 `Mutex` 안에 두고 값은 `Zeroizing`.
  - `set`/`delete`는 전체를 다시 암호화해서 `write_atomic`으로 저장. 저장이 실패하면 메모리 상태를 바꾸지 않는다.
  - `StoreError`: `Io`, `Corrupt`(매직/길이/복호화 실패), `InvalidUtf8`, `Poisoned`. 메시지에 값이나 키 바이트가 들어가지 않는다.

- [ ] **Step 1: 테스트 작성**

```rust
#[test] fn vault_roundtrip_persists_and_is_encrypted() {
    // set(501, openai/prod, "sk-secret-123") → 다시 open → get == 값
    // vault.bin 바이트에 "sk-secret-123"이 없음, 앞 4바이트 == b"AWV1"
}
#[test] fn owners_are_isolated_in_store() { /* set(501,..) 후 get(502, 같은 이름) == None */ }
#[test] fn new_nonce_each_save() { /* 같은 내용으로 두 번 저장 → 파일 바이트가 다름 */ }
#[test] fn corrupt_vault_fails_without_overwrite() { /* vault.bin을 1바이트 바꿈 → open == Err(Corrupt), 파일 내용 그대로 */ }
#[test] fn wrong_key_is_corrupt() {}
#[test] fn key_and_vault_files_are_0600() {}
#[test] fn memory_store_roundtrip_with_owner() {}
```

- [ ] **Step 2: FAIL 확인** — `cargo test --lib vault secret_store`
- [ ] **Step 3: 구현** (`chacha20poly1305::XChaCha20Poly1305`, 키는 `Zeroizing<[u8;32]>`)
- [ ] **Step 4: PASS 확인**
- [ ] **Step 5: 커밋** `feat: encrypted per-owner vault replaces user keychain`

---

### Task 3: 데몬 설정

**Files:**
- Create: `src/config.rs`
- Test: `src/config.rs` `#[cfg(test)]`

**Interfaces:**
- Produces: `DaemonConfig { allowed_uids: Vec<u32>, port: u16 }` (serde, `port` 기본 7777), `DaemonConfig::load(path: &Path) -> Result<DaemonConfig, ConfigError>`, `DaemonConfig::save(&self, path: &Path) -> io::Result<()>` (`write_atomic`), `is_allowed(&self, uid: u32) -> bool`
- 파일이 없으면 에러(`ConfigError::Missing`, 메시지 `apiward is not installed. Run \`sudo aw install\`.`). allowed_uids가 비어 있으면 에러.

- [ ] **Step 1: 테스트** — `load_save_roundtrip`, `missing_config_is_not_installed_error`, `empty_allowed_is_error`, `default_port_7777`
- [ ] **Step 2: FAIL** — `cargo test --lib config`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS**
- [ ] **Step 5: 커밋** `feat: daemon config with allowed users`

---

### Task 4: owner별 메타데이터, 토큰, 호출 기록

**Files:**
- Modify: `src/tokens.rs`, `src/calllog.rs`, `src/meta_store.rs`(변경 없으면 그대로, 사용 방식만 바뀜), `src/proxy.rs`
- Test: 각 파일 테스트, `tests/proxy.rs`

**Interfaces:**
- Produces:
  - `TokenBinding`에 `owner: u32` 추가. `TokenStore::issue(&mut self, owner: u32, key: &KeyName, project: &Path)`, `revoke(owner, key, project)`, `for_key(owner, key)`. `lookup(token)`은 그대로(바인딩에 owner가 있음). 같은 (owner, key, project)면 기존 토큰.
  - `CallRecord`에 `owner: u32` 추가. `LogFilter`에 `owner: u32`(필수) 추가 → `read`는 그 owner의 기록만.
  - 프록시: `secrets.get(binding.owner, &binding.key)`, 기록에 owner.
  - `TokenBinding`의 `Debug`는 토큰을 앞 10자만 보여 주도록 직접 구현 (계획 1 후속 항목).

- [ ] **Step 1: 테스트** — `owners_are_isolated`(owner 501의 토큰으로 502의 같은 이름 키는 쓰이지 않음: 프록시가 501의 값으로만 보냄), `same_project_different_owner_gets_different_token`, `log_filter_by_owner`, `token_binding_debug_hides_token`
- [ ] **Step 2: FAIL** — `cargo test --lib tokens calllog && cargo test --test proxy`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS** (전체 `cargo test`)
- [ ] **Step 5: 커밋** `feat: per-owner tokens and call log`

---

### Task 5: 데몬이 상대 uid를 확인하고 owner별로 처리

**Files:**
- Modify: `src/daemon.rs`, `src/ipc.rs`
- Test: `tests/daemon.rs`

**Interfaces:**
- Consumes: `DaemonPaths`, `DaemonConfig`, `VaultStore`/`SecretStore`, Task 4 변경
- Produces:
  - `Daemon::with_paths(paths: DaemonPaths, secrets: Arc<dyn SecretStore>, config: DaemonConfig, services: ServiceLookup) -> Daemon` (테스트와 운영 공용), `Daemon::system() -> Result<Daemon, DaemonError>` (운영: `system_paths()`, `config.toml`, `VaultStore`, builtin)
  - `spawn()`/`run()`/`DaemonHandle`은 계획 1과 같음
  - 연결마다 `stream.peer_cred()?.uid()`로 owner를 얻고, `config.is_allowed(uid)`가 아니면 요청을 읽지 않고 `Response::error("this user is not allowed to use apiward")`를 쓰고 닫는다.
  - 모든 처리 함수가 owner를 받는다: 메타데이터는 `MetaStore::open(&paths.user_dir(owner))` (owner별로 처음 쓸 때 열어 맵에 캐시, 폴더 0700), 토큰과 기록은 owner로 걸러서.
  - 소켓: `paths.socket()`, 바인드 직후 0666. 소켓 폴더는 데몬이 만들지 않는다(설치가 만든다). 테스트에서는 임시 폴더.
  - `ipc::send(socket, req)`는 그대로 두되, 상대 uid 확인은 Task 6의 클라이언트가 한다.
  - `Response::Linked`에 `port: u16`(데몬의 실제 프록시 포트)을 추가한다. CLI는 데이터 폴더(0700)를 읽을 수 없으므로 base URL의 포트를 이 값에서 얻는다. 계획 1의 `APIWARD_PORT` 환경변수는 CLI와 데몬 모두에서 없앤다(포트는 `config.toml`).

- [ ] **Step 1: 테스트** (임시 `DaemonPaths`, `MemoryStore`, `allowed_uids = [current_uid()]`)
  - `allowed_peer_works_end_to_end` — 계획 1의 add → link → 프록시 → log 흐름이 그대로 동작
  - `disallowed_peer_is_refused_before_reading` — `allowed_uids = [current_uid() + 1]`이면 모든 요청이 그 에러, 저장소 변경 없음
  - `log_and_list_are_scoped_to_peer` — 같은 데몬에 owner 501과 502의 데이터를 직접 넣고(`MemoryStore`, TokenStore 사전 준비) 현재 uid 요청에는 현재 uid의 것만 나옴
  - `socket_is_0666_and_peer_checked`
  - 계획 1의 기존 daemon 테스트는 새 생성자로 옮겨 모두 통과
- [ ] **Step 2: FAIL** — `cargo test --test daemon`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS**
- [ ] **Step 5: 커밋** `feat: daemon authorizes peers by uid and scopes data per owner`

---

### Task 6: CLI가 데몬의 정체를 확인

**Files:**
- Modify: `src/ipc.rs` (클라이언트 쪽), `src/cli/mod.rs`, `src/cli/*.rs`(소켓 경로를 `paths::client_socket()`으로)
- Test: `src/ipc.rs` `#[cfg(test)]`, `tests/cli.rs`

**Interfaces:**
- Produces:
  - `ipc::send_checked(socket: &Path, expected_uid: Option<u32>, req: &Request) -> Result<Response, IpcError>` — 연결 직후 `nix::unistd::getpeereid`로 상대 uid를 얻어 `expected_uid`와 다르면 요청을 쓰지 않고 `IpcError::WrongPeer` (`refusing to talk to a socket not owned by _apiward`).
  - CLI는 `expected_uid = platform::lookup_uid("_apiward")`를 쓴다. 계정이 없으면 `IpcError::NotInstalled` (`apiward is not installed. Run \`sudo aw install\`.`). 디버그 빌드에서 `APIWARD_TEST_SOCKET`이 있으면 `expected_uid = Some(current_uid())`.
  - `aw link`는 `Linked.port`로 base URL을 만든다. 확인 전 미리보기에는 `<port from daemon>` 대신, 먼저 링크를 만들지 않도록 기존 흐름(미리보기는 자리표시)을 유지하되 포트 자리도 자리표시로 둔다.
  - 데몬 미실행 메시지는 계획 1과 같되 안내를 `sudo launchctl kickstart -k system/dev.apiward.daemon`으로 바꾼다: `aw daemon is not running. Start it with \`sudo launchctl kickstart -k system/dev.apiward.daemon\`.`
  - `aw daemon run`은 숨긴 하위 명령으로 남기고(launchd가 실행), 현재 uid가 `_apiward`가 아니면 `aw daemon run must be started by launchd as _apiward. Use \`sudo aw install\`.`로 끝낸다. 디버그 빌드에서는 이 검사를 건너뛰는 숨긴 플래그 없이, 테스트는 라이브러리 API를 쓴다.

- [ ] **Step 1: 테스트**
  - `cli_refuses_wrong_peer_uid` — 현재 uid로 연 테스트 소켓에 `expected_uid = Some(current_uid()+1)`로 보내면 `WrongPeer`, 서버 쪽은 아무 바이트도 받지 않음
  - `cli_accepts_expected_peer`
  - `tests/cli.rs`: `APIWARD_TEST_SOCKET=<없는 경로>`로 `aw list` → 종료 코드 1, 새 안내 문구 포함
- [ ] **Step 2: FAIL** — `cargo test --lib ipc && cargo test --test cli`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS**
- [ ] **Step 5: 커밋** `feat: cli verifies daemon identity before sending`

---

### Task 7: `aw install` / `aw uninstall` (macOS)

**Files:**
- Create: `src/platform/macos_install.rs`, `src/cli/install.rs`
- Modify: `src/cli/mod.rs`, `src/platform/mod.rs`
- Test: `src/platform/macos_install.rs` `#[cfg(test)]` (순수 함수), 실제 설치는 Task 8에서 사람과 함께

**Interfaces:**
- Produces (순수 함수, 테스트 가능):
  - `launchd_plist(binary: &Path) -> String` — Label `dev.apiward.daemon`, ProgramArguments `[binary, "daemon", "run"]`, `UserName`/`GroupName` `_apiward`, `RunAtLoad true`, `KeepAlive true`, `StandardErrorPath /Library/Logs/apiward.log`
  - `pick_free_id(used: &[u32]) -> Option<u32>` — 300~499에서 비어 있는 첫 번호
  - `check_root_only_chain(path: &Path, stat: impl Fn(&Path) -> io::Result<(u32 /*uid*/, u32 /*mode*/)>) -> Result<(), InstallError>` — 경로와 모든 상위 폴더가 uid 0이고 `mode & 0o022 == 0`
  - `install_steps(...) -> Vec<Step>` / `uninstall_steps(purge: bool) -> Vec<Step>` — 실행할 명령(`dscl`, `mkdir`, `chown`, `chmod`, `install`, `launchctl bootstrap system`, `launchctl bootout system/dev.apiward.daemon`)을 데이터로 만들어 테스트에서 검사하고, 실행기는 하나만 둔다
- 동작:
  - `aw install`: root가 아니면 `aw install must be run with sudo`로 끝. 설치 대상 사용자는 `SUDO_UID`(없으면 에러 `run aw install with sudo from your user account`). 순서: 계정(없으면 만들기, 있으면 재사용) → 바이너리 경로 검사(`check_root_only_chain`, `/usr/local/libexec/apiward` 생성 포함) → 현재 실행 파일을 `install -m 0755 -o root -g wheel`로 복사 → 데이터 폴더와 소켓 폴더 생성/권한 → `config.toml`(allowed_uids에 SUDO_UID 추가, 이미 있으면 유지) → plist 쓰기(root:wheel 0644) → `launchctl bootstrap` (이미 있으면 `bootout` 후 다시) → 소켓이 생길 때까지 최대 10초 기다린 뒤 `installed. apiward daemon is running as _apiward.`
  - 다시 실행하면 바이너리와 plist를 갱신(업그레이드)하고 데이터는 그대로.
  - `aw uninstall [--purge]`: root 필요. `bootout`, plist와 바이너리 삭제. `--purge`일 때만 데이터 폴더, 소켓 폴더, `_apiward` 계정 삭제(입력 `purge`로 한 번 더 확인).

- [ ] **Step 1: 테스트** — `plist_has_user_and_program`, `pick_free_id_skips_used`, `install_path_must_be_root_only`(사용자 소유 상위 폴더, group 쓰기 가능 폴더 둘 다 거부), `install_steps_order`, `uninstall_without_purge_keeps_data`
- [ ] **Step 2: FAIL** — `cargo test --lib macos_install`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS**, clippy
- [ ] **Step 5: 커밋** `feat: aw install/uninstall for macOS launchd system daemon`

---

### Task 8: 실제 설치 검증과 문서

**Files:**
- Modify: `README.md` (설치를 `sudo aw install`로, 남는 한계에 스펙 7.5 세 항목 추가, `APIWARD_HOME` 설명 삭제, 계획 번호를 7.6 표에 맞춤), `docs/superpowers/plans/2026-12-03-plan-1-followups.md` (계획 번호 갱신, 이번에 해결된 항목 표시)

- [ ] **Step 1: README와 후속 문서 갱신, 커밋** `docs: system daemon install and limits`
- [ ] **Step 2 (사람과 함께):** `cargo build --release && sudo ./target/release/aw install` → `aw list`(빈 목록) → 테스트 키로 `aw add` → `aw check` → 테스트 프로젝트에서 `aw link` 후 SDK 호출 → `aw log`
- [ ] **Step 3 (사람과 함께):** 개발자 계정에서 `cat "/Library/Application Support/apiward/vault.bin"` → 권한 거부, `ls -l` 결과와 소유자 확인
- [ ] **Step 4 (사람과 함께):** Lerd 테스트 사이트에서 `aw link` 후 컨테이너 안에서 호출 성공
- [ ] **Step 5 (사람과 함께):** `sudo aw install` 다시 실행(업그레이드) 후 키가 그대로인지, `sudo aw uninstall`과 `sudo aw uninstall --purge` 확인
