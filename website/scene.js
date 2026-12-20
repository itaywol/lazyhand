import { makeGraph } from "./graph.js";
import { loadRig } from "./mascot.js";

export async function startScene(motion, animation) {
  const hero = document.querySelector("main");
  const scene = hero.querySelector(".scene");
  const canvas = scene.querySelector("canvas");
  const svg = scene.querySelector(".graph");
  const ctx = canvas.getContext("2d");
  const draw = await loadRig(canvas);
  const cursor = { x: 0, y: 0, active: false };
  const offset = { x: 0, y: 0 };
  let width, scale, compact, graph, frame;
  let last = 0;
  let time = 0;

  function resize() {
    const box = scene.getBoundingClientRect();
    compact = box.height > 0;
    scale = compact ? Math.min(box.width / 610, box.height / 355) : Math.min(box.width / 1440, 1.1);
    width = box.width / scale;
    const top = compact ? box.height / 2 : 0;
    const density = Math.min(devicePixelRatio, 2);
    for (const element of [svg, canvas]) {
      element.style.top = `${top - 200 * scale}px`;
      element.style.height = `${(element === svg ? 640 : 400) * scale}px`;
    }
    svg.setAttribute("viewBox", `${-width / 2} -200 ${width} 640`);
    canvas.width = Math.round(box.width * density);
    canvas.height = Math.round(400 * scale * density);
    ctx.setTransform(scale * density, 0, 0, scale * density, canvas.width / 2, canvas.height / 2);
    graph = makeGraph(svg, width, compact);
    render(performance.now());
  }

  function render(now) {
    cancelAnimationFrame(frame);
    const dt = Math.max(0, Math.min(.05, (now - last) / 1000));
    last = now;
    const moving = !motion.matches && !document.hidden;
    if (moving) time += dt;
    const pointer = moving && cursor.active ? cursor : null;
    const easing = 1 - Math.exp(-dt * 12);
    offset.x += ((pointer ? cursor.x * .018 : 0) - offset.x) * easing;
    offset.y += ((pointer ? cursor.y * .024 : 0) - offset.y) * easing;
    const targets = graph(time, offset.x, offset.y);
    ctx.clearRect(-width / 2 - 1, -201, width + 2, 402);
    draw({ time, compact, graph: targets, pointer, easing, pulse: Math.exp((animation.lastStep - now) / 380) });
    if (moving) frame = requestAnimationFrame(render);
  }

  hero.addEventListener("pointermove", event => {
    if (!scale || motion.matches || event.pointerType === "touch") return;
    const box = canvas.getBoundingClientRect();
    cursor.x = (event.clientX - box.left - box.width / 2) / scale;
    cursor.y = (event.clientY - box.top - box.height / 2) / scale;
    cursor.active = true;
  });
  hero.addEventListener("pointerleave", () => { cursor.active = false; });
  const refresh = () => {
    if (graph) render(performance.now());
  };
  document.addEventListener("visibilitychange", refresh);
  motion.addEventListener("change", refresh);
  new ResizeObserver(resize).observe(scene);
}
