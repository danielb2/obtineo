# Obtineo

Obtineo is an independent, cross-platform terminal application manager inspired
by Obtainium and Updainium. It does not connect to or modify either project.

## Features

- Add any GitHub repository by pasting its URL.
- Automatic release checks on add/edit and for missing data at startup.
- Overview includes the repository About description and latest release date;
  release notes render as Markdown in a dedicated details tab.
- Automatic installed-version detection and manual overrides in the edit dialog.
- macOS app-bundle detection using the same plist-based approach as Updainium.
- Edit, delete, disable, and re-enable applications.
- Updates sort first and are marked with `*` plus status colors; apps sort
  alphabetically, with disabled apps last. Version columns align to the window edge.
- Update and uninstall progress indication, a Console activity footer, and persistent
  top-level and per-app logs with explicit confirmation.
- A local TOML catalog and keyboard-driven Ratatui dialogs.

## Run

```sh
cargo run
```

Print the version without launching the TUI:

```sh
obtineo --version
# or
obtineo -v
```

## Controls

Press `?` at any time for the shortcut list. The top bar also shows `| ? for help`.

- `[q]uit` or `Ctrl+D`: quit from any screen
- `[a]dd`: open the add-application dialog
- `[e]dit`: edit URL, executable, version flag, installed-version override, installation method, and package-name override separately
- `[U]ninstall`: uninstall the selected software after confirmation (keeps it tracked)
- `[u]pdate`: update after confirmation
- `[x] delete` or Delete: delete the app from Obtineo after confirmation
- `[s]ettings`: choose the active app profile and edit the GitHub token
- `[l]og`: open the top-level Obtineo activity log
- `c`: check the selected application
- `C` (or `r`): check all enabled applications
- `d`: disable or enable the selected application
- `n` in Settings: create a profile with an empty app list
- `r` in Settings: rename the active profile
- `x` in Settings: delete the active profile after confirmation (one profile must remain)
- `j` / `k` or arrow keys in Settings: move focus between Profile and GitHub token
- `Enter` in Settings: open the focused item; Profile opens the profile selector and GitHub token opens its editor
- `Esc` in Settings: remove focus; press it again with nothing focused to close Settings
- `j` / `k` or arrow keys: move between applications
- `J` / `K`: scroll the details/right pane
- `Tab`: switch between Overview, Release notes, and Logs in the details pane
- `Esc`: cancel the active download, installation, or uninstallation
- Mouse: click apps, detail tabs, and edit fields; scroll the list, details, or log viewer
- `[` / `]` or Page Up / Page Down: scroll the details pane or log viewer

The **Console** footer shows the current status and progress plus the most recent
lines from the top-level log. The `[logs]` details tab shows only install and
uninstall log lines for the selected application.

## Adding an application

Paste a GitHub URL and press Enter:

```text
https://github.com/fish-shell/fish-shell
```

Optional explicit settings are also accepted:

```text
github <github-url> [executable] [version-flag]
```

Known conventions are inferred from the repository URL. Fish uses `fish
--version`, and Tmux uses `tmux -V`. Other repositories default to the
repository name as the executable and `--version` as the version flag. Press `e` to
override these settings later.

The edit dialog has separate repository URL, executable, version-flag,
installed-version override, installation-method, and package-name override
fields. Leave the version override empty to use the automatically detected
version again. Choose `auto`, `GitHub release asset`, or a package manager on
PATH for both installation and updates. The package-name override applies only
to the selected manager (for example, `fish-shell` can use Homebrew package
`fish`). The dashboard shows one effective **Installed** value.

## Installed-version detection

On macOS, Obtineo follows Updainium’s approach: it scans installed app bundles
in `/Applications`, `/System/Applications`, `/System/Applications/Utilities`,
and `~/Applications`. It matches normalized repository, executable, bundle
name, display name, and bundle identifier values, then reads
`CFBundleShortVersionString` or `CFBundleVersion` from `Contents/Info.plist`.
Release asset types such as DMG, PKG, and app ZIP files inform this detection.

Obtineo also detects installations through Homebrew, apt, apk, mise, asdf,
pacman, dnf, nix, winget, and choco, using executable and repository names as
package-name candidates. When a manager installation is found, updates use that
manager’s native upgrade command. Otherwise, Obtineo downloads the selected
GitHub release asset. The detected or explicitly selected method is shown as
`installation` in Overview, together with the latest version reported by every
supported manager present on `PATH`; missing managers are skipped silently.
Overview also shows the detected installation path when Obtineo can resolve it.

## Update behavior

Obtineo uses GitHub’s API. It tries the latest release first, then tags, then
commits, so repositories without release assets can still be tracked. Release
assets are scored using the current OS and CPU architecture.

The dashboard header shows the active profile. Press `s` to open Settings. The
Settings list starts with Profile focused; use `j` / `k` or arrow keys to move
the highlight and Enter to select an item. Profile opens the profile dropdown,
where Up/Down or `j` / `k` change the selection and Enter activates it. Press
`n` while Profile is focused to create an empty profile, `r` to rename it, or `x`
to delete it after confirmation (at least one profile must remain). Select the
GitHub token item to edit it; Escape leaves the editor with its item focused,
Escape again removes that focus, and a third Escape closes Settings. The default profile name and new
profile-name suggestion come from `uname -s` (with a platform-name fallback);
the suggested name is made unique when needed. Add, edit, disable, and delete
apps as usual to change the selected profile's app list. Profiles keep their app
settings independent. The token is saved as
`github_token` in `config.toml`; enter an empty value and press Enter to clear
it. Saved tokens take precedence over `GITHUB_TOKEN` and `GH_TOKEN`. If no
saved or environment token exists, Obtineo uses `gh auth token` when GitHub CLI
is installed and authenticated. This avoids the unauthenticated 60-request
hourly limit; without any token, requests remain unauthenticated. Press `r`
after saving to refresh all enabled applications.

After confirmation, Obtineo displays staged download, extraction, and installation
progress and installs the asset instead of merely opening it. When no installation
is detected and a package manager reports the package as available, Obtineo asks
whether to use that manager or a GitHub release asset. Fresh package-manager
installs use native install commands; upgrades use native upgrade commands.
Root-required package managers and installers open a centered, masked password
modal and authenticate with `sudo -S`. Existing downloads
are reused from the cache instead of being downloaded again. Supported handlers
include macOS DMG/PKG/app
archives, Windows MSI/EXE installers, Linux DEB/RPM/AppImage packages, and
binary archives. The result is shown in the interface and appended to the log.
Before updating, Obtineo explains when an app is already current or when a
package manager is behind the latest GitHub release.

## Uninstall behavior

Press `U` to uninstall the selected application from your system. Obtineo uses
the detected package manager's native uninstall command, or removes installed
application bundles/binaries when no package manager is detected. Uninstalling
keeps the app in Obtineo's catalog so you can reinstall or update it later; use
`x` to stop tracking it. Root-required uninstalls prompt for the administrator
password. Install, uninstall, and check events are appended to the top-level
log, while install and uninstall details for a specific app are written to its
per-app log and shown in the `[logs]` details tab.

## XDG storage

On non-Windows platforms, Obtineo follows XDG base-directory conventions:

```text
Config:    ~/.config/obtineo/config.toml (tracked-app registry and settings)
Metadata:  ~/.local/share/obtineo/metadata.toml (releaseNotes and runtime data)
Downloads: ~/.local/share/obtineo/downloads
Logs:      ~/.local/share/obtineo/logs/obtineo.log (top-level activity)
           ~/.local/share/obtineo/logs/<app>/install.log (per-app installs/uninstalls)
```

`XDG_CONFIG_HOME` and `XDG_DATA_HOME` override the respective base directories.
`OBTINEO_CONFIG_DIR` and `OBTINEO_DATA_DIR` provide explicit overrides, which
are also useful for testing. A completely fresh installation seeds `config.toml`
and `metadata.toml` with Obtineo itself; existing catalogs are left unchanged.
Existing `catalog.json` files and combined `config.toml` catalogs are migrated
automatically. Legacy epoch-prefixed log timestamps are migrated to local time.

## CI and releases

GitHub Actions builds Obtineo for macOS, Linux, and musl/Alpine targets. Pushing a
`v*` tag builds the release binaries and publishes them with SHA-256 checksums
and curated notes from `CHANGELOG.md`.

Use the OpenCode `/release` command to bump the version, update the changelog,
commit, create an annotated tag, and push both to `origin`.

## Development

```sh
cargo fmt --check
cargo clippy -- -D warnings
cargo test
```
