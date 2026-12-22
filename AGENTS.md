# scipify

- Everything in this repository is in English: docs, comments, messages, test names, commit messages. Non-ASCII test data is written as escapes.
- Never commit code, paths, names or measurements that identify a private codebase. Write small made-up sources in `src/tests.rs` instead.
- `markup` · `script` · `jvm` collect definitions and references from one file (`model`), `resolve` links them once all files are read, `write` emits SCIP.
- No build and no network: parse only. Leave an ambiguous reference unlinked rather than guess.
- After a change run `cargo test`, then use `--gaps` on a real project to see what is still unlinked.
