# scipify

A [SCIP](https://github.com/scip-code/scip) indexer that needs no build. One binary reads 21 languages, most with
[tree-sitter](https://tree-sitter.github.io/), links names across files and writes `index.scip`, including for code other
indexers cannot read: JSP pages, the jQuery-style JavaScript behind them, Pro*C, and projects whose dependencies are missing.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/links-dark.svg">
    <img src="assets/links-light.svg" alt="A JSP page, its script and a Java class, linked across files" width="860">
  </picture>
</p>

```sh
curl -fsSL https://raw.githubusercontent.com/Cottonray/scipify/main/install.sh | sh
```

This installs a prebuilt binary to `~/.local/bin` on macOS and Linux (x86_64 and arm64); set `SCIPIFY_INSTALL_DIR` to
change that. To build from source instead: `cargo install --git https://github.com/Cottonray/scipify`.

```sh
scipify --out index.scip path/to/source
git archive HEAD | scipify --out index.scip -      # reads a tar from stdin
```

It prints one line when done: `{"files":…,"symbols":…,"links":…,"ms":…}`.

| Option | |
|---|---|
| `--name NAME` | package name used in symbols (default `source`) |
| `--skip REGEX` | leave out files whose path matches; repeatable |
| `--out FILE` | where to write the index (default `index.scip`) |
| `--gaps FILE` | also list unresolved references and spots that did not parse, as `language, file:line, kind, name` (tab-separated) |

Files over 2 MB are skipped. Files that are not UTF-8 are read as EUC-KR.

## Order of calls

SCIP says what refers to what, not in which order or under which condition. `scipify flow` answers that for JavaScript and
TypeScript, including scripts inside JSP and HTML: give it the names you care about and it lists them in the order each
entry point reaches them, following functions and callbacks within the file.

```sh
scipify flow --watch 'Step\.\w+|saveOrder' --out flow.jsonl path/to/source
```

```json
{"file":"js/order.js","entry":"$('#go').click","line":4,"cut":false,"events":[
  {"name":"Step.CARD","line":12,"in":"ORDER.verify","when":[],"with":{"skip":"() => ORDER.trusted"}},
  {"name":"saveOrder","line":21,"in":"ORDER.save","when":[{"at":"20:9","if":"r.type === '01'","is":true}],"with":{}}]}
```

A name is a call, a string given to a call, or a constant given in an object, and `--watch` must match all of it. Two events
whose `when` share a place but not a side never run together. `cut` marks an entry too large to follow to the end. Calls into
other files and names made at run time are not followed.

## Languages

| | Files | Links |
|---|---|---|
| JavaScript, TypeScript | `.js` `.mjs` `.cjs` `.jsx` `.ts` `.mts` `.cts` `.tsx` | imports, re-exports, `@/` paths, types, members, JSX components; globals in scripts without imports |
| Java, Kotlin | `.java` `.kt` `.kts` | imports, types, members, inheritance |
| Go | `.go`, `go.mod` | packages, methods, embedded structs |
| Rust | `.rs`, `Cargo.toml` | modules, `use`, `impl`, calls inside macros |
| C, C++ | `.c` `.h` `.cc` `.cpp` `.hpp` … | `#include`, macros, prototypes to definitions, classes |
| Pro*C | `.pc` `.pcc`, and C files with `EXEC SQL` | all of C and SQL; cursors, host variables such as `:row->id`, `EXEC SQL INCLUDE` |
| PL/SQL, SQL | `.sql` `.pks` `.pkb` `.pls` `.prc` `.fnc` `.trg` `.tps` `.tpb` … | tables, columns, packages, `%TYPE` and `%ROWTYPE`, cursors, synonyms, `@script` |
| Python | `.py` `.pyi` | imports, classes, `self` |
| C#, PHP, Ruby, Swift | `.cs` `.php` `.rb` `.rake` `.swift` | types, members, inheritance, required files |
| Shell | `.sh` `.bash` | functions, sourced and called scripts |
| YAML, JSON | `.yaml` `.yml` `.json` `.jsonc` `.json5` | file paths, anchors, `$ref`; `"server.port"` in code to the key |
| JSP, HTML, XML | `.jsp` `.jspf` `.html` `.htm` `.xml` | elements, scripts, includes, Android resources |

Checked against the answers of each language's own compiler or analyzer, on open source code:

| | Compared with | Links that are right | References found |
|---|---|---|---|
| Go standard library (5 packages) | `go/types` | 99.6% | 65% |
| Rust: clap_builder, tokio | rust-analyzer | 99.0%, 98.0% | 79%, 51% |
| Python standard library (12 files) | jedi | 97.9% | 78% |
| C: tree-sitter | clang | 96.4% | 96% |

Pro*C and PL/SQL have no such analyzer to compare with. They were checked by reading random samples of links in utPLSQL,
Alexandria, Moira and Oracle's own examples.

Most of what is missing needs type inference, such as the result of a generic call. The values of YAML and JSON keys that
look like passwords or tokens are left out of the index.

## Why

- `scip-typescript` reads JavaScript but not JSP, and does not follow strings such as `$("#amount")` to the element.
- `scip-java`, `scip-go`, `rust-analyzer` and `scip-clang` need a project that builds, which fails when private
  dependencies are missing. When yours builds, they find more.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/pipeline-dark.svg">
    <img src="assets/pipeline-light.svg" alt="Source files are parsed one at a time, names are resolved across files, and index.scip is written" width="860">
  </picture>
</p>

scipify never builds anything and does no full type inference. When a name is ambiguous it picks the closest candidate
or leaves the reference unlinked.

## What it links

| | Example |
|---|---|
| Calls | `placeOrder()` → its declaration, across files |
| Page elements | `$("#amount")`, `getElementById("amount")` → the `id` in the JSP or its layout |
| Elements made by scripts | `'<li id="rowOne">'` in a string counts as a definition of `#rowOne` |
| Tables and columns | `SELECT e.name FROM emp e` in PL/SQL or Pro*C → the columns in `CREATE TABLE` or the view |
| Stored procedures | `order_pkg.close_all` → the package body |
| Files | `<script src>`, `<%@ include %>`, `<jsp:include>` |
| Screen and service codes | `"ORDER_01"` in a string → `ORDER_01_V.jsp` or `ORDER_01_A.jsp` |
| Page and script pairs | `ORDER_01_V.jsp` ↔ `ORDER_01.js`, for routers that load scripts by name |
| Shared scripts | globals from scripts that JSPs under `layout/` load |
| Java and Kotlin | types, members, inheritance, imports, including the Java inside JSP |
| Android | `R.string.x`, `@string/x`, layouts, manifest classes |
| Pages inside apps | `App.scan()` in a page → the `@JavascriptInterface` method of the Android app that shows it; `webkit.messageHandlers.App.postMessage()` → the handler in Swift; `app.callNative('scan', …)` → the handler the app keeps under that name; `evaluateJavascript("done()")` in the app → the function of the page |

The `_V` (view) and `_A` (action) suffixes are a naming convention; projects without it still get everything else.

A page is linked to the app that shows it when both are indexed together and the app gives the name as a string:
`addJavascriptInterface(Scanner(this), "App")` in Java or Kotlin, `controller.add(self, name: "App")` in Swift. The name
leads to that line, the call to the method that answers.

An app that takes every call through one entry is sent a command by name: `app.callNative('scan', {…})` or
`bridge.callHandler('scan', …)` in a page. The name is linked to the handler registered under it,
`registerHandler("scan", …)` in Java, Kotlin or Swift, or to the method the app names after it between underscores,
`_scan_`. The Android app and the iOS app may each answer. A name that two files of one app answer is left unlinked.

The app calls back by running a script, and the script is linked by the first function it calls:
`evaluateJavascript("done('" + id + "')")` and `loadUrl("javascript:done()")` in Java or Kotlin,
`evaluateJavaScript("done()")` in Swift. The string may be kept in a local of the same function, and in Java and Kotlin
in a member of the class. Nothing says which page the app shows, so the function is linked only when one file defines
it. `window.done = …` in a module is such a definition, also for the plain scripts of the page.

Bridge names kept in constants, command names that are not written out as a string, scripts that do not begin with the
call, Objective-C and custom URL schemes are not linked.

A type written inside another (`Cache.Entry`) goes by its short name only in its own file and where it is imported, so
the `Map.Entry` of a library or a part of a package name is not taken for it.

## Test

```sh
cargo test
```

## License

[MIT](LICENSE)
