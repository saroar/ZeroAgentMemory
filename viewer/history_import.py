"""Local, opt-in history import. Previews never contain transcript text."""
from __future__ import annotations

from collections import Counter, defaultdict
from datetime import datetime
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import time
from typing import Iterator

from backend import Backend, Target, Problem, _is_repo, _lstat, _owned, _read_tail, MAIN_KEY, MAIN_NAME, WORKSPACE
import history_reader
import summary_filter as screen


def digest(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()[:48]


def identify(b: Backend, value: str) -> Target | None:
    """Match the live hooks. Never use an encoded folder name as identity."""
    if not isinstance(value, str) or not value:
        return None
    try:
        path = Path(value)
        parts = path.relative_to(b.developer).parts
        if not parts or parts[0].startswith('.') or '..' in parts or any(p.lower()=='.git' for p in parts):
            return None
        if path.resolve(strict=True) != path or not path.is_dir():
            return None
        while path.parent != b.developer:
            if _is_repo(path):
                break
            if _lstat(path / '.git') is not None:
                return None
            path = path.parent
        name = path.relative_to(b.developer).as_posix()
        key = MAIN_KEY if path == Path.home()/'Developer'/MAIN_NAME else 'p-' + digest(str(path))
        return Target(key, name, path, b.home/'projects'/key, WORKSPACE, key)
    except (ValueError, OSError, RuntimeError):
        return None


def saved_roots(b: Backend) -> Iterator[Target]:
    folder = b._folder('history-roots', mask=0o077)
    if folder:
        for path in folder.iterdir():
            if not re.fullmatch(r'p-[a-f0-9]{48}', path.name):
                continue
            try:
                raw = _read_tail(path, 4096)
                target = identify(b, raw[0].decode()) if raw and not raw[1] else None
                if target and target.key == path.name:
                    yield target
            except (OSError, UnicodeError, Problem):
                continue


def private_write(path: Path, data: bytes, replace: bool = False, stamp: float | None = None) -> None:
    """Publish only complete, private files. Never overwrite an archive."""
    tmp = path.parent / ('.viewer-' + secrets.token_hex(16))
    with os.fdopen(os.open(tmp, os.O_CREAT | os.O_EXCL | os.O_WRONLY | getattr(os,'O_BINARY',0), 0o600),'wb') as fh:
        try:
            fh.write(data)
            fh.flush()
            os.fsync(fh.fileno())
        except OSError:
            fh.close()
            tmp.unlink(missing_ok=True)
            raise
    try:
        if stamp is not None:
            os.utime(tmp, (stamp, stamp))
        if replace:
            os.replace(tmp, path)
        else:
            os.link(tmp, path)
    finally:
        tmp.unlink(missing_ok=True)


@contextmanager
def project_lock(b: Backend, key: str) -> Iterator[None]:
    path = b._make_folder('locks') / key
    _owned(path, False, 0o077)
    with os.fdopen(os.open(path, os.O_CREAT | os.O_RDWR | getattr(os,'O_NOFOLLOW',0), 0o600), 'r+b') as handle:
        info = _owned(path, False, 0o077)
        if not info or not os.path.samestat(info, os.fstat(handle.fileno())):
            raise Problem('The project lock is unavailable.')
        if os.name == 'nt':
            import msvcrt
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def model_name(value: object) -> str:
    if isinstance(value, str) and re.fullmatch(r'[a-zA-Z0-9][a-zA-Z0-9.:_/-]{0,55}', value):
        if not screen.credential_risk(value) and not re.search(r'(?i)sk-|[a-z0-9]{22,}',value):
            return value
    return ''


def summary(turns: list[dict]) -> str:
    # Prefer substantive outcomes in recent replies. Never summarize a user's request as a fact.
    notes = []
    for turn in reversed(turns):
        answer = turn['answer']
        if not isinstance(answer, str) or not answer or len(answer)>65536:
            continue
        for _, line in screen.select(answer):
            if line not in notes and screen.safe(line):
                notes.append(line)
            if len(notes) == 4:
                break
        if len(notes) == 4 or any(screen.reversed_outcome(line) for line in notes):
            break
    if not notes:
        for turn in reversed(turns):
            if context := screen.context_sentence(turn['answer']):
                return context
    return '\n'.join(notes)


def redact(text: str) -> str:
    if (screen.sensitive_message(text) or
            re.search(r'(?i)-----BEGIN|\b(?:sk[-_]|gh[opusr]_|github_pat_|xox[a-z]-|eyJ|AIza|AKIA|glpat-|npm_|hf_)[\w.-]{8,}|://\S+:\S+@',text)):
        return '[REDACTED]'
    return text


def transcript(session: dict) -> bytes:
    lines = []
    for turn in session['turns']:
        questions = turn.get('questions') or [('',turn['prompt'])]
        messages = [('user', stamp, prompt) for stamp, prompt in questions]
        messages.append(('assistant',turn['time'],turn['answer']))
        for role, stamp, body in messages:
            if body:
                msg = dict(client=session['client'], time=stamp or turn['time'], role=role,
                           text=redact(body), model=model_name(turn.get('model')),
                           thread_model=model_name(session.get('thread_model')))
                content = msg['text']
                for i in range(0, len(content), 64000):
                    msg['text'] = content[i:i+64000]
                    lines.append(json.dumps(msg, ensure_ascii=False)+'\n')
    return ''.join(lines).encode('utf-8','replace')



def progress(turns: list[dict]) -> str:
    """Identify an exact prefix of completed replies without storing their text."""
    fingerprint=hashlib.sha256()
    for turn in turns:
        fingerprint.update(json.dumps([turn['time'],turn['answer']],ensure_ascii=False).encode())
    return f"progress-{len(turns)}-{fingerprint.hexdigest()[:24]}"


def resumed(previous: dict, session: dict) -> bool:
    if 'history-import' not in previous['tags'] or previous['author']!=session['client']:
        return False
    turns=session['turns']
    for tag in previous['tags']:
        match=re.fullmatch(r'progress-(\d{1,5})-[a-f0-9]{24}',tag)
        if match:
            count=int(match[1])
            return 0<count<len(turns) and progress(turns[:count])==tag
    return False


def extend_archive(path: Path, data: bytes, previous: int) -> None:
    """Only append after matching every byte of the existing private file under lock."""
    info=_owned(path,False,0o077)
    if not info or info.st_size!=previous:
        raise Problem('The archive changed since preview.')
    flags=os.O_RDWR | os.O_APPEND | getattr(os,'O_NOFOLLOW',0) | getattr(os,'O_BINARY',0)
    with os.fdopen(os.open(path,flags),'r+b') as handle:
        if os.name=='nt':
            import msvcrt
            msvcrt.locking(handle.fileno(),msvcrt.LK_NBLCK,1)
        else:
            import fcntl
            fcntl.flock(handle,fcntl.LOCK_EX | fcntl.LOCK_NB)
        current=os.fstat(handle.fileno())
        if (not os.path.samestat(current,info) or current.st_size!=previous or
                previous>=len(data) or handle.read(previous)!=data[:previous]):
            raise Problem('The archive changed since preview.')
        handle.seek(0,os.SEEK_END)
        handle.write(data[previous:])
        handle.flush()
        os.fsync(handle.fileno())


def records_by_session(b: Backend, target: Target) -> dict[str,dict]:
    found = {}
    if b._has_store(target):
        offset = 0
        while True:
            page = b._list(target, dict(tag='rolling-summary',limit=100,offset=offset))
            found.update((t[4:],r) for r in page['items'] for t in r['tags'] if t.startswith('sid-'))
            offset = page.get('next_offset')
            if offset is None:
                break
    return found


def known(b: Backend, target: Target) -> set[str]:
    return set(records_by_session(b,target))


def catalog(b: Backend) -> dict:
    data = b._projects()
    for row in data['projects']:
        row.update(memories=0, sessions=0, conversations=None)
        try:
            row['conversations']=len(b._archive_files(b._target(row['key'])))
        except (Problem, OSError):
            pass
        try:
            target=b._target(row['key'])
            if not b._has_store(target):
                continue
            info=b._status(target,{})
            row['memories']=info['stats']['total']
            row['sessions']=len(known(b,target))
        except (Problem, OSError):
            row.update(memories=None,sessions=None)
    data['canImport']=bool(b.account and not b._manual)
    return data


class History:
    def __init__(self, b: Backend):
        self.b=b
        self.rows={}
        self.fingerprints={}
        self.updates={}
        self.prefixes={}
        self.targets={}
        self.token=''
        self.deadline=0
        self.scope=None
        self.full=False

    def scan(self, req: dict) -> dict:
        if not self.b.account or self.b._manual:
            raise Problem('Open the dashboard with your default Developer folder and data home.')
        self.__init__(self.b)
        self.scope=req.get('scope')
        if self.scope is not None:
            self.b._target(self.scope)
        self.full=req.get('full') is True
        if self.full and not self.scope:
            raise Problem('Choose one project before reviewing private conversations.')
        stats=Counter()
        existing={}
        cache={}
        def resolve(path: str) -> str | None:
            if not isinstance(path,str):
                return None
            if path not in cache:
                t=identify(self.b,path)
                cache[path]=t.key if t else None
                if t:
                    self.targets[t.key]=t
            return cache[path]
        for s in history_reader.read_sessions(self.b.account, resolve, stats, include_prompts=self.full,
                                               only={self.scope} if self.scope else None):
            key,client=s['key'],s['client']
            if key not in self.targets or client not in ('codex','claude') or (self.scope and self.scope!=key):
                continue
            target=self.targets[key]
            sid=digest(client+'\0'+s['session'])
            if not self.full and key not in existing:
                try:
                    existing[key]=records_by_session(self.b,target)
                except (Problem, OSError):
                    existing[key]=None
                    stats['unreadable_project']+=1
            updating=False
            if self.full:
                folder=self.b._folder('archives',key,mask=0o077)
                if folder and _lstat(folder/(sid+'.jsonl')):
                    data=transcript(s)
                    prior=_read_tail(folder/(sid+'.jsonl'),len(data))
                    if not prior or prior[1] or not prior[0] or len(prior[0])>=len(data) or not data.startswith(prior[0]):
                        stats['existing']+=1
                        continue
                    self.prefixes[sid]=len(prior[0])
                    updating=True
            elif existing[key] is None:
                continue
            elif sid in existing[key]:
                old=existing[key][sid]
                if not resumed(old,s):
                    stats['existing']+=1
                    continue
                stored=self.b._inspect(target,old)
                if stored.get('last_editor')!=client or stored['revision']!=old['revision']:
                    stats['existing']+=1
                    continue
                self.updates[(key,sid)]=(stored['id'],stored['revision'],stored.get('generation'))
                updating=True
            if not s['turns']:
                continue
            note=summary(s['turns'])
            if not note and not self.full:
                stats['no_summary']+=1
                continue
            models=sorted({m for turn in s['turns'] if (m:=model_name(turn.get('model')))})
            configured=model_name(s.get('thread_model')) if not models else ''
            date=s['time'][:10]
            if not re.fullmatch(r'\d{4}-\d\d-\d\d',date):
                stats['missing_date']+=1
                continue
            tags=['rolling-summary','history-import','sid-'+sid,progress(s['turns'])]+['model-'+m for m in models[:3]]
            if configured:
                tags.append('thread-'+configured)
            title=date+' · '+(note.splitlines()[0] if note else client.capitalize()+' conversation')
            draft=dict(type='task_progress', title=title.encode()[:228].decode('utf-8','ignore'),
                       content=note,tags=tags,importance=35,confidence=55,sources=[],expires_at=None)
            if not self.full:
                try:
                    self.b._preview(target,draft)
                except Problem:
                    stats['screened']+=1
                    continue
            uid=digest(key+'\0'+sid)
            info=dict(update=updating,id=uid, key=key, project=target.name, client=client, models=models, threadModel=configured,
                      date=date, summary=note, turns=len(s['turns']))
            if self.full:
                # The fingerprint never leaves the server. Confirm the exact screened bytes.
                self.fingerprints[sid]=hashlib.sha256(transcript(s)).digest()
            self.rows[uid]=(info,draft,sid)
        self.token=secrets.token_urlsafe(24)
        self.deadline=time.monotonic()+900
        return dict(token=self.token, full=self.full, stats=dict(stats),
                    items=sorted((r[0] for r in self.rows.values()),key=lambda r:r['date'],reverse=True))

    def commit(self, req: dict) -> dict:
        if not self.token or req.get('token')!=self.token or time.monotonic()>self.deadline:
            raise Problem('The preview expired. Scan again.')
        if req.get('confirm') != ('IMPORT' if self.full else 'summaries'):
            raise Problem('Confirm this import first.')
        ids=req.get('ids')
        if not isinstance(ids,list) or not ids or len(ids)>2000 or not all(isinstance(i,str) and i in self.rows for i in ids):
            raise Problem('Select sessions from this preview.')
        self.token=''
        selected=defaultdict(list)
        for uid in dict.fromkeys(ids):
            row=self.rows[uid]
            selected[row[0]['key']].append(row)
        counts=Counter(saved=0,existing=0,failed=0)
        backups=[]
        for key, group in selected.items():
            target=self.targets[key]
            before=sum(counts.values())
            try:
                if identify(self.b,str(target.root))!=target:
                    raise Problem('Project path changed.')
                if self.full:
                    self._archive(target,group,counts)
                else:
                    with project_lock(self.b,key):
                        if self.b._has_store(target):
                            backups.append(self.b._backup(target,{})['path'])
                        else:
                            self.b._make_folder('projects')
                            self.b._cli(target,'init')
                        parts=target.root.relative_to(self.b.developer).parts
                        if len(parts)>2 or any(p.startswith('.') for p in parts):
                            folder=self.b._make_folder('history-roots')
                            private_write(folder/key,str(target.root).encode(),True)
                        found=known(self.b,target)
                        for info,draft,sid in sorted(group, key=lambda x:x[0]['date']):
                            previous=self.updates.get((key,sid))
                            if sid in found and not previous:
                                counts['existing']+=1
                                continue
                            try:
                                self.b._preview(target,draft)
                                if previous:
                                    record,revision,generation=previous
                                    args=['update',record,'--expected-revision',str(revision)]
                                    if generation is not None:
                                        args.extend(['--expected-generation',generation])
                                    self.b._cli(target,*args,payload=draft,agent=info['client'])
                                else:
                                    self.b._cli(target,'save',payload=draft,agent=info['client'])
                                counts['saved']+=1
                                found.add(sid)
                            except Problem:
                                counts['failed']+=1
            except (Problem,OSError,ValueError):
                counts['failed']+=len(group)-(sum(counts.values())-before)
        self.rows.clear()
        return dict(counts, backups=backups)

    def _archive(self, target: Target, group: list, counts: Counter) -> None:
        if target.key!=self.scope:
            raise Problem('Private imports are limited to one project.')
        wanted={row[2]:row[0] for row in group}
        def resolve(path: str) -> str | None:
            entry=identify(self.b,path)
            return entry.key if entry else None
        for s in history_reader.read_sessions(self.b.account, resolve, Counter(),include_prompts=True,
                                               only={target.key}):
            sid=digest(s['client']+'\0'+s['session'])
            if sid not in wanted or s['key']!=target.key:
                continue
            info=wanted[sid]
            if info['turns']!=len(s['turns']) or summary(s['turns'])!=info['summary'] or info['date']!=s['time'][:10]:
                continue
            data=transcript(s)
            if not data or hashlib.sha256(data).digest()!=self.fingerprints.get(sid):
                continue
            wanted.pop(sid)
            with project_lock(self.b,target.key):
                self.b._make_folder('archives',target.key)
                folder=self.b._folder('archives',target.key,mask=0o077)
                try:
                    if sid in self.prefixes:
                        extend_archive(folder/(sid+'.jsonl'),data,self.prefixes[sid])
                    else:
                        private_write(folder/(sid+'.jsonl'),data,stamp=datetime.fromisoformat(s['time']).timestamp())
                except FileExistsError:
                    counts['existing']+=1
                else:
                    counts['saved']+=1
        counts['failed']+=len(wanted)


def preferences(b: Backend, req: dict) -> dict:
    file=b.home/'viewer-theme'
    choices=('system','light','dark')
    if 'value' in req:
        choice=req['value']
        if choice not in choices:
            raise Problem('Unknown theme.')
        b._make_folder()
        private_write(file,choice.encode(),True)
    result=_read_tail(file,12)
    name=result[0].decode('ascii','ignore') if result and not result[1] else ''
    return {'theme':name if name in choices else 'system'}
