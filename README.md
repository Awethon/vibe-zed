# vibez aka vibe-zed

_Pronounced "vibezzzzzzzzzzz"._

A fork of [Zed](https://github.com/zed-industries/zed) heavily inspired by IntelliJ IDEA, with built-in Scala support.

![The vibez editor with a Scala project](docs/vibez/editor.png)

vibez keeps Zed's settings and data folders, so it shares your settings with Zed. The fork follows upstream Zed where it can.

## What is removed

- AI: the agent panel, inline assistant, edit predictions and their settings.
- Collaboration: calls, channels and shared projects.
- Accounts and the Zed cloud client, so there is no sign-in.
- Telemetry upload and crash reporting.
- Auto-update.
- The terms of service prompt, the CLA check and Sentry uploads.
- Settings that nothing reads anymore.

## What is improved or changed

### Defaults like IntelliJ IDEA

- Darcula theme, the JetBrains keymap and the JetBrains Mono font.
- Autosave one second after the last edit.
- The Project Panel is docked on the left.
- Popups use IntelliJ's darker background.

### Built-in Scala support

vibez downloads and runs Metals 2 itself, so you don't need the Scala extension. You need Java 17 or newer.

- Metals status (build server, compilation, sync) in the status bar.
- Run and debug lenses start debug sessions.
- Go to super method.
- Colors like IntelliJ: context bounds look like type parameters and `Int`, `Boolean`, `Unit` and the other primitive types look like keywords.
- The symbol under the cursor is highlighted everywhere in the file, including method names.
- Go to definition puts the cursor at the start of the name instead of selecting it.
- Go-to results with several targets open in a picker popup.
- HOCON is a built-in language.

### Implements and overrides icons in the gutter

Traits, classes and methods show IntelliJ's icons for "has implementations" and "overrides". Click an icon to jump to the only target, or to choose one of several in a popup anchored at the icon. The popup shows each target's package, sbt module and whether it is in main or test sources.

![The implementations popup in the gutter](docs/vibez/implementations.png)

### Search Everywhere

Press `Shift Shift` for all results, `Cmd+O` for classes, `Cmd+Shift+O` for files, `Cmd+Alt+O` for symbols and `Cmd+Shift+A` for actions. Badges tell a trait, class and object apart, so a class and its companion object are easy to pick. The icon in the top right corner shows or hides a preview of the selected result.

![Search Everywhere with the preview open](docs/vibez/search-everywhere.png)

### Find in Files

`Cmd+Shift+F` opens a popup instead of a tab. Search in the whole project, a module, a folder or a named scope, filter by file mask, and match case or use a regex. The preview below the results shows the selected match. `Cmd+Enter` moves the search to a tab.

![The Find in Files popup](docs/vibez/find-in-files.png)

### Branches popup

Click the branch name in the title bar or press `Cmd+~`. The popup lists recent, local and remote branches and tags, with Update Project, Commit, Push, New Branch and Checkout Tag or Revision at the top. Each branch has a submenu to check it out, create a branch from it, compare, rebase or merge it with the current branch, update, push, rename or delete it. Worktrees work as in Zed.

![The branches popup](docs/vibez/branches.png)

### Project Panel

- sbt modules and source roots are marked, with the module name shown next to its folder.
- Scala and Java files show a class, trait or object icon and no `.scala` or `.java` extension.
- New files stay green in git colors and folders are not colored.

### Compact editor

- No breadcrumbs toolbar above the editor. Editor controls moved to the status bar.
- Breakpoints, bookmarks and run markers are drawn over the line numbers instead of in their own column.
- A thin line divides the gutter from the code, and the outermost indent guide is hidden.
- Inline git blame is off by default, and blame is shown compactly like in IntelliJ.
- Pressing in the gutter no longer selects lines.

## Install on macOS

Build the release app and copy it to `/Applications/vibez.app`:

```sh
script/bundle-mac -i
```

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
