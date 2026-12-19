// The tasks app's tests for app/parts/44-ponto.js (#1608, #1575 step 5.2).
// The page, its fakes and the wire format's golden examples are in harness.mjs.
import test from 'node:test';
import assert from 'node:assert/strict';
import { EX, signUpdate, asIs, loadCard } from './harness.mjs';
import { facts, asYuki, seat, yukisSeat } from './harness.mjs';
import { BUILT_PAGE, OR_KEY, bundleUpdate, opened } from './harness.mjs';
import { requests, submits, toPaste, typeKey } from './harness.mjs';
import { submitKey, CARD_A, CARD_B, withCard } from './harness.mjs';
import { KEYED_GROUP } from './harness.mjs';
// **A handoff bundle reaches Setup only on the card it was made for**
// (#1025's 10-25 item). The harness posts a bundle to the card that asked,
// signed for that card's own id like every update (#1065), and a seat card
// alone takes one (#1232). So one made for another card -- another person's
// seat card, or none -- is never taken: not sealed to, and not kept as the
// first bundle for the flow's nonce, which would shut out the card's own.
test("a seat card seals only to a bundle signed for it, and a group card takes none (#1025)", () => {
  for (const [why, signedFor] of [['made for another card', CARD_B], ['made for no card', '']]) {
    const run = loadCard([facts([], yukisSeat), EX.facts],
      { ...asYuki, hash: '#setup-openrouter', page: withCard(BUILT_PAGE, CARD_A), crypto: true });
    toPaste(run);
    const nonce = requests(run)[0].nonce;
    const theirs = bundleUpdate(nonce, 'openrouter', { handoff: 'ffeeddccbbaa99887766554433221100' });
    run.arrive(asIs(signUpdate(theirs.update, 5, signedFor)));
    assert.equal(run.ev('BUNDLES.has(' + JSON.stringify(nonce) + ')'), false, why + ': kept for the nonce');
    const ours = bundleUpdate(nonce);
    run.arrive(ours.update);
    typeKey(run, OR_KEY);
    submitKey(run);
    const sub = submits(run);
    assert.equal(sub.length, 1, why);
    assert.equal(sub[0].handoff, ours.update.handoff, why + ': sealed to the other card\'s handoff');
    assert.deepEqual(opened(sub[0], ours.secret), { secret_type: 'provider-key', provider: 'openrouter', secret: OR_KEY });
  }
  const group = loadCard([facts([], yukisSeat), EX.facts], { ...asYuki, page: KEYED_GROUP, crypto: true });
  group.arrive(bundleUpdate('0123456789abcdef').update);
  assert.equal(group.ev('BUNDLES.size'), 0, "a group's card kept a bundle");
  assert.equal(group.ev('HANDOFF_UPDATES.length'), 0, "a group's card took a handoff update");
});
