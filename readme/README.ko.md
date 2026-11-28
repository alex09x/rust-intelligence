<!-- translation-source: 5f0681d257692f70799f0b3fd92f03056c70018f -->

> [!NOTE]
> 이 문서는 커밋 [5f0681d](https://github.com/alex09x/rust-intelligence/blob/5f0681d257692f70799f0b3fd92f03056c70018f/README.md) 시점의 영어 README 번역입니다. 공식적이고 가장 최신인 버전은 [영어 README](https://github.com/alex09x/rust-intelligence/blob/main/README.md)입니다.

<p align="center">
  <img src="../site/assets/logo-minimal.svg" width="96" height="96" alt="ridx logo">
</p>

<h1 align="center">Rust Intelligence (<code>ridx</code>)</h1>

<p align="center">
  <b>메모리에 두 번째 컴파일러를 두지 않는 Rust 코드 인텔리전스.</b><br>
  rustc가 이미 계산한 결과로 답하는 Rust 언어 서버.
</p>

<p align="center">
  <a href="https://rust-intelligence.com"><img src="https://img.shields.io/badge/site-rust--intelligence.com-f74c00" alt="Website"></a>
  <img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-c9ced4" alt="License: MIT OR Apache-2.0">
  <img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS%20%7C%20Windows-1b1d20" alt="Platforms: Linux, macOS, Windows">
  <img src="https://img.shields.io/badge/protocol-LSP-1b1d20" alt="Language Server Protocol">
  <a href="https://doi.org/10.5281/zenodo.24379816"><img src="https://zenodo.org/badge/DOI/10.5281/zenodo.24379816.svg" alt="DOI: 10.5281/zenodo.24379816"></a>
</p>

<p align="center">
  <a href="https://github.com/alex09x/rust-intelligence/blob/main/README.md">English</a> ·
  <a href="https://github.com/alex09x/rust-intelligence/blob/main/readme/README.ru.md">Русский</a> ·
  <a href="https://github.com/alex09x/rust-intelligence/blob/main/readme/README.zh-CN.md">简体中文</a> ·
  <a href="https://github.com/alex09x/rust-intelligence/blob/main/readme/README.es.md">Español</a> ·
  <a href="https://github.com/alex09x/rust-intelligence/blob/main/readme/README.pt-BR.md">Português (Brasil)</a> ·
  <a href="https://github.com/alex09x/rust-intelligence/blob/main/readme/README.ja.md">日本語</a> ·
  <a href="https://github.com/alex09x/rust-intelligence/blob/main/readme/README.de.md">Deutsch</a> ·
  <a href="https://github.com/alex09x/rust-intelligence/blob/main/readme/README.fr.md">Français</a> ·
  <b><a href="https://github.com/alex09x/rust-intelligence/blob/main/readme/README.ko.md">한국어</a></b> ·
  <a href="https://github.com/alex09x/rust-intelligence/blob/main/readme/README.ar.md">العربية</a>
</p>

`ridx`는 `cargo check` 중에 정의, 참조, 타입을 한 번만 바이너리 인덱스에 기록하고, 그 인덱스를 디스크에서
바로 읽습니다. 에디터는 두 번째 컴파일러를 메모리에 띄우지 않고도 이동, 호버, 자동 완성, 참조 찾기,
이름 바꾸기를 사용할 수 있습니다.

Linux, macOS, Windows를 지원합니다. Rust Project 및 Rust Foundation과 무관합니다.

---

## 왜 ridx인가

- **rust-analyzer는 워크스페이스 전체에 대한 자체 분석을 메모리에 유지합니다**: 아래 측정에서 serde는 1.4 GB,
  Bevy는 11.0 GB였습니다. rustc가 `cargo check` 때마다 어차피 수행하는 이름 해석, 매크로 확장, 타입 추론을 반복합니다.
- **분석 대상의 대부분은 의존성과 std**로, 아무도 편집하지 않는 코드입니다. `ridx`는 의존성마다 한 번만
  인덱싱하고 머신의 모든 프로젝트와 worktree에서 공유합니다.
- **입력 중인 코드도 동작합니다**: 저장하지 않은 편집에는 인덱스 위의 메모리 계층이 바로 답하고, 마지막 편집 후
  250 ms가 지나면 편집된 크레이트가 버퍼에서 세션 인덱스로 컴파일되므로 참조와 이름 변경도 새 코드를 봅니다. 그 안의 컴파일러 오류도 보고됩니다.

## 측정

두 서버에 같은 에디터 세션을 실행했습니다. 각 저장소의 파일 40개를 하나씩 열어 문서 심볼, 시맨틱 토큰, 접기,
인레이 힌트를 요청하고, 샘플링한 위치에서 호버, 정의, 타입 정의, 하이라이트, 참조, 자동 완성을 요청한 뒤
한 번 편집합니다. 최대치에는 자식 프로세스가 포함되며, 서버 프로세스만의 값도 따로 표시합니다.

| 저장소 | 서버 프로세스, ridx / rust-analyzer | 자식 프로세스 포함 최대치 | 세션 CPU 시간 | 시작부터 준비까지 |
|---|---:|---:|---:|---:|
| serde | 82 MB / 1.4 GB | 507 MB / 1.4 GB | 4.10 s / 7.18 s | 0.12 s / 3.32 s |
| tokio | 225 MB / 3.2 GB | 225 MB / 3.3 GB | 2.58 s / 38.1 s | 0.41 s / 5.97 s |
| rust-analyzer | 468 MB / 4.3 GB | 3.0 GB / 4.4 GB | 36.4 s / 57.5 s | 0.91 s / 5.53 s |
| bevy | 940 MB / 10.8 GB | 7.4 GB / 11.0 GB | 72.8 s / 215.9 s | 1.42 s / 16.4 s |

- ridx 0.3.16과 rust-analyzer 1.98.1, 2026-11-27; Linux 6.8, AMD Ryzen 9 7950X, 64 GB에서 2회 실행했고 서버는 하나씩 실행했습니다.
  표는 서버 프로세스를 자식 프로세스와 따로 기록한 두 번째 실행입니다. 원시 결과: [`bench/published/resources_v0.3.16_ram9_pass2.jsonl`](../bench/published/resources_v0.3.16_ram9_pass2.jsonl),
  첫 번째 실행: [`…_pass1.jsonl`](../bench/published/resources_v0.3.16_ram9_pass1.jsonl), 스크립트: [`bench/measure_resources.py`](../bench/measure_resources.py); 메서드별 지연 시간은 원시 결과와 사이트에 있습니다.
- **포함되지 않은 것**: ridx는 미리 만든 인덱스(`ridx index`, ridx 드라이버를 쓰는 `cargo check`)에서
  답하며, 큰 워크스페이스에서는 처음에 몇 분이 걸립니다. rust-analyzer는 시작할 때마다 워크스페이스를 분석하고,
  그 시간은 rust-analyzer의 수치에 포함됩니다.
- **"준비"** 는 ridx의 경우 `initialize`에 대한 응답(그 후에도 캐시는 백그라운드에서 예열됨)이고,
  rust-analyzer의 경우 분석 종료 후 메시지가 없는 0.5 s까지입니다.
- **메모리**: ridx의 수치에는 디스크에서 매핑한 인덱스 페이지가 포함되며, 커널은 메모리가 부족하면 이를
  버리고 다시 읽을 수 있습니다. rust-analyzer의 수치는 자체 힙입니다.
- **컴파일러 실행은 ridx의 최대치에 들어가고 rust-analyzer의 최대치에는 들어가지 않습니다**: ridx는 진단을 위해
  `cargo check`를 시작하고 편집할 때마다 편집된 crate를 컴파일하며, 세션은 40개 파일을 모두 편집하므로 이
  프로세스들이 최대치에 포함됩니다. 마지막 편집 후 몇 초 안에 끝납니다. rust-analyzer는 저장할 때만
  `cargo check`를 실행하고, 세션은 아무것도 저장하지 않습니다.
- rust-analyzer는 저장소마다 26–31개의 요청에 오류로 응답했고 ridx는 하나도 없었습니다. 오류 종류는 기록하지
  않았습니다. 오류가 난 요청도 지연 시간 수치에 포함됩니다.

LSP 메서드별로 rust-analyzer와 답이 일치하는 정도는 [`bench/`](../bench/)의 테스트 모음으로 측정하고
릴리스마다 [`CHANGELOG.md`](../CHANGELOG.md)에 기록합니다. `v0.2.0`의 78개 메서드 전체 매트릭스는
[`docs/BENCHMARK_MATRIX.md`](../docs/BENCHMARK_MATRIX.md)와
[`LSP_BENCHMARK_COMPARISON_REPORT.md`](../LSP_BENCHMARK_COMPARISON_REPORT.md)에 있습니다.

---

## 설치

Linux(x86_64, arm64), macOS(Apple Silicon, Intel), Windows(x86_64)에서
[rustup](https://rustup.rs)이 필요합니다:

```bash
curl -fsSL https://rust-intelligence.com/install.sh | sh
```

Windows에서는 PowerShell에서:

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://rust-intelligence.com/install.ps1 | iex"
```

설치 스크립트는 Rust 1.98.1(`ridx-driver`가 그 안에서 실행되는 툴체인으로, 해당 컴파일러의 라이브러리에
링크됩니다. 여러분의 프로젝트는 어떤 툴체인을 써도 되며, ridx가 올바른 툴체인으로 인덱스를 빌드합니다)을
추가하고, GitHub에서 플랫폼용 릴리스 아카이브를 받아 SHA-256을 확인한 뒤 `ridx`와 `ridx-driver`를
`~/.local/bin`에 둡니다(Windows에서는 `%USERPROFILE%\.local\bin`에 두고 PATH에 추가합니다.
`RIDX_INSTALL_DIR`로 변경, `RIDX_VERSION=v0.3.14`로 릴리스 고정).

또는 [crates.io](https://crates.io/crates/ridx)에서 설치합니다. 두 바이너리 모두 Rust 1.98.1로 빌드하세요. `ridx-driver`는
그 컴파일러 자체의 라이브러리에 링크되므로 `rustc-dev`와 아래 두 플래그가 필요하고, `ridx`는 자신을 빌드한
툴체인으로 인덱스를 만듭니다. 저장소를 체크아웃했다면 크레이트 이름 대신 `--path crates/ridx`와
`--path crates/ridx-driver`를 쓰세요.

```bash
rustup toolchain install 1.98.1 --profile minimal --component rustc-dev,rust-src
cargo +1.98.1 install ridx
RUSTC_BOOTSTRAP=1 RUSTFLAGS="-C prefer-dynamic" cargo +1.98.1 install ridx-driver
```

그다음 에디터에서 Cargo 워크스페이스를 엽니다. 아직 인덱스가 없으면 `ridx`가 처음 사용할 때 만들고 진행 상황을
에디터에 표시합니다. 빌드가 끝나면 인덱스를 다시 불러오고, 저장 후에는 백그라운드에서 다시 인덱싱합니다.
셸에서는 `ridx index .`로 만듭니다(`--all-features`, `--target <triple>`로 cfg 선택).

데스크톱 에디터가 `ridx`를 찾지 못하면 `which ridx`가 알려 주는 전체 경로를 지정하세요.

## 에디터

하위 명령 없이 실행한 `ridx`는 명령줄에서 `rust-analyzer`처럼 동작하므로(`--version`, `--stdio`,
`--log-file`, `--print-config-schema`), rust-analyzer용으로 설정한 에디터가 대신 ridx를 실행할 수 있습니다.

- **VS Code**: [Rust Intelligence](https://marketplace.visualstudio.com/items?itemName=alex09x.rust-intelligence) 확장
  ([`editors/vscode`](../editors/vscode))이 `ridx lsp`를 실행하고, `ridx`를 찾지 못하면 설치를 제안합니다.
  또는 rust-analyzer 확장을 `ridx`로 향하게 할 수 있습니다:
  [`docs/editors/vscode-settings.json`](../docs/editors/vscode-settings.json)(`"rust-analyzer.server.path": "ridx"`).
- **Zed**: [`editors/zed`](../editors/zed) 확장이 `ridx lsp`를 `rust-intelligence` 언어 서버로 등록하고,
  PATH에 `ridx`가 없으면 내려받습니다(명령 팔레트: `zed: install dev extension`).
  [`docs/editors/zed-settings.json`](../docs/editors/zed-settings.json)이 Rust에 이를 선택합니다.
- **Neovim**: [`docs/editors/neovim-lspconfig.lua`](../docs/editors/neovim-lspconfig.lua)(`cmd = { "ridx" }`,
  루트를 먼저 `Cargo.lock`으로 찾으므로 워크스페이스 멤버를 열어도 워크스페이스 전체 인덱스를 씁니다).
- **Helix**: [`docs/editors/helix-languages.toml`](../docs/editors/helix-languages.toml) 가 언어 서버 `ridx` 를 선언하고 `languages.toml` 에서 Rust용으로 선택합니다.

## 셸에서

```bash
ridx index .                     # build or refresh the index
ridx def . my_crate::run         # go to definition, by path or file:line:col
ridx refs . src/main.rs:12:15    # references across the workspace and its dependencies
ridx hover . src/main.rs:12:15
ridx type-at . src/main.rs:12:15
ridx symbols . Config
ridx inspect .                   # shards, crates and record counts
ridx compare -c all . my_crate::run   # side by side with rust-analyzer
```

---

## LSP 메서드

| 분류 | 메서드 |
|---|---|
| 탐색 | `definition`, `declaration`, `implementation`, `typeDefinition` |
| 참조 | `references`, `documentHighlight` |
| 인텔리전스 | `hover`, `completion` (자동 임포트 포함), `signatureHelp`, `inlayHint`, `semanticTokens` |
| 계층 | `prepareCallHierarchy`, `incomingCalls`, `outgoingCalls`, `prepareTypeHierarchy`, `supertypes`, `subtypes` |
| 리팩터링 | `prepareRename`, `rename`, `codeAction` (컴파일을 깨뜨리지 않는 어시스트), `executeCommand` |
| 서식 | `formatting`, `rangeFormatting` |
| 심볼 | `documentSymbol`, `workspace/symbol` |
| 진단 | 저장 시 백그라운드 `cargo check`와 저장하지 않은 버퍼의 컴파일에서 나온 `publishDiagnostics`, 풀 방식 진단 |
| 워크스페이스 | `didChangeWorkspaceFolders`, `didChangeWatchedFiles`, 다중 루트 |

## 동작 방식

<p align="center"><img src="../site/assets/architecture.svg" width="900" alt="How ridx works: at build time cargo check runs ridx-driver inside rustc and writes .ridx shards to disk; at edit time ridx lsp maps them and answers the editor"></p>

rustc는 이미 `cargo check`를 할 때마다 모든 이름을 해석하고, 모든 매크로를 확장하고, 모든 타입을 추론합니다.
`ridx`는 그 답을 다시 계산하지 않고 저장해 둡니다.

- **인덱스는 컴파일러가 씁니다.** `ridx index`는 `ridx-driver`를 rustc 래퍼로 삼아 `cargo check`를 실행합니다.
  분석이 끝나면 드라이버가 HIR과 rustc의 타입 검사 결과를 순회해 크레이트마다 `.ridx` 샤드를 하나씩
  씁니다. 정의, 해석된 모든 참조(메서드 호출과 필드는 자동 역참조와 트레이트 선택을 거쳐 rustc가 해석한
  그대로), 타입, impl, 필드, 제네릭, 매크로, `use` 항목입니다. 그다음 컴파일은 평소대로 이어지므로 검사
  자체는 달라지지 않습니다.
- **의존성은 머신당 한 번만 인덱싱됩니다.** 의존성의 샤드는 내용 주소 기반 저장소에 들어가며, 키는
  크레이트, 버전, 타깃, cfg 플래그, 그리고 컴파일할 때 참조한 산출물의 다이제스트로 만들어집니다. 유효한
  샤드가 이미 있으면 드라이버는 그 크레이트를 다시 추출하지 않습니다. 프로젝트와 worktree가 이 샤드를 공유하고,
  `std`, `core`, `alloc`은 툴체인마다 한 번만 인덱싱됩니다.
- **읽기는 파싱이 아니라 매핑입니다.** v5 샤드는 리틀 엔디언이며 8바이트로 정렬된 섹션에 고정 크기 레코드가
  담깁니다. 문자열 풀, 파일(16 B), FNV-1a 해시 인덱스가 있는 정의(40 B), 위치순으로 정렬되고 대상
  해시 인덱스가 있는 참조(48 B), 그리고 타입, impl, 필드, 제네릭 테이블입니다. 조회는 매핑된 페이지 위의
  해시 탐색, 이진 탐색 또는 순차 탐색입니다. 아무도 요청하지 않는 페이지는 한 번도 읽히지 않고, 나머지는
  메모리가 부족할 때 커널이 내보낼 수 있습니다.
- **재빌드는 증분적이고 안전합니다.** 저장 후 서버는 백그라운드에서 다시 인덱싱합니다. 워크스페이스 소스만 바뀌었다면
  Cargo 없이 바뀐 크레이트에 대해 드라이버를 직접 호출합니다. 컴파일 오류가 있는 크레이트는 해석된 모든 것으로
  인덱싱되고, 컴파일러가 거기까지 진행하지 못하는 크레이트(구문 오류)는 마지막으로 성공한 샤드를 유지합니다. 다른
  feature 조합이나 타깃은 첫 번째 옆에 자기 변형을 갖습니다.
- **빌드 사이에 입력한 코드**는 컴파일된 텍스트에 줄 단위로 대응되고, 편집된 코드는 컴파일러 없는 작은 프런트엔드
  ([`crates/ridx-syntax`](../crates/ridx-syntax): 렉서, 파서, 이름 해석, 타입 추론)가 분석하며 나머지 모든 타입과
  항목은 인덱스에서 읽습니다. 마지막 편집 후 250 ms가 지나면 편집된 버퍼를 가진 크레이트가 그 텍스트로부터 세션
  인덱스로 컴파일되고(파일에는 아무것도 쓰지 않습니다), 다음 빌드까지 참조, 이름 변경, 탐색에 답합니다.

샤드 레이아웃과 각 부분이 코드의 어디에 있는지를 포함한 전체 설계:
[`docs/ARCHITECTURE.md`](../docs/ARCHITECTURE.md).

## 알려진 제한

- **저장하지 않은 코드는 조금 늦게 인덱스에 반영됩니다.** 편집된 크레이트는 마지막 편집 후 250 ms에 버퍼에서
  컴파일되며, 큰 크레이트에서는 1초 미만에서 몇 초가 걸립니다. 그 전까지 참조와 탐색은 이전 인덱스를 편집에 맞춰
  대응한 결과에서 옵니다. 편집된 크레이트에 의존하는 크레이트는 저장 후에 변경을 봅니다.
- **cfg는 하나뿐입니다.** `cargo check`처럼 인덱스는 하나의 타깃과 하나의 피처 집합만 봅니다. 다른
  `#[cfg]`나 피처 뒤의 코드는 인덱싱되지 않습니다. `ridx index --all-features` / `--target`으로 선택합니다.
- **미리 빌드된 바이너리**는 Linux x86_64와 arm64, Apple Silicon과 Intel의 macOS, Windows x86_64용입니다.
  그 밖의 플랫폼에서는 crates.io에서 설치하세요.
- **표준 라이브러리**: `std`, `core`, `alloc`으로의 이동과 호버는 동작합니다. 이에 대한 참조는 워크스페이스
  안에서만 찾으며 이름을 바꿀 수 없습니다.
- `vec![]`는 `Vec`에 대한 참조로 셉니다. rust-analyzer는 세지 않습니다.

---

## 개발

모든 소스 파일은 400줄 이하입니다.

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## 인용

연구나 문서에서 ridx를 사용한다면 Zenodo에 보관된 릴리스를 인용해 주세요:
프로젝트 전체는 [10.5281/zenodo.24379816](https://doi.org/10.5281/zenodo.24379816)(최신 버전으로 연결), 정확히 0.3.18은 [10.5281/zenodo.24624961](https://doi.org/10.5281/zenodo.24624961).
[`CITATION.cff`](../CITATION.cff)에 GitHub의 "Cite this repository"가 사용하는 메타데이터가 있습니다.

```bibtex
@software{panasenko_2026_24624961,
  author    = {Panasenko, Alexander},
  title     = {Rust Intelligence (ridx) — a Rust language server answering from a compiler-built on-disk index},
  month     = nov,
  year      = 2026,
  publisher = {Zenodo},
  version   = {0.3.18},
  doi       = {10.5281/zenodo.24624961},
  url       = {https://doi.org/10.5281/zenodo.24624961},
}
```

## 라이선스

다음 중 하나의 라이선스로 제공됩니다:

- Apache License, Version 2.0 ([LICENSE-APACHE](../LICENSE-APACHE) 또는 http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](../LICENSE-MIT) 또는 http://opensource.org/licenses/MIT)

원하는 쪽을 선택할 수 있습니다.
