// The Saihai mark, taken from assets/logo/logo.py, and the motion that the drafts share.
// The pivot is 0,0 and y points down. `a` is a blade's angle in degrees, `p` its four
// corners: root, end, end, root.
const wish = (() => { try { return localStorage.getItem("saihai-motion"); } catch { return null; } })();
const calm = matchMedia("(prefers-reduced-motion: reduce)").matches;

const Fan = {
  blades: [
    {"d": "M-28.773 -9.215A480 480 0 0 0 -183.685 -51.804L-158.856 -88.964L-26.48 -13.653A2.5 2.5 0 0 1 -28.773 -9.215Z", "a": 157.5, "len": 185.07, "p": [[-28.77, -9.21], [-183.68, -51.8], [-158.86, -88.96], [-26.48, -13.65]]},
    {"d": "M-22.749 -19.24L-153.125 -120.714L-120.248 -152.533L-19.24 -22.749A2.5 2.5 0 0 1 -22.749 -19.24Z", "a": 135.0, "len": 193.26, "p": [[-22.75, -19.24], [-153.13, -120.71], [-120.25, -152.53], [-19.24, -22.75]]},
    {"d": "M-13.654 -26.482L-97.776 -174.591L-56.036 -198.69L-9.07 -28.381A2.5 2.5 0 0 1 -13.654 -26.482Z", "a": 112.5, "len": 201.82, "p": [[-13.65, -26.48], [-97.78, -174.59], [-56.04, -198.69], [-9.07, -28.38]]},
    {"d": "M-2.481 -29.692L-24.226 -204.682L25.706 -217.189L2.481 -29.693A2.5 2.5 0 0 1 -2.481 -29.692Z", "a": 90.0, "len": 210.75, "p": [[-2.48, -29.69], [-24.23, -204.68], [25.71, -217.19], [2.48, -29.69]]},
    {"d": "M9.071 -28.382L57.832 -205.058L112.82 -201.454L13.655 -26.484A2.5 2.5 0 0 1 9.071 -28.382Z", "a": 67.5, "len": 220.08, "p": [[9.07, -28.38], [57.83, -205.06], [112.82, -201.45], [13.66, -26.48]]},
    {"d": "M19.242 -22.75L136.874 -173.624L190.663 -150.306L22.751 -19.242A2.5 2.5 0 0 1 19.242 -22.75Z", "a": 45.0, "len": 229.82, "p": [[19.24, -22.75], [136.87, -173.62], [190.66, -150.31], [22.75, -19.24]]},
  ],
  grip: "M-34.218 20.748L201.006 -112.569L244.593 -68.982A480 480 0 0 0 46.542 22.617L74.827 50.901A80 80 0 0 1 -34.218 20.748Z",
  gripAngle: 22.5,
  still: calm && wish !== "play",
  install: "curl -fsSL https://raw.githubusercontent.com/tarabakz25/saihai/main/scripts/install.sh | sh",
};

const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
const mix = (a, b, t) => a + (b - a) * t;
/** How far x is from a to b, eased at both ends. */
const ramp = (x, a, b) => {
  const t = clamp((x - a) / (b - a));
  return t * t * (3 - 2 * t);
};
const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];

/** A damped spring. Set `to`, call step(dt), read `x`. */
class Spring {
  constructor(x = 0, stiffness = 120, damping = 11) {
    Object.assign(this, { x, to: x, v: 0, stiffness, damping });
  }
  step(dt) {
    if (Fan.still) return (this.x = this.to);
    for (let left = Math.min(dt, 0.05); left > 0; left -= 1 / 240) {
      const h = Math.min(left, 1 / 240);
      this.v += ((this.to - this.x) * this.stiffness - this.v * this.damping) * h;
      this.x += this.v * h;
    }
    return this.x;
  }
}

/** Calls fn(dt, seconds) on each frame while `el` is on screen. */
function whileSeen(el, fn) {
  let seen = false, last = 0;
  const frame = (now) => {
    if (!seen) return;
    fn(Math.min((now - last) / 1000, 0.05), now / 1000);
    last = now;
    requestAnimationFrame(frame);
  };
  new IntersectionObserver(([e]) => {
    if (e.isIntersecting && !seen) {
      seen = true;
      last = performance.now();
      requestAnimationFrame(frame);
    } else if (!e.isIntersecting) seen = false;
  }, { rootMargin: "15% 0px" }).observe(el);
}

/** 0 when the top of `el` meets the top of the window, 1 when the bottoms meet. */
const through = (el) => {
  const r = el.getBoundingClientRect();
  return clamp(-r.top / Math.max(1, r.height - innerHeight));
};
/** 0 when `el` enters from below, 1 when it has left above. */
const passing = (el) => {
  const r = el.getBoundingClientRect();
  return clamp((innerHeight - r.top) / (innerHeight + r.height));
};

/** The mark as SVG: blades in <g class="blade">, turned by --turn or by turnBlades. */
const fanMarkup = (extra = "") =>
  Fan.blades.map((b, k) => `<g class="blade" data-k="${k}"><path d="${b.d}"/></g>`).join("") +
  `<path class="grip" d="${Fan.grip}"/>${extra}`;

/** Lays out the blades for openness `open(k)`: 0 is shut behind the grip, 1 is the mark. */
const turnBlades = (svg, open) =>
  $$(".blade", svg).forEach((g, k) => {
    const o = open(k);
    g.setAttribute("transform", `rotate(${((1 - o) * (Fan.blades[k].a - Fan.gripAngle)).toFixed(3)})`);
  });

/** Adds class "in" the first time an element comes into view. */
function reveal(selector = ".rise") {
  const io = new IntersectionObserver((es) => es.forEach((e) => {
    if (e.isIntersecting) { e.target.classList.add("in"); io.unobserve(e.target); }
  }), { threshold: 0.15 });
  $$(selector).forEach((el) => io.observe(el));
}

/** Copy buttons: <button data-copy>. The label says what happened. */
function copyButtons(done) {
  $$("[data-copy]").forEach((b) => b.addEventListener("click", async () => {
    const label = $("span", b) ?? b, was = b.dataset.was ??= label.textContent;
    try {
      await navigator.clipboard.writeText(Fan.install);
      label.textContent = "Copied";
      done?.(b);
    } catch { label.textContent = "Select the text to copy it"; }
    setTimeout(() => (label.textContent = was), 1800);
  }));
}
document.documentElement.classList.add("js");
document.documentElement.classList.toggle("still", Fan.still);

// Drafts only: the way back to the list.
if (document.currentScript.dataset.list === undefined) addEventListener("DOMContentLoaded", () => {
  const a = document.createElement("a");
  a.href = "index.html"; a.textContent = "All drafts";
  a.style.cssText = "position:fixed;left:18px;bottom:18px;z-index:99;padding:9px 16px;border-radius:99px;background:#111;color:#fff;font:600 14px system-ui;text-decoration:none;box-shadow:0 0 0 2px #fff";
  document.body.append(a);
});

// Where the system asks for less motion the page stays still, and offers to move.
if (calm) addEventListener("DOMContentLoaded", () => {
  const b = document.createElement("button");
  b.className = "motion";
  b.textContent = Fan.still ? "Play the animations" : "Stop the animations";
  b.style.cssText = "position:fixed;right:18px;bottom:18px;z-index:99;min-height:46px;padding:0 20px;border:0;border-radius:99px;background:#111;color:#fff;font:600 15px system-ui;box-shadow:0 0 0 2px #fff;cursor:pointer";
  b.onclick = () => {
    try { Fan.still ? localStorage.setItem("saihai-motion", "play") : localStorage.removeItem("saihai-motion"); } catch {}
    scrollTo(0, 0);
    location.reload();
  };
  document.body.append(b);
});
