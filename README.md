# rustyRemote

[![Listed on Rustyard](https://rustyard.store/badge.svg)](https://rustyard.store/apps/rustyremote/)

English | [Português](README.pt-BR.md)

Remote connection manager for Windows in the style of mRemoteNG, written in Rust + egui. The app's interface is in English or Portuguese: it follows Windows, and you can change it under **⋮ → About rustyRemote**.

- **RDP embedded in tabs** (the Windows ActiveX control), reconnecting at the window's size when it is maximized.
- **SSH** in a terminal tab, with saved passwords, plus an **SFTP** file window (upload, download, permissions, built-in editor with Ctrl+F).
- **VNC** in a tab (Ctrl+Alt+Del, shared clipboard) and **web pages** (HTTP/HTTPS) in a tab.
- **Ctrl+K** search to find and open any connection; Quick connect for RDP, SSH, VNC and HTTP.
- Folder credentials that connections can inherit, and **Recently deleted** (restore within 30 days).
- RDP options per connection: clipboard, drives, printers, key combinations, console session, sound, picture quality.
- Folders, favorites, recent connections, search, quick connect, and online status for each host.
- Passwords stay in the **Windows Credential Manager**, never in a file.
- Export and import connections as an encrypted `.rrmg` file (Argon2id + AES-256-GCM).
- Dracula theme and light theme.
- Automatic updates from this repository's Releases.

## Install

Download `rustyRemote-win-Setup.exe` from the [latest release](../../releases/latest) and run it. The app installs to `%LocalAppData%\rustyRemote`, creates a shortcut and keeps itself up to date.

Connections are stored in `%APPDATA%\rustyRemote\connections.json`.

## Build

```
cargo build --release
```

The executable is written to `target\release\rustyRemote.exe`.

## Publish a version

Requires [vpk](https://docs.velopack.io) (`dotnet tool install -g vpk`).

1. Bump `version` in `Cargo.toml`.
2. `cargo build --release`
3. Copy `target\release\rustyRemote.exe` to an empty folder, for example `pub`.
4. `vpk pack -u rustyRemote -v X.Y.Z -p pub -e rustyRemote.exe --packTitle rustyRemote`
5. `vpk upload github --repoUrl https://github.com/norbertojr/rustyRemote --token <token> --publish --releaseName vX.Y.Z --tag vX.Y.Z`

Installed apps download the new version when they start or at the hourly check, then show a notice to restart.

## License

[MIT](LICENSE)
