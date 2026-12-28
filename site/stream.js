// The first screen: files stream into the command line, and come out on a receipt.
// Without this file, the page shows the finished receipt.

// `rows` is how the receipt reads. `chips` is what flies in for each of its lines.
const TOOLS = [
  {
    name: "bun",
    title: "Bun",
    system: "Linux",
    tint: "#5fd0ff",
    run: 'run "curl -fsSL https://bun.com/install | bash"',
    rows: [
      "~/.bun",
      "~/.bashrc  +3 lines",
      "+ # bun",
      '+ export BUN_INSTALL="$HOME/.bun"',
      '+ export PATH="$BUN_INSTALL/bin:$PATH"',
    ],
    chips: ["~/.bun", "~/.bashrc", "+ # bun", "+ BUN_INSTALL", "+ PATH"],
  },
  {
    name: "go",
    title: "Go",
    system: "Windows",
    tint: "#ffb21a",
    run: "run winget install GoLang.Go",
    rows: [
      "Program Files\\Go",
      "Start menu\\Go Programming Language",
      "PATH: Program Files\\Go\\bin",
      "PATH: ~\\go\\bin",
      "Installed programs: Go",
    ],
  },
  {
    name: "uv",
    title: "uv",
    system: "Windows",
    tint: "#ffa3d1",
    run: 'run "irm https://astral.sh/uv/install.ps1 | iex"',
    rows: [
      "~\\.local\\bin\\uv.exe",
      "~\\.local\\bin\\uvx.exe",
      "~\\.local\\bin\\uvw.exe",
      "AppData\\Local\\uv",
      "PATH: ~\\.local\\bin",
    ],
  },
];
// Where the chips wait after they went through, as shares of the screen. In pairs, left and right.
const WAITING = [[0.115, 0.62], [0.885, 0.6], [0.15, 0.755], [0.855, 0.75], [0.105, 0.89]];
const LINES = 84;
const STEP = 8; // Along each line, there is a known point every 8 pixels.

const $ = (id) => document.getElementById(id);
const hero = $("hero");
const canvas = $("streams");
const intro = $("intro");
const bar = $("bar");
const typed = $("typed");
const press = $("press");
const paper = $("paper");
const stamp = $("stamp");
const rows = [...$("rows").children].map((row) => row.firstElementChild);
const still = matchMedia("(prefers-reduced-motion: reduce)");

const clamp = (v) => Math.max(0, Math.min(1, v));
const smooth = (v) => clamp(v) ** 2 * (3 - 2 * clamp(v));
const rgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
const later = (action, ms) => setTimeout(action, still.matches ? 0 : ms);

let at = 0;
let phase = "";
let chips = [];
let time = 0;
let speed = 1;
let wanted = 1; // The speed that the streams are on their way to. Below 0 they run backwards.
let glow = 0;
let tint = rgb(TOOLS[0].tint);
let net = null;
let last = 0;
let frame = 0;
let seen = true;

let seed = 11;
const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
const lines = Array.from({ length: LINES }, (_, i) => ({
  u: (i + 0.5) / LINES,
  offset: random() * 900,
  length: 26 + random() * 80,
  gap: 260 + random() * 420,
  speed: 90 + random() * 150,
  tinted: random() < 0.42,
  wide: random() < 0.55,
}));

// What the command line and its button say.

function setPhase(next) {
  phase = next;
  const busy = phase !== "done" && phase !== "removed";
  press.setAttribute("aria-disabled", String(busy));
  press.textContent = {
    typing: "Recording",
    running: "Recording",
    done: "Take it back",
    removing: "Taking it back",
    removed: `Show me ${TOOLS[(at + 1) % TOOLS.length].title}`,
  }[phase];
}

function write(text, output = false) {
  typed.classList.toggle("output", output);
  typed.lastElementChild.textContent = text;
}

function type(text, then) {
  let n = still.matches ? text.length - 1 : 0;
  write("");
  const next = () => {
    write(text.slice(0, ++n));
    if (n < text.length) later(next, 24);
    else later(then, 240);
  };
  later(next, 60);
}

// How far the paper is out: first its end, then a line for each file, and its head last.
function feed(share, ms = 0, steps = true) {
  const all = paper.offsetHeight;
  const end = paper.querySelector(".end").offsetHeight + 46;
  const row = rows[0].parentElement.offsetHeight;
  const out = share < 0 ? -20 : share >= 1 ? all : end + Math.round(share * rows.length) * row;
  const ease = steps ? "steps(7, end)" : "cubic-bezier(0.6, 0, 0.8, 0.4)";
  paper.style.transition = ms && !still.matches ? `transform ${ms}ms ${ease}` : "none";
  paper.style.transform = `translateY(${Math.round(out - all)}px)`;
}

function fill(tool) {
  $("for").textContent = `Receipt for ${tool.name}, on ${tool.system}`;
  $("tool").textContent = tool.name;
  rows.forEach((row, i) => {
    row.textContent = tool.rows[i];
    row.className = "";
  });
  stamp.style.opacity = 0;
  hero.style.setProperty("--tint", tool.tint);
}

// One round: the command, the files, the receipt. And then all of it backwards.

function play(next, wait = 100) {
  at = next;
  const tool = TOOLS[at];
  fill(tool);
  feed(-1);
  write("");
  setPhase("typing");
  wanted = 1;
  later(() => type(tool.run, () => {
    setPhase("running");
    wanted = 3.2;
    feed(0, 300);
    // The paper comes out with its end first, so the last line has to arrive first.
    chips = tool.rows.map((_, i) => {
      const row = tool.rows.length - 1 - i;
      const outside = 0.11 - 0.012 * i;
      return { row, i, text: (tool.chips ?? tool.rows)[row], way: -i * 0.42, back: false, line: i % 2 ? 1 - outside : outside };
    });
  }), wait);
}

function arrived(chip) {
  glow = 1;
  rows.forEach((row, i) => row.classList.toggle("new", i === chip.row));
  feed((chip.i + 1) / rows.length, 380);
  if (chip.row === 0) later(finish, 800);
}

function finish() {
  rows.forEach((row) => row.classList.remove("new"));
  wanted = 1;
  setPhase("done");
  $("stream-said").textContent = `The receipt for ${TOOLS[at].name}: ${TOOLS[at].rows.join(", ")}`;
}

function takeBack() {
  const tool = TOOLS[at];
  const count = rows.length;
  setPhase("removing");
  wanted = -3.6;
  type(`remove ${tool.name}`, () => {
    for (const chip of chips) {
      chip.back = true;
      chip.way = 2 + (count - 1 - chip.i) * 0.3;
    }
    rows.forEach((row, i) => later(() => row.classList.add("out"), 200 + i * 200));
    later(slam, 500 + count * 200);
    later(() => {
      chips = [];
      write(`Completely removed "${tool.name}".`, true);
      setPhase("removed");
      $("stream-said").textContent = `Completely removed "${tool.name}".`;
    }, 1100 + count * 200);
  });
}

function slam() {
  glow = 1.6;
  wanted = 1;
  stamp.style.opacity = 1;
  if (still.matches) return;
  const place = "translate(-50%, -50%)";
  stamp.animate(
    [
      { transform: `${place} rotate(-24deg) scale(2.6)`, opacity: 0 },
      { transform: `${place} rotate(-13deg) scale(0.94)`, opacity: 1, offset: 0.7 },
      { transform: `${place} rotate(-13deg)`, opacity: 1 },
    ],
    { duration: 300, easing: "cubic-bezier(0.5, 0, 0.9, 0.6)" },
  );
  const shake = ["0", "3px", "-2px", "0"].map((marginLeft) => ({ marginLeft }));
  paper.animate(shake, { duration: 180, delay: 200 });
}

press.addEventListener("click", () => {
  if (phase === "done") takeBack();
  else if (phase === "removed") {
    // The stamped receipt stays until now, and makes room for the next one.
    setPhase("typing");
    write("");
    feed(-1, 600, false);
    later(() => play((at + 1) % TOOLS.length), 600);
  }
});

// The streams.

function curveIn(u, width, y, half) {
  const from = (u * 1.5 - 0.25) * width;
  const to = width / 2 + (u * 2 - 1) * half * 0.96;
  return [[from, -30], [from, y * 0.62], [to, y * 0.42], [to, y]];
}

function curveOut(u, width, height, foot, half, small) {
  const side = u < 0.5 ? -1 : 1;
  const near = Math.abs(u * 2 - 1);
  const from = width / 2 + side * (small ? half * (0.86 + near * 0.1) : 220 + (half - 235) * near);
  const to = width / 2 + side * width * (0.2 + near * 0.56);
  const deep = height - foot;
  return [[from, foot], [from, foot + deep * 0.42], [to, foot + deep * 0.3], [to, height + 30]];
}

function pointOn(curve, t) {
  const s = 1 - t;
  const shares = [s * s * s, 3 * s * s * t, 3 * s * t * t, t * t * t];
  return [0, 1].map((i) => shares.reduce((sum, share, n) => sum + share * curve[n][i], 0));
}

function measure(curve) {
  const points = [curve[0]];
  let from = curve[0];
  let left = STEP;
  for (let n = 1; n <= 240; n++) {
    const to = pointOn(curve, n / 240);
    let way = Math.hypot(to[0] - from[0], to[1] - from[1]);
    while (way >= left) {
      const part = left / way;
      from = [from[0] + (to[0] - from[0]) * part, from[1] + (to[1] - from[1]) * part];
      points.push(from);
      way -= left;
      left = STEP;
    }
    left -= way;
    from = to;
  }
  return points;
}

// The dotted lines never change, so they are drawn only once.
function weave(width, height, y, foot, half, small) {
  const sharp = Math.min(devicePixelRatio || 1, 2);
  const image = document.createElement("canvas");
  image.width = width * sharp;
  image.height = height * sharp;
  const g = image.getContext("2d");
  g.scale(sharp, sharp);
  g.lineCap = "round";
  g.strokeStyle = "#ffffff";
  g.lineWidth = 1.5;
  g.setLineDash([1, 7]);
  const paths = [];
  for (const line of lines) {
    const into = curveIn(line.u, width, y, half);
    // Quieter behind the words.
    const calm = 0.35 + 0.65 * smooth((Math.abs(into[1][0] - width / 2) / width - 0.14) / 0.22);
    const out = curveOut(line.u, width, height, foot, half, small);
    for (const [curve, light] of [[into, calm], [out, calm * 0.75]]) {
      g.globalAlpha = 0.2 * light;
      g.beginPath();
      g.moveTo(...curve[0]);
      g.bezierCurveTo(...curve[1], ...curve[2], ...curve[3]);
      g.stroke();
      paths.push({ line, light, points: measure(curve) });
    }
  }
  return { width, height, y, foot, image, paths };
}

// All pieces of the same brightness are drawn in one go. That keeps it smooth.
function drawComets(g, color) {
  const heaps = new Map();
  const tail = speed < 0 ? [1, 0.55, 0.3, 0.12] : [0.12, 0.3, 0.55, 1];
  for (const { line, light, points } of net.paths) {
    const total = (points.length - 1) * STEP;
    const lap = line.length + line.gap;
    const spot = (way) => {
      const n = Math.max(0, Math.min(points.length - 1.001, way / STEP));
      const [a, b] = [points[Math.floor(n)], points[Math.floor(n) + 1]];
      return [a[0] + (b[0] - a[0]) * (n % 1), a[1] + (b[1] - a[1]) * (n % 1)];
    };
    const first = (((time * line.speed + line.offset) % lap) + lap) % lap;
    for (let head = first; head < total + line.length; head += lap) {
      for (let part = 0; part < 4; part++) {
        const from = head - line.length * (1 - part / 4);
        const to = from + line.length / 4;
        if (to <= 0 || from >= total) continue;
        const lit = Math.max(1, Math.round(tail[part] * light * (line.tinted ? 12 : 7.5)));
        const key = lit + (line.wide ? 50 : 0) + (line.tinted ? 100 : 0);
        if (!heaps.has(key)) heaps.set(key, []);
        heaps.get(key).push([spot(from), spot(to)]);
      }
    }
  }
  for (const [key, pieces] of heaps) {
    g.beginPath();
    for (const [from, to] of pieces) {
      g.moveTo(...from);
      g.lineTo(...to);
    }
    g.strokeStyle = key >= 100 ? color : "#ffffff";
    g.lineWidth = key % 100 >= 50 ? 3 : 2;
    g.globalAlpha = (key % 50) / 12;
    g.stroke();
  }
  g.globalAlpha = 1;
}

function oval(g, x, y, wide, high, stops) {
  g.save();
  g.translate(x, y);
  g.scale(wide, high);
  const paint = g.createRadialGradient(0, 0, 0, 0, 0, 1);
  for (const [place, color] of stops) paint.addColorStop(place, color);
  g.fillStyle = paint;
  g.fillRect(-1, -1, 2, 2);
  g.restore();
}

function drawChips(g, passed, color, { width, height, y, foot, half, small }) {
  g.textBaseline = "middle";
  g.textAlign = "center";
  if ("fontStretch" in g) g.fontStretch = "condensed";
  g.font = `600 ${small ? 13 : 16}px "Martian Mono", Consolas, monospace`;
  for (const chip of chips) {
    // From 0 to 1 it flies in, and from 1 to 2 it goes to its waiting place.
    const before = chip.way;
    if (chip.back) chip.way -= passed * 1.5;
    else chip.way = Math.min(2, chip.way + passed * (chip.way < 1 ? 0.85 : 1.05));
    if (!chip.back && before < 1 && chip.way >= 1) arrived(chip);
    if (chip.way <= 0) continue;
    const way = Math.min(2, chip.way);
    let x, high, size, light = 1;
    if (way < 1) {
      const t = way * way * (1.6 - 0.6 * way);
      [x, high] = pointOn(curveIn(chip.line, width, y, half), clamp(t));
      size = 1 - 0.35 * smooth((way - 0.7) / 0.3);
      // On a phone there is no room next to the headline, so they only show up below it.
      light = small ? smooth((high - intro.offsetTop - intro.offsetHeight) / 20) : smooth((high - 74) / 70);
    } else {
      if (small) continue;
      const t = 1 - (2 - way) ** 3;
      const [toX, toY] = WAITING[chip.i];
      const from = width / 2 + (toX < 0.5 ? -1 : 1) * (half - 60);
      x = from + (toX * width - from) * t;
      high = foot + (toY * height - foot) * (t * t * 0.4 + t * 0.6);
      size = 0.65 + 0.35 * t;
      if (!chip.back && way >= 2) high += Math.sin(time * 0.9 + chip.i * 1.7) * 5;
    }
    const wide = g.measureText(chip.text).width + 26;
    x = Math.max(wide / 2 + 8, Math.min(width - wide / 2 - 8, x));
    g.save();
    g.translate(x, high);
    g.scale(size, size);
    g.globalAlpha = light;
    g.fillStyle = color;
    g.beginPath();
    g.roundRect(-wide / 2, -18, wide, 36, 9);
    g.fill();
    g.fillStyle = "#0b0a10";
    g.fillText(chip.text, 0, 1);
    g.restore();
  }
}

function draw(passed) {
  const width = canvas.clientWidth;
  const height = canvas.clientHeight;
  const sharp = Math.min(devicePixelRatio || 1, 2);
  if (canvas.width !== Math.round(width * sharp) || canvas.height !== Math.round(height * sharp)) {
    canvas.width = Math.round(width * sharp);
    canvas.height = Math.round(height * sharp);
  }
  const g = canvas.getContext("2d");
  g.setTransform(sharp, 0, 0, sharp, 0, 0);
  g.clearRect(0, 0, width, height);
  g.lineCap = "round";

  const y = bar.offsetTop + 8;
  const foot = bar.offsetTop + bar.offsetHeight - 8;
  const half = bar.offsetWidth / 2;
  const small = width < 900;
  const color = `rgb(${tint.map(Math.round).join()})`;
  if (net?.width !== width || net.height !== height || net.y !== y || net.foot !== foot) {
    net = weave(width, height, y, foot, half, small);
  }
  g.drawImage(net.image, 0, 0, width, height);
  drawComets(g, color);

  // Take the streams away behind the words, and put a light behind the command line.
  const words = intro.offsetHeight * 0.72;
  const middle = intro.offsetTop + intro.offsetHeight * 0.52;
  g.globalCompositeOperation = "destination-out";
  oval(g, width / 2, middle, small ? width * 0.62 : Math.min(width * 0.4, 640), words, [
    [0, "rgba(0,0,0,0.9)"],
    [0.62, "rgba(0,0,0,0.83)"],
    [1, "rgba(0,0,0,0)"],
  ]);
  g.globalCompositeOperation = "destination-over";
  glow = Math.max(0, glow - passed * 1.5);
  const light = 0.17 + 0.2 * Math.min(1.4, glow);
  const fade = [[0, 1], [0.35, 0.62], [0.65, 0.22], [1, 0]];
  oval(g, width / 2, (y + foot) / 2, half * 1.75, small ? 230 : 330,
    fade.map(([place, k]) => [place, color.replace("rgb(", "rgba(").replace(")", `,${(light * k).toFixed(3)})`)]));
  g.globalCompositeOperation = "source-over";
  drawChips(g, passed, color, { width, height, y, foot, half, small });
}

function tick(now) {
  frame = 0;
  const passed = last ? Math.min(48, now - last) / 1000 : 0;
  last = now;
  speed += (wanted - speed) * (1 - Math.exp(-passed / 0.28));
  time += passed * speed;
  const goal = rgb(TOOLS[at].tint);
  const change = still.matches ? 1 : 1 - Math.exp(-passed / 0.35);
  tint = tint.map((v, i) => v + (goal[i] - v) * change);
  draw(passed);
  if (seen && !still.matches) wake();
  else last = 0;
}

function wake() {
  if (!frame) frame = requestAnimationFrame(tick);
}

new IntersectionObserver(([entry]) => {
  seen = entry.isIntersecting;
  if (seen) wake();
}).observe(hero);
addEventListener("resize", () => {
  if (phase === "done") feed(1);
  wake();
});

press.hidden = false;
if (still.matches) {
  feed(1);
  finish();
  press.addEventListener("click", wake);
} else {
  play(0, 900);
}
wake();
