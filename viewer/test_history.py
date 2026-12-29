"""Synthetic fixtures only. Uses the same ZAM_BINARY as test_dashboard.py."""
from collections import Counter
import json
import os
from pathlib import Path
import sqlite3
import unittest
from unittest.mock import patch

from backend import Backend, Problem, private_mkdir
from test_support import scratch
from history_reader import read_sessions
from history_import import identify, summary

A='ba1d7583-aaa1-4ad3-88dc-c7650bb9cad5'
B='922f31b0-fbe5-4db4-b4b2-0aeac58328f3'
T='2025-11-15T13:45:00Z'


def fixture(h: Path, binary: Path) -> Backend:
    dev=h/'Developer'
    a=dev/'Demo'
    b=dev/'Library'/'Services'/'Search'
    a.mkdir(parents=True)
    (b/'.git').mkdir(parents=True)
    logs=h/'.claude/projects/ambiguous-name'
    logs.mkdir(parents=True)
    def line(role,content,**kwargs):
        return json.dumps(dict(type=role,cwd=str(a),sessionId=A,timestamp=T,
                               message=dict(role=role,content=content,**kwargs)))
    (logs/(A+'.jsonl')).write_text('\n'.join([
        line('user','Can we make the cache expire?'),
        line('assistant',[dict(type='text',text='Discard commentary'),dict(type='tool_use')],id='intermediate',stop_reason='tool_use'),
        line('user',[dict(type='tool_result',content='Private tool output')]),
        line('assistant',[dict(type='thinking',thinking='Internal'),dict(type='text',text='Fixed the stale cache bug in the local index.')],id='final',model='opus',stop_reason='end_turn'),
        line('user','password = synthetic test'),
        line('assistant','Implemented automatic cache expiry after each update.',id='second',model='sonnet',stop_reason='end_turn')])+'\n')
    sessions=h/'.codex/sessions'
    sessions.mkdir(parents=True)
    events=[('session_meta',dict(id=B,source='vscode',cwd=str(b))),
            ('event_msg',dict(type='task_started')),
            ('turn_context',dict(model='codex',cwd=str(b))),
            ('event_msg',dict(type='user_message',message='What search did we choose?')),
            ('event_msg',dict(type='task_complete',last_agent_message='We chose local SQLite for search because it runs offline.'))]
    (sessions/('rollout-2025-'+B+'.jsonl')).write_text('\n'.join(
        json.dumps(dict(type=kind,payload=payload,timestamp=T)) for kind,payload in events)+'\n')
    private=h/'private'
    private_mkdir(private)
    return Backend(binary,private,dev,account=h)


class TestImport(unittest.TestCase):
    def setUp(self):
        self.h=self.enterContext(scratch("v-"))
        self.b=fixture(self.h,Path(os.environ['ZAM_BINARY']))
        self.key=identify(self.b,str(self.h/'Developer/Demo')).key

    def scan(self, **kw):
        return self.b.call(dict(op='scan-history',**kw))

    def apply(self,plan,confirm='summaries'):
        return self.b.call(dict(op='import-history',token=plan['token'],ids=[r['id'] for r in plan['items']],confirm=confirm))

    def test_only_selected_retractions_cut_off_history(self):
        earlier = {"answer": "Fixed the stale cache bug in the local index."}
        for answer in ("Implemented transaction rollback for failed imports.",
                       "We did not revert the index migration.",
                       "Added support for reopened tickets.",
                       "Fixed the counter for undone tasks.",
                       "We checked whether the cache was reverted.",
                       "We reverted nothing in the index migration.",
                       "If the deployment failed, then the migration was reverted.",
                       "Implemented a faster read path.\n\n```\nReverted the whole cache.\n```"):
            with self.subTest(answer=answer):
                self.assertIn(earlier["answer"], summary([earlier, {"answer": answer}]))
        for answer in ("We reverted the index migration.", "The fix did not work, so we reverted it.",
                       "We reverted the cache patch until we find the root cause.",
                       "After the tests failed, we reverted the index migration.",
                       "The index migration was rolled back."):
            with self.subTest(answer=answer):
                self.assertEqual(summary([earlier, {"answer": answer}]), answer)

    def test_summary_isolation_and_repeat(self):
        p=self.scan()
        self.assertEqual(len(p['items']),2)
        self.assertNotIn('Can we make',json.dumps(p))
        self.assertFalse((self.b.home/'projects').exists())
        self.assertEqual(self.apply(p)['saved'],2)
        self.assertRaises(Problem,self.apply,p)
        self.assertEqual(self.scan()['items'],[])
        rows=self.b.call(dict(op='catalog'))['projects']
        self.assertEqual(sum(r['sessions'] for r in rows),2)
        self.assertEqual({r['name'] for r in rows if r['memories']},{'Demo','Library/Services/Search'})
        for r in p['items']:
            result=self.b.call(dict(op='list',key=r['key'],tag='rolling-summary'))
            self.assertEqual([it['author'] for it in result['items']],[r['client']])
        self.assertFalse((self.b.home/'archives').exists())

    def test_private_explicit_and_models(self):
        self.assertRaises(Problem,self.scan,full=True)
        p=self.scan(full=True,scope=self.key)
        self.assertEqual(p['items'][0]['models'],['opus','sonnet'])
        self.assertRaises(Problem,self.apply,p)
        self.assertFalse((self.b.home/'archives').exists())
        self.assertEqual(self.apply(p,'IMPORT')['saved'],1)
        self.assertFalse((self.b.home/'projects').exists())
        self.assertFalse(self.b.call(dict(op='status',key=self.key))['archive'])
        chat=self.b.call(dict(op='conversations',key=self.key))['items'][0]['id']
        items=self.b.call(dict(op='conversation',key=self.key,id=chat))['items']
        self.assertEqual([x['role'] for x in items],['user','assistant']*2)
        self.assertEqual(items[0]['text'],'Can we make the cache expire?')
        self.assertEqual(items[1]['model'],'opus')
        self.assertEqual(items[2]['text'],'[REDACTED]')
        self.assertNotIn('commentary',json.dumps(items))
        self.assertNotIn('Private tool',json.dumps(items))
        self.assertFalse(self.scan(full=True,scope=self.key)['items'])

    def test_private_preview_rejects_changed_questions(self):
        plan=self.scan(full=True,scope=self.key)
        path=next((self.h/'.claude/projects').glob('*/*.jsonl'))
        path.write_text(path.read_text().replace('Can we make the cache expire?', 'Which database do we use?'))
        result=self.apply(plan,'IMPORT')
        self.assertEqual(result['failed'],1)
        self.assertFalse((self.b.home/'archives').exists())

    def test_backup_required(self):
        self.b.call(dict(op='save',key=self.key,draft=dict(title='Pref',type='task_progress',content='Added the private store.')))
        with patch.object(self.b,'_backup',side_effect=Problem('cannot back up')):
            self.assertEqual(self.apply(self.scan(scope=self.key))['failed'],1)
        result=self.apply(self.scan(scope=self.key))
        self.assertEqual(result['saved'],1)
        self.assertTrue(Path(result['backups'][0]).is_file())

    def test_resume_reuses_record_and_appends_messages(self):
        def new(full):
            return self.scan(full=full,scope=self.key)
        def run(full):
            p=new(full)
            self.assertEqual(len(p['items']),1)
            self.assertEqual(self.apply(p,'IMPORT' if full else 'summaries')['saved'],1)
        run(False)
        run(True)
        path=next((self.h/'.claude/projects').glob('*/*.jsonl'))
        user,reply=map(json.loads,path.read_text().splitlines()[-2:])
        user['message']['content']='Does expiry work?'
        reply['message'].update(id='third',content='Verified the cache expiry behavior in the new integration tests.')
        reply['timestamp']='2025-11-16T13:45:00Z'
        with path.open('a') as f:
            f.write(json.dumps(user)+'\n'+json.dumps(reply)+'\n')
        run(False)
        run(True)
        for full in [True,False]:
            self.assertFalse(new(full)['items'])
        notes=self.b.call(dict(op='list',key=self.key))['items']
        self.assertEqual(len(notes),1)
        self.assertEqual(notes[0]['revision'],2)
        archive=next((self.b.home/'archives'/self.key).glob('*.jsonl'))
        self.assertEqual(len(archive.read_text().splitlines()),6)

    def test_tool_context_and_private_revalidation(self):
        path=next((self.h/'.claude/projects').glob('*/*.jsonl'))
        p=self.scan(full=True,scope=self.key)
        lines=path.read_text().splitlines()
        changed=json.loads(lines[2])
        changed['cwd']=str(self.h/'Developer/Library')
        lines[2]=json.dumps(changed)
        path.write_text('\n'.join(lines)+'\n')
        self.assertEqual(self.apply(p,'IMPORT')['failed'],1)
        self.assertFalse((self.b.home/'archives').exists())
        self.assertFalse(self.scan(scope=self.key)['items'])

    def test_mixed(self):
        f=next((self.h/'.claude/projects').glob('*/*.jsonl'))
        r=json.loads(f.read_text().splitlines()[-1])
        r['cwd']=str(self.h/'Developer/Library')
        with f.open('a') as out:
            out.write(json.dumps(r)+'\n')
        p=self.scan()
        self.assertEqual(p['stats']['claude_mixed_projects'],1)
        self.assertEqual(len(p['items']),1)

    def test_history_store(self):
        folder=self.h/'.codex'
        with sqlite3.connect(folder/'state_5.sqlite') as c:
            c.execute('create table threads(id,cwd,source,model)')
            c.execute('insert into threads values (?,?,?,?)',(A,str(self.h/'Developer/Demo'),'cli','example-model'))
        c.close()
        with sqlite3.connect(folder/'thread_history_1.sqlite') as c:
            c.execute('create table thread_turns(thread_id,turn_id,rollout_ordinal,status,started_at,completed_at,first_user_item_id,final_agent_item_id)')
            c.execute('create table thread_items(thread_id,turn_id,item_id,item_type,item_json,created_at_ms)')
            c.execute('insert into thread_turns values (?,1,1,?,NULL,NULL,?,?)',(A,'completed','u','a'))
            for uid,kind,data in [('u','userMessage',dict(content=[dict(type='text',text='Which store?')])),
                                  ('a','agentMessage',dict(text='We chose the SQLite store to keep all data on disk.'))]:
                c.execute('insert into thread_items values (?,1,?,?,?,?)',(A,uid,kind,json.dumps(dict(id=uid,type=kind,**data)),1712345678000))
        c.close()
        p=self.scan(scope=self.key)
        self.assertEqual(len(p['items']),2)
        result=next(t for t in read_sessions(self.h,lambda path:self.key,Counter(),include_prompts=True) if t['session']==A and t['client']=='codex')
        self.assertEqual(result['thread_model'],'example-model')
        self.assertFalse(result['turns'][0]['model'])
        self.assertEqual(result['turns'][0]['prompt'],'Which store?')
        with sqlite3.connect(folder/'thread_history_1.sqlite') as c:
            c.execute('alter table thread_items add column rollout_ordinal integer')
            c.execute("update thread_items set rollout_ordinal=case when item_id='u' then 1 else 3 end")
            for uid,tid,pos in [('before',1,2),('after',1,4),('wrong',2,2)]:
                data=dict(id=uid,type='userMessage',content=[dict(type='text',text=uid)])
                c.execute('insert into thread_items values (?,?,?,?,?,?,?)',
                          (A,tid,uid,'userMessage',json.dumps(data),1712345678000+pos,pos))
        c.close()
        result=next(t for t in read_sessions(self.h,lambda path:self.key,Counter(),include_prompts=True) if t['session']==A and t['client']=='codex')
        self.assertEqual([q for stamp,q in result['turns'][0]['questions']],['Which store?','before'])
        result=next(t for t in read_sessions(self.h,lambda path:self.key,Counter()) if t['session']==A and t['client']=='codex')
        self.assertFalse(result['turns'][0].get('questions'))

    def test_reject_foreign_codex_turn_and_sdk_sessions(self):
        path=next((self.h/'.codex/sessions').glob('*.jsonl'))
        lines=path.read_text().splitlines()
        lines.insert(2,json.dumps(dict(type='turn_context',timestamp=T,payload=dict(cwd=str(self.h)))))
        path.write_text('\n'.join(lines)+'\n')
        path=next((self.h/'.claude/projects').glob('*/*.jsonl'))
        path.write_text('\n'.join(json.dumps({**json.loads(line),'entrypoint':'sdk-cli'}) for line in path.read_text().splitlines())+'\n')
        p=self.scan()
        self.assertFalse(p['items'])
        self.assertEqual(p['stats']['claude_background_session'],1)
        self.assertEqual(p['stats']['codex_foreign_turn_context'],1)

    def test_archive_pagination(self):
        folder=self.b.home/'archives'/self.key
        folder.mkdir(parents=True,mode=0o700)
        folder.parent.chmod(0o700)
        for i in range(3):
            chat=folder/(str(i)*48+'.jsonl')
            with chat.open('w') as f:
                for n in range(12):
                    f.write(json.dumps(dict(role='assistant',client='claude',model='opus',text=str(n)))+'\n')
            chat.chmod(0o600)
        with patch('backend.MAX_CONVERSATIONS',2),patch('backend.MAX_TAIL_BYTES',190):
            page=self.b.call(dict(op='conversations',key=self.key))
            self.assertEqual(page['next_offset'],2)
            self.assertEqual(len(self.b.call(dict(op='conversations',key=self.key,offset=2))['items']),1)
            got=[]
            params=dict(op='conversation',key=self.key,id='0'*48)
            while True:
                result=self.b.call(params)
                got=[int(r['text']) for r in result['items']]+got
                if not result['before']:
                    break
                params['before']=result['before']
            self.assertEqual(got,list(range(12)))

    def test_private_redaction(self):
        from history_import import redact
        self.assertEqual(redact("whsec_"+"AbCd"*8),"[REDACTED]")

    def test_archive_links_and_counts(self):
        self.apply(self.scan())
        self.apply(self.scan(scope=self.key,full=True),'IMPORT')
        catalog=self.b.call(dict(op='catalog'))['projects']
        self.assertEqual(sum(r['conversations'] for r in catalog),1)
        for row in catalog:
            if row['sessions']:
                key=row['key']
                record=self.b.call(dict(op='list',key=key))['items'][0]
                result=self.b.call(dict(op='inspect',key=key,id=record['id']))
                self.assertEqual('archiveId' in result, key==self.key)
                if key==self.key:
                    data=self.b.call(dict(op='conversations',key=key))['items'][0]
                    self.assertEqual(result['archiveId'],data['id'])
                    self.assertEqual(data['client'],'claude')
                    self.assertNotIn('text',data)
                    self.assertEqual(data['labels'],['opus','sonnet'])

    def test_project_override_and_default_confirmation(self):
        root=self.b.home/'archives'
        folder=root/self.key
        folder.mkdir(parents=True,mode=0o700)
        root.chmod(0o700)
        marker=root/'default-enabled'
        marker.write_bytes(b'1')
        marker.chmod(0o600)
        self.assertTrue(self.b.call(dict(op='status',key=self.key))['archive'])
        (folder/'enabled').write_bytes(b'0')
        (folder/'enabled').chmod(0o600)
        self.assertFalse(self.b.call(dict(op='status',key=self.key))['archive'])
        with patch.object(self.b,'_automation',return_value=Path('/test-only')),patch('backend._run') as command:
            change=dict(op='recording-default',key=self.key,folder='Developer',enabled=True)
            self.assertRaises(Problem,self.b.call,{**change,'confirm':'RECORD'})
            command.assert_not_called()
            command.return_value=(0,b'{"enabled":true}',b'')
            self.assertTrue(self.b.call({**change,'confirm':'RECORD ALL'})['enabled'])
            self.assertEqual(command.call_args.args[0][-1],'archive-default-on')
        self.assertRaises(Problem,self.b.call,dict(op='recording-default',key=self.key,enabled=True,confirm='RECORD ALL'))

    def test_theme(self):
        self.assertEqual(self.b.call(dict(op='theme'))['theme'],'system')
        self.b.call(dict(op='theme',value='dark'))
        self.assertEqual(self.b.call(dict(op='theme'))['theme'],'dark')
        self.assertRaises(Problem,self.b.call,dict(op='theme',value='fake'))

if __name__=='__main__':
    os.umask(0o077)
    unittest.main()
