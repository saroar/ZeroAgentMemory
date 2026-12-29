'use strict';
(() => {
const $ = s => document.querySelector(s);
const $$ = s => Array.from(document.querySelectorAll(s));
const text = s => String(s ?? '').replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
const paths = {
 system:'M3 4h18v13H3zM12 17v3m-4 0h8',light:'M17 12a5 5 0 1 1-10 0 5 5 0 1 1 10 0ZM12 1v2m0 18v2M1 12h2m18 0h2M4 4l1.5 1.5m13 13L20 20M4 20l1.5-1.5m13-13L20 4',dark:'M20 15a9 9 0 0 1-11-11 9 9 0 1 0 11 11Z',
 graph:'M9 5a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0ZM21 9a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0ZM13 19a2.5 2.5 0 1 1-5 0 2.5 2.5 0 1 1 5 0ZM9 6l7 2M7 8l3 8m2 1 5-6',
 list:'M4 5h16M4 12h16M4 19h16M7 3v4m9 3v4m-6 3v4',
 memory:'M3 7l9-5 9 5-9 5-9-5Zm0 5 9 5 9-5M3 17l9 5 9-5',
 sessions:'M3 12a9 9 0 1 0 2.7-6.4L3 8m0-5v5h5m4-1v5l3 2',
 chat:'M21 11a8.6 8.6 0 0 1-9 9 11 11 0 0 1-4-.8L3 21l1.5-5A9 9 0 1 1 21 11Z M8 10h8m-8 4h5',
 settings:'M9.6 3 10 1.8h4L15 5l2 1 3-.6 2 3.3-2.2 2.5v2l2 2.2-2 3.4-3-.6-2 1L14 22h-4l-1-3-2-1-3 .6-2-3.4 2.2-2.3v-2L2 8.5 4 5l3 .8 2-1Zm6 9a3.6 3.6 0 1 1-7.2 0 3.6 3.6 0 1 1 7.2 0Z',
 power:'M12 2v10M6.5 5.2a9 9 0 1 0 11 0', folder:'M3 6V4h7l3 3h8v13H3V6Z', chev:'m8 9 4-4 4 4m-8 6 4 4 4-4',
 right:'m9 6 6 6-6 6', close:'M6 6l12 12M6 18 18 6', menu:'M3 5h18M3 12h18M3 19h18',
 plus:'M12 5v14M5 12h14', minus:'M5 12h14', search:'M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0Zm-2.2 5.3L21 21',
 refresh:'M20 5v6h-6m-10 8v-6h6M5 8a8 8 0 0 1 14.8 2M4.2 14A8 8 0 0 0 19 16',
 fit:'M4 9V4h5M15 4h5v5M4 15v5h5m6 0h5v-5',
 orbit:'M12 19a7 7 0 1 1 0-14 7 7 0 0 1 0 14ZM6 10c-3 2-5 5-4 6 2 4 23-5 20-8-1-1-3-1-5-.5',
 pause:'M9 5v14M15 5v14', tag:'M3 3h9l9 9-9 9-9-9V3Zm5 4v1', edit:'m4 16 12-12 4 4L8 20l-5 1 1-5Zm10-10 4 4',
 trash:'M3 6h18M9 6V3h6v3m-10 0 1 15h12l1-15M10 10v7m4-7v7',
 check:'m4 12 5 5L20 6', download:'M4 15v5h16v-5M12 3v12m-5-5 5 5 5-5',
 clock:'M21 12a9 9 0 1 1-18 0 9 9 0 1 1 18 0ZM12 7v5l4 2', lock:'M5 10h14v11H5zM8 10V7a4 4 0 1 1 8 0v3',
 arrow:'M4 12h16m-6-6 6 6-6 6', code:'m8 7-5 5 5 5M16 7l5 5-5 5M14 4l-4 16', back:'M20 12H4m6-6-6 6 6 6',
 database:'M4 6a8 3 0 1 0 16 0 8 3 0 1 0-16 0Zm0 0v12c0 4 16 4 16 0V6M4 12c0 4 16 4 16 0',
 pin:'M12 22c3-4 7-8 7-13a7 7 0 0 0-14 0c0 5 4 9 7 13ZM9 9a3 3 0 1 0 6 0 3 3 0 0 0-6 0Z',
};
const icon = name => `<svg class="svg" width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${paths[name]}"/></svg>`;
const btn = (act,label,symbol='',classes='')=>`<button type="button" class="${classes}" data-do="${act}">${symbol?icon(symbol):''}${text(label)}</button>`;
const ib = (act,label,sym)=>`<button class="icon" data-do="${act}" aria-label="${label}" title="${label}">${icon(sym)}</button>`;
const pretty = s => s.replaceAll('_',' ').replace(/^./, c=>c.toUpperCase());
const types = ['architectural_decision','implementation_decision','project_convention','bug_discovery','bug_resolution','failed_approach','testing_result','technical_documentation','research_finding','general_project_knowledge','task_progress','agent_handover','user_preference'];
const modelLabel=m=>m.model||(m.thread_model?'Thread setting · '+m.thread_model:'Model unknown');
const isSession=r=>(r.tags||[]).includes('rolling-summary');
const archiveKey=/^[0-9a-f]{48}$/;
const tagsOf = r => (r.tags||[]).filter(t=>!/^(sid-|progress-|fact-|history-import$|rolling-summary$|selected-fact$|zam-auto-v1$|explicit-reversal$)/.test(t));
const fmt = s => new Date(s*1000).toLocaleString(undefined,{month:'short',day:'numeric',year:'numeric',hour:'2-digit',minute:'2-digit'});
const age = s => { const m=Math.floor((Date.now()/1000-s)/60); return m<1?'just now':m<60?m+'m ago':m<1440?Math.floor(m/60)+'h ago':m<10080?Math.floor(m/1440)+'d ago':new Date(s*1000).toLocaleDateString(undefined,{month:'short',day:'numeric'}); };
const bytes = n=> n>=1048576?(n/1048576).toFixed(1)+' MB':Math.ceil((n||0)/1024)+' KB';
const author = r=>`<span class="by"><b class="avatar ${r.author==='claude'?'claude':r.author==='codex'?'codex':''}">${r.author==='claude'?'✳':r.author==='codex'?icon('code'):text(r.author[0]?.toUpperCase())}</b>${text(pretty(r.author))}</span>`;
const chip = r=>`<span class="chip">${isSession(r)?'Session summary':text(pretty(r.type))}</span>`;
const tabs={catalog:['Projects','folder'],graph:['Memory graph','graph'],memories:['Memories','memory'],sessions:['Sessions','sessions'],conversations:['Conversations','chat'],settings:['Settings','settings']};
const search=$('#searchbar input'), drawer=$('#inspector'), view=$('#view'), modal=$('#modal');
let projects=[], project=null, status={}, recent=[], records=[], selected=null, archiveRows=[];
let tab='graph', query='', kind='', tag='', person='', offset=0, next=null, clipped=false;
// spatial: 3D view of Sessions/Conversations. pending: a full load has not painted yet. chatId: chat in the drawer.
let spatial=false, pending=false, chatId=null, chatQuery='';
let graph=null, spinning=false, epoch=0, detail=0, working=false, ended=false, notified, refreshTimer, pulse;
const client=Array.from(crypto.getRandomValues(new Uint8Array(16)),b=>b.toString(16).padStart(2,'0')).join('');
let popupVersion=0, lastContact=0;
const keyName='zam-local-capability';
let token=location.hash.slice(1);
if(token) {
    history.replaceState(null,'','/');
    try {sessionStorage.setItem(keyName,token)} catch {}
} else {try {token=sessionStorage.getItem(keyName)} catch {}}
$$('[data-icon]').forEach(n=>n.insertAdjacentHTML('afterbegin',icon(n.dataset.icon)));
if(!navigator.platform.startsWith('Mac'))$('kbd').textContent='Ctrl K';
function toast(msg){
    const t=$('#toast'); t.textContent=msg; t.hidden=false; clearTimeout(notified);
    notified=setTimeout(()=>{t.hidden=true},5500);
}
function stop(message) {
    ended=true; clearInterval(pulse);clearInterval(refreshTimer);destroyGraph();
    if(modal.open)modal.close();
    try {sessionStorage.removeItem(keyName)} catch {}
    $('#shell').innerHTML=`<main class="ended"><div>${icon('power')}<h1>Dashboard closed</h1><p>${text(message)}</p></div></main>`;
    recent=[];records=[];projects=[];selected=null;project=null;archiveRows=[];token='';
}
async function request(op, params={},keepalive=false) {
    const response=await fetch('/api',{method:'POST',cache:'no-store',credentials:'omit',keepalive,
        headers:{'Content-Type':'application/json','Authorization':'Bearer '+token},
        body:JSON.stringify({...params,key:project?.key,op,client})});
    if(response.status===410 || response.status===403)stop('Run the launcher to start a new local session.');
    const data=await response.json();
    if(!response.ok)throw new Error(data.error||'The request could not be completed.');
    lastContact=Date.now();
    return data;
}
const fail=e=>{if(!ended)toast(e.message||'Refresh to try again.')};
function destroyGraph(){graph?.destroy();graph=null;spinning=false}
const osLight=matchMedia('(prefers-color-scheme: light)');
let theme='system',canImport=false,setupAvailable=false,rootLabel='Developer';
async function showSetup(state){
    state=state||await request('setup-status');
    if(!state.available||ended)return;
    window.openMemorySetup({state,popup,text,icon,apply:async(config,keepRecording)=>{
        working=true;
        try{
            await request('setup-apply',{config,keepRecording,confirm:'APPLY'});
            rootLabel=config.projects;
            project=null;status={};recent=[];records=[];archiveRows=[];
            projects=(await request('projects')).projects;
            project=projects[0]||null;
            await catalog();
        }finally{working=false}
    }});
}
function setColors(choice) {
    theme=choice;
    const light=theme==='light'||(theme==='system'&&osLight.matches);
    document.documentElement.dataset.theme=light?'light':'dark';
    graph?.setTheme(light);
    $$('[data-theme-choice]').forEach(n=>n.setAttribute('aria-pressed',String(n.dataset.themeChoice===theme)));
}
osLight.addEventListener('change',()=>setColors(theme));
function appearance(){
    return `<div class="themes" role="group" aria-label="Appearance">${['system','light','dark'].map(t=>
        `<button data-theme-choice="${t}" aria-pressed="${theme===t}">${icon(t)}${pretty(t)}</button>`).join('')}</div>`;
}
async function catalog(){
    const seq=++epoch;
    tab='catalog';resetFilters();destroyGraph();closeDrawer();navigation();
    view.className='catalog';
    view.innerHTML=empty('Opening projects','Counting local memories and session summaries…');
    try{
        const data=await request('catalog');
        if(seq!==epoch||ended)return;
        canImport=data.canImport;
        const rows=data.projects;
        let recording;
        if(canImport && (project||setupAvailable)){
            try{recording=(await request('recording-default')).enabled}catch{}
            if(seq!==epoch||ended)return;
        }
        const current=rows.find(p=>p.key===project?.key);
        if(current&&current.memories!=null){
            const updated=await request('list',{limit:5});
            if(seq!==epoch||ended)return;
            status={...status,archive:current.archive,stats:{total:current.memories}};
            recent=updated.items;
            navigation();
        }
        const populated=rows.filter(p=>p.memories>0||p.conversations>0);
        const recordingOn=rows.filter(p=>p.archive===true).length;
        rows.sort((a,b)=>(b.conversations||0)-(a.conversations||0)||(b.sessions||0)-(a.sessions||0));
        const total=key=>rows.reduce((n,p)=>n+(p[key]||0),0);
        view.innerHTML=`<div class="page directory">
          <div class="heading"><h1>Projects</h1><div class="heading-actions">${setupAvailable?btn('setup','Set up agents','settings'):''}${canImport?btn('import-all','Import history','download','primary'):''}</div></div>
          <p>Open a project to explore its sessions and private conversations.</p>
          <div class="metrics">${[[populated.length,'Projects with data','folder'],[total('memories'),'Memories','memory'],[total('sessions'),'Sessions','sessions'],[total('conversations'),'Conversations','chat']].map(([n,label,sym])=>`<div>${icon(sym)}<strong>${n.toLocaleString()}</strong><small>${label}</small></div>`).join('')}</div>
          <div class="recording-default"><div><strong>Future recording</strong><p>On in ${recordingOn} of ${rows.length} projects. Saved conversations stay available when recording is off.</p></div>
          ${typeof recording==='boolean'?btn('developer-setting',rootLabel+' default · '+(recording?'On':'Off'),'settings','glass'):''}</div>
          <div class="list-tools"><label class="filter">${icon('search')}<input type="search" id="project-query" placeholder="Find a project…" aria-label="Find a project" autocomplete="off"></label>
          <select aria-label="Show projects" id="project-mode"><option value="all">All folders (${rows.length})</option><option value="saved">With memories</option><option value="sessions">With sessions</option><option value="chats">With conversations</option><option value="archive">Recording on</option></select></div>
          <div class="directory-labels"><span>Project</span><span>Memories</span><span>Sessions</span><span>Conversations</span><span>Recording</span><span></span></div>
          <div id="folder-rows"></div></div>`;
        const q=$('#project-query'),mode=$('#project-mode'),box=$('#folder-rows');
        const draw=()=>{
            const find=q.value.toLowerCase().trim();
            box.innerHTML=rows.map((p,i)=>{
                if(!p.name.toLowerCase().includes(find))return '';
                if(mode.value==='saved'&&!p.memories||mode.value==='sessions'&&!p.sessions||mode.value==='chats'&&!p.conversations||mode.value==='archive'&&!p.archive)return '';
                const archive=p.archive==null?'Unknown':p.archive?'On':'Off';
                return `<button class="record project-row" data-folder="${i}"><span>${icon('folder')}<strong>${text(p.name)}</strong></span><span>${p.memories??'—'}</span><span>${p.sessions??'—'}</span><span>${p.conversations??'—'}</span><span class="${p.archive?'live-label':''}">${archive}</span>${icon('right')}</button>`;
            }).join('')||(rows.length?'<p class="note">No projects match these filters.</p>':`<p class="note">Create a project folder inside ~/${text(rootLabel)}, then refresh Projects.</p>`);
        };
        const toggleDefault=$('[data-do=developer-setting]');
        if(toggleDefault)toggleDefault.onclick=()=>developerSetting(recording);
        box.onclick=e=>{
            const button=e.target.closest('[data-folder]');
            if(button&&!working){
                const row=rows[Number(button.dataset.folder)];
                const dest=mode.value==='sessions'?'sessions':mode.value==='chats'?'conversations':'graph';
                changeProject(row,dest==='graph'&&!row.memories&&row.conversations?'conversations':dest);
            }
        };
        q.oninput=draw;mode.onchange=draw;draw();
    }catch(e){if(!ended&&seq===epoch)view.innerHTML=empty('Unable to count projects',e.message,btn('refresh','Try again'))}
}
function developerSetting(recording){
    const confirm=recording?'STOP':'RECORD ALL';
    form(recording?'Turn off default recording?':'Record across projects?',`
        <p>${recording?'Stop saving future prompts and replies for projects using the folder default. Existing files are kept.':'Connected agents will save future prompts and final replies in separate local plaintext files for current and new projects under ~/'+text(rootLabel)+'. These can contain sensitive text.'}</p>
        <p>Individual project settings take priority. You can change them in Conversations.</p>
        <label>Type ${confirm} to confirm<input name="confirm" required autocomplete="off" pattern="${confirm}"></label>
        ${footer(recording?'Turn off default':'Enable recording')}`,async values=>{
            await request('recording-default',{folder:rootLabel,enabled:!recording,confirm:values.confirm});
            modal.close();working=false;
            await catalog();
            toast('Recording default updated. Individual settings were preserved.');
        });
}
function importDialog(all=false,full=false){
    if(!canImport||working)return;
    const scope=all?null:project.key;
    const name=all?'All matching projects':project.name;
    const label=full?'Import private conversations':'Import session summaries';
    const note=full?'Copy selected questions and final answers into this project’s local plaintext archive. Messages that may contain secrets, including mentions of passwords or tokens and 6–8 digit numbers, are replaced with [REDACTED]. Sensitive information can still remain. Conversations stay separate from searchable memories. Future recording stays unchanged.':
        'Review short extracts from completed answers in Codex and Claude Code. Each summary goes into its original project and can be found by connected agents. Full conversations stay out of memory.';
    popup(label,`<h3>${text(name)}</h3><p class="note">${note}</p>
        <p class="note">The scan runs locally. Nothing is imported until you confirm.</p>
        <div class="dialog-actions">${btn('cancel','Cancel')}<button id="scan" class="primary">Scan history</button></div>`);
    $('#scan').onclick=async()=>{
        working=true;
        popup(label,'<p class="scan">Checking local history and filtering sensitive text…</p><p>Large histories may take a minute. Keep this tab open.</p>');
        try{
            const plan=await request('scan-history',{scope,full});
            if(!ended)previewHistory(plan,name);
        }catch(e){if(!ended)popup(label,`<p>${text(e.message)}</p>`)}
        finally{working=false}
    };
}
function previewHistory(plan,name){
    const {full,items,stats}=plan;
    const count=items.length;
    const selectedIds=new Set();
    const groups=new Set(items.map(x=>x.key)).size;
    popup(full?'Review conversations':'Review session summaries',`
      <h3>${text(name)}</h3>
      <p class="note">${count} available across ${groups} project${groups===1?'':'s'} · ${stats.existing||0} already saved · ${(stats.no_summary||0)+(stats.screened||0)} skipped by filters</p>
      ${stats.unreadable_project?`<p>${stats.unreadable_project} project stores could not be opened and were skipped.</p>`:''}
      ${count?`<div class="list-tools"><label class="filter">${icon('search')}<input type="search" id="preview-find" placeholder="Project, model or summary…" aria-label="Filter preview"></label>
      <select aria-label="Source" id="source"><option value="">All agents</option><option value="claude">Claude Code</option><option value="codex">Codex</option></select></div>
      <label class="check-line"><input id="check-visible" type="checkbox">Select all shown</label>
      <div id="candidates"></div>
      ${full?'<p class="note">Private archives are plaintext. Type IMPORT to copy the selected questions and answers. Model names appear when available.</p><input id="consent" autocomplete="off" placeholder="IMPORT" aria-label="Type IMPORT to confirm">':'<p class="note">Existing stores will be backed up and verified first. Duplicate sessions are skipped.</p>'}
      <div class="dialog-actions">${btn('cancel','Cancel')}<button class="primary" id="apply-import" disabled>Import selected</button></div>`:'<p class="note">There are no new matching sessions. Only existing project paths and supported local logs can be matched.</p>'}`,'preview');
    if(!count)return;
    const list=$('#candidates'), q=$('#preview-find'),agent=$('#source'),master=$('#check-visible'),apply=$('#apply-import');
    const sync=()=>{
        const fields=$$('#candidates input');
        master.checked=fields.length>0&&fields.every(f=>f.checked);
        master.indeterminate=!master.checked&&fields.some(f=>f.checked);
        apply.disabled=selectedIds.size>2000||!selectedIds.size||(full&&$('#consent').value!=='IMPORT');
        apply.textContent=selectedIds.size>2000?'Select up to 2,000 sessions':'Import selected ('+selectedIds.size+')';
    };
    const draw=()=>{
        const needle=q.value.trim().toLowerCase();
        list.innerHTML=items.map((r,i)=>{
            if(agent.value&&agent.value!==r.client||![r.project,r.summary,r.threadModel,...r.models].join(' ').toLowerCase().includes(needle))return '';
            return `<label class="candidate"><input type="checkbox" value="${i}" ${selectedIds.has(r.id)?'checked':''}><span><strong>${text(r.project)}${r.update?' · New replies':''}</strong><small>${text(r.date)} · ${text(r.client)} · ${text(r.models.join(', ')||(r.threadModel?'Thread setting · '+r.threadModel:'Model unknown'))} · ${r.turns} replies</small><span>${text(r.summary||'No extract available')}</span></span></label>`;
        }).join('')||'<p>No matching sessions.</p>';
        sync();
    };
    const change=el=>{const id=items[Number(el.value)].id;if(el.checked)selectedIds.add(id);else selectedIds.delete(id)};
    list.onchange=e=>{change(e.target);sync()};
    master.onchange=()=>{$$('#candidates input').forEach(el=>{el.checked=master.checked;change(el)});sync()};
    if(full)$('#consent').oninput=sync;
    q.oninput=draw;agent.onchange=draw;draw();
    apply.onclick=async()=>{
        if(working||apply.disabled)return;
        const confirm=full?$('#consent').value:'summaries';
        working=true;
        popup('Importing history','<p class="scan">Saving the selected sessions on this computer…</p>');
        try{
            const result=await request('import-history',{token:plan.token,ids:[...selectedIds],confirm});
            if(ended)return;
            modal.close();working=false;
            if(tab==='catalog')await catalog();else await load();
            if(ended)return;
            popup('Import results',`<h3>${result.saved} ${full?(result.saved===1?'conversation':'conversations'):(result.saved===1?'summary':'summaries')} saved</h3>
            <p class="note">${result.existing} already saved · ${result.failed} failed · ${result.backups.length} verified backups</p>
            ${result.failed?'<p>Check project access and available storage, then scan again. Already saved entries are skipped.</p>':''}
            ${result.backups.length?`<details><summary>Backup locations</summary><pre>${text(result.backups.join('\n'))}</pre></details>`:''}
            <div class="dialog-actions">${btn('cancel','Done')}</div>`);
        }catch(e){if(!ended)popup('Check import results',`<p>${text(e.message)} Scan again to check what was saved.</p>`)}
        finally{working=false}
    };
}

function navigation(){
    $('#crumb').innerHTML=`${icon('folder')}<button data-do="projects">${text(project?.name||'Projects')}</button>${icon('right')}<strong>${tabs[tab][0]}</strong>`;
    $('#switch').innerHTML=`<b class="project-mark">${icon('folder')}</b><span><small>Project</small><strong>${text(project?.name||'Choose project')}</strong></span>${icon('chev')}`;
    $('#nav').innerHTML=Object.entries(tabs).slice(0,5).map(([id,[label,sym]])=>
       `<button data-do="${id}" ${tab===id?'aria-current="page"':''}>${icon(sym)}${label}${id==='memories'?'<span class="count">'+(status.stats?.total||0)+'</span>':id==='conversations'&&status.archive===false?icon('lock'):''}</button>`).join('');
    $('.rail-foot [data-do="settings"]').classList.toggle('active',tab==='settings');
    $('#recent').innerHTML=`<div class="section">Recent activity</div>${recent.slice(0,5).map(r=>`<button data-record="${text(r.id)}" class="event" title="${text(r.title)}"><i class="dot ${r.author==='claude'?'orange':''}"></i><strong>${text(r.title)}</strong><small>${text(pretty(r.author))} · ${age(r.updated_at)}</small></button>`).join('')||'<p class="muted">No memories yet</p>'}`;
    $('#new').disabled=!project||tab==='catalog';
    $('#appearance').innerHTML=appearance();
    search.placeholder=tab==='catalog'?'Search current project…':'Search memories…';
}
function closeMenu(){ $('#shell').classList.remove('show-menu') }
function popup(title,body,cls=''){
    ++popupVersion;
    modal.className=cls;
    modal.innerHTML=`<div class="modal-head"><h2 id="modal-title">${text(title)}</h2>${ib('cancel','Close','close')}</div><div class="modal-body">${body}<div role="alert" id="form-error"></div></div>`;
    if(!modal.open)modal.showModal();
}
async function choose(){
    const id=epoch, ticket=++popupVersion;
    const items=(await request('projects')).projects;
    if(ended||id!==epoch||ticket!==popupVersion)return;
    projects=items;
    popup('Switch project',`<label class="filter">${icon('search')}<input id="find" placeholder="Find a project…" autocomplete="off"></label><div id="options"></div>`,'picker');
    const filter=$('#find');
    const draw=()=>{
        const needle=filter.value.trim().toLowerCase();
        $('#options').innerHTML=items.map((p,i)=>p.name.toLowerCase().includes(needle)?
            `<button data-project="${i}" class="option">${icon('folder')}<span><strong>${text(p.name)}</strong><small>${p.exists?'Local memory':'No store yet'}${p.archive===null?' · Archive unknown':p.archive?' · Archive on':''}</small></span>${p.key===project?.key?icon('check'):''}</button>`:'').join('')||'<p>No matching projects.</p>';
    };
    filter.oninput=draw;filter.focus();draw();
}
function resetFilters(){offset=0;query='';tag='';kind='';person='';chatQuery='';spatial=false;search.value=''}
function changeProject(p,page='graph'){
    ++detail; if(modal.open)modal.close();
    project=p;status={};records=[];recent=[];selected=null;archiveRows=[];tab=page;resetFilters();closeDrawer();
    return load();
}
function go(name){
    if(name==='catalog')return catalog();
    if(!project)return choose();
    if(name==='graph'&&tab==='sessions'&&!pending&&!spatial&&shown().length)return setSpatial(true);
    if(name===tab&&spatial)return setSpatial(false);
    if(tab!==name || name==='memories'){resetFilters();closeDrawer()}
    tab=name;
    return load();
}
function empty(title,hint,extra=''){
    return `<div class="empty"><div>${icon('memory')}<h2>${text(title)}</h2><p>${text(hint)}</p>${extra}</div></div>`;
}
function setSpatial(on){
    spatial=on;
    // Rows may still belong to the previous tab; the running load paints the chosen view.
    if(pending)return busy?undefined:load();
    paint(tab==='conversations'?chatId:wanted,false,true);
    $(on?'[data-do=as-list]':'[data-do=spatial]')?.focus({preventScroll:true});
}
function pagebar(){
    if(tab==='conversations')return `<div class="pager"><span>${offset+1} – ${offset+archiveRows.length}</span>${offset?btn('previous-chats','Newer','back'):''}${next!=null?btn('next-chats','Older','arrow'):''}</div>`;
    return `<div class="pager"><span>${offset+1} – ${offset+records.length} ${clipped?'· Refine search for more':''}</span>${offset?btn('prev','Previous','back'):''}${next!=null?btn('next','Next','arrow'):''}</div>`
}
const shown=()=>person?records.filter(r=>r.author===person):records;
function typeOptions(active,list=types){return list.map(t=>`<option value="${text(t)}" ${t===active?'selected':''}>${text(pretty(t))}</option>`).join('')}
function controls(){
    const agents=Array.from(new Set(records.map(r=>r.author).concat(person?[person]:[])));
    return `<div class="tools">${tab==='sessions'?'':`<select id="kind" aria-label="Memory type"><option value="">All types</option>${typeOptions(kind)}</select>`}
    <select id="person" aria-label="Filter this page by author" title="Filter authors on this page"><option value="">All authors</option>${typeOptions(person,agents)}</select>
    ${tag?btn('clear-tag','#'+tag,'close'):''}${query?btn('clear-query',query,'close'):''}</div>`;
}

const backups=new Map();
let lastStamp='',busy=false,wanted=null;
async function load(prefer=null,quiet=false){
    if(tab==='catalog')return catalog();
    if(ended || !project)return;
    const run=++epoch;
    busy=true;
    const oldScroll=view.scrollTop;
    let verified=null;
    if(!quiet){
        pending=true;
        destroyGraph();closeDrawer();navigation();
        view.innerHTML='<div class="empty">Loading project…</div>';
    }
    const waiting=()=>ended||epoch!==run;
    try{
        const stamp=await request('change');
        if(waiting())return;
        const meta=await request('status');
        if(waiting())return;
        verified=meta;
        const sessions=tab==='sessions', history=tab==='conversations';
        const page=history?await request('conversations',{offset}):await request('list',{query,kind,tag:sessions?'rolling-summary':tag,offset,limit:100});
        if(waiting())return;
        const activity=history||query||kind||tag||offset||sessions?await request('list',{limit:5}):page;
        if(waiting() || (quiet && modal.open))return;
        if(!page.items.length&&offset){offset=0;return await load()}
        status=meta;recent=activity.items;lastStamp=JSON.stringify(stamp);
        if(history)archiveRows=page.items;
        records=history?[]:page.items;next=page.next_offset;clipped=page.truncated;
        const keep=quiet?(history?chatId:wanted):null;
        const choices=history?archiveRows:shown();
        const focus=prefer || (choices.some(r=>r.id===keep)?keep:null) ||
            ((tab==='graph'||tab==='sessions') && window.innerWidth>1000 && !quiet?choices[0]?.id:null);
        if(!focus)closeDrawer();
        navigation();
        paint(focus,quiet);
        if(quiet)view.scrollTop=oldScroll;
        if(focus && !['settings','conversations'].includes(tab)){
            const r=records.find(r=>r.id===focus);
            const reading=chatId&&selected?.id===focus;
            if(!quiet||!reading&&(tab==='sessions'||selected?.id!==focus||selected?.revision!==r?.revision||selected?.generation!==status.generation)){
                try{await inspect(focus,false)}
                catch(e){if(!waiting())closeDrawer();throw e}
            }
        }
    }catch(e){
        if(!waiting()){
            if(tab==='conversations'||tab==='settings'){
                status=verified||{...status,archive:null,archiveAvailable:false};
                navigation();
                closeDrawer();
                if(tab==='conversations'){
                    archiveRows=[];
                    conversations(e.message);
                    return;
                }
                if(quiet&&status.usage)settings();
            }
            if(!quiet){pending=false;view.innerHTML=empty('Couldn’t load this view',e.message,btn('reset','Clear filters','refresh'))}
            else fail(e);
        }
    }finally{if(run===epoch)busy=false}
}
function paint(focus,quiet=false,approach=false){
    pending=false;
    const sessions=tab==='sessions', history=tab==='conversations';
    const items=history?chatRecords():shown();
    const space=items.length>0&&(tab==='graph'||(spatial&&(sessions||history)));
    if(!quiet || !graph || !space)destroyGraph();
    view.className=space&&tab!=='graph'?'graph graph-'+tab:tab;
    view.scrollTop=0;
    if(tab==='settings')return settings();
    if(history&&!space)return conversations();
    if(space){
        const noun=history?'conversation':sessions?'session':'memory';
        const plural=noun==='memory'?'memories':noun+'s';
        const narrowed=history?chatQuery.trim():sessions?person:'';
        const hint=`${items.length} ${items.length===1?noun:plural}${next!=null||offset?' on this page':''}${narrowed?' · Filter: '+narrowed:''}`;
        if(quiet && graph){
            $('.graph-header p').textContent=hint+' · '+project.name;
            $('.scene .pager')?.remove();
            if(offset||next!=null)$('.scene').insertAdjacentHTML('beforeend',pagebar());
            graph.setData(items,focus||null);
            return;
        }
        view.innerHTML=`<div class="scene">
          <canvas id="space" tabindex="0" aria-label="Interactive 3D ${noun} graph. Drag to rotate. Use ${tab==='graph'?'the Memories view':'List view'} for a text list."></canvas>
          <div class="graph-header"><div><h1>${pretty(noun)} graph</h1><p>${text(hint)} <span>·</span> ${text(project.name)}</p></div>
          <button type="button" data-do="as-list" class="glass">${icon(tab==='graph'?'memory':'list')} List view</button></div>
          <div id="tip" hidden></div>
          <div class="graph-footer">
            <div class="legend">${[pretty(noun),'Type',history?'Model':'Tag',history?'Agent':'Author'].map((l,i)=>`<span><i class="swatch s${i}"></i>${l}</span>`).join('')}</div>
            <div class="graph-actions"><button class="glass" data-do="orbit" aria-pressed="false">${icon('orbit')}Orbit</button>
            <div class="magnify glass">${ib('out','Zoom out','minus')}${ib('in','Zoom in','plus')}${ib('fit','Reset view','fit')}</div></div>
          </div>
          ${offset||next!=null?pagebar():''}</div>`;
        const tip=$('#tip');
        const orbit=$('[data-do=orbit]');
        if(matchMedia('(prefers-reduced-motion: reduce)').matches){
            orbit.disabled=true;orbit.title='Continuous rotation is disabled by Reduce Motion';
        }
        graph=new window.MemoryGraph($('#space'),{
            onPick:id=>(history?showChat(id):inspect(id)).catch(fail),
            onHover:h=>{
                tip.hidden=!h;if(!h)return;
                tip.textContent=h.title+(h.detail?' · '+h.detail:'');
                tip.style.left=Math.max(8,Math.min(view.clientWidth-tip.offsetWidth-12,h.x+14))+'px';
                tip.style.top=Math.max(10,Math.min(view.clientHeight-tip.offsetHeight-10,h.y-43))+'px';
            },
            onFacet:f=>{
                const session=f.kind==='type'&&f.value==='session';
                // These hubs only highlight their connections; there is no narrower page to open.
                if(history||(sessions&&session))return;
                if(sessions&&f.kind==='author'){person=f.value;closeDrawer();return setSpatial(false)}
                resetFilters();tab=session?'sessions':'memories';
                if(f.kind==='author')person=f.value;
                if(f.kind==='tag')tag=f.value;
                if(f.kind==='type'&&!session)kind=f.value;
                load();
            }
        });
        graph.setData(items,focus||null,approach);
        return;
    }
    const rows=items.map(r=>`<button class="record ${r.id===focus?'active':''}" data-record="${text(r.id)}">
        <span class="record-icon">${icon(sessions?'sessions':'memory')}</span>
        <span class="record-title"><strong>${text(r.title)}</strong><small>${text(sessions?'Revision '+r.revision:pretty(r.type))}${tagsOf(r).slice(0,2).map(t=>' · #'+text(t)).join('')}</small></span>
        ${author(r)}<time title="${fmt(r.updated_at)}">${age(r.updated_at)}</time>${icon('right')}</button>`).join('');
    const filtered=!!(tag||person||query||kind);
    const none=empty(filtered?'No matching memories':sessions?'No session summaries yet':'No memories yet',
        filtered?'Try another search or clear the filters.':sessions?'Rolling summaries appear after a connected agent reports a useful outcome.':'Save a decision, a fix, or something useful for your next session.',
        filtered?btn('reset','Clear filters','refresh'):sessions?'':btn('new','New memory','plus','primary'));
    view.innerHTML=`<div class="page"><div class="heading"><h1>${tabs[tab][0]}</h1>${tab==='memories'?btn('graph','3D graph','graph'):sessions?`<div class="heading-actions">${rows?btn('spatial','3D graph','graph'):''}${canImport?btn('import-one','Import history','download'):''}</div>`:''}</div>
        ${tab!=='graph'?controls():''}${rows?'<div class="rows">'+rows+'</div>':none}
        ${offset||next!=null?pagebar():''}</div>`;
    if(sessions&&selected&&selected.id===focus)markRow(focus);
    if($('#kind'))$('#kind').onchange=e=>{kind=e.target.value;offset=0;person='';load()};
    if($('#person'))$('#person').onchange=e=>{person=e.target.value;closeDrawer();paint(null)};
}
function closeDrawer(){
    ++detail;selected=null;wanted=null;chatId=null;drawer.replaceChildren();drawer.hidden=true;
    $$('.record.active').forEach(el=>el.classList.remove('active'));
    graph?.select(null);
}
function panelHead(label){
    return `<div class="panel-top"><span>${label}</span>${ib('close-detail','Close details','close')}</div>`;
}
async function inspect(id,animate=true){
    if(!id||working||ended)return;
    if(chatId&&id!==selected?.id){
        closeDrawer();
        graph?.select(id);
    }
    const seq=++detail, run=epoch;
    wanted=id;
    let item;
    try{item=await request('inspect',{id})}
    catch(e){if(seq===detail&&run===epoch)wanted=selected?.id||null;throw e}
    if(seq!==detail || run!==epoch || ended)return;
    details(item);
    if(animate)graph?.select(id);
    markRow(id);
}
function details(item){
    selected=item;chatId=null;drawer.hidden=false;
    const auto=item.tags.includes('zam-auto-v1');
    const tags=tagsOf(item);
    const names=tags.map(t=>`<button class="tag" data-tag="${text(t)}">#${text(t.replace(/^thread-/,'Thread setting · ').replace(/^model-/,'Model · '))}</button>`).join('');
    const meta=[[ 'Author',author(item)],['Updated',text(fmt(item.updated_at))],['Revision','v'+item.revision],
        ...(item.expires_at?[['Expires',text(fmt(item.expires_at))]]:[])];
    drawer.innerHTML=panelHead(isSession(item)?'Session details':'Memory details')+`<div class="panel-content">
      ${chip(item)}<h2>${text(item.title)}</h2>
      <p class="copy">${text(item.content)}</p>
      ${tags.length?`<div class="tags">${names}</div>`:''}
      <dl>${meta.map(([l,v])=>`<div><dt>${l}</dt><dd>${v}</dd></div>`).join('')}</dl>
      ${item.sources?.length?`<details><summary>Sources · ${item.sources.length}</summary><pre>${text(JSON.stringify(item.sources,null,2))}</pre></details>`:''}
      ${archiveKey.test(item.archiveId)?btn('view-chat','View conversation','chat','history'):''}
      ${item.revision>1?btn('history','Revision history','sessions','history'):''}
      ${auto?'<p class="note">Agent-managed record. Save a separate correction to keep automatic updates working.</p>':''}</div>
      <div class="panel-end">${auto?btn('new','New memory','plus'):btn('edit','Edit memory','edit')}${ib('delete','Delete memory','trash')}</div>`;
}
function markRow(id){
    $$('.record .excerpt').forEach(el=>el.remove());
    if(tab==='sessions'){
        const row=$$('.record').find(el=>el.dataset.record===id);
        if(row){
            const excerpt=document.createElement('span');
            excerpt.className='excerpt';excerpt.textContent=selected.content;
            row.querySelector('.record-title').append(excerpt);
        }
    }
    $$('.record').forEach(el=>el.classList.toggle('active',el.dataset.record===id));
}
async function versions(start=0){
    const seq=detail, record=selected, ticket=++popupVersion;
    const result=await request('history',{id:record.id,offset:start,limit:10});
    if(seq!==detail||ended||ticket!==popupVersion)return;
    popup('Revision history',`<h3>${text(record.title)}</h3>${(start?[]:[record]).concat(result.items).map(r=>`<section class="version"><small>v${r.revision} · ${text(r.last_editor)} · ${fmt(r.updated_at)}</small><b>${text(r.title)}</b><p class="copy">${text(r.content)}</p></section>`).join('')}
        <div class="dialog-actions">${start?btn('earlier-page','Newer','back'):''}${result.next_offset!=null?btn('later-page','Older','arrow'):''}</div>`);
    modal.dataset.offset=String(start);modal.dataset.next=String(result.next_offset);
}
function settings(){
    const u=status.usage;
    view.innerHTML=`<div class="page settings-page"><h1>Settings</h1>${setupAvailable?`<section><h2>${icon('code')} Agent connections</h2><p>Change your projects folder or connect Codex and Claude Code.</p>${btn('setup','Set up agents','settings')}</section>`:''}<section><h2>${icon('light')} Appearance</h2>${appearance()}</section>
      <section><h2>${icon('folder')} ${text(project.name)}</h2>
      <p class="path">${text(project.path||'No matching folder')}</p>
      <dl><div><dt>Stored memories</dt><dd>${u.records}${u.max_records?' / '+u.max_records:''}</dd></div>
      <div><dt>Previous revisions</dt><dd>${u.revisions}</dd></div>
      <div><dt>Database size</dt><dd>${bytes(u.db_bytes)}${u.max_db_bytes?' / '+bytes(u.max_db_bytes):''}</dd></div></dl></section>
      <section><h2>${icon('chat')} Conversation archive</h2>${archiveControl()}</section>
      <section><h2>${icon('database')} Backup</h2><p>Create a verified private snapshot of the current memory database and its history. Conversation archives are separate.</p>
      ${status.exists?btn('backup','Create backup','download'):'<p>No database to back up.</p>'}<p class="path" id="backup-report" role="status"></p></section>
      <section><h2>${icon('power')} Local dashboard</h2><p>Close the last tab to stop the server. Quit dashboard closes all connections to this launch. Your agent memory remains available.</p>${btn('quit','Quit dashboard','power')}</section></div>`;
    backupState();
}
function archiveControl(){
    if(project.key==='manual')return '<p>Recording status and conversations are unavailable when opening a store directly.</p>';
    if(typeof status.archive!=='boolean')return '<p>Recording status unknown. Check the configured projects folder and private archive permissions.</p>';
    if(!status.archiveAvailable)return `<p>Recording preference in this data folder is ${status.archive?'on':'off'}. Existing files are retained.</p><p>Open the default dashboard with a connected agent to control future recording.</p>`;
    return `<p>${status.archive?'On for this project. Connected agents save new prompts and final replies in private local plaintext.':'Off for this project. Existing files are retained.'}</p>${btn('toggle',status.archive?'Turn recording off':'Enable recording…','lock')}`;
}
const clientName=c=>c==='claude'?'Claude Code':c==='codex'?'Codex':'';
const chatLabels=r=>[...new Set((r.labels||[]).map(String).filter(Boolean))];
const chatDate=r=>{const at=Date.parse(r.updated_at)/1000;return at?fmt(at):'Date unavailable'};
function chatMatches(){
    const needle=chatQuery.trim().toLowerCase();
    return archiveRows.filter(r=>[chatDate(r),clientName(r.client),...chatLabels(r)].join(' ').toLowerCase().includes(needle));
}
// Graph nodes carry list metadata only. The id is a lookup key and is never displayed.
function chatRecords(){
    return chatMatches().map(r=>({id:r.id,chat:true,title:chatDate(r),type:'conversation',
        author:clientName(r.client),tags:chatLabels(r),updated_at:Date.parse(r.updated_at)/1000||0}));
}
function conversations(error=''){
    destroyGraph();view.className='conversations';
    const rows=archiveRows.map((r,i)=>`<button class="record ${r.id===chatId?'active':''}" data-chat="${i}">${icon('chat')}<span class="record-title"><strong>${text(chatDate(r))}</strong><small>${text([clientName(r.client),chatLabels(r).join(' · ')||'Open to see available models'].filter(Boolean).join(' · '))} · ${bytes(r.bytes)}</small></span>${icon('right')}</button>`).join('');
    const filters=rows?`<label class="filter chat-filter">${icon('search')}<input type="search" id="chat-filter" placeholder="Filter by model, agent or date on this page…" aria-label="Filter conversations on this page by model, agent or date" autocomplete="off"></label><p class="note" id="chat-none" role="status" hidden>No conversations match this filter.</p>`:'';
    const body=error?empty('Couldn’t load conversations',error,btn('refresh','Try again','refresh'))
        :project.key==='manual'?''
        :rows?'<div class="rows">'+rows+'</div>'
        :empty('No conversations saved','Session summaries are kept separately.',btn('sessions','View sessions','sessions'));
    view.innerHTML=`<div class="page"><div class="heading"><h1>Conversations</h1><div class="heading-actions">${rows&&!error?btn('spatial','3D graph','graph'):''}${canImport?btn('import-full','Import conversations','download'):''}</div></div><div class="archive">${archiveControl()}</div>${filters}${body}${!error&&(offset||next!=null)?pagebar():''}</div>`;
    const filter=$('#chat-filter');
    if(!filter)return;
    const draw=()=>{
        const found=new Set(chatMatches());
        for(const row of view.querySelectorAll('[data-chat]')){
            row.hidden=!found.has(archiveRows[Number(row.dataset.chat)]);
        }
        $('#chat-none').hidden=found.size>0;
        const open=$('[data-do=spatial]');
        if(open)open.disabled=!found.size;
    };
    filter.value=chatQuery;
    filter.oninput=()=>{chatQuery=filter.value;draw();if(chatId&&!chatMatches().some(r=>r.id===chatId))closeDrawer()};
    draw();
}
// Runs only from an explicit click or node pick. Refreshes keep an open chat without fetching it again.
async function showChat(id,before=null){
    if(!archiveKey.test(id)||working||ended)return;
    if(!selected&&id!==chatId){
        drawer.replaceChildren();drawer.hidden=true;
        $$('[data-chat].active').forEach(el=>el.classList.remove('active'));
    }
    const seq=++detail, prior=chatId;
    chatId=id;
    if(selected&&wanted!==selected.id){wanted=selected.id;graph?.select(wanted)}
    let r;
    try{r=await request('conversation',{id,...(before?{before}:{})})}
    catch(e){
        if(seq===detail&&(id!==prior||drawer.hidden)){if(selected)chatId=null;else closeDrawer()}
        throw e;
    }
    if(seq!==detail||ended)return;
    const inside=drawer.contains(document.activeElement);
    drawer.hidden=false;
    $$('[data-chat]').forEach(el=>el.classList.toggle('active',archiveRows[Number(el.dataset.chat)]?.id===id));
    drawer.innerHTML=panelHead('Conversation')+`<div class="panel-content" tabindex="-1">${selected?btn('session-detail','Back to summary','back','history'):''}${r.before?btn('older-chat','Earlier messages','back'):r.truncated?'<p>Some messages were too large to display.</p>':''}${r.items.map(m=>`<div class="version"><small>${text(m.role==='user'?'You':(m.client||'Assistant')+' · '+modelLabel(m))} · ${text(new Date(m.time).toLocaleString())}</small><p class="copy">${text(m.text)}</p></div>`).join('')||'No readable messages.'}${before?btn('latest-chat','Most recent messages','arrow'):''}</div>`;
    drawer.querySelector('[data-do=older-chat]')?.addEventListener('click',()=>showChat(id,r.before).catch(fail));
    drawer.querySelector('[data-do=latest-chat]')?.addEventListener('click',()=>showChat(id).catch(fail));
    const panel=drawer.querySelector('.panel-content');
    panel.scrollTop=0;
    if(inside)panel.focus({preventScroll:true});
}
function sessionDetail(){
    const item=selected;
    if(!item)return;
    const row=records.find(r=>r.id===item.id);
    if(!row||row.revision!==item.revision||item.generation!==status.generation){
        closeDrawer();
        graph?.select(item.id);
        return inspect(item.id,false);
    }
    ++detail;wanted=item.id;details(item);
    drawer.querySelector('[data-do=view-chat]')?.focus({preventScroll:true});
}

function footer(label,danger=false){
    return `<div class="dialog-actions">${btn('cancel','Cancel')}<button class="${danger?'danger':'primary'}" type="submit">${label}</button></div>`;
}
function form(title,body,action){
    popup(title,`<form id="action">${body}</form>`);
    $('#action').onsubmit=async e=>{
        e.preventDefault();
        if(working)return;
        const el=e.currentTarget, values=Object.fromEntries(new FormData(el));
        working=true;el.querySelector('[type=submit]').disabled=true;
        try{await action(values)}
        catch(err){if(!ended)$('#form-error').textContent=err.message}
        finally{working=false;el.querySelector('[type=submit]').disabled=false}
    };
}
function editor(original){
    const imported=original?.tags.includes('history-import');
    const editable=imported?tagsOf(original):(original?.tags||[]);
    const internal=imported?original.tags.filter(t=>!editable.includes(t)):[];
    form(original?'Edit memory':'New memory',`
       <p>${text(project.name)} · Local project memory</p>
       <label>Title<textarea class="short" name="title" rows="1" maxlength="256" required></textarea></label>
       <label>Type<select name="type">${typeOptions(original?.type||'architectural_decision')}</select></label>
       <label>Content<textarea name="content" rows="6" required maxlength="16384" placeholder="What should the next session know?"></textarea></label>
       <label>Tags<input name="tags" placeholder="Separate with commas" value="${text(editable.join(', '))}" autocomplete="off"></label>
       <p>Keep credentials and personal information out of project memory.</p>${footer(original?'Save changes':'Save memory')}`,
       async values=>{
          const draft={...values,tags:values.tags.split(',').map(s=>s.trim()).filter(Boolean)};
          if(original){
              draft.tags=[...new Set([...internal,...draft.tags])];
              for(const field of ['title','content','tags','type']){
                  if(values[field]===defaults[field])delete draft[field];
              }
              if(!Object.keys(draft).length){modal.close();return}
          }
          const row=await request(original?'update':'save',{draft,id:original?.id,revision:original?.revision,generation:original?.generation});
          modal.close();working=false;resetFilters();if(tab!=='graph')tab='memories';
          toast('Memory saved');await load(row.id);
       });
    const fields=$('#action').elements;
    fields.title.value=original?.title||'';
    fields.content.value=original?.content||'';
    fields.tags.value=editable.join(', ');
    const defaults=Object.fromEntries(new FormData($('#action')));
    fields.title.focus();
}
function remove(){
    const r=selected;
    form('Delete memory?',`<h3>${text(r.title)}</h3><p>This permanently removes the memory and its revisions from ${text(project.name)}. Previously created backups are unaffected.</p>
      <label>Type DELETE to confirm<input name="confirm" required pattern="DELETE" autocomplete="off"></label>${footer('Delete permanently',true)}`,
      async values=>{
        await request('delete',{...values,id:r.id,revision:r.revision,generation:r.generation});
        modal.close();working=false;toast('Memory deleted');await load();
      });
}
function toggle(){
    if(!status.archiveAvailable||typeof status.archive!=='boolean')return;
    const enabled=!status.archive;
    form(enabled?'Enable conversation recording?':'Turn recording off?',`<h3>${text(project.name)}</h3>
        ${enabled?'<p>Codex and Claude Code will save future prompts and final replies in a separate local plaintext archive. Sensitive text may still be captured. This changes only the selected project.</p><label>Type RECORD to confirm<input name="confirm" required autocomplete="off" pattern="RECORD"></label>':'<p>New messages will no longer be archived. Existing files will remain.</p>'}
        ${footer(enabled?'Enable recording':'Stop recording',enabled)}`,
        async values=>{
            try{await request('archive',{...values,enabled})}
            catch(err){
                if(ended)return;
                status={...status,archive:null,archiveAvailable:false};
                modal.close();working=false;navigation();
                if(tab==='conversations')conversations();else settings();
                toast('Recording change unconfirmed. Checking the current setting…');
                return load(null,true);
            }
            modal.close();working=false;
            toast(enabled?'Recording enabled':'Recording stopped');await load();
        });
}
function backupState(){
    if(ended||tab!=='settings'||!project)return;
    const state=backups.get(project.key);
    const el=$('[data-do=backup]');
    if(!el)return;
    el.disabled=!!state?.pending;
    el.innerHTML=state?.pending?'Creating and verifying…':icon('download')+'Create backup';
    $('#backup-report').textContent=state?.message||'';
}
async function backup(){
    const key=project.key;
    if(backups.get(key)?.pending)return;
    backups.set(key,{pending:true});backupState();
    try{
        const res=await request('backup');
        backups.set(key,{message:'Verified backup saved to '+res.path});
    }catch(e){backups.set(key,{message:e.message})}
    finally{if(project?.key===key)backupState()}
}
function openList(){
    if(tab!=='graph')return setSpatial(false);
    const id=selected?.id;
    destroyGraph();tab='memories';navigation();paint(id);
}
function filterByTag(value){resetFilters();tag=value;tab='memories';return load()}
async function handle(target){
    if(working||ended)return;
    const d=target.dataset;
    if(d.themeChoice){
        const previous=theme;
        setColors(d.themeChoice);
        try{await request('theme',{value:theme})}
        catch(e){setColors(previous);throw e}
        return;
    }
    if(d.project!=null)return changeProject(projects[Number(d.project)]);
    if(d.chat!=null)return showChat(archiveRows[Number(d.chat)]?.id);
    if(d.record){
        closeMenu();
        if(tab==='catalog'||tab==='conversations'||tab==='settings'||!shown().some(r=>r.id===d.record)){
            resetFilters();tab='memories';return load(d.record);
        }
        return inspect(d.record);
    }
    if(d.tag!=null)return filterByTag(d.tag);
    const act=d.do;
    if(act!=='menu')closeMenu();
    if(setupAvailable&&(act==='setup'||act==='settings'&&!project))return showSetup();
    if(Object.hasOwn(tabs,act))return go(act);
    switch(act){
        case 'import-all':return importDialog(true);
        case 'import-one':return importDialog();
        case 'import-full':return importDialog(false,true);
        case 'projects':return choose();
        case 'menu': $('#shell').classList.toggle('show-menu');break;
        case 'cancel':modal.close();break;
        case 'refresh': if(tab==='catalog')return catalog();if(project)return load(null,true);return choose();
        case 'as-list':return openList();
        case 'spatial':return setSpatial(true);
        case 'view-chat':return showChat(selected?.archiveId);
        case 'session-detail':return sessionDetail();
        case 'new':return editor(null);
        case 'edit':return editor(selected);
        case 'delete':return remove();
        case 'history':return versions();
        case 'earlier-page':return versions(Math.max(0,Number(modal.dataset.offset)-10));
        case 'later-page':return versions(Number(modal.dataset.next));
        case 'toggle':return toggle();
        case 'backup':return backup();
        case 'reset':{const inSpace=spatial;resetFilters();spatial=inSpace;return load()}
        case 'clear-tag':tag='';offset=0;return load();
        case 'clear-query':query='';search.value='';offset=0;return load();
        case 'previous-chats':offset=Math.max(0,offset-100);chatQuery='';return load();
        case 'next-chats':offset=next;chatQuery='';return load();
        case 'prev':offset=Math.max(0,offset-100);person='';return load();
        case 'next':offset=next;person='';return load();
        case 'close-detail':closeDrawer();break;
        case 'out':graph?.zoom(0.8);break;
        case 'in':graph?.zoom(1.25);break;
        case 'fit':graph?.reset();break;
        case 'orbit':
            spinning=!spinning;graph?.spin(spinning);
            target.setAttribute('aria-pressed',String(spinning));
            target.innerHTML=icon(spinning?'pause':'orbit')+(spinning?'Pause':'Orbit');break;
        case 'quit':
            try{await request('quit',{},true)}finally{stop('You can close this tab. Open the launcher to start again.')}
            break;
    }
}
document.addEventListener('click',e=>{
    const target=e.target.closest('[data-theme-choice],[data-do],[data-project],[data-record],[data-chat],[data-tag]');
    if(target)handle(target).catch(fail);
});
modal.addEventListener('cancel',e=>{if(working)e.preventDefault()});
modal.addEventListener('close',()=>{if(!modal.open){++popupVersion;modal.replaceChildren()}});
document.addEventListener('keydown',e=>{
    if(modal.open||ended)return;
    if((e.metaKey||e.ctrlKey)&&e.key.toLowerCase()==='k'){e.preventDefault();search.focus();search.select()}
    if(e.key==='Escape'){closeMenu();if(document.activeElement!==search)closeDrawer()}
});
$('#searchbar').onsubmit=e=>{
    e.preventDefault();if(!project||working)return;
    const q=search.value.trim();resetFilters();search.value=q;query=q;
    tab='memories';load().catch(fail);
};
search.addEventListener('search',()=>{if(!search.value&&query)$('#searchbar').requestSubmit()});
window.addEventListener('pagehide',()=>{
    if(!ended)request('leave',{},true).catch(()=>{});
});
window.addEventListener('pageshow',e=>{if(e.persisted&&!ended)request('join').catch(()=>stop('Open the launcher to reconnect.'))});
async function start(){
    if(!token){stop('Open a private session from the dashboard launcher.');return}
    await request('join');
    pulse=setInterval(async ()=>{
        try{await request('pulse')}
        catch{
            if(ended)return;
            if(Date.now()-lastContact>=150000)stop('The connection ended. Run the launcher to start again.');
            else toast('Lost connection. Retrying… Keep this tab open and copy any unsaved text.');
        }
    },20000);
    try{setColors((await request('theme')).theme)}catch{setColors('system')}
    const setup=await request('setup-status').catch(error=>{fail(error);return {}});
    setupAvailable=!!setup.available;
    if(setupAvailable)rootLabel=setup.config.projects;
    const initial=await request('projects');
    projects=initial.projects;canImport=initial.canImport;
    if(setupAvailable||projects.length>1&&canImport){project=projects[0]||null;await catalog()}
    else if(projects.length)await changeProject(projects[0]);
    else{navigation();view.innerHTML=empty('No projects found','Open the launcher with a Developer folder or an existing memory store.',btn('projects','Check again','refresh'))}
    if(setup.first)await showSetup(setup);
    refreshTimer=setInterval(async ()=>{
        if(ended||working||document.hidden||busy||modal.open||!project||tab==='conversations'||tab==='catalog')return;
        const id=epoch;
        try{
            const newStamp=JSON.stringify(await request('change'));
            if(id===epoch&&!modal.open&&!working&&!busy && newStamp!==lastStamp)await load(null,true);
        }catch(e){if(!ended)fail(e)}
    },9000);
}
start().catch(e=>{if(!ended){view.innerHTML=empty('Unable to open the dashboard',e.message);fail(e)}});
})();
