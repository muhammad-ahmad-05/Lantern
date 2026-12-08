<div align="center">

<pre>
                        .-.
                       (   )
                        '|'
                  .------^------.
                 /_______________\
                 \_______________/
           \       ||    .    ||       /
                   ||   / \   ||
      `.           ||  (   )  ||           .'
                   ||   ) (   ||
   ----            ||  ( ~ )  ||            ----
                   ||   '-'   ||
      .'           ||         ||           `.
                  _||_________||_
           /     /_______________\     \
                 \_______________/
                    '---------'
</pre>

<pre>
██╗      █████╗ ███╗   ██╗████████╗███████╗██████╗ ███╗   ██╗
██║     ██╔══██╗████╗  ██║╚══██╔══╝██╔════╝██╔══██╗████╗  ██║
██║     ███████║██╔██╗ ██║   ██║   █████╗  ██████╔╝██╔██╗ ██║
██║     ██╔══██║██║╚██╗██║   ██║   ██╔══╝  ██╔══██╗██║╚██╗██║
███████╗██║  ██║██║ ╚████║   ██║   ███████╗██║  ██║██║ ╚████║
╚══════╝╚═╝  ╚═╝╚═╝  ╚═══╝   ╚═╝   ╚══════╝╚═╝  ╚═╝╚═╝  ╚═══╝
</pre>

**A small light that stays on your machine.**

*A private, local-first AI assistant for Windows. Your models, your files, your history: none of it leaves home.*

![Rust](https://img.shields.io/badge/Rust-2021-b7410e?style=flat-square&logo=rust&logoColor=white)
![Windows](https://img.shields.io/badge/Windows-10%20%7C%2011-0078d4?style=flat-square&logo=windows&logoColor=white)
![Ollama](https://img.shields.io/badge/runs%20on-Ollama-333333?style=flat-square&logo=ollama&logoColor=white)
![Tor](https://img.shields.io/badge/web%20via-Tor-7d4698?style=flat-square&logo=torproject&logoColor=white)
![Telemetry](https://img.shields.io/badge/telemetry-none-2ea44f?style=flat-square)
![Size](https://img.shields.io/badge/one%20exe-~12%20MB-e69e46?style=flat-square)

</div>

---

## Why Lantern

Most AI apps are a web page wrapped around somebody else's server. Lantern is the opposite: one native executable with no browser engine, no server and no telemetry. It talks to models running on **your** computer through [Ollama](https://ollama.com).

- **Private by default.** When the AI goes online, every request travels through Tor. Search engines and websites never learn who asked.
- **Light enough for a laptop.** No animations and no background polling, and the window redraws only when something changes. Built and tested on a Ryzen 7 5800U with 16 GB of RAM and no graphics card.
- **An agent with a leash.** The AI can read files, run commands and search the web, but only inside folders you allow and behind permissions you set. It can't be tricked into posting your files to a website.
- **Untrusted media stays in a box.** Videos are decoded in a Windows sandbox with no internet, no access to your files and no way to start programs.
- **Delete means delete.** A deleted chat is overwritten on disk, not just hidden.

## How the light travels

```
 +--------------------------------- your PC ---------------------------------+
 |                                                                           |
 |   you ----> Lantern ----> Ollama  (the model runs here, never a cloud)    |
 |                |                                                          |
 |                +----> tools ----> your permission ----> files, commands   |
 |                |                                                          |
 |                +----> Tor ---------------------------------------------------> web, images,
 |                |                                                          |    papers, code
 |                +----> sandbox (no net, no files) <---- video, in memory   |
 |                                                                           |
 +---------------------------------------------------------------------------+
```

## What's inside

| | |
|---|---|
| **Chats** | Streaming replies, collapsible "thinking", edit and resend, folders, tags, full-text search, Markdown export |
| **Context control** | Live token meter, pinned messages, and per-chat overflow rules: trim, summarise or block |
| **Models** | Pull, delete and unload models, per-model presets, and a warning before a model too big for your RAM loads |
| **Agents** | Reusable presets with their own tools, permissions, working folder, and step and time limits |
| **Tools** | Files, shell commands, calculator, web, image and video search. Each one is Off, Ask or Always, with an audit log |
| **Private search** | DuckDuckGo's onion service plus research papers (OpenAlex), Stack Overflow, GitHub and science forums, depending on the question |
| **Pictures and video** | Images of anything, shown in the chat, and videos that play while they download, decoded inside the sandbox |
| **Safety nets** | Backups before any file is overwritten, a read-only command allowlist, and blocked search terms |

<details>
<summary><b>Everything, in detail</b></summary>

<br>

- **Chats**: streaming replies, collapsible thinking, edit and resend, retry, per-message tokens and speed, full-text search, pin, archive, export to Markdown. Right-click a chat to move it into a folder or tag it; click a tag above the list to show only those chats, and right-click a folder to rename or remove it.
- **Context**: live token meter, per-chat window size, pin messages so they are never trimmed, exclude messages without deleting them, and an overflow rule per chat (trim, summarise or block). **More → Inspect last request** shows exactly what was sent.
- **Models**: list, pull, delete, unload, see what is in memory and whether it runs on CPU or GPU, plus per-model presets (system prompt, temperature, context, threads, GPU layers, keep-alive, thinking on/off).
- **Private web access** (Settings > Browsing behaviour):
  - **Web search** goes to DuckDuckGo's onion service. If it is slow, Startpage and DuckDuckGo are asked too, then Wikipedia.
  - **Specialist sources** are added when the question calls for them: research papers (OpenAlex) and Stack Exchange science forums for science, Stack Overflow and GitHub for programming, and the past week for news.
  - **Image search** finds pictures of anything and shows them right in the chat. It uses DuckDuckGo image search through its own thumbnail cache, so the hosting sites are never contacted, plus Wikimedia Commons and, for science, NASA's image library.
  - **Pages, images and PDFs** can be opened.
  - **Ranking:** results are ordered by how well they match, and weak matches are reported as such.
  - **Safe search** (Strict, Moderate or Off) applies to web and image searches. With it off, searches mentioning children are refused.
  - **Blocked terms:** you can block search terms. Searches containing them are not run, and results that mention them are left out.
  - **In the default Private (Tor) mode**, every request goes through a bundled Tor client that starts only when needed and stops after 10 idle minutes:
    - site names are resolved inside Tor
    - each task gets its own circuit
    - there are no cookies or referrers, and a common browser identity is used
    - only HTTPS is allowed and tracking parameters are stripped
    - local-network addresses are blocked
    - nothing falls back to a direct connection
  - **Tor with bridges** also hides Tor use from your internet provider.
  - Downloaded images are decoded with size limits and re-encoded before they are stored.
  - **Check privacy** confirms what address websites see.
- **Videos**:
  - The AI can find videos (Wikimedia Commons, Internet Archive; MP4 only, up to 200 MB) that appear in the chat with a play button.
  - The first time you press play, Lantern asks whether to turn playback on (Settings > Browsing behaviour).
  - Pressing play downloads the video the same private way as everything else and plays it while it arrives, with pause, seek, volume and close.
  - The bytes are kept in memory only, never written to disk.
  - **The sandbox:**
    - Decoding happens in a copy of Lantern started as a separate helper.
    - It runs inside a Windows AppContainer, so it has no network and no access to your files.
    - It also runs in a job object, so it cannot start programs, its memory is capped, and it is killed with Lantern.
    - The file type is checked before the first byte reaches it.
  - The helper uses Windows' own decoder, so Windows Update keeps it patched.
- **Erasing**: deleting a chat removes its messages, images, summary and tool-log entries, overwrites them with zeros, and empties the journal file, so the text no longer exists in Lantern's files.
- **Tools and permissions**:
  - Tools: list/read/write files, run commands, time, calculator, plus the web tools above.
  - Each tool is Off, Ask or Always, and every call goes to an audit log.
  - **Folders:** file tools only work inside allowed folders. Junctions, `..`, network paths and device names like `NUL` are refused.
  - **Commands:**
    - Even with run_command set to Always, only commands that just read (`dir`, `type`, `findstr`, `git status`, `Get-ChildItem` …) run without asking.
    - Anything else asks, and commands with redirects, escapes, variables or paths outside the allowed folders ask every time.
    - A plain program such as `python` can be allowed for the rest of a chat.
    - A command that times out or is stopped is ended together with everything it started.
  - **Links:** once a chat has read your files or command output, opening a link asks first, so the AI can't be tricked into sending your data to a website.
  - **Backups:** before write_file replaces a file, the old version is copied to `%APPDATA%\Lantern\backups` (newest 200 kept). **Tools → Backups** restores or deletes them.
- **Agents**: a model, a prompt, a set of tools with their own Off/Ask/Always settings (or the app-wide ones), a working folder and step/time limits. Start a task from the Agents page and watch each step in the chat.
- **Memory check**: before loading a model that probably won't fit in free RAM, Lantern warns and lets you cancel.
- **Light on resources**: no animations, no background polling, redraws only when something changes, keeps one model in memory by default, and gives its own memory back to Windows when you switch away or close it to the tray.

Drop text files or images on the window to attach them.

</details>

## Keyboard

| Keys | Does |
|---|---|
| `Ctrl` + `N` | New chat |
| `Ctrl` + `K` | Search chats |
| `Enter` / `Shift` + `Enter` | Send / new line |
| `Esc` | Stop the reply |
| `Ctrl` + `Enter` / `Esc` | Approve / deny a tool request |

## Light it up

1. Install [Ollama](https://ollama.com) and pull a model, for example `ollama pull qwen3.5:4b`.
2. Build Lantern (below) and run `target\release\lantern.exe`. If Ollama isn't running, use **Start Ollama** in the status bar.
3. For private web access, add Tor (see [Tor](#tor)).

### Build

Needs Rust (MSVC toolchain) and the Visual Studio C++ Build Tools.

```
cargo build --release
cargo test                                           # unit tests
cargo test --release -- --ignored --test-threads=1   # live tests against Ollama and Tor
```

The live tests use `qwen3.5:4b` by default; set `LANTERN_TEST_MODEL` to use another model. They run real models through real tasks, including folder escapes, prompt injection, data exfiltration attempts and context overflow.

### Tor

Lantern uses the official Tor Expert Bundle (tested with 15.0.26), which is not included in this repository.
1. Download it from https://www.torproject.org/download/tor/.
2. Check its signature against the Tor Browser signing key (EF6E 286D DA85 EA2A 4BA7 DE68 4E2C 6E87 9329 8290).
3. Extract it to `vendor\tor`, so that `vendor\tor\tor\tor.exe` exists.

To ship Lantern, copy that folder next to `lantern.exe` as `tor`.

### Data

Everything is in `%APPDATA%\Lantern\lantern.db` (SQLite). Put an empty file named `portable` next to the exe to keep data in a `data` folder beside it.

<div align="center">

<br>

<pre>
   .-.
  ( * )    keep it local.
   '-'
</pre>

</div>
