// The agent at work. Most of its commands go by, and an install gets a receipt.
// Without this file, the page shows the finished receipt.

// The receipts are from real installs. `inside` is what a script turns out to run, and `note` is why a command
// goes by.
const JOBS = [
  {
    name: "uv",
    tint: "#ffa3d1",
    commands: [{ text: "uv --version", note: "not an install" }, { text: "irm https://astral.sh/uv/install.ps1 | iex", installs: true }],
    rows: ["~\\.local\\bin\\uv.exe", "~\\.local\\bin\\uvx.exe", "~\\.local\\bin\\uvw.exe", "AppData\\Local\\uv", "PATH: ~\\.local\\bin"],
    said: "That was an install, so there’s a receipt.",
  },
  {
    tint: "#5fd0ff",
    commands: [{ text: "npm install", note: "stays in your project" }, { text: "npm test", note: "not an install" }],
    said: "All of that stays in your project, so there’s no receipt.",
  },
  {
    name: "cowsay",
    tint: "#ffb21a",
    commands: [{ text: "git pull", note: "not an install" }, { text: ".\\setup.ps1", inside: "npm install -g cowsay", installs: true }],
    rows: ["npm\\node_modules\\cowsay", "npm\\cowsay.cmd", "npm\\cowsay.ps1", "and 4 more", "41 packages, 465 files"],
    said: "The script had an install in it. There’s a receipt for that too.",
  },
];
const DOTS = 1900;
const RUNNERS = 190; // The dots that go along with a command.
const CELL = 11;
const DEEP = 4; // How many files wide the gate is.

const $ = (id) => document.getElementById(id);
const scene = $("scene");
const canvas = $("agent-dots");
const out = $("agent-out");
const paper = $("agent-paper");
const said = $("agent-said");
const buttons = [...$("jobs").querySelectorAll("button")];
const rows = [...$("agent-rows").children].map((row) => row.firstElementChild);
const still = matchMedia("(prefers-reduced-motion: reduce)");
const clamp = (v) => Math.max(0, Math.min(1, v));
const smooth = (v) => clamp(v) ** 2 * (3 - 2 * clamp(v));
const mix = (a, b, t) => a + (b - a) * t;
const rgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));

let seed = 5;
const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
const dots = Array.from({ length: DOTS }, (_, i) => ({
  lean: Math.acos(1 - (2 * (i + 0.5)) / DOTS),
  turn: i * 2.399963,
  // Most of them are on the surface, and some float inside.
  deep: random() < 0.84 ? 1 : 0.35 + random() * 0.6,
  part: random(),
  side: random() * 2 - 1,
  pull: 5 + random() * 8,
  size: 1.5 + random() * 1.3,
  runs: i % Math.floor(DOTS / RUNNERS) === 0,
  x: NaN,
  y: NaN,
  light: 0,
}));
const files = Array.from({ length: 700 }, random);

let shape = "ball"; // or "ring" while a command runs, and "check" when the job is done
let swell = 0.05;
let turned = 0;
let time = 0;
let chip = null;
let look = null; // How far the light is that goes over the files.
let note = ""; // What whatgotin does with the command, next to it.
let marks = 0;
let glow = 0;
let tint = rgb(JOBS[0].tint);
let job = JOBS[0];
let mouse = null;
let tasks = [];
let frame = 0;
let last = 0;
let seen = false;

// Everything waits on the scene's own clock, so it stops when nobody sees it.

function during(seconds, each = () => {}) {
  return new Promise((done) => tasks.push({ passed: 0, seconds, each, done }));
}

function advance(passed) {
  for (const task of [...tasks]) {
    task.passed += passed;
    task.each(clamp(task.passed / task.seconds));
    if (task.passed < task.seconds) continue;
    tasks = tasks.filter((other) => other !== task);
    task.done();
  }
}

function fill(next) {
  job = next;
  JOBS.forEach((other, i) => buttons[i].setAttribute("aria-pressed", String(other === job)));
  scene.style.setProperty("--tint", job.tint);
  if (!job.rows) return;
  $("agent-for").textContent = `Receipt for ${job.name}, on Windows`;
  $("agent-tool").textContent = job.name;
  rows.forEach((row, i) => (row.textContent = job.rows[i]));
}

async function perform(next) {
  tasks = [];
  chip = look = null;
  note = "";
  said.textContent = "";
  shape = "ball";
  const wasOut = out.classList.contains("on");
  out.classList.remove("on");
  buttons.forEach((button, i) => button.setAttribute("aria-pressed", String(JOBS[i] === next)));
  await during(wasOut ? 0.5 : 0.05, () => (marks *= 0.9));
  marks = 0;
  fill(next);
  await think(0.9);
  for (const command of job.commands) {
    chip = { ...command, way: 0, open: 0, known: 0 };
    // Each one stops for a moment, so that you can read it.
    await during(1.2, (t) => (chip.way = 1 - (1 - t) ** 3));
    if (command.installs) await record();
    else {
      note = command.note;
      await during(1.4);
      await leave();
    }
    chip = null;
    await think(0.25);
  }
  shape = "check";
  said.textContent = job.said;
  await during(1.5);
  shape = "ball";
}

function think(seconds) {
  return during(seconds, (t) => (swell = 0.05 + 0.2 * Math.sin(Math.PI * t)));
}

// An install: a look before it, then it runs, and a look after it.
async function record() {
  if (chip.inside) {
    await during(0.7);
    await during(0.5, (t) => (chip.open = smooth(t)));
  }
  glow = 1;
  chip.known = !chip.inside;
  note = "an install!";
  await during(1.3);
  note = "looking before it";
  await during(1.2, (t) => (look = t));
  look = null;
  note = "it runs as usual";
  shape = "ring";
  await during(2.2, (t) => (chip.runs = t));
  shape = "ball";
  chip.runs = 0;
  note = "looking after it";
  await during(1.2, (t) => (look = marks = t));
  look = null;
  note = "";
  glow = 1.5;
  // The script closes again, to make room for the receipt.
  if (chip.inside) await during(0.25, (t) => (chip.open = 1 - smooth(t)));
  out.classList.add("on");
  await leave();
}

function leave() {
  note = "";
  return during(1.2, (t) => (chip.way = 1 + t * t));
}

// Where everything is: next to each other on a wide screen, below each other on a small one.
function layout(width, height) {
  const small = height > 600; // As style.css decides it.
  if (small) return { small, narrow: width < 620, x: width / 2, y: 104, r: 78, gate: 262, from: 104, to: height, line: width / 2, length: width, start: 0 };
  const r = Math.min(150, width * 0.13);
  return { small, x: r * 1.22, y: height * 0.46, r, gate: width * 0.56, from: r * 1.22, to: width, line: height * 0.24, length: height - 62, start: 34 };
}

function chipAt(place, way) {
  const along = way < 1 ? mix(place.from, place.gate, way) : mix(place.gate, place.to, way - 1);
  if (place.small) return [place.line, along];
  // It leaves the middle of the agent, and is on the line before it gets to the gate.
  return [along, mix(place.y, place.line, smooth(way * 1.5))];
}

function aim(dot, place) {
  const { x, y, r } = place;
  if (chip && dot.runs && chip.way > 0.02 && chip.way < 0.93) {
    const back = 0.04 + dot.part * 0.34;
    const [toX, toY] = chipAt(place, Math.max(0, chip.way - back));
    const wide = 5 + 22 * dot.part;
    return [toX + (place.small ? dot.side * wide : 0), toY + (place.small ? 0 : dot.side * wide), 1, true];
  }
  if (shape === "check") {
    const t = dot.part * 1.5;
    const [a, b] = t < 0.5 ? [mix(-0.62, -0.16, t * 2), mix(0.02, 0.46, t * 2)] : [mix(-0.16, 0.72, t - 0.5), mix(0.46, -0.5, t - 0.5)];
    const thick = r * 0.13 * dot.side;
    return [x + a * r + thick * 0.7, y + b * r + Math.sin(dot.turn) * r * 0.1, 0.55 + 0.45 * Math.abs(dot.side), true];
  }
  let across, up, near;
  if (shape === "ring") {
    const a = dot.turn + time * 2.6;
    const b = dot.lean * 6 + time * 3.4;
    const tube = r * 0.2 * dot.deep;
    const far = r * 0.94 + Math.cos(b) * tube;
    across = Math.cos(a) * far;
    up = Math.sin(b) * tube * 0.5 + Math.sin(a) * far * 0.42;
    near = Math.sin(a);
    const lean = -0.35;
    [across, up] = [across * Math.cos(lean) - up * Math.sin(lean), across * Math.sin(lean) + up * Math.cos(lean)];
  } else {
    const wave = Math.sin(dot.lean * 4 + time * 2.4) * Math.sin(dot.turn * 2 - time * 1.8) + 0.6 * Math.sin(dot.lean * 7 - time * 3.1);
    const size = r * dot.deep * (0.9 + wave * swell);
    across = Math.sin(dot.lean) * Math.cos(dot.turn + turned) * size;
    up = -Math.cos(dot.lean) * size;
    near = Math.sin(dot.lean) * Math.sin(dot.turn + turned) * dot.deep;
    const lean = 0.32;
    [across, up] = [across * Math.cos(lean) - up * Math.sin(lean), across * Math.sin(lean) + up * Math.cos(lean)];
  }
  const close = 1 + near * 0.14;
  return [x + across * close, y + up * close, (near + 1) / 2, false];
}

function drawAgent(g, place, passed, color) {
  const heaps = new Map();
  for (const dot of dots) {
    const [x, y, light, tinted] = aim(dot, place);
    const share = Number.isNaN(dot.x) || still.matches ? 1 : 1 - Math.exp(-passed * dot.pull);
    dot.x = share === 1 ? x : mix(dot.x, x, share);
    dot.y = share === 1 ? y : mix(dot.y, y, share);
    dot.light = mix(dot.light, light, share);
    let [atX, atY] = [dot.x, dot.y];
    if (mouse) {
      const [awayX, awayY] = [atX - mouse[0], atY - mouse[1]];
      const far = Math.hypot(awayX, awayY) + 0.01;
      const push = Math.max(0, 1 - far / 90) ** 2 * 38;
      atX += (awayX / far) * push;
      atY += (awayY / far) * push;
    }
    const key = Math.round(dot.light * 7) + (tinted || dot.part < 0.16 ? 10 : 0);
    if (!heaps.has(key)) heaps.set(key, []);
    heaps.get(key).push(atX, atY, dot.size * (0.75 + dot.light * 0.65) * (place.small ? 0.7 : 1));
  }
  for (const [key, list] of heaps) {
    g.globalAlpha = 0.16 + ((key % 10) / 7) * 0.84;
    g.fillStyle = key >= 10 ? color : "#dfe9ff";
    for (let i = 0; i < list.length; i += 3) {
      const size = list[i + 2];
      g.fillRect(list[i] - size / 2, list[i + 1] - size / 2, size, size);
    }
  }
  g.globalAlpha = 1;
}

// The gate is made of files. whatgotin goes over them, once before the install and once after it.
function drawGate(g, place, color) {
  const count = Math.floor(place.length / CELL);
  const light = look === null ? -99 : look * (count + 4) - 2;
  for (let n = 0; n < count; n++) {
    for (let side = 0; side < DEEP; side++) {
      const tone = files[(n * DEEP + side) % files.length];
      const near = Math.max(0, 1 - Math.abs(n - light) / 3.5);
      const isNew = tone > 0.9 && n / count < marks;
      g.globalAlpha = isNew ? 1 : Math.min(1, 0.14 + tone * tone * 0.45 + near * 0.75);
      g.fillStyle = isNew ? color : near > 0.3 ? "#ffffff" : "#8d87b8";
      const [along, across] = [place.start + n * CELL, place.gate + (side - DEEP / 2) * CELL];
      if (place.small) g.fillRect(along + 1, across + 1, CELL - 2.5, CELL - 2.5);
      else g.fillRect(across + 1, along + 1, CELL - 2.5, CELL - 2.5);
    }
  }
  g.globalAlpha = 1;
  g.fillStyle = "#ffffff";
  g.textBaseline = "alphabetic";
  g.font = `800 ${place.small ? 15 : 18}px "Martian Mono", Consolas, monospace`;
  g.textAlign = place.small ? "left" : "center";
  if (place.small) g.fillText("whatgotin", 0, place.gate - 34);
  else g.fillText("whatgotin", place.gate, 20);
  if (!place.small || !note) return;
  g.fillStyle = color;
  g.textAlign = "right";
  g.font = `600 ${place.narrow ? 17 : 24}px "Instrument Sans", "Segoe UI", sans-serif`;
  g.fillText(note, place.length, place.gate - 34);
}

function drawPill(g, text, x, y, back, ink, narrow, share = 0) {
  g.font = `600 ${narrow ? 13 : 21}px "Martian Mono", Consolas, monospace`;
  g.textAlign = "center";
  g.textBaseline = "middle";
  const wide = g.measureText(text).width + (narrow ? 20 : 40);
  const high = narrow ? 38 : 52;
  g.fillStyle = back;
  g.beginPath();
  g.roundRect(x - wide / 2, y - high / 2, wide, high, 11);
  g.fill();
  if (share > 0) {
    // How far the command is.
    g.save();
    g.clip();
    g.globalAlpha *= 0.35;
    g.fillStyle = "#ffffff";
    g.fillRect(x - wide / 2, y - high / 2, wide * share, high);
    g.restore();
  }
  g.fillStyle = ink;
  g.fillText(text, x, y + 1);
  return wide;
}

function drawChip(g, place, color) {
  if (!chip) return;
  const { small, narrow } = place;
  const [x, y] = chipAt(place, chip.way);
  const size = mix(0.5, 1, smooth(chip.way * 2.4));
  const known = chip.known;
  g.save();
  g.translate(x, y);
  g.scale(size, size);
  g.globalAlpha = smooth(chip.way * 6) * (1 - smooth((chip.way - 1.45) / 0.45));
  if (chip.open) {
    const down = chip.open * (narrow ? 46 : 64);
    g.strokeStyle = color;
    g.lineWidth = 2;
    g.beginPath();
    g.moveTo(0, 0);
    g.lineTo(0, down);
    g.stroke();
    drawPill(g, chip.inside, 0, down, color, "#0b0a10", narrow, chip.runs);
  }
  const wide = drawPill(g, chip.text, 0, 0, known ? color : "#3a3750", known ? "#0b0a10" : "#ffffff", narrow, chip.open ? 0 : chip.runs);
  if (note && !small && chip.way === 1) {
    g.textAlign = "left";
    g.font = '600 24px "Instrument Sans", "Segoe UI", sans-serif';
    // No dotted line behind the words.
    g.fillStyle = "#0b0a10";
    g.fillRect(wide / 2 + 10, -10, g.measureText(note).width + 20, 20);
    g.fillStyle = color;
    g.fillText(note, wide / 2 + 20, 1);
  }
  g.restore();
}

function draw(passed) {
  const width = scene.clientWidth;
  const height = canvas.clientHeight;
  // The canvas goes to the edge of the page, so the glow isn't cut off.
  const edge = canvas.offsetLeft;
  const sharp = Math.min(devicePixelRatio || 1, 2);
  const all = Math.round(canvas.clientWidth * sharp);
  if (canvas.width !== all || canvas.height !== Math.round(height * sharp)) {
    canvas.width = all;
    canvas.height = Math.round(height * sharp);
  }
  const g = canvas.getContext("2d");
  g.setTransform(sharp, 0, 0, sharp, -edge * sharp, 0);
  g.clearRect(edge, 0, canvas.clientWidth, height);
  if ("fontStretch" in g) g.fontStretch = "condensed";
  const place = layout(width, height);
  const numbers = tint.map(Math.round).join();
  const color = `rgb(${numbers})`;

  const far = Math.min(place.r * 1.75, place.y * 1.12);
  const light = g.createRadialGradient(place.x, place.y, 0, place.x, place.y, far);
  const strong = 0.16 + swell * 0.5 + 0.12 * Math.min(1, glow);
  for (const [at, k] of [[0, 1], [0.35, 0.6], [0.65, 0.2], [1, 0]]) light.addColorStop(at, `rgba(${numbers},${strong * k})`);
  g.fillStyle = light;
  g.fillRect(edge, 0, canvas.clientWidth, height);

  g.strokeStyle = "#ffffff";
  g.globalAlpha = 0.3;
  g.lineWidth = 1.5;
  g.lineCap = "round";
  g.setLineDash([1, 7]);
  g.beginPath();
  for (let way = 0.25; way <= 2; way += 0.05) g.lineTo(...chipAt(place, way));
  g.stroke();
  g.setLineDash([]);
  g.globalAlpha = 1;

  drawGate(g, place, color);
  drawAgent(g, place, passed, color);
  drawChip(g, place, color);
}

function tick(now) {
  frame = 0;
  const passed = last ? Math.min(48, now - last) / 1000 : 0;
  last = now;
  time += passed;
  turned += passed * (0.35 + swell * 5);
  glow = Math.max(0, glow - passed * 1.4);
  const goal = rgb(job.tint);
  const change = still.matches ? 1 : 1 - Math.exp(-passed / 0.3);
  tint = tint.map((v, i) => v + (goal[i] - v) * change);
  advance(passed);
  draw(passed);
  if (seen && !still.matches) wake();
  else last = 0;
}

function wake() {
  if (!frame) frame = requestAnimationFrame(tick);
}

// It goes on by itself, until somebody gives it something to do.
async function goOn() {
  for (let n = 0; ; n = (n + 1) % JOBS.length) {
    await perform(JOBS[n]);
    await during(3.4);
  }
}

buttons.forEach((button, i) => {
  button.addEventListener("click", () => {
    said.setAttribute("role", "status");
    if (!still.matches) return void perform(JOBS[i]);
    fill(JOBS[i]);
    out.classList.toggle("on", Boolean(JOBS[i].rows));
    said.textContent = JOBS[i].said;
    wake();
  });
});
scene.addEventListener("pointermove", (event) => {
  const box = scene.getBoundingClientRect();
  mouse = event.pointerType === "mouse" ? [event.clientX - box.left, event.clientY - box.top] : null;
});
scene.addEventListener("pointerleave", () => (mouse = null));

$("jobs").hidden = false;
if (still.matches) {
  fill(JOBS[0]);
  marks = 1;
  said.textContent = JOBS[0].said;
} else {
  out.classList.remove("on");
  goOn();
}
new IntersectionObserver(([entry]) => {
  seen = entry.isIntersecting;
  if (seen) wake();
}).observe(scene);
addEventListener("resize", wake);
document.fonts?.ready.then(wake);
