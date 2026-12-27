import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { randomUUID, createHash } from 'node:crypto';
import { once } from 'node:events';
import { copyFile, mkdir, readFile, readdir, stat, utimes, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join, resolve } from 'node:path';
import test from 'node:test';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath } from 'node:url';

const binary = resolve(process.env.HUB_BINARY ?? 'target/release/mcphub-launcher.exe');
assert.ok(existsSync(binary), `Build the test executable first: ${binary}`);
const modern = '2026-07-28';
const legacy = '2025-11-25';
const info = { name: 'test-client', version: '1.0.0' };
const starterTools = [
  'get_tools',
  'call',
  'add_integration',
  'get_integration',
  'edit_integration',
  'reload_integration',
  'delete_integration',
  'logs',
];
const testRoot = resolve(process.env.HUB_TEST_ROOT ?? '.tmp/test');
const env = { ...process.env, npm_config_cache: resolve(process.env.HUB_NPM_CACHE ?? '.tmp/npm') };

async function profile() {
  const dir = join(testRoot, randomUUID());
  await mkdir(dir, { recursive: true });
  return dir;
}

async function eventually(check, limit = 5000) {
  const end = Date.now() + limit;
  while (Date.now() < end) {
    const result = await check();
    if (result) return result;
    await delay(50);
  }
  assert.fail('Timed out waiting for fixture state');
}

function client(dir, port, overrides = {}, base = { ...env, MCPHUB_STDIO_LOG: 'summary' }, shared) {
  const listener = shared ?? httpClient(dir, port, port, { ...base, ...overrides });
  const headers = { 'content-type': 'application/json', accept: 'application/json, text/event-stream' };
  let url, version, sequence = 0;

  async function request(method, params = {}, limit = 15000) {
    const extra = {};
    if (version === modern) {
      extra['mcp-protocol-version'] = modern;
      extra['mcp-method'] = method;
      if (params.name) extra['mcp-name'] = params.name;
      params = { ...params, _meta: {
        'io.modelcontextprotocol/protocolVersion': modern,
        'io.modelcontextprotocol/clientInfo': info,
        'io.modelcontextprotocol/clientCapabilities': {},
      } };
    }
    const notification = method.startsWith('notifications/');
    const body = JSON.stringify({ jsonrpc: '2.0', method, params, id: notification ? undefined : ++sequence });
    const response = await fetch(url, {
      method: 'POST', headers: { ...headers, ...extra }, body, signal: AbortSignal.timeout(limit),
    });
    if (!response.ok) assert.fail(method + ' HTTP ' + response.status + ' ' + await response.text());
    if (notification) return;
    if (method === 'initialize') {
      headers['mcp-session-id'] = response.headers.get('mcp-session-id');
      headers['mcp-protocol-version'] = version;
    }
    const reply = await rpc(response);
    if (reply.error) throw new Error(JSON.stringify(reply.error));
    return reply.result;
  }

  return {
    request,
    async open(protocol = modern) {
      version = protocol;
      url = 'http://127.0.0.1:' + (await listener.ready()).port + '/mcp';
      headers.authorization = 'Bearer ' + JSON.parse(await readFile(join(dir, 'http-token.json'), 'utf8'));
      if (version === modern) {
        assert.ok((await request('server/discover')).supportedVersions.includes(modern));
      } else {
        const reply = await request('initialize', { protocolVersion: legacy, capabilities: {}, clientInfo: info });
        assert.equal(reply.protocolVersion, legacy);
        await request('notifications/initialized');
      }
    },
    call(name, args = {}, limit) {
      return request('tools/call', { name, arguments: args }, limit);
    },
    async close() {
      if (!shared) return listener.close();
      if (headers['mcp-session-id']) {
        const response = await fetch(url, { method: 'DELETE', headers });
        assert.ok(response.ok);
        delete headers['mcp-session-id'];
      }
    },
  };
}

function listen(server) {
  return new Promise(resolve => server.listen(0, '127.0.0.1', () => resolve(server.address().port)));
}

function catalogResponse(name) {
  const tools = [name, 'other'].map(name => ({
    name, title: 'Test tool', description: 'Fixture description',
    inputSchema: { type: 'object', properties: { text: { type: 'string' } }, required: ['text'] },
    annotations: { readOnlyHint: true },
  }));
  return { resultType: 'complete', tools, ttlMs: 0, cacheScope: 'private' };
}

test('local discovery, background refresh and bounded catalog retries', async () => {
  const dir = await profile();
  let state = 'cold';
  let catalogName = 'first';
  let listRequests = 0;
  let backendCalls = 0;
  let emptyStatus;
  let startupError;
  let reloads = 0;
  let remainingEmpty = 0;
  let registration;
  let releaseList;
  const server = createServer(async (req, res) => {
    const reply = (value, status = 200) => res.writeHead(status, { 'Content-Type': 'application/json' }).end(JSON.stringify(value));
    if (req.url === '/readyz') return reply({ nodeId:'fixture', appliedVersion:0, status: state === 'cold' ? 'not_ready' : 'ready' }, state === 'cold' ? 503 : 200);
    if (req.url === '/api/servers' && req.method === 'POST') {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      registration = JSON.parse(Buffer.concat(chunks).toString());
      return reply({ success: false }, 400);
    }
    if (req.url === '/api/servers') return reply({ success: true, data: [
      { name: 'catalog_only', status: 'disconnected', error: startupError },
    ] });
    if (req.url === '/api/servers/catalog_only' && req.method === 'PUT') {
      const chunks = [];
      for await (const chunk of req) chunks.push(chunk);
      const { config } = JSON.parse(Buffer.concat(chunks).toString());
      const file = join(dir, 'mcp_settings.json');
      const current = JSON.parse(await readFile(file, 'utf8'));
      assert.ok(config.env.MCPHUB_RELOAD_ID);
      assert.notEqual(config.env.MCPHUB_RELOAD_ID, current.mcpServers.catalog_only.env.MCPHUB_RELOAD_ID);
      assert.equal(config.env.KEEP_ME, 'test');
      current.mcpServers.catalog_only = config;
      await writeFile(file, JSON.stringify(current));
      reloads++;
      return reply({ success: true });
    }
    if (req.url === '/api/servers/catalog_only') return reply({
      success: true, data: { status: emptyStatus, config: { startOnDemand: true }, tools: [] },
    });
    if (req.method !== 'POST') return res.writeHead(405).end();
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const { id, method, params } = JSON.parse(Buffer.concat(chunks).toString());
    if (method === 'server/discover') return reply({ jsonrpc: '2.0', id, result: {
      resultType: 'complete', supportedVersions: [modern], serverInfo: { name: 'fixture-hub', version: '1' },
      capabilities: { tools: {} }, ttlMs: 0, cacheScope: 'private',
    } });
    if (method === 'tools/list') {
      listRequests++;
      if (remainingEmpty > 0) {
        remainingEmpty--;
        return reply({ jsonrpc: '2.0', id, result: { ...catalogResponse('unused'), tools: [] } });
      }
      if (state === 'blocked') await new Promise(resolve => { releaseList = resolve; });
      return reply({ jsonrpc: '2.0', id, result: catalogResponse(catalogName) });
    }
    if (method === 'tools/call') {
      backendCalls++;
      if (params.name === 'second' && !params.arguments.text) return reply({ jsonrpc: '2.0', id, result: {
        resultType: 'complete', isError: true, content: [{type: 'text', text: 'Missing required argument: text'}],
      } });
      if (params.arguments.text === 'slow') await delay(800);
      return reply({ jsonrpc: '2.0', id, result: {
        resultType: 'complete',
        content: [{ type: 'text', text: params.arguments.text }],
        structuredContent: { echo: params.arguments.text },
      } });
    }
    res.writeHead(202).end();
  });
  const port = await listen(server);
  const c = client(dir, port, { FIXTURE_TOKEN: 'never-log-fixture' }, { SystemRoot: env.SystemRoot });
  let replacement;
  try {
    await c.open();
    const settings = join(dir, 'mcp_settings.json');
    const cfg = JSON.parse(await readFile(settings, 'utf8'));
    cfg.mcpServers.disabled = { enabled: false, description: 'Hidden fixture' };
    cfg.mcpServers.catalog_only = {command:'fixture', startOnDemand:true, env:{KEEP_ME:'test'}};
    cfg.mcpServers.echo = { description: 'Echo fixture' };
    await writeFile(settings, JSON.stringify(cfg));
    const before = Date.now();
    const discovery = await c.request('server/discover');
    const header = discovery.instructions;
    const stamp = header.match(/^get_tools\(\{\}\) lists all 2 integrations: catalog_only, echo\. Updated (\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ)$/);
    assert.ok(stamp, header);
    assert.ok(Date.parse(stamp[1]) >= before - 1000 && Date.parse(stamp[1]) <= Date.now());
    const { tools } = await c.request('tools/list');
    assert.deepEqual(tools.map(tool => tool.name), starterTools);
    assert.match(tools[0].description, /^Available integrations \(2\): catalog_only, echo\. Updated [^\n]+\n\nget_tools\(\{"prefix":"catalog_only"\}\) lists tools and descriptions\./);
    assert.ok(tools[0].description.includes('get_tools({}) lists all integrations and descriptions.'));
    assert.doesNotMatch(tools[0].description, /Echo fixture|disabled|get_tools\(\{"tools":/);
    assert.match(tools[0].description, /response\.structuredContent\.tools/);
    assert.ok(tools[1].description.includes('Before the first call, retrieve its input schema using get_tools({"tools":["prefix.name"]}). Reuse known schemas.'));
    const restart = tools.find(t=>t.name==='reload_integration');
    assert.equal(restart.inputSchema.properties.all.const,true);
    assert.equal(restart.inputSchema.oneOf.length,2);
    const directory = await c.call('get_tools');
    assert.equal(directory.content[0].text, 'Available integration prefixes (2)\n[02] `catalog_only`\n[01] `echo`: Echo fixture');
    const readLogs=async args=>JSON.parse((await c.call('logs', args)).content[0].text);
    const page=await readLogs({hours:24,limit:2});
    assert.equal(page.events.length,2);
    assert.ok(page.full && page.nextBefore);
    assert.doesNotMatch(JSON.stringify(page), /FIXTURE_TOKEN|never-log-fixture/);
    assert.equal(page.events[0].tool,'get_tools');
    assert.equal(page.events[0].event,'response');
    assert.equal(page.events[0].id,page.events[1].id);
    assert.ok(page.folder.startsWith(dir));
    const older=await readLogs({before:page.nextBefore});
    assert.ok(older.events.some(e=>e.event==='startup'));
    assert.ok(!older.events.some(e=>e.tool==='logs'));
    const trace=await readFile(join(page.folder,page.events[0].file.replace('.jsonl','.trace.jsonl')),'utf8');
    assert.doesNotMatch(trace,/never-log-fixture/);
    assert.match(trace,/FIXTURE_TOKEN/);
    assert.equal((await c.call('logs',{limit:101})).isError,true);
    assert.deepEqual(Object.keys(tools[0].inputSchema.properties).sort(), ['prefix','tools']);
    for (const args of [
      {prefix:'echo',withArguments:true}, {tool:'echo.first'}, {prefix:[]}, {tools:[]},
      {prefix:'echo',tools:['echo.first']}, {tools:['echo.first','broken']}, {tools:'echo.first'},
      {prefix:['echo','disabled']},
    ]) {
      const invalid = await c.call('get_tools', args);
      assert.equal(invalid.isError, true, JSON.stringify(args));
    }
    assert.equal(listRequests, 0);
    state = 'ready';
    const original = await c.call('get_tools', { tools: ['echo.first', 'echo.other'] });
    assert.equal(original.isError, false, JSON.stringify(original));
    assert.equal(original.content.length, 1);
    assert.match(original.content[0].text, /^Tools \(2\): echo.first, echo.other\. Read response\.structuredContent\.tools/);
    assert.match(original.content[0].text, /inputSchema.*entry\.name/);
    assert.doesNotMatch(original.content[0].text, /"arguments"|"type"/);
    assert.deepEqual(original.structuredContent.tools, catalogResponse('first').tools.map(t => ({ ...t, name: 'echo.' + t.name })));
    assert.equal(listRequests, 1);
    assert.deepEqual(await c.call('get_tools'), directory);
    assert.equal(listRequests, 1);
    cfg.mcpServers.echo.instructions = 'Use echo once.';
    await writeFile(settings, JSON.stringify(cfg));
    const hints = await c.call('get_tools', {prefix:'echo'});
    assert.match(hints.content[0].text, /^Instructions \(echo\): Use echo once\.\nTools/);
    const guided = await c.call('get_tools', {tools:['echo.first','echo.other']});
    assert.equal(guided.content[0].text.split('Use echo once.').length,2);
    assert.deepEqual(guided.structuredContent.tools, original.structuredContent.tools);
    assert.deepEqual(await c.call('get_tools'), directory);
    // The local profile reuses a catalog even with upstream ttlMs: 0.
    assert.equal(guided.structuredContent.catalogSource, 'cache');
    assert.equal(listRequests, 1);
    const cacheEvents = async () => (await readFile(join(page.folder,page.events[0].file),'utf8'))
      .trim().split('\n').map(line=>JSON.parse(line)).filter(e=>e.event.startsWith('cache.'));
    assert.deepEqual((await cacheEvents()).map(e=>e.event), ['cache.miss','cache.hit','cache.hit']);
    assert.ok((await cacheEvents()).every(e=>e.ttlMs===600000));
    if(process.platform==='win32'){
      const refused=await c.call('reload_integration',{all:true});
      assert.equal(refused.isError,true);
      assert.match(refused.content[0].text,/Nothing stopped/);
      assert.equal(hubPid(port),process.pid);
    }
    const schema = tools.find(t => t.name === 'add_integration').inputSchema;
    assert.deepEqual(schema.required,['server','config']);
    const add = headers => c.call('add_integration',{server:'example',config:{type:'streamable-http',url:'https://example.org/mcp',headers}});
    const headers = {'X-Test':'never-log-header',Authorization:'Bearer never-log-header',Cookie:'id=never-log-header'};
    assert.equal((await add(headers)).isError, true); // Fixture rejects the POST after capturing it.
    assert.deepEqual(registration.config.headers, headers);
    const recorded = await readFile(join(page.folder,page.events[0].file.replace('.jsonl','.trace.jsonl')),'utf8');
    assert.doesNotMatch(recorded, /never-log-header/);
    assert.deepEqual(JSON.parse(await readFile(join(dir,'usage.json'),'utf8')),{});
    await c.close();

    assert.deepEqual(JSON.parse(await readFile(join(dir,'usage.json'),'utf8')),{});
    state = 'cold';
    replacement = client(dir, port, { MCPHUB_STDIO_REPLY_TIMEOUT_MS: '300' });
    await replacement.open(legacy);
    const summary = JSON.parse((await replacement.call('logs')).content[0].text);
    assert.ok(summary.enabled && !summary.full);
    assert.doesNotMatch((await replacement.request('tools/list')).tools[0].description, /structuredContent/);
    await replacement.request('ping');
    const fallback = await replacement.call('get_tools', { tools: ['echo.first', 'echo.other'] }, 2500);
    assert.equal(fallback.isError, false, JSON.stringify(fallback));
    assert.equal(fallback.structuredContent.catalogSource, 'last_known');
    assert.deepEqual(JSON.parse(fallback.content[0].text), fallback.structuredContent);
    assert.deepEqual(fallback.structuredContent.tools, catalogResponse('first').tools.map(t => ({ ...t, name: 'echo.' + t.name })));
    assert.deepEqual(fallback.structuredContent.instructions, {echo:'Use echo once.'});
    assert.equal(listRequests, 1);
    state = 'blocked';
    catalogName = 'second';
    await eventually(() => releaseList);
    releaseList();
    state = 'ready';
    const cacheDir = join(dir, 'catalog');
    const cachedPath = join(cacheDir, (await readdir(cacheDir)).find(file => file.endsWith('.json')));
    await eventually(async () => (await readFile(cachedPath, 'utf8')).includes('"second"'));
    const forwarded = await replacement.call('call', { tool: 'echo.second', arguments: { text: 'live' } });
    assert.equal(forwarded.isError ?? false, false, JSON.stringify(forwarded));
    assert.deepEqual(forwarded.structuredContent, { echo: 'live' });
    assert.equal(backendCalls, 1);

    // Empty catalogs need a status check. A failed lookup must not trigger tools/call.
    async function expireOtherCatalogs() {
      for (const file of await readdir(cacheDir)) {
        const path = join(cacheDir, file);
        if (!file.endsWith('.json') || path === cachedPath) continue;
        const entry = JSON.parse(await readFile(path, 'utf8'));
        entry.updated = Date.now() - 600000;
        await writeFile(path, JSON.stringify(entry));
      }
    }
    async function lookup(status, emptyCount = Infinity) {
      await expireOtherCatalogs();
      emptyStatus = status;
      remainingEmpty = emptyCount;
      listRequests = 0;
      return replacement.call('get_tools', { prefix: 'catalog_only' });
    }
    const auth = await lookup('oauth_required');
    assert.equal(auth.isError, true);
    assert.match(auth.content[0].text, /Ask the user to sign in/);
    assert.equal(listRequests, 1);

    const started = Date.now();
    const unavailable = await lookup('unknown');
    assert.equal(unavailable.isError, true);
    assert.match(unavailable.content[0].text, /retry later/);
    assert.equal(listRequests, 3);
    assert.ok(Date.now() - started >= 3900);

    const ready = await lookup('disconnected', 2);
    assert.match(ready.content[0].text, /^Tools \(2,/);
    assert.equal(listRequests, 3);

    startupError = 'private diagnostic';
    assert.equal(reloads, 0);
    const recovered = await lookup('disconnected', 1);
    assert.match(recovered.content[0].text, /^Tools \(2,/);
    assert.equal(listRequests, 2);
    assert.equal(reloads, 1);
    const failed = await lookup('disconnected');
    assert.equal(failed.isError, true);
    assert.match(failed.content[0].text, /failed to start/);
    assert.doesNotMatch(failed.content[0].text, /private diagnostic/);
    assert.equal(listRequests, 1);
    assert.equal(reloads, 1);
    remainingEmpty = 0;
    const manual = await replacement.call('reload_integration', { server: 'catalog_only' });
    assert.equal(manual.structuredContent.liveTools, 2);
    assert.equal(reloads, 2);
    startupError = undefined;

    const cachedAuth = await lookup('oauth_required');
    assert.equal(cachedAuth.isError, true);
    assert.match(cachedAuth.content[0].text, /Ask the user to sign in/);
    assert.equal(listRequests, 1);
    const empty = await lookup('connected');
    assert.match(empty.content[0].text, /^Tools \(0,/);
    assert.doesNotMatch(empty.content[0].text, /get_tools/);
    assert.equal(listRequests, 1);
    assert.equal(backendCalls, 1);

    const slow = await replacement.call('call', { tool: 'echo.second', arguments: { text: 'slow' } });
    assert.equal(slow.isError, true);
    assert.match(slow.content[0].text, /timed out.*unknown/);
    assert.equal(backendCalls, 2);
    const invalid = await replacement.call('call', {tool: 'echo.second'});
    assert.equal(invalid.isError, true);
    assert.match(invalid.content[1].text, /inputSchema.*required.*text/);
    assert.equal(backendCalls, 3);
    remainingEmpty = 0;
    const brief = await replacement.call('get_tools', {prefix:'echo'});
    assert.match(brief.content[0].text, /echo.second/);
    const hint = 'Input schemas omitted. Before first use, request selected schemas via get_tools({"tools":["echo.second"]}).';
    assert.ok(brief.content[0].text.includes('\n' + hint + '\n[02] '));
    assert.doesNotMatch(brief.content[0].text, /inputSchema/);
    listRequests = 0;
    await expireOtherCatalogs();
    const multi = await replacement.call('get_tools', {prefix:['echo','catalog_only']});
    assert.match(multi.content[0].text, /echo.second[\s\S]*catalog_only.second/);
    assert.equal(multi.content[0].text.split('\n').filter(line => line.includes('get_tools(')).join('\n'), hint);
    assert.doesNotMatch(multi.content[0].text, /inputSchema/);
    assert.equal(multi.structuredContent, undefined);
    assert.equal(listRequests, 1);
    listRequests = 0;
    const names = ['echo.other','catalog_only.second','echo.second'];
    const selected = await replacement.call('get_tools', {tools:names});
    assert.deepEqual(selected.structuredContent.tools.map(t=>t.name), names);
    assert.deepEqual(JSON.parse(selected.content[0].text), selected.structuredContent);
    assert.equal(listRequests, 0);
    const help = (await replacement.request('tools/list')).tools[0].description;
    assert.match(help, /^Available integrations \(2\): echo, catalog_only\./);
    assert.ok(help.includes('get_tools({"prefix":"echo"}) lists tools and descriptions.\nget_tools({"tools":["echo.second"]}) returns input schemas.\nget_tools({}) lists all integrations and descriptions.'));
    assert.equal(listRequests, 0);
    const current = JSON.parse(await readFile(settings, 'utf8'));
    current.mcpServers.echo.env = { MODE: 'changed' };
    await writeFile(settings, JSON.stringify(current));
    const changed = await replacement.call('get_tools', { tools:['echo.second'] });
    assert.equal(changed.structuredContent.catalogSource, 'live');
    assert.equal(listRequests, 1);
    const missing = await replacement.call('get_tools', {tools:['echo.unknown']});
    assert.equal(missing.isError, true);
    assert.match(missing.content[0].text, /echo.unknown/);
    assert.match(brief.content[0].text,/echo.second[\s\S]*echo.other/);
    assert.match((await replacement.call('get_tools')).content[0].text,/echo[\s\S]*catalog_only/);
    await eventually(async()=>JSON.parse(await readFile(join(dir,'usage.json'),'utf8')).echo,70000);
    await replacement.close();
    assert.deepEqual(JSON.parse(await readFile(join(dir,'usage.json'),'utf8')),{echo:{score:1,tools:{second:1}}});
    const disabled = client(dir, port, { MCPHUB_STDIO_LOG: 'off' });
    try {
      await disabled.open();
      assert.match((await disabled.request('server/discover')).instructions, /echo, catalog_only\./);
      assert.match((await disabled.call("get_tools")).content[0].text,/echo[\s\S]*catalog_only/);
      const status = JSON.parse((await disabled.call('logs')).content[0].text);
      assert.ok(!status.enabled && !status.full);
    } finally {
      await disabled.close();
    }
  } finally {
    releaseList?.();
    await replacement?.close();
    await c.close();
    server.closeAllConnections();
    await new Promise(resolve => server.close(resolve));
  }
});

async function rpc(response) {
  const body = await response.text();
  const raw = body.split('\n').find(line => line.startsWith('data: {'));
  return JSON.parse(raw ? raw.slice(6) : body);
}

function hubPid(port) {
  if (process.platform !== 'win32') throw new Error('The live fixture uses Windows process inspection');
  const output = execFileSync('netstat.exe', ['-ano', '-p', 'tcp'], { encoding: 'utf8', windowsHide: true });
  const pattern = new RegExp(`^\\s*TCP\\s+127\\.0\\.0\\.1:${port}\\s+\\S+\\s+LISTENING\\s+(\\d+)\\s*$`, 'm');
  return Number(output.match(pattern)?.[1]) || null;
}

// Allow 30 seconds beyond startup for the surrounding request.
const startupRequestMs = 330_000;
test('one real MCPHub survives the first client and administers a legacy stdio backend', {
  skip: process.env.HUB_TEST_LIVE !== '1',
  timeout: 3 * startupRequestMs + 180_000,
}, async () => {
  const dir = await profile();
  let credentialLeak = false;
  const reserved = createServer((req,res)=>{
    credentialLeak ||= !!req.headers.authorization;
    if (req.url === '/readyz') return res.end(JSON.stringify({status:'ready'}));
    res.writeHead(404).end();
  });
  const preferred = await listen(reserved);
  let port;
  const limits = { DEFAULT_REQUEST_TIMEOUT: '3000' };
  const installed = join(dir, 'mcphub-launcher.exe');
  await copyFile(binary, installed);
  await writeFile(join(dir,'mcphub-launcher.json'), JSON.stringify({updatePath: binary, profileBackupDir:'backup'}));
  const assertBackup = async () => assert.deepEqual(
    await readFile(join(dir, 'backup', 'mcp_settings.json')),
    await readFile(join(dir, 'mcp_settings.json'))
  );
  const isolated = {...env,...limits,MCPHUB_STDIO_LOG:'summary'};
  if (process.platform === 'win32') {
    for (const key of Object.keys(isolated)) if (key.toLowerCase() === 'path') delete isolated[key];
    isolated.PATH = join(process.env.SystemRoot, 'System32');
  }
  const http = httpClient(dir,preferred,preferred,isolated,installed);
  const a=client(dir,preferred,{},env,http);
  const b=client(dir,preferred,{},env,http);
  let pid;
  try {
    await Promise.all([a.open(), b.open(legacy)]);
    await assertBackup();
    assert.deepEqual((await a.request('tools/list')).tools.map(tool => tool.name), starterTools);
    assert.deepEqual((await b.request('tools/list')).tools.map(tool => tool.name), starterTools);
    const config = { type:'stdio', enabled:true, startOnDemand:true, description:'Legacy echo', instructions:'Use echo once.', env:{KEEP_ME:'original'}, command:process.execPath, args:[fileURLToPath(new URL('./fixture.mjs', import.meta.url))] };
    const added = await a.call('add_integration', { server:'echo', config }, startupRequestMs);
    assert.equal(added.isError, false, JSON.stringify(added));
    assert.equal(added.structuredContent.liveTools, 1);
    if (process.platform === 'win32') assert.ok(existsSync(join(dir,'bin','chub.exe')));
    await assertBackup();
    const single = await a.call('get_tools', { tools: ['echo.echo'] });
    assert.match(single.content[0].text, /^Instructions \(echo\): Use echo once\.\nTools \(1\): echo\.echo\./);
    assert.deepEqual(single.structuredContent.tools.map(t => t.name), ['echo.echo']);
    assert.deepEqual(single.structuredContent.tools[0].inputSchema.required, ['text']);
    port = JSON.parse(await readFile(join(dir,'hub-port.json'),'utf8'));
    assert.notEqual(port,preferred);
    assert.equal(credentialLeak,false);
    pid = await eventually(() => hubPid(port));
    const settings = JSON.parse(await readFile(join(dir, 'mcp_settings.json'), 'utf8'));
    const creds = JSON.parse(await readFile(join(dir, 'credentials.json'), 'utf8'));
    assert.equal(settings.mcpServers.echo.instructions, 'Use echo once.');
    assert.equal(settings.bearerKeys[0].tokenHash, createHash('sha256').update(creds.token).digest('hex'));
    assert.equal((await fetch(`http://127.0.0.1:${port}/api/servers`)).status, 401);
    await a.close();

    const catalog = await b.call('get_tools', { tools: ['echo.echo'] });
    assert.equal(catalog.isError, false, JSON.stringify(catalog));
    assert.deepEqual(JSON.parse(catalog.content[0].text), catalog.structuredContent);
    assert.deepEqual(catalog.structuredContent.instructions, {echo:'Use echo once.'});
    const name = catalog.structuredContent.tools[0].name;
    const result = await b.call('call', { tool: name, arguments: { text: 'alive' } });
    assert.equal(result.isError ?? false, false, JSON.stringify(result));
    assert.deepEqual(result.structuredContent, { echo: 'alive' });

    const owner = await http.ready();
    const bearer = JSON.parse(await readFile(join(dir, 'http-token.json'), 'utf8'));
    const httpEcho = await fetch('http://127.0.0.1:' + owner.port + '/mcp', {
      method: 'POST',
      headers: {
        authorization: 'Bearer ' + bearer, 'content-type': 'application/json',
        accept: 'application/json, text/event-stream', 'mcp-protocol-version': modern,
        'mcp-method': 'tools/call', 'mcp-name': 'call',
      },
      body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: {
        name: 'call', arguments: { tool: name, arguments: { text: 'http' } },
        _meta: { 'io.modelcontextprotocol/protocolVersion': modern,
          'io.modelcontextprotocol/clientInfo': info, 'io.modelcontextprotocol/clientCapabilities': {} },
      } }),
      signal: AbortSignal.timeout(15000),
    });
    assert.equal(httpEcho.status, 200);
    assert.deepEqual((await rpc(httpEcho)).result.structuredContent, { echo: 'http' });
    const expired = await b.call('call', { tool: name, arguments: { text: 'slow' } });
    assert.equal(expired.isError, true);
    assert.match(expired.content[0].text, /REQUEST_TIMEOUT|Request timed out/i);
    assert.equal(hubPid(port), pid);
    const startupLog = await readFile(join(dir, 'hub.log'), 'utf8');
    assert.equal([...startupLog.matchAll(/Server is running on port/g)].length, 1);

    const refreshed = await b.call('reload_integration', { server: 'echo' }, 150000);
    assert.equal(refreshed.isError, false, JSON.stringify(refreshed));
    assert.equal(refreshed.structuredContent.liveTools, 2);
    const updated = JSON.parse(await readFile(join(dir, 'mcp_settings.json'), 'utf8')).mcpServers.echo;
    assert.ok(updated.env.MCPHUB_RELOAD_ID);
    delete updated.env.MCPHUB_RELOAD_ID;
    assert.deepEqual(updated, settings.mcpServers.echo);
    const fresh = await b.call('get_tools', { tools: ['echo.fresh'] });
    assert.equal(fresh.structuredContent.tools[0].name, 'echo.fresh');
    for (const invalid of [{}, {all:false}, {all:'true'}, {server:'echo',all:true}, {all:true,extra:1}]) {
      assert.equal((await b.call('reload_integration',invalid)).isError,true);
    }
    const sentinel = join(dir,'catalog','unrelated.json');
    await writeFile(sentinel,'{}');
    for (const mode of ['mcp','cli']) {
      const old = pid;
      assert.equal(hubPid(port),old);
      const restarted = mode==='mcp'
        ? (await b.call('reload_integration',{all:true},startupRequestMs)).structuredContent
        : JSON.parse(execFileSync(installed,['--profile-dir',dir,'--port',String(preferred),'--restart-hub'],{
          env:{...isolated,TEMP:dir,TMP:dir,TMPDIR:dir},encoding:'utf8',windowsHide:true,timeout:startupRequestMs
        }));
      port = JSON.parse(await readFile(join(dir,'hub-port.json'),'utf8'));
      pid = hubPid(port);
      assert.ok(pid && pid!==old);
      assert.equal(restarted?.previousPid,old);
      assert.equal(restarted.status,'restarted');
      assert.equal(restarted.port,port);
      assert.equal(await readFile(sentinel,'utf8'),'{}');
      assert.deepEqual((await readdir(join(dir,'catalog'))).filter(n=>/^[a-f0-9]{64}\.json$/.test(n)),[]);
      assert.equal(hubPid(owner.port),owner.pid);
      assert.equal(JSON.parse(await readFile(join(dir,'http-token.json'),'utf8')),bearer);
      assert.equal(JSON.parse(await readFile(join(dir,'credentials.json'),'utf8')).token,creds.token);
      assert.equal(credentialLeak,false);
      const after = await b.call('get_tools',{tools:['echo.echo']},30000);
      assert.equal(after.structuredContent?.catalogSource,'live');
    }
    const current=await b.call('get_integration',{server:'echo'});
    assert.equal(current.structuredContent.config.command,process.execPath);
    assert.equal(current.structuredContent.tools,undefined);
    const edited=await b.call('edit_integration',{server:'echo',config:{...current.structuredContent.config,description:'Edited echo',env:{KEEP_ME:'changed'}}},30000);
    assert.equal(edited.isError,false,JSON.stringify(edited));
    const saved=JSON.parse(await readFile(join(dir,'mcp_settings.json'),'utf8')).mcpServers.echo;
    assert.equal(saved.instructions, 'Use echo once.');
    assert.equal(saved.env.KEEP_ME,'changed');
    assert.equal(saved.description,'Edited echo');
    await assertBackup();
    const removed = await b.call('delete_integration', { server: 'echo' });
    assert.equal(removed.structuredContent.status, 'removed', JSON.stringify(removed));
    await assertBackup();
    if (process.platform==='win32') await checkNetworkRegistration(b,dir);
  } finally {
    await Promise.allSettled([a.close(),b.close()]);
    await http.close();
    // Let MCPHub finish its asynchronous child cleanup before taskkill walks the tree.
    await delay(1000);
    reserved.close();
    port ??= await readFile(join(dir,'hub-port.json'),'utf8').then(JSON.parse).catch(()=>null);
    const currentPid = port && port !== preferred && hubPid(port);
    if (currentPid && (!pid || currentPid === pid)) {
      const credentials = JSON.parse(await readFile(join(dir, 'credentials.json'), 'utf8'));
      const owned = await fetch(`http://127.0.0.1:${port}/api/servers`, {
        headers: { Authorization: `Bearer ${credentials.token}` }, signal: AbortSignal.timeout(2000),
      }).catch(() => null);
      if (owned?.ok) execFileSync('taskkill.exe', ['/pid', String(currentPid), '/t', '/f'], { windowsHide: true });
    }
  }
});
function httpClient(dir, port, preferred = 31322, environment = {...env,MCPHUB_STDIO_LOG:'off'}, executable = binary) {
  const child = spawn(executable, ['--headless', '--port', String(port), '--profile-dir', dir, '--http-port', String(preferred)], {
    env: { ...environment, TEMP: dir, TMP: dir, TMPDIR: dir },
    stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true,
  });
  let log = '', output = '';
  child.stdout.setEncoding('utf8').on('data', chunk => { output += chunk; });
  child.stderr.setEncoding('utf8').on('data', chunk => { log += chunk; });
  const done = once(child, 'close');
  return {
    done,
    log: () => log,
    hasToken: token => output === token + "\n",
    ready: () => eventually(async () => {
      if (!log.includes('START http://')) return false;
      const owner = JSON.parse(await readFile(join(dir, 'runtime.json'), 'utf8'));
      return owner.pid === child.pid && owner;
    }),
    async close() {
      if (child.exitCode === null && child.signalCode === null) child.kill();
      await done;
    },
  };
}

test('default singleton HTTP, live logs and preferred port', async () => {
  const dir = await profile();
  const handles = [];
  const backend = createServer(async (req, res) => {
    res.setHeader('content-type','application/json');
    if (req.url !== '/mcp/echo') return res.end(JSON.stringify({nodeId:'fixture',appliedVersion:0,status:'ready',success:true}));
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const {id,method} = JSON.parse(Buffer.concat(chunks).toString());
    if (method === 'tools/call') handles.push(req.headers['x-mcphub-state-id']);
    const result = method === 'server/discover'
      ? {resultType:'complete',supportedVersions:[modern],serverInfo:info,capabilities:{tools:{}},ttlMs:0,cacheScope:'private'}
      : {resultType:'complete',content:[{type:'text',text:'ok'}]};
    res.end(JSON.stringify({jsonrpc:'2.0',id,result}));
  });
  const port = await listen(backend);
  const blocker = createServer((req,res)=>res.end('occupied'));
  const preferred = await listen(blocker);
  const read = async file => JSON.parse(await readFile(join(dir,file+'.json'),'utf8'));
  let http, duplicate;
  try {
    http=httpClient(dir,port,preferred);
    const first=await http.ready();
    assert.notEqual(first.port,preferred);
    const token = await read('http-token');
    await eventually(() => http.hasToken(token));
    assert.notEqual(token,(await read('credentials')).token);
    let url = 'http://127.0.0.1:'+first.port+'/mcp';
    const headers = {authorization:'Bearer '+token,'content-type':'application/json',accept:'application/json, text/event-stream'};
    let requestId = 0;
    const post = (method,params,extra={})=>fetch(url,{method:'POST',headers:{...headers,...extra},
      body:JSON.stringify({jsonrpc:'2.0',id:++requestId,method,params}),signal:AbortSignal.timeout(4000)});
    assert.equal((await post('ping',{}, {authorization:'Bearer wrong'})).status,401);
    assert.equal((await post('ping',{}, {origin:'https://example.com'})).status,403);
    const init=await post('initialize',{protocolVersion:legacy,capabilities:{},clientInfo:info});
    assert.equal(init.status,200);
    const session=init.headers.get('mcp-session-id');
    assert.ok(session);
    assert.equal((await rpc(init)).result.protocolVersion,legacy);
    const legacyHeaders={'mcp-session-id':session,'mcp-protocol-version':legacy};
    const initialized=await fetch(url,{method:'POST',headers:{...headers,...legacyHeaders},
      body:JSON.stringify({jsonrpc:'2.0',method:'notifications/initialized'})});
    assert.equal(initialized.status,202);
    const list=await post('tools/list',{},legacyHeaders);
    assert.deepEqual((await rpc(list)).result.tools.map(t=>t.name),starterTools);
    const tag = createHash('sha256').update(session).digest('hex').slice(0,8);
    const sessionHeaders = {...headers,...legacyHeaders};
    if (process.env.HUB_TEST_LONG_IDLE === '1') {
      const stream = await fetch(url,{headers:{...sessionHeaders,accept:'text/event-stream'}});
      assert.equal(stream.status,200);
      await delay(310_000);
      assert.equal((await post('ping',{},legacyHeaders)).status,200);
      await stream.body.cancel();
    }
    const ended = await fetch(url,{method:'DELETE',headers:sessionHeaders});
    assert.ok(ended.ok);
    const expired = await fetch(url+'?secret=DO_NOT_LOG',{headers:{...sessionHeaders,accept:'text/event-stream'}});
    assert.equal(expired.status,404);
    assert.equal((await post('ping',{},legacyHeaders)).status,404);
    await eventually(()=>http.log().includes('HTTP 404 POST /mcp session='+tag));
    assert.ok(http.log().includes('HTTP 200 POST /mcp session='+tag));
    assert.ok(http.log().includes('HTTP '+ended.status+' DELETE /mcp session='+tag));
    assert.ok(http.log().includes('HTTP 404 GET /mcp session='+tag));
    assert.ok(!http.log().includes(session) && !http.log().includes(token) && !http.log().includes('DO_NOT_LOG'));
    duplicate=httpClient(dir,port,preferred);
    const [exit]=await Promise.race([duplicate.done,delay(4000,-1,{ref:false}).then(()=>[-1])]);
    assert.equal(exit,0);
    assert.ok(duplicate.hasToken(token));
    assert.ok(!duplicate.log().includes(token));
    assert.ok(duplicate.log().includes('Already running (PID '+first.pid+') '+url));
    const other = await profile();
    duplicate = httpClient(other, port, first.port);
    const [otherExit] = await Promise.race([duplicate.done, delay(6000, [-1], {ref:false})]);
    assert.equal(otherExit, 0);
    assert.match(duplicate.log(), /Already running with another profile/);
    assert.equal(existsSync(join(other, 'runtime.json')), false);
    assert.equal(existsSync(join(other, 'http-token.json')), false);
    assert.deepEqual(await read('runtime'), first);
    assert.equal((await fetch(url.replace('/mcp','/wake'),{method:'POST',headers})).status,404);
    await new Promise(resolve=>blocker.close(resolve));
    const meta={_meta:{'io.modelcontextprotocol/protocolVersion':modern,'io.modelcontextprotocol/clientInfo':info,'io.modelcontextprotocol/clientCapabilities':{}}};
    const modernHeaders={'mcp-protocol-version':modern};
    const discovery=await post('server/discover',meta,{...modernHeaders,'mcp-method':'server/discover'});
    assert.equal(discovery.status,200,await discovery.clone().text());
    assert.ok((await rpc(discovery)).result.supportedVersions.includes(modern));
    await eventually(()=>http.log().includes('STATS http_ram='));
    assert.match(http.log(),/launcher_processes=\d+/);
    assert.match(http.log(),/initialize/);
    assert.match(http.log(),/tools\/list/);
    assert.match(http.log(),/server\/discover/);
    const settings = await read('mcp_settings');
    settings.mcpServers.echo = {description:'Echo fixture'};
    await writeFile(join(dir,'mcp_settings.json'),JSON.stringify(settings));
    const beforeRestart = await post('initialize',{protocolVersion:legacy,capabilities:{},clientInfo:info,_meta:{secret:'DO_NOT_STORE'}});
    const previous = beforeRestart.headers.get('mcp-session-id');
    assert.ok(previous);
    await rpc(beforeRestart);
    const restored = {...legacyHeaders,'mcp-session-id':previous};
    assert.equal((await fetch(url,{method:'POST',headers:{...headers,...restored},
      body:JSON.stringify({jsonrpc:'2.0',method:'notifications/initialized'})})).status,202);
    const echo = async () => {
      const reply = await rpc(await post('tools/call',{name:'call',arguments:{tool:'echo.test',arguments:{}}},restored));
      assert.equal(reply.result?.content[0].text,'ok',JSON.stringify(reply));
    };
    await echo();
    assert.deepEqual(handles,[previous]);
    const records = join(dir,'http-sessions');
    const files = await readdir(records);
    assert.equal(files.length,1);
    const saved = join(records,files[0]);
    const snapshot = await readFile(saved,'utf8');
    for (const secret of [token,previous,'DO_NOT_STORE']) assert.ok(!snapshot.includes(secret));
    await http.close();
    const ageRecord = async minutes => {
      const time = new Date(Date.now() - minutes * 60_000);
      await utimes(saved,time,time);
      return (await stat(saved)).mtimeMs;
    };
    const old = await ageRecord(23 * 60);
    http=httpClient(dir,port,preferred);
    assert.equal((await http.ready()).port,preferred);
    url='http://127.0.0.1:'+preferred+'/mcp';
    const stream = await fetch(url,{headers:{...headers,...restored,accept:'text/event-stream'},signal:AbortSignal.timeout(4000)});
    assert.equal(stream.status,200);
    await stream.body.cancel();
    assert.equal((await post('ping',{},restored)).status,200);
    await rpc(await post('tools/list',{},restored));
    assert.equal((await stat(saved)).mtimeMs,old);
    const started = Date.now();
    await echo();
    assert.ok((await stat(saved)).mtimeMs >= started - 1000);
    assert.equal(await readFile(saved,'utf8'),snapshot);
    assert.deepEqual(handles,[previous,previous]);
    await http.close();
    const recent = await ageRecord(9);
    http=httpClient(dir,port,preferred);
    await http.ready();
    await Promise.all([echo(),echo()]);
    assert.equal((await stat(saved)).mtimeMs,recent);
    assert.deepEqual(handles,[previous,previous,previous,previous]);
    await http.close();
    const rotated = randomUUID().replaceAll('-','').repeat(2);
    await writeFile(join(dir,'http-token.json'),JSON.stringify(rotated));
    http=httpClient(dir,port,preferred);
    await http.ready();
    assert.equal((await post('ping',{},restored)).status,401);
    assert.equal((await post('ping',{},{...restored,authorization:'Bearer '+rotated})).status,404);
    await http.close();
    await writeFile(join(dir,'http-token.json'),JSON.stringify(token));
    await utimes(saved, new Date(0), new Date(0));
    http=httpClient(dir,port,preferred);
    await http.ready();
    assert.equal((await post('ping',{},restored)).status,404);
    assert.equal(existsSync(saved),false);
    assert.equal((await post('ping',{},legacyHeaders)).status,404);
    const fresh = await post('initialize',{protocolVersion:legacy,capabilities:{},clientInfo:info});
    const current = fresh.headers.get('mcp-session-id');
    assert.ok(current && current !== previous);
    await rpc(fresh);
    const renewed = {...sessionHeaders,'mcp-session-id':current};
    assert.equal((await fetch(url,{method:'POST',headers:renewed,
      body:JSON.stringify({jsonrpc:'2.0',method:'notifications/initialized'})})).status,202);
    assert.deepEqual((await rpc(await post('tools/list',{},renewed))).result.tools.map(t=>t.name),starterTools);
    assert.ok((await fetch(url,{method:'DELETE',headers:renewed})).ok);
    const inventory=await post('tools/call',{...meta,name:'get_tools',arguments:{}},{...modernHeaders,'mcp-method':'tools/call','mcp-name':'get_tools'});
    assert.equal(inventory.status,200,await inventory.clone().text());
    assert.ok((await rpc(inventory)).result.content.length);
    const bad=await post('tools/call',{...meta,name:'call',arguments:{tool:'missing.tool',arguments:{secret:'DO_NOT_LOG'}}},{...modernHeaders,'mcp-method':'tools/call','mcp-name':'call'});
    assert.equal((await rpc(bad)).result.isError,true);
    await eventually(()=>http.log().includes('ERROR call missing.tool'));
    assert.match(http.log(),/#1 BEGIN get_tools/);
    assert.match(http.log(),/#1 OK get_tools \d+ms/);
    if (process.env.HUB_TEST_LIVE === '1') {
      await eventually(() => http.log().split(' STATS ').length >= 3, 40000);
    }
    assert.ok(http.hasToken(token));
    assert.ok(!http.log().includes(token));
    assert.doesNotMatch(http.log(),/DO_NOT_LOG/);
  } finally {
    await duplicate?.close();
    await http?.close();
    backend.close(); blocker.close();
  }
});
// Test both the native configuration round trip and a one-shot command.
async function checkNetworkRegistration(client,dir) {
  const respond=async (req,res)=>{
    if(req.method!=='POST') return res.writeHead(405).end();
    const chunks=[];
    for await(const chunk of req) chunks.push(chunk);
    const {id,method}=JSON.parse(Buffer.concat(chunks).toString());
    if(id===undefined) return res.writeHead(202).end();
    const result=method==='tools/list'?catalogResponse('probe'):
      {resultType:'complete',protocolVersion:legacy,supportedVersions:[modern],capabilities:{tools:{}},serverInfo:info,ttlMs:0,cacheScope:'private'};
    res.writeHead(200,{'Content-Type':'application/json'}).end(JSON.stringify({jsonrpc:'2.0',id,result}));
  };
  const endpoint=createServer(respond);
  const port=await listen(endpoint);
  try{
    const marker=join(dir,'startup-count');
    const startup={command:process.execPath,args:['-e',"require('fs').appendFileSync(process.env.MARKER,'x')"],env:{MARKER:marker},managed:false};
    const config={owner:'admin',type:'streamable-http',url:'http://127.0.0.1:'+port+'/mcp',instructions:'Use probe.',startup};
    const server='nettest';
    const invoke=async (name,args={})=>{
      const r=await client.call(name,{server,...args},30000);
      assert.equal(r.isError,false,JSON.stringify(r.content));
      return r.structuredContent;
    };
    await invoke('add_integration',{config});
    await eventually(()=>existsSync(marker));
    const current=(await invoke('get_integration')).config;
    assert.deepEqual(current.startup,startup);
    assert.equal(current.instructions,config.instructions);
    await invoke('edit_integration',{config:{...current,description:'Edited network fixture'}});
    assert.deepEqual((await invoke('get_integration')).config.startup,startup);
    assert.equal(await readFile(marker,'utf8'),'x');
    await invoke('reload_integration');
    await eventually(async()=>await readFile(marker,'utf8')==='xx');
    await invoke('delete_integration');

    // The second endpoint must be started by the launcher, including on reload.
    const script=join(dir,'local server.cjs');
    const socket=createServer();
    const localPort=await listen(socket);
    await new Promise(resolve=>socket.close(resolve));
    await writeFile(script,[
      'const modern='+JSON.stringify(modern)+',legacy='+JSON.stringify(legacy)+',info='+JSON.stringify(info)+';',
      catalogResponse.toString(),
      "const server=require('node:http').createServer("+respond.toString()+");",
      "setTimeout(()=>server.listen(Number(process.env.PORT),'127.0.0.1'),300);",
      "setTimeout(()=>process.exit(),90000).unref();",
    ].join('\n'));
    const managed={command:'bun',args:[script],env:{PORT:String(localPort)}};
    const saved=await invoke('add_integration',{config:{...config,url:'http://127.0.0.1:'+localPort+'/mcp',startup:managed}});
    assert.equal(saved.liveTools,2);
    const original=hubPid(localPort);
    assert.ok(original);
    assert.equal((await invoke('reload_integration')).liveTools,2);
    assert.ok(hubPid(localPort)&&hubPid(localPort)!==original);
    await invoke('delete_integration');
    await eventually(()=>!hubPid(localPort));
  } finally { endpoint.close(); endpoint.closeAllConnections(); }
}

test('managed startup keeps descendants and recovers once per tree', {skip:process.platform!=='win32'}, async()=>{
  const dir=await profile();
  const backend=createServer(async(req,res)=>{
    const send=value=>res.writeHead(200,{'Content-Type':'application/json'}).end(JSON.stringify(value));
    if(req.url!=='/mcp/local')return send({nodeId:'fixture',appliedVersion:0,status:'ready',success:true});
    const chunks=[];
    for await(const chunk of req) chunks.push(chunk);
    const {id,method}=JSON.parse(Buffer.concat(chunks).toString());
    const result=method==='server/discover'
      ? {resultType:'complete',supportedVersions:[modern],serverInfo:info,capabilities:{tools:{}},ttlMs:0,cacheScope:'private'}
      : catalogResponse('probe');
    send({jsonrpc:'2.0',id,result});
  });
  const port=await listen(backend);
  const marker=join(dir,'managed-pids');
  const pairs=async()=>(await readFile(marker,'utf8')).split(',').filter(Boolean).map(pair=>pair.split(':').map(Number));
  const pids=async()=>(await pairs()).map(([,child])=>child);
  const alive=pid=>{try{process.kill(pid,0);return true;}catch{return false;}};
  let c=client(dir,port);
  try{
    await c.open();
    await c.close();
    const file=join(dir,'mcp_settings.json');
    const settings=JSON.parse(await readFile(file,'utf8'));
    const script="require('fs').appendFileSync(process.env.MARKER,process.ppid+':'+process.pid+',');setTimeout(()=>{},60000)";
    const wrapper="require('child_process').spawn(process.execPath,['-e',process.argv[1]],{detached:true,stdio:'ignore',windowsHide:true}).unref()";
    const startup={command:process.execPath,args:['-e',wrapper,script],env:{MARKER:marker}};
    settings.mcpServers.local={type:'sse',url:'http://localhost/mcp',startup};
    await writeFile(file,JSON.stringify(settings));
    c=client(dir,port);
    await c.open();
    await eventually(async()=>existsSync(marker)&&(await pids()).length);
    const [first]=await pids();
    await eventually(async()=>!alive((await pairs())[0][0]));
    const list=()=>c.call('get_tools',{prefix:'local'});
    assert.equal((await list()).isError,false);
    assert.deepEqual(await pids(),[first]);
    assert.equal((await c.call('reload_integration',{server:'local'})).isError,false);
    await eventually(async()=>!alive(first)&&(await pids()).length===2);
    const second=(await pids())[1];
    await eventually(async()=>!alive((await pairs())[1][0]));
    process.kill(second);
    await eventually(()=>!alive(second));
    // Windows signals process termination before job accounting settles.
    await delay(300);
    for (const result of await Promise.all([list(),list(),list()])) assert.equal(result.isError,false);
    await eventually(async()=> (await pids()).length===3);
    await delay(300);
    const ids=await pids();
    assert.equal(ids.length,3);
    assert.ok(alive(ids[2]));
    await c.close();
    await eventually(()=>!alive(ids[2]));
  }finally{await c.close();backend.close();backend.closeAllConnections();}
});
