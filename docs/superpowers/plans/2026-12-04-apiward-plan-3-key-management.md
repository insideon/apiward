# apiward 계획 3: 키 관리 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** GUI(계획 4a)가 쓸 키 교체, 수정, 삭제와 알림용 통계를 데몬의 관리 창구 요청으로 제공하고, 거절된 프록시 요청도 호출 기록에 남긴다.

**Architecture:** 모두 데몬과 관리 창구(`ipc::Request`/`Response`)에 추가한다. 요청마다 기존처럼 peer uid(owner)로 범위가 정해진다. **CLI 명령은 추가하지 않는다** (GUI 설계: `aw` 사용자 명령은 4a에서 지움). 확인은 `tests/daemon.rs`, `tests/proxy.rs`의 관리 창구/프록시 통합 테스트로 한다.

**Tech Stack:** 기존 그대로 (Rust 2024, tokio, axum, serde, chrono).

**Spec:**
- `docs/superpowers/specs/2026-12-04-apiward-gui-design.md` (5.3 알림, 5.4 화면 5 키 교체, 5.7, 5.8 — 이 문서가 우선)
- `docs/superpowers/specs/2026-12-03-apiward-design.md` (5.7 호출 기록, 5.9 rotate 흐름, 7장)

**Base:** 브랜치 `gui-design` (계획 2 포함). 작업 브랜치 `plan-3-key-management`.

## Global Constraints

- 키 값을 돌려주는 요청은 없다. 키 값은 오류, `Debug`, 호출 기록, 응답 어디에도 나타나지 않는다. 새 `Request` 변형의 `Debug`도 비밀 값을 `[hidden]`으로 가린다.
- 모든 새 요청은 owner(peer uid) 범위 안에서만 동작한다. 다른 owner의 키, 토큰, 기록을 읽거나 바꾸지 않는다.
- 상태를 바꾸는 요청(Rotate, Edit, Remove, MarkOldKeyRevoked)은 `add`처럼 `ctx.ops` 잠금을 잡는다.
- 사용자에게 보이는 문구와 주석은 영어.
- 자동 재발급은 하지 않는다. 새 키는 사람이 붙여 넣는다 (GUI 설계 2장).
- CLI(`src/cli/`)는 바꾸지 않는다. 기존 CLI 테스트는 그대로 통과해야 한다.

## Review Focus

1. **교체 중 실패.** 새 키 확인이 실패하거나 보관 파일 저장이 실패하면 옛 키와 메타데이터가 그대로여야 한다 (프록시는 계속 옛 키로 동작). → Task 1 `rotate_check_failure_keeps_old_key`, `rotate_store_failure_keeps_old_key`
2. **헤더로 보낼 수 없는 키.** 줄바꿈이나 제어 문자가 섞인 키(붙여 넣기 실수)는 등록/교체 때 거절해야 한다. 지금은 프록시가 인증 헤더 없이 조용히 보낸다. → Task 1 `rejects_key_that_cannot_be_a_header`
3. **삭제 후 남은 가짜 토큰.** 키를 지우면 그 키의 모든 가짜 토큰이 즉시 401이어야 하고, GUI가 사용자에게 알려 줄 수 있게 영향받은 프로젝트 목록을 돌려줘야 한다. → Task 3 `remove_revokes_tokens_and_lists_projects`
4. **거절된 요청이 기록되지 않음.** 한도 초과(429)와 다른 서비스 토큰(403)은 GUI 알림의 근거이므로 기록에 남아야 한다. → Task 4 `rate_limited_requests_are_logged`
5. **통계의 날짜 경계.** 일별 집계는 사용자 기기의 날짜가 아니라 UTC 날짜 기준이고, 기록이 없는 날은 0으로 채워 정확히 `days`개를 돌려줘야 한다. → Task 5 `stats_fill_missing_days_with_zero`

---

### Task 1: 키 교체 (Rotate)

**Files:**
- Modify: `src/ipc.rs` (`Request::Rotate`, `Request::MarkOldKeyRevoked`, Debug), `src/model.rs` (`KeyMeta.old_key_pending`), `src/daemon.rs` (`rotate`, `mark_old_key_revoked`, 공통 키 검증), `src/services.rs` (`header_value_ok`)
- Test: `tests/daemon.rs`, `src/services.rs` `#[cfg(test)]`

**Interfaces:**
- Produces:
  - `Request::Rotate { name: String, secret: Zeroizing<String>, expires_at: Option<NaiveDate>, skip_check: bool }` → `Response::Ok`
  - `Request::MarkOldKeyRevoked { name: String }` → `Response::Ok`
  - `KeyMeta.old_key_pending: bool` (`#[serde(default)]`, 등록 시 false, 교체 시 true, MarkOldKeyRevoked 시 false)
  - `ServiceDef::header_value_ok(&self, key: &str) -> bool` — `apply_key`가 만드는 헤더 값이 `HeaderValue::from_str`로 만들어지는지
- 동작:
  - Rotate: 등록 안 된 이름이면 기존 `not_registered` 메시지. 키가 헤더로 보낼 수 없으면 `key contains characters that cannot be sent to the service (check for line breaks or spaces)`로 거절. 새 키가 옛 키와 같으면 `the new key is the same as the current key`로 거절. `skip_check`가 아니면 `check_key`로 확인하고 실패 시 `key check failed, not rotated (<name>): <message>`. 통과하면 `secrets.set` → 메타데이터: `issued_at` = 오늘(UTC), `expires_at` = 요청 값 또는 확인 결과 값(없으면 None — 옛 만료일을 넘기지 않음), `hint` 새로, `last_check` 갱신, `old_key_pending = true`, 이력 `Rotated`(detail `rotated`)와 확인했으면 `Checked`. 메타데이터 저장이 실패하면 옛 값으로 `secrets.set`을 되돌린다 (옛 값은 교체 전에 `secrets.get`으로 `Zeroizing`에 받아 둠).
  - MarkOldKeyRevoked: `old_key_pending = false`, 이력 `OldKeyRevoked`(detail `old key revoked`). 이미 false면 이력 없이 `Ok`.
  - `add`에도 같은 헤더 값 검사를 넣는다.
  - 기존 가짜 토큰은 그대로 (프로젝트 `.env` 변경 없음).

- [ ] **Step 1: 테스트 작성** (`tests/daemon.rs`, wiremock 업스트림 사용, 기존 add 테스트 방식)
  - `rotate_replaces_key_and_keeps_tokens` — add(`sk-old-1111`) → link → rotate(`sk-new-2222`) → 같은 가짜 토큰으로 프록시 호출 시 업스트림이 `Bearer sk-new-2222`를 받음; Show의 `hint == "2222"`, `issued_at == 오늘`, `old_key_pending == true`, 이력 마지막이 `Rotated`
  - `rotate_check_failure_keeps_old_key` — 확인 업스트림이 401 → 응답 Error에 `not rotated`; 프록시는 여전히 `sk-old-1111` 사용; 메타데이터 변화 없음
  - `rotate_store_failure_keeps_old_key` — `set`이 두 번째 호출부터 실패하는 테스트용 SecretStore로 → Error, 프록시는 옛 키
  - `rotate_same_key_is_refused`, `rotate_unknown_key_is_refused`
  - `rejects_key_that_cannot_be_a_header` — add와 rotate 모두 `"sk-abc\ndef"` 거절, 저장소 변화 없음
  - `mark_old_key_revoked_clears_flag_once` — 플래그 false, 이력 `OldKeyRevoked` 한 번 (두 번 불러도 한 번)
  - `rotate_debug_hides_secret` (`src/ipc.rs` 테스트) — `format!("{:?}", Request::Rotate{..})`에 값 없음, `[hidden]` 있음
- [ ] **Step 2: FAIL 확인** — `cargo test --test daemon rotate && cargo test --lib ipc`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS 확인** — 전체 `cargo test`, clippy, fmt
- [ ] **Step 5: 커밋** `feat: rotate a key without touching linked projects`

---

### Task 2: 메타데이터 수정 (Edit)

**Files:**
- Modify: `src/ipc.rs`, `src/daemon.rs`
- Test: `tests/daemon.rs`

**Interfaces:**
- Produces: `Request::Edit { name: String, issued_at: Option<NaiveDate>, expires_at: ExpiryEdit, memo: Option<String> }` → `Response::Ok`. `None`은 "그대로".
  - `pub enum ExpiryEdit { Keep, Clear, Set(NaiveDate) }` (serde, `#[serde(default)]`로 기본 `Keep`), `src/ipc.rs`에 둔다.
- 동작: 바뀐 필드가 하나도 없으면 이력 없이 `Ok`. 바뀌면 이력 `Edited`, detail은 바뀐 필드 이름을 쉼표로 (`issued_at, memo`). `issued_at`이 `expires_at`보다 늦으면 `the issue date is after the expiry date`로 거절. memo는 1000자 초과 시 거절(`memo is too long (max 1000 characters)`).

- [ ] **Step 1: 테스트** — `edit_changes_only_given_fields`, `edit_clear_expiry`, `edit_no_change_records_nothing`, `edit_rejects_issue_after_expiry`, `edit_unknown_key_is_refused`
- [ ] **Step 2: FAIL** — `cargo test --test daemon edit`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS**
- [ ] **Step 5: 커밋** `feat: edit key dates and memo`

---

### Task 3: 키 삭제 (Remove)

**Files:**
- Modify: `src/ipc.rs`, `src/daemon.rs`, `src/meta_store.rs` (`remove`), `src/tokens.rs` (`revoke_all_for_key`)
- Test: `tests/daemon.rs`, `src/meta_store.rs`, `src/tokens.rs` 테스트

**Interfaces:**
- Produces:
  - `Request::Remove { name: String }` → `Response::Removed { projects: Vec<PathBuf> }` (토큰을 폐기한 프로젝트 경로들, `.env`에 가짜 토큰 줄이 남아 있을 수 있는 곳)
  - `MetaStore::remove(&mut self, name: &KeyName) -> Result<bool>`
  - `TokenStore::revoke_all_for_key(&mut self, owner: u32, key: &KeyName) -> Result<Vec<PathBuf>>`
- 동작 순서: 토큰 모두 폐기(프록시가 즉시 401) → `secrets.delete` → 메타데이터 삭제. 중간에 실패하면 그 단계의 오류를 돌려주고 앞 단계는 되돌리지 않는다 (토큰이 먼저 사라지는 쪽이 안전). 등록 안 된 이름은 기존 메시지. 호출 기록은 지우지 않는다.
- `.env` 파일은 데몬이 건드리지 않는다 (GUI가 안내).

- [ ] **Step 1: 테스트**
  - `remove_revokes_tokens_and_lists_projects` — add → 두 프로젝트에 link → remove → `Removed{projects}`가 두 경로; 두 토큰 모두 프록시에서 401; `List`에 없음; 같은 이름으로 다시 add 가능
  - `remove_keeps_other_owner_and_other_keys` — 다른 키와 foreign owner(`current_uid()+1000`, 직접 seed)의 같은 이름 키는 그대로
  - `remove_unknown_key_is_refused`
  - `meta_store_remove`, `revoke_all_for_key_only_that_owner`
- [ ] **Step 2: FAIL** — `cargo test --test daemon remove && cargo test --lib meta_store tokens`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS**
- [ ] **Step 5: 커밋** `feat: remove a key and revoke its placeholder tokens`

---

### Task 4: 거절된 프록시 요청 기록

**Files:**
- Modify: `src/proxy.rs`
- Test: `tests/proxy.rs`

**Interfaces:**
- 토큰이 확인된 뒤의 거절은 모두 `CallRecord`로 남긴다: owner 허용 안 됨(403), 다른 서비스 토큰(403), 한도 초과(429), 경로 거부(400), 저장소에 키 없음(502). 기록 필드는 정상 호출과 같고(`token`은 앞 10자, `path`는 쿼리 없이), `elapsed_ms`는 0이 아니어도 됨.
- 토큰을 찾지 못한 401은 owner를 알 수 없으므로 기록하지 않는다 *(계획에서 정함)*.
- 기록 실패는 응답에 영향을 주지 않는다 (지금처럼 `let _ =`).

- [ ] **Step 1: 테스트** — `rate_limited_requests_are_logged`(한도 1/분인 limiter로 두 번 호출 → 기록 2개, 두 번째 status 429), `wrong_service_token_is_logged`(403), `bad_path_is_logged`(400), `unregistered_token_is_not_logged`
- [ ] **Step 2: FAIL** — `cargo test --test proxy logged`
- [ ] **Step 3: 구현** — 거절 지점들이 같은 기록 함수를 쓰도록 정리 (기존 `record` 클로저 재사용)
- [ ] **Step 4: PASS**
- [ ] **Step 5: 커밋** `feat: log refused proxy requests that carry a known token`

---

### Task 5: 알림용 통계 (Stats)

**Files:**
- Modify: `src/ipc.rs`, `src/daemon.rs`, `src/calllog.rs`
- Create: `src/stats.rs` (순수 집계 함수)
- Test: `src/stats.rs` `#[cfg(test)]`, `tests/daemon.rs`

**Interfaces:**
- Produces:
  - `Request::Stats { days: u32 }` → `Response::Stats(Vec<KeyStats>)`. `days`는 1..=30, 밖이면 `days must be between 1 and 30`.
  - `pub struct KeyStats { pub key: String, pub days: Vec<DayStats> }`, `pub struct DayStats { pub date: NaiveDate, pub calls: u64, pub rate_limited: u64 }` (serde). `days`는 오래된 날부터 오늘(UTC)까지 정확히 `days`개.
  - `stats::aggregate(records: &[CallRecord], keys: &[String], today: NaiveDate, days: u32) -> Vec<KeyStats>` — 순수 함수. `calls`는 그날 그 키의 모든 기록 수(거절 포함), `rate_limited`는 status 429 수. owner의 등록된 키마다 하나씩(기록이 없어도 0으로), 기록에만 있고 지금은 없는 키는 제외.
  - `CallLog::read_since(&self, owner: u32, since: DateTime<Utc>) -> io::Result<Vec<CallRecord>>` — 그 owner의 `since` 이후 기록 전부 (limit 없음).
- "평소보다 많은 호출"의 판단(5배, 100회)은 GUI가 이 숫자로 한다 *(계획에서 정함: 데몬은 숫자만 준다)*.

- [ ] **Step 1: 테스트**
  - `stats_fill_missing_days_with_zero` — 기록 없는 날이 0, 길이 == days, 첫 날 == today - (days-1)
  - `stats_count_calls_and_rate_limited_per_day`
  - `stats_use_utc_dates` — 23:30 UTC 기록이 그 UTC 날짜에 들어감
  - `stats_only_registered_keys`
  - `tests/daemon.rs`: `stats_are_scoped_to_peer` (foreign owner 기록 seed, 안 보임), `stats_days_out_of_range`
- [ ] **Step 2: FAIL** — `cargo test --lib stats && cargo test --test daemon stats`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS**
- [ ] **Step 5: 커밋** `feat: per-key daily call stats for notifications`

---

### Task 6: 전체 확인(check-all) 견고하게

**Files:**
- Modify: `src/daemon.rs` (`check`)
- Test: `tests/daemon.rs`

**Interfaces:**
- 이름 없는 Check(모든 키)는 한 키의 메타데이터 저장이 실패해도 멈추지 않고 나머지를 계속 확인한다. 그 키의 결과는 `CheckRecord { status: Error, message: "could not save check result" }`로 돌려준다. GUI의 하루 한 번 자동 확인이 이 요청을 쓴다.
- 전체 확인은 키마다 `ctx.ops` 잠금을 잡았다 놓는다 (지금은 전체 동안 잡아서 다른 변경 요청이 몇 분씩 막힘). 확인 도중 키가 삭제되면 그 키는 결과에서 빠진다.

- [ ] **Step 1: 테스트**
  - `check_all_continues_after_one_save_failure` — 키 두 개 등록 후 `users/<uid>` 폴더를 0500으로 바꿔 저장이 실패하게 함(테스트 끝에 0700으로 되돌림) → 응답에 두 키 모두 있고 각각 `Error` + `could not save check result`, 요청 자체는 `Checked`
  - `check_all_skips_key_removed_midway` — 업스트림이 2초 늦게 응답하게 하고, 확인 도중 다른 연결로 Remove → 결과에 그 키 없음, 나머지 키 결과 있음
  - `check_all_does_not_block_other_requests` — 느린 업스트림 확인 중 List가 1초 안에 응답
- [ ] **Step 2: FAIL** — `cargo test --test daemon check_all`
- [ ] **Step 3: 구현**
- [ ] **Step 4: PASS**
- [ ] **Step 5: 커밋** `fix: check-all keeps going and no longer blocks other requests`

---

### Task 7: 문서

**Files:**
- Modify: `docs/superpowers/plans/2026-12-03-plan-1-followups.md` (해결된 항목 표시: 거절된 요청 기록, `apply_key` 헤더 값 검증, check-all 중단/잠금), `README.md`의 "Not implemented yet"를 GUI 설계 5.8 순서로 (계획 3 완료 항목 제외, 4a GUI, 4b 배포, 5 보안 강화, 6 Linux, 7 Windows), 그리고 CLI가 4a에서 사라진다는 한 줄.

- [ ] **Step 1: 고치고 내용이 코드와 맞는지 확인**
- [ ] **Step 2: 커밋** `docs: plan 3 key management done; roadmap for the GUI`
