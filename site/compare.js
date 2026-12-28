// Twice the same folders. A light goes over both, and marks what is different.
const canvas = document.getElementById("compare");
const still = matchMedia("(prefers-reduced-motion: reduce)");
const ROWS = 10;
const MOST_COLUMNS = 18;
const LAP = 5.2; // seconds
const FOUND = [
  { across: 0.24, row: 2, text: "~/.bun", isNew: true },
  { across: 0.62, row: 7, text: "~/.bashrc  +3 lines", isNew: false },
];

let seed = 11;
const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
const tiles = Array.from({ length: MOST_COLUMNS * ROWS }, random);

let lap = 0;
let last = 0;
let frame = 0;
let seen = false;

function draw() {
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  const sharp = Math.min(devicePixelRatio || 1, 2);
  canvas.width = Math.round(width * sharp);
  canvas.height = Math.round(height * sharp);
  const g = canvas.getContext("2d");
  g.scale(sharp, sharp);

  const space = Math.max(20, width * 0.045);
  const side = (width - space) / 2;
  const columns = width < 700 ? 8 : MOST_COLUMNS;
  const w = side / columns;
  const h = height / ROWS;
  const light = Math.min(1, lap * 1.5) * side * 1.06;
  const moving = lap < 0.66;
  const columnOf = (found) => Math.floor(found.across * columns);

  for (const after of [false, true]) {
    const left = after ? side + space : 0;
    for (let row = 0; row < ROWS; row++) {
      for (let column = 0; column < columns; column++) {
        const found = FOUND.find((f) => columnOf(f) === column && f.row === row);
        const x = left + column * w;
        if (found?.isNew && !after) {
          g.globalAlpha = 1;
          g.strokeStyle = "#5b5675";
          g.lineWidth = 1.5;
          g.strokeRect(x + 2.5, row * h + 2.5, w - 6, h - 6);
          continue;
        }
        const tone = tiles[row * columns + column];
        const away = Math.abs(x + w / 2 - left - light);
        const near = moving ? Math.max(0, 1 - away / (w * 2.2)) : 0;
        const marked = found && after && x - left < light;
        g.globalAlpha = marked ? 1 : Math.min(1, 0.14 + tone * tone * 0.5 + near * 0.55);
        g.fillStyle = marked ? "#5fd0ff" : "#8d87b8";
        g.fillRect(x + 1.5, row * h + 1.5, w - 4, h - 4);
      }
    }
    if (moving) {
      g.globalAlpha = 0.9;
      g.fillStyle = "#ffffff";
      g.fillRect(left + Math.min(light, side), 0, 2, height);
    }
  }

  g.globalAlpha = 1;
  g.font = `600 ${width < 700 ? 12 : 16}px "Martian Mono", Consolas, monospace`;
  g.textBaseline = "middle";
  for (const found of FOUND) {
    const { row, text } = found;
    const column = columnOf(found);
    if (column * w >= light) continue;
    const wide = g.measureText(text).width + 18;
    const x = Math.min(side + space + (column + 1) * w + 4, width - wide);
    const y = row * h + h / 2;
    g.fillStyle = "#5fd0ff";
    g.beginPath();
    g.roundRect(x, y - 15, wide, 30, 7);
    g.fill();
    g.fillStyle = "#0b0a10";
    g.fillText(text, x + 9, y + 1);
  }
}

function tick(now) {
  frame = 0;
  const passed = last ? Math.min(50, now - last) / 1000 : 0;
  last = now;
  lap = still.matches ? 0.97 : (lap + passed / LAP) % 1;
  draw();
  if (seen && !still.matches) wake();
  else last = 0;
}

function wake() {
  if (!frame) frame = requestAnimationFrame(tick);
}

new IntersectionObserver(([entry]) => {
  seen = entry.isIntersecting;
  if (seen) wake();
}).observe(canvas);
addEventListener("resize", wake);
document.fonts?.ready.then(wake);
