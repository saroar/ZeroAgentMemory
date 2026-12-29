# ZeroAgentMemory local dashboard

Open a project, inspect what each agent wrote, search and edit the memories you own, or explore links in three dimensions. The dashboard runs only for a local browser session. It uses the same local Rust executable as the command line.

## Start

You need a current desktop browser, Python 3.11 or newer, and a working ZeroAgentMemory CLI. Everything else is included. No package install, build, container, account, network access or login task is required for the dashboard.

**Upgrading an older store?** Opening a project can run an automatic database migration through the CLI. Before using a newer executable, close all clients and make a private offline copy of the complete store folder. The dashboard opens Projects when several default folders are available. Opening Projects checks counts in local stores.

Use the [setup wizard](../README.md#set-up-automatic-project-memory) for new installations. Once installed, reopen from the checkout with `./viewer/dashboard.sh` or on Windows with `py -3 -I -B -S .\viewer\dashboard.py`. Choose **Projects → Set up agents** to make changes. Use `--setup` to open the wizard directly.

### What setup changes

| Platform | Private application folder |
| --- | --- |
| macOS | `~/Library/Application Support/ZeroAgentMemory` |
| Linux | `~/.local/share/ZeroAgentMemory` |
| Windows | `%LOCALAPPDATA%\ZeroAgentMemory` |

Use a local, private user profile. Windows helper files inherit access permissions from their directory. Keep these files outside synchronized folders. The wizard installs a copy of the trusted executable under `bin`, stores the [portable choices](setup.example.json) in `setup.json` and puts selected hooks under `automation`. To upgrade, close your clients, back up your data and repeat setup with the new `--binary` path. Repeat setup after changing Python installations.

The wizard edits only the selected account's managed command entries in `~/.codex/hooks.json` and `~/.claude/settings.json`. It can reformat those JSON files. It leaves unrelated entries intact and saves original files under `setup-backups` before replacement. Backups may contain secrets. Compare them privately if you need to recover settings. Setup does not grant client trust or change client security policies.

For each selected agent, `SessionStart` can recall recent project notes, `UserPromptSubmit` can archive an opted-in prompt, and `Stop` can save eligible outcomes and an opted-in final reply. A session must start inside the chosen folder in a project. The nearest Git repository or the first folder under the projects folder supplies the project identity. A session that moves into another project cannot write its notes there. Start fresh after connecting. A resumed conversation that began before installation can be skipped.

### If a connection is missing

- Open **Set up agents** again. “Configured” means the commands are present. Check client trust, hook settings and project permissions in the client. A disabled or unsupported client cannot send events.
- Use default client configuration folders. Custom `CODEX_HOME` and `CLAUDE_CONFIG_DIR` paths, linked settings, duplicate JSON keys and unsupported hook layouts can block installation. Correct the settings or leave that client unselected. Keep backups private.
- Choose a visible, unlinked projects folder inside your home, using the exact folder spelling. On Windows, use ordinary drive-letter paths and a shell that accepts the displayed command. The Windows launcher targets cmd or Git Bash.
- To disconnect, uncheck an agent, apply and restart it. Hooks run on demand. Removing both leaves saved memories, files and recording choices available for future use.

### Replacing a project folder

Hooks remember the directory identity when they first handle a project or a recording choice. Replacing the project or its Git metadata can pause hooks. This prevents a different checkout from silently receiving earlier notes or recording preferences. The dashboard and old imports still use the path. Review existing data, especially after an upgrade from a path-only installation. Use a new folder for an unrelated project.

Only if the replacement is the **same project** and should inherit both notes and recording choices, run the installed helper with an absolute project path. Substitute your [application folder](#what-setup-changes) for `APP`. Use `py -3` in place of `python3` on Windows.

```sh
python3 -I -B -S "$APP/automation/memory.py" reassociate "$HOME/Developer/Example" --reuse-notes-and-consent
```

### Open a single store

For a single existing CLI store, use the same labels you used when you initialized it. The launcher accepts absolute paths. For instance, on Linux or macOS you can use the release binary in this checkout and the existing demo store.

```sh
host="$(rustc -vV | sed -n 's/^host: //p')"
"$PWD/viewer/dashboard.sh" --binary "$PWD/target/$host/release/zeroagentmemory" \
  --store "$HOME/.zeroagentmemory-demo" --workspace demo --project notes
```

On Windows use PowerShell with Python 3.11 or newer. Point these example paths at your local checkout, binary and initialized store.

```powershell
py -3 -I -B -S C:\src\ZeroAgentMemory\viewer\dashboard.py --binary C:\tools\zeroagentmemory.exe --store C:\memory\demo --workspace demo --project notes
```

Use `--no-open` to print the private launch link instead of opening a browser automatically. Keep the link private. The launch key is in the URL fragment and is removed from the address bar when the page loads. Bookmarks will not start the dashboard. Launch it again for a new session.

## Bring in previous sessions

Use your account’s default data location and the folder selected in setup. Launching with a manual store, a different data home or an explicit --developer path disables history import. Nothing scans history on launch.

1. Choose **Projects → Import history → Scan history** for all projects, or **Sessions → Import history** for the selected project.
2. Review the project, client, date and extracted sentences. Narrow the list by agent or search for a folder, phrase or model. Check the sessions to copy, then choose **Import selected**. Each batch accepts up to 2,000 sessions.
3. Open a project to see its graph. **Sessions** includes both imported summaries and new rolling summaries. Search matches the saved extracts. The date at the front of an imported title is the original session date in UTC. The updated time reflects the import.

The local reader uses Claude Code project logs and Codex session files, with a read-only fallback to Codex’s indexed final replies. It uses actual working directories, skips background jobs and sessions spanning multiple known projects, and never assigns an unmatched folder by guessing its name. A missing folder, unsupported log, incomplete reply or lack of a safe extract can leave a session out. Current path ownership matters. A new repository at an old project path can inherit that path’s history. Check the preview before importing.

The local filter selects up to four short statements from final replies. It can miss context or include outdated conclusions. Imported summaries are ordinary searchable project memory accessible to connected agents. No AI service receives the history for summarization. The importer takes a verified backup before adding summaries to an existing store. Repeating a scan skips unchanged sessions. If a conversation resumed with new completed turns and the original answers still match, a new preview can refresh its previously imported summary. The importer skips manually edited summaries. Deleting a summary makes the original eligible again.

### Optional private questions and answers

In **Conversations → Import conversations**, review one project and select the sessions you want. Type **IMPORT** to copy available user prompts and completed answers. This separate operation works with future recording turned off. To capture new exchanges, choose **Enable recording** in the project and type **RECORD**. These are independent choices.

The **Recording** column describes future capture. The **Conversations** column counts existing private files, including those for projects where recording is off. With connected agents, **Projects → Developer default** (or your chosen folder name) lets you type **RECORD ALL** to cover current and future projects. Type **STOP** to disable the default. Explicit choices inside individual projects take priority in both cases. Start a fresh session in the project folder for a clean boundary.

For three-dimensional browsing, choose **Projects → With sessions** or **With conversations**, select a project and choose **3D graph**. A session is a summary. Select one and choose **View conversation** when a matching archive exists. The conversation graph uses dates, agents, and available model labels. Select a conversation node to load its messages. **List view** returns to the current page. The filter works on one page at a time.

The transcript reader excludes tool output, hidden reasoning and attachments. It can redact messages, skip interrupted turns or omit prompts the client did not retain. Large sessions are bounded and may contain only recent turns. A model attached to an answer is shown next to the reply. A **Thread setting** means only the Codex thread’s model was available. It cannot establish which model answered that turn. **Model unknown** means the client supplied no usable label.

Private archives are plaintext files stored separately from project memory. They are never automatically recalled or indexed for search. Redaction is best effort. A person with access to your account or backups could read sensitive messages. Existing archives are preserved, including when you disable recording. When a session has new replies, a later confirmed import can append them only if the stored bytes match the beginning of the new archive. Otherwise the file is left alone. The model filter uses labels in the last 16 KiB of each file on the current page. Open a conversation to inspect individual replies.

## Use

- **Projects** — browse folders, compare counts and open a project. The upper-left picker also switches projects. Setup starts with the Developer folder in your home directory. You can change this in Set up agents. Visible folders and their direct child Git repositories appear separately. Only matching folders appear. Deeper repositories discovered during a summary import also appear here. Open other stores with the single-store options. Creating the first memory initializes a missing project store. Custom discovery roots use path-derived keys. Use the single-store options for an existing store with different labels.
- **Memory graph** — drag to orbit, scroll or pinch to zoom, and select a memory to inspect it. Click a type, tag or author to filter the list. Use Reset view to return home. The graph covers up to 100 records per page. Edges connect actual metadata, with a limited number of tag hubs to keep the graph legible. Proximity does not imply semantic similarity. The intro settles, Orbit is optional, and reduced motion is supported.
- **Memories** — search the selected project, filter by type, and narrow the current page by author. Use the right panel to edit or view revisions. Automatic notes are read-only for editing so agent updates keep working. Write a separate note for a correction. Type DELETE to permanently remove a selected memory and its revisions. Backups and conversation files remain separate. Viewing a record can update its access timestamp.
- **Sessions** — inspect rolling summaries created by compatible local agent hooks. The viewer itself does not monitor chats. Open it again after a session to see what was stored. New database changes are checked periodically while the page is visible.
- **Conversations** — connected agents can record future prompts and final replies after a project or folder opt-in. Type RECORD to enable it. Previously stored transcripts remain when disabled. The dashboard pages through up to 100 files at a time and shows up to 512 KiB and 1,000 messages per page. Archive status, controls and transcripts are unavailable for manual stores. Treat all local text as sensitive, including screened records.
- **Settings** — choose System, Light or Dark, check usage and make a verified database snapshot. System follows the browser’s color scheme. The theme is stored in the local data home across launches. Backups are private files in the data home’s backups directory. They include history and exclude conversation archives. Use the [operator guide](../OPERATIONS.md) for a restore.

## Stop and privacy

**Quit dashboard** stops this launch for all its tabs. Closing the last connected tab normally ends it after a three-second grace period. Browser crashes, lost close events and suspended tabs can take up to 150 seconds from the last heartbeat. With no successful connection it exits after 75 seconds. In-flight database work can finish first. You can also use Control-C in the launching terminal. Existing AI clients remain independent.

The server listens only on 127.0.0.1 at an automatically assigned port. It serves a fixed set of bundled files and checks the host, origin and launch key for API calls. The page uses no external scripts, fonts or analytics. Anyone with your launch key or control over your browser or account may be able to access local memory. Use a trusted browser profile and trusted executables. Viewing the dashboard can expose notes to browser extensions.

## Verify with disposable data

```sh
ZAM_BINARY="/absolute/path/to/zeroagentmemory" python3 -B -S -m unittest discover -s "$PWD/viewer" -v
```
