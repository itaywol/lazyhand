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
    const sprite = document.createElement("canvas");
    sprite.width = img.width;
    sprite.height = img.height;
    const ink = sprite.getContext("2d");
    ink.drawImage(img, 0, 0);
    ink.globalCompositeOperation = "source-atop";
    ink.fillStyle = "rgba(250,249,246,.34)";
    ink.fillRect(0, 0, img.width, img.height);
    sprites[name] = sprite;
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

  function limb(socket, wrist, direction, fixedElbow, beforeForearm) {
    const dx = wrist.x - socket.x;
    const dy = wrist.y - socket.y;
    const distance = max(hypot(dx, dy), 1);
    const half = distance / 2;
    const radius = max(52, half + 3);
    const bend = direction * Math.sqrt(radius ** 2 - half ** 2) / distance;
    const elbow = fixedElbow ?? point(socket.x + dx / 2 - dy * bend, socket.y + dy / 2 + dx * bend);
    ctx.save();
    if (distance > 500) ctx.globalAlpha = .28;
    tube(socket, elbow, 22);
    ctx.restore();
    stamp("hinge", socket.x, socket.y, 28);
    beforeForearm?.();
    tube(elbow, wrist, 21);
    stamp("hinge", elbow.x, elbow.y, 25, atan2(dy, dx));
    stamp("hinge", wrist.x, wrist.y, 19);
  }

  // Wrist pivot in source pixels; clip off each hand's baked-in tube.
  const cuffs = {
    keyboard: [100, 151, 1.26], mouse: [63, 144, 2],
    wrench: [124, 88, -.43], pen: [147, 90, -.4],
    reach: [115, 97, .45], pinch: [24, 102, 2.4],
  };
  function hand(name, wrist, scale, angle = 0) {
    const [x, y, axis] = cuffs[name];
    ctx.save();
    ctx.translate(wrist.x, wrist.y);
    ctx.rotate(angle);
    ctx.scale(scale, scale);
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

  function wrench(socket, target, time) {
    const center = socket.x - 63;
    const delta = target.x - center;
    const lock = engagement(delta);
    const angle = -.16 + lock * .14 * sin(time * 8);
    const size = .53;
    const tipX = mix(center + 4 * sin(time), target.x, lock);
    const tipY = mix(134 + 4 * sin(time * 1.7), target.y, lock);
    // The lower jaw is 6px left and 94px below the cuff in the sprite.
    const wrist = point(
      tipX + size * (6 * cos(angle) + 94 * sin(angle)),
      tipY + size * (6 * sin(angle) - 94 * cos(angle)),
    );
    const elbow = point(socket.x - 76 + (wrist.x - center) * .15, socket.y - 18);
    limb(socket, wrist, -1, elbow);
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
    const center = compact ? 152 : 435;
    const delta = target.x - center;
    const lock = engagement(delta);
    const stroke = clamp((delta + 23) / 37, 0, 1);
    const tipX = mix(center + 23 + sin(time) * 5, target.x - 19 + stroke * 38, lock);
    const tipY = mix(56 + cos(time * 2) * 4, target.y + 4 * sin(stroke * 17), lock);
    const size = compact ? .51 : .63;
    const wrist = point(tipX + 143 * size, tipY - 69 * size);
    const elbow = compact ? point(wrist.x - 58, 29) : point(max(605, wrist.x + 53), -12);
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

  let reachX = -172;
  let reachY = 6;
  function reaching(x, y, pointer, time, easing) {
    const right = pointer && pointer.x > x + 100;
    const leftMount = point(-104, -16);
    const rightMount = point(104, 46);
    const anchor = right ? rightMount : leftMount;
    const dx = pointer ? pointer.x - x - anchor.x : -120;
    const dy = pointer ? pointer.y - y - anchor.y : 36 + sin(time * 1.4) * 5;
    const distance = hypot(dx, dy);
    const grab = pointer && distance < 175;
    const direction = atan2(dy, dx);
    const extension = clamp(distance - 47, 24, 114);
    // Keep a clear lane below the upper tools and around the eyes.
    const targetX = anchor.x + cos(direction) * extension;
    const targetY = anchor.y + sin(direction) * extension;
    reachX = mix(reachX, right ? clamp(targetX, 155, 210) : clamp(targetX, -172, -160), easing);
    reachY = mix(reachY, right ? clamp(targetY, grab ? 85 : 72, 106) : clamp(targetY, 2, 12), easing);
    const wrist = point(x + reachX, y + reachY);
    const angle = pointer ? atan2(pointer.y - wrist.y, pointer.x - wrist.x) : PI + .28;
    const mount = reachX > 0 ? rightMount : leftMount;
    const socket = point(x + mount.x, y + mount.y);
    const elbow = reachX < 0 ? point(x - 130, y - 17) : undefined;
    return { socket, elbow, wrist, angle, grab };
  }

  return ({ time, compact, graph, pointer, pulse, easing }) => {
    const x = compact ? -58 : -479;
    const y = sin(time * 2.1) * 3 - (compact ? 15 : 0);
    const tap = pulse * sin(time * 24);
    const keyboard = point(x - 150, y - 64 + 4 * tap + 3 * sin(time * 1.8));
    const mouse = point(x + 150 + tap * 4, y - 63 + 3 * cos(time * 2));
    stamp("backpack", x, y + 4, 221);
    limb(point(x - 100, y - 52), keyboard, -1, point(x - 145, y - 46 + tap));
    limb(point(x + 101, y - 40), mouse, 1);
    hand("keyboard", keyboard, .56, -.025 + tap * .035);
    hand("mouse", mouse, .58, tap * .055);
    drafting(point(x + 104, y), graph.node, time, compact);
    wrench(point(x - 82, y + 49), graph.gear, time);
    const { socket, elbow, wrist, angle, grab } = reaching(x, y, pointer, time, easing);
    const crossing = Math.abs(reachX) < 117;
    const drawBody = () => face(x, y, time, pointer);
    limb(socket, wrist, 1, elbow, crossing ? undefined : drawBody);
    if (grab) hand("pinch", wrist, .49, angle + .65);
    else hand("reach", wrist, .48, angle + PI - .45);
    if (crossing) drawBody();
  };
}

function engagement(delta) {
  const t = clamp((66 - Math.abs(delta)) / 36, 0, 1);
  return t * t * (3 - 2 * t);
}
