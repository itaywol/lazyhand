#!/bin/sh
# Exit 0 when Service app in namespace eval serves /healthz through its ClusterIP.
set -eu
ns="${EVAL_NAMESPACE:-eval}"
timeout="${EVAL_PROBE_TIMEOUT:-45}"

kubectl -n "$ns" rollout status deploy/app --timeout=90s >/dev/null
ready=$(kubectl -n "$ns" get deploy/app -o jsonpath='{.status.readyReplicas}')
if [ "${ready:-0}" -lt 1 ]; then
  echo "deploy/app readyReplicas=${ready:-0}" >&2
  exit 1
fi
ip=$(kubectl -n "$ns" get svc/app -o jsonpath='{.spec.clusterIP}')
if [ -z "$ip" ]; then
  echo "service/app has no clusterIP" >&2
  exit 1
fi

kubectl -n "$ns" delete pod probe --ignore-not-found --wait=true >/dev/null 2>&1 || true
kubectl -n "$ns" run probe --image=busybox:1.36 --restart=Never --command -- wget -q -O - -T 8 "http://${ip}/healthz" >/dev/null

phase_ok=0
if kubectl -n "$ns" wait --for=jsonpath='{.status.phase}'=Succeeded pod/probe --timeout="${timeout}s" >/dev/null 2>&1; then
  phase_ok=1
fi
logs=$(kubectl -n "$ns" logs pod/probe 2>/dev/null || true)
kubectl -n "$ns" delete pod probe --ignore-not-found --wait=false >/dev/null 2>&1 || true
if [ "$phase_ok" -ne 1 ]; then
  echo "probe did not succeed against ${ip}" >&2
  printf '%s\n' "$logs" >&2
  exit 1
fi
printf '%s\n' "$logs" | grep -q ok
