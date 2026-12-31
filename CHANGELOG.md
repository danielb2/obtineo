# Changelog

Notable changes are summarized by release. Versions match repository tags.

## 0.11.2 - 2026-12-31

### Configuration
- Stopped writing the legacy top-level `[[apps]]` list to `config.toml`; application lists are now stored only in their profiles.
- Preserved apps when migrating catalogs without profiles so existing application data is not lost.

## 0.11.1 - 2026-12-30

### Version detection
- Ignore hexadecimal build identifiers when parsing command output, so applications such as Blood report their actual release version.

## 0.11.0 - 2026-12-30

### Dashboard and navigation
- Refreshed the dashboard with a cohesive color theme, clearer application details, and more obvious selected detail tabs.
- Bounded the dashboard header, added guidance for cycling or clicking detail tabs, and provided a prompt for empty catalogs.
- Kept the resizable application and details panes visually distinct with a consistent seam.

### Installation details
- Detected APK-installed executable paths from package files instead of unrelated executables found on `PATH`.

## 0.10.0 - 2026-12-29

### Fixes
- Cleared manual installed-version overrides after successful updates and refreshed app rows from the installed binary.
- Restarted self-updated executables from their installed paths, including Alpine Linux, so the dashboard shows the new version.
- Removed the redundant `r` check-all alias and improved shortcut modal spacing and margins.

### Release tooling
- Reduced release binary size with size-focused optimization.
- Enabled Announcements discussions for new GitHub releases.

## 0.9.0 - 2026-12-29

### Features
- Added GitHub token validation with green/red status in Settings, changed-token-only checks, and Settings that stays open after saving.
- Added mouse-wheel profile selection, one-press Escape closing, and a more readable Settings layout with separated profile, token, and status sections.
- Moved the bottom activity pane from Dash to Console and kept GitHub errors there instead of repeating them in every app's Overview.
- New profiles now start with Obtineo tracked automatically.

### Fixes
- Separated portable configuration from machine-local state: profiles and package overrides remain in `config.toml`, while the active profile and runtime app state remain in `metadata.toml`.
- Migrated `installedVersion` out of `config.toml` while preserving existing overrides and legacy values.

## 0.8.0 - 2026-12-29

### Features
- Added application profiles with independent app settings, automatic migration of existing apps, and profile creation, renaming, deletion, and switching.
- Added a five-row scrollable profile selector, keyboard and mouse Settings navigation, and global `Ctrl+D` quitting.
- Added detected installation paths to Overview and refreshed Obtineo's own installed version at startup.

## 0.7.0 - 2026-12-29

### Features
- Automatically refreshed the installed version and app status after a successful install, including apps without a CLI executable.
- Restarted Obtineo after a successful self-update so the new version loads immediately.

### Fixes
- Avoided unnecessary administrator prompts for app bundles; uninstall now retries with sudo only after a permission-denied result and explains why it needs authorization.
- Detected DMG mount points from normal `hdiutil` device output, including volume names with spaces.

## 0.6.0 - 2026-12-28

### Features
- Offered an alternate package manager for updates when the detected manager is behind and another manager has the latest GitHub version.
- Resized dashboard panels only from drags that begin on the divider, leaving content drags available for text selection.

### Fixes
- Parsed APK package versions from exact search results instead of mistaking license identifiers for versions.

## 0.5.1 - 2026-12-28

### Features
- Added per-app installation-method and package-name choices, with latest versions from available package managers shown in Overview.
- Prompted for a package manager or GitHub release asset when installing an app that is not currently detected; fresh installs use native package-manager commands.
- Seeded fresh configurations with Obtineo itself and added a selectable installation-method dropdown in the edit dialog.

### Fixes
- Honored manual installed-version overrides over detected package-manager versions during update readiness checks.
- Parsed Homebrew JSON v2 formula and cask metadata so available packages appear as install choices.
- Discarded cancelled or incomplete downloads and validated cached tar.gz archives before reuse.
- Preserved the running binary during self-update and migrated legacy epoch log timestamps to local time.

## 0.5.0 - 2026-12-28

### Features
- Added `U` uninstall with confirmation, package-manager or installed-file removal, and root-password support while keeping apps tracked.
- Added `?` shortcut help, a top-bar help hint, a Dash activity footer, and a per-app `[logs]` details tab.
- Added local timestamps to log entries and a `⊘` gutter marker for disabled apps.

### Fixes
- Suppressed debug logging from quiet package-manager probes.
- Removed the `[disabled]` suffix and distinguished unknown versions with light gray from disabled apps with dark gray.

## 0.4.0 - 2026-12-27

### Features
- Added package-manager detection and native upgrades for Homebrew, apt, apk, mise, asdf, pacman, dnf, nix, winget, and choco, with the detected installation method shown in Overview.
- Added resizable list and details panels, clearer `*` update markers, and update-readiness explanations when an app is current or a package manager trails the latest GitHub release.
- Separated tracked-app configuration from cached runtime metadata in `metadata.toml`, with automatic migration from combined catalogs.
- Added `-v`/`--version` output that prints the version without starting the TUI, plus the version in the dashboard header and more compact dialogs.

### Fixes
- Preserved cached versions and release notes across restarts instead of overwriting metadata with blank records.
- Made mise exact-pin updates take effect with post-update verification and reused cached manager-latest versions to speed up release checks.
- Defaulted new apps to the `--version` flag and isolated test storage from production config and metadata directories.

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
