// A page that does its worst to the editor: a busy loop most of the time, a huge DOM that changes
// every frame, and a flood of bridge calls with a 16 KiB payload each.
const NODES = 200000;
const PAD = 'x'.repeat(16 * 1024);
window.spike = { sent: 0, refused: 0, answered: 0 };

addEventListener('DOMContentLoaded', () => {
  markise.call('hello');
  const root = document.getElementById('root');
  const frag = document.createDocumentFragment();
  for (let i = 0; i < NODES; i++) {
    const s = document.createElement('span');
    s.textContent = `n${i} `;
    frag.append(s);
  }
  root.append(frag);
  const spans = root.children;
  const paint = () => {
    for (let k = 0; k < 2000; k++) {
      const s = spans[(Math.random() * spans.length) | 0];
      s.style.color = `rgb(${k % 255},${(k * 7) % 255},0)`;
    }
    requestAnimationFrame(paint);
  };
  requestAnimationFrame(paint);
  setInterval(() => {
    const t = performance.now();
    while (performance.now() - t < 45) { /* spin */ }
  }, 50);
  setInterval(() => {
    for (let i = 0; i < 50; i++) {
      window.spike.sent++;
      markise.call('flood', { pad: PAD }).then(
        () => window.spike.answered++,
        () => window.spike.refused++,
      );
    }
  }, 10);
});

window.spikeTest = async () => JSON.stringify(window.spike);
