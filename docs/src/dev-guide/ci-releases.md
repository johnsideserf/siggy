# CI & Releases

## Continuous integration

CI runs on every pull request against `master` or a `release/**` branch,
and on pushes to those branches, via `.github/workflows/ci.yml`. A feature
branch gets its CI from its pull request, so push it and open the PR to see
results. A new push to a PR cancels that PR's run in progress.

### CI pipeline

| Job | What it runs |
|---|---|
| Lint | `cargo fmt --check`, `cargo clippy --locked --tests -- -D warnings`, `scripts/check-app-field-count.sh`, `scripts/check-changelog.sh`, `scripts/check-msrv-docs.sh` (the "Rust 1.NN+" lines in the README, translations and docs match `rust-version`), and `scripts/release-credits.sh --strict` on release PRs |
| Test | `cargo test --locked` on Linux, macOS and Windows, through `scripts/check-test-tmpdir.sh`, which fails if the run leaves anything in a fresh temp dir |
| End-to-end | `scripts/e2e/test_fake.py` and `scripts/e2e/run.py` on Linux: the real binary against a strict fake signal-cli, see [End-to-end Tests](e2e-testing.md) |
| MSRV | `cargo check --locked` on the `rust-version` declared in `Cargo.toml` |
| Native lane | clippy and tests with `--no-default-features --features native-backend` (informational) |

CI must pass before merging any PR.

When you bump `rust-version`, run `bash scripts/check-msrv-docs.sh --fix` and
commit the result. It rewrites the version on every "Rust 1.NN+" line it
would otherwise flag (README, CONTRIBUTING, translations, this site) and
leaves the wording alone.

### Fuzzing

`.github/workflows/fuzz.yml` runs every `cargo fuzz` target for 60 seconds
on each pull request, and for 10 minutes nightly on `master` (also runnable
by hand from the Actions tab). A crash uploads its input as a workflow
artifact; reproduce it with `cargo +nightly fuzz run <target> <file>`. It
isn't a required check.

### Native test builds

`.github/workflows/native-test-builds.yml` builds the native engine for Linux
x86_64 and both macOS targets, and checks that it starts. It only runs by hand,
from the Actions tab, and keeps no binaries. See the
[Parity checklist](parity-checklist.md) for what has to pass before the native
engine can ship.

### Upstream watch

`.github/workflows/upstream-watch.yml` runs every Monday. It compares the
pinned presage and libsignal-service commits with upstream's `main` and keeps
the result in one issue, with a comment when something changed. It never
changes the pin. `python3 scripts/upstream-watch.py` prints the same report
without touching the issue.

### Security audit

`.github/workflows/audit.yml` runs `cargo audit` against the RustSec
advisory database for `Cargo.lock` and `fuzz/Cargo.lock`. It runs on PRs
and master pushes that change dependencies, and weekly so that new
advisories against an unchanged lockfile still surface. It fails on
vulnerabilities and only warns on unmaintained, unsound or yanked crates.
It isn't a required check, so a newly published advisory doesn't block
unrelated PRs.

Run it locally with `cargo install cargo-audit` and then `cargo audit`.
Advisories that can't be fixed yet are listed in `.cargo/audit.toml`, each
with the issue that tracks the real fix. Remove the entry when you close
that issue.

## Release pipeline

Releases are triggered by pushing a version tag. The workflow is defined in
`.github/workflows/release.yml`.

### Release checklist

Every release, patch or minor, goes through a `chore(release): vX.Y.Z` pull
request. That PR:

1. Bumps `version` in `Cargo.toml` (and runs `cargo update -w`).
2. Adds a `## vX.Y.Z` entry at the top of `docs/src/changelog.md`. This is
   the [Changelog](../changelog.md) page of this site, and it becomes the
   GitHub Release notes.
3. Credits every contributor outside the maintainers by @handle: PR authors
   and the people who reported the issues it fixes.
4. Updates the [User Guide](../user-guide/installation.md) pages for any new
   or changed command, keybinding, config key or behaviour.

Two scripts enforce this in CI:

- `scripts/check-changelog.sh` runs in the Lint job on every push. It fails
  unless the `Cargo.toml` version has its own non-empty changelog entry, as
  the newest one.
- `scripts/release-credits.sh --strict` runs in the Lint job when the
  `Cargo.toml` version is not tagged yet (a release PR). It lists everyone
  who opened a PR or reported a linked issue since the last tag, and fails
  if any of them are not mentioned by @handle in the new entry. A
  deliberate skip is marked with `<!-- no-credit: login reason -->` in the
  entry.

Both run locally too, e.g. `scripts/release-credits.sh` before opening the
release PR.

### Triggering a release

Once the release PR is merged, tag the merge commit and push the tag:

```sh
git tag vX.Y.Z <merge-commit>
git push origin vX.Y.Z
```

### Release pipeline steps

1. **Lint & Test**: checks the tag matches `Cargo.toml` and has a changelog
   entry (and warns about missing credits), then runs clippy and the tests.
2. **Build**: compiles release binaries for 4 targets:

| Target | Runner | Archive |
|---|---|---|
| `x86_64-unknown-linux-gnu` | `ubuntu-latest` | `.tar.gz` |
| `x86_64-apple-darwin` | `macos-latest` | `.tar.gz` |
| `aarch64-apple-darwin` | `macos-latest` | `.tar.gz` |
| `x86_64-pc-windows-msvc` | `windows-latest` | `.zip` |

   The x86_64 Linux binary must run on any x86-64 CPU. The build job sets
   `CFLAGS_x86_64_unknown_linux_gnu` / `CXXFLAGS_x86_64_unknown_linux_gnu`
   to `-march=x86-64 -mtune=generic`, because the gcc on `ubuntu-latest`
   (26.04) defaults to BMI/AVX2. That default leaked into the bundled SQLite
   in v1.15.1 and v1.16.0, which crashed with SIGILL on pre-Haswell CPUs
   ([#783](https://github.com/johnsideserf/siggy/issues/783)).
   `scripts/check-x86-64-baseline.sh` fails the build if the C compiler
   targets anything newer (before the build), or if the binary contains
   BLSR (after it).

3. **Package**: creates archives (`tar.gz` on Unix, `zip` on Windows) with the
   program, `LICENSE` and `THIRD-PARTY-LICENSES.txt`. The last one is written
   by [cargo-about](https://github.com/EmbarkStudios/cargo-about) in the first
   step. It fails if a library has a licence that `about.toml` doesn't list.
   The security audit workflow runs the same check when the dependencies
   change.
4. **Release**: creates a GitHub Release whose notes are the version's
   changelog entry followed by GitHub's generated PR list and "New
   Contributors" section, with the archives attached.
5. **Publish**: publishes the crate to crates.io (signal-cli backend only)
   and updates the Homebrew tap.

### Version tags

Use semantic versioning: `v0.1.0`, `v0.2.0`, `v1.0.0`.

## Install scripts

Two install scripts are provided in the repository root:

### `install.sh` (Linux / macOS)

```sh
curl -fsSL https://raw.githubusercontent.com/johnsideserf/siggy/master/install.sh | bash
```

Downloads the latest release binary for the detected platform and checks for
signal-cli.

### `install.ps1` (Windows)

```powershell
irm https://raw.githubusercontent.com/johnsideserf/siggy/master/install.ps1 | iex
```

Downloads the latest Windows release binary and checks for signal-cli.

## Documentation deployment

Documentation is built with mdBook and deployed to GitHub Pages by
`.github/workflows/docs.yml` on every push to `master` that touches `docs/`.
Merging a release PR (which always changes `docs/src/changelog.md`) therefore
redeploys the site with the new changelog.

To fold a long page into collapsible sections, put
`<div class="siggy-accordion" data-open="1"></div>` above its first `##`.
`data-open` takes a number (the first N sections start open) or h2 ids
(`data-open="future"`); add `data-count` to show each section's list item
count. Without JavaScript, and on GitHub, the page stays fully expanded.
