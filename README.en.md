# Braise

[🇫🇷 Français](README.md) · **🇬🇧 English**

[![Release](https://img.shields.io/github/v/release/BlaMacfly/Braise)](https://github.com/BlaMacfly/Braise/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-orange.svg)](LICENSE)
![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-blue)
![Rust](https://img.shields.io/badge/made%20with-Rust-b7410e)

![icon](assets/braise.png)

A **100% local AI assistant** for Windows and Linux, written in Rust (egui). Braise runs the language model itself on your graphics card: no LM Studio, no cloud, no account.

> The interface is available in **English and French**: your system language is detected automatically, and you can switch it in the settings.

## Features

- **Chat tab**: free conversation with the model (no access to your files).
- **Coding tab**: a coding agent that reads, searches and edits your project and runs PowerShell commands. It asks for your approval before each change.
- **Voice mode** (🎤): you talk, Braise answers out loud, like ChatGPT's voice mode. Everything stays local.
- **Model catalog**: Braise detects your graphics card, memory and disk, then recommends models that suit your PC and the version to pick. One click on *Install* downloads everything (engine included) and sets the context size. You can also search GGUF models on Hugging Face, with a dot telling whether each one fits your machine, and manage installed models.
- **Loop protection**: Braise spots a model that repeats the same actions without learning anything, or whose thinking repeats endlessly. It warns the model, asks for another approach, then stops the task cleanly with a report; "continue" resumes it. Useful repetitions (running the tests again after a fix, reading ten files in a row) are left alone. Step and tool-call limits are adjustable.
- **Diagnostics** (bottom right): every step of the last task with its duration, the tool and its arguments, the result, repetitions, tokens and why it stopped. Logs stay on your PC, in `%LOCALAPPDATA%\Braise\journaux`.
- **Saved conversations**: the side panel (💬 button) keeps all your conversations, one list per tab. Click to resume one; right-click to rename or delete it.
- **Context gauge**: the "Mémoire" gauge shows how much of the model's context is used (real numbers from the server) and the speed in tokens/s. Around 65%, Braise shortens old tool outputs, then automatically summarizes the start of the conversation, so long sessions do not crash.
- **Images (vision)**: drop a screenshot or a photo into the window, or paste it with Ctrl+V, and Braise analyzes it.
- **Attachments**: drop text files, code, logs, **PDFs, Word, Excel, PowerPoint or OpenDocument files** into the window, or use 📎 *Attach*. Their text is read on your PC and sent with your message. A file too long for the model's memory is cut, and the attached percentage is shown. In the Coding tab, the model can also open these documents itself. A scanned PDF has no text: paste screenshots of its pages instead.
- **Go back to a message** (↶ on each of your messages, ↻ under the last answer): edit a message and send it again, or run it again as is. The rest of the conversation is deleted, or kept if you choose to continue in a copy. In the Coding tab, Braise can also put the project files back as they were before that message.
- **Protected files**: `.env`, keys (`*.pem`, `*.key`, `.ssh`…) and other secret files are not read, searched or indexed. In Autonomous mode, commands that name them are refused; otherwise the permission card warns you. Values from the project's `.env` files are masked in command output. Settings → *Protected files* to add patterns, or a `.braiseignore` file in the project.
- **`AGENTS.md` and skills**: Braise reads the project's `AGENTS.md` (or `CLAUDE.md`) instructions, like Codex, Claude Code or Cursor. A **skill** is reusable know-how: a folder with a `SKILL.md` file (name, description, then the instructions). Braise reads the project's (`.braise/skills`, `.agents/skills`, `.claude/skills`) and your PC's (`%APPDATA%\Braise\skills`, `~/.agents/skills`, `~/.claude/skills`). The model opens a skill when the task calls for it; you can also type `/skill-name`. Settings → *Skills and AGENTS.md* to see and disable them.
- **Undo changes**: after an answer that modified files, a box offers *Annuler ces modifications*. Files go back to their exact previous state, and created files are removed. Effects of commands that were run are not undone.
- **Custom instructions**: Settings → *Custom instructions*. Write your own rules (tone, language, coding habits) and Braise follows them in every conversation, in both tabs. For a single project use `BRAISE.md`, which takes precedence if they conflict.
- **Personal memory**: say "remember that…" and Braise remembers it in every conversation (`%APPDATA%\Braise\memoire.md`, editable).
- **Semantic code search** (Coding tab): finds relevant code even without knowing exact names, using a small local embedding model (Nomic 139 MB or Qwen3 610 MB) and an auto-updated project index.
- **Plan mode for big tasks** (🗺 *Plan* button, Coding tab):
  1. Describe the task: Braise explores the project **read-only** and proposes a 2 to 8 step plan, also saved in `.braise/plan.md`.
  2. Discuss it if needed, then click **▶ Exécuter le plan**.
  3. Each step runs in a **fresh session with an empty context**, receiving only the plan, `BRAISE.md` and the reports of previous steps. Even a long task never overflows the model's memory.
  4. The main conversation only gets the final report. If a step fails, the plan stops; fix it, then **▶ Reprendre** skips the steps already done.
- **Autonomous mode** (🔁 *Autonome* button, Coding tab): Braise codes **without stopping** until the task is done.
  1. **Clarification first**: at the start, it asks **all** its questions at once (goals, scope, technical choices), each with a suggested answer. You answer in a card, or click *Laisse-le décider* (let it decide).
  2. **Continuous work**: after that it never asks anything again. No approval needed, and a very high step limit (2,000, adjustable). It keeps a task list and goes on until the list is finished. With 🗺 Plan, the plan runs by itself and a failed step gets a second try.
  3. **Resilience**: if the model server drops, Braise waits and retries, restarting the engine if needed. When the context is full, it summarizes the conversation and continues. The PC does not go to sleep while it works.
  4. **Safety guards**: writes outside the project folder and dangerous commands (mass deletion, disk formatting, `git push --force`, downloaded scripts piped to a shell…) are **refused automatically**. At the end, *Annuler ces modifications* (undo) restores everything if needed.
- **Message queue**: while Braise works, type your next request and press Enter. Queued messages are sent one after another when it finishes.
- **Automatic verification**: after each code change, Braise runs the project's check (`cargo check`, `tsc`, `go build`, `dotnet build`…, auto-detected, or your own command). Errors are sent back to the model so it fixes them, up to 3 times.
- **Auto-formatting**: changed code goes through the project's formatter (`cargo fmt`, `prettier`, `ruff`, `black`, `gofmt`) before verification.
- **Repository map**: a compact list of code files and their declarations (functions, types…) is added to the Coding tab instructions (about 2,000 tokens), so the model sees the architecture without reading dozens of files.
- **Critical review**: at the end of a task, a fresh session receives only the diff and looks for real bugs. If it finds some, the model fixes them (once).
- **Task list**: on multi-part work, the model keeps a checklist (⬜ / ⏳ / ✅) shown above the input box.
- **`@file` mentions**: type `@` in the input box to get file suggestions (Tab picks the first); the file is attached to your message.
- **Faster generation (speculative decoding)**: with the small `dspark` draft model (0.5 GB), generation is often 1.5 to 2.5× faster. An *ngram* mode needs no extra model and mainly speeds up code rewriting.
- **Saving the model's memory**:
  - `/init` (Coding tab): Braise explores your project once and writes `BRAISE.md` (structure, commands, conventions), read at the start of every conversation.
  - `/compact`: summarizes the conversation on demand.
  - Shorter tool outputs: files are read 400 lines at a time; for commands, only the beginning and the end (where errors are) are kept.
  - Compressed KV cache (on by default): about 2× more context for the same VRAM, with 32k / 48k / 64k presets.
- **MCP connectors**: Braise speaks the connector standard of Claude Code and Claude Desktop (Model Context Protocol). Add MCP servers (GitHub, databases, browser, documentation…) to `%APPDATA%\Braise\mcp.json`, or `.braise/mcp.json` for a project, in the same format as Claude Code:
  ```json
  { "mcpServers": { "memory": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-memory"] } } }
  ```
  Their tools are given to the model. Settings → **Connecteurs**: status of each connector, one-click add (memory, Context7, Playwright, fetch, git), and a "sans demander" (no approval) checkbox for trusted connectors. Otherwise each call asks for your approval, and is refused automatically in autonomous mode.
- **Color themes** (🎨 button at the top right, or Settings → Theme): Braise (dark), Light, Tokyo Night, Dracula, Nord, Gruvbox, Catppuccin Mocha and Solarized Light.
- **Project panel** (🗂 Project button at the top, Coding tab), with four tabs:
  - **Changes**: files changed since the last Git commit, each with a colored diff. The ↶ button reverts one file. Commit everything with a message Braise writes for you (✨).
  - **Checkpoints**: before every coding task, Braise takes a Git snapshot of the whole folder (untracked files included) without touching your branches or index. The timeline lets you **restore** any checkpoint; the current state is saved first, so you can always go back. If the folder is not a Git repository, a button offers to initialize one.
  - **Files**: the project tree, a filter, and a preview with syntax highlighting and line numbers. *@ Mention* attaches the file to your next message.
  - **Terminal**: live output of the commands Braise runs, plus a line to run your own commands in the project folder.
  - **Problems**: runs the project check (`cargo check`, `tsc`…) and lists errors and warnings. Click one to open the file at the right line, or click *🔧 Ask Braise to fix*.
- **Test my setup** (Engine & settings): measures speed (tokens/s) and time to first word, checks that the model can call tools (essential for coding), checks the server's real context size and how many layers are on the GPU, then gives advice.
- **Read aloud** (🔊 under each answer): Braise reads the answer with the voice-mode voice, without entering voice mode. Code is not read.
- **Search your conversations** (🔍 field at the top of the list): searches titles and messages across all your Chat and Coding conversations. Right-click a conversation to **export** it as Markdown or as a web page you can print to PDF.
- **Notifications**: when a task longer than 30 seconds finishes while Braise is in the background, a Windows notification tells you.
- **Custom commands**: a `.braise/commandes/review.md` file in your project (or in `%APPDATA%\Braise\commandes\` for all projects) becomes the `/review` command. Its content is sent to the model; `$ARGUMENTS` is replaced with what you type after the command. `/help` lists your commands.
- **Web search** (🌐): in both tabs, the model can search the web (DuckDuckGo, no API key) and read pages, then cite its sources. You can turn it off with the 🌐 checkbox. The model stays local, but your searches and the pages read go through the internet. For safety, it cannot open addresses on your local network.
- **Automatic updates**: on startup, Braise checks GitHub for a new version and offers to update and restart in one click. Your settings, models and conversations are kept.

## Getting started

1. Download `Braise-vX.Y.Z-windows-x64.zip` from the [latest release](https://github.com/BlaMacfly/Braise/releases/latest), unzip it and run `Braise.exe`.
   Windows SmartScreen may warn you because the executable is not signed: click *More info*, then *Run anyway*.
2. On first launch, the **model catalog** opens: click *Install* under the recommended model and Braise does the rest (llama.cpp engine, model, settings). To choose everything yourself, open **Engine & settings**:
   1. **llama.cpp engine** → *Installer* (about 50 MB, Vulkan build: works with AMD, NVIDIA and Intel GPUs).
   2. **Model** → *Model catalog*, or *Download a specific file* from Hugging Face. Downloads resume where they stopped. You can also pick a `.gguf` already on your PC: Braise detects LM Studio models.
   3. The engine starts by itself. The green dot at the top right means it is ready. On later launches, it restarts automatically.
3. Optional: *Installer Braise sur ce PC* (in the settings) copies Braise to `%LOCALAPPDATA%\Programs\Braise` and adds it to the Start menu, with an optional desktop shortcut.

### Linux (AppImage)

Download `Braise-vX.Y.Z-x86_64.AppImage` from the [latest release](https://github.com/BlaMacfly/Braise/releases/latest), then:

```bash
chmod +x Braise-*-x86_64.AppImage
./Braise-*-x86_64.AppImage
```

Built on Ubuntu 22.04: works on most recent distributions (glibc 2.35 or newer). It needs a Vulkan driver for GPU acceleration (Mesa RADV for AMD, the NVIDIA driver…). The built-in engine downloads the Linux Vulkan build of llama.cpp; voice mode downloads the Linux builds of whisper.cpp and Piper. In the settings, *Installer Braise sur ce PC* copies the AppImage to `~/Applications` and adds a launcher to your applications menu. Automatic updates replace the AppImage file in place.

Prefer to keep LM Studio or Ollama? Choose **Serveur externe** (external server) in the settings: Braise works with any OpenAI-compatible server.

**Recommended hardware**: a GPU with 16 to 20 GB of VRAM for Inkling-2-Mini in Q4. For a more modest PC, the catalog suggests smaller models.

Files: the engine, models and voices go to `%LOCALAPPDATA%\Braise\`; settings to `%APPDATA%\Braise\settings.json`; conversations to `%APPDATA%\Braise\conversations\`.

## Uninstalling

Close Braise, then delete:
- the program: `%LOCALAPPDATA%\Programs\Braise` (or the folder where you extracted the zip);
- the *Braise* shortcuts in the Start menu (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Braise.lnk`) and on the desktop;
- the engine, models and voices: `%LOCALAPPDATA%\Braise` (several GB);
- settings, conversations and personal memory: `%APPDATA%\Braise`. Keep this folder if you plan to reinstall Braise.

On Linux, delete `~/Applications/Braise.AppImage`, `~/.local/share/applications/braise.desktop` and the `Braise` folders in `~/.local/share` and `~/.config`.

## Voice mode

1. Settings → **Mode vocal** → *Installer le mode vocal* (about 300 MB, once): whisper.cpp (speech recognition), Piper (speech synthesis) and a voice.
2. Click **🎤 Vocal** under the Send button.
3. Speak normally. Braise answers when you pause (about 1 s of silence), then listens again. Code is not read aloud: it is shown on screen.

Two listening modes: **automatic** (Braise detects when you speak) or **push-to-talk** (hold Space or the circle). With a headset, you can interrupt Braise simply by talking.

## Coding tab

- Enter sends, Shift+Enter adds a line, Esc stops.
- Writing or editing a file and running a command require your **approval** (with a preview of the diff or command).
- Commands: `/clear` new conversation, `/compact` summarize, `/init` create `BRAISE.md`, `/help` help (also lists your commands and skills). Typing `/` shows suggestions.
- The project's **`AGENTS.md`** (or `CLAUDE.md`) and **`BRAISE.md`** files are added to the model's instructions. `BRAISE.md` takes precedence if they conflict.

| Tool | Purpose | Approval |
|---|---|---|
| `read_file` | read a file (also PDF, Word, Excel, PowerPoint) | no |
| `list_dir` | list a folder | no |
| `find_files` | find files (glob) | no |
| `search` | regex search | no |
| `semantic_search` | search the project by meaning | no |
| `edit_file` | replace an exact passage | **yes** |
| `write_file` | create or rewrite a file | **yes** |
| `run_command` | PowerShell command | **yes** |
| `web_search` | DuckDuckGo search (also in the Chat tab) | no |
| `fetch_url` | read a web page as text (also in the Chat tab) | no |
| `remember` | save a fact to personal memory (both tabs) | no |
| `skill` | open a skill (know-how) | no |

## Building from source

```powershell
git clone https://github.com/BlaMacfly/Braise.git
cd Braise
cargo build --release
```

Requires Rust (stable) and the MSVC toolchain. Run the tests with `cargo test` (`cargo test -- --ignored` also runs a real web search).

Code layout:

- `src/app.rs`: user interface (tabs, conversation, approvals, voice mode, settings)
- `src/agent.rs`: agent loop, Plan mode and sub-sessions, verification, review, prompts
- `src/guard.rs`: loop detection
- `src/trace.rs`: task log and Diagnostics window
- `src/hardware.rs`: hardware detection, what fits in memory
- `src/catalog.rs` + `catalog/`: model catalog and recommended list
- `src/engine.rs`: built-in engine (downloads llama.cpp and models, runs `llama-server`)
- `src/llm.rs`: streaming OpenAI-compatible client
- `src/tools.rs`: tools (files, commands, web), undo, repository map
- `src/voice.rs`: microphone, voice activity detection, whisper.cpp, Piper
- `src/rag.rs`: semantic search (local embeddings, project index)
- `src/web.rs`: DuckDuckGo search and page reading
- `src/store.rs`: saved conversations
- `src/mcp.rs` : connecteurs MCP (client stdio)
- `src/theme.rs`: color themes
- `src/i18n.rs`: interface language (English / French)
- `src/workspace.rs`: Project panel (changes, files, terminal, problems)
- `src/git.rs`: checkpoints, restore, diff and commit
- `src/docs.rs`: reading PDF, Word, Excel, PowerPoint and OpenDocument
- `src/rewind.rs`: going back to a message
- `src/secret.rs`: protected files and secret masking
- `src/skills.rs`: `AGENTS.md` and skills
- `src/diag.rs`: "Test my setup"
- `src/update.rs`: GitHub updates and installation
- `src/icon.rs` + `build.rs`: icon drawn by code

## Code signing policy

Windows releases are not signed yet, so Windows shows "Unknown publisher". The project is preparing its application to SignPath Foundation's free program for open source. See the [code signing policy](CODE_SIGNING.md) and the [privacy policy](PRIVACY.md).

## License

Braise is released under the [MIT](LICENSE) license. Components downloaded on first launch (llama.cpp, whisper.cpp, Piper, models and voices) keep their own licenses.
