import assert from 'node:assert/strict';
import {spawn,execFileSync} from 'node:child_process';
import {once} from 'node:events';
import {mkdir, mkdtemp, copyFile, readFile, writeFile, rm, readdir} from 'node:fs/promises';
import {join, resolve} from 'node:path';
import {createInterface} from 'node:readline';
import test from 'node:test';

const binary = process.platform === 'win32' ? 'skill-hub.exe' : 'skill-hub';

async function server(t, yaml) {
  await mkdir('.tmp', {recursive:true});
  const dir = await mkdtemp(resolve('.tmp/categories-'));
  const exe = join(dir,binary);
  const config = join(dir,'skillhub.yaml');
  let stop;
  t.after(async () => {
    try { await stop?.(); }
    finally { await rm(dir,{recursive:true,force:true,maxRetries:3}); }
  });
  await copyFile(process.env.SKILL_HUB_BINARY || join('target','debug',binary), exe);
  if (yaml) await writeFile(config,yaml);
  const schema = JSON.parse(execFileSync(exe,['--schema'],{encoding:'utf8'}));
  assert.deepEqual(schema.required,['skills']);
  const child = spawn(exe,[],{stdio:['pipe','pipe','inherit']});
  const closed = once(child,'close');
  stop = async () => {
    child.stdin.end();
    const timer = setTimeout(()=>child.kill(),3000);
    try {assert.equal((await closed)[0],0)} finally {clearTimeout(timer)}
  };
  const lines=createInterface({input:child.stdout})[Symbol.asyncIterator]();
  let seq=0;
  async function rpc(method,params={},notification=false){
    const id=notification?undefined:++seq;
    child.stdin.write(JSON.stringify({jsonrpc:'2.0',id,method,params})+'\n');
    if(notification)return;
    for(;;){
      const {value,done}=await lines.next();
      assert.ok(!done,'MCP server exited before replying');
      const response=JSON.parse(value);
      if(response.id===undefined)continue;
      assert.equal(response.id,id);
      assert.ok(!response.error,JSON.stringify(response.error));
      return response.result;
    }
  }
  const init=await rpc('initialize',{protocolVersion:'2025-11-25',capabilities:{},clientInfo:{name:'catalog-test',version:'1'}});
  assert.equal(init.serverInfo.name,'skillhub');
  await rpc('notifications/initialized',{},true);
  async function call(name,args={},fail=false){
    const r=await rpc('tools/call',{name,arguments:args});
    assert.equal(Boolean(r.isError),fail,JSON.stringify(r.content));
    return r.structuredContent;
  }
  return {dir,config,call,tools:async()=> (await rpc('tools/list')).tools};
}

test('standalone defaults, summary, full category and local URI',async t=>{
  const {call,dir,tools}=await server(t);
  assert.deepEqual((await readdir(dir)).sort(),[binary,'skillhub.yaml','skills'].sort());
  const summary=await call('skills_catalog');
  assert.equal(summary.categories.length,3);
  assert.equal(summary.categories.flatMap(c=>c.skills).length,6);
  assert.ok(!JSON.stringify(summary).includes('WordCraft]'));
  const docs=await call('skills_documents');
  assert.match(docs.markdown,/Choose a document workflow/);
  assert.deepEqual(docs.skills.map(s=>s.id),['wordcraft','pdfcraft','artcraft']);
  assert.equal((await tools()).find(x=>x.name==='skills_documents').description,docs.description);
  const dev=await call('skills_development');
  assert.deepEqual(dev.skills.map(s=>s.id),['tailwindcss','laravel-best-practices']);
  assert.match(dev.skills[0].description,/Tailwind/);
  assert.match((await call('skills_read',{uri:dev.skills[0].uri})).markdown,/tailwindcss-3/);
  assert.equal((await call('get_skill',{id:'tailwindcss-4'})).hidden,true);
});

test('inferred category survives override removal and supports hidden aliases',async t=>{
  const yaml='skills: []\n';
  const {call,tools,config,dir}=await server(t,yaml);
  assert.equal(await readFile(config,'utf8'),yaml);
  await mkdir(join(dir,'skills','demo'),{recursive:true});
  await writeFile(join(dir,'skills','demo','SKILL.md'),'---\nname: original\ndescription: Upstream\n---\nHello');
  const skill={id:'demo',category:'office-tools',source:'./skills/demo'};
  await call('add_skill',skill);
  const defaults=await call('skills_office-tools');
  assert.equal(defaults.name,'Office Tools');
  assert.equal(defaults.description,'Skills for office tools');
  assert.equal(defaults.markdown,null);
  assert.equal(defaults.skills[0].description,'Upstream');
  const category={id:skill.category};
  await call('edit_category',{...category,markdown:'Prefer demo.',tool:false});
  assert.ok(!(await tools()).some(x=>x.name==='skills_office-tools'));
  await call('skills_office-tools',{},true);
  const view=await call('skills_category',category);
  assert.equal(view.markdown,'Prefer demo.');
  assert.equal(view.description,defaults.description);
  await call('delete_category',category);
  assert.deepEqual(await call('skills_office-tools'),defaults);
  const before=await readFile(config,'utf8');
  await call('add_skill',skill,true);
  await call('edit_skill',{id:'demo',priority:'hight'},true);
  await call('edit_skill',{id:'demo',entry:'../escape.md'},true);
  assert.equal(await readFile(config,'utf8'),before);
  await call('edit_skill',{id:'demo',description:'Override',category_description:'In category'});
  assert.equal((await call('skills_office-tools')).skills[0].description,'In category');
  await call('edit_skill',{id:'demo',hidden:true});
  assert.deepEqual((await call('skills_office-tools')).skills,[]);
  assert.match((await call('skills_read',{uri:defaults.skills[0].uri})).markdown,/Hello/);
  await call('skills_read',{uri:'skill://skillhub/demo/../escape.md'},true);
  await call('delete_skill',{id:'demo'});
  assert.deepEqual((await call('skills_catalog')).categories,[]);
  await call('add_category',{id:'documents'});
  assert.equal((await call('skills_documents')).description,'Skills for documents');
  await call('delete_category',{id:'documents'});
});

test('minimal YAML and manual changes are reflected on the next request',async t=>{
  const yaml = 'skills:\n  - id: wordcraft\n    source: https://github.com/gokalpgecekusu/artcraft-skills.git\n    entry: wordcraft/SKILL.md\n    category: documents\n';
  const {call,config,tools}=await server(t,yaml);
  const view=await call('skills_documents');
  assert.equal(view.description,'Skills for documents');
  assert.equal(view.skills[0].priority,'medium');
  await writeFile(config,yaml+'categories:\n  documents:\n    markdown: |\n      Line one\n      Line two\n');
  const partial=await call('skills_documents');
  assert.equal(partial.markdown,'Line one\nLine two\n');
  assert.equal(partial.description,view.description);
  await writeFile(config,yaml+'categories:\n  documents:\n    description: Office files\n');
  assert.equal((await tools()).find(x=>x.name==='skills_documents').description,'Office files');
  await writeFile(config,yaml);
  assert.deepEqual(await call('skills_documents'),view);
});
