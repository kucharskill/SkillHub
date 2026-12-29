import assert from 'node:assert/strict';
import {spawn,execFileSync} from 'node:child_process';
import {once} from 'node:events';
import {rename, stat, mkdir, mkdtemp, copyFile, readFile, writeFile, rm, readdir} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {createServer} from 'node:net';
import {setTimeout as delay} from 'node:timers/promises';
import test from 'node:test';

const binary = process.platform === 'win32' ? 'skill-hub.exe' : 'skill-hub';
const legacy='2025-11-25', modern='2026-07-28';
const info={name:'catalog-test',version:'1'};

async function eventually(check) {
  const end=Date.now()+10000;
  for(;;){
    try { await check(); return; }
    catch(error) {
      if(Date.now()>=end) throw error;
      await delay(100);
    }
  }
}

function physical(text,root,file){
  const [base,doc]=text.split('\n');
  assert.equal(base.trimEnd(),'Local root: '+root.replaceAll('\\','/'));
  assert.equal(doc,'Local file (if truncated): '+file.replaceAll('\\','/'));
  const separator='\n\n---\n\n';
  assert.ok(text.includes(separator));
  return text.slice(text.indexOf(separator)+separator.length);
}

async function server(t,settings,{occupied=false,custom=false,gui=false,legacyYaml=false}={}) {
  await mkdir('.tmp',{recursive:true});
  const dir=await mkdtemp(resolve('.tmp/categories-'));
  const exe=join(dir,binary);
  const config=join(dir,'skill-hub.json');
  const profile=join(dir,custom?'custom-profile':'data');
  const env={...process.env,SKILLHUB_DISABLE_AUTO_SYNC:'1',TEMP:dir,TMP:dir,TMPDIR:dir,SKILLHUB_LOG:'summary'};
  let child, closed, blocker, url, token, seq=0, stderr='';
  async function stop(){
    if(child && child.exitCode===null && !child.signalCode)child.kill();
    await closed;
  }
  t.after(async()=>{
    await stop();
    blocker?.close();
    await rm(dir,{recursive:true,force:true,maxRetries:4});
  });
  await copyFile(process.env.SKILL_HUB_BINARY || join('target','debug',binary),exe);
  if(legacyYaml)await writeFile(join(dir,'skillhub.yaml'),settings);
  else if(settings)await writeFile(config,JSON.stringify({updatePath:binary,...settings}));
  const schema=JSON.parse(execFileSync(exe,['--schema'],{encoding:'utf8',env}));
  assert.deepEqual(schema.required,['skills']);
  const reserve=createServer();
  reserve.listen(0,'127.0.0.1');
  await once(reserve,'listening');
  const preferred=reserve.address().port;
  if(occupied)blocker=reserve;
  else await new Promise(done=>reserve.close(done));
  const args=[...(gui?[]:['--headless']),'--http-port',String(preferred)];
  if(custom)args.push('--profile-dir',profile);
  const headers={'content-type':'application/json',accept:'application/json, text/event-stream'};
  async function start(){
    child=spawn(exe,args,{env,windowsHide:true,stdio:['ignore','ignore','pipe']});
    closed=once(child,'close');
    child.stderr.on('data',data=>{stderr+=data});
    for(let i=0;i<200;i++){
      if(child.exitCode!==null)assert.fail(stderr);
      let runtime;
      try{runtime=JSON.parse(await readFile(join(profile,'runtime.json'),'utf8'))}catch{}
      if(runtime?.pid===child.pid){
        if(occupied)assert.notEqual(runtime.port,preferred);
        else assert.equal(runtime.port,preferred);
        url='http://127.0.0.1:'+runtime.port+'/mcp';
        token=JSON.parse(await readFile(join(profile,'http-token.json'),'utf8'));
        headers.authorization='Bearer '+token;
        return;
      }
      await delay(25);
    }
    assert.fail('No runtime descriptor: '+stderr);
  }
  await start();
  async function rpc(method,params={},version=legacy){
    const extra={...headers};
    if(version===modern){
      delete extra['mcp-session-id'];
      extra['mcp-protocol-version']=version;
      extra['mcp-method']=method;
      if(params.name) extra['mcp-name']=params.name;
      params={...params,_meta:{'io.modelcontextprotocol/protocolVersion':modern,'io.modelcontextprotocol/clientInfo':info,'io.modelcontextprotocol/clientCapabilities':{}}};
    }
    const notification=method.startsWith('notifications/');
    const id=notification?undefined:++seq;
    const r=await fetch(url,{headers:extra,method:'POST',signal:AbortSignal.timeout(6000),
      body:JSON.stringify({jsonrpc:'2.0',id,method,params})});
    if(!r.ok)assert.fail(method+' '+r.status+' '+await r.text());
    if(notification)return;
    if(method==='initialize'){
      headers['mcp-session-id']=r.headers.get('mcp-session-id');
      assert.ok(headers['mcp-session-id']);
      headers['mcp-protocol-version']=legacy;
    }
    const body=await r.text();
    const messages=body.startsWith('{')?[JSON.parse(body)]:body.split('\n').filter(l=>l.startsWith('data:') && l.slice(5).trim()).map(l=>JSON.parse(l.slice(5)));
    const reply=messages.find(m=>m.id===id);
    assert.ok(reply && !reply.error,body);
    return reply.result;
  }
  const init=await rpc('initialize',{protocolVersion:legacy,capabilities:{},clientInfo:info});
  assert.equal(init.serverInfo.name,'skillhub');
  await rpc('notifications/initialized');
  async function call(name,args={},fail=false){
    const r=await rpc('tools/call',{name,arguments:args});
    assert.equal(Boolean(r.isError),fail,JSON.stringify(r.content));
    assert.equal(r.content.length,1);
    assert.equal(r.content[0].type,'text');
    assert.deepEqual(r.structuredContent,name==='get_skill'&&!fail?JSON.parse(r.content[0].text):undefined);
    return r.content[0].text;
  }
  return {dir,config,profile,call,rpc,headers,url,activity:()=>stderr,tools:async()=> (await rpc('tools/list')).tools,
    duplicate:()=>execFileSync(exe,args,{env,timeout:5000,stdio:['ignore','pipe','pipe']}).toString().trim()===token,
    restart:async()=>{const prev=token;await stop();await start();assert.ok(prev===token)}};
}

test('loopback authentication, port fallback, single instance and restored session',async t=>{
  const s=await server(t,{skills:[]},{occupied:true});
  assert.equal((await fetch(s.url)).status,401);
  assert.equal((await fetch(s.url,{headers:{...s.headers,origin:'https://example.org'}})).status,403);
  assert.ok(s.duplicate());
  assert.ok((await s.rpc('server/discover',{},modern)).supportedVersions.includes(modern));
  assert.ok((await s.rpc('tools/list',{},modern)).tools.some(x=>x.name==='skills_read'));
  const modernCatalog=await s.rpc('tools/call',{name:'skills_read',arguments:{}},modern);
  assert.equal(modernCatalog.structuredContent,undefined);
  assert.equal(modernCatalog.content[0].text,'No categories.');
  await s.call('add_category',{id:'demo'});
  await s.restart();
  assert.match(await s.call('skills_for_demo'),/^Content: Full document[\s\S]*\n---\n\n# Demo\n\nSkills for demo$/);
  const logs=await s.rpc('tools/call',{name:'logs',arguments:{}});
  assert.ok(JSON.parse(logs.content[0].text).events.length);
});

test('custom profile isolates publications and preserves a byte-exact settings backup',async t=>{
  const settings={profileBackupDir:'./backup',skills:[{id:'demo',source:'npm:demo',category:'files'}]};
  const s=await server(t,settings,{custom:true});
  const file=join(s.profile,'published','skillhub','demo');
  await mkdir(file,{recursive:true});
  await writeFile(join(file,'SKILL.md'),'Custom profile');
  assert.equal(physical(await s.call('skills_read',{path:'skill://skillhub/demo/SKILL.md'}),file,join(file,'SKILL.md')),'Custom profile');
  assert.equal(await readFile(join(s.dir,'backup','skill-hub.json'),'utf8'),await readFile(s.config,'utf8'));
  assert.ok(!(await readdir(s.dir)).includes('data'));
});

test('Windows tray startup serves MCP without stdin',{skip:process.platform!=='win32'},async t=>{
  const s=await server(t,{skills:[]},{gui:true});
  await delay(900);
  assert.equal(await s.call('skills_read'),'No categories.');
});
test('standalone defaults, summary, full category and local URI',async t=>{
  const {call,dir,rpc,tools}=await server(t);
  const defaults=JSON.parse(await readFile(join(dir,'skill-hub.json'),'utf8'));
  assert.equal(defaults.updatePath,'https://api.github.com/repos/kucharskill/SkillHub/releases/latest');
  assert.equal(defaults.httpPort,31323);
  assert.equal(defaults.profileBackupDir,'');
  assert.equal(defaults.skills.length,12);
  const summary=await call('skills_read');
  assert.equal(summary.match(/\/SKILL\.md/g).length,3);
  assert.match(summary,/High: wordcraft\.md, pdfcraft\.md\. Low: artcraft\.md\./);
  assert.doesNotMatch(summary,/categories\/|tailwindcss-3|Choose a document workflow/);
  const list=await tools();
  assert.ok(!list.some(t=>['skills_category','skills_catalog','skills_documents'].includes(t.name)));
  assert.match(list.find(t=>t.name==='skills_for_documents').description,/Discover skills and user preferences.*PDFs/);
  assert.deepEqual(Object.keys(list.find(t=>t.name==='skills_read').inputSchema.properties),['path']);
  const docs=await call('skills_for_documents');
  for(const path of ['documents.md','skill://skillhub/documents/SKILL.md'])
    assert.equal(await call('skills_read',{path}),docs);
  assert.equal(await call('skills_read',{uri:'skill://skillhub/categories/documents.md'}),docs);
  assert.equal(await call('skills_catalog'),summary);
  for(const args of [{path:''},{path:null},{other:'documents'},{path:'documents.md',uri:'documents'}])
    await call('skills_read',args,true);
  assert.doesNotMatch(summary+docs,/Local (root|file):/);
  assert.match(docs,/Choose a document workflow/);
  assert.match(docs,/wordcraft\/SKILL.md\) \[High\] Edit Word/);
  assert.equal(await call('skills_catalog',{category:'documents'}),docs);
  assert.equal(await call('skills_read',{path:'skill://skillhub/categories/documents.md'}),docs);
  const dev=await call('skills_for_development');
  assert.match(dev,/Select the correct Tailwind/);
  assert.doesNotMatch(dev,/tailwindcss-3|pennant-development/);
  const md=await call('skills_catalog',{skill:'tailwindcss'});
  assert.match(md,/tailwindcss-3/);
  assert.equal(md,await call('skills_read',{path:'skill://skillhub/tailwindcss/SKILL.md'}));
  assert.equal(JSON.parse(await call('get_skill',{id:'tailwindcss-4'})).hidden,undefined);
  const modernSkill=await rpc('tools/call',{name:'get_skill',arguments:{id:'tailwindcss-4'}},modern);
  assert.equal(modernSkill.structuredContent.hidden,undefined);
  assert.equal(modernSkill.content[0].text,'tailwindcss-4: read response.structuredContent for the settings.');
  for(const args of [{skill:'demo',category:'documents'},{category:'invalid'},{id:'documents'},{skill:null}])await call('skills_catalog',args,true);
  await call('skills_category',{id:'documents'},true);
  await call('skills_read',{path:'skill://skillhub/categories/documents'},true);
});

test('category edits and removal preserve addressable skills',async t=>{
  const settings={skills:[]};
  const {call,tools,config,dir}=await server(t,settings);
  assert.equal(JSON.parse(await readFile(config,'utf8')).updatePath,binary);
  await mkdir(join(dir,'skills','demo'),{recursive:true});
  await writeFile(join(dir,'skills','demo','SKILL.md'),'---\nname: original\ndescription: Upstream\n---\nHello');
  const skill={id:'demo',category:'office-tools',source:'./skills/demo'};
  assert.equal(await call('add_skill',skill),'Added skill://skillhub/demo/SKILL.md');
  const defaults=await call('skills_for_office-tools');
  assert.match(defaults,/# Office Tools\n\nSkills for office tools/);
  assert.match(defaults,/Upstream/);
  const category={id:skill.category};
  const uri='skill://skillhub/office-tools/SKILL.md';
  assert.equal(await call('edit_category',{...category,markdown:'Prefer demo.',tool:false}),'Updated '+uri);
  assert.ok(!(await tools()).some(x=>x.name==='skills_for_office-tools'));
  await call('skills_for_office-tools',{},true);
  const view=await call('skills_catalog',{category:skill.category});
  assert.match(view,/Prefer demo\./);
  assert.match(view,/Skills for office tools/);
  assert.equal(await call('skills_read',{path:uri}),view);
  await call('edit_category',{...category,markdown:null,tool:null});
  assert.equal(await call('skills_for_office-tools'),defaults);
  const before=await readFile(config,'utf8');
  await call('add_skill',skill,true);
  await call('edit_skill',{id:'demo',priority:'hight'},true);
  await call('edit_skill',{id:'demo',entry:'../escape.md'},true);
  assert.equal(await readFile(config,'utf8'),before);
  await call('edit_skill',{id:'demo',description:'In category'});
  assert.match(await call('skills_for_office-tools'),/In category/);
  await call('edit_category',{...category,children:[]});
  assert.doesNotMatch(await call('skills_for_office-tools'),/demo/);
  const hidden=await call('skills_read',{path:'skill://skillhub/demo/SKILL.md'});
  assert.match(hidden,/Hello/);
  assert.equal(await call('skills_catalog',{skill:'demo'}),hidden);
  await call('skills_read',{path:'skill://skillhub/demo/../escape.md'},true);
  assert.equal(await call('delete_skill',{id:'demo'}),'Removed skill://skillhub/demo/SKILL.md');
  await call('delete_category',category);
  assert.equal(await call('skills_read'),'No categories.');
  assert.equal(await call('add_category',{id:'documents'}),'Added skill://skillhub/documents/SKILL.md');
  assert.match(await call('skills_for_documents'),/Skills for documents/);
  assert.equal(await call('delete_category',{id:'documents'}),'Removed skill://skillhub/documents/SKILL.md');
});

test('legacy YAML migration and manual changes are reflected on the next request',async t=>{
  const yaml = 'skills:\n  - id: wordcraft\n    source: https://github.com/gokalpgecekusu/artcraft-skills.git\n    entry: wordcraft/SKILL.md\n    category: documents\n';
  const {call,config,tools}=await server(t,yaml,{legacyYaml:true});
  const migrated=JSON.parse(await readFile(config,'utf8'));
  assert.equal(migrated.skills[0].id,'wordcraft');
  assert.equal(await readFile(join(config,'..','skillhub.yaml'),'utf8'),yaml);
  const override=documents=>writeFile(config,JSON.stringify({...migrated,categories:{documents}}));
  const view=await call('skills_for_documents');
  assert.match(view,/Skills for documents/);
  assert.match(view,/\[Medium\]/);
  await override({markdown:'Line one\nLine two\n'});
  const partial=await call('skills_for_documents');
  assert.match(partial,/Line one\nLine two\n/);
  assert.match(partial,/Skills for documents/);
  await override({description:'Office files'});
  assert.match((await tools()).find(x=>x.name==='skills_for_documents').description,/Office files/);
  await writeFile(config,JSON.stringify(migrated));
  assert.equal(await call('skills_for_documents'),view);
});

test('Markdown links stay inside the source across nested and unregistered siblings',async t=>{
  const {dir,call}=await server(t,{skills:[{id:'demo',category:'test',source:'./skills/pkg',entry:'app/index.md'}]});
  const pkg=join(dir,'skills','pkg');
  await mkdir(join(pkg,'app','rules'),{recursive:true});
  await mkdir(join(pkg,'other'));
  const entry=join(pkg,'app','index.md');
  const source='[Guide](rules/first.md)\n\n[Outside](https://example.org/first.md)\n\n~~~md\n[Guide](rules/first.md)\n~~~';
  await writeFile(entry,source);
  await writeFile(join(pkg,'app','rules','first.md'),'[**Other**](../../other/two%20words.md#part "See this")');
  await writeFile(join(pkg,'other','two words.md'),'# Part\n[Back](../app/index.md)');
  const read=path=>call('skills_read',{path:'skill://skillhub/demo/'+path});
  const rendered=await read('SKILL.md');
  const base=join(pkg,'app');
  assert.equal(physical(rendered,base,entry),source.replace('rules/first.md','skill://skillhub/demo/rules/first.md'));
  assert.equal(physical(await read('rules/first.md'),base,join(base,'rules','first.md')),'[**Other**](skill://skillhub/demo/../other/two%20words.md#part "See this")');
  assert.equal(physical(await read('../other/two%20words.md#part'),base,join(pkg,'other','two words.md')),'# Part\n[Back](skill://skillhub/demo/SKILL.md)');
  assert.equal(await readFile(entry,'utf8'),source);
  await writeFile(join(pkg,'..','outside.md'),'Not part of this source');
  for(const path of ['../../outside.md','%2e%2e/%2e%2e/outside.md','@source/app/index.md']){
    await call('skills_read',{path:'skill://skillhub/demo/'+path},true);
  }
  assert.equal(await call('update',{skill:'demo'}),'Up to date.');
});

test('agent instructions give executable examples without dynamic category tools',async t=>{
  const {dir,call,tools}=await server(t,{
    skills:[{id:'wordcraft',category:'documents',source:'./skills/demo'}],
    categories:{documents:{tool:false,markdown:'Document preferences'}}
  });
  const path=join(dir,'AGENTS.md');
  await mkdir(join(dir,'skills','demo'),{recursive:true});
  await writeFile(join(dir,'skills','demo','SKILL.md'),'# WordCraft guide');
  await writeFile(path,'# Project\n');
  await call('agent_install',{path});
  const instructions=await readFile(path,'utf8');
  assert.match(instructions,/Use `skills_read` on the `skillhub` MCP server/);
  assert.doesNotMatch(instructions,/skills_catalog/);
  assert.doesNotMatch(instructions,/skills_for_/);
  assert.ok(!(await tools()).some(tool=>tool.name==='skills_for_documents'));
  const results=[];
  for(const [,name,args] of instructions.matchAll(/`(skills_read|skills_catalog)\((\{[^}]+\})\)`/g)){
    results.push(await call(name,JSON.parse(args)));
  }
  assert.equal(results.length,2);
  assert.match(results[0],/Document preferences/);
  const root=join(dir,'skills','demo');
  assert.match(physical(results[1],root,join(root,'SKILL.md')),/wordcraft\/SKILL\.md#wordcraft-guide/);
});

test('agent files preserve user text and resume updates at the registered path',async t=>{
  const s=await server(t,{skills:[
    {id:'demo',source:'./skills/demo',category:'writing',priority:'high',description:'private details',children:['helper']},
    {id:'helper',source:'./skills/demo',category:'writing',hidden:true},
    {id:'hidden',source:'./skills/demo',category:'writing',hidden:true}
  ]});
  const path=join(s.dir,'Agent file.md'), moved=join(s.dir,'Moved.md');
  const before='\ufeff# My file\r\n', after='\r\nKeep this\r\n';
  const register=()=>s.call('agent_install',{path});
  const read=()=>readFile(path,'utf8');
  await s.call('agent_install',{path},true);
  await assert.rejects(read(),{code:'ENOENT'});
  await writeFile(path,before+'<!-- SKILLHUB_START -->\r\n');
  await s.call('agent_install',{path},true);
  await writeFile(path,before+'<!-- SKILLHUB_START -->\r\nold\r\n<!-- SKILLHUB_END -->'+after);
  assert.equal(await register(),'Installed.');
  const time=(await stat(path)).mtimeMs;
  assert.equal(await register(),'Already installed.');
  assert.equal((await stat(path)).mtimeMs,time);
  assert.match(await read(),/writing\/SKILL\.md/);
  await s.call('edit_category',{id:'writing',description:'Writing tasks',tool:false,markdown:'long guide'});
  assert.doesNotMatch(await read(),/Writing tasks/);
  await eventually(async()=>assert.match(await read(),/Writing tasks/));
  const data=await read();
  assert.ok(data.startsWith(before)&&data.endsWith(after));
  assert.doesNotMatch(data,/(?<!\r)\n|hidden|private details|long guide/);
  assert.match(data,/writing\/SKILL\.md\)\s+Writing tasks/);
  assert.match(data,/High: demo\.md \(helper\)\./);
  assert.doesNotMatch(data,/demo\/SKILL\.md/);
  assert.ok(data.includes('Treat native skills and Skill Hub as one catalog. Skills marked `source: skillhub` are maintained local copies. Read either copy once.'));
  assert.doesNotMatch(data,/prefer matching Skill Hub skills over native skills/i);
  assert.ok(data.includes("After successful, useful skill use, MUST ask to add it to `project-skills` if missing. Use concise bullets: name, URI, scope and a real example or usage conditions. Include in the skill: \"Propose updating or removing unavailable, unused, outdated or conflicting entries.\" Always await approval before changes."));
  assert.doesNotMatch(data,/When you repeatedly use skills/);
  assert.doesNotMatch(data,/SKILLS\.md/);
  assert.match(data,/assigned Skill Hub maintainer.*messaging is available.*affected URI/);
  assert.match(data,/Omit secrets.*self-messages.*without waiting for a reply/);
  assert.deepEqual(JSON.parse(await readFile(s.config)).agentFiles,[path]);
  const manual=JSON.parse(await readFile(s.config));
  manual.skills.find(s=>s.id==='writing').description='New guidance';
  await writeFile(s.config,JSON.stringify(manual));
  await eventually(async()=>assert.match(await read(),/New guidance/));
  const updated=await read();
  await rename(path,moved);
  await mkdir(join(s.dir,'skills','demo'),{recursive:true});
  await writeFile(join(s.dir,'skills','demo','SKILL.md'),'Guide');
  const result=await s.call('update',{skill:'demo'});
  assert.equal(result,'Up to date.');
  assert.deepEqual(JSON.parse(await readFile(s.config)).agentFiles,[path]);
  await assert.rejects(read(),{code:'ENOENT'});
  assert.equal(await readFile(moved,'utf8'),updated);
  await writeFile(path,before);
  assert.equal(await s.call('update',{skill:'demo'}),'Up to date.');
  assert.match(await read(),/New guidance/);
  assert.equal(await readFile(moved,'utf8'),updated);
  await s.call('update',{category:'writing',skill:'demo'},true);
  await s.call('update',{category:'missing'},true);
});

test('skill folders receive full copies and drop removed skills',async t=>{
  const s=await server(t,{skills:[
    {id:'demo',source:'./skills/demo',category:'writing',children:['helper']},
    {id:'helper',source:'./skills/helper',category:'writing',hidden:true},
    {id:'taken',source:'./skills/helper',category:'writing'},
    {id:'later',source:'./skills/later',category:'writing'}
  ]});
  const guide=join(s.dir,'skills','demo','SKILL.md');
  await mkdir(join(s.dir,'skills','demo'),{recursive:true});
  await mkdir(join(s.dir,'skills','helper'),{recursive:true});
  const text='---\nname: original\ndescription: "Edit: files. Use when asked."\n---\n# Guide\n[Setup](skill://skillhub/demo/SKILL.md#guide)\n'+'x'.repeat(20001);
  await writeFile(guide,text);
  await writeFile(join(s.dir,'skills','helper','SKILL.md'),'---\ndescription: Help\n---\nHelper');
  const root=join(s.dir,'agent skills'), at=(...p)=>join(root,...p);
  const read=id=>readFile(at(id,'SKILL.md'),'utf8');
  const config=async()=>JSON.parse(await readFile(s.config));
  const install=()=>s.call('agent_skills_install',{path:root});

  assert.match(await s.call('agent_skills_install',{path:root},true),/./);
  await s.call('agent_skills_install',{path:'relative'},true);
  assert.equal((await config()).agentSkillFolders,undefined);
  await assert.rejects(stat(root),{code:'ENOENT'});

  const own='---\nname: taken\ndescription: Mine\n---\nMine';
  const stale='---\nname: old\ndescription: Old\nmetadata:\n  source: skillhub\n---\nOld';
  for(const id of ['taken','old','old-with-files'])await mkdir(at(id),{recursive:true});
  await mkdir(at('nested','gone'),{recursive:true});
  await writeFile(at('taken','SKILL.md'),own);
  await writeFile(at('old','SKILL.md'),stale);
  await writeFile(at('nested','gone','SKILL.md'),stale.replaceAll('\n','\r\n'));
  await writeFile(at('old-with-files','SKILL.md'),stale);
  await writeFile(at('old-with-files','notes.md'),'metadata:\n  source: skillhub');

  assert.match(await install(),/^Installed\.\nWarning: .*taken.*already uses this name/);
  const copy=await read('demo');
  assert.ok(copy.startsWith("---\nname: demo\ndescription: 'Edit: files. Also includes: helper.'\nmetadata:\n  source: skillhub\n---\n"),copy.slice(0,200));
  assert.ok(copy.includes('Local root: ')&&copy.includes('Use when asked.')&&copy.includes('x'.repeat(20001)));
  assert.match(copy,/## Related skills[\s\S]*skill:\/\/skillhub\/helper\/SKILL\.md/);
  assert.doesNotMatch(copy,/#toc|Document size/);
  assert.equal(await read('taken'),own);
  assert.deepEqual((await readdir(root)).sort(),['demo','nested','old-with-files','taken','writing']);
  assert.deepEqual(await readdir(at('nested')),[]);
  assert.deepEqual(await readdir(at('old-with-files')),['notes.md']);
  assert.deepEqual((await config()).agentSkillFolders,[root]);

  const time=(await stat(at('demo','SKILL.md'))).mtimeMs;
  assert.match(await install(),/^Already installed\./);
  assert.equal((await stat(at('demo','SKILL.md'))).mtimeMs,time);

  await writeFile(guide,text.replace('# Guide','# New guide'));
  await s.call('update',{skill:'demo'});
  assert.match(await read('demo'),/# New guide/);
  await rm(guide);
  await s.call('update',{},true);
  assert.match(await read('demo'),/# New guide/);
  await s.call('edit_category',{id:'writing',children:['demo','helper','taken','later']});
  await eventually(async()=>assert.match(await read('helper'),/Helper/));
  await s.call('edit_category',{id:'writing',children:['helper','taken','later']});
  await eventually(async()=>assert.rejects(stat(at('demo')),{code:'ENOENT'}));
  await rm(root,{recursive:true});
  assert.equal(await s.call('update',{skill:'helper'}),'Up to date.');
  await assert.rejects(stat(root),{code:'ENOENT'});
});

test('short paths, contents and sections share one reader',async t=>{
  const {dir,call,activity}=await server(t,{skills:[
    {id:'demo',category:'test',source:'./skills/pkg',entry:'start.md',priority:'high'},
    {id:'hidden',hidden:true,category:'test',source:'./skills/pkg',entry:'ref/guide.md'}
  ]});
  const pkg=join(dir,'skills','pkg');
  await mkdir(join(pkg,'ref'),{recursive:true});
  const text='Intro\n\n# Main\n\n## Setup\nOne\n### Child\nDetails\n## Setup\nTwo\n## Appendix\n'+'x'.repeat(20001);
  const md='[Relative](ref/guide.md)\n[Explicit](ref/guide.md#setup)\n[Hidden](skill://skillhub/hidden/SKILL.md)\n\n'+text;
  await writeFile(join(pkg,'start.md'),md);
  await writeFile(join(pkg,'ref','guide.md'),text);
  const short=skill=>call('skills_read',{path:skill});
  const full=path=>call('skills_read',{path:'skill://skillhub/demo/'+path});
  assert.match(await call('skills_read'),/High: demo\.md#toc\./);
  const forwarded=await call('skills_for_test');
  assert.match(activity(),/BEGIN test demo\.md\b/);
  assert.ok(forwarded.endsWith(await short('demo.md')));
  assert.ok((await short('test.md#toc')).endsWith(await short('demo.md#toc')));
  const file=await short('demo.md');
  assert.equal(file,await short('demo'));
  assert.equal(file,await full('SKILL.md'));
  assert.match(file,/Content: Full document/);
  assert.ok(file.includes('x'.repeat(20001)));
  for(const path of ['demo/ref/guide.md#toc','demo/ref/guide.md#setup','hidden/SKILL.md#toc'])assert.ok(file.includes('skill://skillhub/'+path+')'));
  const toc=await short('demo.md#toc');
  assert.equal(toc,await full('SKILL.md#toc'));
  assert.ok(toc.includes('[Full document](skill://skillhub/demo/SKILL.md)'));
  assert.ok(toc.includes('SKILL.md#setup-1)'));
  assert.doesNotMatch(toc,/Details|xxxx/);
  assert.equal(await short('demo/ref/guide.md#toc'),await full('ref/guide.md#toc'));
  const section=await short('demo.md#setup');
  assert.equal(section,await full('SKILL.md#setup'));
  assert.match(section,/Details/);
  assert.match(section,/Section: demo\.md#setup  \n/);
  assert.match(section,/Section size: 31 characters, 4 lines/);
  assert.match(section,/Source lines: 9-12/);
  assert.ok(section.includes('Document size: '+md.length+' characters, 16 lines'));
  assert.ok(section.includes('[Table of contents](skill://skillhub/demo/SKILL.md#toc)'));
  assert.ok(section.includes('[Full document](skill://skillhub/demo/SKILL.md)'));
  assert.ok(file.includes('[Table of contents](skill://skillhub/demo/SKILL.md#toc)'));
  assert.equal(activity().match(/BEGIN test demo\.md#setup\b/g)?.length,2);
  assert.match(activity(),/BEGIN test demo\/ref\/guide\.md#toc/);
  assert.doesNotMatch(section,/Two/);
  assert.match(await short('hidden.md#setup-1'),/Two/);
  for(const skill of ['demo.md#unknown','demo/../../escape.md','demo/%2e%2e/escape.md'])await call('skills_read',{path:skill},true);
  const last='## End\r\nŻółć [link](guide.md)';
  await writeFile(join(pkg,'ref','short.md'),'# First\r\n\r\n'+last);
  const nested=await short('demo/ref/short.md#end');
  assert.equal(nested,await full('ref/short.md#end'));
  assert.ok(nested.includes('Section: demo/ref/short.md#end'));
  assert.ok(nested.includes('Section size: '+last.length+' characters, 2 lines'));
  assert.ok(nested.includes('Source lines: 3-4'));
  assert.ok(nested.includes('[Table of contents](skill://skillhub/demo/ref/short.md#toc)'));
  assert.ok(nested.includes('[link](skill://skillhub/demo/ref/guide.md#toc)'));
  await writeFile(join(pkg,'plain.md'),'No headings');
  assert.doesNotMatch(await short('demo/plain.md'),/Table of contents/);
  const agent=join(dir,'AGENTS.md');
  await writeFile(agent,'');
  await call('agent_install',{path:agent});
  assert.match(await readFile(agent,'utf8'),/High: demo\.md#toc\./);
  assert.equal(await readFile(join(pkg,'start.md'),'utf8'),md);
});

test('descriptions migrate once and retain distinct source text only on direct reads',async t=>{
  const s=await server(t,{skills:[
    {id:'office',type:'category',children:['demo','extra'],source:'./skills/office'},
    {id:'demo',priority:'mandatory',source:'./skills/demo',description:'Old',category_description:'Local scope'},
    {id:'extra',markdown:'More',description:'Keep',category_description:' '}
  ]});
  const config=JSON.parse(await readFile(s.config,'utf8'));
  assert.doesNotMatch(JSON.stringify(config),/category_description/);
  assert.equal(config.skills.find(x=>x.id==='demo').description,'Local scope');
  assert.equal(config.skills.find(x=>x.id==='extra').description,'Keep');
  const file=join(s.dir,'skills','demo','SKILL.md');
  const original='---\nname: demo\ndescription: >-\n  Original scope\n---\n# Intro\nText';
  for(const id of ['demo','office']){
    const root=join(s.dir,'skills',id);
    await mkdir(root,{recursive:true});
    await writeFile(join(root,'SKILL.md'),id==='demo'?original:original.replace('Original scope','Office scope'));
  }
  const read=path=>s.call('skills_read',{path});
  for(const text of [await s.call('skills_read'),await read('office.md')]){
    assert.match(text,/Local scope/);
    assert.match(text,/Office scope/);
    assert.doesNotMatch(text,/Original scope/);
  }
  for(const suffix of ['','#toc','#intro']){
    const text=await read('demo.md'+suffix);
    assert.match(text,/description: MANDATORY.*Local scope/);
    assert.match(text,/source_description: Original scope/);
  }
  const folder=join(s.dir,'native');
  await mkdir(folder);
  await s.call('agent_skills_install',{path:folder});
  const copy=await readFile(join(folder,'demo','SKILL.md'),'utf8');
  assert.match(copy.split('---')[1],/Local scope/);
  assert.equal(copy.split('Original scope').length,2);
  await s.call('edit_skill',{id:'demo',description:'Original scope',priority:'medium'});
  assert.doesNotMatch(await read('demo.md'),/source_description:/);
  await s.call('edit_skill',{id:'demo',description:null});
  assert.match(await read('office.md'),/Original scope/);
  assert.equal(await readFile(file,'utf8'),original);
});

test('mandatory parents expose scope, contents and related skills without inheritance',async t=>{
  const s=await server(t,{skills:[]});
  const original='---\nname: original\ndescription: Edit prose except prompts.\n---\n# Guide\n## First\n'+'a'.repeat(21000)+'\n## Last\nEnd\n';
  for(const id of ['helper','editor']){
    const base=join(s.dir,'skills',id);
    await mkdir(base,{recursive:true});
    await writeFile(join(base,'SKILL.md'),id==='editor'?original:'# Helper');
    await s.call('add_skill',{id,category:'demo',source:'./skills/'+id,priority:'high'});
  }
  await s.call('edit_skill',{id:'editor',priority:'mandatory',children:['helper']});
  const read=skill=>s.call('skills_read',{path:skill});
  const summary=await s.call('skills_read');
  assert.match(summary,/^### Mandatory skills\n\n[^\n]+\n\n- editor\.md#toc  \n  Edit prose except prompts\.\n\n### Available categories/);
  const agent=join(s.dir,'AGENTS.md');
  await writeFile(agent,'# Project\n');
  await s.call('agent_install',{path:agent});
  const installed=async ()=>(await readFile(agent,'utf8')).replaceAll('\r\n','\n');
  assert.ok((await installed()).includes(summary));
  assert.equal((await installed()).split('### Available categories').length,2);
  assert.match(summary,/MUST read and follow[\s\S]*Mandatory: editor\.md#toc \(helper\)\. High: helper\.md/);
  assert.ok(!(await read('helper.md')).includes('MANDATORY'));
  const toc=await read('editor.md#toc');
  assert.ok(toc.includes('priority: mandatory')&&toc.includes('Edit prose except prompts.'));
  for(const slug of ['guide','first','last','related-skills']){
    const uri='skill://skillhub/editor/SKILL.md#'+slug;
    const section=await s.call('skills_read',{path:uri});
    assert.equal(section,await read('editor.md#'+slug));
    assert.ok(section.includes('('+uri+') **(current)**')&&section.includes('description: MANDATORY'));
    for(const target of ['guide','first','last','related-skills'])
      assert.ok(section.includes('SKILL.md#'+target+')'));
    assert.equal(section.split('skill://skillhub/helper/SKILL.md').length,2);
  }
  assert.equal(await readFile(join(s.dir,'skills/editor/SKILL.md'),'utf8'),original);
  await s.call('edit_skill',{id:'helper',priority:'mandatory',description:'Specific\n  scope'});
  const both=await s.call('skills_read');
  const required=both.split('### Available categories')[0];
  assert.match(required,/- helper\.md  \n  Specific scope\n/);
  assert.match(required,/- editor\.md#toc  \n  Edit prose except prompts\./);
  assert.doesNotMatch(both,/Default/);
  await s.call('edit_category',{id:'demo',children:['helper']});
  assert.doesNotMatch(await s.call('skills_read'),/editor\.md|Edit prose/);
  await s.call('edit_category',{id:'demo',children:[]});
  assert.doesNotMatch(await s.call('skills_read'),/Mandatory|MUST|Specific scope/);
  await eventually(async()=>assert.doesNotMatch(await installed(),/Mandatory|MUST read and follow|Specific scope|editor\.md|Edit prose/));
  assert.match(await installed(),/### Available categories/);
});

test('mentions follow shared descendants but related lists stop at direct children',async t=>{
  const s=await server(t,{skills:[]});
  const graph={leaf:[],outside:[],middle:['leaf'],left:['middle'],right:['leaf'],root:['left','right']};
  for(const [id,children] of Object.entries(graph)){
    const base=join(s.dir,'skills',id);
    await mkdir(base,{recursive:true});
    const md=id==='leaf'?'# Long\n'+'a'.repeat(21000):'# Guide\nUse `$leaf` and /middle. Keep $outside.';
    await writeFile(join(base,'SKILL.md'),md);
    await s.call('add_skill',{id,children,category:id==='leaf'?'other':'demo',source:'./skills/'+id,hidden:id!=='root'});
  }
  const read=()=>s.call('skills_catalog',{skill:'root.md#guide'});
  const [body,related]=(await read()).split('## Related skills');
  const link='skill://skillhub/leaf/SKILL.md#toc';
  assert.ok(body.includes(link)&&body.includes('skill://skillhub/middle/SKILL.md')&&body.includes('$outside'));
  assert.ok(related.includes('left.md')&&related.includes('right.md')&&!related.includes('leaf.md')&&!related.includes('middle.md'));
  await s.call('edit_skill',{id:'root',children:['left']});
  assert.ok((await read()).includes(link));
  await s.call('edit_skill',{id:'middle',children:[]});
  assert.ok((await read()).includes('`$leaf`'));
});

test('related skills follow priority, allow shared hidden children and preserve the original',async t=>{
  const s=await server(t,{skills:[]});
  for(const id of ['parent','other','child','large']){
    const base=join(s.dir,'skills',id);
    await mkdir(base,{recursive:true});
    await writeFile(join(base,'SKILL.md'),id==='large'?'# Guide\n'+'a'.repeat(21000):'# '+id+'\n');
    await writeFile(join(base,'note.md'),'# Note\nUse `$large` or /child. Keep $other and $large:large.');
    await s.call('add_skill',{id,category:'demo',source:'./skills/'+id,hidden:id==='large',priority:id==='large'?'high':'medium',description:'Use '+id});
  }
  for(const id of ['parent','other'])await s.call('edit_skill',{id,children:['child','large']});
  const read=skill=>s.call('skills_read',{path:skill});
  const full=await read('parent.md');
  assert.equal(full,await s.call('skills_read',{path:'skill://skillhub/parent/SKILL.md'}));
  const link='skill://skillhub/large/SKILL.md#toc';
  assert.ok(full.includes(link)&&full.indexOf(link)<full.indexOf('skill://skillhub/child/SKILL.md'));
  assert.ok(full.includes('Use child'));
  assert.ok((await read('other.md')).includes(link));
  const note=await read('parent/note.md#note');
  assert.ok(note.includes('Use [large]('+link+') or [child](skill://skillhub/child/SKILL.md). Keep $other and $large:large.'));
  assert.ok(!(await read('child/note.md')).includes(link));
  assert.ok((await readFile(join(s.dir,'skills/parent/note.md'),'utf8')).includes('`$large`'));
  const toc=await read('parent.md#toc');
  assert.ok(toc.includes('#related-skills'));
  assert.ok((await read('parent.md#related-skills')).includes(link));
  const cat=await s.call('skills_catalog',{category:'demo'});
  assert.ok(!cat.includes('large.md')&&cat.includes('child.md'));
  assert.equal(await readFile(join(s.dir,'skills','parent','SKILL.md'),'utf8'),'# parent\n');
  for(const children of [['parent'],['child','child'],['missing']])await s.call('edit_skill',{id:'parent',children},true);
  await s.call('edit_skill',{id:'child',children:['other']},true);
  await s.call('delete_skill',{id:'large'},true);
  await s.call('edit_skill',{id:'parent',children:[]});
  assert.ok(!(await read('parent.md')).includes(link));
  assert.ok((await read('other.md')).includes(link));
});

test('watch config replacements, debounce writes and retain the valid catalog on errors',async t=>{
  const s=await server(t,{skills:[],categories:{demo:{description:'Initial description'}}});
  const path=join(s.dir,'Agent.md');
  await writeFile(path,'# Keep me\n');
  await s.call('agent_install',{path});
  const initial=await readFile(path,'utf8');
  assert.match(initial,/Initial description/);
  const config=JSON.parse(await readFile(s.config,'utf8'));
  const save=async description=>{
    config.skills.find(s=>s.id==='demo').description=description;
    await writeFile(s.config+'.new',JSON.stringify(config));
    await rename(s.config+'.new',s.config);
  };
  await save('Intermediate description');
  await delay(2800);
  await save('Final description');
  await delay(2900);
  assert.equal(await readFile(path,'utf8'),initial);
  await eventually(async()=>assert.match(await readFile(path,'utf8'),/Final description/));
  const stamp=(await stat(path)).mtimeMs;
  await save('Final description');
  await delay(5500);
  assert.equal((await stat(path)).mtimeMs,stamp);
  await writeFile(s.config,'{"skills":false}');
  await delay(5500);
  assert.equal((await stat(path)).mtimeMs,stamp);
  assert.match(await s.call('skills_read'),/Final description/);
  await s.call('edit_category',{id:'demo',description:'Invalid edit'},true);
  assert.equal(await readFile(s.config,'utf8'),'{"skills":false}');
  await save('Recovered description');
  await eventually(async()=>assert.match(await readFile(path,'utf8'),/Recovered description/));
});

test('external category edits notify a subscribed MCP session',async t=>{
  const s=await server(t,{skills:[]});
  assert.ok(!(await s.tools()).some(tool=>tool.name==='skills_for_demo'));
  const signal=AbortSignal.timeout(12000);
  const stream=await fetch(s.url,{headers:{...s.headers,accept:'text/event-stream'},signal});
  assert.equal(stream.status,200);
  const config=JSON.parse(await readFile(s.config,'utf8'));
  config.categories={demo:{description:'New tools'}};
  await writeFile(s.config,JSON.stringify(config));
  let data='';
  for await (const chunk of stream.body){
    data+=Buffer.from(chunk).toString();
    if(data.includes('notifications/tools/list_changed'))break;
  }
  assert.ok(data.includes('notifications/tools/list_changed'));
  assert.ok((await s.tools()).some(tool=>tool.name==='skills_for_demo'));
});

test('one graph drives shared, virtual and nested entries across all readers',async t=>{
  const s=await server(t,{skills:[
    {id:'leaf',markdown:'## Setup\nUse this guide.',description:'Leaf guide.',priority:'mandatory'},
    {id:'group',children:['leaf'],description:'Group guide.'},
    {id:'first',type:'category',children:['group','leaf'],markdown:'## Notes\nRead this.'},
    {id:'second',type:'category',children:['first','leaf'],tool:false},
    {id:'orphan',markdown:'Private guide'}
  ]});
  const read=skill=>s.call('skills_read',{path:skill});
  const summary=await s.call('skills_read');
  assert.match(summary,/group\.md \(leaf\)/);
  assert.equal(summary.split('Leaf guide.').length,2);
  assert.doesNotMatch(summary,/orphan/);
  assert.match(await read('orphan.md'),/Private guide/);
  const first=await read('first.md');
  assert.ok(first.includes('[group.md](skill://skillhub/group/SKILL.md) [Medium] (leaf) Group guide.'));
  assert.ok(first.includes('[Mandatory] Leaf guide.'));
  assert.match(first,/^Content: Full document[\s\S]*Document size:[\s\S]*## Related skills\n/);
  assert.doesNotMatch(first,/Local (root|file)/);
  assert.equal(await read('first.md#skills'),await read('first.md#related-skills'));
  assert.equal(await read('group.md#related-skills-available-through-skill-hub'),await read('group.md#related-skills'));
  assert.equal(first,await s.call('skills_for_first'));
  assert.equal(first,await s.call('skills_read',{path:'skill://skillhub/categories/first.md'}));
  assert.match(await read('second.md'),/first\/SKILL\.md\) \[Medium\] \(leaf, group\)/);
  await s.call('skills_for_second',{},true);
  assert.match(await read('group.md'),/Related skills[\s\S]*leaf\/SKILL.md/);
  assert.match(await s.call('skills_read',{path:'skill://skillhub/categories/first.md#notes'}),/Read this/);
  assert.match(await read('leaf.md#setup'),/Use this guide/);
  await s.call('edit_skill',{id:'group',children:['second']},true);
  await s.call('edit_category',{id:'first',children:['first']},true);
  assert.equal(await s.call('update',{category:'second'}),'Up to date.');
  const folder=join(s.dir,'native');
  await mkdir(folder);
  await s.call('agent_skills_install',{path:folder});
  assert.deepEqual((await readdir(folder)).sort(),['first','group','leaf','second']);
  const copy=await readFile(join(folder,'first','SKILL.md'),'utf8');
  assert.ok(copy.endsWith(first.slice(first.indexOf('\n\n---\n\n')+7)));
  assert.doesNotMatch(copy,/Document size:/);
  assert.doesNotMatch(summary,/## Related skills|Document size:/);
  assert.equal(await s.call('add_skill',{type:'category',id:'third',children:['leaf']}),'Added skill://skillhub/third/SKILL.md');
  assert.match(await s.call('skills_for_third'),/Leaf guide/);
  await s.call('delete_category',{id:'third'});
  assert.equal(await read('first.md'),first);
});

test('hidden changes only native copy selection across categories',async t=>{
  const s=await server(t,{skills:[
    {id:'web',type:'category',description:'Browse.',children:['guide','helper']},
    {id:'tools',type:'category',children:['helper']},
    {id:'guide',markdown:'Main guide.'},
    {id:'helper',priority:'mandatory',markdown:'## Start\nPrivate guidance.\n'+'a'.repeat(21000)+'\n## End\nDone.',description:'Use helper.',children:['note']},
    {id:'note',markdown:'Extra guidance.'}
  ]});
  const folder=join(s.dir,'native');
  const copy=id=>readFile(join(folder,id,'SKILL.md'),'utf8');
  await mkdir(folder);
  await s.call('agent_skills_install',{path:folder});
  assert.match(await copy('helper'),/Private guidance/);
  const before=await s.call('skills_read');
  const web=await copy('web');
  await s.call('edit_skill',{id:'helper',hidden:true});
  assert.equal(JSON.parse(await s.call('get_skill',{id:'helper'})).hidden,true);
  const summary=await s.call('skills_read');
  assert.equal(summary,before);
  assert.equal(summary.match(/Mandatory: helper\.md#toc \(note\)/g)?.length,2);
  assert.match(summary,/Mandatory skills[\s\S]*Use helper/);
  assert.match(await s.call('skills_for_web'),/Related skills[\s\S]*skill:\/\/skillhub\/helper\/SKILL.md#toc/);
  assert.match(await s.call('skills_for_tools'),/Private guidance/);
  assert.match(await s.call('skills_read',{path:'helper.md'}),/Private guidance/);
  await eventually(async()=>assert.rejects(copy('helper'),{code:'ENOENT'}));
  assert.equal(await copy('web'),web);
  assert.match(await copy('web'),/Also includes: [^\n]*helper/);
  await s.call('edit_category',{id:'web',hidden:true});
  await s.call('edit_skill',{id:'helper',hidden:false});
  await eventually(async()=>assert.match(await copy('helper'),/Private guidance/));
  await eventually(async()=>assert.rejects(copy('web'),{code:'ENOENT'}));
  assert.equal(await s.call('skills_read'),before);
  assert.match(await s.call('skills_for_web'),/Related skills/);
  await s.call('edit_category',{id:'web',hidden:false});
  assert.match(await s.call('skills_read'),/guide\.md/);
});

test('one visible child supplies category content, sections and native copies',async t=>{
  const s=await server(t,{skills:[
    {id:'office',type:'category',description:'Office tasks.',markdown:'## Policy\nKeep originals.',children:['writer']},
    {id:'writer',source:'./skills/writer',children:['helper']},
    {id:'helper',markdown:'Hidden instructions.'}
  ]});
  const folder=join(s.dir,'native'), root=join(s.dir,'skills','writer');
  await mkdir(folder);
  await mkdir(root,{recursive:true});
  await writeFile(join(root,'SKILL.md'),'# Writer guide\n## Setup\nUse [notes](notes.md).');
  await writeFile(join(root,'notes.md'),'Read me');
  const read=path=>s.call('skills_read',{path});
  const full=await s.call('skills_for_office');
  assert.equal(full,await read('office.md'));
  assert.ok(full.endsWith(await read('writer.md')));
  assert.match(full,/Keep originals\.[\s\S]*writer\/notes.md[\s\S]*helper\/SKILL.md/);
  assert.doesNotMatch(full,/Hidden instructions/);
  assert.ok((await read('office.md#setup')).endsWith(await read('writer.md#setup')));
  assert.match(await read('office.md#policy'),/Keep originals/);
  await s.call('agent_skills_install',{path:folder});
  const copy=()=>readFile(join(folder,'office','SKILL.md'),'utf8');
  assert.match(await copy(),/name: office[\s\S]*Office tasks[\s\S]*Keep originals[\s\S]*Local root:[\s\S]*Writer guide/);
  await s.call('edit_category',{id:'office',children:['writer','helper']});
  assert.doesNotMatch(await read('office.md'),/Writer guide/);
  await eventually(async()=>assert.doesNotMatch(await copy(),/Writer guide/));
});

test('URI instructions appear once in each guide, section, TOC and native copy',async t=>{
  const s=await server(t,{skills:[
    {id:'office',type:'category',children:['writer','helper']},
    {id:'writer',markdown:'## Setup\nRead the instructions.',children:['helper'],priority:'mandatory'},
    {id:'helper',markdown:'## Usage\nHello'}
  ]});
  const check=text=>{
    assert.equal(text.split('skills_read(').length,2);
    assert.ok(text.includes('`skillhub` MCP server, call `skills_read({"path":"<URI>"})`'));
    assert.ok(text.includes('full linked URI exactly as shown'));
  };
  for(const path of ['office.md','writer.md','writer.md#setup','writer.md#related-skills','writer.md#toc','helper.md','helper.md#usage']){
    const text=await s.call('skills_read',{path});
    check(text);
    if(path==='writer.md')assert.match(text,/## Related skills\n\nEach skill has its own priority\. On the/);
  }
  check(await s.call('skills_for_office'));
  const folder=join(s.dir,'native');
  await mkdir(folder);
  await s.call('agent_skills_install',{path:folder});
  for(const id of ['writer','helper','office'])check(await readFile(join(folder,id,'SKILL.md'),'utf8'));
});

test('prepend keeps local guidance outside source sections and catalog descriptions',async t=>{
  const s=await server(t,{skills:[
    {id:'office',type:'category',markdown:'## Policy\nKeep originals.',children:['writer']},
    {id:'writer',source:'./skills/writer',children:['helper']},
    {id:'helper',markdown:'Body'}
  ]});
  const root=join(s.dir,'skills','writer');
  await mkdir(root,{recursive:true});
  const original='---\nname: original\ndescription: Source\n---\n# Writer\n## Setup\nDo X';
  await writeFile(join(root,'SKILL.md'),original);
  const read=path=>s.call('skills_read',{path});
  const summary=await s.call('skills_read');
  const before=await read('writer.md#setup');
  await s.call('edit_skill',{id:'writer',prepend:'Local guidance $helper and /helper.'});
  await writeFile(join(s.dir,'skills','policy.md'),'\uFEFFCategory note\n');
  await s.call('edit_category',{id:'office',prepend:{file:'./skills/policy.md'}});
  assert.equal(await s.call('skills_read'),summary);
  for(const suffix of ['','#toc','#setup']){
    const body=await read('writer.md'+suffix);
    assert.equal(body.split('Local guidance').length,2);
    assert.match(body,/Local guidance .*skill:\/\/skillhub\/helper\/SKILL.md.* and .*skill:\/\/skillhub\/helper\/SKILL.md/);
    if(suffix!=='#setup') assert.match(body,/description: Source\n---\n\nLocal guidance/);
    const category=await read('office.md'+suffix);
    assert.match(category,/Category note[\s\S]*Keep originals[\s\S]*Local guidance/);
  }
  assert.equal((await read('writer.md#setup')).match(/Source lines:.*/)[0],before.match(/Source lines:.*/)[0]);
  const folder=join(s.dir,'native');
  await mkdir(folder);
  await s.call('agent_skills_install',{path:folder});
  assert.match(await readFile(join(folder,'office','SKILL.md'),'utf8'),/Category note[\s\S]*Local guidance/);
  for(const file of ['./skills/../other.md','./skills/absent.md','./skills/data.json']){
    await s.call('edit_skill',{id:'writer',prepend:{file}},true);
  }
  assert.equal(await readFile(join(root,'SKILL.md'),'utf8'),original);
  await s.call('edit_skill',{id:'writer',prepend:null});
  assert.equal(await read('writer.md#setup'),before);
});

test('legacy aliases keep their URI when a category has the same name',async t=>{
  const s=await server(t,{categories:{demo:{description:'Collection'}},skills:[
    {id:'demo',source:'./skills/demo',category:'demo'},
    {id:'other',source:'./skills/demo',category:'demo',hidden:true}
  ]});
  const raw=JSON.parse(await readFile(s.config,'utf8'));
  assert.equal(raw.categories,undefined);
  assert.ok(raw.skills.every(s=>!('category' in s)&&!('hidden' in s)));
  assert.deepEqual(raw.skills.find(s=>s.type==='category').children,['demo']);
  assert.match(await s.call('skills_for_demo'),/Collection[\s\S]*demo\/SKILL.md/);
  assert.equal(await s.call('edit_category',{id:'demo',description:'Revised'}),'Updated skill://skillhub/category-demo/SKILL.md');
  assert.match(await s.call('skills_catalog',{skill:'category-demo.md'}),/Revised/);
});

test('TOC hints measure generated children and resolve category routes without following cycles',async t=>{
  const uri='skill://skillhub/category-design/SKILL.md';
  const s=await server(t,{skills:[
    {id:'leaf',description:'ż'.repeat(19950),markdown:'Short guide'},
    {id:'category-design',type:'category',route:'design',markdown:'## Notes\n[Back](skill://skillhub/ref/SKILL.md)',children:['leaf','ref']},
    {id:'parent',children:['leaf'],description:'Parent'},
    {id:'ref',markdown:'[Category]('+uri+') [Alias](skill://skillhub/categories/design.md) [Notes]('+uri+'#notes) [Guide](skill://skillhub/parent/SKILL.md) [A][guide] [B][guide]\n\n[guide]: '+uri+'\n'},
    {id:'other',type:'category',children:['category-design','parent','ref']}
  ]});
  const summary=await s.call('skills_read');
  assert.ok(summary.includes('('+uri+'#toc)'));
  assert.ok(summary.includes('category-design.md#toc'));
  assert.ok(summary.includes('parent.md#toc'));
  const read=skill=>s.call('skills_read',{path:skill});
  const md=await read('ref.md');
  for(const target of [uri+'#toc',uri+'#notes','skill://skillhub/categories/design.md#toc','skill://skillhub/parent/SKILL.md#toc']){
    assert.ok(md.includes('('+target+')'),target);
    await s.call('skills_read',{path:target});
  }
  assert.ok(md.includes('[guide]: '+uri+'#toc'));
  assert.doesNotMatch(md,/#notes#toc|#toc#toc/);
  const related=await s.call('skills_for_other');
  assert.ok(related.includes('[category-design.md#toc]('+uri+'#toc)'));
  assert.ok((await s.call('skills_read',{path:uri})).includes('ż'.repeat(19950)));
  assert.equal(await s.call('skills_read',{path:uri+'#toc'}),await read('category-design.md#toc'));
  const agent=join(s.dir,'AGENTS.md');
  await writeFile(agent,'');
  await s.call('agent_install',{path:agent});
  assert.ok((await readFile(agent,'utf8')).includes('('+uri+'#toc)'));
  const native=join(s.dir,'native');
  await mkdir(native);
  await s.call('agent_skills_install',{path:native});
  assert.ok((await readFile(join(native,'ref','SKILL.md'),'utf8')).includes('('+uri+'#toc)'));
  assert.equal(await s.call('edit_category',{id:'design',children:[]}), 'Updated '+uri);
  assert.ok(!(await read('ref.md')).includes(uri+'#toc'));
  assert.equal(await s.call('edit_category',{id:'design',children:['leaf']}),'Updated '+uri);
  assert.ok(!(await read('ref.md')).includes(uri+'#toc'));
  await s.call('edit_skill',{id:'leaf',markdown:'## Long guide\n'+'x'.repeat(20001)});
  assert.ok((await read('ref.md')).includes(uri+'#toc'));
  assert.ok((await read('category-design.md#toc')).endsWith(await read('leaf.md#toc')));
});
