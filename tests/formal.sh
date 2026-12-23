#!/usr/bin/env bash
# why: verifies multi-actor TLA+ specs, exit-12 negative controls, live Rust conform traces, and exit-20 forged trace rejection
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

if ! command -v everystate >/dev/null 2>&1; then
  echo "error: everystate is required for formal verification (fail closed)" >&2
  exit 1
fi

SPECS=(
  "specs/WorkerLifecycle.tla|specs/WorkerLifecycle.cfg|specs/WorkerLifecycle_Broken.cfg"
  "specs/MissionMessaging.tla|specs/MissionMessaging.cfg|specs/MissionMessaging_Broken.cfg"
  "specs/ScopedChatTree.tla|specs/ScopedChatTree.cfg|specs/ScopedChatTree_Broken.cfg"
  "specs/ScheduledPrompts.tla|specs/ScheduledPrompts.cfg|specs/ScheduledPrompts_Broken.cfg"
)

for entry in "${SPECS[@]}"; do
  IFS='|' read -r tla cfg broken <<< "$entry"
  everystate -config "$ROOT_DIR/$cfg" "$ROOT_DIR/$tla" >/dev/null
  echo "PASS: model check $cfg -> exit 0"

  rc=0
  everystate -config "$ROOT_DIR/$broken" "$ROOT_DIR/$tla" >/dev/null 2>&1 || rc=$?
  if [ "$rc" -ne 12 ]; then
    echo "error: negative control $broken returned exit $rc (expected 12)" >&2
    exit 1
  fi
  echo "PASS: negative control $broken -> exit 12"
done

REQUIRE_GATE_DEPS=1 cargo test --workspace --locked --offline -p helmroom-store --test everystate_conform -- --nocapture
echo "FORMAL VERIFICATION PASSED"
