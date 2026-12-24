# katana

A fast, modern **Git & Jujutsu (jj) client** built in Rust with
[GPUI](https://gpui.rs). Katana uses `gix` for the initial Git snapshot and the installed
`git` and `jj` tools for writes, patches, and Jujutsu operations.

```
┌ katana ─[● repo-a ×][● repo-b ×][+]────────── Commands · Ctrl+P ──┐
│ [GIT] main ↑2       Fetch  Pull  Push  Refresh                   │
├─────────────┬───────────────────────────────┬────────────────────┤
│ History     │ graph  commit list            │ commit details     │
│ Changes     │ ●───── summary, refs, author  │ files + diff       │
│ Branches    │ │                             │                    │
│ Tags        │ ●                             │                    │
│ Stashes     │                               │                    │
├─────────────┴───────────────────────────────┴────────────────────┤
│ Changes: file list            │ diff with line numbers           │
│ Commit message [ … ]          │ Commit / Amend / Describe / New  │
├──────────────────────────────────────────────────────────────────┤
│ status bar: branch, ahead/behind, staged/unstaged, errors        │
└──────────────────────────────────────────────────────────────────┘
```

## Features

### Repositories and tabs
- **Multiple repositories in tabs** — open any number of Git or Jujutsu
  repositories, each with independent state, selection and filter.
- Pass several paths on the command line to open them as tabs.
- **Session restore**: the repositories open when Katana closed are reopened
  on the next start, in the same order and with the same active tab.
- Repository picker with a built-in folder browser (type a path or click
  folders; repositories are marked with `GIT` / `JJ` badges).
- Automatic backend detection: `.jj` selects Jujutsu (including colocated
  repos), `.git` selects Git.
- Colored VCS badge, active-repo window title and per-tab busy indicator.

### History
- Commit log with a **colored swim-lane commit graph** (branches and merges),
  SourceTree-style: one compact row per commit, solid lines with rounded
  curves where a branch forks or merges, commits in date order, and the title
  starting right after the lanes active in its row. Author, date and hash
  sit in columns on the right (author and date are hidden when the list is
  narrow).
- Refs rendered as badges: `HEAD → branch`, local/remote branches, bookmarks,
  tags, and the jj working copy marker `@`; conflicted commits flagged.
- Commit details panel with three tabs:
  - **Details**: author, date, SHA and change id (click to copy), parents
    (click to jump to them), refs, status, and the message body rendered as
    Markdown (paragraphs, lists, tables, code, quotes, links that open in the
    browser) or as plain text, with a Rendered / Plain toggle.
  - **Changes**: the commit's changed files with their status, and the diff
    of the selected file.
  - **Files**: the whole file tree as of that commit; selecting a file shows
    its contents with line numbers. Binary files show `<Binary Data>`;
    files over 4 MB are not loaded. Open folders and the selected file are
    kept while moving between commits.
- **Resizable panes everywhere**: drag any divider (sidebar, commit list and
  details, the tabs' list and viewer, the Changes section's file list and
  commit box) and double-click it to restore the default. Sizes, the details
  tab and the panel position are saved in the settings file.
- **Right-click menu** on a commit (in the list or the details panel), modelled
  on Fork: a sub-menu per branch, remote branch or tag on the commit
  (Checkout, Merge into the current branch, Delete, Copy name), then New
  Branch/Tag, Merge into and Rebase the current branch, Reset the current branch
  to here (Soft/Mixed/Hard), Checkout/Cherry-pick/Revert the commit, Save as
  Patch, and Copy SHA/Info. jj repositories get Edit, New Child, Duplicate,
  Abandon, bookmarks and Copy Change ID. Destructive items ask for
  confirmation; Escape or a click outside closes the menu.
- The details panel docks **right** of the commit list or at the **bottom**
  (the "Details: Right | Bottom" toggle in the History header, or the command
  palette) and is **resizable**: drag the divider, double-click it to restore
  the default size. Docked at the bottom, the commit info and the diff sit
  side by side. The choice and sizes are saved in the settings file.
- Unified **diff viewer** with old/new line numbers, colored additions,
  deletions, hunk headers, file headers, rename and binary metadata. Long
  lines wrap instead of being cut off. A **Unified / Side-by-side** toggle in
  the diff headers (Local Changes, the commit Changes tab, stashes) shows the
  old and new versions in two aligned columns; the choice is saved.
- **Hunk staging** (Git): in Local Changes, each hunk of a file's diff has
  Stage Hunk and Discard Hunk (unstaged side, discard confirms) or Unstage
  Hunk (staged side), applied with `git apply` from the exact diff text.
  Untracked and conflicted files are staged as whole files.
- Filter box for commits (matches summary, author, hash, change id, refs).
- Keyboard navigation (`↑`/`↓`).

### Working tree & committing
- Changed files list with status badges (A/M/D/R/C/T/?/conflict).
- Git: **Stage**, **Unstage**, **Stage all**, **Unstage all**, **Discard**
  (with confirmation), unified staging badges.
- Jujutsu: working-copy changes with **Restore**; commit composer supports
  **Commit**, **Describe**, **New**, **Squash**, **Undo**.
- Jujutsu: **Describe...** on any change (commit menu, or the palette's
  *Describe selected change*) opens its full description in an editor;
  Save or `Ctrl+Enter` runs `jj describe -r`. An empty description clears it.
- Jujutsu rebase from the commit menu: **Rebase > This Change Onto...**
  (`-r`), **With Descendants Onto...** (`-s`) and **Its Branch Onto...**
  (`-b`) ask for a destination (a bookmark, change id or revset; `trunk()`
  is pre-filled unless it would mean the root commit), and **Rebase Current
  Branch Here** (not offered on the working copy's ancestors) runs
  `jj rebase -b @ --onto <this change>`. jj records conflicts instead of
  stopping; the result says when new ones appeared.
- Jujutsu operation log (sidebar **Operation Log**): each operation shows
  when it ran, and offers **Revert** (`jj op revert`: undo that operation
  alone, keeping later ones; reverting a working-copy snapshot discards the
  edits it recorded) and **Restore to Here** (`jj op restore`: the whole
  repository as it was after it, working-copy files and jj's view of remote
  bookmarks included). Both ask first, say when they left conflicts, and are
  new operations themselves, so they can be undone too.
- Jujutsu on any change (commit menu): **Squash > Into Parent**,
  **Squash > Into...** (a bookmark, change id or revset; descriptions are
  combined), **Split...** / **Squash > Choose Files...** (tick files, a
  rename counts as one, then **Split Off**: they keep the change, with the
  new description, and the rest moves to a new change on top; or **Squash
  Into Parent**), and **Absorb Into Ancestors** (`jj absorb`: each
  line change goes to the ancestor that last touched that line).
- Commit message composer with multi-line textarea, `Ctrl+Enter` commit and
  an **Amend last commit** toggle (Git).
- Per-file diff view for the selected change with staged/unstaged indication.
- Untracked files are diffed as new files; binary files are detected.

### Sidebar: branches, remotes, tags, stashes
- Fork-style sidebar: the repository name, **Local Changes** (with the count
  of changed files) and **All Commits** (the default view), a filter, and a
  collapsible tree. The main panel follows the selection.
- **Branches** grouped into folders by their `/` prefixes, the current branch
  marked with a check; **Remotes** with their branches grouped the same way;
  **Tags**; **Stashes**. The filter shows only matching entries, with their
  folders opened.
- **History search**: typing in the history filter narrows the loaded
  commits; Enter searches the whole history (every branch, remote and tag)
  and lists the matches under a banner with Clear. Plain words must all be
  in the commit message (a quoted phrase matches as a whole); `author:`,
  `path:` and `content:` (a line added or removed containing the text)
  narrow it, combine, and take quoted values (`author:"Ann Lee" path:src/`).
  Matching is case-insensitive; up to 600 results, refreshed when the
  history changes.
- **Compare**: "Compare with 'main'" on a branch, tag or bookmark shows
  what it changed since it branched off the current branch; "Compare with
  HEAD" (`@` in jj) on a commit, or "Compare..." / the palette's "Compare
  revisions" with `base..target` (every difference) or `base...target`
  (since the branch point), shows the commits in the target that are not in
  the base, led by an All Changes row with the combined diff. The banner
  shows the counts and Clear; the comparison follows the revisions as they
  move.
- Clicking a branch, remote branch or tag selects its commit in All Commits;
  double-clicking a local branch checks it out. Clicking a stash shows its
  changes (file list and diff) with Apply / Pop / Drop.
- **Interactive rebase** (Git): "Interactive Rebase from Here..." on a
  commit of the current branch lists it and the commits after it, newest
  first; each can be picked, reworded (with its message edited in place),
  squashed or fixed up into the commit below it, dropped, or moved up and
  down. "Reword...", "Squash into Parent..." and "Drop..." open the same
  dialog with that choice made. It warns when commits are already on a
  remote branch, refuses merges in the range or a branch that moved since
  the dialog opened, and stops on conflicts like any rebase (Continue /
  Skip / Abort in the banner). Messages are written by Katana (a squash
  keeps both messages, without git's comment block); other branches
  pointing into the range are not moved (`rebase.updateRefs` is off).
- Right-click menus: branches (Checkout, Merge into and Rebase the current
  branch, New Branch from here, Rename, Set / Change / Unset Upstream,
  Delete, Copy name; remote branches also Delete from Remote, which runs
  `git push <remote> :refs/heads/<branch>` after asking), remotes (Fetch, Prune,
  Copy URL, Manage Remotes, Remove), tags (Checkout, Delete, Copy name),
  stashes (Apply, Pop, Drop), and the section headers (New Branch, Add
  Remote, Stash Changes, Clear All Stashes). Destructive items confirm.
  Checking out a Git remote branch creates a local tracking branch instead
  of detaching HEAD; stash ids are verified before applying or dropping.
- Jujutsu: **Working Copy** and **Log** in place of Local Changes / All
  Commits, **Bookmarks** (New Change Here, Delete, Copy name), remote
  bookmarks under their remote, and the **Operation Log** in place of
  Stashes (jj has none), with Undo Last Operation.
- Jujutsu **operation log** (`jj op log`) with one-click **undo**.
- **File watcher**: each tab watches its repository and refreshes when files
  or repository state change (HEAD, the index, refs, merge/rebase state, jj
  operations), batched over 300 ms. Changes that only touch files git ignores
  (build output) do not refresh, and on Linux ignored directories such as
  `target/` and the object stores are not watched at all, which keeps setup
  fast and within inotify limits. Katana's own commands are not mistaken for
  outside changes. Automatic refreshes are silent: "Loading..." only shows
  for refreshes you start. Set `KATANA_FILE_WATCHER=0` to disable watching.
- **Polling fallback**: with the watcher running, the active tab is also
  refreshed once a minute as a safety net; without it (disabled, or the
  watch limit was reached) it refreshes every 5 seconds for Git and 30 for jj
  (`KATANA_AUTO_REFRESH_SECS` overrides both, `0` disables). Read-only Git
  queries run with `GIT_OPTIONAL_LOCKS=0`; manual refresh always reloads the
  selected commit/file diff, while automatic refreshes skip unchanged diffs
  using file mtime/size, ctime (Unix), a content hash for files up to 256 KiB
  and the git index mtime as a content signal. jj selection follows the
  stable change id when commit ids are rewritten.

### Sync & remotes
- Fetch / Pull / Push for Git; Fetch / Push for jj
  (`jj git fetch` / `jj git push`). Git fetches prune deleted remote branches
  unless `fetch.prune` is false; Pull rebases when `pull.rebase` is set and
  otherwise only fast-forwards.
- jj Push: a plain `jj git push` skips bookmarks the remote does not have,
  so when the working-copy change or its parent has one, Katana asks first
  (as `name@remote`; the remote is `git.push`, else `origin`, else the only
  remote), pushes it with `--bookmark` (creating and tracking it there, after
  tracking an existing untracked remote bookmark), then the other tracked
  bookmarks. Bookmark menus offer **Push '<name>'** (that bookmark only), and
  the commit menu **Push Change**, which pushes the change under a generated
  `push-<change id>` bookmark (`--change`).
- jj bookmarks: **Move Bookmark Here...** on any change (an existing
  bookmark moves, also backwards or sideways; a new name creates one), and on
  a bookmark **Move to Working Copy** / **Move to Parent of Working Copy**
  (where `jj commit` leaves the work) and **Rename...**; remote bookmarks
  **Track** / **Untrack**. Moves use change ids, so they follow rewrites.
- Git **Pull...** (next to Pull, or the palette): choose the remote and the
  remote branch to pull (the upstream first, else the branch of the same
  name) into the current branch, **Rebase instead of merge** (starts from
  `pull.rebase`) and **Stash and reapply local changes** (`--autostash`). A
  merge never stops for a message editor. The Pull button itself keeps its
  quick behavior: fast-forward only, or rebase when `pull.rebase` is set.
- Git **Push...** (next to Push, or the palette): push to another branch
  (`remote/branch`), **Force (with lease)**, **Include tags**
  (`--follow-tags`) and **Set as upstream**. When a push is rejected because
  the branch was rewritten (amend, rebase: the branch no longer contains the
  remote-tracking commit of where git pushed it), Katana offers to force that
  exact destination with a lease on the commit you last saw, plus
  `--force-if-includes`; a rejection caused by unfetched work gets no offer.
  Tags: **Push Tag** on a tag, **Push All Tags** on the Tags section (to the
  branch's push remote).
- **Remotes panel**: list remotes and URLs, add remote, remove remote
  (confirmation), fetch a single remote, prune remote-tracking refs, copy URL.
- **Credentials**: when git or ssh needs a user name, password, personal
  access token, key passphrase or host-key confirmation, Katana asks in a
  dialog (it is git's `GIT_ASKPASS`, and ssh's `SSH_ASKPASS` unless you set
  your own). The helper process reaches the app over a loopback socket with
  a per-run random secret. Katana never writes answers to disk: once sign-in
  succeeds git saves them with your credential helper, if one is configured;
  "Remember until Katana closes" keeps them in memory instead (forgotten when
  an operation reports an authentication failure). Cancelling fails the
  operation. Background auto-fetch never asks.
- Ahead/behind and upstream badges from `git status --porcelain=v2`.
- Operation results and errors appear as dismissible toast notifications and
  in the status bar.

### Submodules
Git submodules appear in the sidebar's **Submodules** section with their
state: not initialized, new commits (checked out at a different commit than
the repository records), modified, or untracked files. They are read from
`.gitmodules`, the index and each submodule's HEAD, without extra `git`
processes.
- Right-click a submodule: **Open Submodule** (also a double-click) opens it
  in its own tab; **Update** checks out the recorded commit; **Initialize and
  Update** clones one that is not initialized; copy its path or URL. The
  section's menu updates (or initializes) them all, as does the palette's
  **Update Submodules**. Updates run `git submodule update --recursive`.
- In Local Changes a changed submodule is tagged `submodule` and its diff
  shows the `Subproject commit` change (stage it like a file). Discard resets
  it: unstages the new commit and checks out the recorded one; edits inside
  the submodule are not discarded (open it for that).
- The Clone dialog clones submodules too unless you untick it.
- Commits made inside a submodule refresh the parent repository's view.
- Jujutsu has no submodule support, so jj repositories show none.

### Repository Settings
Sidebar entry (and palette command) for the repository's own settings,
stored in `.git/config` (`git config --local`) or jj's per-repository config
(`jj config set --repo`). Reset discards edits; Save writes only what changed.
- **Author & Signing**: author name and email (empty uses your global
  identity, shown as a hint), sign commits, and the signing key. An SSH key
  sets `gpg.format = ssh` (jj: `signing.backend = "ssh"`, else `"gpg"`); jj
  signing uses `signing.behavior = "own"`.
- **Remotes**: URLs, a connection test (`git ls-remote`), add and remove.
- **Workflow & Sync** (Git): prune on fetch (`fetch.prune`), rebase on pull
  (`pull.rebase`); for both: background auto-fetch every 5 minutes, quiet
  unless it starts failing (a Katana setting, `auto_fetch`).
- **Danger Zone**: rebuild Git's commit-graph file
  (`git commit-graph write --reachable --changed-paths`), and remove the
  repository from Katana (closes the tab; nothing on disk changes).

### History operations & repository management
- **Clone repository** dialog (`git clone`) and **Init repository** for Git or
  Jujutsu (colocated) in a chosen folder.
- Commit actions from the commit right-click menu and the command palette:
  - Git: Checkout (detached), create branch at commit, create tag,
    Cherry-pick, Revert, Merge into HEAD, Rebase current onto commit,
    Reset soft / mixed / hard (confirmed), Save commit as patch.
  - Jujutsu: Checkout (`jj new`), Edit, Abandon, Duplicate, New child change,
    Bookmark at selected commit, Tag, Save patch.
- **In-progress Git operations** (merge, rebase, cherry-pick, revert) are
  detected from the repository state and shown in a banner with **Continue**,
  **Skip** (rebase/cherry-pick/revert) and **Abort** (confirmed) actions after
  resolving conflicts.
- **Conflict editor** (Git and jj): selecting a conflicted file in Local
  Changes lists its conflicts with each side (and the base, with diff3 or
  jj's markers); each is resolved with a side, both sides (either order),
  the base, or text edited in place, then Save Resolution writes the file
  and marks it resolved (`git add`; jj resolves it when it next snapshots).
  "Use Ours/Theirs for File" (jj: Side 1/Side 2) takes one side for the
  whole file, which also handles binary files and deleted-by-one-side
  conflicts. Git's merge/diff3 markers and jj's diff, snapshot and git
  marker styles are read; jj files conflicted only through the merged
  parents are listed too.
- **Tags panel**: create tags and delete tags (confirmation).
- **Stashes** (Git): create, apply, pop, drop, clear all (confirmation).
- **Blame overlay** for the selected working-tree file (`git blame
  --line-porcelain` / `jj file annotate`) with line numbers, commit, author,
  date and content, highlighting uncommitted lines.
- **File history overlay**: commits touching the selected file (`git log
  --follow` / jj `files()` revset); clicking a commit jumps to it in History.
- **Command log overlay**: every `git`/`jj` command Katana executes, with
  timestamp, success/failure and captured output for the active repository.

### Interface
- Katana look and feel (see `assets/brand/ICON-README.md`): ink-dark
  surfaces, a vermilion accent for selection, focus and primary actions, and
  the washi/guard tones for text and identifiers. The 24 px Katana icon set
  (embedded SVGs tinted like `currentColor`) marks the sidebar entries, the
  current branch, sync and commit buttons, and conflict banners.
- Bundled IBM Plex Sans (UI) and Lilex (monospace) fonts, so rendering is
  identical on Linux and Windows.
- **Command palette** (`Ctrl+P`) with fuzzy-filterable commands, enabled
  states per backend, shortcut hints, arrow-key navigation and Enter to run.
- Overflow toasts for command output/errors, status bar with repo summary.
- Keyboard shortcut cheat sheet (`?` button).

### Scriptable UI control
For automation and deterministic tests, Katana can be driven by a simple
line-based command protocol (available in both GUI and test runs):

```sh
katana --script commands.txt          # run commands from a file
katana --control                      # read commands from stdin
katana --script commands.txt --script-quit
```

Each command prints exactly one JSON line on stdout:
`{"ok":true,"result":...}` or `{"ok":false,"error":"..."}`.

Example script:

```
open /path/to/repo
wait
section changes
select-file notes.txt
wait
state
message Fix the bug
stage notes.txt
commit
wait
state
quit
```

Supported commands:

| Area | Commands |
| --- | --- |
| Tabs / repos | `open <path>`, `open-dialog`, `clone <url> [dest]`, `init <path> [git\|jj]`, `close-tab [i]`, `tab <i>`, `tab-next`, `tab-prev` |
| Navigation | `section <history\|changes\|branches\|remotes\|tags\|stashes>`, `select-commit <i\|id>`, `select-next`, `select-prev`, `select-file <i\|path>`, `filter <text>`, `search [text]`, `search-clear`, `compare <a..b\|a...b>`, `compare-clear` |
| Composer | `message <text>`, `amend <on\|off>`, `commit`, `describe`, `jj-new`, `jj-squash`, `jj-undo` |
| Files | `stage <path>`, `unstage <path>`, `stage-all`, `unstage-all`, `discard <path>`, `restore <path>`, `conflict-choose <n> <ours\|theirs\|side k\|both\|both-reversed\|base\|edit text>`, `conflict-save`, `conflict-take <ours\|theirs>` |
| Remotes | `add-remote <name> <url>`, `remove-remote <name>`, `fetch-remote <name>`, `prune-remote <name>` |
| Refs | `checkout <branch>`, `checkout-detached <rev>`, `edit <rev>`, `abandon <rev>`, `create-branch <name>`, `create-branch-at <name> <rev>`, `create-bookmark <name> [rev]`, `create-tag <name> [rev]`, `delete-tag <name>`, `duplicate <rev>`, `new-child <rev>`, `rebase-i <rev>`, `rebase-action <row> <pick\|reword\|squash\|fixup\|drop>`, `rebase-move <row> <up\|down>`, `rebase-message <row> <text>` |
| History ops | `cherry-pick <rev>`, `revert <rev>`, `reset <rev> [soft\|mixed\|hard]`, `merge <rev>`, `rebase <rev>`, `continue-op`, `skip-op`, `abort-op` (`reset`/`rebase`/`abort-op` open a confirm dialog — follow with `dialog-confirm`) |
| Stashes | `stash-push [msg]`, `stash-apply [i]`, `stash-pop <i>`, `stash-drop <i>`, `stash-clear` |
| Inspection | `blame [path]`, `file-history [path]` (async — follow with `wait`), `command-log` |
| Sync | `fetch`, `pull`, `push`, `refresh`, `pull-dialog`, `pull-remote <name>`, `pull-branch <remote/branch>`, `pull-option <rebase\|stash>`, `pull-menu <remote\|branch\|close>` (then `dialog-submit`) |
| Palette | `palette-open`, `palette-query <text>`, `palette-select <i>`, `palette-run` |
| Dialogs | `dialog-submit [text]`, `dialog-confirm`, `dialog-cancel` |
| Instrumentation | `wait`, `state`, `quit` |

`wait` blocks the script until async work in the active tab settles (status,
branch, diff loading and git/jj operations). `state` dumps the complete UI
state as JSON: tabs, active tab, backend, loading/operation flags, section,
head/branch info, visible commits (with refs and working-copy flags), changed
files with staged/unstaged flags, branches/bookmarks, tags, stashes, jj
operations, selected commit/file, diff and detail line counts, filter and
composer text, overlay (palette items, open dialog entries, prompt/confirm
contents) and current toasts.

## Requirements

- **Rust** 1.100.1 (pinned by `rust-toolchain.toml`; GPUI requires it).
- **GPUI** is referenced from the local checkout at `../gpui`:
  `gpui = { path = "../gpui/crates/gpui" }` and
  `gpui_platform = { path = "../gpui/crates/gpui_platform", ... }`.
- `git` in `PATH` for Git repositories.
- `jj` in `PATH` for Jujutsu repositories (jj 0.48+ used for development).

### Linux

System packages (Debian/Ubuntu):

```sh
sudo apt install build-essential pkg-config libfontconfig-dev \
  libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev \
  libvulkan1
```

Wayland and X11 backends are both enabled; GPUI selects Wayland when
`WAYLAND_DISPLAY` is set, otherwise X11.

#### Installing

```sh
script/install-linux.sh                   # build, install to ~/.local
cargo build --release && sudo script/install-linux.sh --no-build --prefix /usr/local
script/install-linux.sh --binary path/to/katana   # install a prebuilt binary
script/install-linux.sh --no-build        # install existing target/release/katana
script/install-linux.sh --uninstall [--prefix DIR]
```

The script installs `bin/katana`, `share/applications/katana.desktop` (with
`Exec` pointing at the installed binary) and the hicolor icons under the
prefix, records them in `share/katana/install-manifest` so `--uninstall`
removes exactly those files, and refreshes the desktop and icon caches
(including Plasma's). `DESTDIR` is honoured for staged packaging installs.

#### Desktop entry and icon

On X11 the window icon is set directly. Wayland compositors look the icon up
through the desktop entry matching the `katana` app id. When Katana runs
without being installed (e.g. `cargo run`), it writes its own marked entry
(pointing at the running binary) and icons under `$XDG_DATA_HOME` (default
`~/.local/share`) and refreshes Plasma's application cache. Once an unmarked
entry exists, from the install script or a package, in the user's data dir or
any `$XDG_DATA_DIRS` directory, it writes nothing and removes its own stale
entry, which would otherwise shadow a system-wide install. Set
`KATANA_NO_DESKTOP_ENTRY=1` to skip this entirely.

### Windows

Git Bash / MSYS or any environment with `git` and `jj` on `PATH`. The UI uses
only cross-platform GPUI APIs, bundled fonts, and `std` file/process APIs.
Helper processes (`git`, `jj`) are spawned with `CREATE_NO_WINDOW`, so no
console windows flash while refreshing. Paths (including `~/` expansion in
the open dialog) handle Windows conventions. `build.rs` embeds
`assets/brand/katana.ico` as icon resource 1, which Explorer, the taskbar and
the window class use (this needs `rc.exe` from the Windows SDK, so building
on Windows; cross-builds from Linux skip it).

### Testing the Windows build under Wine

`script/windows-wine.sh run [ARGS...]` cross-builds `katana.exe` with
`cargo-xwin` and runs it under Wine in its own prefix (`target/wine/prefix`).
It fetches GPUI's published D3D11 shaders (verified by checksum) and a portable
MinGit, and builds against a patched GPUI copy that works around Wine's missing
Direct Manipulation and font-set matching (`script/wine/gpui-wine.patch`). The
real checkout and `Cargo.lock` are not modified. Repository paths use Wine's
drive mapping, for example `Z:\home\you\src\repo`. This is for smoke-testing
only; Wine is not a supported platform.

## Build & run

```sh
cargo run --release                    # opens the current directory's repo
cargo run --release -- ~/src/repo-a ~/src/repo-b
cargo run --release -- --script demo.script

# Smaller builds (slower to compile):
cargo build --profile release-lean     # same speed, about 12% smaller
cargo build --profile release-small    # optimized for size, aborts on panic
```

Other flags: `--control`, `--script-quit`, `-V/--version`, `-h/--help`.

### Settings

Preferences are stored as JSON in `settings.json` in the platform config
directory: `$XDG_CONFIG_HOME/katana/` (default `~/.config/katana/`) on Linux,
`%APPDATA%\Katana\` on Windows and `~/Library/Application Support/Katana/` on
macOS. `KATANA_CONFIG_DIR` overrides the directory. Current keys:

| Key | Values | Default |
|-----|--------|---------|
| `detail_position` | `"right"` or `"bottom"` | `"right"` |
| `detail_width` | details panel width when docked right (px) | `560` |
| `detail_height` | details panel height when docked at the bottom (px) | `340` |
| `restore_session` | reopen the last session's repositories at startup | `true` |
| `detail_tab` | `"details"`, `"changes"` or `"files"` | `"details"` |
| `diff_view` | `"unified"` or `"side-by-side"` | `"unified"` |
| `render_markdown` | render commit message bodies as Markdown | `true` |
| `load_avatars` | fetch author avatars from Gravatar (GitHub for no-reply addresses); `false` shows initials only | `true` |
| `auto_fetch` | repositories (paths) fetched in the background every 5 minutes; set from Repository Settings | `[]` |
| `splits` | sizes of resized panes: `sidebar`, `composer` (px), `commit_changes`, `commit_files`, `working_files`, `stash_files` (fraction) | defaults |

The app writes the file when you change a setting; unknown keys are kept.

### Session

Katana remembers which repositories were open, in tab order, and which tab
was active, and reopens them on the next start. The list is saved whenever a
tab is opened, closed or switched, so it survives crashes too. It lives in
the state directory, not with the preferences: `$XDG_STATE_HOME/katana/session.json`
(default `~/.local/state/katana/`) on Linux, `%LOCALAPPDATA%\Katana\` on
Windows, `~/Library/Application Support/Katana/` on macOS.

At startup the saved tabs come first. Repositories named on the command line,
or the current directory's repository when none are named, are added after
them (an already-open one is just activated) and the last of them becomes
the active tab. Repositories that no longer exist are skipped with a notice.
Script and control mode (`--script`, `--control`) neither restore nor save
the session.

### Git startup and history cache

Loading a Git repository (opening a tab, every refresh, and the snapshot
after an operation) reads history, branches, tags, stashes, remotes and
working tree status in process with `gix`, so it starts no `git` processes:
these are slow to start on Windows. The history is `git log --date-order` for
the newest 600 commits, computed with Git's own algorithm over the newest
1,200 commits, so it needs no commit-graph and never walks the whole history;
it differs from Git only when commit dates are skewed across that window.
Git (the CLI loader) still handles what gix does not: conflicts, renames,
mode changes, submodules, sparse indexes, intent-to-add entries, URL
rewriting (`insteadOf`), shallow repositories and encoded commit messages.
Writes and patches always use Git. Both loaders list individual untracked
files, matching `git status -uall` even if `status.showUntrackedFiles` is set
to `no`.

`KATANA_TRACE_LOAD=1` logs every load to stderr: time to the first rows,
time to the full snapshot, which loader ran (and why gix was not used), and
how many helper processes it started. To compare the two loaders on your own
repositories, run
`KATANA_PARITY_REPOS=/path/a:/path/b cargo test --release parity_on_real_repositories -- --ignored --nocapture`
(`;`-separated on Windows); it fails on any difference and prints timings.

When a Git tab opens, Katana shows the last known commits while Git reads
the current history and repository status. Branch labels and tags appear
once the live data arrives. File line counts load when you open Changes.

Each worktree caches up to 600 commit summaries (4 MiB maximum), including
author names, emails, timestamps, commit IDs and ref names. The cache is
stored in `%LOCALAPPDATA%\Katana\cache\history` on Windows,
`$XDG_CACHE_HOME/katana/history` (default `~/.cache/katana/history`) on Linux
and `~/Library/Caches/Katana/history` on macOS. With `KATANA_CONFIG_DIR` set,
it lives in `cache/history` under that directory. You can delete this folder
with Katana closed to clear all history previews. Katana also removes
previews unused for 30 days when it next opens a Git repository. When reading
settings, session data, or history, Katana cleans up temporary files from
interrupted writes after 24 hours.

### Versioning

Katana is in beta: the Cargo version is a pre-release (`0.1.0-beta.1`). Each
build also carries a build number, shown with the version in the window title
and next to the brand in the tab bar (`Katana 0.1.0-beta.1 (build 8)`), and
with the commit in `katana --version`. `build.rs` takes the build number from
`git rev-list --count HEAD`; set `KATANA_BUILD_NUMBER` (and optionally
`KATANA_COMMIT`) to override it, e.g. in CI or when building without `.git`.
Windows builds also embed it in the exe's version resource, flagged as a
pre-release.

## Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+P` (Cmd+P on macOS) | Command palette |
| `Ctrl+R` | Refresh active repository |
| `Ctrl+T` | Open repository (new tab) |
| `Ctrl+W` | Close current tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+1` … `Ctrl+9` | Jump to tab |
| `↑` / `↓` | Previous / next commit |
| `Ctrl+Enter` | Commit |
| `Esc` | Close palette / dialog |
| `Ctrl+Q` | Quit |
| `Ctrl+A`, `Ctrl+C`, `Ctrl+X`, `Ctrl+V` | Select all / copy / cut / paste in text fields |
| `Shift+←/→/↑/↓` | Extend selection in text fields |
| `Backspace`, `Delete`, `←/→`, `Home/End`, `Enter` | Text editing (Enter inserts newline in composer) |

## SourceGit feature parity

Compared against [`sourcegit`](../sourcegit) (a mature Git GUI client). Katana
adds Jujutsu support beyond SourceGit and covers its core workflow; the table
below tracks the remaining gaps honestly.

| SourceGit feature | Katana status |
| --- | --- |
| Multi-repository tabs, command palette, keyboard shortcuts | Done (plus native Jujutsu support) |
| Clone repository | Done (`git clone` dialog + script) |
| Init repository | Done (Git and colocated jj) |
| Fetch / Pull / Push | Done (Git; jj fetch/push). No push options/force/upstream dialogs yet |
| Remotes: list, add, remove, fetch, prune | Done (Git: fetch/prune/remove; jj: list/add/remove/fetch) |
| Commit history, visual commit graph, ref badges | Done |
| Commit search | Yes: live filter over loaded commits; Enter searches all history by message, author, path and content |
| Branch management (create/checkout/delete) | Done; no rename/branch description/upstream config |
| Create branch at commit | Done |
| Tags (create/delete/display/push) | Create/delete/display done; push tag not yet |
| Stashes (push/apply/pop/drop/clear) | Done for Git; jj uses cherry-pick-style working copy instead |
| Amend / commit | Done (message box + Amend toggle, Ctrl+Enter) |
| Cherry-pick / Revert / Reset (soft/mixed/hard) | Done (all resets confirmed) |
| Merge / Rebase | Merge and rebase done with in-progress banner, Continue, Skip (rebase/cherry-pick/revert) and confirmed Abort; built-in conflict editor (Git and jj) |
| Checkout commit (detached) | Done (Git); jj uses Edit |
| Save patch | Done (`git show`/`jj diff` written to file). Applying patches and per-file export not yet |
| Diff viewer | Done with line numbers/colors; no side-by-side or image diff |
| Blame | Done overlay (`git blame --line-porcelain`, `jj file annotate`); no revision picker/goto-line |
| File history | Done overlay (`git log --follow`, jj `files()`); jumps to commit on click |
| Revision compare / branch diff | Yes: two revisions (`a..b`) or since the branch point (`a...b`), commits and combined diff |
| Git command logs | Done overlay (in-memory last 500 commands with output) |
| Interactive rebase | Yes: reword, squash, fixup, reorder and drop (linear history) |
| Reword / squash other commits | Partial: amend HEAD (Git), jj squash working copy (`jj squash`) |
| Submodules | Yes: list, initialize/update, open, reset to the recorded commit |
| Worktrees | Not yet |
| Archive | Not yet |
| Assume unchanged / cleanup | Not yet |
| Bisect | Not yet |
| GitFlow | Not yet |
| Git LFS | Not yet |
| Issue links / custom actions | Not yet |
| AI commit message / conventional commit helper | Not yet |
| Workspaces (repository groups) | Partial: open tabs are restored between runs; no named groups |
| Preferences / themes / localization | Partial (layout settings file; fixed dark theme, bundled English UI) |
| Auto-refresh | File watcher (refreshes on outside changes, ignores git-ignored files), plus a polling fallback |
| External tools / create PR | Not yet |
| Jujutsu support (not in SourceGit) | Done: log/change ids, bookmarks, describe/commit/new/squash/undo/edit/abandon/duplicate/new-child, operation log, tags, remotes, blame, file history |

## Architecture

```
src/
  main.rs           entry point, CLI flags, fonts, keybindings, window icon
  desktop_entry.rs  Linux desktop entry and icon install (Wayland app icon)
  app.rs            KatanaApp shell: tabs, overlays, palette, dialogs, toasts
  app_render.rs     top-level rendering (tab bar, welcome, overlays, toasts)
  repo_view.rs      per-repository entity: state, async load/ops, events, dialogs
  repo_render.rs    toolbar, status bar, graph painting, diff rows, menus
  sidebar.rs        Fork-style sidebar (views, filter, tree)
  sidebar_tree.rs   sidebar tree model (branch folders, remotes, tags, stashes)
  repo_sections.rs  History + Changes/composer views
  repo_panels.rs    Branches/bookmarks, Tags, Stashes/Operations views
  script.rs         scriptable UI control (`--script` / `--control`)
  diff.rs           unified diff parser + commit graph lane layout
  ui/               text editor entity, styled inputs, embedded icon set
  vcs/              Git (gix and CLI) and Jujutsu (CLI) backends, models, ops
  theme.rs          color palette (Ink, Paper, Vermilion, Guard)
  settings.rs       persisted preferences (settings.json)
  context_menu.rs   commit right-click menu definition (shared with scripts)
  commit_panel.rs   details panel tabs: Details, Changes, Files
  file_tree.rs      commit file tree model and file-content classification
  markdown.rs       commit message Markdown: parser model and renderer
  watcher.rs        repository file watcher (event classification, watches)
  split_view.rs     resizable two-pane layout used by every split
  session.rs        open tabs saved and restored across runs (session.json)
assets/brand/       icon system, app icon and its generator (build.mjs)
packaging/          Linux desktop entry template
script/             install-linux.sh, windows-wine.sh (Wine smoke test)
```

All VCS work runs on GPUI background executors; results are applied back on
the UI thread with generation counters to discard stale loads. There is no
blocking I/O on the UI thread.

## Tests

```sh
cargo test
```

- Unit tests (45) cover the diff parser (including hunk headers with arrows,
  `--`/`++` content and combined merge diffs), commit graph layout, timestamp
  formatting, credential redaction, name/rev validation, command lock/timeout
  classification, session/process-group timeout cleanup, partial output
  retention, jj selection preservation, repository detection, Git
  porcelain v2 `-z` status/ref/remote/blame parsers (40- and 64-char hashes), jj
  log/summary/annotate/remote parsers and revset quoting, and full Git + jj
  backend roundtrips against isolated temporary repos (staging, commit, stash
  identity, merge/cherry-pick conflict detection/abort/continue/skip, rename
  unstage/discard, remote tracking checkout, cherry-pick, reset/revert,
  branch/tag/remote management, clone/init, blame, file history).
- `tests/script_ui.rs` (5 integration tests) spawns the real application binary,
  drives it through the JSON script/control protocol (opening repos, selecting
  files, staging, committing, tags/remotes/commit ops, clone/init, blame/file
  history/command-log overlays, merge-conflict abort confirmation, refreshing a
  modified file's diff after an external edit, confirming quit while a hook is
  running, palette queries, tabs, dialogs), and asserts on the resulting UI
  state and real git history. Skipped automatically when no
  display server is available.

## Notes / limitations

- Commands run non-interactively: stdin is closed, `GIT_TERMINAL_PROMPT=0`,
  editors are disabled, and each child starts in its own session with no
  controlling terminal (`setsid`), so terminal prompts fail immediately rather
  than stalling. The user's ssh configuration (`core.sshCommand`, `GIT_SSH`,
  bundled ssh) is left untouched; ssh can still use a configured GUI askpass
  helper or fails immediately when none is available. Timeouts are separate
  for read commands (`KATANA_READ_TIMEOUT_SECS`, default 120s) and
  mutating/network commands (`KATANA_WRITE_TIMEOUT_SECS`, default 3600s); set
  a variable to `0` to disable that timeout. On Unix, timeouts send SIGTERM
  first with a short grace period, then SIGKILL the whole process group; on
  Windows each child starts suspended inside its own job object, and a timeout
  terminates the job (there is no graceful equivalent for console processes).
  Jobs are not kill-on-close, so helpers git leaves running on purpose
  (fsmonitor daemon, credential caches) survive normal completion. Partial
  output is retained if a helper keeps a pipe open. Quitting with a running
  operation asks for confirmation, names the running work, and quits by itself
  once that work finishes. On quit, read-only helpers are killed immediately
  while mutating commands get SIGTERM with a grace period (Linux also uses a
  SIGTERM parent-death signal). Credentials come from configured helpers/tokens;
  URL userinfo is redacted in the command log, remotes panel/copy, script state
  and error messages. Only local mutations and `git status` take the per-repo
  command lock; read-only diffs/logs and fetch/push do not block the tab.
- Advanced Git features not yet implemented (worktrees, LFS, bisect, GitFlow, archives,
  image diff, preferences/themes) are
  tracked in the parity table above.
- Jujutsu has no staging area; Katana presents jj's working-copy diff and
  describe/commit/new/squash/undo workflow instead of index operations.
- Conflicted files/commits are surfaced in the UI and Git merge/rebase/
  cherry-pick/revert can be continued or aborted from the banner; conflicts
  in the working copy are resolved in the conflict editor (jj conflicts in
  other commits need `jj new`/`jj edit` onto them first).
- No configuration file or persistence yet; tabs start fresh on each launch.
