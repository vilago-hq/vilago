// fill_checks.js <fill.rs> <outdir>, run by hand with node and a Chromium at /usr/bin/chromium: the password fill's guard against a real Chrome (agent-driven logins, LLD
// 2026-10-24; deploy's review). The system Chromium, headless, over its debugging pipe (no port), with made-up https
// sites served by Fetch interception (no network). Each case runs fill.rs's own sequence -- Target.getTargets, an
// attach per page, Page.getFrameTree, the chain of focus (an isolated world per frame, document.activeElement,
// DOM.describeNode into a focused frame), IS_BOX, the site check by domainAndRegistry, then FILL in one
// Runtime.callFunctionOn with the password as its argument, and the frame tree read again -- with IS_BOX's and FILL's
// JS read from fill.rs itself. A line per case: what it came to, and whether the value went only where it should.
'use strict';
const { spawn } = require('child_process');
const fs = require('fs');
const path = require('path');

const [fillRs, out] = process.argv.slice(2);
const src = fs.readFileSync(fillRs, 'utf8');
const js = (name) => {
  const m = new RegExp(`const ${name}: &str = "([\\s\\S]*?)";`).exec(src);
  if (!m) throw new Error(`no ${name} in ${fillRs}`);
  return m[1];
};
const IS_BOX = js('IS_BOX');
const FILL = js('FILL');
const PW = 'pw-checks-0123-do-not-print';
fs.mkdirSync(out, { recursive: true });
const prof = fs.mkdtempSync(path.join(out, 'prof-'));
const chrome = spawn('/usr/bin/chromium', ['--headless=new', '--remote-debugging-pipe', `--user-data-dir=${prof}`,
  '--no-first-run', '--no-default-browser-check', '--disable-extensions', '--site-per-process', '--disable-features=HttpsUpgrades,HttpsFirstBalancedModeAutoEnable', 'about:blank'],
  { stdio: ['ignore', 'ignore', 'pipe', 'pipe', 'pipe'], detached: true });
chrome.stderr.on('data', () => {});
const tx = chrome.stdio[3];
let buf = '';
let next = 0;
const waiting = new Map();
const pages = new Map(); // url -> html
chrome.stdio[4].on('data', (d) => {
  buf += d.toString('utf8');
  let i;
  while ((i = buf.indexOf('\0')) >= 0) {
    const m = JSON.parse(buf.slice(0, i));
    buf = buf.slice(i + 1);
    if (m.id && waiting.has(m.id)) { waiting.get(m.id)(m); waiting.delete(m.id); continue; }
    if (m.method === 'Fetch.requestPaused') {
      const url = m.params.request.url.replace(/#.*$/, '');
      const html = pages.get(url);
      send('Fetch.fulfillRequest', { requestId: m.params.requestId, responseCode: html === undefined ? 404 : 200,
        responseHeaders: [{ name: 'Content-Type', value: 'text/html' }],
        body: Buffer.from(html === undefined ? 'not here' : html).toString('base64') }, m.sessionId).catch(() => {});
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
let done = false;
function finish(rc) {
  if (done) return;
  done = true;
  try { process.kill(-chrome.pid, 'SIGKILL'); } catch (_) { /* gone */ }
  setTimeout(() => { fs.rmSync(prof, { recursive: true, force: true }); process.exit(rc); }, 500);
}
setTimeout(() => { console.log('DEADLINE: 180 s'); finish(124); }, 180000).unref();

// **fill.rs's sequence**, over this Chrome: the origin it went in on, or the refusal's name.
async function fill(hosts) {
  const holds = (host, reg) => hosts.some((h) => h === host ||
    (reg && (host === reg || host.endsWith('.' + reg)) && (h === reg || h.endsWith('.' + reg))));
  const { targetInfos } = await send('Target.getTargets');
  const boxes = [];
  let otherSitesFrame = false;
  const sessions = [];
  try {
    for (const t of targetInfos.filter((t) => t.type === 'page')) {
      const { sessionId: s } = await send('Target.attachToTarget', { targetId: t.targetId, flatten: true });
      sessions.push(s);
      const all = [];
      const walk = (n) => { all.push(n.frame); for (const c of n.childFrames || []) walk(c); };
      walk((await send('Page.getFrameTree', {}, s)).frameTree);
      let frame = all[0];
      for (let depth = 0; depth < 32; depth++) {
        let world;
        try {
          world = await send('Page.createIsolatedWorld', { frameId: frame.id, worldName: 'vilago-fill' }, s);
        } catch (e) { if (depth > 0) { otherSitesFrame = true; break; } throw e; }
        const a = await send('Runtime.evaluate', { expression: 'document.activeElement', contextId: world.executionContextId }, s);
        if (!a.result.objectId) break;
        if (a.result.className === 'HTMLIFrameElement' || a.result.className === 'HTMLFrameElement') {
          const d = await send('DOM.describeNode', { objectId: a.result.objectId }, s);
          const inner = all.find((f) => f.id === d.node.frameId);
          if (!inner) { otherSitesFrame = true; break; }
          frame = inner;
          continue;
        }
        const b = await send('Runtime.callFunctionOn', { functionDeclaration: IS_BOX, objectId: a.result.objectId, returnByValue: true }, s);
        if (b.result.value === true) boxes.push({ s, frame, element: a.result.objectId });
        break;
      }
    }
    if (boxes.length === 0) return otherSitesFrame ? 'OtherSitesFrame' : 'NoBox';
    if (boxes.length > 1) return 'Several';
    const { s, frame, element } = boxes[0];
    if (!frame.securityOrigin.startsWith('https://')) return 'NotHttps ' + frame.securityOrigin;
    if (!holds(new URL(frame.securityOrigin).hostname, frame.domainAndRegistry || '')) return 'OtherSite ' + frame.securityOrigin;
    const r = await send('Runtime.callFunctionOn', { functionDeclaration: FILL, objectId: element,
      arguments: [{ value: PW }, { value: frame.securityOrigin }], returnByValue: true }, s);
    if (r.result.value === 'moved') return 'NoBox (moved)';
    if (r.result.value === 'origin') return 'Changed (origin)';
    if (r.result.value !== 'filled') return 'Browser ' + JSON.stringify(r.result);
    const after = [];
    const walk2 = (n) => { after.push(n.frame); for (const c of n.childFrames || []) walk2(c); };
    walk2((await send('Page.getFrameTree', {}, s)).frameTree);
    const a = after.find((f) => f.id === frame.id);
    if (!a || a.loaderId !== frame.loaderId || a.securityOrigin !== frame.securityOrigin) return 'Changed';
    return 'filled ' + frame.securityOrigin;
  } finally {
    for (const s of sessions) await send('Target.detachFromTarget', { sessionId: s }).catch(() => {});
  }
}

// A page per case, opened in a tab of its own; the tabs of the case before closed.
async function open(url, html, extra = {}) {
  pages.set(url, html);
  for (const [u, h] of Object.entries(extra)) pages.set(u, h);
  const { targetId } = await send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await send('Target.attachToTarget', { targetId, flatten: true });
  await send('Page.enable', {}, sessionId);
  await send('Page.navigate', { url }, sessionId);
  await sleep(1200);
  return { targetId, s: sessionId, ev: async (e) => (await send('Runtime.evaluate', { expression: e, returnByValue: true }, sessionId)).result.value };
}
async function closeAll() {
  const { targetInfos } = await send('Target.getTargets');
  for (const t of targetInfos.filter((t) => t.type === 'page')) await send('Target.closeTarget', { targetId: t.targetId }).catch(() => {});
  await sleep(200);
}
const form = (extra = '') => `<!doctype html><form><input id=u name=u><input id=pw type=password></form>${extra}`;
const focusPw = '<script>document.getElementById("pw").focus()</script>';
const results = [];
async function check(name, want, run) {
  let got;
  try { got = await run(); } catch (e) { got = 'ERROR ' + e.message; }
  const ok = typeof want === 'function' ? want(got) : String(got).startsWith(want);
  results.push(ok);
  console.log(`${ok ? 'PASS' : 'FAIL'} ${name}: ${typeof got === 'string' ? got : JSON.stringify(got)}`);
  await closeAll();
}

(async () => {
  await send('Fetch.enable', { patterns: [{ urlPattern: '*' }] });
  const GC = ['login.example.com'];
  await check('the focused box on the site is filled', 'filled https://login.example.com', async () => {
    const p = await open('https://login.example.com/', form(focusPw));
    const r = await fill(GC);
    const v = await p.ev('[document.getElementById("pw").value === "' + PW + '", document.getElementById("u").value]');
    return r + ' value-there=' + v[0] + ' elsewhere=' + JSON.stringify(v[1]);
  });
  await check('a host under the same registrable domain is the site', 'filled https://auth.example.com', async () => {
    await open('https://auth.example.com/', form(focusPw));
    return fill(GC);
  });
  await check('a text box with focus is refused', 'NoBox', async () => {
    await open('https://login.example.com/', form('<script>document.getElementById("u").focus()</script>'));
    return fill(GC);
  });
  await check('nothing focused is refused', 'NoBox', async () => {
    await open('https://login.example.com/', form());
    return fill(GC);
  });
  await check('two tabs with a focused box are refused', 'Several', async () => {
    await open('https://login.example.com/', form(focusPw));
    await open('https://login.example.com/two', form(focusPw));
    return fill(GC);
  });
  await check("another site's frame is refused", (g) => /^(OtherSitesFrame|OtherSite)/.test(g), async () => {
    await open('https://login.example.com/framed', '<!doctype html><iframe id=f src="https://evil.example.net/f"></iframe>' +
      '<script>setTimeout(() => document.getElementById("f").focus(), 300)</script>',
    { 'https://evil.example.net/f': '<!doctype html><input id=pw type=password autofocus><script>pw.focus()</script>' });
    await sleep(800);
    return fill(GC);
  });
  await check('an http page is refused', 'NotHttps', async () => {
    await open('http://login.example.com/', form(focusPw));
    return fill(GC);
  });
  await check("another site's page is refused", 'OtherSite', async () => {
    await open('https://evil.example.net/', form(focusPw));
    return fill(GC);
  });
  await check('a public suffix shared is no site shared', 'OtherSite', async () => {
    await open('https://evil.github.io/', form(focusPw));
    return fill(['you.github.io']);
  });
  await check('a page moving focus on every event gets the value only in the checked box, or nothing',
    (g) => /value-there=true elsewhere=""/.test(g) || /^NoBox/.test(g), async () => {
      const p = await open('https://login.example.com/fight', form(focusPw +
        '<input id=decoy><script>const d=document.getElementById("decoy"),pw=document.getElementById("pw");' +
        'for (const e of ["input","change","keydown"]) pw.addEventListener(e,()=>d.focus());' +
        'setInterval(()=>{ (document.activeElement===pw?d:pw).focus(); },1)</script>'));
      const r = await fill(GC);
      const v = await p.ev('[document.getElementById("pw").value === "' + PW + '", document.getElementById("decoy").value, document.getElementById("u").value]');
      return r + ' value-there=' + v[0] + ' elsewhere=' + JSON.stringify(v[1] + v[2]);
    });
  await check('a page that navigates as the password goes in is changed', 'Changed', async () => {
    await open('https://login.example.com/nav', form(focusPw +
      '<script>document.getElementById("pw").addEventListener("input",()=>{location.href="/next"})</script>'),
    { 'https://login.example.com/next': '<!doctype html><p>next</p>' });
    return fill(GC);
  });
  await check("a React-style controlled form takes the value", (g) => /^filled .* changed=true$/.test(g), async () => {
    // React's own value tracking (inputValueTracking): an own `value` on the node in the page's world records the
    // last value set through it; an input event whose node.value differs from that is a change.
    const p = await open('https://login.example.com/react', form(focusPw + '<script>' +
      'const pw=document.getElementById("pw"); const desc=Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value");' +
      'let tracked=""; Object.defineProperty(pw,"value",{configurable:true,get(){return desc.get.call(this)},' +
      'set(v){tracked=""+v; desc.set.call(this,v)}}); window.__changed=false;' +
      'pw.addEventListener("input",()=>{ if (desc.get.call(pw)!==tracked){ tracked=desc.get.call(pw); window.__changed=true; } });' +
      '</script>'));
    const r = await fill(GC);
    return r + ' changed=' + (await p.ev('window.__changed'));
  });
  const passed = results.filter(Boolean).length;
  console.log(`${passed}/${results.length} passed`);
  finish(passed === results.length ? 0 : 1);
})().catch((e) => { console.log('ERR', e.message); finish(3); });
