const { sin, cos, atan2, hypot, min, max, PI } = Math;
const clamp = (n, low, high) => min(high, max(low, n));
const mix = (a, b, f) => a + (b - a) * f;
const point = (x, y) => ({ x, y });

export async function loadRig(canvas) {
  const ctx = canvas.getContext("2d");
  const sprites = {};
  const parts = [
    "body", "shut", "blink", "pupil", "backpack", "tube", "hinge",
    "keyboard", "mouse", "reach", "pinch", "pen", "wrench", "bolt", "scribble",
  ];
  await Promise.all(parts.map(async name => {
    const img = new Image();
    img.src = `sprites/${name}.png`;
    await img.decode();
    sprites[name] = img;
  }));

  function stamp(name, x, y, width, angle = 0) {
    const img = sprites[name];
    const height = width * img.height / img.width;
    ctx.save();
    ctx.translate(x, y);
    ctx.rotate(angle);
    ctx.drawImage(img, -width / 2, -height / 2, width, height);
    ctx.restore();
  }

  function tube(a, b, width) {
    const length = hypot(b.x - a.x, b.y - a.y);
    ctx.save();
    ctx.translate(a.x, a.y);
    ctx.rotate(atan2(a.x - b.x, b.y - a.y));
    // Telescope the barrel between fixed joint centers, repeating long sections.
    const sections = Math.ceil(length / 96);
    for (let i = 0; i < sections; i++) {
      ctx.drawImage(sprites.tube, -width / 2, length * i / sections - 4, width, length / sections + 8);
    }
    ctx.restore();
  }

  function limb(socket, wrist, direction, fixedElbow) {
    const dx = wrist.x - socket.x;
    const dy = wrist.y - socket.y;
    const distance = max(hypot(dx, dy), 1);
    const half = distance / 2;
    const radius = max(52, half + 3);
    const bend = direction * Math.sqrt(radius ** 2 - half ** 2) / distance;
    const elbow = fixedElbow ?? point(socket.x + dx / 2 - dy * bend, socket.y + dy / 2 + dx * bend);
    tube(socket, elbow, 22);
    tube(elbow, wrist, 21);
    stamp("hinge", socket.x, socket.y, 28);
    stamp("hinge", elbow.x, elbow.y, 25, atan2(dy, dx));
    stamp("hinge", wrist.x, wrist.y, 19);
  }

  // Wrist pivot in source pixels; clip off each hand's baked-in tube.
  const cuffs = {
    keyboard: [100, 151, 1.26], mouse: [63, 144, 2],
    wrench: [124, 88, -.43], pen: [147, 90, -.4],
    reach: [115, 97, .45], pinch: [24, 102, 2.4],
  };
  function hand(name, wrist, scale, angle = 0, mirror = false) {
    const [x, y, axis] = cuffs[name];
    ctx.save();
    ctx.translate(wrist.x, wrist.y);
    ctx.rotate(angle);
    ctx.scale(mirror ? -scale : scale, scale);
    if (name !== "pinch") {
      ctx.rotate(axis);
      ctx.beginPath();
      ctx.rect(-300, -300, 309, 600);
      ctx.clip();
      ctx.rotate(-axis);
    }
    ctx.drawImage(sprites[name], -x, -y);
    ctx.restore();
  }

  function face(x, y, time, pointer) {
    const blinking = time % 5.6 > 5.44 || time % 13.4 > 13.26;
    ctx.save();
    ctx.translate(x - 143, y - 151);
    stamp(blinking ? "shut" : "body", 128.5, 157.5, 257);
    if (blinking) {
      stamp("blink", 143, 114, 98);
    } else {
      for (const eye of [114, 172]) {
        const dx = pointer ? pointer.x - x + 143 - eye : 230;
        const dy = pointer ? pointer.y - y + 40 : 100 + 40 * sin(time);
        const distance = max(60, hypot(dx, dy));
        stamp("pupil", eye + dx / distance * 5.2, 109 + dy / distance * 8, 21);
      }
    }
    ctx.restore();
  }

  function wrench(socket, x, target, time) {
    const center = x - 145;
    const delta = target.x - center;
    const lock = engagement(delta);
    const angle = -.1 + lock * (.13 + .24 * sin(time * 8));
    const size = .53;
    const tipX = mix(center + 4 * sin(time), target.x, lock);
    const tipY = mix(121 + 4 * sin(time * 1.7), target.y, lock);
    const wrist = point(tipX + 94 * size * sin(angle), tipY - 94 * size * cos(angle));
    limb(socket, wrist, -1);
    hand("wrench", wrist, size, angle);
    if (lock > .94 && sin(time * 8) > .28) {
      ctx.save();
      ctx.translate(tipX + 26, tipY - 15);
      ctx.rotate(.44);
      stamp("bolt", 0, 0, 11);
      ctx.fillStyle = "#e85d04";
      ctx.fillRect(-11, -6, 3, 8);
      ctx.fillRect(9, 0, 3, 6);
      ctx.restore();
    }
  }

  function drafting(socket, target, time, compact) {
    const center = compact ? 182 : 435;
    const delta = target.x - center;
    const lock = engagement(delta);
    const stroke = clamp((delta + 23) / 37, 0, 1);
    const tipX = mix(center + 23 + sin(time) * 5, target.x - 19 + stroke * 38, lock);
    const tipY = mix(56 + cos(time * 2) * 4, target.y + 4 * sin(stroke * 17), lock);
    const size = compact ? .51 : .63;
    const wrist = point(tipX + 143 * size, tipY - 69 * size);
    const elbow = compact ? point(wrist.x - 26, 9) : point(max(598, wrist.x + 50), 0);
    limb(socket, wrist, 1, elbow);
    if (stroke > 0) {
      ctx.save();
      ctx.globalAlpha = clamp((84 - delta) / 30, 0, 1);
      ctx.fillStyle = "#d7efdf";
      ctx.beginPath();
      ctx.roundRect(target.x - 27, target.y - 11, 54, 22, 5);
      ctx.fill();
      ctx.beginPath();
      ctx.rect(target.x - 20, target.y - 12, stroke * 40, 24);
      ctx.clip();
      stamp("scribble", target.x, target.y, 38);
      ctx.restore();
    }
    hand("pen", wrist, size);
  }

  function reaching(socket, pointer, time) {
    const dx = pointer ? pointer.x - socket.x : -134;
    const dy = pointer ? pointer.y - socket.y : -9 + sin(time * 1.4) * 7;
    const distance = hypot(dx, dy);
    const grab = pointer && distance < 191;
    const direction = atan2(dy, dx);
    const extension = clamp(distance - 47, 30, 139);
    const wrist = point(socket.x + cos(direction) * extension, socket.y + sin(direction) * extension);
    limb(socket, wrist, dy < 0 ? -1 : 1);
    if (grab) hand("pinch", wrist, .49, direction + .65);
    else hand("reach", wrist, .52, direction + PI - .45);
  }

  return ({ time, compact, graph, pointer, pulse }) => {
    const x = compact ? -58 : -465;
    const y = sin(time * 2.1) * 3 - (compact ? 15 : 0);
    const tap = pulse * sin(time * 24);
    const keyboard = point(x - 160, y - 64 + 4 * tap + 3 * sin(time * 1.8));
    const mouse = point(x + 150 + tap * 4, y - 63 + 3 * cos(time * 2));
    stamp("backpack", x, y + 4, 221);
    limb(point(x - 100, y - 35), keyboard, -1);
    limb(point(x + 101, y - 40), mouse, 1);
    hand("keyboard", keyboard, .56, -.025 + tap * .035);
    hand("mouse", mouse, .58, tap * .055);
    drafting(point(x + 104, y), graph.node, time, compact);
    wrench(point(x - 102, y + 46), x, graph.gear, time);
    reaching(point(x - 104, y + 9), pointer, time);
    face(x, y, time, pointer);
  };
}

function engagement(delta) {
  const t = clamp((66 - Math.abs(delta)) / 36, 0, 1);
  return t * t * (3 - 2 * t);
}
