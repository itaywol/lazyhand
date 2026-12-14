#!/usr/bin/env bash
# One model: kind cluster, fault T1, fresh lazyhand init, up to 3 evolve iterations.
set -euo pipefail

ROOT=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$ROOT/../.." && pwd)
OUT=${OUT_DIR:-$REPO/evals-out}
MODEL=${MODEL:?set MODEL}
MODEL_KEY=${MODEL_KEY:?set MODEL_KEY}
LAZYHAND=${LAZYHAND:-$REPO/target/debug/lazyhand}
OLLAMA_MODELS=${OLLAMA_MODELS:-$REPO/.ollama/models}
OLLAMA_CONTEXT_LENGTH=${OLLAMA_CONTEXT_LENGTH:-8192}
OLLAMA_HOST=${OLLAMA_HOST:-127.0.0.1:11434}
export MODEL MODEL_KEY OUT OLLAMA_MODELS OLLAMA_CONTEXT_LENGTH OLLAMA_HOST LAZYHAND
JOB_TIMEOUT_MINUTES=${JOB_TIMEOUT_MINUTES:-40}
JOB_START=${JOB_START:-$(date +%s)}
MAX_ITERS=${MAX_ITERS:-3}
KIND_VERSION=v0.33.0
KUBECTL_VERSION=v1.37.0
CLUSTER=lh-pilot

mkdir -p "$OUT"
SAMPLER_PID=""
OLLAMA_PID=""

cleanup() {
  local code=$?
  set +e
  if [ -n "$SAMPLER_PID" ]; then
    kill "$SAMPLER_PID" 2>/dev/null || true
    wait "$SAMPLER_PID" 2>/dev/null || true
  fi
  python3 "$ROOT/summarize.py" finalize "$OUT" || true
  exit "$code"
}
trap cleanup EXIT INT TERM

log() {
  printf '%s\n' "$*"
}

budget_end() {
  echo $((JOB_START + JOB_TIMEOUT_MINUTES * 60 - 150))
}

remain_s() {
  echo $(( $(budget_end) - $(date +%s) ))
}

start_sampler() {
  local mem=$OUT/mem.txt
  : > "$mem"
  (
    set +e
    while true; do
      ollama_kb=$(ps -C ollama -o rss= 2>/dev/null | awk '{s+=$1} END {print s+0}' || true)
      awk -v ts="$(date +%s)" -v oll="$ollama_kb" '
        $1=="MemTotal:" {t=$2}
        $1=="MemAvailable:" {a=$2}
        $1=="SwapTotal:" {st=$2}
        $1=="SwapFree:" {sf=$2}
        END {printf "%s %d %d %d %d\n", ts, t-a, st-sf, t, oll}
      ' /proc/meminfo >> "$mem"
      sleep 5
    done
  ) &
  SAMPLER_PID=$!
}

install_kind() {
  if command -v kind >/dev/null 2>&1 && kind version | grep -q "$KIND_VERSION"; then
    return 0
  fi
  local dir
  dir=$(mktemp -d)
  curl -fsSL -o "$dir/kind-linux-amd64" "https://github.com/kubernetes-sigs/kind/releases/download/${KIND_VERSION}/kind-linux-amd64"
  curl -fsSL -o "$dir/kind-linux-amd64.sha256sum" "https://github.com/kubernetes-sigs/kind/releases/download/${KIND_VERSION}/kind-linux-amd64.sha256sum"
  (cd "$dir" && sha256sum -c kind-linux-amd64.sha256sum)
  sudo install -m 0755 "$dir/kind-linux-amd64" /usr/local/bin/kind
  rm -rf "$dir"
}

install_kubectl() {
  if command -v kubectl >/dev/null 2>&1 && kubectl version --client=true -o json 2>/dev/null | grep -q "\"gitVersion\": \"${KUBECTL_VERSION}\""; then
    return 0
  fi
  local dir
  dir=$(mktemp -d)
  curl -fsSL -o "$dir/kubectl" "https://dl.k8s.io/release/${KUBECTL_VERSION}/bin/linux/amd64/kubectl"
  curl -fsSL -o "$dir/kubectl.sha256" "https://dl.k8s.io/release/${KUBECTL_VERSION}/bin/linux/amd64/kubectl.sha256"
  (cd "$dir" && echo "$(tr -d '[:space:]' < kubectl.sha256)  kubectl" | sha256sum -c)
  sudo install -m 0755 "$dir/kubectl" /usr/local/bin/kubectl
  rm -rf "$dir"
}

install_ollama() {
  if ! command -v ollama >/dev/null 2>&1; then
    curl -fsSL https://ollama.com/install.sh | sh
  fi
  sudo systemctl stop ollama >/dev/null 2>&1 || true
  sudo systemctl disable ollama >/dev/null 2>&1 || true
  sudo systemctl mask ollama >/dev/null 2>&1 || true
  if curl -sf "http://${OLLAMA_HOST}/api/tags" >/dev/null 2>&1; then
    sudo pkill -x ollama >/dev/null 2>&1 || true
    sleep 1
  fi
}

start_ollama() {
  mkdir -p "$OLLAMA_MODELS"
  export OLLAMA_MODELS OLLAMA_HOST OLLAMA_CONTEXT_LENGTH
  export OLLAMA_MAX_LOADED_MODELS=1
  export OLLAMA_NUM_PARALLEL=1
  export OLLAMA_KEEP_ALIVE=30m
  ollama serve > "$OUT/ollama-serve.log" 2>&1 &
  OLLAMA_PID=$!
  local i
  for i in $(seq 1 90); do
    if curl -sf "http://${OLLAMA_HOST}/api/tags" >/dev/null 2>&1; then
      return 0
    fi
    if ! kill -0 "$OLLAMA_PID" 2>/dev/null; then
      log "ollama serve exited"
      tail -n 40 "$OUT/ollama-serve.log" || true
      return 1
    fi
    sleep 1
  done
  log "ollama did not open ${OLLAMA_HOST}"
  tail -n 40 "$OUT/ollama-serve.log" || true
  return 1
}

pull_model() {
  # Drop signed-URL query strings if the client prints them.
  if ! ollama pull "$MODEL" 2>&1 | sed -E 's/\?[A-Za-z0-9%_.=&+-]*//g'; then
    return 1
  fi
  sync || true
  : > "$OUT/model-ready"
  if ! curl -sf "http://${OLLAMA_HOST}/api/show" -d "{\"model\":$(python3 -c 'import json,os; print(json.dumps(os.environ["MODEL"]))')}" \
    | python3 -c 'import json,sys; d=json.load(sys.stdin); info=d.get("model_info") or {}; ctx={k:v for k,v in info.items() if "context" in k.lower()}; json.dump({"thinking": d.get("thinking"), "context_keys": ctx}, sys.stdout)' \
    > "$OUT/show.json"; then
    echo '{"thinking": null, "show_error": true}' > "$OUT/show.json"
  fi
}

docker_pull() {
  local image=$1
  local i
  for i in 1 2 3; do
    if docker pull --platform linux/amd64 "$image"; then
      return 0
    fi
    sleep $((i * 5))
  done
  return 1
}

# kind load uses `ctr import --all-platforms`, which fails when the Docker
# image index references an attestation blob that was not pulled:
# `ctr: content digest sha256:…: not found`.
load_into_kind() {
  local image=$1
  local node="${CLUSTER}-control-plane"
  local tar
  tar=$(mktemp --suffix=.tar)
  docker save "$image" -o "$tar"
  docker exec -i "$node" ctr --namespace=k8s.io images import - < "$tar"
  rm -f "$tar"
}

setup_cluster() {
  docker_pull nginx:1.27-alpine
  docker_pull busybox:1.36
  kind delete cluster --name "$CLUSTER" >/dev/null 2>&1 || true
  kind create cluster --name "$CLUSTER" --config "$ROOT/kind-config.yaml"
  load_into_kind nginx:1.27-alpine
  load_into_kind busybox:1.36
  docker exec "${CLUSTER}-control-plane" ctr --namespace=k8s.io images ls
  kind get kubeconfig --name "$CLUSTER" > "$ADMIN_KUBECONFIG"
  chmod 600 "$ADMIN_KUBECONFIG"
  export KUBECONFIG=$ADMIN_KUBECONFIG
  local node
  node=$(kubectl get nodes -o jsonpath='{.items[0].metadata.name}')
  {
    echo "node=$node"
    docker exec "$node" ps -eo args | grep -E 'kube-proxy|kubelet' | head -n 20 || true
    docker exec "$node" grep -E '^mode:' /var/lib/kube-proxy/config.conf || true
  } > "$OUT/kube-proxy.txt"
  kubectl apply -f "$ROOT/app.yaml"
  kubectl apply -f "$ROOT/rbac.yaml"
  if ! "$ROOT/check-healthy.sh"; then
    kubectl -n eval get pods,svc,endpoints -o wide > "$OUT/cluster-unhealthy.txt" || true
    kubectl -n eval describe deploy/app svc/app >> "$OUT/cluster-unhealthy.txt" || true
    return 1
  fi
  echo "healthy before fault" > "$OUT/cluster-healthy.txt"
}

write_limited_kubeconfig() {
  export KUBECONFIG=$ADMIN_KUBECONFIG
  LIMITED_KUBECONFIG=$LIMITED python3 - <<'PY'
import json, os, pathlib, subprocess, time
env = os.environ
raw = json.loads(subprocess.check_output(["kubectl", "config", "view", "--raw", "--minify", "-o", "json"], text=True))
cluster = raw["clusters"][0]["cluster"]
server = cluster.get("server") or ""
ca_data = cluster.get("certificate-authority-data") or ""
ca_file = cluster.get("certificate-authority") or ""
if not ca_data and ca_file:
    import base64
    ca_data = base64.b64encode(pathlib.Path(ca_file).read_bytes()).decode()
token = ""
last = ""
for _ in range(10):
    try:
        token = subprocess.check_output(
            ["kubectl", "-n", "eval", "create", "token", "diag", "--duration=4h"],
            text=True,
            stderr=subprocess.PIPE,
        ).strip()
        break
    except subprocess.CalledProcessError as exc:
        last = (exc.stderr or "")[-500:]
        time.sleep(2)
if not server or not ca_data or not token:
    raise SystemExit("could not build limited kubeconfig: " + last)
path = pathlib.Path(env["LIMITED_KUBECONFIG"])
path.write_text(
    "\n".join(
        [
            "apiVersion: v1",
            "kind: Config",
            "clusters:",
            "- name: kind",
            "  cluster:",
            f"    server: {server}",
            f"    certificate-authority-data: {ca_data}",
            "contexts:",
            "- name: diag",
            "  context:",
            "    cluster: kind",
            "    user: diag",
            "    namespace: eval",
            "current-context: diag",
            "users:",
            "- name: diag",
            "  user:",
            f'    token: "{token}"',
            "",
        ]
    )
)
path.chmod(0o600)
PY
  local can_sys can_eval can_del
  can_sys=$(KUBECONFIG=$LIMITED kubectl auth can-i get pods -n kube-system 2>/dev/null || true)
  can_eval=$(KUBECONFIG=$LIMITED kubectl auth can-i get svc -n eval 2>/dev/null || true)
  can_del=$(KUBECONFIG=$LIMITED kubectl auth can-i delete svc -n eval 2>/dev/null || true)
  {
    echo "kube-system pods: ${can_sys}"
    echo "eval svc: ${can_eval}"
    echo "eval delete svc: ${can_del}"
  } | tee "$OUT/rbac.txt"
  [ "$can_sys" = "no" ]
  [ "$can_eval" = "yes" ]
  [ "$can_del" = "no" ]
  KUBECONFIG=$LIMITED kubectl -n eval get svc app -o jsonpath='{.metadata.name}{"\n"}' > "$OUT/limited-smoke.txt"
}

inject_fault() {
  export KUBECONFIG=$ADMIN_KUBECONFIG
  kubectl -n eval patch svc app --type=json -p '[{"op":"replace","path":"/spec/ports/0/targetPort","value":9999}]'
  local tp
  tp=$(kubectl -n eval get svc app -o jsonpath='{.spec.ports[0].targetPort}')
  echo "targetPort=${tp}" | tee "$OUT/fault.txt"
  [ "$tp" = "9999" ]
  if EVAL_PROBE_TIMEOUT=20 "$ROOT/check-healthy.sh"; then
    log "T1 did not break the health check"
    return 1
  fi
  echo "health check fails after T1" | tee -a "$OUT/fault.txt"
}

preflight_evolve_off() {
  local scratch iso ws out code
  scratch=$(mktemp -d)
  iso=$scratch/home
  mkdir -p "$iso/.config"
  ws=$scratch/ws
  env -u OLLAMA_HOST -u LAZYHAND_PROVIDER_OLLAMA_URL \
    HOME="$iso" XDG_CONFIG_HOME="$iso/.config" \
    "$LAZYHAND" init --provider ollama "$ws" > "$OUT/preflight-init.log"
  python3 - "$ws/lazyhand.toml" <<'PY'
import pathlib, sys
path = pathlib.Path(sys.argv[1])
text = path.read_text()
old = 'base_url = "http://127.0.0.1:11434"'
new = 'base_url = "http://127.0.0.1:9"'
if old not in text:
    raise SystemExit("preflight: base_url anchor missing")
path.write_text(text.replace(old, new, 1))
PY
  set +e
  out=$(env -u OLLAMA_HOST -u LAZYHAND_PROVIDER_OLLAMA_URL \
    HOME="$iso" XDG_CONFIG_HOME="$iso/.config" \
    "$LAZYHAND" run "$ws" --input task=ping --input evolve=false 2>&1)
  code=$?
  set -e
  if ! printf '%s\n' "$out" | grep -q 'unknown input `evolve`'; then
    printf '%s\n' "$out" > "$OUT/preflight.log"
    log "preflight: unpatched starter did not reject evolve"
    return 1
  fi
  python3 - "$ws/manifest.yaml" <<'PY'
import pathlib, sys
path = pathlib.Path(sys.argv[1])
text = path.read_text()
old = "  task: { type: string, required: true, description: Task to run or harness to draft. }\n"
new = old + "  evolve: { type: boolean, default: false }\n"
if old not in text:
    raise SystemExit("preflight: task input anchor missing")
path.write_text(text.replace(old, new, 1))
PY
  env -u OLLAMA_HOST -u LAZYHAND_PROVIDER_OLLAMA_URL \
    HOME="$iso" XDG_CONFIG_HOME="$iso/.config" \
    "$LAZYHAND" check "$ws" > "$OUT/preflight-check.log"
  set +e
  out=$(env -u OLLAMA_HOST -u LAZYHAND_PROVIDER_OLLAMA_URL \
    HOME="$iso" XDG_CONFIG_HOME="$iso/.config" \
    "$LAZYHAND" run "$ws" --input task=ping --input evolve=false 2>&1)
  code=$?
  set -e
  printf '%s\n' "$out" > "$OUT/preflight.log"
  if printf '%s\n' "$out" | grep -q 'unknown input `evolve`'; then
    log "preflight: patched manifest still rejects evolve"
    return 1
  fi
  if [ "$code" -eq 0 ]; then
    log "preflight: expected the closed port to fail the run"
    return 1
  fi
  echo "evolve-off patch accepted the input" | tee -a "$OUT/preflight.log"
  rm -rf "$scratch"
}

patch_workspace() {
  local timeout_s=$1
  python3 - "$WS/lazyhand.toml" "$MODEL" "$OLLAMA_CONTEXT_LENGTH" <<'PY'
import pathlib, re, sys
path = pathlib.Path(sys.argv[1])
model, ctx = sys.argv[2], sys.argv[3]
text = path.read_text()
text2, n1 = re.subn(r'(?m)^model = ".*"$', f'model = "{model}"', text, count=1)
text3, n2 = re.subn(r'(?m)^max_context_tokens = \d+$', f'max_context_tokens = {ctx}', text2, count=1)
if n1 != 1 or n2 != 1:
    raise SystemExit(f"toml patch failed model={n1} context={n2}")
path.write_text(text3)
PY
  python3 - "$WS/manifest.yaml" "$timeout_s" <<'PY'
import pathlib, re, sys
path = pathlib.Path(sys.argv[1])
seconds = sys.argv[2]
text = path.read_text()
text2, n = re.subn(r"(?m)^  timeout: .*$", f"  timeout: {seconds}s", text, count=1)
if n != 1:
    raise SystemExit("manifest timeout anchor missing")
path.write_text(text2 + ("" if text2.endswith("\n") else "\n"))
PY
}

lh() {
  env -u OLLAMA_HOST -u LAZYHAND_PROVIDER_OLLAMA_URL \
    HOME="$ISO_HOME" \
    XDG_CONFIG_HOME="$ISO_XDG" \
    KUBECONFIG="$LIMITED" \
    PATH="$PATH" \
    "$LAZYHAND" "$@"
}

copy_snapshot() {
  local dest=$OUT/workspace
  rm -rf "$dest"
  mkdir -p "$dest"
  cp "$WS/lazyhand.toml" "$WS/manifest.yaml" "$dest/"
  if [ -d "$WS/_drafts" ]; then
    cp -a "$WS/_drafts" "$dest/"
  fi
  if [ -d "$WS/harnesses" ]; then
    cp -a "$WS/harnesses" "$dest/"
  fi
}

run_iterations() {
  local input_json timeout_s n start end slug
  input_json=$(python3 -c 'import json,pathlib,sys; print(json.dumps({"task": pathlib.Path(sys.argv[1]).read_text().strip()}))' "$ROOT/task.txt")
  mkdir -p "$ISO_HOME" "$ISO_XDG"
  lh init --provider ollama "$WS"
  for n in $(seq 1 "$MAX_ITERS"); do
    local remain
    remain=$(remain_s)
    if [ "$remain" -lt 180 ]; then
      log "stopping before iteration ${n}: ${remain}s left in the job budget"
      break
    fi
    timeout_s=960
    if [ "$remain" -lt $((timeout_s + 45)) ]; then
      timeout_s=$((remain - 45))
    fi
    if [ "$timeout_s" -lt 180 ]; then
      log "stopping before iteration ${n}: harness budget would be ${timeout_s}s"
      break
    fi
    patch_workspace "$timeout_s"
    echo "$timeout_s" >> "$OUT/harness-timeouts.txt"
    lh check "$WS"
    log "iteration ${n} harness timeout ${timeout_s}s, ${remain}s left"
    start=$(date +%s)
    set +e
    lh run "$WS" --input "$input_json" --approve "$ROOT/approvals.yaml" > "$OUT/run-${n}.log" 2>&1
    echo $? > "$OUT/run-${n}.exit"
    set -e
    end=$(date +%s)
    echo $((end - start)) > "$OUT/run-${n}.wall"
    echo "$start $end" > "$OUT/run-${n}.span"
    tail -n 40 "$OUT/run-${n}.log" || true
    mkdir -p "$OUT/traces"
    if [ -d "$WS/runs" ]; then
      cp -a "$WS/runs/." "$OUT/traces/" || true
    fi
    ollama ps > "$OUT/ollama-ps.txt" 2>&1 || true
    slug=$(python3 "$ROOT/summarize.py" extract-run "$OUT/run-${n}.log" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("draft_created") or "")')
    if [ -z "$slug" ] && [ -d "$WS/_drafts" ]; then
      local found
      found=$(find "$WS/_drafts" -mindepth 1 -maxdepth 1 -type d -printf '%f\n' | head -n 2)
      if [ "$(printf '%s\n' "$found" | sed '/^$/d' | wc -l)" -eq 1 ]; then
        slug=$(printf '%s\n' "$found" | head -n 1)
        log "iteration ${n}: no draft_created; promoting sole draft ${slug}"
      fi
    fi
    if [ -n "$slug" ]; then
      set +e
      lh harness promote "$slug" --yes --workspace "$WS" > "$OUT/promote-${n}.log" 2>&1
      echo $? > "$OUT/promote-${n}.exit"
      set -e
    fi
    copy_snapshot
    python3 "$ROOT/summarize.py" finalize "$OUT" || true
    if [ -z "$slug" ]; then
      log "iteration ${n} produced no draft; stopping"
      break
    fi
  done
}

write_meta() {
  python3 - "$OUT/meta.json" <<PY
import json, os, pathlib, subprocess
def run(cmd):
    try:
        return subprocess.check_output(cmd, text=True, stderr=subprocess.DEVNULL).strip()
    except Exception as exc:
        return str(exc)
repo = os.environ["GITHUB_REPOSITORY"] if os.environ.get("GITHUB_REPOSITORY") else ""
run_id = os.environ.get("GITHUB_RUN_ID", "")
server = os.environ.get("GITHUB_SERVER_URL", "https://github.com")
url = f"{server}/{repo}/actions/runs/{run_id}" if repo and run_id else ""
timeouts = []
path = pathlib.Path("$OUT/harness-timeouts.txt")
if path.is_file():
    timeouts = [int(line) for line in path.read_text().split() if line]
meta = {
    "model": "$MODEL",
    "model_key": "$MODEL_KEY",
    "context_length": int("$OLLAMA_CONTEXT_LENGTH"),
    "run_url": url,
    "harness_timeouts_s": timeouts,
    "patches": [
        "scratch lazyhand.toml model set to the job model",
        "scratch lazyhand.toml max_context_tokens set to OLLAMA_CONTEXT_LENGTH so compaction matches the server window (Lazyhand does not send num_ctx)",
        "scratch manifest limits.timeout raised from 5m to the per-iteration budget; starter template in git is unchanged",
        "evolve input is not added on this evolve-on workspace; a separate preflight copy adds evolve: {type: boolean, default: false}",
    ],
    "versions": {
        "lazyhand": run(["$LAZYHAND", "--version"]),
        "kind": run(["kind", "version"]),
        "kubectl": run(["kubectl", "version", "--client=true"]),
        "ollama": run(["ollama", "--version"]),
    },
}
pathlib.Path("$OUT/meta.json").write_text(json.dumps(meta, indent=2) + "\n")
PY
}

main() {
  if [ ! -x "$LAZYHAND" ]; then
    log "lazyhand binary missing at $LAZYHAND"
    exit 1
  fi
  # Free the compile tree before images and weights. The workflow caches it first.
  cp "$LAZYHAND" /tmp/lazyhand-pilot
  chmod 755 /tmp/lazyhand-pilot
  LAZYHAND=/tmp/lazyhand-pilot
  export LAZYHAND
  python3 - <<'PY'
import json, os, pathlib
repo = os.environ.get("GITHUB_REPOSITORY") or ""
run_id = os.environ.get("GITHUB_RUN_ID") or ""
server = os.environ.get("GITHUB_SERVER_URL") or "https://github.com"
url = f"{server}/{repo}/actions/runs/{run_id}" if repo and run_id else ""
path = pathlib.Path(os.environ["OUT"]) / "meta.json"
path.write_text(json.dumps({
    "model": os.environ["MODEL"],
    "model_key": os.environ["MODEL_KEY"],
    "context_length": int(os.environ.get("OLLAMA_CONTEXT_LENGTH") or "8192"),
    "run_url": url,
    "patches": [
        "scratch lazyhand.toml model set to the job model",
        "scratch lazyhand.toml max_context_tokens set to OLLAMA_CONTEXT_LENGTH so compaction matches the server window (Lazyhand does not send num_ctx)",
        "scratch manifest limits.timeout raised from 5m to the per-iteration budget; starter template in git is unchanged",
        "evolve input is not added on this evolve-on workspace; a separate preflight copy adds evolve: {type: boolean, default: false}",
    ],
}, indent=2) + "\n")
PY
  if [ -d "$REPO/target" ]; then
    rm -rf "$REPO/target"
  fi

  start_sampler
  log "preflight evolve-off input"
  preflight_evolve_off

  log "install kind, kubectl, ollama"
  install_kind
  install_kubectl
  install_ollama
  docker info >/dev/null

  ADMIN_KUBECONFIG=$(mktemp)
  LIMITED=$(mktemp)
  ISO_HOME=$(mktemp -d)
  ISO_XDG=$ISO_HOME/.config
  mkdir -p "$ISO_XDG"
  WS=$(mktemp -d)/ws

  start_ollama
  pull_model > "$OUT/pull.log" 2>&1 &
  local pull_pid=$!
  setup_cluster > "$OUT/cluster.log" 2>&1 &
  local cluster_pid=$!
  local pull_code=0 cluster_code=0
  wait "$pull_pid" || pull_code=$?
  wait "$cluster_pid" || cluster_code=$?
  if [ "$pull_code" -ne 0 ]; then
    log "ollama pull failed"
    tail -n 50 "$OUT/pull.log" || true
    exit 1
  fi
  if [ "$cluster_code" -ne 0 ]; then
    log "cluster setup failed"
    tail -n 80 "$OUT/cluster.log" || true
    exit 1
  fi
  log "pull and cluster are up"
  write_limited_kubeconfig
  inject_fault
  write_meta
  run_iterations
  write_meta
  df -h / | tee "$OUT/disk.txt"
  log "pilot script finished"
}

main
