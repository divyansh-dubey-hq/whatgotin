// The conversation plays once, when you get to it. Without this file, all of it is just there.
// Each message appears where it belongs, so the box never changes its size, and it is never empty.
const chat = document.getElementById("chat");
const messages = [...chat.querySelectorAll(".msg")];
const input = chat.querySelector(".write");

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
const MOVE = { duration: 460, easing: "cubic-bezier(0.2, 1.15, 0.35, 1)", fill: "forwards" };

// You: typed below, and then it leaves the input field and becomes a message.
async function type(message, pace) {
  const draft = document.createElement("span");
  draft.className = "draft";
  draft.setAttribute("aria-hidden", "true");
  input.append(draft);
  await sleep(260);
  for (const letter of message.textContent) {
    draft.textContent += letter;
    await sleep(pace);
  }
  await sleep(170);
  const press = [{ transform: "none" }, { transform: "scale(0.8)" }, { transform: "none" }];
  input.animate(press, { duration: 260, pseudoElement: "::after" });
  draft.remove();
}

async function you(message) {
  await type(message, 14);
  const way = input.getBoundingClientRect().top - message.getBoundingClientRect().top;
  message.style.opacity = 1;
  message.animate(
    [
      { transform: `translate(-40px, ${way}px) scale(1.02)`, opacity: 0.3 },
      { transform: "none", opacity: 1 },
    ],
    MOVE,
  );
  await sleep(420);
}

// The AI: three dots, and then its answer grows word by word.
async function ai(message) {
  const words = split(message);
  const wide = message.offsetWidth;
  const high = message.offsetHeight;
  const dots = document.createElement("span");
  dots.className = "dots";
  dots.setAttribute("aria-hidden", "true");
  dots.append(...[1, 2, 3].map(() => document.createElement("i")));
  message.append(dots);

  // What you see of it so far: at first only a small piece with the dots.
  let shown = 58;
  let clip = "";
  const show = (right, ms) => {
    const next = `inset(0 ${right}px ${high - shown}px 0 round 24px 24px 24px 6px)`;
    message.animate([{ clipPath: clip || next }, { clipPath: next }], { duration: ms, easing: "ease-out", fill: "forwards" });
    clip = next;
  };
  show(wide - 92, 1);
  message.style.opacity = 1;
  message.animate([{ transform: "translateY(24px)", opacity: 0 }, { transform: "none", opacity: 1 }], MOVE);
  await sleep(620);

  dots.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 120, fill: "forwards" });
  show(0, 240);
  for (const word of words) {
    const bottom = word.getBoundingClientRect().bottom - message.getBoundingClientRect().top + 17;
    if (bottom > shown + 1) {
      shown = Math.min(high, bottom);
      show(0, 240);
    }
    word.animate(
      [{ opacity: 0, filter: "blur(6px)" }, { opacity: 1, filter: "blur(0)" }],
      { duration: 260, fill: "forwards" },
    );
    await sleep(38);
  }
  dots.remove();
  shown = high;
  show(0, 200);
  await sleep(260);
}

function split(message) {
  const words = [];
  const walker = document.createTreeWalker(message, NodeFilter.SHOW_TEXT);
  const texts = [];
  while (walker.nextNode()) if (walker.currentNode.data.trim()) texts.push(walker.currentNode);
  for (const text of texts) {
    const parts = text.data.split(/(\s+)/).filter(Boolean).map((part) => {
      if (!part.trim()) return part;
      const word = document.createElement("span");
      word.className = "word";
      word.textContent = part;
      words.push(word);
      return word;
    });
    text.replaceWith(...parts);
  }
  return words;
}

// The last one falls onto the others, and they feel it.
async function land(message) {
  await type(message, 38);
  await sleep(200);
  message.style.opacity = 1;
  message.animate(
    [
      { transform: "translateY(-70px) rotate(-7deg) scale(2.1)", opacity: 0 },
      { transform: "rotate(-7deg) scale(2)", opacity: 1, offset: 0.35 },
      { transform: "rotate(-3deg) scale(0.93)", opacity: 1, offset: 0.8 },
      { transform: "rotate(-3deg) scale(1)", opacity: 1 },
    ],
    { duration: 380, easing: "cubic-bezier(0.55, 0, 0.9, 0.5)", fill: "forwards" },
  );
  await sleep(290);
  const ring = [0, 26].map((size) => ({ boxShadow: `0 0 0 ${size}px rgba(95, 208, 255, ${size ? 0 : 0.6})` }));
  message.animate(ring, { duration: 700, easing: "ease-out" });
  const others = messages.slice(0, -1);
  others.forEach((other, n) => {
    const far = others.length - n;
    const turn = (n % 2 ? 1 : -1) * (3.2 / far);
    other.animate(
      [
        { transform: "none" },
        { transform: `translateY(${-22 / far}px) rotate(${turn}deg)`, offset: 0.3 },
        { transform: `translateY(${4 / far}px) rotate(${-turn / 3}deg)`, offset: 0.65 },
        { transform: "none" },
      ],
      { duration: 620, delay: far * 28, easing: "ease-out" },
    );
  });
  await sleep(700);
}

async function play() {
  const [, answer, question, guess, last] = messages;
  await ai(answer);
  await you(question);
  await ai(guess);
  await land(last);
  chat.classList.remove("playing");
}

// If it can't play, everything has to be there anyway.
function showAll() {
  for (const message of messages) {
    for (const animation of message.getAnimations({ subtree: true })) animation.cancel();
    for (const word of message.querySelectorAll(".word")) word.classList.remove("word");
    message.style.opacity = 1;
  }
  chat.querySelector(".draft")?.remove();
  chat.classList.remove("playing");
}

if (!matchMedia("(prefers-reduced-motion: reduce)").matches) {
  chat.classList.add("playing");
  // The first question is already there.
  for (const message of messages.slice(1)) message.style.opacity = 0;
  const watch = new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) return;
    watch.disconnect();
    play().catch(showAll);
  }, { threshold: 0.4 });
  watch.observe(chat);
}
