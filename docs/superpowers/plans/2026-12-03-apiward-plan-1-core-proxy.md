# apiward 계획 1: 핵심 프록시 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 키를 등록하면 데몬만 그 값을 가지고, 프로젝트에는 가짜 토큰과 base URL만 쓰이며, 앱의 API 호출이 데몬을 거쳐 진짜 키로 나가는 상태를 끝까지 동작하게 만든다.

**Architecture:** 하나의 Rust 바이너리 `aw`가 CLI와 데몬(`aw daemon run`)을 겸한다. 데몬은 `127.0.0.1:7777`에 HTTP 프록시를, `$APIWARD_HOME/daemon.sock`에 관리 소켓(줄 단위 JSON)을 연다. 키 값은 `SecretStore`(운영: macOS Keychain, 테스트: 메모리)에만 있고, CLI에는 값을 돌려주는 요청이 없다.

**Tech Stack:** Rust 2021 (stable), tokio, axum 0.8, reqwest(rustls-tls, stream), clap 4(derive), serde/serde_json/toml, chrono, rand, security-framework, rpassword, comfy-table, thiserror/anyhow, zeroize. 개발용: wiremock, tempfile, assert_cmd.

**Spec:** `docs/superpowers/specs/2026-12-03-apiward-design.md`

## 전체 로드맵 (이 문서는 계획 1)

| 계획 | 범위 | 끝나면 |
|---|---|---|
| **1. 핵심 프록시** (이 문서) | 모델, 내장 서비스, 키 저장, 가짜 토큰, 프록시(SSE, 가리기, 한도, 기록), 키 확인, 관리 소켓, `add` `list` `show` `check` `link` `unlink` `log` `daemon run` | 실제 프로젝트(Lerd 포함)에서 프록시로 API를 호출할 수 있다 |
| 2. 키 관리 | `rotate` `edit` `rm` `usage add` `import` `service add/edit`(사용자 정의 서비스를 Keychain에 저장), `list` 경고 | 유출 알림 대응 흐름이 완성된다 |
| 3. 보안 강화 | 자체 서명 + hardened runtime, Keychain 접근 제어, Touch ID, `lock`/`unlock`(잠기면 503 + 알림), `daemon install`(launchd), 관리 소켓 상대방 서명 확인 | 스펙의 5.6, 5.11이 충족된다 |

계획 1이 끝난 상태는 **보안 강화 전**이다. 계획 3 전까지는 실제 운영 키 대신 테스트용 키로 쓰는 것을 권한다.

## Global Constraints

- 진짜 키 값은 데몬 밖 어디에도 나타나면 안 된다: 파일, CLI 출력, 로그, 에러 메시지, 호출 기록, 관리 소켓 응답. (스펙 2 반목표)
- 키 이름 형식 `<서비스>/<라벨>`, 예: `openai/prod`. (스펙 5.2)
- 가짜 토큰 형식 `aw_ph_<무작위>`. (스펙 5.4) 무작위 부분은 32자리 소문자 16진수(128비트, `rand::rngs::OsRng`). *(계획에서 정함)*
- 프록시는 `127.0.0.1`에만 연다. 기본 포트 `7777`. (스펙 5.1, 3)
- 프록시 목적지는 서비스 정의의 호스트로만, HTTPS로만. 요청의 Host나 URL로 목적지를 바꿀 수 없다. (스펙 5.5-4)
- 호출 기록에는 시각, 가짜 토큰, 키 이름, 메서드, 경로, 상태, 걸린 시간만 남긴다. 본문과 헤더는 남기지 않는다. (스펙 5.7)
- 설정 폴더는 `APIWARD_HOME` 환경변수, 없으면 `~/.config/apiward`. 폴더는 0700, 그 안의 파일과 소켓은 0600. *(계획에서 정함)*
- 메타데이터 `keys.toml`에는 키 값을 넣지 않는다. (스펙 5.3)
- Keychain 항목: service = `apiward`, account = 키 이름, iCloud 동기화 끔. (스펙 5.3)
- 텔레메트리 없음. 외부로 나가는 요청은 프록시와 키 확인뿐. (스펙 3)
- 기본 한도: 가짜 토큰마다 분당 120회, 일당 5000회. *(계획에서 정함, 스펙 5.7이 구현자에게 맡김)*
- 사용자에게 보이는 문구는 한국어.

## Review Focus

1. **스트리밍 응답이 chunk 단위로 바로 전달되는가.** LLM SSE 응답을 버퍼에 다 모았다가 보내면 앱이 멈춘 것처럼 보인다. → Task 6 `sse_chunks_arrive_before_upstream_finishes`
2. **키가 chunk 경계에 걸쳐 응답에 나타나도 가려지는가.** → Task 6 `redacts_key_split_across_chunks`
3. **압축된 응답 안의 키.** gzip 응답이면 가리기가 키를 볼 수 없다. 프록시는 업스트림에 `accept-encoding: identity`를 보낸다. → Task 6 `forces_identity_encoding_upstream`
4. **경로로 목적지를 빼돌리는 요청.** `/openai//evil.com/x`, `/openai/../github/user`, `/openai@evil.com/` 같은 경로가 다른 호스트로 가면 안 된다. → Task 2 `upstream_url_never_leaves_service_host`
5. **데몬이 꺼져 있을 때 CLI.** 소켓에 연결할 수 없으면 "aw 데몬이 실행 중이 아닙니다. `aw daemon run`으로 시작하세요"를 보여 주고 종료 코드 1로 끝나야 한다(스택 트레이스 금지). → Task 9 `cli_reports_daemon_not_running`

---

### Task 1: 프로젝트 뼈대, 경로, 모델

**Files:**
- Create: `Cargo.toml`, `.gitignore`, `src/main.rs`, `src/lib.rs`, `src/paths.rs`, `src/model.rs`
- Test: `src/model.rs`, `src/paths.rs` 안의 `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `paths::home() -> PathBuf` (`APIWARD_HOME` 또는 `~/.config/apiward`)
  - `paths::ensure_home() -> io::Result<PathBuf>` (없으면 만들고 0700 설정)
  - `paths::socket_path() -> PathBuf` (`home()/daemon.sock`)
  - `model::KeyName { service: String, label: String }`, `KeyName::parse(&str) -> Result<KeyName, ModelError>`, `Display` → `"openai/prod"`
  - `model::KeyMeta { name: KeyName, issued_at: NaiveDate, expires_at: Option<NaiveDate>, memo: String, hint: String, usages: Vec<Usage>, history: Vec<HistoryEvent>, last_check: Option<CheckRecord> }` (serde)
  - `model::Usage { Project { path: PathBuf }, Note { text: String } }`
  - `model::HistoryEvent { at: DateTime<Utc>, kind: HistoryKind, detail: String }`, `HistoryKind = Added | Rotated | Checked | OldKeyRevoked | Edited | TokenIssued | TokenRevoked` (serde snake_case)
  - `model::CheckStatus = Ok | Invalid | Error`, `model::CheckRecord { at: DateTime<Utc>, status: CheckStatus, message: String }`
  - `model::hint_of(secret: &str) -> String` (끝 4자리, 4자 이하면 `"****"`)

- [ ] **Step 1: `git init`, `cargo init --name apiward`, 의존성 추가, `.gitignore`에 `/target`**

- [ ] **Step 2: 실패하는 테스트 작성**

```rust
#[test] fn parses_valid_name() {
    let n = KeyName::parse("openai/prod").unwrap();
    assert_eq!((n.service.as_str(), n.label.as_str()), ("openai", "prod"));
    assert_eq!(n.to_string(), "openai/prod");
}
#[test] fn rejects_bad_names() {
    for bad in ["openai", "/prod", "openai/", "a/b/c", "Open AI/x", "openai/pr od", "../x"] {
        assert!(KeyName::parse(bad).is_err(), "{bad}");
    }
}
#[test] fn hint_is_last_four() { assert_eq!(hint_of("sk-abcdef1234"), "1234"); assert_eq!(hint_of("abc"), "****"); }
#[test] fn home_respects_env() { /* APIWARD_HOME=tmp → home()==tmp; ensure_home() 후 권한 0o700 */ }
```

허용 문자: 서비스와 라벨 모두 `[a-z0-9][a-z0-9_-]{0,63}`.

- [ ] **Step 3: `cargo test` → 컴파일 실패 확인**
- [ ] **Step 4: 구현**
- [ ] **Step 5: `cargo test` → PASS**
- [ ] **Step 6: 커밋** (스펙과 이 계획 문서도 함께)

```bash
git add -A && git commit -m "chore: scaffold apiward crate with paths and model"
```

---

### Task 2: 내장 서비스 정의

**Files:**
- Create: `src/services.rs`
- Test: `src/services.rs` `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `AuthStyle = Bearer | Header(&'static str)` — Bearer는 `Authorization: Bearer {key}`, Header는 `{name}: {key}`
  - `CheckSpec { method: Method, path: &'static str }`
  - `ServiceDef { id: &'static str, upstream: Url, auth: AuthStyle, check: CheckSpec, issue_page: &'static str, key_env: &'static str, base_env: &'static str, base_suffix: &'static str }`
  - `builtin(id: &str) -> Option<ServiceDef>`; 테스트용으로 `ServiceDef::with_upstream(self, Url) -> ServiceDef`
  - `ServiceDef::extract_token(&self, headers: &HeaderMap) -> Option<String>` — 서비스의 인증 위치에서 값을 꺼냄
  - `ServiceDef::apply_key(&self, headers: &mut HeaderMap, key: &str)` — 들어온 인증 헤더를 지우고 진짜 키로 설정
  - `ServiceDef::upstream_url(&self, rest_path: &str, query: Option<&str>) -> Result<Url, RouteError>`

값 (스펙 5.5 표 + SDK 관례):

| id | upstream | auth | check | issue_page | key_env | base_env | base_suffix |
|---|---|---|---|---|---|---|---|
| openai | `https://api.openai.com` | Bearer | GET `/v1/models` | `https://platform.openai.com/api-keys` | `OPENAI_API_KEY` | `OPENAI_BASE_URL` | `/v1` |
| anthropic | `https://api.anthropic.com` | Header(`x-api-key`) | GET `/v1/models` | `https://console.anthropic.com/settings/keys` | `ANTHROPIC_API_KEY` | `ANTHROPIC_BASE_URL` | `` |
| github | `https://api.github.com` | Bearer | GET `/user` | `https://github.com/settings/tokens` | `GITHUB_TOKEN` | `GITHUB_API_URL` | `` |
| stripe | `https://api.stripe.com` | Bearer | GET `/v1/balance` | `https://dashboard.stripe.com/apikeys` | `STRIPE_SECRET_KEY` | `STRIPE_API_BASE` | `` |
| slack | `https://slack.com` | Bearer | POST `/api/auth.test` | `https://api.slack.com/apps` | `SLACK_BOT_TOKEN` | `SLACK_API_URL` | `/api` |

anthropic 확인 요청에는 `anthropic-version: 2023-06-01` 헤더를 함께 보낸다.

- [ ] **Step 1: 실패하는 테스트 작성**

```rust
#[test] fn routes_openai_path() {
    let s = builtin("openai").unwrap();
    assert_eq!(s.upstream_url("/v1/chat/completions", Some("a=1")).unwrap().as_str(),
               "https://api.openai.com/v1/chat/completions?a=1");
}
#[test] fn upstream_url_never_leaves_service_host() {
    let s = builtin("openai").unwrap();
    for p in ["//evil.com/x", "/../github/user", "@evil.com/", "/%2e%2e/x", "/v1/../../x", "\\evil.com"] {
        match s.upstream_url(p, None) {
            Ok(u) => assert_eq!(u.host_str(), Some("api.openai.com"), "{p}"),
            Err(_) => {}
        }
    }
}
#[test] fn extracts_and_replaces_bearer() { /* Authorization: Bearer aw_ph_x → extract == "aw_ph_x"; apply_key("sk-real") → "Bearer sk-real" */ }
#[test] fn anthropic_uses_x_api_key() { /* x-api-key 에서 추출, apply 후 x-api-key == 진짜 키, Authorization 헤더 없음 */ }
#[test] fn apply_key_removes_other_auth_headers() { /* Authorization과 x-api-key가 둘 다 있어도 서비스의 것 하나만 남음 */ }
```

- [ ] **Step 2: `cargo test services` → FAIL**
- [ ] **Step 3: 구현.** `upstream_url`은 `rest_path`가 `/`로 시작하지 않거나, 퍼센트 디코딩 후 `..` 세그먼트, `\`, `//`로 시작하는 경우 `RouteError`를 돌려준다. 결과 URL은 `upstream`에 경로를 붙여 만들고, 마지막에 scheme/host/port가 `upstream`과 같은지 한 번 더 확인한다.
- [ ] **Step 4: `cargo test services` → PASS**
- [ ] **Step 5: 커밋** `feat: builtin service definitions with safe routing`

---

### Task 3: 비밀값 저장소

**Files:**
- Create: `src/secret_store.rs`
- Test: `src/secret_store.rs` `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `trait SecretStore: Send + Sync { fn get(&self, name: &KeyName) -> Result<Option<Zeroizing<String>>, StoreError>; fn set(&self, name: &KeyName, value: &str) -> Result<(), StoreError>; fn delete(&self, name: &KeyName) -> Result<(), StoreError>; }`
  - `MemoryStore::default()` (테스트용)
  - `KeychainStore::new()` — `security_framework::passwords` generic password, service `"apiward"`, account = `name.to_string()`. 동기화 끔(기본 로그인 키체인 항목 + synchronizable 설정하지 않음). 접근 제어는 계획 3.
  - `StoreError`의 `Display`에는 키 값이 들어가지 않는다.

- [ ] **Step 1: 실패하는 테스트 작성**

```rust
fn roundtrip(s: &dyn SecretStore) {
    let n = KeyName::parse("openai/test").unwrap();
    s.set(&n, "sk-111").unwrap();
    assert_eq!(s.get(&n).unwrap().as_deref().map(|v| v.as_str()), Some("sk-111"));
    s.set(&n, "sk-222").unwrap();
    assert_eq!(s.get(&n).unwrap().unwrap().as_str(), "sk-222");
    s.delete(&n).unwrap();
    assert!(s.get(&n).unwrap().is_none());
}
#[test] fn memory_roundtrip() { roundtrip(&MemoryStore::default()) }
#[test] #[ignore = "touches real login keychain"] fn keychain_roundtrip() {
    // account 이름은 "zz-apiward-test/<무작위>"로 해서 실제 키와 겹치지 않게
}
```

- [ ] **Step 2: `cargo test secret_store` → FAIL**
- [ ] **Step 3: 구현**
- [ ] **Step 4: `cargo test secret_store` → PASS, `cargo test secret_store -- --ignored` → PASS (로컬 Mac에서)**
- [ ] **Step 5: 커밋** `feat: secret store with keychain and memory backends`

---

### Task 4: 메타데이터와 가짜 토큰 저장

**Files:**
- Create: `src/meta_store.rs`, `src/tokens.rs`
- Test: 각 파일 `#[cfg(test)]`

**Interfaces:**
- Consumes: `model::*`, `paths::home()`
- Produces:
  - `MetaStore::open(dir: &Path) -> Result<MetaStore>` (`dir/keys.toml`), `.get(&KeyName) -> Option<KeyMeta>`, `.list() -> Vec<KeyMeta>`(이름순), `.upsert(KeyMeta) -> Result<()>`, `.record(&KeyName, HistoryKind, detail: &str) -> Result<()>`, `.add_usage(&KeyName, Usage) -> Result<()>`(중복 무시)
  - `TokenBinding { token: String, key: KeyName, project: PathBuf, created_at: DateTime<Utc> }`
  - `TokenStore::open(dir: &Path) -> Result<TokenStore>` (`dir/tokens.toml`), `.issue(&KeyName, project: &Path) -> Result<TokenBinding>`, `.lookup(token: &str) -> Option<TokenBinding>`, `.revoke(&KeyName, project: &Path) -> Result<bool>`, `.for_key(&KeyName) -> Vec<TokenBinding>`
  - 저장은 임시 파일에 쓴 뒤 rename(원자적 쓰기), 파일 권한 0600.

규칙: 같은 (키, 프로젝트)로 `issue`를 다시 부르면 기존 토큰을 그대로 돌려준다 (`.env`를 두 번 고치지 않게). `lookup`은 상수 시간 비교를 쓴다(`subtle` 또는 직접 구현).

- [ ] **Step 1: 실패하는 테스트 작성**

```rust
#[test] fn meta_persists_across_open() { /* upsert → 다시 open → get == 같은 값 */ }
#[test] fn meta_file_never_contains_secret() { /* KeyMeta에 값 필드가 없음을 확인: 파일 내용에 "sk-" 없음 (hint 4자리만) */ }
#[test] fn token_format_and_lookup() {
    let b = store.issue(&k, Path::new("/p")).unwrap();
    assert!(b.token.starts_with("aw_ph_") && b.token.len() == 6 + 32);
    assert_eq!(store.lookup(&b.token).unwrap().key, k);
    assert!(store.lookup("aw_ph_nope").is_none());
}
#[test] fn issue_is_idempotent_per_project() { /* 같은 (k,/p) 두 번 → 같은 token, 다른 프로젝트 → 다른 token */ }
#[test] fn revoke_removes_only_that_project() {}
#[test] fn files_are_0600() {}
```

- [ ] **Step 2: FAIL 확인** — `cargo test --lib -- meta_store tokens`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS 확인**
- [ ] **Step 5: 커밋** `feat: metadata and placeholder token stores`

---

### Task 5: 호출 한도와 호출 기록

**Files:**
- Create: `src/ratelimit.rs`, `src/calllog.rs`
- Test: 각 파일 `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `RateLimiter::new(per_minute: u32, per_day: u32)`, `.check(token: &str, now: DateTime<Utc>) -> bool` (허용이면 true이고 그 호출을 센다)
  - `CallRecord { at: DateTime<Utc>, token: String, key: String, project: PathBuf, method: String, path: String, status: u16, elapsed_ms: u64 }` (serde)
  - `CallLog::open(dir: &Path)` (`dir/calls.jsonl`, 0600, 한 줄에 하나), `.append(&CallRecord) -> Result<()>`, `.read(filter: &LogFilter, limit: usize) -> Result<Vec<CallRecord>>`(최신순)
  - `LogFilter { key: Option<String>, project: Option<PathBuf> }`

기록의 `token` 필드는 가짜 토큰 전체가 아니라 앞 10자(`aw_ph_xxxx`)만 남긴다. *(계획에서 정함: 기록 파일이 토큰 사본이 되지 않게)*

- [ ] **Step 1: 실패하는 테스트 작성**

```rust
#[test] fn per_minute_limit() { let r = RateLimiter::new(2, 100); let t = now(); assert!(r.check("a",t)); assert!(r.check("a",t)); assert!(!r.check("a",t)); assert!(r.check("b",t)); assert!(r.check("a", t + Duration::seconds(61))); }
#[test] fn per_day_limit() { /* new(1000, 3): 4번째 거절, 24시간 뒤 허용 */ }
#[test] fn log_roundtrip_newest_first_and_filters() {}
#[test] fn log_truncates_token() { /* append 후 파일 내용에 전체 토큰 문자열이 없음 */ }
```

- [ ] **Step 2: FAIL 확인**
- [ ] **Step 3: 구현** (한도는 토큰별 슬라이딩 윈도: 최근 1분, 최근 24시간 타임스탬프 `VecDeque`)
- [ ] **Step 4: PASS 확인**
- [ ] **Step 5: 커밋** `feat: per-token rate limiter and call log`

---

### Task 6: 프록시

**Files:**
- Create: `src/proxy.rs`, `src/redact.rs`
- Test: `tests/proxy.rs` (wiremock 업스트림 사용), `src/redact.rs` `#[cfg(test)]`

**Interfaces:**
- Consumes: `ServiceDef`, `SecretStore`, `TokenStore`, `RateLimiter`, `CallLog`
- Produces:
  - `ProxyState { secrets: Arc<dyn SecretStore>, tokens: Arc<RwLock<TokenStore>>, limiter: Arc<RateLimiter>, log: Arc<CallLog>, services: Arc<dyn Fn(&str) -> Option<ServiceDef> + Send + Sync>, http: reqwest::Client }`
  - `proxy::router(state: ProxyState) -> axum::Router` — 경로 `/{service}/{*rest}`
  - `Redactor::new(secret: &str)`, `.push(&[u8]) -> Bytes`(내보낼 수 있는 부분), `.finish() -> Bytes`. 가릴 대상: 키 전체, 그리고 키가 20자 이상이면 앞 16자. 바꿀 문자열 `[apiward:redacted]`.

요청 처리 순서 (스펙 5.5):
1. `{service}`를 `services`로 찾는다. 없으면 404 `{"error":"apiward: 알 수 없는 서비스"}`.
2. `extract_token` → 없거나 `lookup` 실패 → 401 `{"error":"apiward: 등록되지 않은 토큰"}`.
3. 바인딩된 키의 `service` ≠ 경로의 서비스 → 403 `{"error":"apiward: 이 토큰은 다른 서비스용입니다"}`.
4. `limiter.check` 실패 → 429 `{"error":"apiward: 호출 한도 초과"}`.
5. `secrets.get` → 없으면 502 `{"error":"apiward: 키가 저장소에 없습니다"}`.
6. hop-by-hop 헤더와 `host`, `content-length`(스트리밍), `accept-encoding`을 지우고 `accept-encoding: identity`를 넣고 `apply_key` 후 `upstream_url`로 보낸다. 요청 본문은 스트림으로 넘긴다.
7. 응답 상태와 헤더(hop-by-hop, `content-length` 제외)를 그대로, 본문은 `Redactor`를 거친 스트림으로 돌려준다.
8. 끝나면 `CallLog.append` (응답 헤더를 받은 시점까지의 `elapsed_ms`).

프록시 자체의 에러 응답 본문에도 키 값이 들어가지 않는다 (reqwest 에러 메시지에 URL만 있고 헤더는 없음을 테스트로 고정).

- [ ] **Step 1: 실패하는 테스트 작성** (`tests/proxy.rs`, 서비스 `openai`의 upstream을 wiremock 주소로 바꾼 `services` 클로저 사용)

```rust
#[tokio::test] async fn forwards_with_real_key() { /* wiremock이 Authorization == "Bearer sk-real" 일 때만 200 → 응답 200, 본문 전달 */ }
#[tokio::test] async fn unknown_token_401() {}
#[tokio::test] async fn token_for_other_service_403() { /* anthropic/x 키의 토큰으로 /openai 호출 */ }
#[tokio::test] async fn rate_limit_429() { /* RateLimiter::new(1, 10) 로 두 번째 호출 */ }
#[tokio::test] async fn forces_identity_encoding_upstream() { /* wiremock이 받은 accept-encoding == "identity" */ }
#[tokio::test] async fn sse_chunks_arrive_before_upstream_finishes() {
    // 업스트림: 첫 이벤트를 보내고 2초 대기 후 둘째 이벤트 (wiremock 대신 axum 테스트 서버로)
    // 클라이언트: 첫 chunk를 500ms 안에 받아야 함
}
#[tokio::test] async fn redacts_key_in_response_body() { /* 업스트림 본문 "bad key sk-real..." → 클라이언트 본문에 "sk-real" 없음, "[apiward:redacted]" 있음 */ }
#[tokio::test] async fn records_call_without_body_or_headers() { /* calls.jsonl 내용에 "sk-real", 요청 본문 문자열 없음 */ }
```

`src/redact.rs`:
```rust
#[test] fn redacts_key_split_across_chunks() {
    let key = "sk-proj-ABCDEFGHIJKLMNOPQRSTUV";
    let mut r = Redactor::new(key);
    let mut out = Vec::new();
    for part in ["xx sk-proj-ABC", "DEFGHIJKLMNOPQRS", "TUV yy"] { out.extend_from_slice(&r.push(part.as_bytes())); }
    out.extend_from_slice(&r.finish());
    let s = String::from_utf8(out).unwrap();
    assert!(!s.contains("ABCDEFGH")); assert!(s.starts_with("xx ") && s.ends_with(" yy"));
}
#[test] fn redacts_prefix_alone() { /* 본문에 키 앞 16자만 있어도 가림 */ }
#[test] fn passes_unrelated_bytes_through() {}
```

- [ ] **Step 2: `cargo test --lib redact && cargo test --test proxy` → FAIL**
- [ ] **Step 3: `Redactor` 구현.** 가릴 대상 중 가장 긴 길이 − 1 바이트를 꼬리 버퍼로 남기고 나머지를 내보낸다.
- [ ] **Step 4: `proxy::router` 구현**
- [ ] **Step 5: PASS 확인**
- [ ] **Step 6: 커밋** `feat: proxy with streaming, redaction, limits and call log`

---

### Task 7: 키 확인

**Files:**
- Create: `src/check.rs`
- Test: `tests/check.rs` (wiremock)

**Interfaces:**
- Consumes: `ServiceDef`, `CheckRecord`, `CheckStatus`
- Produces:
  - `CheckOutcome { record: CheckRecord, expires_at: Option<NaiveDate> }`
  - `async fn check_key(http: &reqwest::Client, svc: &ServiceDef, key: &str) -> CheckOutcome`

분류: 2xx → Ok, 401/403 → Invalid, 그 외 상태와 네트워크 에러 → Error. **slack은 200이어도 본문 `"ok": false`면 Invalid.** github는 `github-authentication-token-expiration` 헤더(예: `2027-01-15 10:00:00 UTC`)가 있으면 날짜를 `expires_at`으로. `message`는 한국어 요약(예: "정상", "무효 (401)", "오류: 연결 실패")이며 키 값과 응답 본문을 넣지 않는다. 타임아웃 10초.

- [ ] **Step 1: 실패하는 테스트 작성**

```rust
#[tokio::test] async fn ok_on_200() {}
#[tokio::test] async fn invalid_on_401() {}
#[tokio::test] async fn slack_ok_false_is_invalid() {}
#[tokio::test] async fn github_expiry_header_parsed() { /* → expires_at == 2027-01-15 */ }
#[tokio::test] async fn message_never_contains_key() { /* 업스트림이 본문에 키를 되돌려 줘도 message에 없음 */ }
```

- [ ] **Step 2: FAIL 확인** — `cargo test --test check`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS 확인**
- [ ] **Step 5: 커밋** `feat: key liveness check per service`

---

### Task 8: 관리 소켓과 데몬

**Files:**
- Create: `src/ipc.rs`, `src/daemon.rs`
- Test: `tests/daemon.rs`

**Interfaces:**
- Consumes: Task 1~7 전부
- Produces:
  - `ipc::Request` (serde, `#[serde(tag = "op", rename_all = "snake_case")]`):
    - `Add { name: String, secret: String, issued_at: NaiveDate, expires_at: Option<NaiveDate>, memo: String, skip_check: bool }`
    - `List`, `Show { name: String }`, `Check { name: Option<String> }`
    - `Link { name: String, project: PathBuf }`, `Unlink { name: String, project: PathBuf }`
    - `Log { key: Option<String>, project: Option<PathBuf>, limit: usize }`
  - `ipc::Response`: `Ok`, `Keys(Vec<KeyMeta>)`, `Key { meta: KeyMeta, tokens: Vec<TokenBindingView> }`, `Checked(Vec<(String, CheckRecord)>)`, `Linked { token: String, created: bool }`, `Unlinked(bool)`, `Calls(Vec<CallRecord>)`, `Error { message: String }`
  - `TokenBindingView { project: PathBuf, token_prefix: String, created_at }` (show에서는 토큰 전체를 보내지 않음)
  - `ipc::send(socket: &Path, req: &Request) -> Result<Response, IpcError>` — 연결 하나에 요청 하나, 줄 단위 JSON. `IpcError::DaemonNotRunning`(연결 거부/소켓 없음) 구분.
  - `daemon::Daemon::new(home: PathBuf, secrets: Arc<dyn SecretStore>, port: u16)`, `.run() -> Result<()>` (프록시 + 소켓 동시 실행, Ctrl-C로 종료, 시작할 때 낡은 소켓 파일 지우고 0600으로 만듦)
  - `daemon::Daemon::bound_proxy_addr()` 테스트용 (port 0이면 실제 포트)

규칙:
- `Add`: 이름의 서비스가 `builtin`에 없으면 에러("알 수 없는 서비스: …, 계획 2에서 사용자 정의 서비스 지원"). 이미 있으면 에러("이미 등록됨, rotate를 쓰세요"). `skip_check`가 아니면 `check_key`를 돌려 Ok가 아니면 저장하지 않고 에러. 저장 후 `KeyMeta`(hint 포함) 만들고 `Added`, 확인했으면 `Checked` 기록. 처리 후 요청의 `secret`은 `Zeroizing`으로 지운다.
- `Check`: 결과를 `last_check`와 history에 기록, github는 `expires_at`이 비어 있을 때만 채운다.
- `Link`: 키가 없으면 에러. `TokenStore.issue`, `Usage::Project` 추가, 새로 만들었으면 `TokenIssued` 기록.
- `Unlink`: `TokenRevoked` 기록.
- 어떤 응답에도 키 값이 들어가지 않는다.

- [ ] **Step 1: 실패하는 테스트 작성** (`MemoryStore`, 임시 `APIWARD_HOME`, port 0, 업스트림은 wiremock — 데몬에 `services` 주입 경로가 필요하므로 `Daemon::with_services(...)` 테스트용 생성자 추가)

```rust
#[tokio::test] async fn add_then_list_shows_meta_without_secret() { /* 응답 JSON 문자열에 "sk-real" 없음, hint == 끝 4자리 */ }
#[tokio::test] async fn add_rejects_failing_key() { /* 업스트림 401 → Error, List 비어 있음 */ }
#[tokio::test] async fn add_rejects_unknown_service() {}
#[tokio::test] async fn link_then_proxy_end_to_end() { /* Add → Link → 받은 토큰으로 프록시 호출 → 업스트림이 진짜 키 받음 → Log에 한 줄 */ }
#[tokio::test] async fn link_is_idempotent() { /* 두 번째 Linked.created == false, 같은 token */ }
#[tokio::test] async fn socket_is_0600() {}
#[tokio::test] async fn send_reports_daemon_not_running() { /* 없는 소켓 경로 → IpcError::DaemonNotRunning */ }
```

- [ ] **Step 2: FAIL 확인** — `cargo test --test daemon`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS 확인**
- [ ] **Step 5: 커밋** `feat: daemon with management socket`

---

### Task 9: CLI 명령

**Files:**
- Create: `src/cli/mod.rs`, `src/cli/add.rs`, `src/cli/list.rs`, `src/cli/show.rs`, `src/cli/check.rs`, `src/cli/link.rs`, `src/cli/log.rs`, `src/dotenv.rs`, `src/clipboard.rs`
- Modify: `src/main.rs`
- Test: `src/dotenv.rs` `#[cfg(test)]`, `tests/cli.rs` (assert_cmd)

**Interfaces:**
- Consumes: `ipc::send`, `ipc::Request/Response`, `services::builtin`, `paths::socket_path`
- Produces:
  - 명령: `aw add <name> [--skip-check]`, `aw list`, `aw show <name>`, `aw check [<name>|--all]`, `aw link <name> [--env-file F] [--host H] [--yes]`, `aw unlink <name> [--env-file F]`, `aw log [--key K] [--project P] [-n 50]`, `aw daemon run [--port 7777]`
  - `dotenv::upsert(path: &Path, pairs: &[(&str, &str)]) -> io::Result<()>` — 같은 이름의 줄은 값만 바꾸고, 없으면 끝에 추가, 주석과 다른 줄, 순서는 그대로. 파일이 없으면 만든다(0600).
  - `dotenv::remove(path: &Path, names: &[&str]) -> io::Result<()>`
  - `clipboard::clear_if_equals(value: &str)` — `pbpaste` 결과가 `value`와 같을 때만 `pbcopy`로 빈 문자열을 넣는다

동작:
- `add`: 서비스가 builtin인지 먼저 확인. `rpassword`로 숨김 입력(`새 키를 붙여 넣으세요: `), 발급일(기본 오늘, `YYYY-MM-DD`), 만료일(빈 값 = 없음), 메모를 묻는다. 입력값은 `Zeroizing<String>`. 성공하면 `clipboard::clear_if_equals` 후 `✓ openai/prod 등록 완료 (끝자리 1234)`.
- `list`: comfy-table, 열: 이름 · 끝자리 · 발급 후(일) · 만료까지(일, 없으면 `-`) · 마지막 확인 · 연결 프로젝트 수.
- `link`: 기본 env 파일 `./.env`. 호스트: `--host`가 없으면 현재 폴더에 `.lerd.yaml`이 있을 때 `host.containers.internal`, 아니면 `127.0.0.1`. 쓸 두 줄 `{key_env}=<token>`, `{base_env}=http://{host}:{port}/{service}{base_suffix}`를 보여 주고 `--yes`가 아니면 `[y/N]` 확인. 프로젝트 경로는 현재 폴더의 canonical 경로. 포트는 `APIWARD_PORT` 또는 7777.
- `unlink`: 토큰 폐기 후 env 파일에서 두 줄을 지운다.
- 데몬에 연결 못 하면 `aw 데몬이 실행 중이 아닙니다. \`aw daemon run\`으로 시작하세요` + 종료 코드 1.
- `daemon run`: `KeychainStore`로 `Daemon` 실행, `프록시 127.0.0.1:7777 · 소켓 …` 출력.

- [ ] **Step 1: 실패하는 테스트 작성**

```rust
// dotenv
#[test] fn upsert_replaces_and_appends_preserving_rest() {
    // "# c\nA=1\nOPENAI_API_KEY=sk-old\n" + upsert [("OPENAI_API_KEY","aw_ph_x"),("OPENAI_BASE_URL","http://127.0.0.1:7777/openai/v1")]
    // → "# c\nA=1\nOPENAI_API_KEY=aw_ph_x\nOPENAI_BASE_URL=http://127.0.0.1:7777/openai/v1\n"
}
#[test] fn remove_deletes_only_named() {}
// tests/cli.rs
#[test] fn cli_reports_daemon_not_running() { /* APIWARD_HOME=빈 임시 폴더, `aw list` → 종료 코드 1, stderr에 "aw 데몬이 실행 중이 아닙니다" */ }
#[test] fn link_uses_container_host_for_lerd_projects() { /* 순수 함수 cli::link::base_url(svc, host_for(dir), port) 단위 테스트: .lerd.yaml 있으면 host.containers.internal */ }
```

- [ ] **Step 2: FAIL 확인** — `cargo test --lib dotenv && cargo test --test cli`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS 확인, `cargo clippy -- -D warnings` 통과**
- [ ] **Step 5: 커밋** `feat: cli commands add/list/show/check/link/unlink/log`

---

### Task 10: 실제 환경 검증

**Files:**
- Create: `README.md` (설치, 사용법, **스펙 5.12의 남는 한계**, 계획 3 전에는 운영 키를 넣지 말라는 경고)

- [ ] **Step 1: `cargo build --release`, 터미널 하나에서 `./target/release/aw daemon run`**
- [ ] **Step 2: 테스트용 OpenAI 또는 Anthropic 키로 `aw add`** → `aw list`에 표시, `aw check` → 정상
- [ ] **Step 3: 임시 Node 프로젝트에서 `aw link`** 후 공식 SDK로 스트리밍 호출 1회 → 응답이 조금씩 출력되는지 확인, `aw log`에 기록
- [ ] **Step 4: 새로 만든 Lerd 테스트 사이트에서 `aw link`** → `.env`에 `host.containers.internal` 주소, `podman exec lerd-php85-fpm php -r '...'`로 프록시를 거쳐 모델 목록 호출 성공
- [ ] **Step 5: 키가 새지 않았는지 확인** — 키의 앞 16자로 `grep -rF "<앞 16자>" "$APIWARD_HOME" <테스트 프로젝트들>/.env` → 결과 없음
- [ ] **Step 6: 커밋** `docs: README with limits and setup`
