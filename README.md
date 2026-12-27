# Brasa

[Español](README.es.md)

A lightweight macOS terminal written in Rust, with tabs, split panes,
suggestions as you type, and an AI assistant that proposes commands but never
runs them. *Brasa* is Spanish for “ember”.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/oscuro.png">
  <img src="docs/claro.png" alt="Brasa window: every command is a block, the failed one is highlighted in red, and typing cd shows a list of folders">
</picture>

- **Light.** Draws straight to Metal. A fresh window uses about 47 MB of memory
  on an M3 Mac, and no CPU when idle.
- **Blocks.** Every command is grouped with its output, how long it took and
  whether it failed.
- **Suggestions.** Completes commands from your history and lists folders after
  `cd`, including ones you visited before.
- **Tabs, split panes and search**, in light and dark themes.
- **Optional assistant** powered by Claude Code: it proposes a command or
  explains an error.

This is a personal project in its early days, tested only on one Apple Silicon
Mac. The interface, the code comments and the settings file are in Spanish.

## Build and install

There is no prebuilt download. You need macOS 12 or later,
[Rust](https://rustup.rs) 1.88 or later, and the Xcode command line tools
(`xcode-select --install`).

```sh
git clone https://github.com/SirEduardOo/brasa.git
cd brasa
./empaquetar.sh              # builds dist/Brasa.app
./empaquetar.sh --instalar   # also copies it to ~/Applications
cargo test                   # tests
```

## Shortcuts

| Shortcut | Action |
|---|---|
| →, ⌘→ or ⌃E | Accept the gray suggestion (⌥→ for one word) |
| Tab | Complete a folder or file; zsh completes everything else |
| ↑↓, ↵ and esc | Pick from the folder list, insert, close it |
| ⌘I | Ask the assistant for a command |
| ⌘E | Explain the selection, the selected block or the last error |
| ⌘↑ / ⌘↓ | Previous / next command (⌘C copies its output, esc deselects) |
| ⌘F | Search the screen and scrollback |
| ⌘T / ⌘W | New tab / close pane |
| ⌘D / ⇧⌘D | Split right / down |
| ⌥⌘ + arrows | Move between panes |
| ⌃⌘ + arrows | Resize the pane |
| ⌘1…9, ⌃Tab, ⇧⌘←/→ | Switch tabs |
| ⌘K | Clear the screen and scrollback |
| ⌘+ / ⌘- / ⌘0 | Text size |
| ⌘, | Open the settings file |
| ⌘ + click | Open a link |
| ⇧ + drag | Select text when the program uses the mouse |

## Settings

Press ⌘, to create and open `~/.config/brasa/config.toml`. Changes apply when you
go back to the window. Every option is listed in `config.default.toml`.

## Shell integration

Blocks and suggestions work in zsh. Brasa loads `assets/zshenv.zsh` from
`~/Library/Application Support/Brasa` and never edits your own files. Suggestions
also work with a custom prompt; blocks need Brasa's prompt, which is only used if
you still have the macOS default one. Neither works inside `ssh`.

## Privacy

Brasa itself has no telemetry and makes no network requests. Visited folders are
stored in `~/Library/Application Support/Brasa/carpetas`, and suggestions read
your zsh history; both stay on your Mac.

The assistant is the exception, and only when you use it. It runs the `claude`
program with your own account, without tools or file access, and sends:

- **⌘I**: your request and the path of the current folder.
- **⌘E** and **Explicar error**: the selection, or a command with its output and
  exit code, or the visible text; 12,000 characters at most. Check that there are
  no passwords or keys in it first.

Suggested commands are inserted without pressing Return.

## Known gaps

- Arabic and Hebrew are drawn left to right, with unjoined letters.
- Flag emoji show as two letters, and skin tones as a separate square.

## Credits

Terminal emulation comes from
[`alacritty_terminal`](https://github.com/alacritty/alacritty), Alacritty's
engine. Blocks and suggestions are inspired by [Warp](https://www.warp.dev).
Built with the help of [Claude Code](https://claude.com/claude-code).

## License

[MIT](LICENSE).
