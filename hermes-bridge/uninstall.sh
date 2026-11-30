#!/usr/bin/env bash
# Manual uninstaller (the HUD's `--uninstall-hermes-bridge` does the same thing).
set -euo pipefail

dest="${HOME}/.hermes/plugins/hermes-hud-bridge"
sessions="${1:-${HOME}/.hermes/plugins/hermes-hud-bridge/config.json}"
if [ "$1" ]; then
  sessions="$1"
else
  sessions="$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["sessions_dir"])' "$dest/config.json" 2>/dev/null || true)"
fi

hb="${HOME}/.local/bin/hermes"
[ -x "$hb" ] || hb="$(command -v hermes || true)"
[ -n "$hb" ] && "$hb" plugins disable hermes-hud-bridge >/dev/null 2>&1 || true
rm -rf "$dest"

if [ -n "$sessions" ] && [ -d "$sessions" ]; then
  python3 - "$sessions" <<'PY'
import glob, json, os, sys
d = sys.argv[1]
for f in glob.glob(os.path.join(d, "*.json")):
    try:
        data = json.load(open(f, encoding="utf-8"))
    except Exception:
        continue
    if data.get("provider") == "hermes":
        try:
            os.remove(f)
        except OSError:
            pass
root = os.path.dirname(d)
for name in ("hermes-bridge.json", "hermes-bridge.log", "hermes-bridge.log.1"):
    p = os.path.join(root, name)
    if os.path.exists(p):
        os.remove(p)
PY
fi
echo "uninstalled"
