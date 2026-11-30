#!/usr/bin/env bash
# Manual installer (the HUD's `--install-hermes-bridge` does the same thing).
# Run inside WSL:
#   ./install.sh /mnt/c/Users/<user>/AppData/Roaming/claude-hud/sessions
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
dest="${HOME}/.hermes/plugins/hermes-hud-bridge"
sessions="${1:-}"

if [ -z "$sessions" ]; then
  echo "usage: $0 <WSL path to claude-hud/sessions>" >&2
  echo "e.g.   $0 /mnt/c/Users/me/AppData/Roaming/claude-hud/sessions" >&2
  exit 2
fi
if [ ! -d "${HOME}/.hermes/hermes-agent" ]; then
  echo "Hermes not found under ${HOME}/.hermes/hermes-agent" >&2
  exit 3
fi

mkdir -p "$dest"
cp -f "$here/plugin.yaml" "$here/__init__.py" "$here/bridge.py" "$dest/"
if [ ! -f "$dest/config.json" ]; then
  printf '{\n  "sessions_dir": "%s"\n}\n' "$sessions" > "$dest/config.json"
fi

hb="${HOME}/.local/bin/hermes"
[ -x "$hb" ] || hb="$(command -v hermes)"
"$hb" plugins enable hermes-hud-bridge --no-allow-tool-override
echo "installed: $dest"
echo "The gateway hot-loads plugin hooks; restart it only if the HUD stays empty."
