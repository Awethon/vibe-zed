# vibe-zed

vibe-zed is an opinionated fork of [Zed](https://github.com/zed-industries/zed). The app it builds is called **vibez**.

It removes AI features, telemetry, collaboration, auto-update and the terms of service, and aims to give Scala developers an IntelliJ IDEA experience:

- Built-in Scala support through Metals 2: status bar, run and debug lenses, go to super method, and IntelliJ-style semantic colors.
- Implements and overrides icons in the gutter, with an implementations popup.
- Search Everywhere (Shift+Shift), Find in Files (Cmd+Shift+F) and an IntelliJ-style branches popup.
- A project panel with sbt modules, source roots and class, trait and object icons.
- Darcula colors, the JetBrains keymap, JetBrains Mono, autosave and a compact editor layout.

vibez keeps Zed's settings and data folders, so it shares settings with Zed, and the fork follows upstream Zed where it can.

### Building

- [Building for macOS](./docs/src/development/macos.md)
- [Building for Linux](./docs/src/development/linux.md)
- [Building for Windows](./docs/src/development/windows.md)

### Licensing

Zed source code is licensed primarily under GPL-3.0-or-later, with Apache-2.0 components where marked.

License information for third party dependencies must be correctly provided for CI to pass.

We use [`cargo-about`](https://github.com/EmbarkStudios/cargo-about) to automatically comply with open source licenses. If CI is failing, check the following:

- Is it showing a `no license specified` error for a crate you've created? If so, add `publish = false` under `[package]` in your crate's Cargo.toml.
- Is the error `failed to satisfy license requirements` for a dependency? If so, first determine what license the project has and whether this system is sufficient to comply with this license's requirements. If you're unsure, ask a lawyer. Once you've verified that this system is acceptable add the license's SPDX identifier to the `accepted` array in `script/licenses/zed-licenses.toml`.
- Is `cargo-about` unable to find the license for a dependency? If so, add a clarification field at the end of `script/licenses/zed-licenses.toml`, as specified in the [cargo-about book](https://embarkstudios.github.io/cargo-about/cli/generate/config.html#crate-configuration).

## Sponsorship

Zed is developed by **Zed Industries, Inc.**, a for-profit company.

If you’d like to financially support the project, you can do so via GitHub Sponsors.
Sponsorships go directly to Zed Industries and are used as general company revenue.
There are no perks or entitlements associated with sponsorship.
