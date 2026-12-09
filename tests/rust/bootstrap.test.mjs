// SPEC-011 R1. Network requests in these tests go only to the binary we just started.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { start, request, within, reserve, release, NATIVE_TOOLS, nativeCatalog } from './_native.mjs';

const jsonFile = async p => JSON.parse(await readFile(new URL(p, import.meta.url), 'utf8'));
const catalog = await jsonFile('../../contracts/tools.json');
const reference = catalog.find(t => t.name === 'workspace_get_cwd');
const version = (await jsonFile('../../package.json')).version;
const name = 'notion-terminal-files', legacy = '2025-11-25', modern = '2026-07-28';
// Sorted. SPEC-011 R2b: an older client keeps the revision it asked for instead of being pushed to a newer one.
const supported = ['2024-11-05', '2025-03-26', '2025-06-18', legacy, modern];
const clientInfo = { name: 'native-fixture', version: '1' };
let seq = 0;

async function rpc(s, method, params = {}, rev = legacy) {
  const id = ++seq, headers = {}, args = { ...params };
  if (method !== 'initialize') headers['MCP-Protocol-Version'] = rev;
  if (rev !== legacy) {
    headers['Mcp-Method'] = method;
    if (method === 'tools/call') headers['Mcp-Name'] = params.name;
    args._meta = {
      'io.modelcontextprotocol/protocolVersion': rev,
      'io.modelcontextprotocol/clientInfo': clientInfo,
      'io.modelcontextprotocol/clientCapabilities': {},
    };
  }
  const r = await request(s, '/mcp', { headers, body: { jsonrpc:'2.0', id, method, params:args } });
  const frame = JSON.parse(r.data);
  assert.equal(frame.id, id);
  return { status:r.status, ...frame };
}
async function initialize(s) {
  const init = await rpc(s, 'initialize', { protocolVersion:legacy, capabilities:{}, clientInfo });
  assert.equal(init.status, 200);
  assert.equal(init.result.protocolVersion, legacy);
  assert.equal(init.result.serverInfo.name, name);
  assert.equal(init.result.serverInfo.version, version);
  const ack = await request(s,'/mcp', { headers:{'MCP-Protocol-Version':legacy},
    body:{jsonrpc:'2.0', method:'notifications/initialized'} });
  assert.equal(ack.status, 202);
}
function assertWorkspace(call, root) {
  assert.notEqual(call.isError, true);
  assert.equal(call.content.length, 1);
  assert.equal(call.content[0].type, 'text');
  assert.deepEqual(JSON.parse(call.content[0].text), { cwd:root, files_root:root });
}
async function checkCatalog(s, rev) {
  const listing = await rpc(s,'tools/list',{},rev);
  assert.equal(listing.status, 200);
  assert.deepEqual(listing.result.tools,nativeCatalog());
}
async function checkCwd(s, rev) {
  const call = await rpc(s,'tools/call',{name:reference.name, arguments:{}},rev);
  assert.equal(call.status, 200);
  assertWorkspace(call.result, s.root);
}

test('legacy: initialize, exact catalog, real tool call and fragmented desktop shutdown', async t => {
  const s = await start(t);
  await s.wait('tunnel:status');
  assert.ok(s.events().some(e => e.type === 'tunnel:status' && e.provider === 'none' && e.state === 'disabled'));
  const health = await request(s,'/health',{auth:false});
  assert.equal(health.status, 200);
  assert.deepEqual(JSON.parse(health.data),{status:'ok',server:name,version});
  await initialize(s);
  await checkCatalog(s,legacy);
  await checkCwd(s,legacy);
  s.child.stdin.write('not-json\n{"type":"shut');
  s.child.stdin.write('down"}\r\n');
  assert.equal(await within(s.exit,4000,'Shutdown timeout'),0);
  await release(await reserve(s.port)); // The stopped process actually released its listener.
});

test('modern: first request is a tool call, then discovery; EOF ends the process', async t => {
  const s = await start(t);
  await checkCwd(s,modern); // No initialize or prior discover.
  const d = await rpc(s,'server/discover',{},modern);
  assert.equal(d.status, 200);
  assert.deepEqual([...d.result.supportedVersions].sort(),supported);
  await checkCatalog(s,modern);
  const future = '2099-01-01';
  const unsupported = await rpc(s,'tools/list',{},future);
  assert.equal(unsupported.status,400);
  assert.equal(unsupported.error.code,-32022);
  assert.equal(unsupported.error.data.requested,future);
  assert.deepEqual([...unsupported.error.data.supported].sort(),supported);
  s.child.stdin.end();
  assert.equal(await within(s.exit,4000,'EOF timeout'),0);
});

test('locked TS SDK interoperates with the Rust server, not a fallback TS child', async t => {
  const { connect, toolContract } = await import('../conformance/_client.mjs');
  const s = await start(t), client = await connect(s);
  try {
    assert.deepEqual(await toolContract(client), nativeCatalog(true));
    assertWorkspace(await client.callTool({name:reference.name,arguments:{}}),s.root);
  } finally { await client.close(); }
  assert.equal((await request(s,'/health',{auth:false})).status,200);
});

test('Host, Origin and credentials are enforced; disabled tool is neither listed nor callable', async t => {
  const s = await start(t,{env:{DISABLED_TOOLS:NATIVE_TOOLS.join(';')}});
  const body = {jsonrpc:'2.0',id:1,method:'initialize',params:{protocolVersion:legacy,capabilities:{},clientInfo}};
  assert.equal((await request(s,'/mcp',{body,auth:false})).status,401);
  assert.equal((await request(s,'/mcp',{body,headers:{Authorization:'Bearer fixture-wrong-key'}})).status,401);
  assert.equal((await request(s,'/health',{auth:false,headers:{Host:'untrusted.invalid'}})).status,421);
  assert.equal((await request(s,'/mcp',{body,headers:{Host:'untrusted.invalid'}})).status,421);
  assert.equal((await request(s,'/mcp',{body,headers:{Origin:'https://other.invalid'}})).status,403);
  assert.equal((await request(s,'/mcp',{body,auth:false,headers:{'X-API-Key':s.key}})).status,200);
  await initialize(s);
  assert.deepEqual((await rpc(s,'tools/list')).result.tools,[]);
  assert.ok((await rpc(s,'tools/call',{name:reference.name,arguments:{}})).error);
});

test('workspace root is lexically normalized without substituting its physical spelling', async t => {
  const s = await start(t, { aliasRoot: true, dotRoot: true });
  await initialize(s);
  await checkCwd(s,legacy);
});

test('busy port: EADDRINUSE, no ready event and exit code 1', async t => {
  const blocker = await reserve();
  try {
    const port = blocker.address().port, s = await start(t,{port,ready:false});
    assert.equal(await within(s.exit,5000,'Busy-port child timeout'),1);
    assert.ok(s.events().some(e=>e.type==='server:error' && e.code==='EADDRINUSE' && e.port===port));
    assert.ok(!s.events().some(e=>e.type==='server:ready'));
  } finally { await release(blocker); }
});

// FULL_ACCESS is taken since R4c (FR-8); a provider the reference does not know is still refused.
test('invalid config: exit before binding', async t => {
  const s = await start(t,{ready:false,env:{TUNNEL_PROVIDER:'frp'}});
  assert.equal(await within(s.exit,5000,'Invalid-config child timeout'),1);
  assert.ok(s.events().some(e=>e.type==='server:error' && e.code==='INVALID_CONFIG'));
  assert.ok(!s.events().some(e=>e.type==='server:ready'));
});

// First R2 observation: a finite, authenticated native call, not synthetic traffic or client presence.
test('native monitor: counts actual MCP payloads, pauses, and resets on resume', {timeout:25000}, async t => {
  const s = await start(t), frames = () => s.events().filter(e => e.type === 'monitor:snapshot').map(e => e.snapshot);
  const delay = ms => new Promise(resolve => setTimeout(resolve,ms));
  async function next(after, predicate, what) {
    const until = Date.now()+4500;
    do { const found = frames().slice(after).find(predicate); if(found) return found; await delay(20); } while(Date.now()<until);
    assert.fail('Expected a new monitor snapshot: '+what);
  }
  const toggle = enabled => s.child.stdin.write(JSON.stringify({type:'monitor:set',enabled})+'\n');
  const invoke = async (declaredName=clientInfo.name) => {
    const body={jsonrpc:'2.0',id:++seq,method:'tools/call',params:{name:reference.name,arguments:{},_meta:{
      'io.modelcontextprotocol/protocolVersion':modern,'io.modelcontextprotocol/clientInfo':{...clientInfo,name:declaredName},
      'io.modelcontextprotocol/clientCapabilities':{},'test/private':'never-emit-fixture-payload'}}};
    const response=await request(s,'/mcp',{body,headers:{'MCP-Protocol-Version':modern,'Mcp-Method':'tools/call','Mcp-Name':reference.name}});
    assert.equal(response.status,200); assertWorkspace(JSON.parse(response.data).result,s.root);
    return [Buffer.byteLength(JSON.stringify(body)),Buffer.byteLength(response.data)];
  };
  toggle(true);
  assert.equal((await request(s,'/health',{auth:false})).status,200);
  assert.equal((await request(s,'/mcp',{auth:false,body:{jsonrpc:'2.0',id:1,method:'tools/list',params:{}}})).status,401);
  const empty=await next(0,x=>x.totalRequests===0,'health and refused requests do not count');
  assert.equal(empty.totalReceived,0); assert.equal(empty.totalSent,0);
  const mark=frames().length; const [received,sent]=await invoke();
  const report=await next(mark,x=>x.totalRequests===1 && x.totalSent===sent,'one completed real call');
  assert.equal(report.totalReceived,received); assert.equal(report.activeHttp,0); assert.equal(report.activeSse,0);
  assert.equal(report.activeRequests,0); assert.deepEqual(report.recentClients,[]);
  assert.ok(report.sampledAt>=empty.sampledAt); assert.equal(report.lastActivity.operation,reference.name);
  assert.equal(report.lastActivity.transport,'stateless-http'); assert.equal(report.lastActivity.state,'seen');
  const current=frames().slice(mark).filter(x=>x.sampledAt<=report.sampledAt);
  assert.equal(current.reduce((n,x)=>n+x.received,0),received); assert.equal(current.reduce((n,x)=>n+x.sent,0),sent);
  const bytes=current.flatMap(x=>x.operations).filter(x=>x.operation===reference.name);
  assert.equal(bytes.reduce((n,x)=>n+x.received,0),received); assert.equal(bytes.reduce((n,x)=>n+x.sent,0),sent);
  const idle=await next(frames().length,x=>x.received===0 && x.sent===0,'idle interval has zero bytes, not a repeated spike');
  assert.equal(idle.totalRequests,1);
  s.child.stdin.write('{"type":"monitor:set","enabled":"false"}\n');
  await next(frames().length,x=>x.totalRequests===1,'a string is not a control boolean');
  toggle(false); await delay(1200); const paused=frames().length; await invoke(); await delay(1250);
  assert.equal(frames().length,paused,'server stays responsive but paused monitor must be silent');
  toggle(true); const clean=await next(paused,x=>x.totalRequests===0,'resume starts a new observation window');
  assert.equal(clean.totalReceived,0); assert.equal(clean.totalSent,0); assert.equal(clean.lastActivity,null);
  for(const [i,[declared,expected]] of [['Cursor','Cursor'],['ClickUp','ClickUp'],['never-emit-fixture-client',null]].entries()) {
    const idx=frames().length; await invoke(declared);
    const f=await next(idx,x=>x.totalRequests===i+1 && x.totalSent>0 && x.activeHttp===0,'finished call on same loopback peer');
    assert.equal(f.lastActivity.declaredClient,expected,'a label describes only this request, never the identity of the previous caller');
    assert.equal(f.lastActivity.state,'seen'); assert.deepEqual(f.recentClients,[]);
  }
  const emitted=JSON.stringify(frames()), scratchName=s.root.split(/[\\/]/).at(-1);
  for(const value of [s.key,scratchName,'never-emit-fixture-payload','never-emit-fixture-client']) assert.ok(!emitted.includes(value),'private fixture text in monitor frame');
  t.diagnostic('Real local Rust call: '+reference.name+', received '+received+' B, sent '+sent+' B; completed requests do not imply online clients.');
  s.child.stdin.end('{"type":"shutdown"}\n'); assert.equal(await within(s.exit,4500,'native monitor shutdown timeout'),0);
  await release(await reserve(s.port));
});
