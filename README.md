<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/zree-logo-on-dark.png">
    <img src="docs/assets/zree-logo.png" width="380" alt="Zree — zero-friction Markdown tree">
  </picture>
</p>

# Zree

**Zero-friction Markdown tree.** (*Zero* + *Tree*)

A lightweight Markdown note-taking app: **macOS + Android**, fully native UI, one shared Rust core.

- **Zero friction** — launches instantly. No bloated UI, no manual folder management.
- **Markdown at its core** — pure, portable plain text that you own.
- **Git-synced Tree** — built on Git's tree structure, so notes are versioned and synced across devices.
- **Self-organizing** — focus on writing; automatic tagging weaves your thoughts into a connected tree (future).

Tags are written `@tag` (`#` stays the heading marker). Migration from `#tag`:
`python3 scripts/migrate-tag-syntax.py /path/to/vault --dry`.

Connections are made by **tags first, standard Markdown links second**. `[[wikilink]]` syntax is not used.

**Local MCP**: `zree-mcp <vault>` (bundled in `Zree.app/Contents/MacOS/`) is an MCP server
over stdio — search, list, read notes, list tags and ask for tag suggestions from an AI
client without sending anything off the machine. `--allow-write` adds create/append/update,
rename and adding tags (nothing deletes).

Identifier: `im.sush.zree`

## Layout

```
core/          Rust: vault IO / Japanese search / tags / markdown tokenizer / git (uniffi)
macos/         SwiftUI app (NSTextView = the OS text system, so IME just works)
android/       Kotlin + Compose (skeleton; SDK not installed yet)
docs/spec.md   the contract both platforms must follow
docs/android.md  Android plan and open decisions
```

The macOS app is built with SwiftPM and ad-hoc signing — no Xcode project.
The link needs OpenSSL (a side effect of git2's `https` feature); Homebrew's
`openssl@3`/`openssl@4` is used automatically, override with `ZREE_OPENSSL_LIB`.

## macOS

```bash
./macos/scripts/sync-core.sh   # build Rust → generate Swift bindings → XCFramework
./macos/scripts/bundle.sh      # produces build/Zree.app (compiles the icon with actool)
./macos/scripts/dmg.sh         # build/Zree.dmg, with an Applications shortcut
open build/Zree.app
```

The app is ad-hoc signed, so another Mac will ask on first launch (right-click → Open, or
`xattr -dr com.apple.quarantine /Applications/Zree.app`).

The wordmark ships in two variants and follows the colour scheme
(`docs/assets/zree-logo.png` on light, `zree-logo-on-dark.png` on dark).

The app icon is an Icon Composer bundle (`macos/Resources/Zree.icon`), compiled at bundle
time; the Android icon is generated from the same source. The UI palette is sampled from it
too: tree `#559955` -> accent `#3C7D57`, trunk `#22323F`, background `#FAFAF6`/`#DCEBE0`.

Android shows a splash screen (Android 12+ SplashScreen API) with the tree on the paper
background; macOS has no splash by convention.

### Shortcuts

| Key | Action |
|---|---|
| ⌘N | New note (`Untitled yyMMdd-HHmm`, rename later) |
| ⇧⌘N | New window |
| ⌘W | Close window (the window has no title bar or traffic lights) |
| ⌘S | Save (also autosaves 600 ms after typing stops) |
| ⇧⌘O | Open a tree (folder) |
| ⇧⌘C | Clone a vault from Git |
| ⇧⌘U | Sync (commit → pull → push) |
| ⌘, | Settings (font family / size / line height, auto-sync interval, remote URL, PAT) |
| ⇧⌘R | Reindex (e.g. after pulling) |
| ⇧⌘F | Reveal in Finder |

The list can be ordered by updated time or title (both platforms remember the choice).
The editor renders Markdown in place (headings larger and bold, inline styling, `---` as a
rule) and typing `#` offers tag candidates; Return continues list items, checkboxes and
quotes. The rules live in the core, so Android behaves identically.

## Git sync

- Trees are just folders; a tree **is** the repository (`.git` lives next to the notes).
- Sync = commit all changes → pull → push. Each step is skipped when it would be a no-op:
  no commit without changes, and **no push unless the branch is ahead of the remote**.
- Pull fast-forwards when possible; otherwise it merges. On conflicts it stops without pushing and hands the file list to the UI.
- Conflicts are resolved per file as `mine / theirs / both`, then finalised with a merge commit.
- Auth: HTTPS + PAT (stored in the macOS Keychain). ssh-agent is not compiled in yet.
- Pulling on launch only happens when the worktree is clean, nothing is merging and the branch is actually behind.
- **Auto-sync is on by default** (every 5 minutes: commit → pull → push). It only commits when files changed, pauses while conflicts are open, stops after 3 consecutive failures, and runs once more on quit. Configurable at ⌘, (1/5/10/15 min or off).

## Performance (real vault: 365 notes / 443 KB)

| Operation | Time |
|---|---|
| Vault scan | 60 ms |
| Index build | 41 ms |
| One search | 200–300 µs |

## Status

- [x] Core: vault IO / search / tags / markdown
- [x] uniffi bindings (Swift; Kotlin can be generated)
- [x] macOS: list, search, tag filtering, editor with in-place Markdown rendering, autosave
- [x] Standard Markdown links that navigate between notes
- [x] Git sync (commit/pull/push, fast-forward, merge) with a conflict UI
- [x] Clone onboarding, Keychain-backed PAT, pull on launch
- [x] Android: clone/setup, tree switching, list, search, tags, editor with autosave and IME,
      in-place Markdown rendering, auto-sync, conflict UI, SAF import/export

## Disk

Build artefacts are the bulk of it, and they are all reproducible:

```bash
./scripts/disk.sh            # report: repo, target, .build, gradle, Android SDK
./scripts/disk.sh clean      # drop everything that can be rebuilt
./scripts/disk.sh clean-all  # also drop download caches (slow to refill)
```

The workspace keeps them small on purpose:

- `debug = 0` and `incremental = false` for dev/test — DWARF in the C deps (libgit2,
  OpenSSL) and incremental data were most of the size
- `strip = "debuginfo"` for release, plus `strip -x` on the static library before it is
  packaged (39 MB → 22 MB; local symbols are not needed to link)
- the XCFramework is regenerated by `sync-core.sh` and is not committed

## Tests

```bash
cargo test -p zree-core
cargo run --release --example probe -- /path/to/vault
```
