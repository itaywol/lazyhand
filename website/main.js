import { startScene } from "./scene.js";

const command = document.querySelector("#command");
const platform = document.querySelector("select");
const copyStatus = document.querySelector("#copy-status");
const commands = {
  "macOS/Linux": command.textContent,
  Windows: "irm https://raw.githubusercontent.com/itaywol/lazyhand/main/scripts/install.ps1 | iex",
  Docker: "docker build -t lazyhand https://github.com/itaywol/lazyhand.git && docker run --rm lazyhand --version",
  Nix: "nix run github:itaywol/lazyhand",
};

function selectPlatform() {
  command.textContent = commands[platform.value];
  document.querySelector(".platform span").textContent = platform.value;
  copyStatus.textContent = "";
}
platform.addEventListener("change", selectPlatform);
selectPlatform();

let dismiss;
document.querySelector("#copy").addEventListener("click", async () => {
  try {
    await navigator.clipboard.writeText(command.textContent);
    copyStatus.textContent = "Copied!";
  } catch {
    const selection = window.getSelection();
    selection.selectAllChildren(command);
    copyStatus.textContent = "Command selected — copy manually";
  }
  clearTimeout(dismiss);
  dismiss = setTimeout(() => { copyStatus.textContent = ""; }, 2200);
});

const motion = matchMedia("(prefers-reduced-motion: reduce)");
const trace = document.querySelector(".trace");
const steps = trace.querySelectorAll(".step");
const lines = document.querySelectorAll("pre span");
const permissions = document.querySelectorAll(".permissions span");
const approval = trace.querySelector(".approval");
const approve = document.querySelector("#approve");
const replay = document.querySelector("#replay");
const animation = { lastStep: -Infinity };

function showStep(line) {
  animation.lastStep = performance.now();
  lines.forEach((row, i) => row.classList.toggle("active", i + 1 === line));
  permissions.forEach((pill, i) => {
    pill.classList.toggle("active", line === [3, 6, 7][i]);
  });
  steps.forEach((step, i) => { step.hidden = line < [3, 4, 6][i]; });
  trace.classList.toggle("running", line === 6);
  trace.querySelector(".agent .badge").textContent = line === 6 ? "running…" : "2.4s";
  approval.hidden = line !== 7;
}

let timers = [];
function run() {
  timers.forEach(clearTimeout);
  approve.disabled = false;
  approve.textContent = "Approve";
  approval.querySelector("h3").textContent = "Ready for approval";
  if (motion.matches) {
    showStep(7);
    return;
  }
  showStep(1);
  timers = [[300, 3], [750, 4], [1100, 5], [1350, 6], [3750, 7]]
    .map(([delay, line]) => setTimeout(() => showStep(line), delay));
}

approve.addEventListener("click", () => {
  approve.disabled = true;
  approve.textContent = "Approved";
  approval.querySelector("h3").textContent = "Invoice approved";
  showStep(7);
  replay.focus({ preventScroll: true });
});
replay.addEventListener("click", run);
motion.addEventListener("change", () => {
  if (approval.hidden) run();
});
run();
startScene(motion, animation);
