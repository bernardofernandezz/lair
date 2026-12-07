#!/usr/bin/env bash
# Reproducible side-by-side benchmark comparing lair against a local Ollama server.
# Prints a copy-pasteable Markdown report to stdout (progress goes to stderr).
#
# Usage:
#   scripts/bench-vs-ollama.sh <model> [ollama-model]
#
# Example:
#   RUNS=3 TOKENS=128 scripts/bench-vs-ollama.sh qwen3:8b
set -euo pipefail

usage() {
  cat >&2 <<'EOF'
Usage: scripts/bench-vs-ollama.sh <model> [ollama-model]

Runs `lair bench` against a local Ollama server on the same prompt and prints a
Markdown benchmark report (hardware, versions, settings, and results table).

Environment variables:
  OLLAMA_URL   Ollama base URL (default: http://127.0.0.1:11434)
  RUNS         Measured runs per runtime (default: 3)
  TOKENS       Max generated tokens per run (default: 128)
  LAIR_BIN     Path to the lair binary (default: lair)
  UNLOAD       Set to 1 to unload the model from Ollama first for a cold-load test (default: 0)
EOF
}

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  usage
  exit 0
fi

if [[ $# -lt 1 ]]; then
  usage
  exit 2
fi

MODEL=$1
OLLAMA_MODEL=${2:-$MODEL}
OLLAMA_URL=${OLLAMA_URL:-http://127.0.0.1:11434}
OLLAMA_URL=${OLLAMA_URL%/}
RUNS=${RUNS:-3}
TOKENS=${TOKENS:-128}
LAIR_BIN=${LAIR_BIN:-lair}
UNLOAD=${UNLOAD:-0}

if ! command -v "$LAIR_BIN" >/dev/null 2>&1; then
  echo "error: '$LAIR_BIN' not found in PATH (build it or set LAIR_BIN=/path/to/lair)" >&2
  exit 1
fi

detect_os() {
  local kernel
  kernel=$(uname -srm)
  if [[ -r /etc/os-release ]]; then
    local pretty
    pretty=$(awk -F= '$1 == "PRETTY_NAME" { gsub(/^"|"$/, "", $2); print $2; exit }' /etc/os-release)
    if [[ -n "$pretty" ]]; then
      printf '%s (%s)' "$pretty" "$kernel"
      return
    fi
  elif command -v sw_vers >/dev/null 2>&1; then
    printf 'macOS %s (%s)' "$(sw_vers -productVersion)" "$(uname -m)"
    return
  fi
  printf '%s' "$kernel"
}

detect_cpu() {
  if [[ -r /proc/cpuinfo ]]; then
    local name
    name=$(awk -F: '/^model name/ { gsub(/^[ \t]+/, "", $2); print $2; exit }' /proc/cpuinfo)
    if [[ -n "$name" ]]; then
      printf '%s' "$name"
      return
    fi
  elif command -v sysctl >/dev/null 2>&1; then
    local brand
    brand=$(sysctl -n machdep.cpu.brand_string 2>/dev/null || true)
    if [[ -n "$brand" ]]; then
      printf '%s' "$brand"
      return
    fi
  fi
  uname -m
}

detect_ram() {
  if [[ -r /proc/meminfo ]]; then
    awk '/^MemTotal:/ { printf "%.0f GiB RAM", $2 / 1048576; exit }' /proc/meminfo
  elif command -v sysctl >/dev/null 2>&1; then
    sysctl -n hw.memsize 2>/dev/null | awk '{ printf "%.0f GiB RAM", $1 / 1073741824 }'
  else
    printf 'unknown RAM'
  fi
}

detect_gpu() {
  if command -v nvidia-smi >/dev/null 2>&1; then
    local nv
    nv=$(nvidia-smi --query-gpu=name,memory.total --format=csv,noheader 2>/dev/null | paste -sd '; ' - || true)
    if [[ -n "$nv" ]]; then
      printf '%s' "$nv"
      return
    fi
  fi
  if [[ "$(uname -s)" == "Darwin" ]] && command -v system_profiler >/dev/null 2>&1; then
    local mac_gpu
    mac_gpu=$(system_profiler SPDisplaysDataType 2>/dev/null | awk -F: '/Chipset Model:/ { gsub(/^[ \t]+/, "", $2); print $2; exit }' || true)
    if [[ -n "$mac_gpu" ]]; then
      printf '%s (Metal)' "$mac_gpu"
      return
    fi
  fi
  if command -v lspci >/dev/null 2>&1; then
    local pci
    pci=$(lspci 2>/dev/null | awk -F': ' '/VGA compatible controller|3D controller|Display controller/ { print $2; exit }' || true)
    if [[ -n "$pci" ]]; then
      printf '%s' "$pci"
      return
    fi
  fi
  printf 'CPU only / undetected'
}

check_ollama() {
  if ! command -v curl >/dev/null 2>&1; then
    printf 'unknown (curl not installed)'
    return 0
  fi
  local body
  if ! body=$(curl -fsS --max-time 5 "$OLLAMA_URL/api/version" 2>/dev/null); then
    echo "error: Ollama is not reachable at $OLLAMA_URL (start it with 'ollama serve' or set OLLAMA_URL)" >&2
    exit 1
  fi
  local ver
  ver=$(printf '%s' "$body" | sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
  printf '%s' "${ver:-unknown}"
}

OS_INFO=$(detect_os)
CPU_INFO=$(detect_cpu)
RAM_INFO=$(detect_ram)
GPU_INFO=$(detect_gpu)
LAIR_VERSION=$("$LAIR_BIN" --version 2>/dev/null || echo "lair (unknown version)")
OLLAMA_VERSION=$(check_ollama)
RUN_DATE=$(date -u +%Y-%m-%d)

{
  echo "==> Machine: $OS_INFO | $CPU_INFO | $RAM_INFO"
  echo "==> GPU:     $GPU_INFO"
  echo "==> lair:    $LAIR_VERSION"
  echo "==> Ollama:  $OLLAMA_VERSION ($OLLAMA_URL)"
} >&2

if [[ "$UNLOAD" == "1" ]] && command -v curl >/dev/null 2>&1; then
  echo "==> Unloading '$OLLAMA_MODEL' from Ollama for a cold-load measurement…" >&2
  curl -fsS --max-time 15 "$OLLAMA_URL/api/generate" \
    -d "{\"model\":\"$OLLAMA_MODEL\",\"keep_alive\":0}" >/dev/null 2>&1 || true
fi

TABLE=$("$LAIR_BIN" bench "$MODEL" \
  --runs "$RUNS" \
  --tokens "$TOKENS" \
  --compare-ollama "$OLLAMA_URL" \
  --ollama-model "$OLLAMA_MODEL")

cat <<EOF
### Benchmark: \`$MODEL\` ($RUN_DATE)

- **Machine:** $OS_INFO · $CPU_INFO · $RAM_INFO
- **GPU:** $GPU_INFO
- **lair:** \`$LAIR_VERSION\`
- **Ollama:** \`$OLLAMA_VERSION\` (\`$OLLAMA_URL\`)
- **Settings:** \`runs=$RUNS\`, \`max_tokens=$TOKENS\`, \`temperature=0.0\`

$TABLE
EOF
