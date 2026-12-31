# Data flow

What Overlook for Mac reads, what it keeps on your Mac, and what it sends.

This describes the code in this repository. Each claim names the file it comes from, so you can check it. Paths are relative to `src-tauri/src/` unless they start with another folder. The server is closed source: this document covers what the app sends to it, not what it does afterwards.

## In short

- The app reads your Messages and Contacts databases read-only and builds a searchable copy on your Mac.
- While you are signed in and AI access is not paused, the server can ask your Mac for chats and messages over a connection the app opens. **Answers contain message text, and they pass through the server.**
- For people you add, facts about their chats (not message text) are sent to the server and kept in sync.
- Message text is uploaded for storage only if you turn on the cloud copy. It is off by default.
- Nothing here is end-to-end encrypted. Traffic uses TLS, and the server can read what it receives.

## What the app reads

| What | Where | How |
| --- | --- | --- |
| Messages | `~/Library/Messages/chat.db` | Opened with `SQLITE_OPEN_READ_ONLY` and `PRAGMA query_only` (`chatdb/mod.rs`) |
| Contacts | `~/Library/Application Support/AddressBook/AddressBook-v22.abcddb`, and the same file in each folder under `Sources/` | Opened the same way. Reads names, organizations, phone numbers and email addresses (`addressbook.rs`) |
| Full Disk Access check | `chat.db`, every 3 seconds. If it looks missing, also `~/Library/Application Support/com.apple.TCC/TCC.db` | Opened to see whether macOS allows it. The contents of `TCC.db` are never read (`permissions.rs`, `lib.rs`) |
| Position of the System Settings window | The macOS window list, while the guide for turning on Full Disk Access is open | To put the guide next to it. Window titles and contents are not read (`access_guide/settings_window.rs`) |
| Its own login item | `~/Library/LaunchAgents/Overlook.plist` | Read, and rewritten if it points at an old copy of the app (`autostart.rs`) |

- From Messages it reads message text, dates, senders, chats, participants, and the name and type of attachments. It does not open attachment files (`chatdb/sync_queries.rs`, `chatdb/queries.rs`).
- SQLite itself may update the `chat.db-shm` coordination file, as any reader of a live database can.
- Messages are read into the index only while you are signed in (`sync/mod.rs`, `tick`).
- `CHAT_DB_PATH` makes the app read another database instead. It is meant for development.

## What it stores on your Mac

Everything is in `~/Library/Application Support/Overlook/`. Development builds use the `.dev` names (`data_dir.rs`).

| File | Contents |
| --- | --- |
| `overlook.db` (`overlook.dev.db`), plus `-wal` and `-shm` | A copy of your message text, chats, and the names and handles in Contacts, with a word index and search vectors (`src-tauri/migrations/`) |
| `state.json` (`state.dev.json`) | Server address, device token, your account name and email, a fingerprint of the last signed-in account, settings, the people you added or hid, and upload progress (`state.rs`) |
| `ai-activity.json` (`ai-activity.dev.json`) | The last 200 entries of "Recent AI access", including search queries (`activity.rs`) |
| `models/` | The search model and a file recording which app version last warmed it up (`embed/model.rs`, `embed/supervisor.rs`) |

- **These files are not encrypted by the app.** That includes the device token, which is plain text in `state.json`. They are protected by your macOS account and by FileVault if you use it.
- The folder and the files in it are readable only by your macOS account; the app tightens older files when it starts (`data_dir.rs`, `private_fs.rs`). **Other programs running under your account can still read this copy, and macOS Full Disk Access protection does not cover it.**
- **Deleted and edited messages can remain in `overlook.db`.** Edits, unsends and single deletions made after a message was indexed are not picked up (`store/ingest.rs`).
- Signing out removes the device token, account and list of added people from this Mac, and unregisters it with the server (see "HTTP requests"). It asks whether to delete `overlook.db` (with the activity log) and the model too. What you do not tick stays. Your AI, battery and login item settings and the account fingerprint stay too (`local_data.rs`; `state.rs`, `unpaired`).
- **Only the same account gets its AI settings back.** If another account signs in, they reset: AI access is not paused, no chat is hidden, and "Recent AI access" is cleared. Then the new account's own pause and hidden chats apply. The app also asks again which chats AI can see. The list of chats kept for the server (see "Chat facts for people you added") starts empty, so the server is not told which chats the last account had. The message index, the search model, and the login item and battery settings stay, because they belong to this Mac (`state.rs`, `signed_in`; `sync/pairing.rs`).
- The app recognizes your account by the fingerprint: a one-way hash (SHA-256) of the server address and your account ID. The ID itself is not saved. If the server sends no ID, no fingerprint is saved, and the next sign-in resets the settings.
- "Uninstall Overlook…", in Settings, signs out, removes the login item, moves the app to the Trash and quits. It asks the same question. Ticking both also deletes the settings file and what macOS keeps for the app in `~/Library`: `Caches`, `WebKit`, `HTTPStorages`, `Saved Application State` and `Preferences` (`uninstall.rs`). **Dragging the app to the Trash deletes none of this**, because macOS does not tell an app that it is being removed. There is no background helper that watches for it.
- `overlook.db` keeps chats in `conversation`, who is in them in `conversation_participant`, and messages in `conversation_message`. The search passages and their vectors are in `embedding_chunk`. `contact_name` holds the names from Contacts, `source_feed_item` the chat facts described below, and `source_stream` how far Messages has been read (`src-tauri/migrations/`).
- Each chat and message is stored under the identifier Messages gives it, not under its row number in `chat.db`. Only the reading position is a row number.
- An app update can change the layout of `overlook.db`. It does so in place and keeps your data. From version 0.28.0 on, the app does not open or delete a file that a newer version made. Versions up to 0.27.4 delete a file they do not recognize and build a new one from Messages (`store/migrate.rs`).
- "Back up…" writes a copy of `overlook.db` to a file you choose. **The backup is not encrypted.** It holds your messages, and no token or settings. "Restore…" checks that messages you sent are in both the file and your Messages history before it replaces `overlook.db`, so a backup from another Mac of yours with the same messages also works. The app then reads Messages again from the start and adds what the backup does not have (`store/backup.rs`).
- After you first sign in, the app adds a login item so it starts with your Mac. You can turn that off in Settings (`autostart.rs`).

## Where it connects

| Destination | When | What for |
| --- | --- | --- |
| Your Overlook server, `https://overlook.sh` in release builds | From sign-in on | Everything under "The link" and "HTTP requests" below |
| `overlook.sh/download/desktop-latest.json` | 60 seconds after launch and every 6 hours, signed in or not, and when you press "Check for updates" | The update check. It is forwarded to the newest release on `github.com/Tundra/overlook-desktop` (`updates.rs`, `tauri.conf.json`) |
| `github.com`, and the download host it redirects to (`release-assets.githubusercontent.com` in December 2026) | On every update check, and when there is an update to download | The update details and the update file (`updates.rs`, `.github/workflows/ci.yml`) |
| `huggingface.co`, and wherever it redirects the download | Once, after you sign in and there are messages to index | The search model (`embed/model.rs`) |

The server URL is set when the app is built. It must be `https://`; plain `http://` is accepted only for a server on the same Mac (`localhost`, `127.0.0.1` or `[::1]`). The address can contain only letters, digits, and `: / - . _ ~ [ ]`, because the app shows it in commands you copy into a terminal. A saved address that breaks this rule signs the Mac out when the app starts (`server.rs`, `state.rs`).

Requests to the server follow a redirect only within the same scheme, host and port, so the device token and your data are not passed on to another site (`server.rs`). The link does not follow redirects.

The window's interface is bundled with the app, and a content security policy stops it from loading anything from a website or contacting one (`tauri.conf.json`). Links open in your browser. The sign-in page opens only if it is on the server you are signing in to (`sync/pairing.rs`). "Send feedback" in the sidebar opens a form on `tally.so`, with the app version in the link (`src/components/shell/send-feedback-button.tsx`). "Add to Claude", "Add to ChatGPT" and "Add to Gemini" open `claude.ai`, `chatgpt.com` and `gemini.google.com`. The Claude link carries the address of your Overlook server; for the others the app puts that address on your clipboard (`src/components/ai-access/connect-ai-card.tsx`).

There is no analytics or crash reporting code in the app.

## The link

After sign-in the app opens a WebSocket to `/api/device/link` and sends the device token and app version in headers. The app always dials out; it does not listen on a port (`link/session.rs`).

### What the app sends on its own

- `hello`, on every connection: app and protocol version, supported methods, feed positions, and **totals for the whole Mac**: how many chats, messages, search passages and embedded passages it has.
- `changed`: the new feed position, when the feed described below has changed.

### What the server can ask

Any other method is refused. Limits are applied on the Mac, and a larger request is cut down to the maximum (`link/methods.rs`, `store/query.rs`).

| Method | Returns | At most |
| --- | --- | --- |
| `ping` | An empty reply | |
| `server.info` | An empty reply. It tells the app the minimum supported version and a hash of the people you added | |
| `directory.list` | Chats: identifiers, handles, contact names, group name and members, message count, last message time, whether you sent it, the **first 200 characters of the last message**, and its attachment names and types. Also the number of matching chats | 1,000 chats |
| `messages.range` | **Full messages** from the named chats: text, sender handle and name, time, attachment names and types | 500 messages from 50 chats |
| `grep` | **Full messages** containing the search text, and the chats they are in | 50 messages |
| `retrieve` | **Transcript passages** that match by word or by meaning, up to 2,000 characters each, and the chats they are in | 50 by word and 50 by meaning |
| `feed.changes` | Changes to the chat facts described next | 500 items |

Search queries are turned into vectors on your Mac (`embed/query.rs`).

A passage has one line per message. Line breaks in a message, sender name, or group name become spaces (`store/chunk.rs`). This stops message text from looking like a separate line written by someone else.

### Chat facts for people you added

The server keeps a list it calls `imessage.stats` up to date through `feed.changes`. It covers every chat that includes someone you added, groups too, unless you removed that chat (`feeds.rs`). It waits until this Mac knows who you added and the account's settings. Each item has the chat's identifiers and handle, contact name, group name, number of participants, message count, last message time, whether you sent the last message, and whether you hid the chat from AI.

It has no message text or preview. With the cloud copy off, group members you have not added are left out. **With it on, every member's handle and contact name is included.**

## HTTP requests

All of these go to your Overlook server. After pairing they carry the device token (`sync/api.rs`, `people/api.rs`).

### Always, once you use the feature

| Request | When | What it sends |
| --- | --- | --- |
| `POST /api/auth/device/code` | You press Sign in | A fixed client name |
| `POST /api/auth/device/token` | Every few seconds until you approve in the browser | The device code and client name |
| `POST /api/device/register` | Once you approve | **Your Mac's hostname** and the app version, with a session token that is not saved to disk and is not used again |
| `GET /api/device/me` | At sign-in, and at launch if the account is not saved | Nothing more. Returns your name, email and account ID |
| `POST /api/device/access` | At launch, on every connection, and when a setting changes | Whether the cloud copy and pause are on, and the identifiers of hidden chats that include someone you added. After you sign in, or when this Mac takes over from another one, it first sends a request without any settings and takes on the account's: its cloud copy switch, and any pause or hidden chats |
| `POST /api/device/people/add` | You add someone | That chat's identifiers, handle, contact name, chat name, participants and their names, last message time and message count |
| `POST /api/device/people/hide` | You hide or show someone you added | Their handle, and hidden or not |
| `GET /api/imessage/tracked-handles` | After either of those, or when the hash from `server.info` differs, at most once a minute | Nothing more. Returns the people you added and hid, and the chats stored or removed |
| `POST /api/device/unregister` | You sign out or uninstall from the app | Nothing more. It removes this Mac from your account. The cloud copy, if you have one, stays. It is tried once: if the Mac is offline, the server is not told |
| `GET /api/device/sources` | Not used in this version; the page that calls it is switched off (`src/lib/features.ts`) | Nothing more |

### Only while the cloud copy is on

The app checks for new messages about every 30 seconds and uploads chats that include someone you added, apart from chats you removed. A group is included once the server has a conversation for it. Everyone's messages in a group are uploaded, not only those of the people you added (`rules.rs`, `sync/mod.rs`, `sync/chunks.rs`).

| Request | What it sends |
| --- | --- |
| `POST /api/imessage/sync` | **Message text**, sender handles and names, times, attachment names and types, for past and new messages. For each chat: handles, contact names, group members, message count, last message time and a preview. Sent on every check, even with nothing new, with the app version and the position reached in `chat.db` |
| `POST /api/imessage/chunks/manifest` | The keys of each chat's search passages, and whether each has a vector |
| `POST /api/imessage/chunks/upload` | The passages the server asks for: **transcript text**, its vector, time span, and first and last message identifiers |

Attachment files are never uploaded. Turning the cloud copy off stops uploads and tells the server through `/api/device/access`, which the app retries until it is accepted (`sync/access.rs`). Deleting the stored copy is the server's job. You can also delete it on the website; the server's answers then turn the switch off here.

## Controls enforced on your Mac

- **Pause AI access** closes the link and keeps it closed until you resume, so nothing can be asked. It does not stop cloud copy uploads. The server is told about the pause so that it can stop AI reading the stored copy (`link/mod.rs`, `sync/access.rs`).
- **Which chats AI can see**: all chats, or only people you added and the groups they are in. The app asks you to choose right after sign-in on a new install, or when a different account signs in. Until you choose, the narrower option applies (`state.rs`, `effective_ai_visibility`). Applied to `directory.list`, `messages.range`, `grep` and `retrieve` before the query runs (`rules.rs`, `link/access.rs`).
- **Hide from AI** removes a chat, or every chat a hidden person is in, from those same four methods. Hidden chats still appear in the chat facts, marked as hidden, and are still uploaded if the cloud copy includes them.
- **Rate limit**: an allowance of 60 requests that refills at 60 a minute, so up to about 120 can pass in the first minute and 60 in each one after. `feed.changes` has its own allowance of 120, refilled at 120 a minute. `ping` and `server.info`, which return nothing from your messages, are not limited. The allowance starts full each time the app starts (`link/limit.rs`, `link/methods.rs`).
- **Recent AI access** records every answered `directory.list`, `messages.range`, `grep` and `retrieve`: the time, method, query and number of results. It also records when the server's list of added people changes. It does not record refused requests or `feed.changes`. The log stays on your Mac (`activity.rs`).

### What these controls cannot do

- The Mac cannot tell who is behind a request. Your AI assistant and the Overlook web app use the same methods, so the controls and the log cover both.
- **These lists come from the server:** the people you added, the added people you hid, the groups the server keeps a conversation for, and the chats you removed from the cloud copy. If the server changed them, it could widen "only people you added", the chat facts, and the cloud copy if it is on. It could also show a hidden person's chats to AI again, or upload a removed chat again. Changes to added people show up in Recent AI access as counts. Changes to the other lists do not. Your Mac keeps Pause, the visibility setting, whether the cloud copy is on, and chats hidden one by one. When this Mac takes over an account, the server's reply can turn the cloud copy on, as it was for the account.
- Once an answer leaves your Mac, this app no longer controls it.

## The search model

The app downloads EmbeddingGemma 2 (about 310 MB) from a fixed revision on Hugging Face. The URL, size and SHA-256 are constants in `embed/model.rs`. The SHA-256 is checked after the download and again each time the model is loaded; a file that does not match is deleted and not used. The request contains no account or message data, but Hugging Face sees your IP address, as any website would.

The model runs in a separate process on your Mac. That process is this same app started in another mode. It accepts no file paths, works only on files in the app's own folder, and stops if they are missing, invalid or links to somewhere else (`embed/child.rs`). Message text is not sent to an embedding service.

## Updates

Release builds check for updates and **install them automatically**. If the window is hidden the app then restarts itself; if it is open, it asks you to restart. "Check for updates" asks before it installs anything (`updates.rs`, `relaunch.rs`).

The updater accepts a download only if its signature matches the public key in `tauri.conf.json` and was made for the version being offered, so an older release cannot be passed off as a newer one. This is separate from Apple's code signing.

The check goes to `overlook.sh/download/desktop-latest.json`, which forwards it to the newest release on `github.com/Tundra/overlook-desktop`. The update file is downloaded from GitHub too: from `github.com` and the download host it redirects to. **So both the Overlook server and GitHub see your IP address.** No account or device token is sent to either.

Automatic updates mean that you trust whoever holds that signing key with future versions of the app, not just the version you read.
