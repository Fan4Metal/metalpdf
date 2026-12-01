# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository. It holds what most tasks need; the module-by-module notes (what each part does, why, measurements, what was tried and dropped) are in `docs/dev/`, listed under Architecture. Read the file for the area being changed before changing it, and update it with the code.

## Project

MetalPDF is a Windows-only PDF viewer, written in Rust with egui/eframe 0.37 (glow; the `clipboard` feature is named, as it left the defaults in 0.37); the rendering is PDFium's (`pdfium.dll`, loaded at run time). Priorities: the first page on screen as the window appears, page flipping and scrolling with no blank pages, a minimal interface, few settings. `README.md` / `README.ru.md` are the user-facing docs and must be kept in sync (both languages, cross-linked, formal tone, no imperatives).

The name is written `MetalPDF` wherever people read it (UI, window title, READMEs, installer, `%APPDATA%\MetalPDF`, `%LOCALAPPDATA%\Programs\MetalPDF`, `MetalPDF_<ver>_Setup.exe`) and `metalpdf` wherever it is an identifier (Cargo package, `metalpdf.exe`, the GitHub repo `Fan4Metal/metalpdf`, the single-instance pipe).

The plan the project was started from and the lists of ideas and tasks are in `local/` (`PLAN.md`, `TODO.md`), excluded from git through `.git/info/exclude`.

## Commands

```
python tools/get_pdfium.py       # fetches the pinned pdfium.dll into vendor\pdfium (build.py and make_release.py do it)
uv run build.py                  # closes a metalpdf.exe running from target\, fetches PDFium if missing, cargo build --release
cargo build --release            # target\release\metalpdf.exe; build.rs copies pdfium.dll next to it
cargo test                       # unit tests (layout geometry, settings, FFI struct sizes, icon, i18n, update check parsing, the export's page analysis and ZIP; the thumbs crate's too: the workspace's default members)
cargo test pdfium -- --ignored --test-threads=1   # loads vendor\pdfium\pdfium.dll for real: opens, renders, reads, edits a PDF written by the test (one thread: PDFium is not thread-safe, parallel tests crash at random)
cargo clippy --all-targets       # must stay warning-free
python tools/notices.py          # licenses/THIRD_PARTY_NOTICES.txt from Cargo.lock (a test fails while it is stale)
python tools/make_release.py     # PDFium, tests, release build, dist\MetalPDF_<ver>_Setup.exe (Inno Setup 6) and _portable.zip
python tools/make_release.py --no-tests --install   # the same, then installs it silently over the installed copy
.\target\release\metalpdf.exe --bench file.pdf         # the engine's timings for one file (DLL, open, first render, preview, text), no window
$env:METALPDF_TRACE=1; .\target\release\metalpdf.exe file.pdf   # start-up and render timings on stderr
```

The ignored tests and command-line modes of one area (printing, editing, export, 3D and PRC, the icon) are listed in its file in `docs/dev/`.

The repository is a workspace: the app at the root and `thumbs/` (`metalpdf_thumbs.dll`, the Explorer thumbnail provider), both default members, so `cargo build`, `cargo test` and `cargo clippy --all-targets` cover both; how the installer replaces the DLLs Explorer keeps loaded is in `docs/dev/architecture.md`.

Releases: pushing a tag `vX.Y.Z` runs `.github/workflows/release.yml`, which runs `make_release.py` and publishes both files; the tag must equal the version in `Cargo.toml`. Creating or pushing a tag publishes a public release, so do it only when the user asks. `tools/setup.iss` installs per user. `.cargo/config.toml` links the CRT statically, so no VCRUNTIME140.dll is needed. These scripts mirror those of disk_flashlight, qview, qrec, metalmd and metalmpv; keep them in step (the PDFium steps are this project's own).

Trying a change: `cargo test` and `cargo clippy --all-targets`, then `uv run build.py` and run `target\release\metalpdf.exe <file>`; when the change concerns the installed copy (installer, associations, portable mode, the DLL) or the user runs the program all day, `python tools/make_release.py --no-tests --install` replaces the installed copy silently (it closes the running one first, so its settings are saved).

Toolchain: stable MSVC Rust plus VS 2022 Build Tools. In the Bash tool, `cargo` is not on PATH; prefix commands with `export PATH="$HOME/.cargo/bin:$PATH"`. A running `metalpdf.exe` locks the release binary; `build.py` closes it first (WM_CLOSE posted to its windows with a title, the visible ones, else the hidden ones (`post_close`; `taskkill` without /F skipped a minimized window), so settings are saved; killed after 3 s; `make_release.py` likewise). Heredocs containing Rust code break the Bash tool (lifetime apostrophes); write source files with the Write tool.

## PDFium

PDFium is **not thread-safe**: every `FPDF_*` call is made on the one engine thread (`engine.rs`); the UI thread only sees plain data (pixels, sizes, text boxes). The pinned build and how to update it, the form-fill, progressive-render and page-closing rules and the timings are in `docs/dev/pdfium.md`.

## Architecture

- `docs/dev/architecture.md`: the viewer: start-up (`main.rs`), `app.rs` (windows and tabs, keys, modals, saving the settings), the engine thread and its scheduler (`engine.rs`), `document.rs`, the texture cache (`cache.rs`, `textures.rs`), the view (`view.rs`, `layout.rs`: geometry, spreads), `ui/` (the page area, toolbar, sidebar, menus, icons), search, selection, single instance, the `.pdf` association, the thumbnail provider (`thumbs/`), the settings and their keys, the update check, the workspace and installer.
- `docs/dev/pdfium.md`: getting and updating PDFium, its rules, `pdfium/sys.rs` and `pdfium/mod.rs`.
- `docs/dev/editing.md`: text, picture and page editing (experimental), `textline.rs`, the edited copy and what PDFium's content writer loses.
- `docs/dev/print.md`: printing (`print.rs`, `ui/print.rs`).
- `docs/dev/export.md`: saving as Word and PowerPoint (`export/`).
- `docs/dev/3d.md`: 3D artwork (`pdf3d/`, `prc/`, `scene3d.rs`, `view3d.rs`).

Rules that hold across areas:

- egui 0.37: `fn ui(&mut self, ui, frame)` with `egui::Panel::top/left/bottom(...).show(ui, ...)`, not the older `update(ctx)` / `SidePanel` API; ids are `Id::unique` (`Id::new` is deprecated).
- **Never read the context inside a `ctx.input` closure** (`ctx.pixels_per_point()` there deadlocked with the engine's `request_repaint`: egui's lock is writer-preferring, a nested read waits for the writer, which waits for the closure).
- **`consume_key` eats the key** and lets an extra Shift (and Alt) through: a Shift variant is checked before the plain one, and a plain-key shortcut checks `typing` *before* consuming, else a text field never sees the key.
- A render that comes back black is a mipmap chain to check first (`pixels.rs`: level n is `max(1, size >> n)`).
- A new interface icon is added to `ui/icons.rs` on its 14-point grid and checked next to the others with `cargo run --example icons`, not drawn ad hoc in a panel.
- `src/prc/generated.rs` is written by `tools/prc_generate.py`: never edit it. `prc/compressed.rs` follows the writer's own arithmetic operation for operation: do not rearrange it. nanoPRC is AGPL and must not be linked or ported.

## Conventions

- Every user-visible string goes through `tr!("English", "Русский")` (`i18n.rs`); the language follows the Windows UI language (`i18n::system_lang`, `GetUserDefaultUILanguage`) unless chosen in About (`i18n::LangChoice`, `system`/`en`/`ru` in the settings; applied in `App::new` before any text is made and at once when changed). Strings are built every frame, so nothing caches translated text. Log messages, CLI output and technical errors stay English.
- Persisted state: `settings.rs`, JSON; the keys and their values are listed in `docs/dev/architecture.md`.
- The version comes from `Cargo.toml` (`main::VERSION`, shown in About). Between releases it is the next version with `-dev`, the last number raised by one (after `0.1.0`, `0.1.1-dev`), and `build.rs` appends `git describe --tags --always --match v[0-9]*` (`0.1.1-dev (v0.1.0-2-g4bd494d)`); a release version is shown as is. Release: drop `-dev`, commit `Version X.Y.Z`, tag `vX.Y.Z` (release.yml checks the tag against `Cargo.toml`), then set the next `-dev` version (`X.Y.(Z+1)-dev`).
- The release profile has `panic = "abort"` and no console: a panic shows a message box (`main::install_panic_hook`) and ends the program; in a command line mode (`win::attach_parent_console` sets `win::command_line`) it is printed on stderr alone, as a box would wait for a click no script gives. Diagnostics go through `esay!` (`let _ = writeln!(stderr)`), never `eprintln!`, which panics when stderr is a closed pipe: the dump of an export piped into `Select-Object -First` left the process waiting on that box. `f32::clamp` panics when its bounds cross; sizes read from files may be 0.
- A commit has either no `Co-Authored-By` trailer or one naming the model that worked on the change (`Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`, whichever model it was). Commit when a change is done and checked (tests, build), unrelated changes in separate commits; push only when the user asks.
- `cargo fmt` is not run on this project (long lines are allowed, as in qview); `cargo clippy --all-targets` must stay clean.
- GUI checks: the OpenGL client area cannot be captured with `PrintWindow` on an NVIDIA machine (the caption can, from a DPI-aware process); keys can be posted with `PostMessage(WM_KEYDOWN/WM_KEYUP)`. A launched window takes the focus: warn the user before launching test windows and before any simulated global mouse or keyboard input, and close test windows with `taskkill /PID` (WM_CLOSE, which saves the settings).
