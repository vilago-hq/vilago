// The tasks app's tests for a key to paste (#1981, the design's *Tests to
// write*, Board): screen A's field is sealed to the card's own handoff
// before it leaves, no update holds what was typed, and Store it stays off
// below 8 characters and where the handoff doesn't verify.
import { test, assert, AEX, loadCard, facts, yukisSeat, asYuki, BUILT_PAGE } from './harness.mjs';
import { GOLDEN, OTHER_KEY, b64, signedPayloadOf, naclVendor, decided, sets, press, payloads } from './harness.mjs';

const KEY = 'sk-live-0123456789abcdef';

function pasteRow({ by = GOLDEN, expiresAt = 4102444800 } = {}) {
  const box = naclVendor.box.keyPair();
  const p = {
    name: 'SENTRY_DSN', min: 8, handoff: '00112233445566778899aabbccddeeff', identity_pk: 'not-used',
    handoff_pk: b64(box.publicKey), expires_at: expiresAt, handoff_sig: '',
  };
  p.handoff_sig = b64(naclVendor.sign.detached(signedPayloadOf(p), by.secretKey));
  const row = JSON.parse(JSON.stringify(AEX.row));
  row.approval.asked.paste = p;
  return { row, secret: box.secretKey };
}
const card = (row, hash) =>
  loadCard([facts([row], yukisSeat)], { ...asYuki, hash: hash ?? '#approve-' + row.id, page: BUILT_PAGE, crypto: true });
const storeIt = (run) => run.el('list').querySelectorAll('[data-paste-store]')[0];

test('a row asking for a key offers its screen, never Allow', () => {
  const { row } = pasteRow();
  const t = card(row, '').text();
  assert.ok(t.includes('Paste the key') && t.includes('data-go="approve-' + row.id + '"'), t);
  assert.ok(!t.includes('data-approve-row="allow"'), t);
});

test('screen A draws the sealed field, and Store it stays off below 8 characters', () => {
  const { row } = pasteRow();
  const run = card(row);
  const t = run.text();
  assert.ok(t.includes('data-paste-box="1"') && t.includes('type="password"'), t);
  assert.ok(t.includes('Paste SENTRY_DSN') && t.includes('Sealed on this device'), t);
  assert.ok(storeIt(run), t);
  const off = () => run.text().includes('data-paste-store="1" disabled');
  assert.ok(off(), 'off before anything is typed');
  sets(run, '[data-paste-box]', 'short12');
  assert.ok(off(), 'under 8');
  sets(run, '[data-paste-box]', '   1234567   ');
  assert.ok(off(), 'trimmed, as the harness does');
  sets(run, '[data-paste-box]', KEY);
  assert.ok(!off(), 'on: ' + run.text());
});

test('Store it sends the key sealed to the card, and nothing holds it in the clear', () => {
  const { row, secret } = pasteRow();
  const run = card(row);
  sets(run, '[data-paste-box]', KEY);
  press(run, '[data-paste-store]');
  const d = decided(run);
  assert.equal(d.length, 1);
  assert.equal(d[0].allow, true);
  assert.equal(d[0].ref, row.approval.ref);
  const s = d[0].sealed;
  assert.equal(s.kind, 'handoff.submit');
  assert.equal(s.handoff, row.approval.asked.paste.handoff);
  const plain = naclVendor.box.open(
    new Uint8Array(Buffer.from(s.ct, 'base64')), new Uint8Array(Buffer.from(s.nonce, 'base64')),
    new Uint8Array(Buffer.from(s.epk, 'base64')), secret);
  assert.deepEqual(JSON.parse(Buffer.from(plain).toString()), { secret_type: 'paste', secret: KEY });
  assert.ok(!JSON.stringify(payloads(run.sent)).includes(KEY), 'no update holds it');
  assert.ok(!run.text().includes(KEY));
  // Sent once: the screen says it's on its way, with no Store it left.
  assert.ok(!run.text().includes('data-paste-store'), run.text());
  assert.equal(decided(run).length, 1);
});

test("a handoff another key signed, or one run out, can't be used", () => {
  for (const [why, opts] of [['another key', { by: OTHER_KEY }], ['run out', { expiresAt: 1000 }]]) {
    const { row } = pasteRow(opts);
    const run = card(row);
    const t = run.text();
    assert.ok(t.includes('This field can&#39;t be used'), why + ': ' + t);
    assert.ok(!storeIt(run), why);
    assert.ok(t.includes('data-approve="no"'), why);
  }
});
