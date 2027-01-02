# Integrating with Rust Intelligence

This is the contract for tools that use Rust Intelligence as their Rust backend: editors, code-intelligence
services, agents. There is one public interface, the Language Server Protocol, extended by versioned
`ridx/*` methods documented here. No integration uses anything private, including the ones we build
ourselves.

Status in this document: **available** means implemented and covered by tests (**available since
<version>**: first in that release); **next release** means on `main` and not in a published release yet; **in progress** means being built now;
**planned** means agreed and not started. A method that is not marked available may change.

## 1. Interfaces

| Interface | Use it for | Status |
|---|---|---|
| `ridx lsp` (stdio) | Editors and interactive tools. Standard LSP plus the `ridx/*` methods below. | available |
| `ridx def / refs / type-at / hover / symbols / inspect --json` | Scripts and batch jobs. One query per process on a built index; each call loads the index. | available |
| `ridx index <dir>` | Building or refreshing the index of a Cargo workspace outside a server. | available |
| `ridx scip <dir> --output <file>` | The index as a SCIP file, for tools that read that format (§11). | available since 0.5.0 |
| `ridx parse` (source on stdin) | Prints the syntax tree with byte ranges and token text, including whitespace and comments. No index or Cargo project is needed. Node and token names follow ridx’s own syntax tree and can differ from `rust-analyzer parse`. | available since 0.7.1 |

`ridx lsp` accepts rust-analyzer's command-line flags (`--log-file`, `-v`, `--stdio`, ...), so a client
configured for rust-analyzer can start it unchanged.

## 2. Lifecycle and readiness

- On `initialize`, every workspace folder that holds a Cargo workspace without an index is queued, and
  indexing starts on `initialized`.
- For packages that share a Rust file through `#[path]` or `include!` but have no common Cargo workspace,
  pass all the package roots in `workspaceFolders` to one server. You can add roots later with
  `workspace/didChangeWorkspaceFolders`. Wait for each root's index before asking for references or a rename.
  The server combines uses of the same declaration across loaded roots and refuses incompatible edits.
  If an open folder that may use the file has no index yet, the server refuses the rename and warns
  that references may be incomplete. When a computed `include!` path is the only uncertainty, the server
  warns instead of blocking a rename in another project. Safe Delete checks for uses in each owner. The server withholds
  struct conversions on shared files. It cannot check callers in a package the client never opened.
  **available since 0.7.4**
- While an index is built, the server reports work-done progress with a token starting `ridx-index-`
  (`begin`, `report` naming the roots, `end`). `end` means the **attempts ended**, not that a new index was
  loaded: a run that failed (an invalid `Cargo.toml`) ends it too and leaves the
  index as it was. A successful run's index is normally loaded before its `end` is sent, but this is not
  guaranteed. There is one token for all folders being indexed, not one per folder. **available**
  While Cargo builds, a root's name in a `report` is followed by the units built out of all of them and the crates
  being built (`shop 464/747 (darling, signatory, …)`), and the report has a `percentage` over all the roots
  being indexed. There is no count before Cargo starts building, on the fast path, or with Mitts as the builder.
  **available since 0.3.23**
  When a target needs `required-features`, the extra check reports the package, the target and Cargo's
  progress for that check (`extra 1/2 shop test api: 3/8 serde`). The percentage still belongs to
  the main check. **available since 0.7.2**
  To tell a loaded index from a failed run, per folder, ask `ridx/status` (§7) after `end`: each root's
  `generation` changes when a new index loads, and `error` says why its last run failed. **available since
  0.3.9** (there `error` names only the log; the last error line of the run's output in it: **available since 0.3.10**).
  `end` alone never means success: when a run under it failed, its `message` says so (`Indexing failed:
  <root>: <error>`, a run that started and failed between the server's looks included; **available since 0.3.10**), but
  only `ridx/status` tells per root which index is loaded.
- Set `capabilities.experimental.serverStatusNotification` to `true` to receive
  `experimental/serverStatus` after `initialized` and on state changes. This subscription works
  independently of `window.workDoneProgress`. Wait for `health: "ok"` and `quiescent: true`.
  The server waits for the roots' indexes to load and for queued changes, buffer builds and
  checks to finish. An indexing failure reports `health: "error"` with a message. A cold build
  may take longer than a client's first request timeout. Retry after the ready notification.
  **available since 0.3.28**
- A root whose index failed and has none loaded (`indexed: false`, `error` set) refuses the requests the index
  alone answers (`definition`, `declaration`, `typeDefinition`, `implementation`, `references`, `rename`,
  `prepareRename`, `prepareCallHierarchy`, `prepareTypeHierarchy`) with `-32803` and
  `data: {reason: "indexFailed", root, error}`, so an empty list always means none. Requests also answered
  from the syntax tree (hover, completion, document symbols, formatting, ...) are answered. A root with an
  older index loaded answers from it, as does one whose index was published since by anyone. A request already waiting for `minVersion`
  when the run fails gets the same error then, not a timeout. The root is the innermost workspace holding the
  file, so a nested workspace whose index failed is refused even inside a loaded outer one. **available since 0.3.10**
- While the first index of a root is being built, a request at a position waits for it, 30 s at most
  (`params.minVersionTimeoutMs` changes that). After that the requests above are refused with `-32803` and
  `data: {reason: "indexBuilding", root, buildingForMs}`, and the others are answered from the text.
  `workspace/symbol` waits and is refused in the same way as long as no root has an index, also after a run that
  failed. A request with
  `minVersion` ends with `reason: "timeout"` (§7). **available since 0.6.0**; up to 0.5.2 all of them got an empty answer then.
- When a crate does not compile, the run ends well, and the crate keeps the index of the last text that did.
  `outdatedFiles` in `ridx/status` (§7) names the files with a newer text. **available since 0.6.0**
- A run that the server started ends with the server, together with the compilers, also when the server is killed
  (not on Windows). The next server goes on where it stopped. **available since 0.6.0**
- A save, or a watched-file change of a source, starts a background reindex of the changed crates; the
  same progress token reports it. **available**
- Since 0.3.28 a document query such as hover can detect a disk edit to a closed, indexed
  Rust source in the workspace. Send `workspace/didChangeWatchedFiles` for manifest changes.
  For documents held open, send `textDocument/didChange` with the new version and text, or
  close and reopen the document. Disk changes never silently replace a client's open buffer.
- `$/cancelRequest` is honoured for a request read and not answered yet (queued, or waiting for `minVersion`); one for a request answered already, or never sent, is ignored, so an id can be reused. **available** For long-running requests: **planned**.

## 3. Code that does not compile

A crate of the workspace with compile errors is indexed from everything that resolved: definitions,
references, types, implementations and calls in it are answered, including inside the bodies with errors;
an expression or binding whose type failed is left out. A registry or git dependency that fails to compile
gets no index. **available since 0.3.9**; 0.3.8 indexed only crates that compiled.

## 4. Unsaved text

Since 0.4.0, navigation, hover, references and completion can use declarations from edited
files before a session build completes. For example, after a method changes in a library,
completion in a consumer can show its new signature through a public re-export. The server
follows unambiguous imports and simple typed receivers, including field accesses, method
results and local aliases. It can also expand nested `macro_rules!` calls within a work budget.
It does not run procedural macros in this layer. These answers do not advance
`coveredVersion` or guarantee exhaustive references. Keep using version checks for edits.

The index is built by the compiler from the files on disk. For text that is open and edited but not saved:

| What | Status |
|---|---|
| Type diagnostics of the buffer (pushed and pulled), hover, completion and inlay hints on typed code | available |
| Navigation, references and rename on positions that exist in the saved text (mapped through the edit) | available |
| References, rename and navigation that include code typed since the last save | available since 0.3.9 |
| The same in a text that cannot be compiled, and highlights, implementations, call and type hierarchies and code lenses there. A rename is refused where it cannot tell what a name in such text stands for | available since 0.6.0 |
| Hover, inlay hints, completion, definitions and signature help that go by what is typed or edited in another open file of the crate | available since 0.6.0 |
| The same for files that were saved and are not in the index yet, open or not, and for new files: references, rename, implementations, callers and callees, definitions and `workspace/symbol` | available since 0.6.0 |
| The compiler's diagnostics of the unsaved text: every error and lint rustc reports on it, in the buffer's coordinates | available since 0.3.11 |
| Files not on disk yet: a module an edited buffer includes, a new integration test (`tests/<name>.rs`) compiled as its target, in a package that leaves its tests to Cargo's discovery | available since 0.3.12 |

**Call hierarchy (since 0.7.0).** Incoming and outgoing calls include direct calls and uses of a function or method as a value, such as `map(name)`, `let f = name;` and `T::go`. The range points to the function name, including inside a closure. An import alone does not count.

When you ask about a method in a particular `impl Draw for Circle`, references and incoming calls include both `c.draw()` and `Draw::draw(c)` when the receiver is known to be a `Circle`. Calls through `dyn Draw` or a type parameter bounded by `Draw` belong to the trait method. With `includeDeclaration`, references also include the method declaration in that impl.

When one macro argument declares variants in several enums, references at a use such as `Tag::Alpha` belong
to that enum alone. Asking at the argument itself finds the uses of all the variants it declares. A rename
from either place changes them together. **available since 0.7.2**

For files that were saved, these requests go by the files on disk: the server compares them with the index by
their time and length and reads the ones that changed. So the client need not open them, and need not wait until
`pendingChanges` is false. It looks again after each report of a change (`workspace/didChangeWatchedFiles`,
`textDocument/didSave`) and before a rename. Without a report, questions within a second are answered from one
look, so a client that has just written a file reports it before it asks. New files are found by the `mod` lines that lead to them, and in the folders of
tests, examples, benchmarks and programs. What a macro makes in such text is not known before the index has it.
An open document whose file was deleted or moved by another program counts as closed in the answers about other files, unless
it has unsaved text. It counts again once the file is back. A request that names the document is answered from its text.
With `minVersion` it is refused at once (§7) where the index does not have that text, and a diagnostics pull with `minVersion` is refused in any case. Line ends and a byte order mark that
the editor keeps otherwise than the file are no unsaved text. When the editor takes over what another program wrote, report
the write with `workspace/didChangeWatchedFiles`, or the text counts as unsaved. `workspace/didDeleteFiles` says that the
client itself deleted the file: that closes the document, with unsaved text too.
A request about a position in a changed file that is not open waits for the index run, so open the file first;
its outline, folding ranges and selection ranges do not wait.

By default, typing uses the in-memory overlay. If a request needs a version the compiler has
yet to see, pass `minVersion` (§7). After 250 ms of quiet, the driver compiles the affected
crates in dependency order from the buffers into `target/ridx/sessions/`. It leaves the files
on disk alone. The next edit invalidates this snapshot. A parse error can leave the previous
shard in place, so check `coveredVersion` or handle a timeout. Set `RIDX_SESSION_INDEX=1` for
automatic compilation after each pause, or `0` to disable session builds even on demand.

The server counts distinct saved Rust files per workspace. After two seconds of quiet it
updates the index if at least 0.5% of the indexed workspace sources changed (round up, minimum
2 files, maximum 128). Smaller batches wait for 30 seconds of quiet, or 120 seconds in workspaces
with at least 10,000 files. After five minutes the next available run takes the batch even if
saves continue. Deletions, build scripts named `build.rs` and manifest changes bypass the delay.
A closed-file lookup can also force a refresh if the overlay cannot answer it. Pending changes
remain visible in `ridx/status`.

On start, and when a folder is added, the server runs `ridx index` once on each workspace. If an
index is there, the run compares it with the files and with the compiler of `ridx-driver`, and
compiles what changed. `pendingChanges` is true until it ends, and the index on disk answers
meanwhile. If nothing changed, the run takes from tens of milliseconds to a few seconds in a large
workspace, and the server keeps the index it loaded. Background runs use the feature, target,
profile and package options the index was built with (**available since 0.5.1**). A workspace whose
index was chosen elsewhere with `--index-path` gets no run on start. Set `RIDX_REINDEX_ON_SAVE=1` for eager indexing or `0` to disable automatic
indexing, including the first build. Saved-file diagnostics have their own queue.

With eager compilation enabled, the time from `didChange` to `references` that include the edit (Linux x86_64 build node, release build,
10 edits each): a one-file crate p50 0.36 s, p95 0.36 s; a file of `ridx-format` in this repository's
workspace (5 packages, 65 indexed crates, its library and unit tests recompiled side by side) p50 3.31 s,
p95 3.55 s. The time is the compile of the crates owning the buffer: it grows with them, not with the
workspace.

## 5. Diagnostics

| `source` | What | When it is published |
|---|---|---|
| `rustc` | Compiler errors and lints such as `E0433` and `unused_imports` | The server checks each workspace at startup and groups saves after two seconds of quiet. Ranges refer to the saved text. Editors move them through unsaved edits. |
| `rustc` | The same, on the text of a session index (§4): every error and lint the compiler reports on the edited buffers it compiled | When a session index loads, for each buffer it compiled, in the buffer's coordinates with the document's version, in place of the check's for that file while a session has it (saved since or not). Other files, and the files of a crate compiled with `--remap-path-prefix`, keep the check of the saved files. Zed, which moves `rustc` diagnostics through unsaved edits itself, gets them as `ridx` (since 0.3.11). |
| `ridx` | Errors found in the unsaved text (type mismatches and similar) before the compiler sees it | On `didChange`, for the open buffer. |

Both are available. The values of `source` and the rustc `code` values are stable. The server pushes
diagnostics unless the client declares pull diagnostics (`textDocument/diagnostic`); then it answers pulls
only.

The check at startup and after a save is a `cargo check` of the workspace in `target/ridx-flycheck/`, beside the build
for the index. `initializationOptions: {"checkOnSave": false}` turns it off, as it does for rust-analyzer, and so
does `RIDX_CHECK_ON_SAVE=0` in the environment of the server. The errors of files as saved are not pushed then. A pull with
`minVersion` (§7) still has the document compiled and gives what the compiler says of it. The option is declared as
`capabilities.experimental.ridx.initializationOptions.checkOnSave: 1`. **available since 0.6.0**

## 6. Code actions

The aim is that every code action produces code that compiles: the refactoring assists are written and tested
to that end, and an assist rust-analyzer offers whose result would not build is not offered. This is not a
check of each edit: ridx does not compile the result before offering it, so a caller that needs the
guarantee validates the result (as `ridx/diagnosticsFor` will allow). A quickfix that broke code is a bug
to report.

| What | Status |
|---|---|
| `textDocument/codeAction` with `kind` and title, `codeAction/resolve` | available |
| A stable id on every action in `data.id`, rust-analyzer's assist id where the assist is the same, with no index (`extract_variable`, `add_explicit_type`, ...) | available since 0.3.12 |
| `ridx/assists` / `ridx/applyAssist` by id | **planned** |

The first ids, in this order: `extract_function`, `extract_variable`, `inline_local_variable`,
`inline_call`, `wrap_return_type_in_option`, `wrap_return_type_in_result`, `remove_unused_imports`,
`move_module_to_file`, `extract_module`, `auto_import`, `qualify_path`. An id, once published, keeps its
meaning in every later version.

The ids given now: `add_explicit_type`, `add_explicit_enum_discriminant`, `add_hash`, `add_impl_default_members`,
`auto_import`, `convert_named_struct_to_tuple_struct`, `convert_nested_function_to_closure`,
`convert_tuple_struct_to_named_struct`, `extract_constant`, `extract_function`, `extract_static`, `extract_variable`,
`generate_default_from_new`, `generate_documentation_template`, `generate_fn_type_alias` (both forms, as
rust-analyzer), `generate_impl`, `generate_new`, `generate_single_field_struct_from`, `generate_trait_impl`,
`inline_into_callers`, `inline_local_variable`, `inline_macro`, `inline_type_alias_uses`, `make_raw_string`,
`make_usual_string`, `promote_local_to_const`, `remove_hash`, `replace_qualified_name_with_use`,
`wrap_return_type_in_option`, `wrap_return_type_in_result`; ridx's own: `organize_imports`, `prefix_with_underscore`,
`remove_unnecessary_mut`. Use the action id to identify an action. The order of the list can change.

Since 0.7.3, `inline_into_callers` requires all calls to be in the function's own file and module.
It skips functions with a receiver, type parameters, a borrowed return value or a body that uses `?`.
A caller that would change what a name in the body refers to can also rule out the edit.
Both struct conversions stop if the index knows the struct but cannot account for its uses.
A missing action can mean that ridx could not verify the edit.

`auto_import` takes a name rustc does not find in scope and offers
the items of that name which the crate can import there, by a path that can be written there; `inline_local_variable` inlines a binding used once, as
a value copied where it goes (an argument, a `let` by value, a returned, tupled, cast or arithmetic operand, a
block's value; not a scrutinee a `ref` pattern borrows, a comparison, a receiver or a borrow, through parentheses
too), outside a loop, a closure or an `async` block, in a function with no `use` and no name beyond ASCII, with
nothing in between naming what it reads and no other binding or item of the function sharing such a name, whose
initializer has nothing to evaluate: typed literals and `Copy` locals whose type is written (a parameter, an annotated
`let`), in parentheses, a tuple, an array or a cast to a primitive, and no operator (so `let area = size * scale` is
not inlined); `extract_variable` takes a selection that is exactly one expression with a value (since 0.6.0; any
text up to 0.5.2), not a name alone or a closure with parameters, also in the arguments of the standard library's
printing and `assert!` macros, `vec!`, `dbg!` and `matches!`, and puts the `let` in front of its statement, or in a block
around the match arm or closure body it is in; not where the value would be computed at another time or another number
of times (the right side of `&&` and `||`, the condition of a `while` or an `else if`, a match guard, a message of
`assert!`), in front of a call that may change what it reads, or where the types that tell how to hold the value are not
known; a method that takes `&self` is taken to read; `promote_local_to_const` takes a lone literal whose type is written on the binding or spelled by the
literal (`8u64`, `true`, `'c'`, `"hi"`), no operator (a constant evaluates it at compile time, where `1u8 / 0u8` no
longer compiles), in a function with no generics and with no `Self` in the type, used outside macro arguments and
raw borrows, in a file with no name beyond ASCII, and the literal's own type only where no glob import may rename it; `wrap_return_type_in_*` takes a
function nothing else calls (in the index, a macro's expansion included, or any open buffer) and no trait fixes, not
`main`, with no attribute, with every exit wrapped (a tail or a last `return`, no `?`, no macro at all), with no
`extern crate` in the file or the package's crate roots, of a
package Cargo resolves (`cargo metadata`) to the 2018 edition or later, and writes `::core::option::Option` and
`::core::result::Result` paths, which no import or prelude setting changes, and writes `Result<T, ()>` where rust-analyzer leaves a placeholder `_`. `extract_function` extracts a whole
expression of a function with no generics, whose value's type is known (a `let` it initializes, or the tail),
reading only `Copy` locals of known type (not `mut`, not `ref`, never borrowed or assigned in it), naming nothing the
body declares, with no `return`, `?`, `break`, `.await`, `self` or macro in it, outside `unsafe` and `const` blocks
and any `cfg`, `track_caller` or `target_feature`, with a value type that holds no reference or `Self`; statements
are not extracted yet. An assist a tool needs and ridx
lacks is reported on the [issue tracker](https://github.com/alex09x/rust-intelligence/issues) and
implemented in order of need.

## 7. `ridx/*` extension methods

All take the session's unsaved text into account. Version: the server lists the methods it supports, with
their versions, in `initialize` → `capabilities.experimental.ridx`: `{methods: {"ridx/status": 1}, requestOptions: {minVersion: 1}}` (**available since 0.3.9**). A method or option missing there is not supported by that server; a version changes only with an incompatible change of its contract.

**No build scripts, no procedural macros** (`initializationOptions: {"buildScripts": false}`, declared as `capabilities.experimental.ridx.initializationOptions.buildScripts: 1`; on the command line `ridx index --no-build-scripts` or `RIDX_NO_BUILD_SCRIPTS=1`; since 0.3.12): no code of the workspace or of its dependencies runs while it is indexed. Every crate is compiled through ridx-driver. A build script is compiled from `fn main() {}`, so Cargo runs an empty program. A procedural macro crate is compiled from a stub declaring the same macros: a derive expands to nothing, an attribute macro gives the item unchanged, and a function-like macro gives nothing. The stubs are built in a Cargo target directory of their own (`target/ridx_cargo/nobuild-*`), the index is a variant of its own, and the driver refuses to load a procedural macro built anywhere else. On `initialize`, a published index built with build scripts is rebuilt this way, and it answers until the rebuild is done. Code that needs what a build script or a macro would have produced (`include!(concat!(env!("OUT_DIR"), ..))`, a derived impl) does not compile and is indexed as far as it gets. The compiler's diagnostics are not given in this mode, because a stubbed derive reports errors the code does not have: no `cargo check` runs, and a pull with `minVersion` fails with `diagnosticsUnavailable`, `detail: "buildScriptsOff"`.

| Method | Params → result | Status |
|---|---|---|
| `ridx/status` | `{textDocument?}` → `{roots: [{root, indexed, generation, building, pendingChanges, changedFiles, changedFileCount, buildingForMs, outdatedFiles, outdatedFileCount, outdatedTargets, error, notIndexed, sessionIndex: {answers, building}}], possiblePlaces, document?: {version, coveredVersion, building}}`; a root still building its first index, or whose first index failed, is listed with `indexed: false`, `generation: null`; `coveredVersion` is the buffer version whose text the index answering for the file recorded, `null` while edits since are not compiled or when no index answers for it; the published index is reloaded first if it changed; `pendingChanges` (version 2 of the method) is true from the moment a save or a watched-file change of the root is recorded until an index read after it is loaded, and from the start of the server until the index on disk is compared with the files (since 0.5.1), a failed run leaving it true: wait while `building || pendingChanges` before an index question; `changedFiles` (at most 100, sorted) and `changedFileCount` are the files recorded so that no loaded index covers yet, and `buildingForMs` how long the current run has been going (`null` while idle), so a client can answer from the loaded index meanwhile, knowing what it may not see; `outdatedFiles` (at most 100, sorted) and `outdatedFileCount` are the files that the last run read and the loaded index is still older than, because a crate of theirs does not compile: `outdatedTargets` names the targets that keep such an index, each as `{package, target, kind}` (below). All three are `null` until a run of this server has compared the files; `error` says why the last run failed, and is `null` after a run that left a crate out because it does not compile; `notIndexed` lists the targets the loaded index has no data for (below) | available since 0.3.9, `pendingChanges` since 0.3.12, `changedFiles`, `changedFileCount` and `buildingForMs` since 0.3.18, `outdatedFiles`, `outdatedFileCount` and `notIndexed` since 0.6.0, `outdatedTargets` since 0.7.5 |
| `minVersion` on any request with `textDocument` | `params.minVersion: N` (the buffer's LSP version) → the request waits until the index answering covers version `N` of that document, or fails with `-32803` and `data: {reason: "timeout", coveredVersion}` once the timeout passed (even if the index arrives later). When the build of the unsaved text failed and no other one is to come, it fails at once with `data: {reason: "sessionFailed", root, error}` (since 0.6.1, until then after the timeout). So does a request about an open document whose file is gone from disk, when no index has its text. `$/cancelRequest` ends it with `-32800`, `shutdown` with `-32600`. Requests only: on a notification the field is ignored | available since 0.3.9 |
| `minVersion` on `textDocument/diagnostic` | The pull waits until the compiler's diagnostics of version `N` (or later) of the document are known, not the index: once a session index compiled that very text, in the document's own workspace: an edited buffer is compiled after the edit, and a buffer as saved is compiled for the request (the check of the saved files does not stand in for it). Then an empty `items` means clean. When the compile of that version gave no diagnostics, the pull fails at once with `-32803` and `data: {reason: "diagnosticsUnavailable", detail, version}`: `detail` is `notChecked` (no unit owning the file checked it to the end, e.g. a proc macro panicked; a parse error is reported as diagnostics) , `pathsUntold` (a unit owning it uses `--remap-path-prefix` or an `@file`), `targetUnresolved` (a new test file of a package whose manifest configures its tests, `autotests` or `[[test]]`: its target is not told for sure, so it is not compiled), `notIndexed` (a target without an index may include the file, such as a test of a library that does not compile: `targets` lists these as `notIndexed` in `ridx/status` does, each with what it `needs`. A new test is compiled against the library as the open buffers have it, when that compiles. **available since 0.6.1**; until then the pull waited out its time, and with it one for any other open file of the library, or said `notInAnyCrate`. The same detail is given for a file of a target that was indexed before, when a library it uses does not compile now, neither on disk nor as the open buffers have it. **available since 0.7.0**; until then the file was compiled against the library as it was when it last compiled) or `notInAnyCrate` (an edited buffer no crate includes, counting the other edited buffers: a new file nothing declares; or an open document whose file is gone from disk; a file as saved that no crate includes is answered with a hint instead, code `unlinked-file`, severity 4, source `ridx`, as rust-analyzer gives; the hint is of the compile that admitted the pull, a write to the file after it does not take it away; pushed diagnostics and a pull without `minVersion` carry it for any buffer no crate includes). After the timeout: `-32803` with `reason: "timeout"` and `coveredVersion`, the version whose diagnostics are known. `ridx/status` gives the same as `document.diagnostics: {state: ready \| unavailable \| pending, version, reason?, targets?}`. Declared in `initialize` as `capabilities.experimental.ridx.methods["textDocument/diagnostic"]: 1`; 0.3.10 and 0.3.11 declare `minVersion` but answer a pull once the index covers the version, so a tool that needs this contract checks for the method. The answer to such a pull, an error included, is final for that version: a push of the same version may be provisional (it is sent as results arrive) | available since 0.3.12 |
| `ridx/diagnosticsFor` | `{texts: {uri: text}}` → `{uri: Diagnostic[]}`: what the compiler would report if these files had this text, without changing the session's buffers | planned (after `minVersion`) |
| `ridx/resolveSymbol` | `{path: "crate::module::Type::method", kind?}` → `Location[]` | planned |
| `ridx/typeAt` | `{textDocument, range}` → `{type, ...}` for an arbitrary expression range | planned |
| `ridx/symbols` | `{query, scope: "workspace" \| "dependencies" \| "all", kinds?, limit}` → `SymbolInformation[]` | planned |
| `ridx/safeDelete` | `{textDocument, position}` (on the name of an item: fn, struct, enum, union, trait, const, static, type alias, `macro_rules!`, inline module) → `{edit}` deleting it with its doc comments and its lines, or `{refused: true, reason, remainingUses: Location[]}`: `used` (every reference the index has to the item, or to any declaration of an inline module deleted with it), `traitItem` (an item of a trait or a trait impl), `moduleFile` (`mod m;`, whose file would stay), `entryPoint` (a crate root's `main`), `externallyUsed` (`#[no_mangle]`, `#[export_name]`, `#[used]`, `#[link_section]`, a proc macro, on the item or anything it holds), `containsImpl` (an inline module holding an impl, which code elsewhere may need though nothing names it), `readOnly` (a dependency's source), `staleIndex` (the index did not compile this very text; a source of the workspace it read differs from it now, on disk or in a buffer; or a file it read mentions the item under `cfg`/`cfg_attr` (another configuration compiles it), or a file of the workspace it did not read (saved, only open, or included by `include!`) names the item, a name beyond ASCII, captures it in a format string, or calls a macro whose body names it, by its name or a rename: told by the sources' content, whatever the server was told of and however the index was built or opened; the workspace, its members and its targets are the ones `cargo metadata` resolves (outside its root and hidden too, links followed), and Cargo's build directory, ridx's `target/ridx`, any directory with a `CACHEDIR.TAG` and a workspace of its own nested in it are not read; a source or directory that cannot be read, or a Cargo failure, gives `staleIndex`), `notIndexed` (the name stands in code of targets that have no index and can use the item: `remainingUses` are these places, and `targets` lists the targets as `notIndexed` in `ridx/status` does; since 0.6.0, `staleIndex` or the edit before), `unsavedUses` (another buffer has unsaved edits, whose uses no index has), `unlocatedUses` (the index holds a use of it whose file cannot be placed), `notAnItem`, `unknownSymbol` / `unknownMember` (the index does not know it by name and place, so its uses are not known). It fails closed: an empty list of uses is trusted only from an index of the document's own text. Declared as `methods["ridx/safeDelete"]: 2`; version 2 is the guarantee that no edit comes from an index behind a saved change of the workspace's sources, the server told of it or not | available since 0.3.12 |
| `containerPath` on `workspace/symbol` | each `SymbolInformation` (and a resolved `WorkspaceSymbol`) carries, besides rust-analyzer's `containerName` (the last name of its owner, `fallback`), `containerPath`: the full path of its owner with the crate first (`app::pricing::fallback`, a `#[path]` or inline module included; for an item of an impl, its type's full path, `app::fixtures::Type`, or another crate's, `alloc::vec::Vec`; the crate's name for an item of a crate root; `""` for a crate root), so `b::name` and `nested::b::name` are told apart. A local binding or a parameter is never a workspace symbol. Declared as `methods["workspace/symbol"]: 1` | available since 0.3.28 |
| `ridx/expandMacro` | `{textDocument, position}` (on a macro call's name or arguments) → `{name, expansion}`, the call of a `macro_rules!` macro of the workspace expanded fully as source, or `null` when ridx cannot (a standard library or proc macro, an expansion that calls a macro again, a rule with an `expr`, `ty`, `path` or `literal` fragment called with an argument that is not whole already, as `1 + 2`, `-2i32` or `dyn A + B`, whose grouping no text keeps, or with another fragment: `pat`, `stmt`, `block`, `item`, `meta`, `vis`). The definition is the one the index records for the call when the call's file is as indexed and no buffer is edited; otherwise (and for a call the index records no edge for) the one textual scope gives in the call's own file, from its text: the call unqualified, the file without `#[macro_use]`, attribute macros or another macro call before it that could bind the name, and of the file's `macro_rules!` of that name the last one before the call whose scope (the file, an inline module's items, a block) holds the call, so one in a block shadows the module's and one in another function or module is not seen; a `cfg` or `cfg_attr` on any definition of the name gives `null`. A definition in another file is never read while a buffer is edited, and the saved text never stands in for an edited definition. A position that is no position is refused as invalid params. Declared as `methods["ridx/expandMacro"]: 1` | available since 0.3.12, in edited buffers and for `expr` fragments since 0.3.28 |
| `ridx/syntaxTree` | `{textDocument, range?}` → a string of rust-analyzer's `viewSyntaxTree` JSON: nested `{type: "Node" \| "Token", kind, start: [offset, line, col], end, children}`, lossless (every byte of the buffer, whitespace and comments included), from `SOURCE_FILE`, or from the smallest node covering `range`; offsets and columns in UTF-8 bytes, lines and columns 0-based; rust-analyzer's kind names (`FN`, `PARAM_LIST`, `STMT_LIST`, `NAME_REF`, `THIN_ARROW`, `COLON2`, ...). The tree is ridx's own parser's: node kinds and nesting match rust-analyzer's for items, statements, expressions, patterns and types; record and variant lists are not split into fields yet. In a package of edition 2024 or later (its own `edition`, or the workspace's it inherits), `gen` is the keyword `GEN_KW`, as rust-analyzer lexes it there. Declared as `methods["ridx/syntaxTree"]: 1` | available since 0.3.12, `GEN_KW` since 0.3.28 |
| `ridx/modulePath` | `{textDocument}` → the fully qualified module the file is, as a string (`app::engine`; the crate name alone for a crate root), a module included with `#[path]` from outside its package included. A file several crates compile (a library and the binaries that declare its modules again) is the library's module. When the crates that compile it still give different modules (a library including another package's file with `#[path]`), when one crate mounts it as two modules (`#[path = "s.rs"] mod a;` and `mod b;`), or when none compiles it, the request fails with `-32602` and a message naming them: never a module guessed from the file's place. Declared as `methods["ridx/modulePath"]: 1` | available since 0.3.28 |
| `ridx/structuralReplace` | `{rule, scope, textDocument, position}` → a `WorkspaceEdit` of `documentChanges`, one whole-file replacement per file it changes (the first edit's `newText` is the file's new text), `documentChanges: []` when nothing matches. `rule` is rust-analyzer's `pattern ==>> replacement`: `$name` binds a whole expression (or a type), and one used twice binds the same text twice; the pattern is one Rust expression or one type, and so is the replacement, of the same shape (a pattern that reads as both, `&$t`, matches both); `${name:constraint}` is refused, and a `$` in a literal or a comment is text. Matching is on syntax trees, not text: a call over several lines matches, a comment or a string does not, and a match inside a macro call is left alone. Each path and method name of the pattern must resolve, in a match, to what it resolves to in `textDocument` (the context file: a path as written there, or found by its name in the index when the context does not write it; a method by its declaration in the context, by its name alone otherwise), so `name($a) ==>> …` rewrites `m::name(x)` too and leaves a call of another `name` alone; a path the replacement spells as the pattern does keeps the match's own spelling (a string that spells it does not change), and a path only the replacement writes is written as it is where the file names the same item so, from the crate root elsewhere (`crate::new_api::new(5)` in a file that does not name `new_api`; `::dep::f` for another crate's), and as it is when it names nothing the index holds. The separator `==>>` and `$` count outside literals and comments only. Generic arguments the pattern gives on any segment take part in the match (`Foo::<$t>::new()`). A path's qualifiers may be spelled otherwise in a match (`f(1)` inside `longmod` for `longmod::f($a)`), and two definitions of one path (two versions of a dependency) are told apart. Parentheses go where Rust's precedence needs them and nowhere else: around a placeholder's value, as rewritten, and around the whole replacement in the match's place (`2 * n.wrapping_add(1)` with `$a.wrapping_add($b) ==>> $a + $b` gives `2 * (n + 1)`). An open buffer's edit carries its `version`. `scope` (a path, or `null` for every source of the workspace the index read, not its dependencies) limits the files. `position` is accepted and unused. Refused with `-32602` and the reason: a rule whose pattern or replacement does not parse, a name of the pattern that resolves to nothing or to several items the context does not tell apart (checked before any file is read, so whether or not anything matches), or a match in a file (or a context) changed since it was indexed, whose names cannot be resolved. Declared as `methods["ridx/structuralReplace"]: 1` | available since 0.3.28 |
| `ridx/batch` | `{requests: [{method, params}]}` → results in order | planned, optional |

**Targets without an index** (`notIndexed` in `ridx/status`, the same list as `not_indexed` in `target/ridx/ridx_manifest.json`; since 0.6.0). When a crate of the workspace does not compile, the crates that depend on it are not compiled either. The index then has nothing of their code, which ridx reads as text instead (see below). Each such target is listed:

```json
{ "package": "my-app", "target": "api", "kind": "test", "tests": false, "reason": "dependency", "needs": ["base"] }
```

`kind` is `lib` (a procedural macro too), `bin`, `test`, `example`, `bench` or `custom-build`. `tests: true` stands for the target compiled with its unit tests; the target itself can be in the index then. The list is that of the index that is loaded, also right after the server has started. It is `[]` when nothing is missing, and `null` when no index is loaded or an earlier version of ridx made it. A target that was indexed before and is not compiled now, since it or a crate that it needs has errors, keeps its last index and is not listed: `outdatedTargets` names it when one of its files has a newer text.

| `reason` | The target has no index because | `needs` |
|---|---|---|
| `doesNotCompile` | the compiler stopped in it before it could tell anything, as at a brace that is not closed | `[]` |
| `dependency` | a crate it needs was not compiled. That can be the library of its own package | the packages to mend |
| `buildScript` | a build script did not compile or failed when it ran: its own, or that of a crate it needs | the packages of the scripts |
| `platform` | a crate it needs does not build on this platform, and nothing else keeps it out | the crates for another platform |
| `otherPackage` | the index was made for one package (`ridx index --package`), and the target is of another | `[]` |
| `leftOut` | the check does not compile it: a test with `test = false`, a benchmark with `bench = false`, the unit tests of a program with `required-features`, a build script when none is run | `[]` |
| `unknown` | the build did not come to it and does not tell why. With Mitts as the builder this is so when a build script fails | `[]` |

A later version can add reasons, so treat one you do not know as `unknown`.

Questions are answered from the text of these targets too (since 0.7.5): `references`, `documentHighlight`, `implementation`, the call hierarchy and `workspace/symbol` have the places there, and `definition`, `declaration` and `hover` can be asked there. The text tells what a name stands for by the modules of the crate, its imports, and the dependencies that `Cargo.toml` has now. An answer has each place where that is certain, once. It leaves out what the text alone does not settle:

- a field or a method behind a dot (`made.size`, `made.step()`), which takes the type of what is in front. In a package that has another target in the index it is often known;
- a name that a macro makes, and a module that only a macro declares;
- an item of a crate outside the workspace;
- a name that stands for different items under different `#[cfg]`s.

Such places are told, but are not in the answer. After `references`, `implementation` and `callHierarchy/incomingCalls` the server sends a `window/showMessage` (a warning) when a name in such a target may be the item asked about: "The references may be incomplete. There is no index of the code, and `size` may be the same there: above/src/lib.rs:8." It names at most five places, and the targets. Files that no text names, which a macro may declare, are looked at too. For a client that does not show messages, `possiblePlaces` in `ridx/status` has the same for the last of these three requests (since 0.7.5):

```json
{ "method": "textDocument/references", "name": "size", "count": 1, "places": [{ "uri": "file:///ws/above/src/lib.rs", "range": { "start": { "line": 7, "character": 6 }, "end": { "line": 7, "character": 10 } } }] }
```

`places` has at most 100 locations, and `count` is the number of all. `possiblePlaces` is `null` when the answer left no such place out. Some of the places can be something else, above all those of a common name such as `new`. `documentHighlight` and `workspace/symbol` do not tell, since an editor asks for them all the time.

A name that a macro writes itself is in no text, so nothing is told of it. While `notIndexed` is not empty, an empty list of references without a message is still no proof that nothing uses an item.

What is newer than its index is read in the same way (since 0.7.5), whether a run has come to it or not: the uses of a dependency that a crate got in its `Cargo.toml` since it was indexed, also on a line that stayed when an import in its file changed (the text then decides for the whole file, and the index only where the text does not tell), and a new package beside the others. A new package in a folder that has none yet is known once one of its files is open, or from the next run on.

Two requests that change code look there as well. `ridx/safeDelete` refuses an item whose name stands there, with the reason `notIndexed`. `textDocument/rename` changes the uses there that name resolution finds in the text, as in the unit tests of a library that is in the index itself. Places where it cannot tell keep the old name, and the server names them and the targets in a `window/showMessage` (a warning) after its answer. This holds for the targets in `notIndexed`. A new package that no run has come to is not in that list: a rename does not change it, and a `window/showMessage` names the places that keep the old name. `ridx/safeDelete` refuses an item whose name stands there with the reason `staleIndex`.

**Code that a `#[cfg]` leaves out** (since 0.6.0). The index is that of one platform and one set of features. `textDocument/references`, `documentHighlight` and `rename` also know the uses in code of the workspace that it leaves out, in a part of a file or in a whole module such as `windows.rs`, and they can be asked there. Each use is read in the configuration nearest to the compiled one in which its conditions hold, with the features that Cargo turns on with a feature (since 0.6.1). A rename changes what other configurations have in place of the item too: `sys::open` in `unix.rs` and in `windows.rs`. So the edits can be in more files than the references of the item. The places where it cannot tell are named in a `window/showMessage`, as above.

**Files that several crates compile** (since 0.6.1). `tests/common/mod.rs` of several tests is one text, and so is a module that another package takes in with `#[path]` or has by a link. `references`, `implementation`, `documentHighlight`, the call hierarchy, the counts in hover and code lenses, and `rename` go through all crates that compile the file, wherever they are asked, and each place is listed once. A name in such a file can stand for another item in each crate: `crate::setup()` calls the `setup` of every test. A rename changes these items together and is refused when one of them cannot have the new name. A rename of a module changes all lines that lead to its files: `mod` lines, `#[path]`, `include!` and `include_str!`, also in targets without an index. It is refused when a `Cargo.toml` names one of the files or a line reaches it through a link. So the edits can be in test programs that do not use each other. A program that the index does not have yet stops a rename which would have to change it (`… compiles … too, and has no index that tells …`). While a program does not build, its uses are those of its last index.

**Names that macros make** (since 0.6.1). A rename of `Channel` also changes the uses of `ChannelBuilder`, which `#[derive(Builder)]` declares for it, and one of the variant `Red` those of `is_red`. A made name cannot be renamed itself: the request fails with `Cannot rename 'ChannelBuilder': a macro that is called in line 3 of … writes the name`. The same message comes for an item that a macro of a dependency has in its own code, for the macro would go on writing the old name.

What these methods promise, beyond the signatures:

- **Navigation during a move.** When `capabilities.experimental.ridx.requestOptions.liveDefinition` is
  `1`, a client that checks `ridx/status` before navigating can include `textDocument` and `position`
  from its definition request. If `document.liveDefinition` is present, it contains the LSP `Location`
  for that position in the current text. Use it only for navigation while the document is unchanged.
  If absent, follow the usual index readiness checks. A live answer never advances `coveredVersion`.
  Keep sending document changes for open files and watched-file events for disk edits.
  The server can recognize a uniquely moved struct, enum or free function with an unchanged signature
  in ordinary file modules. References during a move can be incomplete. Use `minVersion` when compiler
  confirmation is required. Rename and safe delete can return `ContentModified` until reindexing finishes.

- **Freshness.** Without `minVersion` a request is answered at once, from the newest index there is, mapped
  through the edits since (right for an editor). With it, the answer comes from an index that compiled at
  least that version of the document, so a tool that edits and then asks never gets a stale answer and
  never polls. A document whose text equals the saved file is covered by the published index once it
  has been indexed. The timeout is 30 s unless `params.minVersionTimeoutMs` says otherwise. A document that
  is not open has no version to wait for and is answered at once; one no indexed crate holds (a new file
  not yet in any `mod`) is never covered and times out. Measured on a one-file crate: `references` sent
  right after `didChange` with `minVersion` answered from the new text in 0.33 s.
- **`ridx/diagnosticsFor`** takes `{texts: {uri: text}, report?: uri[] | "affected"}`. Without `report`
  it reports the files passed in; `"affected"` adds every file of every crate it recompiled. With
  `"affected"` it recompiles the crates that depend on the edited ones too, so a changed declaration
  reports the errors at its uses in other crates (the type-migration case). A dependent of a crate that
  stopped with errors cannot be checked against the new text (rustc writes no metadata for it): it is
  reported `complete: false`, `reason: "dependency has errors"`. Ranges in the files passed in are in the coordinates of the text passed in, the
  exception to §5; other files are in their saved coordinates. The result carries, per crate,
  `{complete: bool, reason?}`: a crate whose build stopped before type checking, or whose proc macro failed,
  is `complete: false`, and its empty list must not be read as clean. Calls are isolated: concurrent calls
  from one session never see each other's texts, nor change the session's buffers. Its latency (p50 and
  p95, one edited file, on a mid-size workspace) is published here with the release that ships it.
- **`ridx/resolveSymbol`** returns every match: for `Type::method` each inherent and trait method, with its
  `containerName` and trait. It never picks one silently. Generic arguments in the path (`Wrapper<T>::get`)
  are ignored when matching.
- **`ridx/symbols`** gives each result its full module path as well as its location, and the result carries
  `incomplete: true` when `limit` cut the list.
- **`ridx/typeAt`** returns `{type, expected?}`; `expected` is the type the context requires at that range
  when it differs (a coercion site).
- **`ridx/syntaxTree`** returns rust-analyzer's JSON shape, `{kind, start: [offset, line, col], end: [...],
  children}`, lossless, the root `SOURCE_FILE` covering the whole text, with rust-analyzer's `SyntaxKind`
  names (`FN`, `BLOCK_EXPR`, `STMT_LIST`, `LET_STMT`, `NAME_REF`, `MACRO_CALL`, `TOKEN_TREE`, ...), so tools
  written against rust-analyzer's tree read it unchanged.

`workspace/symbol` searches the workspace, and when nothing of it matches, the dependencies and the standard
library, as rust-analyzer does (since 0.3.12: `Extend` lists `core::iter::Extend`). Items whose name is the query
come first, whatever their kind (**available since 0.6.0**). The others are the types and crates whose names have its
letters in this order, or every kind when there is no such type. A position request whose
line is past the document's end fails with `-32602 InvalidParams` (a column past a line's end is the line's
end, as the protocol says).

The sources of a dependency and of the standard library can be asked about like any other file, open or not. The index
has the items of a library and not where its own code uses them, so `hover`, `definition` and `documentHighlight` tell by
the text what a name is there. `references` lists the uses in the workspace. A rename in these files is refused with
`Cannot rename external symbol`. **available since 0.6.0**; up to 0.5.2 most names there had no answer.

Standard methods still to complete: `workspace/willRenameFiles` with edits to `mod` declarations and `use`
paths (today it returns `{}`).

## 8. Where the index lives and who builds it

On a cold start the server starts background diagnostics after the first index build finishes.
During Cargo indexing, when both a crate's manifest and the compiler argument file are at least
1 MiB, the driver takes a workspace lock before compiling. This keeps two large variants from
compiling at once. Other crates keep their normal parallelism. The same limit can apply during
background checks when the project uses the default compiler without a custom wrapper.
The lock trades startup time for lower peak memory. It does not merge targets or feature sets.

**Low memory mode** runs one compiler at a time. Without it ridx picks the parallelism as before. **available since 0.5.0**

```bash
ridx index . --low-memory
ridx scip . --output index.scip --low-memory
ridx lsp --low-memory                    # an editor: the server's arguments
```

For the server, `initializationOptions: {"lowMemory": true}` (declared as
`capabilities.experimental.ridx.initializationOptions.lowMemory: 1`) or `RIDX_LOW_MEMORY=1` in its environment
does the same. The variable works for every command.

- **What it limits.** Cargo or Mitts gets `--jobs 1`, and crates compiled without Cargo after an edit go one by one.
  The server's background index, its diagnostics and the compile of unsaved text wait for each other, and so do
  other workspaces and servers in this mode that share the cache directory. They take turns through the lock
  `.low-memory.lock` there. Your own `cargo build` and runs without the mode are not held back.
- **What stays the same.** The targets, the features, the diagnostics and the content of the index. A SCIP file
  written either way is identical.
- **What it costs.** Time, and more of it the more cores the machine has. ripgrep with all features from an empty
  cache, on a Mac with 24 cores: about 26 s where the normal run takes 5 s, with a peak of about 0.4 GB where it takes
  3 GB (the resident memory of all processes added up, which counts shared pages more than once). After an edit
  that recompiles 29 targets: 4.3 s and 1.4 s.
- **What it does not promise.** A limit in gigabytes. One large crate needs what its compiler needs, and a build
  script may start processes of its own. `ridx scip --no-index` starts no compiler, so the flag changes nothing there.

- The index of a workspace is `target/ridx/` under the workspace root; the check it runs uses
  `target/ridx_cargo/`. Shards of registry dependencies and the standard library are shared by every
  workspace through the cache directory (`$RIDX_CACHE_DIR`, default the platform cache directory).
  **available**. A second git worktree adds no shard of a dependency to it, and a definition in a file that the
  build script of a dependency wrote is found in a copy there. **available since 0.6.1**; up to 0.6.0 each worktree added
  those of the crates above a proc macro or above a crate that includes such a file, and with Mitts those of all
  dependencies
- `target/ridx_cargo/` holds the libraries the workspace's crates are compiled against and the files its build
  scripts wrote, `target/ridx-direct/` the libraries compiled without Cargo after a change. Both can be deleted to
  free the disk, and the index goes on answering. The next run after a change builds what it needs again through
  Cargo. A diagnostic pull with `minVersion` needs the libraries too: the server then starts that run itself, and
  the pull waits for it. With `RIDX_REINDEX_ON_SAVE=0` the server starts no runs, so the pull ends with
  `reason: "timeout"` until you run `ridx index`. **available since 0.5.2**
- `ridx index --builder mitts` builds with [Mitts](https://mittsbuild.com) in place of Cargo, and so does every run with
  `RIDX_INDEX_BUILDER=mitts` in its environment, those the server starts included. A SCIP file written either way is
  identical. Mitts deletes the files of a build when it ends, so ridx copies what the index needs later to
  `target/ridx_cargo/<id>/ridx-kept/`: the files the build scripts wrote, and the libraries. A workspace has an index
  for each set of features and other build options. The generated files stay for all of them, and the libraries for the
  two built last. **available**, and the copies are kept since 0.5.2
- With Mitts, a new worktree can reuse dependency index shards but still runs the compiler. **available since 0.6.1**
- Extra checks for targets with `required-features` use the same uncached wrapper mode as the main Mitts check.
  They leave no one-use entries in the shared build cache. Downloaded sources remain available offline.
  Separate feature groups can compile the same dependencies more than once. **available since 0.7.3**
- `RIDX_CARGO` names the Cargo to run in place of the `cargo` in `PATH`, for the index and for the check of saved files.
  `CARGO` is not read: Cargo sets it for all that it starts, to the program of one toolchain, and the index needs the
  toolchain of `ridx-driver`. **available since 0.6.0**
- What nothing uses any more is deleted once a day, after a run. In the workspace that is an index of another
  `Cargo.lock`, set of features or compiler, and a build directory in `target/ridx_cargo/`, both after 7 days without
  a run that used them (the build directories stay when `--out-dir` puts the index elsewhere). In the shared cache it
  is a file no index was built with or opened for 30 days, those of older formats (`ridx/v3` beside `ridx/v5`)
  included. The first run of the new version starts the count for what is there. `RIDX_CLEAN=0` keeps everything.
  `target/ridx-flycheck/`, the directory of the check on save, is left alone like any build directory of Cargo. **available
  since 0.6.0**
- The shared cache can be deleted by hand at any time. The next `ridx index`, which the server also starts by itself,
  makes the files its index needs again. **available since 0.6.0**. With versions up to 0.5.2 the index stays without its
  dependencies and without the standard library, so delete `target/ridx/` too
- One build at a time per index: a run takes the exclusive lock `target/ridx/.index.lock` and another run
  waits for it. Several `ridx lsp` processes may read the same index at once; each keeps only its own
  session's buffers. **available**
- Shards of workspace crates addressed by content (the crate's sources, cfg and features), so a new git
  worktree of a repository reuses the shards of every unchanged crate from a sibling worktree or the cache
  instead of building its index from scratch. **planned**
- Choosing the index and target directories from outside (`--index-dir` / `--target-dir` and an
  `initializationOptions` equivalent), so build output stays out of the source tree. **planned**

## 9. Running untrusted code: build scripts and proc macros

Indexing runs `cargo check` with `ridx-driver` as the compiler, so the workspace's build scripts and proc
macros run as in any build. They get the environment `ridx` was started with, plus what Cargo sets, with
these set or replaced by ridx:

- the index build (`cargo check`): `RIDX_OUT_DIR`, `RIDX_CACHE_DIR`, `RIDX_WORKSPACE_ROOT`,
  `RIDX_TARGET_KINDS_FILE`, `RIDX_CARGO_LOCK_HASH` (when there is a `Cargo.lock`), `RIDX_UNIT_ENV` (the names
  in the `[env]` table of Cargo's configuration), `RUSTC_BOOTSTRAP=1`,
  `CARGO_TARGET_DIR` and, for Cargo, `CARGO_BUILD_BUILD_DIR` (both `target/ridx_cargo/<id>`, replacing the caller's),
  `RUSTC_WRAPPER` = `ridx-driver` and
  `RUSTC_WORKSPACE_WRAPPER` empty (the other way round when `RIDX_NO_DEPS` is set: only workspace crates go
  through the driver), `LD_LIBRARY_PATH` and `DYLD_FALLBACK_LIBRARY_PATH` (replaced by the toolchain's library
  directory, when it is found), and `RUSTUP_TOOLCHAIN` = the driver's toolchain unless the caller set one.
  With Mitts also `RIDX_KEEP_DIR`, `RIDX_KEEP_RUN`, `RIDX_KEEP_BUILD` and `RIDX_GIVEN_ENV`, a list of hashes of the
  variables Mitts was started with;
- a crate compiled directly after a save (no Cargo): the variables Cargo set for it in the last build, plus
  `RIDX_OUT_DIR`, `RIDX_CACHE_DIR`, `RIDX_WORKSPACE_ROOT`, `RIDX_TARGET_KINDS_FILE` (when the variant has
  one), `RIDX_CARGO_LOCK_HASH`, `RIDX_UNIT_ENV` (the names of those variables), `RUSTC_BOOTSTRAP=1` and the
  library path variables above. A library that only targets with `required-features` use also gets
  `RIDX_RECORD_ONLY=1`;
- a crate compiled for a session index (unsaved buffers, §4): the variables Cargo set for it in the last build
  (of the `RIDX_*` ones only `RIDX_BUILD_*`), then `RIDX_OUT_DIR`, `RIDX_CACHE_DIR`, `RIDX_WORKSPACE_ROOT`,
  `RIDX_BUFFERS`, `RIDX_TARGET_KINDS_FILE` (removed when the variant has none), `RUSTC_BOOTSTRAP=1` and the
  library path variables above;
- the diagnostics check: `CARGO_TARGET_DIR` and `CARGO_BUILD_BUILD_DIR` (both `target/ridx-flycheck`, replacing the
  caller's); with
  `RIDX_FLYCHECK_DRIVER=1` also `RUSTC_WRAPPER` = `ridx-driver`, `RUSTC_BOOTSTRAP=1`, the library path
  variables and `RUSTUP_TOOLCHAIN` as for the index build.

The variables Cargo set for a crate are those it documents for crates (`OUT_DIR`, `CARGO_PKG_*` and so on),
those of the `[env]` table of its configuration, and those the package's build script set with
`cargo::rustc-env`. The index records them, with `CARGO_HOME` and `CARGO_TARGET_DIR`, for the two kinds of
compile that run without Cargo, and it records nothing else of the environment.

Mitts leaves no file that says which variables a build script set. With it the index records those that are new or have
another value than when Mitts was started, without the ones meant for the build itself (`PATH`, `RUSTC` and the like).

A caller that wants a sandbox starts `ridx` in it with a scrubbed environment.

| What | Status |
|---|---|
| The environment rule above | available |
| One compiler at a time for every workspace on a machine: `--low-memory` (§8) | available since 0.5.0 |
| A budget for index builds shared by every workspace on a machine: a chosen number of jobs, then a memory cap | planned (before the wrapper) |
| A wrapper command for `ridx-driver` and its rustc children (as `RUSTC_WRAPPER`), for a sandbox launcher | planned |

## 10. Requirements

`ridx` and `ridx-driver` are built with Rust 1.101.0. Install both binaries from the same release.
The driver links to that compiler's internal libraries. The prebuilt binaries need the matching
toolchain and `rust-src`. Building from source also requires `rustc-dev`. The installer reads
the exact compiler version from the verified archive without changing your project's toolchain.
See the [README](../README.md#install).

On the first run after upgrading from 0.6.1, ridx rebuilds the index with Rust 1.101.0.
Keep the 1.101.0 toolchain installed even if the workspace uses a different version.

Since 0.6.0, `ridx index` warns when a package declares a newer `rust-version` than the driver supports.
The driver can index only the code it can compile. Cargo may also reject a manifest that uses newer features.
The driver uses private compiler APIs, so a new compiler can require source changes. For full support, use a
release that targets the Rust version your project needs.

## 11. SCIP export

`ridx scip [PATH] --output FILE` writes the index as one [SCIP](https://github.com/scip-code/scip) file.
Everything in it comes from the compiler's index; no other analyzer runs. **available since 0.5.0**

```bash
ridx scip . --output index.scip --all-features     # refresh the index, then write it
ridx scip . --output index.scip --no-index         # write the index there is
```

- **Building.** Without `--no-index` the command does what `ridx index` does with the same flags: it builds the
  index if there is none and reindexes only what changed otherwise. The workspace has to compile with the
  driver's Rust (§10), and build scripts and proc macros run (§9). If a crate does not compile, the file is
  still written and a warning says so: the crate is there as the same target and features last built it, and is
  left out, by name, if they never did. Like `ridx index`, it makes the selected
  target and features the index that `ridx lsp` and the other commands read next.
- **`--no-index`** starts no compiler. It takes the index that is current, so it cannot be combined with
  `--features`, `--target` and the other build flags. A file edited since it was indexed is left out of the
  export, and a warning names it.
- **What one file covers**: one target and one feature set, those of the index. Code behind a `#[cfg]` that is
  off there has no occurrences. For another system pass `--target <triple>` and write a second file. That needs
  the target's standard library (`rustup target add <triple> --toolchain <driver's Rust>`), and a C compiler for
  the target if a dependency builds C code.
- **Paths** are relative to `PATH`, which may be a member of a workspace. Names from outside it are external
  symbols. `target/` is left out.
- **Symbols** have the scheme `rust-intelligence` and the package's Cargo name and version. Ranges are in UTF-8
  bytes. A definition has the range of its whole item; for an item made by a macro call that is the call.
- **Signatures**: an item has its declaration as the hover shows it in `signature_documentation`
  (`pub fn total(side: Side) -> u32`), and a local variable or parameter the file names its type (`let sum: u32`,
  `side: Side`). None where the hover would show another declaration: an item after another one on the same line, the
  fields and variants of a type on one line included, and an item a macro makes as another kind than its input says.
  Modules and macros have none, and a local nothing uses is not in the file.
- **Relationships**: a type implements each trait it has an `impl` or a derive for (`is_implementation`), and an item
  of a trait's `impl` implements the item of the trait (`is_implementation` and `is_reference`). Implementations for
  references, slices, primitive types and type parameters have only the links of their items. Available since 0.5.2
- **Not in the file**: links in doc comments, operators and automatic dereferencing (`a + b` is no reference to
  `Add::add`), calls written inside the body of a `macro_rules!`, and calls of the standard library's macros
  (`println!`, `vec!`).

The last line of the output gives the time of indexing and of the export separately.
