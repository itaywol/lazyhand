const pitch = 180;
const period = 8 * pitch;

function image(name, x, y, width, height = width, attributes = "") {
  return `<image href="sprites/${name}.png" x="${x - width / 2}" y="${y - height / 2}"
    width="${width}" height="${height}" ${attributes}/>`;
}

function wire(d) {
  return `<path d="${d}" marker-end="url(#head)"/>
    <path d="${d}" stroke="#4b6055" stroke-width="3" stroke-linecap="round"
      stroke-dasharray="3 175" class="packets"/>`;
}

function workflow() {
  const nodes = [
    ["folder", -625, 213, 51, 38], ["envelope", -507, 287, 42, 30],
    ["invoice", -367, 229, 38, 46], ["code", -212, 293, 50, 40],
    ["terminal", -66, 225, 62, 51], ["node", 73, 277, 60, 32],
    ["seal", 185, 232, 45, 45], ["folder", 296, 293, 50, 37],
    ["envelope", 408, 209, 42, 30], ["invoice", 542, 270, 42, 51],
    ["code", 659, 213, 52, 42],
  ];
  const links = nodes.map(([, x, y, width], i) => {
    const [, next, end, size] = nodes[(i + 1) % nodes.length];
    const left = x + width / 2 + 5;
    const right = next + (i === nodes.length - 1 ? period : 0) - size / 2 - 8;
    const mid = (left + right) / 2;
    const bend = Math.sign(end - y) * 16;
    if (!bend) return wire(`M${left} ${y}H${right}`);
    return wire(`M${left} ${y}H${mid - 16}q16 0 16 ${bend}V${end - bend}q0 ${bend} 16 ${bend}H${right}`);
  });
  return links.join("") + nodes.map(node => image(...node)).join("")
    + wire("M-625 237v77q0 16 16 16h226q16 0 16-16v-54")
    + wire("M542 301v32q0 16-16 16H424q-16 0-16-16v-98")
    + image("terminal", 473, 349, 57, 47);
}

function workbench() {
  const stations = ["node", "invoice", "node", "envelope", "node", "code", "invoice", "node"];
  return stations.map((name, i) => {
    const x = i * pitch;
    const branch = [
      wire("M0 52v-4q0-12 12-12h78q16 0 16 16v14"),
      wire("M0 100v27q0 16 13 16"),
      wire("M91 73v54q0 16-16 16H58"),
      wire("M0 95v69q0 16 16 16h112q16 0 16-16v-49"),
    ][i % 4];
    return `<g transform="translate(${x} 0)">
      ${wire("M34 73H143")}
      ${branch}
      ${name === "node" ? image(name, 0, 73, 62, 25) : image(name, 0, 73, 45, 41)}
      ${image(i % 2 ? "cog" : "gear", 35, 143, 34, 34, 'class="gear"')}
      ${i % 3 === 1 ? image("bolt", 120, 134, 15, 27) : ""}
    </g>`;
  }).join("");
}

function distant() {
  return `<g opacity=".65">
    ${wire("M-720 352H-578q18 0 18-18V196q0-18 18-18H-196q18 0 18 18v138q0 18 18 18H720")}
    ${wire("M300 352V178q0-18 18-18H585q18 0 18 18v144")}
    ${image("gear", -571, 355, 47, 47, 'class="gear"')}
    ${image("gear", 604, 350, 42, 42, 'class="gear"')}
    ${image("cog", 635, 325, 26, 26, 'class="gear"')}
    ${image("envelope", 338, 353, 44, 30)}
    ${image("node", -400, 178, 64, 31)}
    ${image("invoice", 160, 352, 34, 42)}
  </g>`;
}

export function makeGraph(svg, width, compact) {
  const count = Math.ceil(width / (2 * period)) + 1;
  function copies(id) {
    return Array.from({ length: count * 2 + 1 }, (_, i) =>
      `<use href="#${id}" x="${(i - count) * period}"/>`).join("");
  }
  svg.innerHTML = `
    <defs>
      <marker id="head" viewBox="0 0 8 10" refX="7" refY="5" markerWidth="6" markerHeight="8" orient="auto">
        <path d="m1 1 6 4-6 4" fill="none" stroke="#484b46" stroke-width="1.4"/>
      </marker>
      <g id="distant">${distant()}</g>
      <g id="chain">${workflow()}</g>
      <g id="bench">${workbench()}</g>
    </defs>
    <g fill="none" stroke="#535650" stroke-width="1.35">
      <g class="far" opacity=".23">${copies("distant")}</g>
      <g class="mid" opacity=".34">${copies("chain")}${copies("bench")}</g>
    </g>`;
  const far = svg.querySelector(".far");
  const mid = svg.querySelector(".mid");
  const base = compact ? 152 : 435;
  svg.querySelector("#bench").setAttribute("transform", `translate(${base - period / 2} 0)`);
  return (time, dx, dy) => {
    const offset = (time * 16) % period + dx;
    far.setAttribute("transform", `translate(${(time * 6) % period + dx / 2} ${dy / 2})`);
    mid.setAttribute("transform", `translate(${offset} ${dy})`);
    svg.style.setProperty("--packet", -(time * 36) % 178);
    svg.style.setProperty("--spin", `${(time * 12) % 360}deg`);
    // Pick the nearest copy in the same moving coordinate system as the wires.
    const nearest = (target, anchor) => target + Math.round((anchor - target) / pitch) * pitch;
    return {
      node: { x: nearest(base + offset, base), y: 73 + dy },
      gear: { x: nearest(base + 35 + offset, compact ? -193 : -614), y: 143 + dy },
    };
  };
}
