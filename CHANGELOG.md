# Changelog

Notable changes are summarized by release. Versions match repository tags.

## 0.2.0 - 2026-12-27

### Features
- Added a GitHub-first terminal application manager with URL-only repository adding, editing, deletion, disable/enable controls, and manual installed-version overrides.
- Added automatic release checks, release notes, staged download/extraction/install progress, cancellation, cached downloads, and per-application installation logs.
- Added macOS app-bundle version detection using normalized app names and plist metadata, plus DMG and PKG installation support.
- Added a centered root-password modal for administrator authentication.
- Added XDG config, download, and log storage with automatic migration from the earlier JSON catalog.

### Tooling
- Added CI builds for macOS, Linux, and musl/Alpine targets.
- Added tag-driven release packaging with SHA-256 checksums and curated release notes.
- Added the mplex-style release command for version bumps, changelog updates, commits, tags, and pushes.
