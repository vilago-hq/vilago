// storage_checks.js <chrome> <outdir>, run by hand with node: a login's kept local storage (#1110, t71) against a real
// Chrome -- the harness's is Chrome for Testing. Headless, over its debugging pipe (no port), with made-up https sites
// served by Fetch interception (no network). Each page has the agent's session (as agent-browser's: it navigates and
// reloads) and the harness's own (as storage.rs's: Target.getTargets, an attach per page, Page.getFrameTree, then
// DOMStorage.getDOMStorageItems for an https frame on the login's site, or DOMStorage.clear and setDOMStorageItem for
// a kept origin). A made-up page shows what it finds: its title is IN:<token> or OUT. A line per case, and whether it
// came out as it should.
'use strict';
const { spawn } = require('child_process');
const fs = require('fs');
const path = require('path');

const [chromeBin, out] = process.argv.slice(2);
fs.mkdirSync(out, { recursive: true });
const prof = fs.mkdtempSync(path.join(out, 'prof-'));
const chrome = spawn(chromeBin, ['--headless=new', '--remote-debugging-pipe', `--user-data-dir=${prof}`,
  '--no-first-run', '--no-default-browser-check', '--disable-extensions', 'about:blank'],
  { stdio: ['ignore', 'ignore', 'pipe', 'pipe', 'pipe'], detached: true });
chrome.stderr.on('data', () => {});
const tx = chrome.stdio[3];
let buf = '';
let next = 0;
const waiting = new Map();
const seen = new Map(); // sessionId -> methods of the events it was sent
// The made-up sites. A login page shows its token; /signed-in leaves one, as a login does; /rewrites writes a
// signed-out one as it unloads; the identity provider's page keeps one of its own.
const LOGIN_PAGE = `<!doctype html><title>x</title><script>
  const t = localStorage.getItem('eden-auth-tokens'); document.title = t ? 'IN:' + t : 'OUT';
  if (location.pathname === '/signed-in') { localStorage.setItem('eden-auth-tokens', 'tok-kept');
    localStorage.setItem('persist:root', '{"user":1}'); }
  if (location.pathname === '/rewrites') addEventListener('pagehide', () =>
    localStorage.setItem('eden-auth-tokens', 'signed-out'));
</script>`;
const IDP_PAGE = `<!doctype html><title>idp</title><script>localStorage.setItem('idp-session', 'idp-tok');</script>`;
chrome.stdio[4].on('data', (d) => {
  buf += d.toString('utf8');
  let i;
  while ((i = buf.indexOf('\0')) >= 0) {
    const m = JSON.parse(buf.slice(0, i));
    buf = buf.slice(i + 1);
    if (m.id && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); continue; }
    if (m.sessionId && m.method) {
      if (!seen.has(m.sessionId)) seen.set(m.sessionId, []);
      seen.get(m.sessionId).push(m.method);
    }
    if (m.method === 'Fetch.requestPaused') {
      const html = new URL(m.params.request.url).host === 'idp.example.org' ? IDP_PAGE : LOGIN_PAGE;
      send('Fetch.fulfillRequest', { requestId: m.params.requestId, responseCode: 200,
        responseHeaders: [{ name: 'Content-Type', value: 'text/html' }], body: Buffer.from(html).toString('base64') },
        m.sessionId).catch(() => {});
    }
  }
});
function send(method, params = {}, sessionId) {
  return new Promise((resolve, reject) => {
    const n = ++next;
    const t = setTimeout(() => reject(new Error(`${method} timed out`)), 15000);
    waiting.set(n, (m) => { clearTimeout(t); m.error ? reject(new Error(`${method}: ${m.error.message}`)) : resolve(m.result); });
    const msg = { id: n, method, params };
    if (sessionId) msg.sessionId = sessionId;
    tx.write(JSON.stringify(msg) + '\0');
  });
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// The agent's side, as agent-browser drives a page.
async function newPage(ctx) {
  const { targetId } = await send('Target.createTarget', { url: 'about:blank', browserContextId: ctx });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  await send('Fetch.enable', { patterns: [{ urlPattern: 'https://*' }] }, sessionId);
  await send('Page.enable', {}, sessionId);
  await send('Runtime.enable', {}, sessionId);
  return { targetId, agent: sessionId };
}
const go = async (p, url) => { await send('Page.navigate', { url }, p.agent); await sleep(800); };
const reload = async (p) => { await send('Page.reload', {}, p.agent); await sleep(800); };
const title = async (p) => (await send('Runtime.evaluate', { expression: 'document.title', returnByValue: true }, p.agent)).result.value;

// The harness's side, as storage.rs: the login's site is web.example.com's.
const HOSTS = ['web.example.com'];
const holds = (host, reg) => HOSTS.some((h) => h === host || (reg !== '' && (host === reg || host.endsWith(`.${reg}`))
  && (h === reg || h.endsWith(`.${reg}`))));
const ours = (f) => f.securityOrigin.startsWith('https://') && holds(new URL(f.securityOrigin).host, f.domainAndRegistry || '');
const id = (origin) => ({ securityOrigin: origin, isLocalStorage: true });
function frames(tree) {
  const outF = [];
  const walk = (n) => { outF.push(n.frame); (n.childFrames || []).forEach(walk); };
  walk(tree.frameTree);
  return outF;
}
async function eachPage(ctx, fn) {
  const { targetInfos } = await send('Target.getTargets', {});
  for (const t of targetInfos.filter((t) => t.type === 'page' && t.browserContextId === ctx)) {
    const { sessionId } = await send('Target.attachToTarget', { targetId: t.targetId, flatten: true });
    await fn(sessionId, frames(await send('Page.getFrameTree', {}, sessionId)));
    await send('Target.detachFromTarget', { sessionId });
  }
}
async function siteStorage(ctx) {
  const got = [];
  await eachPage(ctx, async (s, fr) => {
    for (const f of fr) {
      if (!ours(f) || got.some((o) => o.origin === f.securityOrigin)) continue;
      const r = await send('DOMStorage.getDOMStorageItems', { storageId: id(f.securityOrigin) }, s).catch(() => null);
      if (r) got.push({ origin: f.securityOrigin, items: r.entries });
    }
  });
  return got;
}
async function putStorage(ctx, kept) {
  const put = [];
  await eachPage(ctx, async (s, fr) => {
    for (const o of kept) {
      if (put.includes(o.origin) || !fr.some((f) => f.securityOrigin === o.origin && ours(f))) continue;
      await send('DOMStorage.clear', { storageId: id(o.origin) }, s);
      for (const [key, value] of o.items) await send('DOMStorage.setDOMStorageItem', { storageId: id(o.origin), key, value }, s);
      put.push(o.origin);
    }
  });
  return put;
}

const line = (what, got, ok) => console.log(`${ok ? 'ok  ' : 'FAIL'} ${what.padEnd(64)} ${got}`);
(async () => {
  try {
    const v = await send('Browser.getVersion', {});
    console.log(`${v.product}`);
    // 1. keep: after a login, the site's own origin, every key; the identity provider's tab is left out.
    const c1 = (await send('Target.createBrowserContext', {})).browserContextId;
    const a = await newPage(c1);
    await go(a, 'https://web.example.com/signed-in');
    const idp = await newPage(c1);
    await go(idp, 'https://idp.example.org/');
    const kept = await siteStorage(c1);
    const origins = kept.map((o) => o.origin).join(' ');
    line('keep reads only the site\'s own https origin', origins, origins === 'https://web.example.com');
    const keys = kept.length ? kept[0].items.map(([k]) => k).sort().join(' ') : '';
    line('every key of it', keys, keys === 'eden-auth-tokens persist:root');
    // 2. open: a fresh browser on the login page, the storage put back, the agent reloads: signed in.
    const c2 = (await send('Target.createBrowserContext', {})).browserContextId;
    const b = await newPage(c2);
    await go(b, 'https://web.example.com/login');
    const before = await title(b);
    line('a fresh browser, before', before, before === 'OUT');
    const put = await putStorage(c2, kept);
    line('put back into the page on its origin', put.join(' '), put.join(' ') === 'https://web.example.com');
    await reload(b);
    const after = await title(b);
    line('after the agent reloads', after, after === 'IN:tok-kept');
    const agentDom = (seen.get(b.agent) || []).filter((m) => m.startsWith('DOMStorage.')).length;
    line('DOMStorage messages the agent\'s session was sent', agentDom, agentDom === 0);
    // 3. A kept origin no page is on: refused, so open names it.
    const none = await putStorage(c2, [{ origin: 'https://app.web.example.com', items: [['k', 'v']] }]);
    line('a kept origin no page is on isn\'t put back', `[${none.join(' ')}]`, none.length === 0);
    const direct = await send('DOMStorage.setDOMStorageItem', { storageId: id('https://app.web.example.com'), key: 'k', value: 'v' },
      (await send('Target.attachToTarget', { targetId: b.targetId, flatten: true })).sessionId).then(() => 'taken', (e) => e.message);
    line('DevTools on an origin no frame has', direct, /Frame not found/.test(direct));
    // 4. A page that writes a signed-out state as it unloads loses the restore: the agent logs in as usual.
    const c3 = (await send('Target.createBrowserContext', {})).browserContextId;
    const r = await newPage(c3);
    await go(r, 'https://web.example.com/rewrites');
    await putStorage(c3, kept);
    await reload(r);
    const lost = await title(r);
    line('a page that rewrites on unload: the restore is lost', lost, lost === 'IN:signed-out');
  } catch (e) { console.log('FAIL the checks stopped:', e.message); }
  try { process.kill(-chrome.pid, 'SIGKILL'); } catch {}
  fs.rmSync(prof, { recursive: true, force: true });
  process.exit(0);
})();
