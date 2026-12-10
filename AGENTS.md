# Development rules

For anyone working on qdos, people and agents alike. The plan lives in GitHub issues;
how the system works is in [docs/how-it-works.md](docs/how-it-works.md).

- **Rust everything.** Scripts are the one exception, and they are nushell, run from the
  [`justfile`](justfile) (`set shell := ["nu", "-c"]`): no Python, no Bash. A tool
  that needs real logic, such as a serial console or USB, is a Rust crate that a
  recipe runs.
- **Simplicity and ergonomics are the final check.** Before anything is done, look at
  it once more only for this: could the code, its interface, the recipe or the doc be
  simpler, or easier to use?
- **Few markdown files.** The repo keeps concise documentation for people who use or
  read the code. Development notes, such as research, design discussion, plans and
  status, go in GitHub issues and pull request descriptions.
- **The system never shells out.** Product code uses kernel APIs or Rust crates, never
  an external binary.
- **Concise, idiomatic Rust.** No dead code, nothing kept behind `allow`. Mocks and
  test doubles live in tests only.
- **No vendored or patched crate sources.** Look for another way first.
- **Untrusted input** (devices, USB sticks, the companion's link, downloads, what
  another process sends or shares) is parsed by crates that forbid `unsafe` and deny
  indexing, `unwrap`, `expect` and `panic` outside tests, and `just test` runs clippy
  on them.
- **Commits** start with an area (`system:`, `qdboot:`, `docs:` …) and say in plain
  sentences what is now true. No `Co-Authored-By` lines.
- **Pull requests** are small enough to read: about one issue each. Each one gets an
  independent review before it is merged, by a strong model that did not write it
  (Fable or Mythos). The reviewer gets the diff and these rules, not the author's
  conclusions. Its findings are fixed, or answered in the pull request.
- **Board logs** with serial numbers or MAC addresses stay in `target/`, out of git.
- Keep large scratch files out of `/tmp`, a RAM disk on the development machine; use
  `target/`.
