# scipify

- Everything in this repository is in English: docs, comments, messages, test names, commit messages. Non-ASCII test data is written as escapes.
- Never commit code, paths, names or measurements that identify a private codebase. Write small made-up sources in `src/tests.rs` instead.
- `markup` · `script` · `jvm` · `code` · `data` · `sql` collect definitions and references from one file (`model`), `resolve`, `names` and `schema` link them once all files are read, `write` emits SCIP. `code` covers every language with imports or modules; `names` holds their lookup rules. `sql` reads PL/SQL without a grammar, also inside Pro*C, and `schema` holds its lookup rules.
- A page inside an app calls it by a name the app gives: `jvm` and `code` record the name as a `Bridge`, and `resolve` links what no script defines to it.
- A page may also send its app a command by name (`callNative('scan')`, `callHandler('scan')`): `script` and `code` record it as a `Command` reference, and `resolve` links it to the handler registered under the name (`File.commands`) or to a method named `_scan_`, once for Android and once for iOS, when one file answers.
- An app calls its page by running a script: `jvm` and `code` record the first name the script calls as a `Page` reference, and `resolve` links it when only one file defines that global. `window.name = …` in a module is such a global (`File.shared`), kept out of the module's own names.
- `flow` is separate from the index: it walks JavaScript in the order it runs and lists watched names with their conditions.
- To add a language: its grammar in `Cargo.toml`, its extension and grammar in `main`, its node names in `code`, its family in `names`, and a test.
- No build and no network: parse only. Leave an ambiguous reference unlinked rather than guess.
- After a change run `cargo test`, then use `--gaps` on a real project to see what is still unlinked. For a language with a compiler or language server at hand, compare the links with its answers.
- The version stays `1.0.0`. To release, push `main`, then move the tag: `git tag -f v1.0.0 && git push -f origin v1.0.0`. GitHub Actions builds the Linux files; the macOS files are built on our own Mac, never on GitHub, and that step replaces the files of the release. Tell builds apart by `SHA256SUMS`, not by the version.
