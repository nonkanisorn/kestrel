#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${ROOT_DIR}/safari-build"

if ! xcrun --find safari-web-extension-converter >/dev/null 2>&1; then
  echo "Error: Xcode (safari-web-extension-converter) not found."
  echo "1. Install Xcode from the Mac App Store."
  echo "2. Run: sudo xcode-select -s /Applications/Xcode.app/Contents/Developer"
  exit 1
fi

rm -rf "${OUT_DIR}"
xcrun safari-web-extension-converter "${ROOT_DIR}/browser-extension" \
  --project-location "${OUT_DIR}" \
  --app-name "Kestrel Safari" \
  --macos-only \
  --swift \
  --no-open \
  --no-prompt \
  --force

echo "Done! Built Xcode project at: ${OUT_DIR}/Kestrel Safari"
