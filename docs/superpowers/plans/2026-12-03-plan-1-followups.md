# 계획 1 이후 남은 일 (리뷰에서 미룬 항목)

계획 1의 작업별 리뷰와 최종 리뷰에서 나왔지만 머지 전에 고치지 않기로 한 항목이다. 계획 2는 전용 계정 데몬으로 끝났고, 남은 항목은 스펙 7.6의 번호(계획 3 키 관리, 계획 4 보안 강화)에 맞춰 정리했다. 계획 2에서 해결된 항목에는 "(계획 2에서 해결)", 계획 3에서 해결된 항목에는 "(계획 3에서 해결)", 계획 4a에서 해결된 항목에는 "(계획 4a에서 해결)"을 붙였다.

GUI 스펙(2026-12-04)에서 계획 번호가 바뀌었다: 보안 강화 = 계획 5, Linux = 계획 6, Windows = 계획 7. 아래의 이전 제목("계획 4 (보안 강화)" 등)은 예전 번호를 그대로 둔다.

## 수동 검증 (사람과 함께)

계획 1의 수동 검증(Task 10 Step 1~5)은 계획 2 Task 8 Step 2~5로 대신한다. 시스템 데몬을 `sudo aw install`로 설치한 뒤 같은 항목을 확인한다. 아래는 확인할 항목이다. (계획 4a: `aw` 제거, 앱으로 확인)


- 테스트용 키로 `aw add` → `aw list` → `aw check`
- Node 프로젝트에서 `aw link` 후 공식 SDK로 스트리밍 호출, `aw log` 확인
- Lerd 테스트 사이트에서 `aw link` (`host.containers.internal`), 기존 0644 `.env`가 컨테이너에서 읽히는지 확인
- GitHub는 Octokit 또는 `gh`로 확인 (`token` 인증 방식)
- 서비스마다 본문이 있는 POST 한 번 (Content-Length 전달 확인)
- 키 앞 16자로 데이터 폴더(`/Library/Application Support/apiward`)와 `.env`들을 grep해서 결과가 없는지 확인

## 계획 3 (키 관리)

- 거절된 요청(401/403/429/400)도 호출 기록에 남기기. 지금은 잘못된 토큰으로 시도해도 `aw log`에 보이지 않는다 (계획 3에서 해결: 토큰을 알아본 뒤의 거절은 기록한다. 토큰을 모르는 요청은 누구 것인지 알 수 없어 기록하지 않는다)
- 사용자 정의 서비스: HTTPS만 허용 (`ServiceDef::with_upstream`은 지금 테스트용이라 검사하지 않음), 서비스 정의는 보관 파일(vault)에 저장 (스펙 7.2)
- `apply_key`가 헤더로 쓸 수 없는 키 값이면 인증 헤더 없이 보낸다. 등록/rotate 때 검증하기 (계획 3에서 해결: add/rotate가 `header_value_ok`로 거절한다)
- `write_atomic`: 상위 폴더 fsync 없음, 임시 파일 이름이 pid 기준, 실패 정리 테스트 없음. 쓰는 곳이 늘어나면 다시 보기
- 호출 기록: 0600은 새로 만들 때만 적용, 한도 맵이 토큰 항목을 지우지 않음 (로테이션과 전체 읽기는 아래 "계획 3 리뷰에서 미룬 항목"으로 합침)
- 데몬: Link가 토큰 발급 후 메타데이터 쓰기에 실패하면 불일치, check-all이 키 하나의 쓰기 실패로 전체 중단 (계획 3에서 해결: 그 키만 오류로 표시하고 계속), check-all이 다른 변경 요청을 막음 (계획 3에서 해결: 키마다 잠금을 잡았다 놓는다)
- CLI: `.env` 쓰기에 실패하면 토큰은 발급된 채로 남음, dotenv 줄 파싱 중복, 들여쓰기 사라짐, 대상이 없는 심볼릭 링크는 일반 파일로 바뀜, `aw link` 확인 창에 심볼릭 링크의 실제 대상 표시
- README 보완: `aw add`의 날짜/메모 입력, 한도는 고정값, 앞 16자 가리기 (`daemon run --port`는 없어짐, 계획 2에서 해결) (계획 4a에서 해결: `aw`를 없애고 README를 앱 기준으로 다시 썼다. 한도는 고정값이라고 적혀 있다)

## 계획 4 (보안 강화)

- Keychain 확인 창이 뜨면 프록시 요청이 무한히 기다린다 (계획 2에서 해결: 이제 Keychain을 쓰지 않는다)
- `HOME`이 없으면 `home()`이 `.`으로 떨어진다 (계획 2에서 해결: 데몬이 고정 시스템 경로를 쓴다)
- 손으로 고친 `tokens.toml`의 중복 토큰, 파일 무결성 전반
- 종료할 때 처리 중인 요청을 기다리지 않음 (Add 중간에 끊기면 Keychain에만 키가 남을 수 있음)
- 중복 데몬이 소켓을 확인하기 전에 저장소 파일을 연다 (지금은 무해)
- `APIWARD_HOME`으로 가짜 데몬을 가리키게 하면 CLI가 `aw add` 키를 그쪽에 보낸다 (계획 2에서 해결: `APIWARD_HOME`을 없앴고, `_apiward`가 소유하지 않은 소켓과는 통신을 거부한다)

## 언제든 (테스트, 스타일)

- `TokenBinding`의 Debug가 토큰 전체를 출력한다 (계획 2에서 해결: 토큰을 가려서 출력)
- 테스트 보강: services 경로 경우들, check 시간 초과, slack 키 되돌림, Check가 사용자가 넣은 만료일을 유지하는지, CLI↔데몬 연결 테스트, 응답의 hop-by-hop 헤더 제거, 스트리밍 요청 본문
- 의미가 약한 테스트: `meta_file_never_contains_secret`, `error_display_has_no_value`
- JSON 이스케이프된 키는 가리지 못함 (README에 한계로 적혀 있음)

## 계획 2 리뷰에서 미룬 항목

### 계획 3 (키 관리)
- 보관 파일 저장 실패가 `Corrupt` 메시지로 나옴, 덮어쓰기/삭제 롤백 테스트 없음
- `ConfigError::Io`에 `#[source]` 없음, 포트 0/알 수 없는 필드 테스트가 종류만 확인
- 실패한 요청도 `users/<uid>` 폴더를 만듦, `meta()` 첫 열기가 비동기 실행기에서 블로킹, `link`가 `meta`를 두 번 호출
- `send_with_timeout`의 `None` = 확인 생략 패턴 (내부 전용, `u32`로 바꾸기), EPIPE 테스트가 비결정적, `aw daemon run` uid 검사 테스트 없음 (순수 함수로 분리)
- 업그레이드 때 소켓 대기가 이전 데몬에 연결될 수 있음, 계정이 반쯤 만들어졌거나 그룹이 없을 때 에러가 불분명, ENOTDIR 메시지
- 프록시 앞단에서 거절한 요청(새 403 포함)이 호출 기록에 남지 않음 (계획 3에서 해결, 기존 항목과 같음)

### 계획 4 (보안 강화)
- 보관 파일: 헤더(`AWV1`)를 AEAD 추가 데이터로 묶기, `vault.key` 생성 중 중단되면 빈 파일이 남아 시작 실패 반복 (임시 파일 + link), 직렬화 버퍼 미리 잡아 zeroize, 기존 키 파일 권한/소유자 확인, 폴더 fsync
- `config.toml`을 `root:_apiward 0640`으로 (지금은 `_apiward 0600`)
- `BINARY_PATH`에 미리 있던 하드 링크 (`nlink == 1` 확인 또는 복사 전 삭제), `/Library/Application Support` 루트 전용 확인
- 설치 전 `target/release/aw` 바꿔치기, 키 입력 중 셸 설정/클립보드 가로채기 (README 한계에 적음, 사람 확인과 서명에서 다시 보기)

## 계획 3 리뷰에서 미룬 항목

- **계획 4a 착수 전 필수:** 호출 기록에 상한/로테이션이 없고, `read`/`read_since`가 파일 전체를 읽는다. 상한(또는 로테이션)과 스트리밍 읽기를 넣는다. 거절된 요청까지 기록하므로 같은 거절을 반복하는 클라이언트가 기록을 계속 키울 수 있다 (계획 4a에서 해결)
- `header_value_ok`가 지워지지 않는 `HeaderValue` 사본을 남긴다 (`auth_value`가 만든 값을 바로 버리지만 zeroize하지 않음)
- 저장 실패의 원인이 버려진다 (check-all은 결과 메시지에 "could not save check result"만 덧붙이고 데몬 로그도 없음)
- Edit에서 Clear 한 만료일이 다음 GitHub 확인에서 다시 채워진다 (`save_check`는 만료일이 비어 있으면 GitHub 값을 넣는다)
- 키를 지우고 같은 이름으로 다시 등록하면 그 키의 통계에 옛 키의 호출 기록이 섞인다 (기록이 키 이름으로만 묶임)
- Rotate의 "같은 키" 비교가 constant-time이 아니다
- 테스트 보완:
  - 이중 실패 메시지("could not restore the previous key")를 검증하지 않음
  - 다른 owner의 키에 대한 Edit 테스트 없음
  - Remove 중간 실패(토큰 회수 뒤 값 삭제 또는 메타데이터 삭제 실패) 테스트 없음
  - foreign token이 살아 있는지를 200으로 확인하기 (지금은 401이 아닌지만 봄)
  - `wrong_service`/`bad_path` 거절 기록 검증 강화
  - 통계 테스트에서 자정이 지나면 건너뛰는 대신 여러 날의 합계로 검증
  - 조회 창 밖의 기록이 빠지는지 보는 aggregate 테스트
  - 고정 sleep 대신 mock이 요청을 받았는지 확인하고 진행

## 계획 4a 리뷰에서 미룬 항목

- calllog 로테이션 중 부분 실패 (열린 핸들이 이름 바뀐 파일에 계속 씀)
- read-during-rotation 문서 주석
- 중복 plist assert, "failed install leaves it runnable" 주석 문구
- ipc `early_error_response_survives_write_failure` 테스트 간헐 실패
- rules.rs/state.rs 통계 id 접두사 중복
- 오래된 pending route가 새 navigate를 덮을 수 있는 좁은 경합
- 사용자 서비스용 "Open {service} key page" (내장 서비스만 존재)
- 이력 문구, 기본 정렬 순서 (시안과 차이)
- 등록 결과가 페이지를 떠난 뒤에도 이동, dialog native close 시 onclose 없음, 서비스 표시 이름, 빈 만료일은 유지, 대화상자 닫을 때 history 중복
- SecretInput 오류 시 비우기를 고정하는 DOM 테스트 (happy-dom)
- get_welcome/set_welcomed 메인 스레드 동기 실행, 로그인 안내 aria-describedby
- CheckBundle이 ACL을 검사하지 않음 (`ditto --noacl`에 의존), check_bundle 테스트 소켓 경로 길이
- 창을 다시 열 때 navigate와 focus로 화면이 두 번 다시 읽힘
