"""Hermes plugin entry point: claude-hud bridge.

Hermes calls ``register(ctx)`` once per process that loads the plugin. The
bridge subscribes to lifecycle hooks and writes the HUD's state files; see
``bridge.py`` and ``README.md``.
"""

from __future__ import annotations

from .bridge import Bridge

_bridge = None


def register(ctx):
    global _bridge
    bridge = Bridge(ctx)
    _bridge = bridge
    bridge.start()
