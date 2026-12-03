# 계획 1 이후 남은 일 (리뷰에서 미룬 항목)

계획 1의 작업별 리뷰와 최종 리뷰에서 나왔지만 머지 전에 고치지 않기로 한 항목이다. 계획 2와 3을 쓸 때 반영한다.

## 계획 1 마무리 전 (사람과 함께 하는 수동 검증, Task 10 Step 1~5)

- 테스트용 키로 `aw add` → `aw list` → `aw check`
- Node 프로젝트에서 `aw link` 후 공식 SDK로 스트리밍 호출, `aw log` 확인
- Lerd 테스트 사이트에서 `aw link` (`host.containers.internal`), 기존 0644 `.env`가 컨테이너에서 읽히는지 확인
- GitHub는 Octokit 또는 `gh`로 확인 (`token` 인증 방식)
- 서비스마다 본문이 있는 POST 한 번 (Content-Length 전달 확인)
- 키 앞 16자로 `APIWARD_HOME`과 `.env`들을 grep해서 결과가 없는지 확인

## 계획 2 (키 관리)

- 거절된 요청(401/403/429/400)도 호출 기록에 남기기. 지금은 잘못된 토큰으로 시도해도 `aw log`에 보이지 않는다
- 사용자 정의 서비스: HTTPS만 허용 (`ServiceDef::with_upstream`은 지금 테스트용이라 검사하지 않음), 서비스 정의는 Keychain에 저장 (스펙 5.11)
- `apply_key`가 헤더로 쓸 수 없는 키 값이면 인증 헤더 없이 보낸다. 등록/rotate 때 검증하기
- `write_atomic`: 상위 폴더 fsync 없음, 임시 파일 이름이 pid 기준, 실패 정리 테스트 없음. 쓰는 곳이 늘어나면 다시 보기
- 호출 기록: 0600은 새로 만들 때만 적용, 로테이션 없음, 읽을 때 파일 전체를 읽음. 한도 맵이 토큰 항목을 지우지 않음
- 데몬: Link가 토큰 발급 후 메타데이터 쓰기에 실패하면 불일치, check-all이 키 하나의 쓰기 실패로 전체 중단, check-all이 다른 변경 요청을 막음
- CLI: `.env` 쓰기에 실패하면 토큰은 발급된 채로 남음, dotenv 줄 파싱 중복, 들여쓰기 사라짐, 대상이 없는 심볼릭 링크는 일반 파일로 바뀜, `aw link` 확인 창에 심볼릭 링크의 실제 대상 표시
- README 보완: `aw add`의 날짜/메모 입력, `daemon run --port`, 한도는 고정값, 앞 16자 가리기

## 계획 3 (보안 강화)

- Keychain 확인 창이 뜨면 프록시 요청이 무한히 기다린다 (`spawn_blocking` 읽기에 시간 제한 없음). 서명과 접근 제어로 해결
- `HOME`이 없으면 `home()`이 `.`으로 떨어진다. launchd에서 중요하므로 `getpwuid`로 확인
- 손으로 고친 `tokens.toml`의 중복 토큰, 파일 무결성 전반
- 종료할 때 처리 중인 요청을 기다리지 않음 (Add 중간에 끊기면 Keychain에만 키가 남을 수 있음)
- 중복 데몬이 소켓을 확인하기 전에 저장소 파일을 연다 (지금은 무해)
- `APIWARD_HOME`으로 가짜 데몬을 가리키게 하면 CLI가 `aw add` 키를 그쪽에 보낸다 → 관리 소켓 상대방 서명 확인으로 해결

## 언제든 (테스트, 스타일)

- `TokenBinding`의 Debug가 토큰 전체를 출력한다. 로그나 tracing을 붙이기 전에 가리기
- 테스트 보강: services 경로 경우들, check 시간 초과, slack 키 되돌림, Check가 사용자가 넣은 만료일을 유지하는지, CLI↔데몬 연결 테스트, 응답의 hop-by-hop 헤더 제거, 스트리밍 요청 본문
- 의미가 약한 테스트: `meta_file_never_contains_secret`, `error_display_has_no_value`
- JSON 이스케이프된 키는 가리지 못함 (README에 한계로 적혀 있음)
