'use strict';
/* Setup is only available to the default user-level dashboard. */
window.openMemorySetup = function({state, popup, text, icon, apply}) {
    const names={codex:'Codex',claude:'Claude Code'};
    const files={codex:'~/.codex/hooks.json',claude:'~/.claude/settings.json'};
    const config={...state.config};
    const modal=document.querySelector('#modal');
    const get=selector=>modal.querySelector(selector);
    const progress=n=>`<div class="setup-steps" aria-label="Step ${n} of 3">
      ${['Projects','Agents','Review'].map((step,i)=>`<span ${i+1===n?'aria-current="step"':''}>${i+1} · ${step}</span>`).join('')}</div>`;
    function page(title,n,content,next,submit,back){
        popup(title,`${progress(n)}<form id="wizard">${content}
          <div class="dialog-actions">
          <button type="button" class="previous">${back?'Back':'Later'}</button>
          <button type="submit" class="primary">${next} ${icon(n===3?'check':'arrow')}</button>
          </div></form>`,'setup');
        const form=get('#wizard');
        get('.previous').onclick=back||(()=>modal.close());
        form.onsubmit=async e=>{
            e.preventDefault();
            if(form.dataset.busy)return;
            form.dataset.busy='1';
            try{await submit(new FormData(form))}
            catch(error){if(form.isConnected)get('#form-error').textContent=error.message}
            finally{delete form.dataset.busy}
        };
        modal.scrollTop=0;
        get('input:not(:disabled),button[type=submit]')?.focus({preventScroll:true});
    }
    function projects(){
        page('Set up project memory',1,`
            <p>Each project gets its own local memory. Choose the folder that holds your projects.</p>
            <label>Folder inside your home
            <span class="setup-root"><span>~/</span><input name="projects" value="${text(config.projects)}" required maxlength="500" autocomplete="off"></span></label>
            <p>Use a folder such as Developer or Work/Repos. Setup creates it if needed. Nested Git repositories get separate memories.</p>
            <div class="setup-privacy">${icon('lock')}<span>${state.recording?'Existing recording settings will be preserved.':'Conversation recording is off.'} Setup never imports old conversations.</span></div>`,
            'Choose agents',data=>{
                const folder=data.get('projects').trim();
                if(!folder||/[\\:*?"<>|]/.test(folder)||folder.split('/').some(s=>!s||s.startsWith('.')||s.trim()!==s))
                    throw Error('Use a folder inside your home. Separate folder names with a forward slash.');
                config.projects=folder;
                agents();
            });
    }
    function agents(){
        page('Connect your agents',2,`
          <p>Selected agents save short summaries and decisions after completed replies. New sessions can receive recent notes from the same project.</p>
          ${Object.entries(names).map(([id,name])=>`
          <label class="setup-choice">
            <input type="checkbox" name="client" value="${id}" ${config.clients.includes(id)?'checked':''}>
            <span><strong>${name}</strong><small>${text(files[id])}</small></span>
            <small>${state.blocked.includes(id)?'Check settings':state.installed.includes(id)?'Configured':'Optional'}</small>
          </label>`).join('')}
          <p>Uncheck an agent to remove its ZeroAgentMemory hooks. Leave both unchecked to use the dashboard on its own. Saved data stays in place.</p>`,
          'Review changes',data=>{config.clients=data.getAll('client');review()},projects);
    }
    function review(){
        const moved=config.projects!==state.config.projects;
        const ack=state.recording&&config.clients.length>0;
        page('Review setup',3,`
          <div class="setup-review">
          <strong>${icon('folder')} ~/${text(config.projects)}</strong>
          ${Object.keys(names).map(id=>`<div><span>${names[id]}</span><b>${config.clients.includes(id)?'Connect':state.installed.includes(id)?'Disconnect':'Off'}</b></div>`).join('')}
          </div>
          <p>Setup backs up changed settings privately. Each connection adds commands for session start, prompt submission and completed replies. Agents may send recalled notes to their model provider.</p>
          ${moved?'<p>Default recording starts off in the new folder. Individual project choices stay in place.</p>':''}
          ${ack?`<label class="setup-choice"><input type="checkbox" name="ack" required><span>Keep existing project recording choices. Selected agents may save future prompts and replies as local plaintext.</span></label>`:
            `<p>${state.recording?'Existing archive preferences stay in place.':'Full conversation recording stays off. You can enable it later in Projects.'}</p>`}
          <details><summary>Portable settings</summary><pre>${text(JSON.stringify(config,null,2))}</pre></details>`,
          'Apply setup',async data=>{
              for(const button of modal.querySelectorAll('button'))button.disabled=true;
              try{await apply(config,data.has('ack'))}
              finally{for(const button of modal.querySelectorAll('button'))button.disabled=false}
              const codex=config.clients.includes('codex');
              popup('Setup saved',`<div class="setup-done">
                <p>${config.clients.length?'Restart the selected clients and start a fresh session in a project under':'Open a project under'} <strong>~/${text(config.projects)}</strong>.</p>
                ${codex?'<p>In Codex, open <code>/hooks</code> and review the three ZeroAgentMemory commands. They run only after you trust them.</p>':''}
                ${config.clients.includes('claude')?'<p>In Claude Code, check <code>/hooks</code> and review any prompt about the new commands.</p>':''}
                <p>${moved?'The new folder default is off. Individual project choices are unchanged.':state.recording?'Your existing recording choices are unchanged.':'Conversation recording is off.'}</p>
                <div class="dialog-actions"><button class="primary" data-do="cancel">View projects</button></div></div>`,'setup');
              get('.primary').focus();
          },agents);
    }
    projects();
};
