# Lantern

A small native Windows app for Ollama. One 12.1 MB executable, no browser or web engine, no server, no telemetry.

## Run

`target\release\lantern.exe`. Ollama must be installed; if it isn't running, use **Start Ollama** in the status bar.

## What it does

- **Chats**: streaming replies, collapsible thinking, edit and resend, retry, per-message tokens and speed, full-text search, pin, archive, export to Markdown. Right-click a chat to move it into a folder or tag it; click a tag above the list to show only those chats, and right-click a folder to rename or remove it.
- **Context**: live token meter, per-chat window size, pin messages so they are never trimmed, exclude messages without deleting them, and an overflow rule per chat (trim, summarise or block). **More → Inspect last request** shows exactly what was sent.
- **Models**: list, pull, delete, unload, see what is in memory and whether it runs on CPU or GPU, plus per-model presets (system prompt, temperature, context, threads, GPU layers, keep-alive, thinking on/off).
- **Private web access** (Settings > Browsing behaviour): the AI can search the web (DuckDuckGo's onion service; if it is slow, Startpage and DuckDuckGo are asked too, then Wikipedia), adding specialist sources when the question calls for them: research papers (OpenAlex) and Stack Exchange science forums for science, Stack Overflow and GitHub for programming, the past week for news. It finds pictures of anything (DuckDuckGo image search, through its own thumbnail cache so the hosting sites are never contacted, plus Wikimedia Commons and, for science, NASA's image library) that appear right in the chat, and opens pages, images and PDFs. Results are ranked by how well they match, and weak matches are reported as such. Safe search (Strict, Moderate or Off) applies to web and image searches; with it off, searches mentioning children are refused. In the default **Private (Tor)** mode every request goes through a bundled Tor client that starts only when needed and stops after 10 idle minutes: site names are resolved inside Tor, each task gets its own circuit, there are no cookies or referrers, a common browser identity is used, only HTTPS is allowed, tracking parameters are stripped, local-network addresses are blocked, and nothing falls back to a direct connection. **Tor with bridges** also hides Tor use from your internet provider. Downloaded images are decoded with size limits and re-encoded before they are stored. **Check privacy** confirms what address websites see.
- **Videos**: the AI can find videos (Wikimedia Commons, Internet Archive; MP4 only, up to 200 MB) that appear in the chat with a play button. The first time you press play, Lantern asks whether to turn playback on (Settings > Browsing behaviour). Pressing play downloads the video the same private way as everything else and plays it while it arrives, with pause, seek, volume and close. The bytes are kept in memory only, never written to disk. Decoding happens in a copy of Lantern started as a separate helper inside a Windows AppContainer sandbox (no network, no access to your files) and a job object (cannot start programs, memory capped, killed with Lantern); the file type is checked before the first byte reaches it. The helper uses Windows' own decoder, so Windows Update keeps it patched.
- **Erasing**: deleting a chat removes its messages, images, summary and tool-log entries, overwrites them with zeros, and empties the journal file, so the text no longer exists in Lantern's files.
- **Tools and permissions**: list/read/write files, run commands, time, calculator, plus the web tools above. Each tool is Off, Ask or Always. File tools only work inside allowed folders (junctions, `..`, network paths and device names like `NUL` are refused). Even with run_command set to Always, only commands that just read (`dir`, `type`, `findstr`, `git status`, `Get-ChildItem` …) run without asking; anything else asks, and commands with redirects, escapes, variables or paths outside the allowed folders ask every time. A plain program such as `python` can be allowed for the rest of a chat. A command that times out or is stopped is ended together with everything it started. Once a chat has read your files or command output, opening a link asks first, so the AI can't be tricked into sending your data to a website. Every call goes to an audit log. Before write_file replaces a file, the old version is copied to `%APPDATA%\Lantern\backups` (newest 200 kept); **Tools → Backups** restores or deletes them.
- **Agents**: a model, a prompt, a set of tools with their own Off/Ask/Always settings (or the app-wide ones), a working folder and step/time limits. Start a task from the Agents page and watch each step in the chat.
- **Memory check**: before loading a model that probably won't fit in free RAM, Lantern warns and lets you cancel.
- **Light on resources**: no animations, no background polling, redraws only when something changes, keeps one model in memory by default, and gives its own memory back to Windows when you switch away or close it to the tray.

Drop text files or images on the window to attach them. Shortcuts: Ctrl+N new chat, Ctrl+K search, Enter send, Esc stop; in an approval prompt, Ctrl+Enter approves and Esc denies.

## Data

Everything is in `%APPDATA%\Lantern\lantern.db` (SQLite). Put an empty file named `portable` next to the exe to keep data in a `data` folder beside it.

## Tor

Lantern uses the official Tor Expert Bundle (tested with 15.0.26), which is not included in this repository. Download it from https://www.torproject.org/download/tor/, check its signature against the Tor Browser signing key (EF6E 286D DA85 EA2A 4BA7 DE68 4E2C 6E87 9329 8290), and extract it to `vendor\tor` so that `vendor\tor\tor\tor.exe` exists. To ship Lantern, copy that folder next to `lantern.exe` as `tor`.

## Build

Needs Rust (MSVC toolchain) and the Visual Studio C++ Build Tools.

```
cargo build --release
cargo test                                      # unit tests
cargo test --release -- --ignored --test-threads=1   # live tests against Ollama
```

The live tests use `qwen3.5:4b` by default; set `LANTERN_TEST_MODEL` to use another model.
