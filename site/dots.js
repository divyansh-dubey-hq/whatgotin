// 650,000 dots, one for each file and folder on a laptop. They tell the story in five steps.
// Without this file, or without WebGL, the page is five short texts below each other.
const DOTS = 650_000;
const STEPS = 5;
// Where the five new places are on the map: on a wide screen and on a tall one, as shares of its size.
const PLACES = [
  { text: "C:\\Program Files\\Go", wide: [0.62, 0.2], tall: [0.24, 0.58] },
  { text: "Start menu\\Go Programming…", wide: [0.88, 0.32], tall: [0.72, 0.63] },
  { text: "~\\go", wide: [0.54, 0.66], tall: [0.3, 0.73] },
  { text: "~\\AppData\\Local\\go-build", wide: [0.73, 0.5], tall: [0.3, 0.82] },
  { text: "~\\AppData\\Roaming\\go", wide: [0.78, 0.84], tall: [0.2, 0.94] },
];
const GUESSES = [
  { text: "~\\go ?", place: 2 },
  { text: "C:\\Go ?", wide: [0.8, 0.16], tall: [0.6, 0.5] },
  { text: "Program Files\\Go ?", place: 0 },
  { text: "~\\Projects\\go ?", wide: [0.62, 0.42], tall: [0.46, 0.8] },
  { text: "~\\.cache ?", wide: [0.87, 0.66], tall: [0.5, 0.94] },
];
const MISSED = [
  "Nope. That one’s yours.",
  "Yours too. Good thing you didn’t delete it.",
  "Still yours. It gets easier in a moment.",
];

// `mark` has four numbers for each dot: chance, brightness, which new place it is in, chance.
const VERTEX = `#version 300 es
layout(location = 0) in vec2 point;
layout(location = 1) in vec4 mark;
uniform vec2 screen, center, mouse;
uniform float build, zoom, dim, lit, fall, gone, size, push;
uniform vec4 holes[4];
uniform float found[5];
out vec4 color;
void main() {
  float id = floor(mark.z * 255. + .5);
  float k = clamp(build * 1.7 - mark.x * .7, 0., 1.);
  k = 1. - pow(1. - k, 4.);
  vec2 q = mix(vec2(point.x + (mark.w - .5) * .12, point.y - 1.15 - mark.x * .5), point, k);
  vec2 s = ((q - center) * zoom + .5) * screen;
  float shown = 1.;
  if (id > .5) {
    float f = clamp(fall * 1.9 - (id - 1.) * .18 - mark.x * .1, 0., 1.);
    f = 1. - pow(1. - f, 3.);
    s.y -= (1. - f) * screen.y * 1.1;
    float g = clamp(gone * 2. - (id - 1.) * .2 - mark.x * .35, 0., 1.);
    s.y -= g * g * screen.y * .5;
    s.x += (mark.x - .5) * g * 180.;
    shown = step(.001, f) * (1. - g);
  }
  vec2 away = s - mouse;
  float far = length(away) + .001, near = max(0., 1. - far / 120.);
  s += away / far * near * near * 34. * push;
  float quiet = 1.;
  for (int i = 0; i < 4; i++) {
    vec2 e = abs(s - holes[i].xy) - holes[i].zw;
    float o = length(max(e, 0.)) + min(max(e.x, e.y), 0.);
    quiet *= smoothstep(-6., 54., o);
  }
  vec3 base = mix(vec3(.10, .15, .42), vec3(.66, .78, 1.), mark.y);
  base = mix(base, base * .20, dim);
  bool isNew = id > .5;
  float orange = isNew ? max(lit, found[int(id) - 1]) : 0.;
  color = isNew
    ? vec4(mix(base, vec3(1., .70, .10), orange), shown * mix(quiet, 1., orange))
    : vec4(base, quiet);
  gl_PointSize = max(1., size * (1. + orange * .7));
  gl_Position = vec4(s.x / screen.x * 2. - 1., 1. - s.y / screen.y * 2., isNew ? -.1 : 0., 1.);
  if (color.a < .01) gl_Position = vec4(2., 2., 2., 1.);
}`;
const FRAGMENT = `#version 300 es
precision mediump float;
in vec4 color;
out vec4 pixel;
void main() { pixel = vec4(mix(vec3(.043, .039, .063), color.rgb, color.a), 1.); }`;

const $ = (id) => document.getElementById(id);
const story = $("story");
const stage = $("stage");
const canvas = $("map");
const slip = $("slip");
const flag = $("flag");
const next = $("next");
const says = [...document.querySelectorAll(".say")];
const still = matchMedia("(prefers-reduced-motion: reduce)");
const clamp = (v) => Math.max(0, Math.min(1, v));
const smooth = (v) => clamp(v) ** 2 * (3 - 2 * clamp(v));

const gl = canvas.getContext("webgl2", { alpha: false, antialias: false, powerPreference: "low-power" });
const uniforms = gl && setup();
if (uniforms) start();

function setup() {
  const program = gl.createProgram();
  for (const [kind, source] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, FRAGMENT]]) {
    const shader = gl.createShader(kind);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    gl.attachShader(program, shader);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return null;
  gl.useProgram(program);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  const names = "screen center mouse build zoom dim lit fall gone size push holes found".split(" ");
  return Object.fromEntries(names.map((name) => [name, gl.getUniformLocation(program, name)]));
}

// A map of a disk: folders in folders, and in them a dot for each file.
function makeMap(width, height) {
  let seed = 7;
  const random = () => (seed = (seed * 1664525 + 1013904223) >>> 0) / 4294967296;
  const folders = [];
  const divide = (x, y, w, h, deep) => {
    const long = Math.max(w, h);
    if (deep > 3 && (long < 40 || deep > 13 || (w * h < 9000 && random() < 0.4))) {
      folders.push({ x, y, w, h, id: 0 });
      return;
    }
    const gap = Math.max(1.2, 9 - deep * 1.5);
    const share = 0.26 + random() * 0.48;
    if (w * (0.8 + random() * 0.4) > h) {
      const first = (w - gap) * share;
      divide(x, y, first, h, deep + 1);
      divide(x + first + gap, y, w - gap - first, h, deep + 1);
    } else {
      const first = (h - gap) * share;
      divide(x, y, w, first, deep + 1);
      divide(x, y + first + gap, w, h - gap - first, deep + 1);
    }
  };
  divide(6, 6, width - 12, height - 12, 0);

  // The new places take the folders that are closest to where they should be.
  const tall = width / height < 0.95;
  const best = Math.max(24, Math.min(width, height) * 0.055);
  const places = PLACES.map((place, n) => {
    const [px, py] = tall ? place.tall : place.wide;
    const badness = ({ x, y, w, h }) =>
      Math.hypot(x + w / 2 - px * width, y + h / 2 - py * height) + Math.abs(Math.sqrt(w * h) - best) * 3;
    const free = folders.filter((folder) => !folder.id);
    const folder = free.reduce((a, b) => (badness(b) < badness(a) ? b : a));
    folder.id = n + 1;
    return folder;
  });

  // New files lie over ordinary dots, so no hole gives them away.
  const perPixel = DOTS / folders.reduce((sum, { w, h }) => sum + w * h, 0);
  const inside = ({ w, h }) => Math.round(w * h * perPixel);
  const total = DOTS + places.reduce((sum, place) => sum + inside(place), 0);
  const data = new ArrayBuffer(total * 12);
  const floats = new Float32Array(data);
  const bytes = new Uint8Array(data);
  let n = 0;
  const put = (folder, count, id) => {
    const columns = Math.max(1, Math.round(Math.sqrt((count * folder.w) / folder.h)));
    const rows = Math.max(1, Math.ceil(count / columns));
    const tone = 0.12 + random() ** 2 * 0.75;
    for (let i = 0; i < count; i++, n++) {
      floats[n * 3] = (folder.x + (((i % columns) + 0.5) / columns) * folder.w) / width;
      floats[n * 3 + 1] = (folder.y + ((Math.floor(i / columns) + 0.5) / rows) * folder.h) / height;
      const chance = random();
      const at = n * 12 + 8;
      bytes[at] = random() * 255;
      bytes[at + 1] = 255 * clamp(tone + (chance - 0.5) * 0.35 + (chance > 0.985 ? 0.5 : 0));
      bytes[at + 2] = id;
      bytes[at + 3] = random() * 255;
    }
  };
  folders.forEach((folder, i) => put(folder, i === folders.length - 1 ? DOTS - n : Math.min(DOTS - n, inside(folder)), 0));
  places.forEach((place) => put(place, inside(place), place.id));

  gl.bufferData(gl.ARRAY_BUFFER, data, gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 12, 0);
  gl.enableVertexAttribArray(1);
  gl.vertexAttribPointer(1, 4, gl.UNSIGNED_BYTE, true, 12, 8);
  return { width, height, places, count: total, space: Math.sqrt(1 / perPixel), tall };
}

function start() {
  const add = (parent, name, text) => {
    const element = document.createElement("div");
    element.className = name;
    if (name === "guess") element.append(Object.assign(document.createElement("span"), { textContent: text }));
    else element.textContent = text;
    $(parent).append(element);
    return element;
  };
  const labels = PLACES.map(({ text }) => add("labels", "label", text));
  const slots = PLACES.map(() => add("slots", "slot", ""));
  const guesses = GUESSES.map(({ text }) => add("guesses", "guess", text));
  story.classList.add("live");
  next.hidden = false;

  // Each of these goes from 0 to 1 by itself as soon as its step is there. So one small scroll is enough
  // for each step. `after` says what has to be finished first, and `ms` how long it takes.
  const parts = {
    build: { ms: 1700, on: () => true, after: () => true },
    out: { ms: 2300, on: () => true, after: () => now.build > 0.8 },
    fall: { ms: 1500, on: () => step >= 1, after: () => now.out > 0.9 },
    ring: { ms: 1300, on: () => step === 2, after: () => now.fall === 1 },
    glow: { ms: 1500, on: () => step >= 3, after: () => now.fall === 1 && now.ring < 0.3 },
    roll: { ms: 1500, on: () => step >= 3, after: () => now.glow === 1 },
    gone: { ms: 1500, on: () => step >= 4, after: () => now.roll === 1 },
  };
  const now = Object.fromEntries(Object.keys(parts).map((name) => [name, 0]));
  let step = 0;
  let map = null;
  let holes = null;
  let tries = 0;
  const found = PLACES.map(() => 0);
  let last = 0;
  let frame = 0;
  let flagTimer;
  const mouse = { x: -999, y: -999, toX: -999, toY: -999, over: false, push: 0 };

  const stepLength = () => (story.offsetHeight - stage.offsetHeight) / (STEPS - 0.55);
  const scrolled = () => -story.getBoundingClientRect().top;

  function follow() {
    const to = Math.max(0, Math.min(STEPS - 1, Math.floor(scrolled() / stepLength() + 0.45)));
    if (to === step) return;
    step = to;
    stage.dataset.step = step;
    says.forEach((say, n) => say.classList.toggle("on", n === step));
    nameNext();
    if (step !== 1) flag.style.opacity = 0;
  }

  function nameNext() {
    const count = found.filter(Boolean).length;
    if (step !== 1 || count === found.length) next.textContent = "Next";
    else next.textContent = count ? "Show me the rest" : "I give up";
  }

  next.addEventListener("click", () => {
    if (step === STEPS - 1) document.querySelector("main").scrollIntoView();
    else scrollTo({ top: story.offsetTop + (step + 1) * stepLength() });
  });

  // The game: click where you think the new files are.
  stage.addEventListener("click", (event) => {
    if (step !== 1 || now.fall < 0.95 || event.target.closest("a, button")) return;
    const area = stage.getBoundingClientRect();
    const x = event.clientX - area.left;
    const y = event.clientY - area.top;
    const hit = map.places.findIndex((p) => x > p.x - 14 && x < p.x + p.w + 14 && y > p.y - 14 && y < p.y + p.h + 14);
    flag.textContent = hit < 0 ? MISSED[Math.min(tries++, MISSED.length - 1)] : "Found one!";
    if (hit >= 0) {
      found[hit] = 1;
      nameNext();
      wake();
    }
    const left = Math.max(8, Math.min(x + 14, area.width - flag.offsetWidth - 8));
    flag.style.transform = `translate(${left}px, ${Math.max(8, y - 46)}px)`;
    flag.style.opacity = 1;
    clearTimeout(flagTimer);
    flagTimer = setTimeout(() => (flag.style.opacity = 0), 2200);
  });

  function advance(passed) {
    let busy = false;
    for (const [name, { ms, on, after }] of Object.entries(parts)) {
      const goal = on() ? 1 : 0;
      if (now[name] === goal || (goal && !after())) continue;
      busy = true;
      // Going back is quicker, and so is catching up with someone who is already further.
      const late = name === "build" || name === "out" ? step > 0 : name === "fall" ? step > 1 : name === "roll" && step > 3;
      const change = still.matches ? 1 : (passed / ms) * (goal && !late ? 1 : 2.5);
      now[name] = goal ? Math.min(1, now[name] + change) : Math.max(0, now[name] - change);
    }
    return busy;
  }

  function tick(time) {
    frame = 0;
    const passed = last ? Math.min(50, time - last) : 16;
    last = time;
    const width = stage.clientWidth;
    const height = stage.clientHeight;
    if (!map || Math.abs(map.width - width) > 2 || Math.abs(map.height - height) > 90) map = makeMap(width, height);
    follow();
    let busy = advance(passed);
    // Without movement, one picture has to be enough to get to the end of a step.
    if (still.matches) for (let n = 0; n < 7; n++) advance(passed);

    const pushed = mouse.over && !still.matches ? 1 : 0;
    mouse.x += (mouse.toX - mouse.x) * (1 - Math.exp(-passed / 70));
    mouse.y += (mouse.toY - mouse.y) * (1 - Math.exp(-passed / 70));
    mouse.push += (pushed - mouse.push) * (1 - Math.exp(-passed / 140));
    busy ||= Math.hypot(mouse.toX - mouse.x, mouse.toY - mouse.y) > 0.5 || Math.abs(pushed - mouse.push) > 0.01;

    busy = makeRoom(passed) || busy;
    if (scrolled() < story.offsetHeight) draw(width, height);
    if (busy) wake();
    else last = 0;
  }

  // The dots make room for the words, so that you can read them.
  function makeRoom(passed) {
    const area = stage.getBoundingClientRect();
    const wanted = [[says[step], 6], [next, 4], [$("name"), 2], [$("links"), 2]].map(([element, more]) => {
      const box = element.getBoundingClientRect();
      const moved = element === says[step] ? new DOMMatrix(getComputedStyle(element).transform).f : 0;
      return [
        (box.left + box.right) / 2 - area.left,
        (box.top + box.bottom) / 2 - area.top - moved,
        box.width / 2 + more,
        box.height / 2 + more,
      ];
    }).flat();
    if (!holes || still.matches) holes = wanted;
    const change = 1 - Math.exp(-passed / 90);
    const far = Math.max(...wanted.map((v, i) => Math.abs(v - holes[i])));
    holes = far < 0.5 ? wanted : holes.map((v, i) => v + (wanted[i] - v) * change);
    return far >= 0.5;
  }

  function draw(width, height) {
    const sharp = Math.min(devicePixelRatio || 1, 2);
    const pixels = [Math.round(width * sharp), Math.round(height * sharp)];
    if (canvas.width !== pixels[0] || canvas.height !== pixels[1]) [canvas.width, canvas.height] = pixels;
    const out = smooth(now.out);
    const zoom = Math.exp(Math.log(map.tall ? 11 : 15) * (1 - out));
    const lit = Math.min(1, now.glow * 2);

    gl.viewport(0, 0, ...pixels);
    gl.clearColor(0.043, 0.039, 0.063, 1);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.enable(gl.DEPTH_TEST);
    gl.depthFunc(gl.LEQUAL);
    gl.uniform2f(uniforms.screen, width, height);
    gl.uniform2f(uniforms.center, 0.5 + 0.137 * (1 - out), 0.5 - 0.09 * (1 - out));
    gl.uniform2f(uniforms.mouse, mouse.x, mouse.y);
    gl.uniform4fv(uniforms.holes, holes);
    gl.uniform1fv(uniforms.found, found.map((yes) => (step === 1 ? yes : 0)));
    const values = {
      build: now.build,
      zoom,
      dim: lit * (1 - clamp((now.gone - 0.6) / 0.4)),
      lit: lit * (1 - smooth(now.gone * 0.2)),
      fall: now.fall,
      gone: now.gone,
      size: map.space * sharp * zoom * (zoom > 2 ? 0.72 : 0.8),
      push: mouse.push,
    };
    for (const [name, value] of Object.entries(values)) gl.uniform1f(uniforms[name], value);
    gl.drawArrays(gl.POINTS, 0, map.count);

    slip.style.transform = `translateY(${((1 - smooth(now.roll * 1.6)) * height * 1.15).toFixed(1)}px)`;
    moveLabels(width);
    drawGuesses(width, height);
    const returned = now.gone > 0.9;
    $("program").classList.toggle("out", now.gone > 0.8);
    $("end-first").textContent = returned ? "Completely removed" : "To reverse all of this:";
    $("end-last").textContent = returned ? '"go".' : "whatgotin remove go";
  }

  // First they are next to their place on the map, and then they become the lines of the receipt.
  function moveLabels(width) {
    const area = stage.getBoundingClientRect();
    labels.forEach((label, n) => {
      const place = map.places[n];
      const slot = slots[n].getBoundingClientRect();
      const wide = label.offsetWidth;
      const fits = place.x + place.w + 8 + wide <= width - 8;
      const fromX = Math.max(6, Math.min(place.x + place.w + 8, width - wide - 8));
      const fromY = fits ? place.y + place.h / 2 - 14 : place.y + place.h + 6;
      const way = smooth(now.roll * 1.9 - 0.45 - n * 0.09);
      const x = fromX + (slot.left - area.left - fromX) * way;
      const y = fromY + (slot.top - area.top - fromY) * way;
      label.style.opacity = step === 1 && found[n] ? 1 : clamp(now.glow * 4 - n * 0.4);
      label.style.transform = `translate(${x.toFixed(1)}px, ${y.toFixed(1)}px)`;
      label.classList.toggle("out", now.gone * 2 - n * 0.2 > 0.35);
    });
  }

  function drawGuesses(width, height) {
    guesses.forEach((element, n) => {
      const guess = GUESSES[n];
      const place = map.places[guess.place];
      const [x, y] = place
        ? [place.x + place.w / 2, place.y + place.h / 2]
        : (map.tall ? guess.tall : guess.wide).map((share, i) => share * (i ? height : width));
      const k = smooth(now.ring * 2.2 - n * 0.28);
      element.style.opacity = k;
      element.style.transform = `translate(${x.toFixed(1)}px, ${y.toFixed(1)}px) scale(${(1.8 - 0.8 * k).toFixed(3)})`;
    });
  }

  function wake() {
    if (!frame) frame = requestAnimationFrame(tick);
  }
  addEventListener("scroll", wake, { passive: true });
  addEventListener("resize", wake);
  document.fonts?.ready.then(wake);
  stage.addEventListener("pointermove", (event) => {
    const area = stage.getBoundingClientRect();
    mouse.toX = event.clientX - area.left;
    mouse.toY = event.clientY - area.top;
    if (!mouse.over) [mouse.x, mouse.y] = [mouse.toX, mouse.toY];
    mouse.over = true;
    wake();
  }, { passive: true });
  stage.addEventListener("pointerleave", () => {
    mouse.over = false;
    wake();
  });
  wake();
}
