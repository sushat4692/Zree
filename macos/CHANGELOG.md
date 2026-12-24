# Changelog — Zree for macOS

Versions are independent from Android; both apps embed the same Rust core.

## 0.2.3 (2026-12-24)

### Features

- MCP: `rename_note` changes a note's title (its file name) and refuses to overwrite another note.

## 0.2.2 (2026-12-24)

### Features

#### Local MCP server over stdio (`zree-mcp`), bundled in Zree.app.

Search, list and read notes, outline, list tags and suggest tags; with `--allow-write`
also create, append, update notes and add tags.

## 0.2.1 (2026-11-29)

### Fixes

- The app icon uses the adjusted Icon Composer file: the tree is larger and sits further right, so the tile fills more of the dock.

## 0.2.0 (2026-11-25)

### Features

- Tags are written `@tag`. `#` is only the heading marker, so tag completion no longer
  swallows the space that starts a heading. Legacy `#tag` is not read any more; the vault was
  migrated with `scripts/migrate-tag-syntax.py`.
- Tag suggestions in the editor: chips for the tags the rules are sure about (title words,
  customer names, notes about the same customer, co-occurrence) and the rest behind "ほか ▾".
  Measured on the author's vault: 96% of tier-1 suggestions were right.
- Applying a chip is an ordinary edit — ⌘Z takes it back.

### Fixes

- `@` completion never offered anything: NSTextView's completion range did not include the
  `@`, so the core never saw a tag.
- A pull brought new files but the note list kept using the cached index, so notes added on
  another device did not appear until the app was restarted.
