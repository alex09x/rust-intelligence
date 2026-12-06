# Changelog

All notable changes to `rust-intelligence` (`ridx`) are documented in this file.

## [Unreleased]

Verified by the workspace test suite, by two tests that run Cargo on a workspace with a crate that has errors, by a test with the real driver in which a name inside `expr?` went to `ControlFlow::Continue` before the change, by the built binary at the positions where these were found, and on macOS in a workspace built like that one. The index format is unchanged.

### Fixed
- **A save goes through the fast path after a check that failed but left every crate indexed.** The fast path compiles the edited crates itself and ran only after a Cargo check that exited without an error. In a workspace where a member crate uses a dependency that builds only on Linux, opened on macOS, every check fails, so every save went through Cargo: 21 to 39 s each in the workspace where this was found. A failed check still indexes the crate with errors as it is, and the crates Cargo leaves out behind it keep their last index. The check now counts as complete when every target that `cargo check --workspace --all-targets` compiles has an index, and the fast path takes the next save. Build scripts are not counted, and neither are targets whose required features the check does not turn on. In that workspace a reindex with nothing changed takes 0.65 s instead of 26 s. In a workspace built the same way, an edit of the module that uses the Linux-only dependency is indexed in 0.16 s, where 0.3.26 ran Cargo again. A target that was never indexed still sends the next save to Cargo, and the run names it on a `Not indexed` line. So does a check limited to one package with `-p`. A crate that Cargo left out behind an error after a manifest edit keeps its last index, but the fast path does not compile it from the arguments of the previous configuration, where a dependency added since has no `--extern`. A target that cannot build on this platform at all, because it depends on a crate that does not, no longer holds the fast path back: in a second workspace a new binary of that kind sent every save to Cargo for 26 to 38 s, and the run now names it on a `Not built here` line. How many units each target has comes from Cargo's own plan (`cargo check --unit-graph`), with `cargo metadata` as the fallback.
- **Go to definition reaches into a dependency that does not build on this platform.** The driver compiles an empty stand-in for such a crate (a Linux-only one stops the compiler on macOS with `compile_error!`), so nothing the workspace uses from it had a reference. Ctrl+click on a method of one of its types did nothing, and one of its types opened an older version of the crate that another dependency built. When the index has no answer, or answers from another version of such a crate, the name is now looked up in that crate's sources, in the version Cargo.lock names: a method after `.`, an item of the type or module before `::`, else an item of that name. Words in strings, comments and attributes are not looked up, and neither are the crate's build script, tests and examples. In the workspace where this was found, 37 such names that gave nothing now open their definitions, and 122 that opened the older version open the one in use. The first lookup reads the crates' sources in about 0.3 s; later ones take 1 to 5 ms. A field after `.` is looked up as well as a method (`event.asset_id`), and of several members named alike, those of a type the file names answer. In a file of such a crate itself, opened from one of its definitions, its own items answer by their bare names.
- **Completion while typing is several times faster.** In a 3,000-line file of a workspace of 1,092 crates, a completion of `p` took 1.7 s, and the requests typed after it waited behind it. For each of thousands of candidates the names imported at the cursor were read again from the whole file, and the candidates were matched by their full paths, which contain `p` in most cases, though the editor filters completions by their label. The imports are now read once per completion, candidates are matched by name, and whether a file belongs to a binary only is asked once per file. `p` takes 271 ms, `pl` 332 ms, `plac` 110 ms.
- **A save no longer stalls the editor for a second.** After a rescan Zed reports every file of the tree as changed. The server read and hashed each of them twice on the request loop, and highlights, inlay hints and code actions waited 0.7 to 1.2 s behind that. It now runs on a thread.
- **Go to definition no longer jumps into the standard library, or to an unrelated item, from a name it cannot resolve.** The compiler writes `expr?` as `match Try::branch(expr) { ControlFlow::Continue(v) => v, … }` and gives the `Continue` pattern the span of the whole expression; `.await`, `for` and macros like `tokio::select!` write such code too. When the name under the cursor had no reference of its own, for example a type of a dependency that does not build on the platform, that generated reference answered: in Zed, Ctrl+click on such a type in a line ending with `?` opened `ControlFlow::Continue` in core. A reference an expansion wrote now answers only for a name it spells. A definition that merely contains the cursor answers only on its own line, so a name deep inside a function, or inside `tokio::select!`, no longer goes to that function or to the `_0` type parameter the macro writes. In a comment or on punctuation nothing answers. On the first line of a file that starts with a byte order mark, the name under the cursor was read one column off; that is fixed as well.
- **Crates indexed by an older driver are indexed again.** Their sidecars hash only the files under the package's directory and list none of the crate's other sources. Seeding matched them on those files alone, so a crate that includes files from elsewhere by `#[path]` was copied into every new variant next to the unit Cargo builds now, with definitions from a text months old: Ctrl+click on a method went to a test function that has since moved about 2,500 lines down the file. Seeding no longer takes such a sidecar, and the fast path sends a variant that still has one to Cargo once, which indexes those crates again. In the workspace where this was found, that run replaced 10 units of the older driver, two of which stood next to current units of the same crate.

## [0.3.26] - 2026-12-06

Comments only: four comments added in 0.3.25 are reworded. The code, the index format and the behavior are those of 0.3.25.

## [0.3.25] - 2026-12-06

Verified by the workspace test suite and by tests that fail without the change: a seeded shard held open keeps its bytes; after a dependency edit the next run finds the variant it published; a crate that stops parsing after Cargo.lock is rewritten keeps its last good shard. The index format is unchanged.

### Fixed
- **A reindex no longer crashes the server that reads the index.** When a run seeds a variant that already has shards, which is the case for the published variant being indexed again, it copied shards from earlier variants over them with `fs::copy`. On an existing file that truncates the file and writes it again in place. A server reading that shard through `mmap` got `SIGBUS` on its next read past the new end, and Zed kept showing "Indexing" with no server behind it until the server was restarted. Seeded shards and sidecars are now written to a new file and renamed over the old one, so a reader keeps the file it opened.
- **An edit of a member's dependencies builds one new variant, not two.** A variant is named by the workspace's manifests and its Cargo.lock. The run read the lock before `cargo metadata` rewrote it for the edited manifest, so it built a variant that no state names, and the next run built another one, about a minute of Cargo each on a large workspace. The variant is now named after `cargo metadata` has updated the lock.

## [0.3.24] - 2026-12-05

Verified by the workspace test suite, by routing tests that build the layouts on disk (a `..` path through a real directory, through a symlinked one and through a missing one, a file that is itself a link, a buffer never saved), by an LSP session on a private workspace with this layout, and in Zed 1.28.1 on the MacBook stand. The index format is unchanged.

### Fixed
- **Navigation works in a module that a crate includes from outside its package.** In a workspace where a member crate includes the root package's `src/` by `#[path = "../../../src/…"]`, the files there are compiled only by that crate. Go to definition, hover and references in those files gave nothing in Zed, and Ctrl+click did nothing. rustc names such a file relative to the workspace root, as `crates/core/src/../../../src/api/client.rs`, and the index stores it in that form. An editor asks with the absolute path. The lookup matched it against the root package's crates, whose directory holds `src/`, and in the member crate it only tried the path relative to the crate's own directory. A workspace crate is now also asked for the path relative to the workspace root, and a file that none of the crates under its directory compiles goes to the workspace crates that do. Dependencies are still matched only under their own package. A stored path with `..` counts only when it reaches the requested file on disk, so a symlinked directory cannot pass off another file as this one. In the one workspace measured, which has this layout, 289 more of 1,265 identifiers over 8 files answer go to definition. 44 that pointed at a fallback (a module's first line, an item of the same name in another crate) now point where the compiler resolved them, and none that answered before is lost. In files inside their own package nothing changed. A request in a file that no crate compiles takes as long as before (5.2 ms against 5.1 ms).

## [0.3.23] - 2026-12-04

Verified by the workspace test suite, by an e2e test that indexes a crate with a `#[path]` module outside its directory through the real driver and edits that module on the fast path and through Cargo, by a test that runs Cargo the way the index runs it, and in Zed 1.28.1 on the BTCR copy of the MacBook stand: go to definition after a function moved 30 lines down, and the progress of a cold BTCR index (87 reports, 2% to 99%). The index format is unchanged.

### Added
- **The indexing progress says how far it is.** In Zed, a first index of a large workspace showed "Indexing BTCR" in the status bar for minutes with nothing moving. The background run now has Cargo write its progress line into the run's log, and the server reads that line twice a second. It reports the units built out of all of them, the crates being built, and a percentage over every workspace being indexed. On BTCR, Zed shows `Indexing (62%): BTCR 464/747 (darling, signatory, …`, and for the last 40 seconds `Indexing (99%): BTCR 746/747 (tester_core(test))`. There is no count before Cargo starts building (while it resolves and downloads), on the fast path that does not run Cargo, or with Mitts as the builder, because Mitts writes no progress line. The reason a failed run gives in `ridx/status` skips these lines.

### Fixed
- **Go to definition finds a function again after an edit of a module the crate includes from outside its directory.** In Zed, F12 on a function of BTCR's `bot-core`, whose modules are all `#[path = "../../../src/…"]`, opened the references panel. The driver hashed only the files under the package's directory, which for `bot-core` is its `lib.rs` alone. An edit anywhere else in `src/` was "up to date" on the fast path, and when Cargo rebuilt the crate, the driver took the shard from before the edit as current. The index kept the function at its old line, the server answered the definition request with nothing, and Zed fell back to finding references. The driver now hashes every file of the crate wherever it lies. An index written by 0.3.22 or earlier lists those files without hashes, so its next reindex compiles such crates once, on the fast path or through Cargo.

## [0.3.22] - 2026-12-04

Verified by the workspace test suite, by a test of the reason on three logs (a crate nested in a workspace that does not list it, a compile error, a run killed by a signal), and by the built binary on such a nested crate. The index format is unchanged.

### Fixed
- **A failed index says what Cargo reported** (from prod-code). `ridx/status` and the end of the indexing progress gave the run's own last line as the reason, "cargo check exited with status exit status: 101". Cargo's reason ("current package believes it's in a workspace when it's not") was above it, in a log that an agent reading the status usually cannot reach. The reason is now the first error Cargo, rustc or ridx wrote, with the place for a compile error (`error[E0425]: cannot find function ... (src/main.rs:3:5)`), and a check's exit reads "status 101".

## [0.3.21] - 2026-12-04

Verified by the workspace test suite, by unit tests of the naming (two binaries sharing a module, targets sharing a root file, dep-info parsing, targets from `cargo metadata`) and by an e2e test that runs `cargo check` on the crate of issue #17 and fails without the change. The index format is unchanged.

### Fixed
- **A warning that holds in only some of the targets compiling a file names them** (issue #17, from prod-code). A module declared by two binaries got the `dead_code` warnings of the binary that includes it without using it, worded as if nothing used the items, while `cargo check --bins` heads those warnings `(bin "other")`. Such a diagnostic now ends its first line with the targets that report it: ``trait `Shape` is never used (in bin `other`)``. A diagnostic reported by every target compiling the file stays as it was, and a library and its unit tests count as one target. The check reads each workspace target's sources from the dep-info rustc writes beside its metadata. A session compile of unsaved buffers takes each unit's target from `cargo metadata`, so a binary example is an example and a `[[test]]` declared at another path keeps its name. Only a target known to have compiled the file to the end can show that a diagnostic is missing from it. Pushed and pulled diagnostics both carry the name.

## [0.3.20] - 2026-12-01

Verified by the workspace test suite, by unit tests of the keywords at each kind of place (written from rust-analyzer 1.98.1's answers for the same sources), by a `textDocument/completion` test of the edit, and in Zed on BTCR, where `ret` in `async fn main() -> Result<(), DynError>` lists `return` first and accepting it gives `return ;` with the cursor before the `;`. The index format is unchanged.

### Fixed
- **Completion offers the keywords the place allows.** Typing `ret` in a function body did not offer `return`: ridx sent no keyword except `await` after a dot. Keywords now come as rust-analyzer offers them, in its order and with its snippets. Where a statement starts, that is `match`, `while`, `loop`, `if`, `for`, `let`, `return` (with `;`, and with a value when the function, closure or async block returns one), `else` after an `if`, `break` and `continue` in a loop body, and the items (`fn`, `struct`, `impl`, …). Where a value goes, `unsafe` and `const` blocks and `if` with its `else`. A condition gets `let`, the spot after `&` gets `raw` and `mut`, a type `dyn`, `impl`, `fn` and `for`, a binding `ref` and `mut`. An item list gets the items its container (module, impl, trait, extern block) and the modifiers before the name allow, and a path's first segment `self::`, `crate::` and `super::`. Where rust-analyzer offers code that does not compile, ridx does not: no `break` or `continue` inside an async block in a loop, and without snippet support `letm` inserts `let mut` and `impl for` inserts `impl` (rust-analyzer inserts the label; the other keywords insert themselves). In an extern block `pub` goes on with `unsafe`, `fn` and `static`, and after `pub extern "C"` comes `fn`. Keywords rank after the names in scope and before the names that come with an import.

## [0.3.19] - 2026-11-29

Verified by the workspace test suite, by unit tests of the refresh (twenty reports at once, an answer to another request, a client that does not answer, a refresh held back with nothing more reported) and by an e2e test of twenty check reports in a row. The index format is unchanged.

### Fixed
- **A check's diagnostics ask the editor to pull them once, not once per file.** For an editor that pulls diagnostics and takes `workspace/diagnostic/refresh` (Zed), every file a check reported and every session index sent its own refresh: Zed got some twenty in the same millisecond, every two seconds while files were changing (about 1,240 in seven minutes on a workspace an agent was editing), and pulled the diagnostics of the whole workspace for each. A refresh now goes only when the editor has answered the last one; one asked for meanwhile goes on that answer, so the pull still follows the last report, and an editor that never answers is asked again after 5 s.

## [0.3.18] - 2026-11-28

Verified by the workspace test suite, by regression tests of seeding (a dependency never compiled, fingerprints of names sharing a prefix or differing in - and _, no earlier variant), of `ridx/status` and of `workspace/symbol` paths, and on tokio (b2636752, Linux x86_64), where a new variant checked 0 units again in 6–7 s against 56 in 14–17 s for 0.3.16. The index format is unchanged.

### Fixed
- **A change of `Cargo.toml` or `Cargo.lock` no longer makes Cargo check dependencies again** (prod-code #2101: on a large workspace whose agent was adding a dependency, every reindex took 45–60 s, one after the other). Such a change gives the index a new variant, which takes what it can from the earlier ones; for the packages it cannot take, ridx removes Cargo's fingerprints so the driver runs on them. Two things made that set far too large. A dependency `cargo metadata` resolves but `cargo check` never compiles (another platform's, one only an unchecked target uses) has no sidecar in any variant, and was invalidated every time with everything depending on it; it is now left to Cargo, which compiles it, and the crates depending on it, if it is new. And the fingerprints were removed by name prefix, so `tokio` took `tokio-macros-…`, `futures` all the `futures-*` crates, and a `hashbrown` never compiled the fingerprints of another `hashbrown` that was; they now match the package's name exactly. On tokio (b2636752, Linux x86_64), with `Cargo.lock` removed and back so each run indexes a new variant: 0.3.16 checked 56 of 151 units again in 14–17 s (two runs each way: 14.1, 14.8, 17.2 and 15.2 s), the fix none in 6–7 s, with the same 616 shards published (only the build-script probe crates of `autocfg`, rebuilt by 0.3.16, differ). The index log says, under `Seeded`, how many packages a new variant took, how many Cargo checks again and why (`RIDX_SEED_LOG=1` lists every one).
- **`workspace/symbol` gives a method of a generic impl its type as container**: `recv_many` in `impl<T> Receiver<T>` came back with `containerName: "<T>"`, the impl's generic list, and now with `Receiver`; a method of a trait impl gets the implementing type (prod-code, on rapidfire).
- **A path query of `workspace/symbol` finds a dependency's item**: `rapidfire::mpsc::bounded` and `mpsc::bounded` came back empty in a crate depending on rapidfire while `bounded` found it. A path query now matches an item's path with its crate's name in front and without the generic lists of its impl (`Receiver::recv_many` finds `mpsc::Receiver::<T>::recv_many`), and searches the dependencies when nothing of the workspace matches, as a plain name does.

### Added
- **`ridx/status` says what the loaded index does not cover yet**: per root, `changedFiles` (at most 100) and `changedFileCount`, the files changed since the index the server loaded, and `buildingForMs`, how long the current run has been going. A client can answer from the loaded index while a run rebuilds it, knowing which files its answers may be older than (prod-code #2101).

## [0.3.17] - 2026-11-27

Verified by the workspace test suite, by regression tests of seeding a package with 300 targets, and on Bevy (68c80f3b, Linux x86_64): from the same state (a variant built with `Cargo.lock`, then the lock removed so the next run seeds a new variant from it), 0.3.16 had not started `cargo check` after 15 minutes, and the fixed build started it after 7 s and finished the index in 304 s. The index format is unchanged.

### Fixed
- **A second index of a workspace without a committed `Cargo.lock` no longer hangs for hours before `cargo check` starts.** The first `cargo check` writes `Cargo.lock`, which is part of the variant id, so the second run indexes a new variant and seeds it from the earlier one. Seeding checked the earlier variant's sidecars of a package once for each sidecar the package has, each check reading every file they track: on Bevy (68c80f3b), whose root package has 1,391 sidecars (one per example) tracking 741,678 files, `ridx index` read 860 GB in 50 minutes on one core and had not finished. Each variant is now checked once per package and each source file is read once per run. Regression tests: a package with 300 targets is seeded with 300 sidecar checks and each file read once, and one stale sidecar among them invalidates the package in one pass (33,000 checks before the fix).

## [0.3.16] - 2026-11-26

Verified by the workspace test suite, by an e2e test with the real driver (a body edit leaves the dependents uncompiled, their definitions and references at the new lines; an edit of a dependent compiles first the one whose metadata is older; an item added compiles them all), and on ridx's own workspace, where after the edits measured below the references of every workspace shard equal those of a Cargo index of the same text. The index format is unchanged.

### Fixed
- **An edit compiles the crates depending on it only when it changes what they see** (issue #7). Each crate others depend on has an interface: its tokens without comments (doc comments, which a macro or a derive reads, stay), without the bodies of ordinary functions and without positions. A body edit, a comment, or lines added above a definition leave it as it was: the dependents are not compiled, and their references to the crate's definitions are moved to where those now are, in their shards. The bodies a dependent sees into stay in the interface: a `const fn`, an `async fn`, a function returning `impl Trait`, a body holding an `impl`, a call of a macro other than the standard library's or an attribute that may be a procedural macro (a derive other than the standard library's too), and every item under such an attribute; a macro call is kept whole, a file using `line!()` or `column!()` outside a body left out is compared with its positions, a Rust file the crate embeds with `include_str!` or `include_bytes!` is compared whole, and an item under `#[cfg(test)]` is left out. A reference that cannot be placed compiles its crate as before. A dependent not compiled keeps metadata built against the crate's older build, which rustc refuses next to the newer: it is compiled before any crate compiled against both. The first edit after a Cargo index is compared too (the interfaces are recorded after it, about 0.2 s for ridx's 65 units). On ridx's own workspace (release build, Linux x86_64, the same `ridx-driver`, two runs per binary, `ridx index` times against 0.3.15): a comment appended to `ridx-format` 10.1–15.8 s to 2.0–2.2 s (34 units compiled to 2), a second one 7.5–8.8 s to 2.1–2.3 s, a line added inside a body of `ridx-format` (the definitions below it moving) 10.6–21.4 s to 2.2–2.3 s, an edit of `ridx` itself 9.1–17.7 s to 5.3–6.0 s (7 units to 2 or 3). A third run on another node, after the release: 8.5 s to 1.8 s, 6.5 s to 1.9 s, 10.0 s to 1.9 s, 8.4 s to 4.7–5.0 s. These are the edits of the 0.3.15 entry, whose 20.0–20.1 s was the behaviour before its fix (7.8–7.9 s after it); the 0.3.15 times here are of other nodes under other load. After those edits every workspace shard's references (1,340,317 in 65 shards) equal those of a Cargo index of the same text. On prod-code's workspace (all its Linux nodes on 0.3.16), a comment line added inside a function body of a crate others depend on: the first lookup after the edit answered in 12 s end to end (sync and index gate), its reference already at the moved line; removing the line again 8 s.

## [0.3.15] - 2026-11-26

Verified by the workspace test suite and by the e2e tests of each fix: completion of built-in types with and without an index, a workspace whose dependency fails to compile, and the first edit after a Cargo index. The index format is unchanged.

### Fixed
- **Built-in types are completed where a type is typed**: `bool`, `char`, `str`, the integer and the float types come first, ordered by width (`u8` before `u128`), after `let x: u`, a parameter's or a closure parameter's `:`, `->`, `as`, `const`/`static` items, `fn(u`, `impl Fn(u`, and inside a tuple or an array type; also in a generic argument (`Vec<u`, `HashMap<String, u`, on the next line too), a struct's field and a struct literal's field. They come with no index too, in a crate that did not build. Where only a type can follow, functions, macros, constants and locals are left out; where a value may follow as well (`Vec<u` may be a const argument, `S { a: u` a value), nothing is. Before, `let x: u` offered `unreachable!`, `unimplemented!` and the workspace's names, and no `u8`.
- **A dependency that does not compile no longer leaves its dependents unindexed**: when a registry or git dependency's library or procedural macro fails, `ridx-driver` compiles an empty crate of the same name in its place, so Cargo goes on to the crates using it; they are indexed, their uses of that crate unresolved. `ridx index` names the crates standing in. On serde 69072f24, whose `test_suite` dev-dependency `trybuild` fails after a fresh resolve, the 18 test targets are indexed and 34 positions with no answer before resolve as rust-analyzer's do.
- **The first edit after a Cargo index is compiled from Cargo's incremental cache**: the direct path used an empty cache of its own and `--emit=metadata` in place of Cargo's `--emit=dep-info,metadata`, which makes rustc ignore a cache. It now emits `dep-info` as Cargo's check does and uses the cache each unit was last compiled with, when that lies under the workspace's `target`. On ridx's own workspace (release build, Linux x86_64, two runs per binary), a comment appended to `ridx-format`, 34 units compiled: 20.0–20.1 s to 7.8–7.9 s (issue #7). The second cache under `target/ridx-direct/incremental` (about 600 MB there) is no longer filled.
- A unit compiled by the direct path records the direct search path once: each run added another `-L` to its recorded arguments.

## [0.3.14] - 2026-11-25

Verified on GitHub's runners for each released platform: the release build indexes a small crate, `ridx def` resolves a method call, and an LSP session (initialize, didOpen, definition, hover and references of a method call, shutdown, exit) answers with the file URIs each client writes; on Windows x86_64 and Intel macOS the ridx-format, ridx-syntax, ridx and ridx-driver tests pass. The index format is unchanged.

### Added
- **Windows x86_64 and Intel macOS**: release archives `ridx-x86_64-pc-windows-msvc.zip` and `ridx-x86_64-apple-darwin.tar.gz` (signed and notarized, as the Apple Silicon build), a PowerShell installer (`irm https://rust-intelligence.com/install.ps1 | iex`, into `%USERPROFILE%\.local\bin`, added to the user's PATH), and `install.sh` for Intel Macs. On Windows, ridx finds `ridx-driver.exe`, gives it the compiler's DLLs on `PATH`, finds the rustup toolchain under `%USERPROFILE%\.rustup`, replaces a shard while the server holds it mapped (opened with delete sharing), reads `file:///c%3A/...` and `file:///C:/...` URIs as `C:\...` paths and answers with `file:///C:/...`, recognises Cargo's registry by a path with either separator, and tells a live server's session from an ended one with `tasklist` (Git's `kill` there knows only MSYS processes and swept live sessions).
- **The Zed extension installs ridx itself** (0.2.0, id `rust-intelligence-language-server` as Zed's registry asks of an extension that only provides a language server): with no `lsp.rust-intelligence.binary.path` and no `ridx` on the PATH, it downloads the latest GitHub release for the platform into its own directory and runs it from there, removing older versions. Checked in Zed 1.30.2 on macOS arm64 with `ridx` taken off the PATH: release 0.3.13 downloaded, the crate indexed by the downloaded `ridx-driver`, hover answered.

### Fixed
- **An edit that breaks the build is reindexed without Cargo**: the crate the compiler stops on is indexed as it is, as Cargo's check indexes it, the crates depending on it keep their last index, and the edit fixing it is compiled the same way. Before, both edits fell back to a full `cargo check`. On ridx's own workspace (release build, Linux x86_64), a type error or a missing module file appended to `ridx-format`: 3.8–4.1 s to 1.7–1.8 s, and the edit reverting it 8.8–10.4 s to 6.2–7.8 s (issue #7). A unit is compared with the hashes of its own sources only: those it recorded for a crate it imports could hold an older text and hide a change.
- A release binary on a machine without the Rust toolchain `ridx-driver` runs inside says so, with the command installing it (`Rust 1.98.1 is not installed … rustup toolchain install 1.98.1 --profile minimal --component rust-src`), in `ridx index` and at the end of the editor's indexing progress. Before, the editor showed only `cargo check exited with status 101`.
- The SCIP loader of `ridx compare` reads every range encoding of the current SCIP schema: the typed `single_line_range` and `multi_line_range` (taking precedence when set), and the deprecated `range` of three or four elements. Before, an occurrence with only a typed range was skipped, and a four-element range was read with its end line as the end column. One small index per encoding is in `crates/ridx/tests/fixtures/scip/`.

## [0.3.13] - 2026-11-23

Verified by the workspace test suite and by an LSP session against the release build on a Linux node: a completion asked right after a fresh crate was opened (its build script sleeping 4 s) answered after its first index with `HashMap` and `use std::collections::HashMap;`. The index format is unchanged.

### Fixed
- **Requests sent before a fresh crate's first index**: a request at a position in a document whose root is being indexed for the first time, with no index holding it, waits for that index (up to 30 s) and is answered from it, as rust-analyzer answers once loaded. Before, completion of `HashMa` in a crate just opened answered `[]` (issue #8). Past the deadline, or when the first index fails, the request is answered as before, never with an error.
- A completion item that comes with its import also carries it as `data.imports: [{full_import_path, imported_name}]`, in rust-analyzer's shape.

## [0.3.12] - 2026-11-23

Verified by the workspace test suite (52 suites) and by LSP sessions against builds on Linux nodes: the issues prod-code filed from its live tests (#1 to #6) each with a regression test; `buildScripts: false` indexed a crate whose build script and derive leave marker files, with no marker written; a `minVersion` pull of `pub fn label() -> String { store::fresh() }` answers `mismatched types: expected `String`, found `u32``. The per-method agreement suite was not re-run for this release. The index format is unchanged.

### Added
- **`ridx/status` says when a change is not indexed yet**: `roots[].pendingChanges` is true from a save or a watched-file change until an index read after it is loaded. A change is told by the file's content, not its mtime: a file rewritten with its old mtime was not reindexed, and references answered old positions. Declared as `methods["ridx/status"]: 2`. Asked for by prod-code (issue #5).
- **Indexing with no build script and no procedural macro run**: `initializationOptions: {"buildScripts": false}` (declared as `capabilities.experimental.ridx.initializationOptions.buildScripts: 1`), `ridx index --no-build-scripts` or `RIDX_NO_BUILD_SCRIPTS=1`. Build scripts compile from `fn main() {}`, procedural macro crates from stubs declaring the same macros, in a target directory and an index variant of their own; the compiler's diagnostics are not given in this mode (`diagnosticsUnavailable`, `buildScriptsOff`). See docs/integration.md §7. Asked for by prod-code.
- **`workspace/symbol` over the libraries**: when nothing of the workspace matches, the dependencies and the standard library are searched, as rust-analyzer falls back to them: `Extend` lists `core::iter::Extend` (issue #6).
- **`minVersion` on `textDocument/diagnostic`** waits for the compiler's diagnostics of that version of the document, not for the index: a session compiles that very text (a buffer as saved too, for the request), and an empty answer then means clean. A version whose compile gave no diagnostics (stopped before checking the file, or a crate compiled with `--remap-path-prefix` or an `@file`) is answered with `-32803` `diagnosticsUnavailable` and the reason, never with an empty list. The compile is of the innermost workspace holding the file, and a pull held while a nested folder holding it is added is compiled there. `ridx/status` reports the same per document (`document.diagnostics`, and `document.building` of that workspace). Declared as `capabilities.experimental.ridx.methods["textDocument/diagnostic"]: 1`, which 0.3.10 and 0.3.11 lack. Asked for by prod-code, whose edit validation read the empty answer before the compile as clean.
- **New files in unsaved edits**: a module file that exists only as a buffer, included by another edited buffer (`mod moved;`, `#[path = "../tests/unit/moved.rs"]`), is compiled with it and reported; a new integration test (`tests/<name>.rs`, `tests/<name>/main.rs`) of a package that leaves its tests to Cargo's discovery is compiled as the target Cargo would build from it, from the arguments of a test harness of its package, with the package's edition; one of a package whose manifest configures its tests gets `diagnosticsUnavailable` with `targetUnresolved`. An edited buffer no crate includes gets `diagnosticsUnavailable` with `notInAnyCrate` at once; a file as saved that no crate includes gets the hint `unlinked-file` (severity 4) rust-analyzer gives, not an empty list; pushed diagnostics carry it too, for any buffer no crate includes.
- **A stable id on every code action** in `data.id`: rust-analyzer's assist id where the assist is the same (`add_explicit_type`, `extract_variable`, `generate_impl`, ...), with no index, for tools that ask for an assist by name (docs/integration.md §6). Asked for by prod-code.
- **`ridx/safeDelete {textDocument, position}`**: the edit deleting the item named there (with its doc comments and lines) when nothing in the workspace uses it, else `{refused: true, reason, remainingUses}`; a trait's or a trait impl's item, a `mod m;`, an entry point, an item the linker or the compiler uses, a dependency's source, an index of another text, an unsaved use elsewhere and an item the index does not know are refused with their reason; an inline module is checked with every declaration in it. It refuses with `staleIndex` while the index is behind the workspace's sources, told by their content: a file it read differs now, or a Rust file it did not read (added since, a `#[path]` module) names the item or calls a macro whose body does. Declared as `methods["ridx/safeDelete"]: 2`. Asked for by prod-code's safe delete and prune tools.
- **`ridx/expandMacro {textDocument, position}`**: `{name, expansion}` of a `macro_rules!` call expanded fully, or `null`. Declared as `methods["ridx/expandMacro"]: 1`; prod-code's convert-to-method reads it.
- **`ridx/syntaxTree {textDocument, range?}`**: the buffer's syntax tree in the JSON rust-analyzer's `viewSyntaxTree` gives, lossless, with rust-analyzer's kind names, for tools that read rust-analyzer's tree. Declared as `methods["ridx/syntaxTree"]: 1`. Asked for by prod-code's introduce-variable and convert-to-method tools.
- **New assists**: `Inline variable` (`inline_local_variable`), `Extract into function` (`extract_function`, for a whole expression), `Promote local to constant` (`promote_local_to_const`), `Wrap return type in Option` / `in Result` (`wrap_return_type_in_option`, `wrap_return_type_in_result`). Each is offered only where its result compiles and means what the code meant, narrower than rust-analyzer's: inline and promote take no operator (`let area = size * scale` is neither inlined nor promoted: moving it changes the order of evaluation or of an overflow, and a constant evaluates it at compile time), and inline reads only locals whose type is written; wrap takes no function with a macro, an attribute or the name `main`, in a package Cargo resolves to the 2018 edition or later. rust-analyzer's also inlines a value moved twice or into a loop, promotes an initializer that reads parameters, and wraps the return type of a function whose callers then break.

### Fixed
- A position request whose line is past the document's end fails with `-32602 InvalidParams` (`Invalid position L:C: the document has N lines`) instead of answering `null`; a column past a line's end is the line's end, as the protocol says (issue #2).
- Completion after `self.` offers the fields and the methods taking `self` that the document declares for the impl's type, also in a file no index holds; it answered nothing there (issue #3).
- A compiler diagnostic gives its primary label on the first line, as `cargo check --message-format=short` prints it: `mismatched types: expected `String`, found `u32`` (issue #4).
- `extract_function` is offered in a file with `mod tests { use super::*; }`: an import counts only in its own module, and a statement macro only in the block around the selection (issue #1).
- An edit is reindexed faster: the changed crate and its dependents compile side by side, and a second edit no longer falls back to a full `cargo check` (a comment edit in ridx's own workspace: 28 s to 18 s, later ones 6 to 8 s; issue #7, first part).
- `workspace/symbol` gives an item of a crate root its crate as `containerName` (`smoke` for `smoke::Config`), as rust-analyzer does; it was empty.
- `textDocument/implementation` places an impl at its self type (`Circle` of `impl Shape for Circle`), as rust-analyzer does, not at the `impl` keyword.
- A standard library file is named by its path in the toolchain's `rust-src` everywhere (call hierarchy, type hierarchy, symbols), not `file:///library/...`, which led nowhere.

## [0.3.11] - 2026-11-21

Verified by the workspace test suite and by LSP sessions against the release build on a Linux node: a wrong return type, an unresolved name and a wrong argument count typed and never saved are pushed and pulled as `rustc` diagnostics with the document's version, and cleared when the text is reverted or the buffer closed; hover on a parameter shows `on: bool` with `size = 1, align = 0x1, no Drop`. Released after ten review rounds of the session diagnostics. The per-method agreement suite was not re-run for this release. The index format is unchanged.

### Fixed
- **Errors in unsaved text**: what the compiler reports when a session index compiles the edited buffers (a wrong return type, an unresolved name, a wrong argument count, every error and lint) is published for those buffers, in the buffer's coordinates with the document's version, pushed and pulled, in place of the last check of the saved files (other files, and crates compiled with `--remap-path-prefix`, keep that check). 0.3.10 reported in an unsaved buffer only the type mismatches it found itself, and the compiler's errors after a save.
- **Hover on a binding** (a parameter, a `let`, a closure's parameter, a name in a pattern) shows `name: Type` with its layout (`size = 1, align = 0x1, no Drop`) and the name's range, as rust-analyzer does; a parameter showed `Type: bool`.
- **Diagnostics of a file whose name or URI needs escaping** (`a b.rs`, a file named `a%20b.rs`), or shown under a symbolic link: the check's result is looked up by the file's path and published under the URI the client knows it by, and cleared under every other URI it was shown under.

## [0.3.10] - 2026-11-20

Verified by the workspace test suite and by an LSP session against the release build on a Linux node with `ridx-driver` missing: the progress `end` names the failure, `references` is refused with `indexFailed`, `documentSymbol` is answered. The per-method agreement suite was not re-run for this release. The index format is unchanged.

### Fixed
- **A workspace whose index failed** no longer answers `[]`: with no index loaded and its last run failed, `definition`, `declaration`, `typeDefinition`, `implementation`, `references`, `rename`, `prepareRename`, `prepareCallHierarchy` and `prepareTypeHierarchy` are refused with `-32803` and `data: {reason: "indexFailed", root, error}`, also for a request already waiting for `minVersion`. Requests also answered from the syntax tree are answered; an index published since, or an older one loaded, answers.
- **Why an index failed**: `ridx/status` and the progress `end` give the last error line of the run's output (a missing `ridx-driver`, a manifest that does not parse) and where the rest is; the `end` names every root whose run failed under it, a short one included.
- **An index opened by where it is kept** (`--index-path` on `target/ridx`, a variant directory, an index kept outside the workspace) answers for the workspace it records, also next to an enclosing workspace, and is removed by the path it was opened by without touching other roots.
- **README**: the Known limitations, Why and How it works sections describe 0.3.9's indexing of crates with errors and of unsaved code (they still described 0.3.8), with the 0.3.9 citation, in all translations.

## [0.3.9] - 2026-11-20

Verified by the workspace test suite and by an LSP session replayed against the release build on a Linux node (references to code typed since the last save, `minVersion`, `ridx/status`). The per-method agreement suite was not re-run for this release. The index format is unchanged.

### Added
- **Answers on code typed since the last save**: once the edited buffers have been unchanged for 250 ms, the crates owning them are compiled again from the buffers' text (nothing is written to the files) into an index of the session under `target/ridx/sessions/`, so references, rename and navigation include the new code. It answers until a newer published index loads or no buffer is edited any more. `RIDX_SESSION_INDEX=0` turns it off.
- **`minVersion` and `ridx/status`** for tools driving the server: a request carrying `params.minVersion` waits until the index answering covers that version of the document (or fails with `-32803` after the timeout); `ridx/status` reports per workspace root whether an index is loaded, its generation, a build running and the last error, and for a document the version the index covers. The methods and options supported are listed in `capabilities.experimental.ridx`. `$/cancelRequest` ends a request still queued or waiting.
- **Integration contract**: [`docs/integration.md`](docs/integration.md) describes for tools using Rust Intelligence the lifecycle, broken code, unsaved text, diagnostics, code actions, the `ridx/*` methods and the index location, with what is available and what is planned.
- **Install from crates.io**: `cargo +1.98.1 install ridx` and `ridx-driver`, as the README describes.

### Fixed
- **Crates that do not compile** are indexed from everything that resolved: definitions, references, types and calls are answered in them, inside the bodies with errors too. 0.3.8 indexed only crates that compiled.
- **Compiler diagnostics on start**: every workspace of the session is checked after `initialized`, one after the other, not only after a save; a save during that check keeps the roots still to check.

### Known issues
- A browser-downloaded macOS archive still needs `xattr -dr com.apple.quarantine` before the first run (see 0.3.8).

## [0.3.8] - 2026-11-19

Verified by the workspace test suite and by the editor configurations in the README run against the release binary: Neovim (definition, hover, completion) and Helix (`hx --health rust` and an LSP session opened on a workspace member). The per-method agreement suite was not re-run for this release. The index format is unchanged.

### Added
- **Signed and notarized macOS binaries**: `ridx` and `ridx-driver` for Apple Silicon are signed with a Developer ID, run under the hardened runtime and are notarized by Apple. The release stops instead of shipping an unsigned build when signing or notarization fails. An archive downloaded with a browser needs `xattr -dr com.apple.quarantine` before the first run: Gatekeeper refuses a quarantined `ridx-driver`, which loads `librustc_driver` from the local rustup toolchain. The installer does not quarantine its download.
- **Helix**: [`docs/editors/helix-languages.toml`](docs/editors/helix-languages.toml) declares the `ridx` language server and selects it for Rust.
- **Documentation**: how the index works and an architecture diagram, in the README and on the site.

### Fixed
- **Workspace root**: an editor that opens a workspace member as the root (Helix uses the nearest `Cargo.toml`) now indexes and answers for the whole Cargo workspace; workspace folders added later and the current-directory fallback are lifted to their workspace the same way.

## [0.3.7] - 2026-11-19

The first public release. Verified by the workspace test suite, by Zed's LSP traffic replayed against the server, by hand in Zed, and by rust-analyzer's own go-to-definition fixtures and 26 cross-crate scenarios run against both servers (`bench/ra_fixtures.py`, `bench/fixtures/cross_crate_definition.txt`). The per-method agreement suite was not re-run for this release. The index format is unchanged.

### Added
- **Release binaries and an installer**: `curl -fsSL https://rust-intelligence.com/install.sh | sh` installs `ridx` and `ridx-driver` for Linux x86_64, Linux arm64 and macOS on Apple Silicon, with the Rust 1.98.1 toolchain the driver runs on. A binary built on another machine finds that toolchain under the local rustup home.
- **Indexing on first use**: a workspace opened without an index is indexed in the background, with progress shown in the editor; buffers opened before it finishes are answered as soon as it loads. Workspace folders added later are indexed the same way.
- **Definitions the index cannot give**, found in the syntax tree: keywords, labels and lifetimes, `mod foo;` (its file), macro calls (local `macro_rules!` in scope, `#[macro_use]`, qualified and unimported calls, the standard library before a dependency), `Self`, the items of an `impl Trait for`, a shorthand field (`Point { x }` gives the field and the binding), and a crate name, which opens the crate's root (a renamed or registry dependency, `std`).
- **Primitive types**: definition and hover of `u8`, `str`, `bool` and the rest open the standard library's documentation of the primitive.
- **A caret just past a name** (where an editor leaves it after a double click or typing) answers as on the name, for definition, hover, highlights, references and the other position requests.
- **The site** (https://rust-intelligence.com) with the measured memory, CPU and start-up against rust-analyzer, their raw results and script (`bench/measure_resources.py`, `bench/published/resources_f7105fcc.jsonl`).

### Fixed
- **Compiler diagnostics**: none for a file changed while the check ran; positions in the saved file's coordinates for Zed, which shifts them itself; a source changed outside the editor is checked again.
- **Background reindex**: reaches open buffers and the client (inlay hints, semantic tokens and code lenses refresh); an open buffer is rebased only onto a text every one of its units built; an unchanged index is not rebuilt, and each unit compiles once.
- **Signature help** stays silent on declarations: an item's own parameter list, `impl`, enum variants, bodies after `-> S`, comments and string, raw, byte and C-string literals.
- **Add explicit type** sees the imports of the block around the `let`; **Format Selections** indents a line to its block.

## [0.3.6] - 2026-11-15

Verified by the workspace test suite and by hand in Zed (hover, Cmd+click, references, rename, completion with auto-import, code actions, signature help, inlay hints, linked editing, document links, formatting, runnables) on edited, reverted and failed-to-build workspaces. The benchmark suite was not re-run for this release. The index format is unchanged; a re-index is recommended (source snapshots are written from this release on).

### Added
- **Zed**: an extension registering `ridx lsp`; `experimental/runnables` for Zed's run buttons; a background reindex on save and when sources change outside the editor.
- **Code actions**: `Add explicit type` (the whole type, default type arguments left out, offered only where every name in it is in scope); `Replace qualified path with use`; `Inline macro`; documentation templates on trait impl methods; many more `Inline into all callers`, `Implement default members` and `Convert to tuple/named struct` cases.
- **Completion**: name completions import what they offer by a path that compiles (public path, crate root, `std` re-exports, the module level typed at, a package's library from its binaries), labelled `(use path)` with `std` first; completion items show their declaration's doc comment.
- **Hover** on code typed since the last index.

### Fixed
- **Edited, reverted and failed builds**: a crate that fails to rebuild keeps its last good shards (by unit, dependencies included, with no window where a running server loses them); a file changed on disk before it is opened maps onto the text it was compiled from (source snapshots); lines between two edits, and parameter hints, follow the edit; an edited import blocks the index only for the names it may change; hover in an edited buffer answers as in a clean one; nothing is answered from a stale workspace file with no snapshot.
- **Local bindings**: closure parameters, `for`, `if let`/`while let` and match-arm patterns, destructuring `let`s and or-patterns bind their names in their own scope, so rename, references, highlight and linked editing no longer reach a shadowed name.
- **Hover**: nothing on whitespace, comments, block comments or keywords; a loop's or an async fn's binding shows its own type; a literal shows its type; never an answer read off a newer text of the file than the index compiled.
- **Navigation**: jumps into an open std or dependency file land; std locations point into the driver toolchain's sources; a crate appearing on reload is a workspace crate.
- **Formatting**: a document the editor has not opened is never formatted from the disk; `Format Selections` keeps indentation, the selection's end and the text of multi-line literals; typing `;` or `}` no longer reformats the whole file.
- **Other**: code actions in a dependency's source offer nothing; outgoing calls skip strings and comments; a compiler diagnostic carries its primary span's label; inlay hints leave out default type arguments; a panicking request no longer ends the LSP session.

## [0.3.5] - 2026-11-11

Figures: the suite on the `0.3.5` and `0.3.4` release builds on one index (the driver is unchanged; no re-index needed). Every `Convert to tuple struct` edit `0.3.5` offers on the 7 corpora was applied and compiled (`bench/code_action_compile.py`): `93` of `93` compile; rust-analyzer's compile in `105` of `141`.

### Changed
- **`Convert to tuple struct`** is offered on many more structs, always with an edit that compiles: on a struct with a `where` clause (moved after the fields); beside a method named like a field; on a struct with a third-party derive the index has seen on a tuple struct that compiled (its helper attributes pass when each key they use was seen there; clap's `Parser`/`Args` stay refused); on a struct built, destructured or implemented in other files (`Name { .. }` and `Self { .. }` there are rewritten); with struct updates from a plain path (`..self`) and rest patterns (`..`). Refused where rewriting could not be complete: a free type alias of the struct, a bare path handed to a macro that may build it, fields under `#[cfg]`. `codeAction` parity `1206` → `1236` of `2070`, `codeAction/resolve` `881` → `884` of `2074`; no row lost in any of the 38 methods. Latency p50 `1.15` → `1.26 ms`, p95 `15.3` → `16.1 ms`.

### Fixed
- **`Convert to tuple struct`**: a field access inside the struct's own literal (`Self { syntax: self.syntax.clone() }`) is rewritten with it; it was left as `self.syntax`, which breaks the build (E0615) when a method shares the field's name.

## [0.3.4] - 2026-11-11

Figures: the suite on the `0.3.4` and `0.3.3` release builds on one index (no re-index needed).

### Fixed
- **Type inference**: a projection on a type parameter whose bounds do not include the projection's trait goes through the impls, as rustc selects it: `<I as IntoIterator>::IntoIter` with `I: Iterator` is `I` by the blanket `impl<I: Iterator> IntoIterator for I`. A parameter bounded by the trait keeps the projection abstract. `typeDefinition` `1225` → `1226` of `1308`; no row lost in any of the 38 methods.

## [0.3.3] - 2026-11-11

Figures: the suite on the `0.3.3` and `0.3.2` release builds on one index (the driver is unchanged; no re-index needed).

### Fixed
- **`textDocument/typeDefinition`**: `Self` resolves through an impl only when one written in the source encloses the cursor. The nearest impl item before the line was taken, enclosing it or not, so `Box<Self>` in a field of a derived struct listed std's `MetadataExt` from the derive's impl. Parity `1224` → `1225` of `1308`, no row lost; median latency unchanged at `0.55 ms`.

## [0.3.2] - 2026-11-11

Figures: the suite on the `0.3.2` and `0.3.1` release builds, each on an index its own driver built afresh with the same Mitts build. Indexes built by `0.3.1` should be rebuilt (`ridx index .`): the driver now records the names of attribute and derive macros.

### Changed
- **`textDocument/references`**: an attribute or derive macro's name where it is written (`#[tokio::test]`, `#[derive(Deserialize)]`) is a reference to the macro (`tokio::test` from a test: `14` → `881` references, rust-analyzer `1015`); module paths a macro wrote are not references to the module (bevy's `resource` module: `1078` → `180`, rust-analyzer `183`); in a target root its own `#![cfg(…)]` switches off, paths that start at another crate resolve through the index (`tokio::test`: `881` → `979` of rust-analyzer's `988`). Suite against `0.3.1`: `definition` `1836` → `1838`, `documentHighlight` `1747` → `1755`, `references` `1593` → `1594`, no row lost; references p50 `0.66 ms` → `0.66 ms`, p95 `14.6 ms` → `15.2 ms` on the release builds (the commit message of `bcc1a901` gives `0.67` / `14.6 ms`, measured before its last change).

### Fixed
- **`textDocument/typeDefinition`**: a bare name the file declares as a type parameter (`impl<I, O> … for E<I, O>`) is no longer looked up by name across the workspace; parity `1223` → `1224` of `1308`, median latency `0.54 ms` → `0.55 ms`.

## [0.3.1] - 2026-11-11

Figures: the 38-method, 7-corpus suite, before (`0.3.0` with its driver) and after (the `0.3.1` release build), both indexed afresh with the same Mitts build. Indexes built by `0.3.0` should be rebuilt (`ridx index .`): the driver now records build scripts and trait functions named by paths.

### Changed
- **`textDocument/references`** on a trait item also lists its uses the compiler resolved to an implementation (`v.into_iter()` on a `Vec`, `x.clone()` on a type deriving `Clone`), as rust-analyzer does; the uses a macro generates (a derive's body) are left out. Associated types named through `Self` or a type parameter in signatures (`-> Result<V::Value, Self::Error>`) and in `Trait<Assoc = T>` bounds are references to the trait's associated type. Parity `80.26%` → `83.62%` (`1593/1905`); `documentHighlight` `92.20%` → `93.32%`, incoming calls `91.07%` → `91.75%`; median latency unchanged (`0.63 ms` → `0.66 ms`).
- **Indexing**: build scripts of the workspace's own packages are indexed; a trait function named by a path in a body (`From::from(x)`) refers to the implementation the arguments select.
- **`textDocument/semanticTokens`**: a target root its own `#![cfg(…)]` switches off, and an item an outer `#[cfg(…)]` leaves out of the build, get rust-analyzer's tokens (definitions typed; the names only that code defines or imports, method calls, fields and uses of locals `unresolvedReference`), and names inside macro arguments in doc examples are `generic`. Parity: full `91.90%` → `94.18%`, range `88.48%` → `90.67%`, delta `92.42%` → `94.66%`; median latency `0.45 ms` → `0.48 ms`, p95 `7.2 ms` → `8.3 ms`.
- **`workspace/symbol`** kinds follow rust-analyzer's symbol index (associated functions are functions, associated types type parameters, statics constants, crate roots packages): answers identical to rust-analyzer's `643` → `994` of `2100`.

### Fixed
- **Indexing with Mitts**: a target with `required-features` that the main check already built keeps its shard and sidecar, and the extra check's wrapper cache is scoped to the run, so a re-index no longer drops the targets' shards. On `clap` the references of `Command::long_about` found from a test file went from `15` to `42`, as from its definition.

## [0.3.0] - 2026-11-11

Live type inference behind the LSP: dependencies and the standard library come from the rustc-built index, while the workspace's own code is parsed, name-resolved and type-inferred by `ridx` itself, on saved and on edited buffers alike. Figures below are from the 38-method, 7-corpus content-parity suite against rust-analyzer (`serde`, `ripgrep`, `tokio`, `rust-analyzer`, `bevy`, `clap`, `regex`), before (the last state without live inference in the LSP) and after (`602f4a19`), on the same index.

### Added
- **`textDocument/typeDefinition` from the inferred type**: every type the inferred type names (`Vec<Foo>` leads to `Vec`, `Foo` and the allocator). Parity `89.22%` → `93.43%`.
- **`textDocument/completion` after `.` from the receiver's inferred type**: fields and methods of the full receiver type with autoderef, traits in scope, bounds of type parameters and of a trait's `Self`, `#[doc(hidden)]` items of other crates hidden, postfix snippets (`let`, `letm`, `for`, `match`, `ifl`, `lete`, `while`, `if`, `not`, `break`, `drop`) chosen by the receiver's type and the expression's position as rust-analyzer does, and `await` / `await.member` on futures. Parity `78.36%` → `95.52%` (`1920/2010`); exact label-set matches `292` → `1326`; median latency `2.90 ms` → `1.76 ms`.
- **`#[cfg(test)]` code answered from the unit that compiles it** (a library's test harness), for type queries and completion.

### Changed
- **`textDocument/references`**: `Self` inside an impl counts as a reference to its struct, enum or union. Parity `80.37%` → `82.20%`.
- **`textDocument/inlayHint`**: recorded types are merged from every unit compiling the file, so test-module bindings get hints. Parity `94.31%` → `95.08%`.
- **Trait solving**: bounds that land on a type parameter are checked against that parameter's declared bounds; compiler-implemented traits without an indexed definition (`Destruct`) no longer fail bound checks; type references no longer resolve to a same-path derive macro instead of the trait.

### Notes
- Refactoring assists stay compile-safe: `Inline into all callers` is not offered where the inlined body would reference private items from another module or crate, although rust-analyzer offers it there (`code_action` parity stays at `58%`).
- Latency: `typeDefinition` median `0.54 ms` (`0.16 ms` before; the inferred answer costs a parse and a function inference on the first query in a file). Peak server memory on `bevy` is unchanged at about 1 GB.

## [0.2.0] - 2026-10-30

First tagged release (`git tag` had no prior tags; entries below summarize changes relative to the initial `0.1.0` workspace baseline and the 5-corpus parity program `3fce845..d7fbd78`).

### Added
- **Drop-in `rust-analyzer` CLI & Editor Configs (`e9f468c`)**: Invoking `ridx` with no subcommand starts the LSP server on `stdio`. Added `rust-analyzer`-compatible CLI flags (`-v`/`--verbose`, `-q`/`--quiet`, `--log-file <path>`, `--print-config-schema`), configuration templates in [`docs/editors/vscode-settings.json`](docs/editors/vscode-settings.json), [`docs/editors/zed-settings.json`](docs/editors/zed-settings.json), and [`docs/editors/neovim-lspconfig.lua`](docs/editors/neovim-lspconfig.lua), and the headless drop-in session verifier ([`bench/dropin_editor_session.py`](bench/dropin_editor_session.py)).
- **Enriched `textDocument/hover` with Provenance & Blast Radius (`c2aaec7`)**: Hover responses now include full multi-line item declaration signatures (`where` clauses and bounds), source doc comments (`///`, `#[doc = "..."]`, `#[cfg_attr(..., doc = "...")]`), canonical crate/file **Provenance**, and precomputed $O(1)$ **Blast Radius** counters (`BlastRadiusIndex`) deduplicated by normalized workspace file path and Cargo package.
- **`.ridx` v3 Format (`DefEntry::owner_hash` & `DerefEntry`) (`d2cbf33`, `3af1467`)**: Extended binary index format (`.ridx` v3) with container `owner_hash` for associated items (`d2cbf33`) and `DerefEntry` receiver chains for `Deref` and supertrait method resolution (`3af1467`).
- **5-Corpus Content-Parity Sidecars (`7715510`, `462fe99`, `d7fbd78`)**: Published 5-corpus content-parity sidecars (`bench/published/position_ab_parity_*_vs_ra_ram9_*.differing.json`) across `serde`, `ripgrep`, `tokio`, `rust-analyzer`, and `bevy`.
- **Preparation for Sysroot Indexing**: Standard library path mapping (`std_path_candidates` mapping `std::` queries to canonical `core::` and `alloc::` paths in `find_definition_by_path` and `search_symbols`).
- **Rename Correctness Oracle**: Automated oracle verification against real-world crates (e.g. Tokio), validating that generated `WorkspaceEdit`s compile cleanly with zero errors (`bench/published/rename_oracle.json`).

### Changed
- **`textDocument/references` Precision & Container Scoping (`7748b2d`, `2a58115`)**: Filtered trait/impl sibling associated items by `DefEntry::owner_hash` and rejected multi-line and whole-item spans in cursor/reference resolution (`2a58115`), raising 5-corpus workspace line precision from `57.0%` (`030b224`) to `90.4%` (`152,976 / 169,270` lines, `83.5%` line recall, `968/1352 = 71.6%` full-set parity in `d7fbd78`).
- **`textDocument/definition` & `textDocument/hover` Parity (`75c8a64`, `7748b2d`, `c2aaec7`, `d7fbd78`)**: Reached `94.8%` (`1293/1364`) on `definition` and `96.1%` (`1332/1386`) on `hover` across the 5-corpus benchmark suite (`d7fbd78`), while avoiding redundant `type_at` scans when a resolved `DefEntry` already carries a signature (`7748b2d`).
- **`textDocument/completion` Type-Directed Receiver Lookup (`d2cbf33`, `3af1467`)**: Added owner-hash receiver member lookup (`d2cbf33`) and `Deref`/supertrait receiver chain traversal (`3af1467`), achieving `1108/1443 = 76.8%` target label recall (`878/1443 = 60.8%` in top-20, `37/1443 = 2.6%` exact full-set parity in `d7fbd78`).
- **selectionRange chain**: The innermost node is the token under the cursor (identifier, keyword, `r#raw`, lifetime, or the whole comment or string/char literal the cursor is inside); the `fn` body `{..}` and the `fn` item (including its outer attributes and doc comments, like `rust-analyzer`'s `FN` node) are separate nodes.
- **Canonical Path Extraction**: Wrapped reference and definition path generation in `ridx-driver` with `with_no_visible_paths!` and `with_no_trimmed_paths!`, eliminating re-export path divergences across multi-crate boundaries.
- **Re-export Alias Isolation**: Re-export alias names are strictly isolated from canonical references and used only for unmerged alias safety refusals during rename.
- **Notice on Reindexing**: Upgrades affecting driver path generation or `.ridx` v3 layout require reindexing workspaces (`ridx index .` or `ridx index . --all-features`) to replace cached CAS shards.
