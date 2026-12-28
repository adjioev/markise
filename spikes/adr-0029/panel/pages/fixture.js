// The fixture plugin: says hello, keeps what the host tells it, and offers the host's driver a few
// test entry points (`spikeTest`), called through the engine's own script call.
window.spike = { events: [] };
markise.on('document.changed', (d) => window.spike.events.push(d));

addEventListener('DOMContentLoaded', async () => {
  const h = await markise.call('hello');
  document.getElementById('status').textContent = `bridge api ${h.api}`;
});

const ms = async (f) => {
  const t = performance.now();
  const r = await f();
  return [performance.now() - t, r];
};
const code = async (f) => {
  try { await f(); return 'ok'; } catch (e) { return e.code || String(e); }
};
const until = async (test, limit) => {
  const end = performance.now() + limit;
  while (performance.now() < end) {
    if (test()) return true;
    await new Promise((r) => setTimeout(r, 5));
  }
  return false;
};

async function roundTrip() {
  const [helloMs] = await ms(() => markise.call('hello'));
  const [getMs, doc] = await ms(() => markise.call('document.get'));
  const [smallMs, small] = await ms(() => markise.call('document.getText', { from: 0, to: 100 }));
  const mid = Math.floor(doc.length / 2);
  const big = { from: mid, to: mid + 1000000, revision: doc.revision };
  const [bigMs, slice] = await ms(() => markise.call('document.getText', big));
  const insert = '{>>spike: a comment<<}';
  const edit = { revision: doc.revision, edits: [{ from: 0, to: 0, insert }] };
  const [applyMs, applied] = await ms(() => markise.call('document.applyEdits', edit));
  const got = await until(() => window.spike.events.some((e) => e.revision === applied.revision), 2000);
  const stale = await code(() => markise.call('document.applyEdits', edit));
  const unknown = await code(() => markise.call('no.such.method'));
  const beyond = await code(() => markise.call('document.getText', { from: 0, to: doc.length + 5 }));
  const after = await markise.call('document.getText', { from: 0, to: insert.length });
  return {
    helloMs, getMs, smallMs, bigMs, applyMs,
    length: doc.length, revision: doc.revision, smallLength: small.text.length,
    bigLength: slice.text.length, appliedRevision: applied.revision,
    eventReceived: got, stale, unknown, beyond, insertedText: after.text === insert,
  };
}

function rects() {
  const out = {};
  for (const id of ['field', 'apply', 'status']) {
    const r = document.getElementById(id).getBoundingClientRect();
    out[id] = [r.left, r.top, r.width, r.height];
  }
  out.viewport = [innerWidth, innerHeight];
  return out;
}

window.spikeTest = async (name) => {
  switch (name) {
    case 'roundtrip': return JSON.stringify(await roundTrip());
    case 'rects': return JSON.stringify(rects());
    case 'value': return JSON.stringify(document.getElementById('field').value);
    case 'active': return JSON.stringify(document.activeElement ? document.activeElement.id || document.activeElement.tagName : null);
    case 'clear': document.getElementById('field').value = ''; return '""';
    case 'events': return JSON.stringify(window.spike.events.length);
    default: return JSON.stringify({ error: `no test ${name}` });
  }
};
