# Overlook for Mac

[Overlook](https://overlook.sh) lets your AI assistants search and read your iMessage history. This is the Mac app. It indexes your messages on your Mac and answers questions from the Overlook server, within the limits you set.

The app needs Full Disk Access, which is a lot to ask for. Its source is public so that you can read exactly what it does with that access.

## What it reads and what leaves your Mac

- It reads your Messages and Contacts databases, read-only, and keeps a searchable copy on your Mac.
- When your AI asks something, the matching messages go from your Mac through the Overlook server to your AI. You can pause this, limit it to people you added, or hide chats.
- For people you add, facts such as message counts and dates are sent to the server.
- Messages are uploaded for storage only if you turn on the cloud copy, which is off by default.

[docs/data-flow.md](docs/data-flow.md) lists every file, network destination and request, with links into the code. The server is closed source.

## Requirements

An Apple silicon Mac. The minimum macOS version in `src-tauri/tauri.conf.json` is 10.15, which every Apple silicon Mac meets. Release builds also contain an Intel version, but it is untested.

## Install

Download `Overlook.dmg` from the [latest release](https://github.com/Tundra/overlook-desktop/releases/latest) or [overlook.sh](https://overlook.sh). Both give you the same file.

Open the file and drag Overlook to Applications. Then open the app. It guides you to allow Full Disk Access. Overlook updates itself.

To remove it, choose "Uninstall Overlook…" in Settings. It asks whether to delete your message database and the search model as well. Dragging the app to the Trash leaves both on your Mac.

## Build from source

You need [Bun](https://bun.sh), [Rust](https://rustup.rs), CMake and the Xcode Command Line Tools. The first build compiles llama.cpp and takes several minutes.

```sh
bun install
BETTER_AUTH_URL=https://overlook.sh bun run app:build --bundles app \
  --config '{"bundle":{"createUpdaterArtifacts":false}}'
```

The app is written to `src-tauri/target/release/bundle/macos/Overlook.app`.

- `BETTER_AUTH_URL` sets the server. Without it the app uses `http://localhost:3002`.
- The `--config` override skips the update archive, which needs a signing key.
- The result is not signed with a Developer ID, so macOS may ask for Full Disk Access again after each rebuild. It has the same bundle identifier as the released app and shares its data folder.

## How releases are built

This repository builds its own releases. The steps are in [`.github/workflows/ci.yml`](.github/workflows/ci.yml), and each run is public under Actions.

1. A new version arrives on `main`.
2. GitHub's machines run the checks and build the app. They sign it, and Apple notarizes it.
3. If everything passes, the workflow publishes the release and tags the source it was built from.

Each release also gets an attestation. This is GitHub's signed record of which source and workflow made the file. Releases from 0.27.4 on have one. To check your download, use the [GitHub CLI](https://cli.github.com):

```sh
gh attestation verify Overlook.dmg --repo Tundra/overlook-desktop
```

Builds are not reproducible: if you build the app yourself, your file will differ from ours.

This repository is a mirror of a folder in a private monorepo, updated on every merge that changes the app.

## Development

```sh
bun install
bun run app              # run the app with live reload

bun run lint             # Biome
bun run typecheck
bun run test             # the setup commands, run through bash
bun run rust:test        # needs no permissions and no real messages
bun run rust:fmt
bun run rust:lint        # clippy, warnings denied
bun run rust:deny        # licenses and advisories; needs cargo-deny
```

React is in `src/`, Rust in `src-tauri/`. CI runs the checks on Linux. The tests build a synthetic `chat.db` in code, so they contain no personal data.

### Full Disk Access in development

macOS never prompts for Full Disk Access, so the app detects the state, opens System Settings and shows a card with the app to drag into the list (`access_guide/`). A dev build has no app to drag, so it shows no card.

With `bun run app`, macOS credits file access to your **terminal**, not to the app. Granting access to the development binary does nothing. There are two ways to work:

**Use a copy of the database (recommended).** The grant to your terminal survives rebuilds.

1. In System Settings → Privacy & Security → Full Disk Access, turn on your terminal.
2. Quit the terminal completely and reopen it.
3. Copy the database and point the app at it. An absolute path avoids surprises about the working directory.

```sh
mkdir -p fixtures
cp ~/Library/Messages/chat.db* fixtures/
CHAT_DB_PATH="$PWD/fixtures/chat.db" bun run app
```

Copy all the `chat.db*` files. The database runs in WAL mode, and `chat.db` alone is missing recent messages. `fixtures/` is git-ignored because it holds real messages. Never commit it. A database outside `~/Library/Messages` skips the permission screen.

The dev server will not serve `fixtures/` or any database file (`vite.config.ts`), so a web page or another app cannot fetch your messages through it. The copy is still a normal file that any program you run can read. Delete it when you no longer need it, and turn off Full Disk Access for your terminal once you have the copy.

**Use a packaged app.** This is the only way to test the real permission flow. Build the app as above, then add `Overlook.app` under Full Disk Access and open it from Finder. A new grant usually needs a restart of the app.

The "Restart app" button is hidden under `bun run app`, because restarting would leave the window without its dev server. Quit and run the command again.

### State files

The app keeps its data in `~/Library/Application Support/Overlook/`. Development builds use separate files (`state.dev.json`, `overlook.dev.db`, `ai-activity.dev.json`), so they can run next to an installed copy. Only the downloaded search model is shared.

### Content security policy

`tauri.conf.json` limits what the window may load. Under `bun run app` the window loads from Vite, which does not apply it, so check a packaged build after changing it. The hash in `style-src` is the one style element React Aria inserts (`react-aria-pressable-style`); a React Aria update that changes that style needs a new hash.

### Reading `chat.db`

- `message.text` is often NULL. The text is then in `attributedBody`, decoded in `chatdb/typedstream.rs`.
- `message.date` mixes seconds and nanoseconds in one table. Order by `SQL_NORMALIZED_DATE` from `chatdb/time.rs`, never by the raw column.
- Without Full Disk Access, `Path::exists()` reports a protected file as missing. `permissions.rs` and `chatdb/mod.rs` look at the error kind instead.

### Where things are

| Path | What |
| --- | --- |
| `src/routes/`, `src/components/` | The window |
| `src/lib/api.ts`, `src/lib/bridge.ts` | Every call from the window into Rust |
| `src-tauri/src/lib.rs` | Tauri commands and startup |
| `src-tauri/src/chatdb/`, `addressbook.rs` | Reading Messages and Contacts |
| `src-tauri/src/store/` | The local searchable copy |
| `src-tauri/src/embed/` | The search model and indexer |
| `src-tauri/src/link/` | The connection the server asks questions over |
| `src-tauri/src/rules.rs` | Which chats are added, hidden or uploaded |
| `src-tauri/src/sync/`, `people/`, `feeds.rs` | Sign-in, adding people, chat facts, cloud copy |
| `src-tauri/tests/` | Integration tests |

## Bugs and security

Report bugs in this repository's issues; see [CONTRIBUTING.md](CONTRIBUTING.md). For anything else, write to support@overlook.sh.

Report security problems privately to security@overlook.sh; see [SECURITY.md](SECURITY.md).

## License

Copyright (C) 2026 Tundra Inc.

Licensed under the GNU General Public License, version 3 only. See [LICENSE](LICENSE). If you share this app or a version of it, you must keep the credit "Based on Overlook by Tundra Inc." in the source and in the app's legal notice; [NOTICE](NOTICE) has the exact terms. The license covers the code, not the Overlook name, logo or icons; see [TRADEMARK.md](TRADEMARK.md). Code adapted from other projects keeps its own notice in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
