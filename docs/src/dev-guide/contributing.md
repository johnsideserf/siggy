# Contributing

## Getting started

1. Fork the repository and clone your fork
2. Install prerequisites: **Rust 1.90+** and
   [signal-cli](https://github.com/AsamK/signal-cli)
3. Build and run tests:

```sh
cargo build
cargo test
```

Use `--demo` mode to test the UI without a Signal account:

```sh
cargo run -- --demo
```

### Building the native backend (experimental)

The in-progress native engine ([#642](https://github.com/johnsideserf/siggy/issues/642))
compiles behind a non-default Cargo feature and has extra prerequisites:

- **A 1.94 or newer toolchain.** The native dependencies (sqlx 0.9,
  libsignal) need it. The `rust-version` in `Cargo.toml` (1.90) applies to
  the default build only.
- **protoc** (the protobuf compiler) on your PATH; the presage dependency
  tree compiles .proto files at build time
- Network access to git dependencies on first build (presage is pinned to
  a git revision, not a crates.io release)

```sh
cargo build --no-default-features --features native-backend
```

Note that `--all-features` fails by design: the two backend features are
mutually exclusive, one engine per binary. The native engine is a preview:
it links, receives and sends, but it is not in release builds and is not
for daily use yet.

## Making changes

1. Create a feature branch from `master`:

```sh
git checkout -b feature/my-change
```

2. Make your changes. Run checks before committing:

```sh
cargo clippy --tests -- -D warnings
cargo test
```

3. Push your branch and open a pull request against `master`.

## Branch naming

Use prefixed names:

| Prefix | Use case |
|---|---|
| `feature/` | New functionality |
| `fix/` | Bug fixes |
| `refactor/` | Code restructuring |
| `docs/` | Documentation changes |

Examples: `feature/dark-mode`, `fix/unread-count`, `docs/update-readme`

## Code style

- Follow existing patterns in the codebase
- Run `cargo clippy` with warnings-as-errors -- CI enforces this
- Keep commits focused: one logical change per commit
- Write descriptive commit messages
- Reference issue numbers in commits and PRs (e.g., `closes #29`)

## Pull requests

- Create a PR targeting `master`
- Include a clear description of what changed and why
- Reference the issue being addressed if applicable
- Make sure CI passes (clippy + tests)
- Trivial docs-only changes may be committed directly to `master`; all code
  changes must go through a PR

## Reporting bugs

Use the
[bug report template](https://github.com/johnsideserf/siggy/issues/new?template=bug_report.yml).
Include:

- Your OS and terminal emulator
- siggy version and engine (the whole line from `siggy --version`)
- Steps to reproduce the issue

## Suggesting features

Use the
[feature request template](https://github.com/johnsideserf/siggy/issues/new?template=feature_request.yml).
Describe the problem you're trying to solve before proposing a solution.

## License

By contributing, you agree that your contributions will be licensed under
[AGPL-3.0](https://github.com/johnsideserf/siggy/blob/master/LICENSE).
