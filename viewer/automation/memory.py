"""User-scoped bridge to project-scoped local memory."""
import argparse
import json
import os
from pathlib import Path
import sys

# Launched with Python -I -B -S. Only import helpers beside this private script.
sys.path.insert(0, str(Path(__file__).resolve().parent))
import archive
import project
import summaries


def process(client, event):
    name = event.get('hook_event_name')
    session = event.get('session_id')
    if (client not in project.CLIENTS or not isinstance(session, str) or not session
            or len(session) > 256 or event.get('agent_id') or event.get('agent_transcript_path')
            or name not in ('SessionStart', 'Stop', 'UserPromptSubmit')):
        return {}
    # A hook left behind after its client was removed from setup does nothing.
    folder, clients = project.settings()
    if folder != project.DEVELOPER or client not in clients:
        return {}
    root = project.root_for(event.get('cwd'))
    if root is None:
        return {}
    if client == 'claude':
        launch = os.environ.get('CLAUDE_PROJECT_DIR')
        if launch and project.root_for(launch) != root:
            return {}
    store = project.Store(root, client)
    sid = project.digest(client + '\0' + session)
    # Pin a client session to its starting project. Fail closed if started elsewhere.
    path = project.private(project.HOME / 'bindings') / sid
    # Don't adopt pre-existing or migrated conversations on resume or compaction.
    fresh = name == 'SessionStart' and event.get('source', 'startup') in ('startup', 'clear')
    if not fresh and not path.exists():
        return {}
    key = store.key.encode('ascii')
    with project.locked_file(path) as fd:
        bound = project.read_at(fd, 100)
        if fresh and not bound:
            project.write_at(fd, key)
            bound = key
        if bound != key:
            return {}
        if name == 'SessionStart':
            return summaries.recall(store)
        try:
            archive.append(store, sid, event)
            parts = root.relative_to(project.DEVELOPER).parts
            if len(parts) > 2 or any(p.startswith('.') for p in parts):
                pointer = project.private(project.HOME / 'history-roots') / store.key
                with project.locked_file(pointer) as out:
                    if os.fstat(out).st_size == 0:
                        project.write_at(out, str(root).encode('utf-8'))
        finally:
            if name == 'Stop':
                summaries.remember(store, sid, event.get('last_assistant_message'))
    return {}


def hook(client):
    try:
        # Never read transcript paths, tool output, environment dumps or history.
        raw = sys.stdin.buffer.read(2_097_153)
        if len(raw) > 2_097_152:
            return {}
        with project.locked_file(project.HOME / 'locks' / 'setup-v1', shared=True):
            return process(client, json.loads(raw))
    except Exception:
        return {'systemMessage': 'Project memory skipped an event. Check setup and project identity in the dashboard guide.'}


def operator():
    parser = argparse.ArgumentParser(description='Inspect a project or change its local conversation archive.')
    parser.add_argument('action', choices=['status', 'reassociate', 'archive-on', 'archive-off', 'recent',
                                           'archive-default-status', 'archive-default-on', 'archive-default-off'])
    parser.add_argument('directory', nargs='?')
    parser.add_argument('--reuse-notes-and-consent', action='store_true')
    args = parser.parse_args()
    try:
        project.settings()
    except (OSError, ValueError, RuntimeError):
        parser.error('Setup is missing, invalid or not private. Run the installer again.')
    if args.action.startswith('archive-default-'):
        if args.action != 'archive-default-status':
            with project.locked_file(project.private(project.HOME / 'locks') / 'setup-v1'):
                root, clients = project.settings()
                if not clients or (args.directory is not None and Path(args.directory) != root):
                    parser.error('Project settings changed. Restart the dashboard.')
                archive.configure(None, args.action == 'archive-default-on')
        print(json.dumps({'enabled': archive.developer_default()}))
        return
    root = project.root_for(os.getcwd() if args.directory is None else args.directory)
    if root is None or (args.directory is not None and Path(args.directory) != root):
        parser.error(f'Use an absolute, non-symlink project path under {project.DEVELOPER}.')
    if args.action == 'reassociate' and not (args.directory and args.reuse_notes_and_consent):
        parser.error('Reusing history and recording preferences requires an explicit project path and --reuse-notes-and-consent.')
    store = project.Store(root, 'codex', reassociate=args.action == 'reassociate')
    with store.lock():
        if args.action == 'recent':
            print(json.dumps(summaries.recall(store), ensure_ascii=False, indent=2))
            return
        if args.action in ('archive-on', 'archive-off'):
            archive.configure(store, args.action == 'archive-on')
        recording = archive.enabled(store)
        print('Project', root)
        print('Memory', store.path)
        print('Conversation archive', 'on' if recording else 'off')
        if recording or archive.archive_path(store).exists():
            print('Archive location', archive.archive_path(store))
        if args.action == 'status':
            print('Saved records', store.run('status')['stats']['total'] if store.exists() else 0)
        if args.action == 'archive-off':
            print('Existing archive files are retained.')


if __name__ == '__main__':
    os.umask(0o077)
    # Isolated mode ignores PYTHONUTF8, and Windows pipes default to a legacy code page.
    for stream in (sys.stdout, sys.stderr):
        stream.reconfigure(encoding='utf-8', errors='replace')
    if len(sys.argv) == 2 and sys.argv[1] in project.CLIENTS:
        print(json.dumps(hook(sys.argv[1]), ensure_ascii=False))
    else:
        try:
            operator()
        except Exception as error:
            sys.exit(f'Memory command failed ({type(error).__name__}).')
