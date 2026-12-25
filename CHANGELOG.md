# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.3] - 2026-12-24

### Fixed

- Replace the yanked `chacha20` 0.10.1 lockfile entry with 0.10.2 and refresh locked dependencies without relaxing the supply-chain policy (#126, #125).
- Verify first-parent history, split membership and extraction settings when evaluating a predictive corpus (#124, #127).

### Changed

- Extend the research examples with a loopback advisory evaluator, a nearest-neighbour baseline and deterministic corpus manifests (#123, #101, #103). The normal commit workflow is unchanged.

## [0.3.2] - 2026-10-30

### Fixed

- Remove the stale v0.2.0 hardcoded manual header from installable v0.3 packages and enforce a stable, version-free man-page header in the release metadata gate (#111).
- Harden the optional offline predictive dataset extractor's Git subprocess and low-value classification consistency (#108/#109).

### Security

- Update locked TLS and HTTP dependencies, including `rustls` 0.23.46, `rustls-webpki` 0.103.17, `webpki-roots` 1.0.12, `serde_json` 1.0.157, `rustix` 1.1.6, `tokio` 1.54.2, and `url` 2.5.9, addressing newly published security advisories without weakening the `cargo-deny` advisory gate (#113).
- Pin GitHub Actions and bound automated dependency-update groups; preserve exact-head CI and review requirements (#112).

### Changed

- Add non-activating tagged-Nix release smoke verification of the exact published flake, executable, Git subcommand and packaged manual (#118).
- Run narrowly scoped Cargo cleanup only after coverage evidence upload and package verification (#119).

## [0.3.1] - 2026-10-11

### Added

- An opt-in, local-only predictive dataset extractor (Cargo example predictive_dataset) for reproducible historical commit-structure research. It is not a shipped command or commit-time dependency.

### Documentation

- Define the separate, non-authoritative predictive-intelligence trust boundary for future JEPA and Jev evaluations.
- Specify versioned structural observation and historical grouping targets, including leakage-safe feature/provenance separation.

### Security

- Keep predictive research outside the normal plan validation, human approval, signing, and guarded Git mutation path.
- Bound extraction and exclude raw source/diff content, network requests, author identity, and runtime mutation authority.

## [0.3.0] - 2026-09-23

### Added

- Opt-in `--show-usage` reporting for endpoint-provided prompt, completion, and total token counts, accumulated across planning, automatic repair, and human retries without additional model requests.
- Stable versioned JSON output for validated dry-run plans with `--dry-run --format json`, using a schema-versioned document produced only after deterministic plan validation.
- Include `git-autocommit(1)` in native release archives.
- Tagged-release Nix integration guidance that treats the immutable `vX.Y.Z` tag as the producer boundary and the consumer `flake.lock` as the deployment/change-control record.
- Named Nix checks for formatting, static analysis, unit/property/integration/E2E tests, release builds, and the installable package, with `nix flake check` validated as a distinct CI signal.
- Checked-in `cargo-deny` dependency policy covering RustSec advisories, yanked crates, licenses, duplicate versions, wildcard requirements, and allowed package sources, with a dedicated CI signal and Nix-compatible static subset.
- `cargo-llvm-cov` coverage aliases and a CI coverage-baseline job that prints human-readable coverage and uploads a machine-readable JSON summary without enforcing an arbitrary percentage threshold.

### Changed

- Reduce default model input with adaptive staged-diff evidence budgets of 12 KB, 32 KB, or 64 KB and a 96 KB implicit prompt ceiling, while preserving explicit diff/prompt overrides and compatible prompt headroom for intentionally larger fixed diff limits.
- Read Nix package version metadata from `Cargo.toml` so Cargo and flake releases remain aligned.
- Consolidate CI validation and build ARM Linux release archives with Nix-pinned Zig and `cargo-zigbuild`, without requiring a container engine inside the rootless runner.
- Treat a downstream stdout consumer closing the pipe as a clean stop; when this occurs before unattended mutation, no commit is created and neither `HEAD` nor the staged index advances.
- Document and preserve Unix pipeline semantics: validated plan payloads stay on stdout, usage and diagnostics stay on stderr, non-TTY execution does not imply approval, and machine-readable plan output remains read-only rather than replayable mutation input.

### Security

- Keep externally supplied or replayed commit-plan documents outside the mutation authority boundary; piped stdin is never treated as approval.
- Update locked `rustls` to 0.23.45 to address RUSTSEC-2026-0285.

## [0.2.0] - 2026-08-13

### Added

- Interactive review of every validated commit plan before repository mutation by default.
- Explicit `commit`, `retry`, and `abort` review actions; retries regenerate against the same captured staged snapshot and pass the same deterministic validation.
- `--review` / `--no-review`, `GIT_AUTOCOMMIT_REVIEW`, and `review_before_commit` controls with review enabled by default.

### Security

- Fail closed when review is enabled without interactive input or terminal-visible plan output; unattended callers must explicitly disable review.
- Revalidate `HEAD` and the staged tree before a human-requested retry and again before committing an approved plan.
- Escape terminal control, bidirectional, and zero-width characters in staged paths shown for approval without changing the paths used for validation or commits.
- Display the same trimmed commit-message content during review that commit creation will write.

## [0.1.0] - 2026-08-02

### Added

- AI-assisted planning of atomic Conventional Commits from the staged index.
- Deterministic validation requiring every staged path exactly once, with no invented, omitted, or duplicated files.
- Signed commits by default, with explicit configuration to disable signing.
- Dry-run, single-commit, prompt inspection, resolved-configuration, and prompt-customization modes.
- Environment-only bearer authentication, including regular-file and symlinked mounted-secret support.
- Real-binary integration coverage for successful mutation, failures, stale snapshots, and final ref conflicts.

### Security

- Bound staged diff context, complete rendered prompts, model response bodies, commit counts, messages, and credentials.
- Require HTTPS for non-loopback model endpoints.
- Reject redirects, implicit proxies, embedded URL credentials, query parameters, fragments, and ambiguous endpoint paths.
- Redact credentials and remove credential variables from Git and signing subprocess environments.
- Hold Git's worktree-specific index lock through final validation and compare-and-swap ref update.
- Preserve unstaged worktree content and reject concurrent `HEAD` or staged-index changes without overwriting caller state.

### Release assets

- Native archives for Linux x86_64 and arm64, cross-built Linux armv7, macOS Intel and Apple Silicon, and Windows x86_64.
- Per-archive SHA-256 files, a consolidated `SHA256SUMS`, and GitHub build-provenance attestations.

[Unreleased]: https://github.com/ryjen/git-autocommit/compare/v0.3.3...HEAD
[0.3.3]: https://github.com/ryjen/git-autocommit/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/ryjen/git-autocommit/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/ryjen/git-autocommit/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/ryjen/git-autocommit/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/ryjen/git-autocommit/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/ryjen/git-autocommit/releases/tag/v0.1.0
