# Changelog

Notable changes are summarized by release. Versions match repository tags.

## 0.3.1 - 2026-12-27

### Fixes
- Excluded checksum and signature files from installer asset selection so updates choose the correct tar archive.
- Preferred musl binaries on Alpine while preserving GNU and macOS asset selection.

## 0.3.0 - 2026-12-27

### Features
- Added GitHub token settings, authenticated release checks, latest release dates, and repository About descriptions.
- Added mouse navigation, clickable edit fields, bracket-style detail tabs, and Markdown-rendered release notes.
- Added compact content-sized edit dialogs with separate URL, executable, version-flag, and installed-version override fields.
- Added case-sensitive J/K scrolling and lowercase j/k app navigation, plus aligned, sorted, color-coded app rows.

### Fixes
- Fixed unauthenticated GitHub rate-limit failures and mouse row alignment.
- Simplified repository configuration to direct URLs and removed unused source variants.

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
