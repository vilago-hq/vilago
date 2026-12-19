// **A stand-in for the webxdc.js a chat client serves**, for rendering the
// app in headless chromium (render.sh, docs/designs/2026-10-04-tasks-app.md
// §K). render.sh puts `window.__FIXTURE__ = <fixture>;` in front of this file
// and serves the two as the page's webxdc.js.
//
// - It replays the fixture's `updates` to the listener, each with a serial.
// - It refuses an update without `payload`, as dc-core's StatusUpdateItem
//   does, and logs why on the console.
// - `sendUpdate` returns nothing, as Desktop's does, and hands an accepted
//   update back to the listener, as the chat log does.
// - Once the page has painted, it writes the page's height to
//   `data-render-height` on <html>, which render.sh reads from the dumped DOM
//   to size its screenshot.
(function () {
  const fx = window.__FIXTURE__ || {};
  const replay = fx.updates || [];
  let listener = null;
  let serial = 0;
  const sent = [];
  window.webxdc = {
    selfAddr: fx.selfAddr || "",
    selfName: fx.selfName || "",
    sendUpdate(update) {
      if (!update || typeof update !== "object" || !("payload" in update)) {
        console.error("webxdc stub: dc-core would refuse " + JSON.stringify(update));
        return;
      }
      sent.push(update);
      const u = { payload: update.payload, serial: ++serial, max_serial: serial };
      if (listener) setTimeout(() => listener(u), 0);
      // A fixture's `replies` answer a kind the page sends, as the harness
      // would: `{"agentconfig.apply": <payload>}`.
      // A reply's `request` of "*" is the one the page sent.
      let reply = fx.replies && update.payload && fx.replies[update.payload.kind];
      if (reply && reply.request === "*") reply = { ...reply, request: update.payload.request };
      // A bundle's `nonce` of "*" is the one the page sent (#805).
      if (reply && reply.nonce === "*") reply = { ...reply, nonce: update.payload.nonce };
      if (reply && listener) setTimeout(() => listener({ payload: reply, serial: ++serial, max_serial: serial }), 100);
    },
    // **sendToChat** (#967): the host asks which chat and leaves the text
    // there as a draft. MEASURED on Android and desktop, it resolves at once.
    sendToChat(message) {
      console.log("webxdc stub: sendToChat " + JSON.stringify(message));
      return Promise.resolve();
    },
    setUpdateListener(cb, from) {
      listener = cb;
      for (const payload of replay) {
        serial += 1;
        if (serial > (from || 0)) cb({ payload, serial, max_serial: replay.length });
      }
      return Promise.resolve();
    },
  };
  window.__SENT__ = sent;
  // The bottom of the lowest element the page drew, plus the body's padding:
  // not the document's scroll height, which is at least the window's and
  // once came out at twice the page's.
  // **Taps after the page draws** (#803): a fixture's `taps` reach the
  // screens behind a flow's first, each `{tap: "<selector>"}` or
  // `{set: "<selector>", value: "<value>"}` (a field or a select, then its
  // input or change handler), one every 200 ms.
  const taps = Array.isArray(fx.taps) ? fx.taps : [];
  taps.forEach((t, i) => setTimeout(() => {
    const el = document.querySelector(t.tap || t.set);
    if (!el) { console.error("webxdc stub: nothing matches " + (t.tap || t.set)); return; }
    if (t.tap) { el.click(); return; }
    el.value = t.value;
    if (typeof el.oninput === "function") el.oninput();
    if (typeof el.onchange === "function") el.onchange();
  }, 400 + i * 200));
  setTimeout(() => {
    const bottoms = Array.from(document.body.children).map((e) => e.getBoundingClientRect().bottom);
    const h = Math.ceil(Math.max(0, ...bottoms) + 16);
    document.documentElement.dataset.renderHeight = String(h);
  }, 2000 + taps.length * 200);
})();
