#!/usr/bin/env bash
# ADR 0005 T6: the browser smoke of the parley text path (apps/markise-wasm-smoke): fonts from
# bytes, shaping, the glyph atlas and egui's IME text agent, run by wasm-bindgen-test in headless
# Chrome. CI runs it in the `wasm smoke` job (docs/ci.md).
#
# usage: scripts/wasm-smoke.sh [cargo test arguments]
#
# Needs the wasm32-unknown-unknown target (rustup), `wasm-bindgen-test-runner` of the wasm-bindgen
# version in Cargo.lock on PATH (`cargo install wasm-bindgen-cli --version <it> --locked`), and
# Chrome with a matching chromedriver (on PATH or in CHROMEDRIVER). With NO_HEADLESS=1 the runner
# serves the tests at http://127.0.0.1:8000 for any browser instead of starting Chrome.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

want="$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)"
have="$(wasm-bindgen-test-runner --version 2>/dev/null | awk '{print $2}' || true)"
if [ "$have" != "$want" ]; then
  echo "wasm-smoke: need wasm-bindgen-test-runner $want (found: ${have:-none})" >&2
  echo "  cargo install wasm-bindgen-cli --version $want --locked" >&2
  exit 1
fi

export CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUNNER=wasm-bindgen-test-runner
# Chrome flags (software WebGL on machines without a GPU, e.g. CI runners)
export WASM_BINDGEN_TEST_WEBDRIVER_JSON="$root/apps/markise-wasm-smoke/webdriver.json"
export WASM_BINDGEN_TEST_TIMEOUT="${WASM_BINDGEN_TEST_TIMEOUT:-120}"
exec cargo test --locked --target wasm32-unknown-unknown -p markise-wasm-smoke "$@"
