#!/bin/bash
# Patches the trunk-generated HTML to:
# 1. Load WASM from R2 with progress tracking
# 2. Show loading progress bar

set -euo pipefail

DIST_DIR="${1:-crates/game/dist}"
R2_URL="${2:-https://bevy-pixel-world-assets.yura415.workers.dev/game.wasm}"

# Get filenames from generated HTML
WASM_FILE=$(basename "$DIST_DIR"/*_bg.wasm)
JS_FILE=$(grep -oP "import init.*from '/\K[^']+\.js" "$DIST_DIR/index.html")

# Create the progress-tracking init script
cat > "$DIST_DIR/init.js" << SCRIPT
import init, * as bindings from '/${JS_FILE}';

async function loadWithProgress() {
  const response = await fetch('${R2_URL}');
  const total = +response.headers.get('content-length') || 0;
  const reader = response.body.getReader();
  const chunks = [];
  let loaded = 0;

  while (true) {
    const { done, value } = await reader.read();
    if (done) break;
    chunks.push(value);
    loaded += value.length;
    if (total > 0 && window.updateLoadingProgress) {
      window.updateLoadingProgress(loaded, total);
    }
  }

  const wasmBytes = new Uint8Array(loaded);
  let offset = 0;
  for (const chunk of chunks) {
    wasmBytes.set(chunk, offset);
    offset += chunk.length;
  }

  return wasmBytes;
}

const wasmBytes = await loadWithProgress();
const wasm = await init({ module_or_path: wasmBytes });

if (window.hideLoading) window.hideLoading();
window.wasmBindings = bindings;
dispatchEvent(new CustomEvent("TrunkApplicationStarted", { detail: { wasm } }));
SCRIPT

# Replace trunk's inline script with our module
sed -i "/<script type=\"module\">/,/<\/script>/c\\<script type=\"module\" src=\"/init.js\"></script>" "$DIST_DIR/index.html"

# Update preload link to R2 URL
sed -i "s|href=\"/${WASM_FILE}\"|href=\"${R2_URL}\"|g" "$DIST_DIR/index.html"

# Remove local WASM (served from R2)
rm "$DIST_DIR"/*_bg.wasm

echo "Patched WASM loading: ${R2_URL}"
