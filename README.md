# scipify

A [SCIP](https://github.com/scip-code/scip) indexer for code that existing indexers cannot read: JSP pages, the
jQuery-style JavaScript behind them, and Java or Kotlin projects you cannot build. It parses JSP, HTML, JavaScript,
TypeScript, Java, Kotlin and Android XML with [tree-sitter](https://tree-sitter.github.io/) and writes `index.scip`.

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

## Why

- `scip-typescript` reads JavaScript but not JSP, and does not follow strings such as `$("#amount")` to the element.
- `scip-java` has to build the project, which fails when private dependencies are missing.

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
| Files | `<script src>`, `<%@ include %>`, `<jsp:include>` |
| Screen and service codes | `"ORDER_01"` in a string → `ORDER_01_V.jsp` or `ORDER_01_A.jsp` |
| Page and script pairs | `ORDER_01_V.jsp` ↔ `ORDER_01.js`, for routers that load scripts by name |
| Shared scripts | globals from scripts that JSPs under `layout/` load |
| Java and Kotlin | types, members, inheritance, imports, including the Java inside JSP |
| Android | `R.string.x`, `@string/x`, layouts, manifest classes |

The `_V` (view) and `_A` (action) suffixes are a naming convention; projects without it still get everything else.

## Test

```sh
cargo test
```

## License

[MIT](LICENSE)
