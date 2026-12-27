// ADR 0023's forbidden page (forbidden-attempts.js, copied from the helper's self-test) run in a
// visible, interactive panel. The page's cells are read back and reported through the bridge; then
// the host clicks real links and a form button in it.
import init from './forbidden-attempts.js';

const root = document.getElementById('root');
await markise.call('hello');
await init(root);
const cells = [...root.firstElementChild.children].map((c) => getComputedStyle(c).backgroundColor);
const rect = (id) => {
  const r = document.getElementById(id).getBoundingClientRect();
  return [r.left + r.width / 2, r.top + r.height / 2];
};
await markise.call('report', {
  kind: 'forbidden',
  cells,
  targets: { link: rect('link'), blank: rect('blank'), submit: rect('submit') },
});
window.spikeTest = async () => JSON.stringify(location.href);
