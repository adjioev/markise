// Injected before the page's own scripts (ADR 0029 §4): a frozen `window.markise` with promises and
// listeners. The raw channel is WebKit's script message handler with a reply.
(() => {
  'use strict';
  const handlers = window.webkit && window.webkit.messageHandlers;
  const channel = handlers && handlers.markise;
  if (!channel) return;
  let next = 1;
  const listeners = new Map();

  async function call(method, params) {
    const id = next++;
    const text = await channel.postMessage(JSON.stringify({ id, method, params }));
    const answer = JSON.parse(text);
    if (answer.error) {
      const e = new Error(answer.error.message);
      e.code = answer.error.code;
      throw e;
    }
    return answer.result;
  }

  function on(event, f) {
    if (!listeners.has(event)) listeners.set(event, []);
    listeners.get(event).push(f);
  }

  function deliver(text) {
    const m = JSON.parse(text);
    for (const f of listeners.get(m.event) || []) {
      try { f(m.data); } catch (e) { /* a listener's own business */ }
    }
  }

  Object.defineProperty(window, 'markise', { value: Object.freeze({ call, on }) });
  Object.defineProperty(window, '__markiseEvent', { value: deliver });
})();
