# hermes-hud-bridge

A Hermes Agent plugin that writes [claude-hud](../README.md) state files, so the
desktop HUD can show Hermes conversations next to Claude Code and DeepSeek
Harness sessions.

The HUD remains a read-only consumer: this plugin observes Hermes lifecycle
hooks and writes one JSON file per conversation to the HUD's state directory.
It registers no tools, opens no ports, makes no network requests, and never
writes outside the HUD state directory and its own log.

## Install

Use the HUD (recommended):

```
claude-hud.exe --install-hermes-bridge
```

Or inside WSL:

```bash
./install.sh /mnt/c/Users/<user>/AppData/Roaming/claude-hud/sessions
```

The installer copies the plugin to `~/.hermes/plugins/hermes-hud-bridge/`,
writes/updates `config.json` (the state directory; other keys you added, such as
`hidden_platforms`, are kept and the old file is saved as `config.json.bak`),
and runs `hermes plugins enable hermes-hud-bridge`. A **first** install is hot-loaded by
the running gateway. **Upgrading the bridge code is not**: Hermes keeps the
imported module, so restart the gateway
(`sudo hermes gateway restart --system`) after replacing files.

Uninstall: `claude-hud.exe --uninstall-hermes-bridge` or `./uninstall.sh`.

## What gets shown

| Hermes hook | HUD state |
|---|---|
| `pre_llm_call` | 工作中 (working) |
| `pre_approval_request`, `on_human_input_request` | 等待确认 (waiting) |
| `post_approval_response`, `on_human_input_resolved` | 工作中 |
| `on_session_end` (`completed` / `interrupted` / other) | 完成 / 被打断 / 错误 |
| `on_session_start`, `on_session_open` | 待命 (idle) |
| `on_session_reset` / `on_session_finalize` / `on_session_delete` | row removed |
| `post_api_request` | context tokens + context window |

Rows are written for real conversations (CLI, TUI, desktop). Background
surfaces (`cron`, `kanban`, `subagent`, `internal`, `system`) are skipped, and
messaging platforms are hidden by default — `config.json` may set
`"hidden_platforms"` (default `["feishu"]`; use `[]` to show them).
One-shot runs (`hermes -z`, `chat -q`; `created_source=oneshot`) write no row:
their `platform` is also `cli`, so the bridge recognises them by the turn-scoped
finite marker instead. A session that was only *opened* (no turn yet — e.g. a
TUI restoring its tabs) gets no row either; the row appears with its first turn,
so the HUD never shows an untitled "idle" row named after a folder.
Subagent child sessions are written with `nested: true`
and hidden by the HUD; when the subagent stops, its row is removed (the hidden
marker survives until the TTL so a late completion event cannot reappear).

A finished row stays visible for 30 minutes (`STATE_TTL_SECS`), then the
maintenance thread removes it. A heartbeat file (`hermes-bridge.json`, written
every 15 s) lets the HUD mark rows "exited" within 90 s if the plugin stops.

## Known limits

- A conversation that ended before the plugin was enabled is never shown (the
  bridge does not replay history and does not read Hermes' database).
- Row names come from the first user message of a session and never change
  afterwards.
- `context_tokens` is the prompt size of the most recent API request, not a
  running total.
- The heartbeat file is written by every Hermes process that loads the plugin
  (the gateway and short-lived CLI runs). The last writer wins, so `pid` and
  `sessions` may flap; the HUD only reads `contract` and `heartbeat_at` —
  `sessions` is that writer's own view, not a global count.
- The `event → state` mapping depends on Hermes hook names. If a future Hermes
  release renames them, the heartbeat keeps working while rows stop updating;
  `HERMES_PLUGIN_VERSION` and the `contract` field identify the mismatch.

## Tests

```bash
python3 -m unittest discover -s hermes-bridge/tests -v
```
