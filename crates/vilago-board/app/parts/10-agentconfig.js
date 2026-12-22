'use strict';
// **The Agent Config card's state** (#803): `self.AgentConfig`, which began
// as the Agent Config card's own app. That card and its crate are gone, so
// this is its only copy, and the live one (#1532, E5). It folds the
// agentconfig.* updates and holds no DOM. The Agents tab's editors below
// read it.
self.AgentConfig = (function () {
  function empty() {
    return {
      facts: null, models: {}, asked: {}, applying: {}, results: {}, myPrefs: null, speeds: {}, askedSpeeds: {}, colors: {},
      // The soul (#662): each agent's text as the harness sent it, and the
      // asks and saves this card sent and what they came to.
      souls: {}, askedSoul: {}, answeredSoul: {}, soulSets: {}, soulSaved: {},
    };
  }

  // One update into the state. Updates are handed over in serial order, the
  // card's own among them. Anything that is not v1 of a known kind is left out.
  function fold(state, payload, serial) {
    if (!payload || typeof payload !== 'object' || payload.v !== 1) return state;
    switch (payload.kind) {
      case 'agentconfig.facts':
        if (Array.isArray(payload.agents) && Array.isArray(payload.providers)) {
          state.facts = { ...payload, serial };
          state.pictureSaving = false;
          // The person's icon colours as the harness keeps them (#636).
          state.colors = {};
          if (payload.colors && typeof payload.colors === 'object') {
            for (const [m, c] of Object.entries(payload.colors)) if (hexRgb(c)) state.colors[m.toLowerCase()] = c.toLowerCase();
          }
        }
        break;
      // The soul (#662).
      case 'agentconfig.soul':
        if (typeof payload.agent === 'string' && typeof payload.text === 'string') {
          state.answeredSoul[payload.agent] = serial;
          state.souls[payload.agent] = {
            text: payload.text,
            from: typeof payload.from === 'string' ? payload.from : null,
            sha: typeof payload.sha === 'string' ? payload.sha : null,
            serial,
          };
        }
        break;
      case 'agentconfig.ask_soul':
        if (typeof payload.agent === 'string') state.askedSoul[payload.agent] = serial;
        break;
      case 'agentconfig.soul_set':
        if (typeof payload.agent === 'string' && (typeof payload.text === 'string' || payload.text === null)) {
          state.soulSets[payload.agent] = { text: payload.text, serial };
        }
        break;
      // A save that worked: the text is what this card sent, so it is known
      // without asking, at the sha the harness gives. Back to the default
      // sent no text, so that one is asked for.
      case 'agentconfig.soul_saved':
        if (typeof payload.agent === 'string') {
          state.soulSaved[payload.agent] = { ...payload, serial };
          const set = state.soulSets[payload.agent];
          if (payload.ok === true && set && set.serial < serial) {
            if (typeof set.text === 'string') {
              state.souls[payload.agent] = {
                text: set.text, from: set.text === '' ? 'none' : 'edited',
                sha: typeof payload.sha === 'string' ? payload.sha : null, serial,
              };
            } else {
              delete state.souls[payload.agent];
            }
          }
        }
        break;
      // This card's own colour, until facts that carry it come back (#636).
      case 'agentconfig.color':
        if (typeof payload.model === 'string') {
          const m = payload.model.toLowerCase();
          if (typeof payload.color === 'string' && hexRgb(payload.color)) state.colors[m] = payload.color.toLowerCase();
          else if (payload.color === null) delete state.colors[m];
        }
        break;
      case 'agentconfig.models':
        if (typeof payload.provider === 'string' && Array.isArray(payload.models)) {
          state.models[payload.provider] = { ...payload, serial };
        }
        break;
      case 'agentconfig.ask_speeds':
        if (typeof payload.provider === 'string') state.askedSpeeds[payload.provider] = serial;
        break;
      // Speeds add to what the card knows for that provider (#632): each
      // answer covers only the models it was asked about.
      case 'agentconfig.speeds':
        if (typeof payload.provider === 'string' && payload.speeds && typeof payload.speeds === 'object') {
          const was = state.speeds[payload.provider];
          state.speeds[payload.provider] = {
            by: { ...(was ? was.by : {}), ...payload.speeds },
            error: typeof payload.error === 'string' ? payload.error : null,
            serial,
          };
        }
        break;
      case 'agentconfig.prefs':
        if (payload.pictures_from) state.pictureSaving = true;
        if (payload.prefs && typeof payload.prefs === 'object') state.myPrefs = { ...payload.prefs, serial };
        break;
      case 'agentconfig.ask_models':
        if (typeof payload.provider === 'string') state.asked[payload.provider] = serial;
        break;
      case 'agentconfig.apply':
        if (typeof payload.agent === 'string' && payload.to) {
          state.applying[payload.agent] = { to: payload.to, serial };
        }
        break;
      case 'agentconfig.result':
        if (typeof payload.agent === 'string') state.results[payload.agent] = { ...payload, serial };
        break;
      default:
        break;
    }
    return state;
  }

  // Whether the card is waiting on an apply for `agent`: sent, and no result
  // with a later serial.
  function pending(state, agent) {
    const a = state.applying[agent];
    if (!a) return false;
    const r = state.results[agent];
    return !r || r.serial < a.serial;
  }

  // Whether the card is waiting on a model list for `provider`: asked, and
  // no answer with a later serial.
  function asking(state, provider) {
    const a = state.asked[provider];
    if (a == null) return false;
    const m = state.models[provider];
    return !m || m.serial < a;
  }

  // Whether the card is waiting on speeds for `provider`: asked, and no
  // answer with a later serial.
  function askingSpeeds(state, provider) {
    const a = state.askedSpeeds[provider];
    if (a == null) return false;
    const s = state.speeds[provider];
    return !s || s.serial < a;
  }

  // A model's speed as the harness gave it: `{tps, ttft_ms}`, `null` when
  // OpenRouter reported none, `undefined` when not asked yet.
  function speedOf(state, provider, id) {
    const s = state.speeds[provider];
    if (!s || !Object.prototype.hasOwnProperty.call(s.by, id)) return undefined;
    const v = s.by[id];
    return v && typeof v.tps === 'number' ? v : null;
  }

  function askSpeeds(provider, ids) {
    return { payload: { v: 1, kind: 'agentconfig.ask_speeds', provider, models: ids } };
  }

  // The levels a model offers, never invented: `null` when the provider named
  // none, `[]` when it said the model takes none.
  function effortsOf(state, provider, model) {
    const m = state.models[provider];
    if (!m) return null;
    const hit = m.models.find((x) => x && x.id === model);
    return hit && Array.isArray(hit.efforts) ? hit.efforts.filter((e) => typeof e === 'string') : null;
  }

  function asApply(agent, was, to) {
    return {
      payload: {
        v: 1, kind: 'agentconfig.apply', agent,
        was: { provider: was.provider, model: was.model ?? null, effort: was.effort ?? null },
        to: { provider: to.provider, model: to.model ?? null, effort: to.effort ?? null },
      },
    };
  }

  function askModels(provider) {
    return { payload: { v: 1, kind: 'agentconfig.ask_models', provider } };
  }

  function same(a, b) {
    return a.provider === b.provider && (a.model ?? null) === (b.model ?? null) && (a.effort ?? null) === (b.effort ?? null);
  }

  // ---- The model step's narrowing (#625) ----
  //
  // From the id alone: `maker/slug[:copy]`. The slug's first number that is
  // not a size (27b, a3b, 2.4t) is its version. The words before it are the
  // family (gpt, gemini, deepseek-v, kimi-k), and the words after it, less
  // preview, exp, instruct, it, dates and sizes, are the line (flash, pro,
  // sol-pro). A generation is the version's whole number (GPT-6, Gemini 3),
  // or the year of a date-numbered one (mistral-small-2603 is 26).
  //
  // A copy is one of OpenRouter's variants of the same model. Any other
  // `:suffix` (Ollama's `llama3.1:8b`) is part of the slug.
  const COPIES = ['free', 'batch', 'beta', 'extended', 'thinking', 'online', 'nitro', 'floor', 'exacto'];
  function parseId(id) {
    const slash = id.indexOf('/');
    const maker = slash > 0 ? id.slice(0, slash) : '';
    let slug = id.slice(slash + 1);
    let copy = '';
    const colon = slug.lastIndexOf(':');
    if (colon > 0 && COPIES.includes(slug.slice(colon + 1))) { copy = slug.slice(colon + 1); slug = slug.slice(0, colon); }
    const toks = slug.toLowerCase().split('-');
    const isSize = (t) => /^a?\d+(\.\d+)?[bt]$/.test(t);
    const isNoise = (t) => /^(preview|exp|experimental|instruct|it|latest|\d{4}|\d{6,8})$/.test(t) || isSize(t);
    for (let i = 0; i < toks.length; i++) {
      if (isSize(toks[i])) continue;
      const m = toks[i].match(/^([a-z]*?)(\d+(?:\.\d+)*)([a-z]*)$/);
      if (!m) continue;
      const stem = toks.slice(0, i).filter((t) => !isSize(t));
      if (m[1]) stem.push(m[1]);
      let version = m[2];
      let at = i;
      // mistral-medium-3-5 is 3.5
      if (/^\d$/.test(version) && /^\d$/.test(toks[i + 1] || '')) { version += '.' + toks[i + 1]; at = i + 1; }
      const after = toks.slice(at + 1).filter((t) => !isNoise(t));
      if (m[3]) after.unshift(m[3]);
      const major = /^\d{4}$/.test(version) ? version.slice(0, 2)
        : /^\d{6,8}$/.test(version) ? version.slice(2, 4) : version.split('.')[0];
      return { maker, slug, copy, family: stem.join('-'), line: after.join('-'), version, major };
    }
    return { maker, slug, copy, family: toks.filter((t) => !isNoise(t)).join('-'), line: '', version: '', major: '' };
  }

  // What the narrowing needs of each model, parallel to `models`; `null` for
  // an entry with no id. `gen` is 1 for its family's highest whole number, 2
  // for the next, and so on.
  function annotate(models) {
    const out = models.map((m) => (m && typeof m.id === 'string')
      ? { ...parseId(m.id), released: typeof m.released === 'string' ? m.released : '' }
      : null);
    const majors = new Map();
    for (const a of out) {
      if (!a) continue;
      const f = a.maker + '/' + a.family;
      if (!majors.has(f)) majors.set(f, new Set());
      majors.get(f).add(a.major);
    }
    const order = new Map();
    for (const [f, set] of majors) order.set(f, [...set].sort((x, y) => (Number(y) || 0) - (Number(x) || 0)));
    for (const a of out) if (a) a.gen = order.get(a.maker + '/' + a.family).indexOf(a.major) + 1;
    return out;
  }

  // A model that can be an agent: it takes tool calls and writes text only.
  // A fact nobody gave does not rule a model out.
  function agentReady(m) {
    if (m.tools === false) return false;
    return !Array.isArray(m.output) || (m.output.length === 1 && m.output[0] === 'text');
  }

  function lineOf(a) { return a.maker + '/' + a.family + '·' + a.line + '@' + a.major; }
  function versionNumber(v) { return v.split('.').map(Number); }
  // Whether model `i` is newer than `j` in one line: by release date, then
  // by version, then the one listed first.
  function newer(ann, i, j) {
    const a = ann[i], b = ann[j];
    if (a.released !== b.released) return a.released > b.released;
    const x = versionNumber(a.version), y = versionNumber(b.version);
    for (let k = 0; k < Math.max(x.length, y.length); k++) {
      if ((x[k] || 0) !== (y[k] || 0)) return (x[k] || 0) > (y[k] || 0);
    }
    return i < j;
  }

  // Each step of the narrowing and how many it leaves, and the indexes into
  // `models` that are left. `p` is the person's choices (`prefs`).
  function narrow(models, ann, p, query) {
    let idx = models.map((_, i) => i).filter((i) => ann[i]);
    const steps = [{ key: 'all', n: idx.length }];
    if (p.agent_ready) {
      idx = idx.filter((i) => agentReady(models[i]));
      steps.push({ key: 'agent_ready', n: idx.length });
    }
    if (p.newest_per_line) {
      // A batch copy does not answer in the conversation. Every other copy
      // folds into the model: the plain id where there is one, else the
      // first copy listed.
      idx = idx.filter((i) => ann[i].copy !== 'batch');
      const plain = new Set(idx.filter((i) => !ann[i].copy).map((i) => ann[i].maker + '/' + ann[i].slug));
      const seen = new Set();
      idx = idx.filter((i) => {
        const a = ann[i], k = a.maker + '/' + a.slug;
        if (!a.copy) return true;
        if (plain.has(k) || seen.has(k)) return false;
        seen.add(k);
        return true;
      });
      steps.push({ key: 'one_per_model', n: idx.length });
    }
    if (p.generations) {
      idx = idx.filter((i) => ann[i].gen <= p.generations);
      steps.push({ key: 'generations', n: idx.length });
    }
    if (p.newest_per_line) {
      const top = new Map();
      for (const i of idx) {
        const k = lineOf(ann[i]);
        if (!top.has(k) || newer(ann, i, top.get(k))) top.set(k, i);
      }
      const keep = new Set(top.values());
      idx = idx.filter((i) => keep.has(i));
      steps.push({ key: 'newest_per_line', n: idx.length });
    }
    if (p.makers.length) {
      const chosen = new Set(p.makers);
      idx = idx.filter((i) => chosen.has(ann[i].maker));
      steps.push({ key: 'makers', n: idx.length });
    }
    const words = String(query || '').trim().toLowerCase().split(/\s+/).filter(Boolean);
    if (words.length) {
      idx = idx.filter((i) => {
        const m = models[i];
        const hay = (m.id + ' ' + (m.name || '')).toLowerCase();
        return words.every((w) => hay.includes(w));
      });
      steps.push({ key: 'search', n: idx.length });
    }
    return { steps, idx };
  }

  // The older point releases model `i` stands for: its line and generation,
  // released no later, not a copy.
  function olderOf(models, ann, i) {
    const a = ann[i];
    return models.map((_, j) => j).filter((j) => j !== i && ann[j] && !ann[j].copy && ann[j].slug !== a.slug &&
      lineOf(ann[j]) === lineOf(a) && !newer(ann, j, i));
  }

  // `idx` in the order `sort` asks for: newest first, cheapest first (input
  // and output together, unknown last), or longest window first.
  // `speed(i)` gives model `i`'s speed for the 'fast' sort, fastest first,
  // unknown last.
  function sortIdx(models, ann, idx, sort, speed) {
    // Micro-dollars (#1663), so the order is the same and no fraction has
    // to survive the wire.
    const cost = (m) => (m.price && typeof m.price.input === 'number' && typeof m.price.output === 'number')
      ? m.price.input + m.price.output : Infinity;
    const out = idx.slice();
    const byNew = (i, j) => (ann[i].released < ann[j].released ? 1 : ann[i].released > ann[j].released ? -1 : i - j);
    if (sort === 'cheap') out.sort((i, j) => (cost(models[i]) - cost(models[j])) || byNew(i, j));
    else if (sort === 'context') out.sort((i, j) => ((models[j].context || 0) - (models[i].context || 0)) || byNew(i, j));
    else if (sort === 'fast') {
      const tps = (i) => { const v = speed ? speed(i) : null; return v ? v.tps : -1; };
      out.sort((i, j) => (tps(j) - tps(i)) || byNew(i, j));
    }
    else out.sort(byNew);
    return out;
  }

  // The person's choices on the model step, from what an update holds: any
  // value that is not one the card sends falls back to the default.
  const PREFS = { makers: [], generations: 1, agent_ready: true, newest_per_line: true, sort: 'new' };
  function prefsOf(p) {
    const q = p && typeof p === 'object' ? p : {};
    return {
      makers: Array.isArray(q.makers) ? q.makers.filter((m) => typeof m === 'string' && /^[A-Za-z0-9._~-]{1,64}$/.test(m)).slice(0, 64) : [],
      generations: [0, 1, 2, 3].includes(q.generations) ? q.generations : PREFS.generations,
      agent_ready: typeof q.agent_ready === 'boolean' ? q.agent_ready : PREFS.agent_ready,
      newest_per_line: typeof q.newest_per_line === 'boolean' ? q.newest_per_line : PREFS.newest_per_line,
      sort: ['new', 'cheap', 'context', 'fast'].includes(q.sort) ? q.sort : PREFS.sort,
    };
  }
  function asPrefs(p) { return { payload: { v: 1, kind: 'agentconfig.prefs', prefs: prefsOf(p) } }; }


  // ---- Icon colours (#636; the 14 warm colours, #1868) ----
  //
  // The harness's `badge::Warm`, colour for colour: each a name, a solid and
  // the lighter shade its pattern is drawn in. A test holds this table and
  // the harness's to the brand's `palette.json` (test/fixtures), so a preview
  // is the avatar. Matrices are Bjorn Ottosson's.
  const PALETTE = [['rose', '#c46f87', '#dda7b1'], ['brick', '#a1383e', '#cb8884'], ['terracotta', '#bc5a2d', '#d99c80'],
    ['apricot', '#c38654', '#dbb495'], ['walnut', '#735740', '#a99685'], ['ochre', '#987a00', '#d3ab4e'],
    ['moss', '#527435', '#95a981'], ['sage', '#5aa183', '#8bc7a9'], ['teal', '#006869', '#78a19f'],
    ['lake', '#378197', '#8bb1bb'], ['sky', '#7595be', '#abbdd3'], ['heather', '#826ea5', '#b2a5c4'],
    ['plum', '#7f4a78', '#b28fa9'], ['stone', '#887f74', '#b6afa5']];
  function hexRgb(h) {
    const m = /^#([0-9a-fA-F]{6})$/.exec(String(h));
    if (!m) return null;
    const n = parseInt(m[1], 16);
    return [n >> 16, (n >> 8) & 255, n & 255];
  }
  function oklabOf(c) {
    const lin = (v) => { v /= 255; return v <= 0.04045 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4); };
    const r = lin(c[0]), g = lin(c[1]), b = lin(c[2]);
    const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
    const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
    const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
    return [0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s, 1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
      0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s];
  }
  // **The nearest of the 14 to a colour**, by OKLab distance, as
  // `badge::Warm::nearest`: its `[name, solid, pattern]`.
  function nearest(c) {
    const p = oklabOf(c);
    const d = (x) => { const q = oklabOf(hexRgb(x[1])); return (p[0] - q[0]) ** 2 + (p[1] - q[1]) ** 2 + (p[2] - q[2]) ** 2; };
    return PALETTE.reduce((best, x) => (d(x) < d(best) ? x : best));
  }
  // The pair a picked colour gives, as `badge::chosen_pair`: the nearest of
  // the 14's `{solid, partner}`, or `null` for something that is not
  // `#rrggbb`.
  function chosenPair(hex) {
    const c = hexRgb(hex);
    if (!c) return null;
    const w = nearest(c);
    return { solid: w[1], partner: w[2] };
  }
  // Stone, as the harness draws an agent with no colour.
  const STONE = { solid: '#887f74', partner: '#b6afa5' };
  // The swatches: the 14, by name and solid.
  function swatches() { return PALETTE.map((x) => ({ name: x[0], hex: x[1] })); }
  // The four the tiers are drawn in (`badge::tier_of`).
  const TIERS = ['terracotta', 'ochre', 'sage', 'heather'];
  // The tier colour a pick is drawn as, if it is one: it could be taken for
  // a Claude or OpenAI tier.
  function nearTier(hex) {
    const c = hexRgb(hex);
    if (!c) return null;
    const w = nearest(c)[0];
    return TIERS.includes(w) ? w : null;
  }
  function asColour(model, color) { return { payload: { v: 1, kind: 'agentconfig.color', model, color } }; }

  // What the model step opens with: this card's own last choices, else the
  // ones the facts carry, else the defaults.
  function prefsNow(state) {
    return prefsOf(state.myPrefs || (state.facts && state.facts.prefs) || null);
  }

  // ---- The soul (#662) ----
  const MAX_SOUL = 16000;
  // An agent's soul as the facts sum it up: `{from, sha}`, or `null`.
  function soulSummary(state, agent) {
    const a = state.facts && Array.isArray(state.facts.agents) ? state.facts.agents.find((x) => x && x.agent === agent) : null;
    const s = a && a.soul;
    return s && typeof s === 'object' && typeof s.from === 'string' ? s : null;
  }
  // The soul's text this card holds, `{text, from, sha}`, or `null` when it
  // must ask: none, or one older than facts that show another sha.
  function soulKnown(state, agent) {
    const k = state.souls[agent];
    if (!k) return null;
    const sum = soulSummary(state, agent);
    if (sum && (sum.sha ?? null) !== k.sha && state.facts && k.serial < state.facts.serial) return null;
    return k;
  }
  // Whether an ask for `agent`'s soul is out: sent, and no answer since.
  // By the answers' serials, not the text held, which a save back to the
  // default drops.
  function askingSoul(state, agent) {
    const a = state.askedSoul[agent];
    if (a == null) return false;
    const r = state.answeredSoul[agent];
    return r == null || r < a;
  }
  // Whether a save for `agent` is out: sent, and nothing said since.
  function savingSoul(state, agent) {
    const set = state.soulSets[agent];
    if (!set) return false;
    const r = state.soulSaved[agent];
    return !r || r.serial < set.serial;
  }
  function askSoul(agent) { return { payload: { v: 1, kind: 'agentconfig.ask_soul', agent } }; }
  function asSoulSet(agent, was, text) {
    return { payload: { v: 1, kind: 'agentconfig.soul_set', agent, was: was ?? null, text: text ?? null } };
  }

  return {
    empty, fold, pending, asking, effortsOf, asApply, askModels, same,
    annotate, agentReady, lineOf, narrow, olderOf, sortIdx, prefsOf, prefsNow, asPrefs,
    askingSpeeds, speedOf, askSpeeds,
    hexRgb, chosenPair, swatches, nearTier, asColour, STONE, PALETTE,
    MAX_SOUL, soulSummary, soulKnown, askingSoul, savingSoul, askSoul, asSoulSet,
  };
})();

