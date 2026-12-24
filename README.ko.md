# bictl: Tableau와 호환되는 비공식 CLI

[English](README.md) | 한국어

Tableau REST API로 Tableau Server와 Tableau Cloud를 다루는 명령줄 클라이언트입니다. 실제로 쓰는 모습은
[웹사이트](https://agramar.github.io/bictl/ko/)에서 볼 수 있습니다.

`bictl`에는 [Tableau REST API 참조 문서](https://help.tableau.com/current/api/rest_api/en-us/REST/rest_api_ref.htm)의 모든
메서드에 해당하는 명령이 있습니다(API 3.30 기준 메서드 510개, 명령 513개). 요청은 참조 문서와 그 OpenAPI 문서, XML 스키마에서
생성하고, 도움말은 이 프로젝트에서 직접 작성했습니다. [AI 에이전트용 스킬](#ai-에이전트)도 들어 있습니다.

> bictl은 독립적인 오픈 소스 프로젝트입니다. Salesforce나 Tableau와 제휴 관계가 없으며, 두 회사의 후원이나 보증을 받지 않습니다.
> Tableau는 Salesforce, Inc.의 상표입니다. [NOTICE.md](NOTICE.md)를 참고하세요.

이 문서는 영어 [README.md](README.md)의 번역입니다. 내용이 서로 다르면 영어 문서가 기준입니다. 프로그램의 도움말과 메시지는
영어로 나옵니다.

## 설치

Windows(x64), macOS(Apple Silicon, Intel), Linux(x64, Arm)용 다운로드가 있습니다.

macOS와 Linux:

```sh
curl -fsSL https://raw.githubusercontent.com/agramar/bictl/main/install/install.sh | sh
```

Windows(PowerShell):

```powershell
irm https://raw.githubusercontent.com/agramar/bictl/main/install/install.ps1 | iex
```

업데이트하려면 같은 명령을 다시 실행하세요. 설치 스크립트는 [최신 릴리스](https://github.com/agramar/bictl/releases/latest)를
내려받아 SHA-256 체크섬을 비교하고, 프로그램 파일 하나를 `~/.local/bin` 또는 `%LOCALAPPDATA%\Programs\bictl`에 복사합니다. 관리자
권한은 필요 없습니다. Windows 스크립트는 이 디렉터리를 `PATH`에 추가하는 일도 합니다. 환경 변수 `BICTL_VERSION=v0.1.0`으로 버전을,
`BICTL_INSTALL_DIR`로 다른 설치 디렉터리를 지정할 수 있습니다. 제거하려면 `bictl auth logout`을 실행한 다음 프로그램과
[세션 파일](#로그인)을 삭제하세요.

릴리스 페이지에서 압축 파일을 직접 내려받거나, [Rust](https://rustup.rs) 1.89 이상으로 빌드할 수도 있습니다.

```sh
cargo install --locked --git https://github.com/agramar/bictl bictl
```

Windows에서 이렇게 빌드하려면 Visual Studio 빌드 도구가 필요합니다. [개발](#개발)에 나오는 자체 포함 툴체인을 쓴다면, 대신 저장소를
복제하고 그 안에서 `cargo install --locked --path .`을 실행하세요.

프로그램에는 코드 서명이 없습니다. 브라우저로 압축 파일을 내려받은 경우, macOS에서는
`xattr -d com.apple.quarantine bictl`을 실행할 때까지 프로그램이 차단되고, Windows에서는 시작하기 전에 확인 창이 나올 수 있습니다.

### Tab 키 자동 완성

사용하는 셸의 시작 파일에 다음 중 한 줄을 추가하세요.

| 셸 | 파일 | 추가할 줄 |
| --- | --- | --- |
| bash | `~/.bashrc` | `eval "$(bictl completions bash)"` |
| zsh | `~/.zshrc`에서 `compinit` 다음 | `eval "$(bictl completions zsh)"` |
| fish | `~/.config/fish/config.fish` | `bictl completions fish \| source` |
| PowerShell | `$PROFILE`이 가리키는 파일 | `bictl completions powershell \| Out-String \| Invoke-Expression` |

## 로그인

```sh
bictl auth login --server https://10ax.online.tableau.com --site mysite --pat-name my-token
```

이 명령은 토큰 암호를 물어봅니다. `--username`과 `--jwt`(연결된 앱. 통합 액세스 토큰이면 `--uat` 추가)도 쓸 수 있습니다. 세션
토큰은 `%APPDATA%\bictl\sessions.json` 또는 `~/.config/bictl/sessions.json`에 저장됩니다. 비밀번호와 토큰 암호는 이 파일에 절대
기록하지 않습니다. `--profile NAME`을 쓰면 여러 로그인을 함께 보관할 수 있고, `bictl auth list`가 그 목록을 보여 줍니다. 다시
로그인할 때는 `--server`와 `--site`를 생략하면 저장된 값을 씁니다.

세션은 Tableau Cloud에서는 2시간, Tableau Server에서는 기본적으로 4시간이 지나면 끝납니다. 로그인을 유지하려면 `--remember`를
추가하세요. 그러면 토큰 암호를 운영 체제의 자격 증명 저장소에 보관하고, 세션이 만료되면 `bictl`이 다시 로그인합니다.

| 운영 체제 | 저장소 |
| --- | --- |
| Windows | 자격 증명 관리자 |
| macOS | 키체인. `bictl`을 업데이트하면 새 버전이 항목을 읽어도 되는지 macOS가 물어볼 수 있습니다. |
| Linux | GNOME, KDE 등의 Secret Service. `secret-tool`을 통해 사용합니다(패키지 `libsecret-tools` 또는 `libsecret`). |

`bictl auth logout`은 보관된 토큰 암호를 삭제하고, `bictl auth status`는 보관된 암호가 있는지 보여 줍니다. 서버와 컨테이너에는 이런
저장소가 없는 경우가 많으니, 그런 곳에서는 아래의 환경 변수를 사용하세요. Tableau Cloud에서는 같은 토큰으로 로그인하면 이전 세션이
끝나므로 컴퓨터마다 토큰을 따로 만드세요. 한 컴퓨터에서 동시에 실행하는 명령들은 세션을 함께 씁니다.

운영 사이트처럼 보호하고 싶은 프로필에는 로그인할 때 `--read-only`를 추가하세요. 그러면 이 프로필을 쓰는 명령은 모든 변경을 거부하고,
`bictl auth status`와 `bictl auth list`에 `readOnly`가 표시됩니다. 이 설정은 옵션 없이 다시 로그인할 때까지 유지됩니다. `--token`이나
환경 변수의 자격 증명을 쓰는 명령은 프로필을 쓰지 않으므로 적용되지 않습니다.

스크립트에서는 `auth login` 없이 환경 변수만 설정해도 됩니다. 그러면 CLI가 필요할 때 로그인하고, 세션이 만료되면 다시 로그인합니다.

| 변수 | 의미 |
| --- | --- |
| `TABLEAU_SERVER`, `TABLEAU_SITE` | 서버 주소와 사이트의 콘텐츠 URL |
| `TABLEAU_PAT_NAME`, `TABLEAU_PAT_SECRET` | 개인용 액세스 토큰 |
| `TABLEAU_USERNAME`, `TABLEAU_PASSWORD` | 사용자 이름과 비밀번호 |
| `TABLEAU_JWT` | 연결된 앱의 JSON 웹 토큰. 통합 액세스 토큰이면 `TABLEAU_UAT=true`도 설정 |
| `TABLEAU_TOKEN`, `TABLEAU_SITE_ID` | 이전 로그인에서 받은 세션 토큰과 그 사이트 |
| `TABLEAU_PROFILE`, `TABLEAU_API_VERSION`, `TABLEAU_CONFIG_DIR` | 프로필, REST API 버전, 세션 파일의 디렉터리 |

우선순위는 `--token`, `--profile`로 지정한 프로필, 환경 변수의 자격 증명, 기본 프로필 순입니다. 다음 명령이 무엇을 쓸지는
`bictl auth status`로 확인할 수 있습니다. `bictl auth switch-site`는 저장된 로그인의 사이트만 바꿉니다. 환경 변수의 자격 증명을 쓸
때는 `--site`나 `TABLEAU_SITE`로 사이트를 고르세요. 세션 토큰은 발급받은 사이트에서만 쓸 수 있습니다. 프록시 설정은 `HTTPS_PROXY`,
`HTTP_PROXY`, `NO_PROXY`에서 가져옵니다.

## 사용법

```sh
bictl workbook list --filter name:eq:Sales --all -o table --columns id,name,project.name
bictl workbook publish Sales.twbx --project-id LUID --overwrite
bictl workbook download LUID -O Sales.twbx
bictl workbook refresh LUID --wait
bictl view data LUID --vf Region=West -O west.csv
bictl project add-permissions LUID --group-id LUID --allow Read,Filter --deny ExportData
bictl user add --name ana@example.com --site-role Explorer
bictl schedule create --name Nightly --type Extract --frequency Daily --priority 50 --execution-order Parallel --start 02:00:00
bictl pulse create-metric --definition-id LUID --specification @spec.json
bictl workbook delete LUID --yes
```

API 메서드 이름, 경로, 단어로 명령을 찾을 수 있습니다.

```sh
bictl methods --search "default permission" -o table
bictl workbook publish --help
```

모든 명령에 공통으로 적용되는 기능입니다.

- **출력**은 JSON입니다. `-o table`, `-o csv`, `-o raw`로 형식을 바꾸고, `-O FILE`로 파일에 저장합니다.
  `--columns id,project.name`을 쓰면 지정한 열만 남습니다.
- **`--dry-run`**: 요청을 보내지 않고 내용만 보여 줍니다. 토큰, 비밀번호, 클라이언트 암호, 개인 키, 키체인은 `--set`과 `--body`에
  넣은 것까지 가려서 표시합니다.
- **`--read-only`**: 무언가를 바꿀 수 있는 명령은 보내기 전에 모두 거부합니다. 항상 켜 두려면 `BICTL_READ_ONLY=1`을 설정하고,
  한 프로필에만 켜 두려면 `--read-only`를 붙여 [로그인](#로그인)하세요. 실수를 막는 기능이지 잠금장치는 아닙니다. `bictl`을 실행할 수
  있는 사람은 이 기능을 끌 수도 있습니다. 사용자가 아무것도 바꾸지 못하게 하려면 변경 권한이 없는 Tableau 사용자로 로그인하세요.
- **LUID 대신 이름:** `--help`에 `NAME|LUID` 또는 "name or LUID"라고 나오는 곳에는 정확한 이름을 써도 됩니다. 예를 들면
  `bictl workbook refresh 'Monthly Sales'`처럼 씁니다. 같은 이름의 항목이 여러 개면 명령을 중단하고 목록을 보여 줍니다. 통합 문서,
  데이터 원본, 뷰, 사용자 지정 뷰, 흐름, 프로젝트, 사용자, 그룹, 그룹 집합에 쓸 수 있습니다.
- **경로**로 이름이 같은 항목을 구분합니다. 프로젝트 안의 통합 문서, 데이터 원본, 흐름, 프로젝트는 `'Finance/Monthly Sales'`, 통합
  문서 안의 뷰는 `'Monthly Sales/Overview'`, 뷰의 사용자 지정 뷰는 `'Overview/My filters'`처럼 씁니다.
  `'Finance/EMEA/Monthly Sales/Overview'`처럼 더 위에서 시작해도 됩니다.
- **`--all`**: 목록의 모든 페이지를 가져옵니다. 이 옵션이 없으면 항목이 더 있을 때 경고가 나옵니다.
- **`--wait`**: 명령이 시작한 작업이 끝날 때까지 기다리고, 작업이 실패하면 명령도 실패합니다. `--wait-timeout SECONDS`로 기다리는
  시간을 제한합니다.
- **삭제하거나 덮어쓰는 명령**은 먼저 확인을 받습니다. 스크립트에서는 `--yes`가 필요합니다.
- **큰 파일**은 자동으로 나누어 업로드합니다.
- **구조가 있는 옵션**은 `key=value,key=value` 또는 JSON 개체로 쓰며, 여러 번 쓸 수 있습니다. 예:
  `--connection serverAddress=db,name=etl,password=secret,embed=true`. 쉼표가 들어 있는 값은 `key="a,b"`처럼 따옴표로 감싸세요.
- **`@FILE`**: JSON 옵션, 키체인, `--body`를 파일에서 읽습니다. `-`를 쓰면 암호와 `--body`를 표준 입력에서 읽습니다.
- **`--set PATH=VALUE`**, **`--param KEY=VALUE`**: 전용 옵션이 없는 부분을 요청에 추가합니다. `--body`는 요청 본문 전체를 바꿉니다.

`bictl api`는 현재 세션으로 그 밖의 모든 요청을 보냅니다.

```sh
bictl api get '/api/{api-version}/sites/{site-id}/jobs' --param pageSize=10
```

서버가 요청 수를 제한하면, 읽기만 하는 명령은 최대 1분 동안 기다렸다가 다시 시도합니다. 무언가를 바꾸는 명령은 절대 반복하지 않습니다.

종료 코드: 0 성공, 1 서버 오류 또는 작업 실패, 2 잘못된 사용법 또는 `--read-only`로 거부됨, 3 로그인하지 않음.

### 실패한 작업

`job failures`는 최근에 실패한 새로 고침, 흐름 실행 등의 작업을 해당 항목 및 원인과 함께 보여 줍니다.

```sh
bictl job failures -o table
bictl job failures --since 7d --type refresh_extracts,run_flow -o csv -O failures.csv
```

- `--since`에는 기간(`90m`, `24h`, `7d`, `2w`) 또는 UTC 시각(`2026-01-31`, `2026-01-31T08:00:00Z`)을 씁니다.
- `id`는 항목의 LUID이고, `jobId`는 `bictl job get`에 쓰는 값입니다.
- 원인을 알아내려면 작업마다 요청을 하나씩 보내야 하므로, `--limit`을 바꾸지 않으면 최근 100개만 보여 줍니다. 관리자만 사용할 수
  있습니다.

### 데이터 원본의 데이터

`datasource query`는 [VizQL Data Service](https://help.tableau.com/current/api/vizql-data-service/en-us/index.html)로 게시된 데이터
원본의 행을 뷰 없이 읽습니다.

```sh
bictl datasource fields Superstore -o table
bictl datasource query Superstore --fields 'Region,SUM(Sales) AS Total' --sort 'Total:desc' -o csv
bictl datasource query Superstore --fields 'Category,SUM(Sales)' --filter 'Region=East,West' --period 'Order Date=last month'
bictl datasource query Superstore --fields 'YEAR(Order Date)' --calc 'Margin=SUM([Profit])/SUM([Sales])' --filter 'Sales>=100'
bictl datasource query Superstore --query @query.json -o csv -O rows.csv
```

- `fields`는 쓸 수 있는 필드 이름을 보여 줍니다. 측정값에는 `SUM` 같은 함수가 필요하고, 행은 나머지 필드를 기준으로 묶입니다.
- `--filter`에서 값에는 `=`, `!=`, `~`(포함)를, 숫자와 날짜에는 `>=`와 `<=`를 쓸 수 있습니다.
- `--query`는 직접 작성한 쿼리를 보냅니다. 테이블 계산, 구간차원, 상위 10개 목록, 매개 변수가 필요할 때 사용하세요.
- 데이터 원본에 대한 API 액세스 권한이 필요합니다. Tableau는 사이트의 쿼리 수를 Creator 라이선스 하나당 시간당 100개로 제한합니다.

### Metadata API

[Metadata API](https://help.tableau.com/current/api/metadata_api/en-us/index.html)를 쓰면 테이블, 데이터 원본, 흐름, 통합 문서가 서로
어떻게 의존하는지 알 수 있습니다.

```sh
bictl metadata lineage workbook Sales -o table
bictl metadata lineage table orders -o csv
bictl metadata schema -o table
bictl metadata schema Workbook -o csv --columns name,type
bictl metadata query '{ publishedDatasources { name luid hasExtracts } }' -o csv
bictl metadata query 'query($name: String) { workbooks(filter: {name: $name}) { luid sheets { name } } }' --var name=Sales
```

- `lineage`는 통합 문서, 데이터 원본, 흐름, 테이블이 무엇으로 만들어졌고 어디에 쓰이는지 보여 줍니다.
- `schema`는 쿼리 목록이나 한 형식의 필드를 보여 줍니다. `query`는 어떤 GraphQL 쿼리든 보내며, `@FILE`로 파일에서 읽을 수도 있습니다.
- `query --all`은 `...Connection` 목록의 모든 페이지를 가져옵니다. 이때 쿼리에 무엇이 필요한지는 `bictl metadata query --help`에
  나옵니다.
- Tableau Cloud에서는 2026년 10월부터 이 API에 Data Management가 필요합니다. 그 전부터 쓰던 사이트는 2027년 6월까지 유예됩니다.
  Tableau Server에서는 관리자가 이 API를 켜야 합니다.

### 사용하지 않는 콘텐츠

`content stale`은 한동안 아무도 열지 않은 통합 문서와 데이터 원본을 오래된 순서로 보여 줍니다.

```sh
bictl content stale --days 180 -o csv -O unused.csv
bictl content stale --type workbook --project Finance --days 90 -o table --columns name,owner,lastAccess,size
```

- 관리자 인사이트(Admin Insights) 프로젝트를 읽으므로 Tableau Cloud에서만, 그리고 이 프로젝트에 액세스할 수 있는 사용자만 쓸 수
  있습니다. 데이터는 사이트 설정에 따라 최대 하루 또는 일주일 전 것일 수 있습니다.
- 아무도 열지 않는 항목도 필요할 수 있습니다. 통합 문서가 읽는 데이터 원본이 그런 예입니다. 삭제하기 전에 `metadata lineage`로
  확인하고 소유자에게 물어보세요.

## AI 에이전트

[`skills/bictl`](skills/bictl/SKILL.md)은 코딩 에이전트에게 명령을 찾고, ID를 조회하고, 변경 내용을 미리 보고, 비밀번호 입력은
사용자에게 맡기는 방법을 알려 줍니다. Claude Code에서는 플러그인으로 설치하세요.

```text
/plugin install bictl --marketplace agramar/bictl
```

`SKILL.md` 파일을 읽는 다른 에이전트를 쓴다면, `skills/bictl` 디렉터리를 그 에이전트가 스킬을 찾는 위치(예:
`~/.claude/skills/bictl`)에 복사하세요.

스킬을 쓰려면 `bictl`이 `PATH`에 있어야 하고 로그인되어 있어야 합니다. 에이전트는 로그인한 사용자가 할 수 있는 일을 모두 할 수
있으므로, 작업에 필요한 만큼의 권한만 있는 사용자나 토큰을 주세요.

## 제한 사항

- 서버, 사이트 역할, API 버전에 따라 어떤 메서드를 쓸 수 있는지는 Tableau가 정합니다. 참조 문서의 설명은 `--help`에 나옵니다.
- Tableau가 지원을 끝낸 메서드(메트릭, 데이터에 질문(Ask Data) 렌즈, 대시보드 확장 프로그램 설정)도 이전 버전의 서버를 위해 들어 있습니다.
- `datasource query`는 통합 문서 안에 있는 데이터 원본과, 데이터베이스 비밀번호를 물어보는 데이터 원본은 읽지 못합니다.
- Tableau Cloud Manager는 참조 문서가 따로 있으며, bictl에는 해당 명령이 없습니다.

## 개발

```sh
cargo test --workspace    # unit tests, a mock server, and a check that no documented method lacks a command
cargo xtask               # rebuild the catalog from the cached reference
cargo xtask --refresh     # download the current reference first
cargo xtask dist          # build the archive for a release in target/dist
```

Visual Studio가 없는 Windows에서는 자체 포함 툴체인을 사용하세요. 필요한 링커 설정은 `.cargo/config.toml`에 이미 있습니다.

```sh
rustup default stable-x86_64-pc-windows-gnullvm
```

- `spec/commands.txt`는 문서에 있는 모든 메서드를 명령에 연결하고, 참조 문서의 오류를 바로잡은 내용을 기록합니다.
- 읽기만 하는 POST 요청에는 이 파일에 `reads` 지시문이 있어야 합니다. 없으면 `--read-only`가 그 요청을 거부합니다.
- `spec/help.txt`에는 도움말이 있습니다. 직접 쓴 문장으로 작성하세요. Tableau 문서의 글은 재배포가 허용되지 않습니다.
- `README.ko.md` 같은 번역은 `README.md`를 따릅니다. 둘을 함께 고치세요. 제목 구조, 코드, 링크가 다르면 테스트가 실패합니다.
- `site`는 웹사이트이고, `site/ko` 같은 번역이 들어 있습니다. `main`에서 바뀌면 GitHub Actions가 게시합니다. 페이지에 나오는 명령은
  테스트가 실행해 보며, 번역의 예시가 영어 페이지와 다르면 실패합니다.

`cargo xtask`는 앞의 두 `spec` 파일로 `src/data/catalog.json`을 만듭니다. 명령이 없는 메서드나 요약이 없는 명령이 있으면 실패하므로, 새
API 버전이 나오면 추가해야 할 명령의 목록을 알 수 있습니다.

릴리스하려면 `Cargo.toml`에서 버전을 바꾸고, `cargo check`로 `Cargo.lock`을 업데이트하고, 커밋한 다음 `v0.1.0` 같은 태그를 푸시하세요.
그러면 GitHub Actions가 압축 파일을 빌드하고 릴리스를 게시합니다.

## 라이선스

[MIT](LICENSE). 상표와 타사 자료는 [NOTICE.md](NOTICE.md)에 있습니다.
