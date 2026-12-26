# Obtineo

Obtineo is an independent, cross-platform terminal application manager inspired
by Obtainium and Updainium. It does not connect to or modify either project.

## Features

- Add any GitHub repository by pasting its URL.
- Automatic CLI executable/version-flag inference, with manual overrides.
- Automatic installed-version detection and manual version overrides.
- Edit, delete, disable, and re-enable applications.
- GitHub release, tag, and commit checks, automatically run on add/edit and
  for missing release data at startup.
- A local TOML catalog and keyboard-driven Ratatui dialogs.
- Explicit confirmation before updates and deletion.

## Run

```sh
cargo run
```

## Controls

- `q`: quit
- `j` / `k` or arrow keys: move between applications
- `a`: open the add-application dialog
- `e`: edit the selected application
- `d`: disable or enable the selected application
- `x` or Delete: delete the selected application after confirmation
- `c`: check the selected application
- `r`: check all enabled applications
- `u`: update the selected application after confirmation
- `v`: edit the installed-version override

## Adding an application

Paste a GitHub URL and press Enter:

```text
https://github.com/fish-shell/fish-shell
```

Optional explicit settings are also accepted:

```text
github <github-url> [executable] [version-flag]
```

For example:

```text
github https://github.com/fish-shell/fish-shell fish --version
github https://github.com/tmux/tmux tmux -V
```

Known conventions are inferred from the repository URL. Fish uses `fish
--version`, and Tmux uses `tmux -V`. Other repositories default to the
repository name as the executable and `-v` as the version flag. Press `e` to
override these settings later.

The installed-version dialog accepts a manual override. Leave it empty to use
the automatically detected version again. The dashboard shows one effective
**Installed** value; automatic detection and manual overrides remain separate
internally so either can be changed without losing the other.

## Update behavior

Obtineo uses GitHub's API. It tries the latest release first, then tags, then
commits, so repositories without release assets can still be tracked. Release
assets are scored using the current OS and CPU architecture. The selected asset
is downloaded and opened with the platform opener after confirmation. Review
the installer before running it.

When an executable is configured, Obtineo runs it with the configured version
flag and extracts the version from its output.

## XDG storage

On non-Windows platforms, Obtineo follows the XDG base-directory conventions:

```text
Config:    ~/.config/obtineo/config.toml
Downloads: ~/.local/share/obtineo/downloads
```

`XDG_CONFIG_HOME` and `XDG_DATA_HOME` override the respective base directories.
`OBTINEO_CONFIG_DIR` and `OBTINEO_DATA_DIR` provide explicit overrides, which
are also useful for testing. Existing `catalog.json` files are migrated to
`config.toml` automatically.

## Development

```sh
cargo fmt --check
cargo clippy -- -D warnings
cargo test
```
