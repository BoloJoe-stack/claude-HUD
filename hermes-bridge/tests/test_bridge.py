"""Unit tests for the claude-hud Hermes bridge.

Run from the repository root:
    python3 -m unittest discover -s hermes-bridge/tests -v

The tests do not import Hermes: the bridge takes a fake ``ctx`` and a fake clock,
so the contract (docs/hermes桥接-方案-2026-11-30.md §4) is pinned without a
running gateway.
"""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import bridge as bridge_mod  # noqa: E402
from bridge import (  # noqa: E402
    CONTRACT,
    STATE_TTL_SECS,
    Bridge,
    record_from_json,
    simplify_title,
    state_for_hook,
)


class FakeCtx:
    def __init__(self, cwd: str = "/mnt/d/work/example", surface: str = ""):
        self.handlers = {}
        self.cwd = cwd
        self.surface = surface

    def register_hook(self, name, fn):
        self.handlers[name] = fn

    def session_cwd(self):
        return self.cwd

    def session_surface(self):
        return self.surface


class Clock:
    def __init__(self, t: float = 1_000_000.0):
        self.t = t
        self.m = 0.0

    def now(self) -> float:
        return self.t

    def mono(self) -> float:
        return self.m

    def advance(self, seconds: float) -> None:
        self.t += seconds
        self.m += seconds


class TempSessionDir:
    def __init__(self):
        self._td = tempfile.TemporaryDirectory(prefix="hud-hermes-")
        self.root = Path(self._td.name)
        self.sessions = self.root / "sessions"

    def close(self):
        self._td.cleanup()


def make_bridge(cwd: str = "/mnt/d/work/example", surface: str = ""):
    tmp = TempSessionDir()
    clock = Clock()
    ctx = FakeCtx(cwd, surface)
    bridge = Bridge(
        ctx,
        tmp.sessions,
        now_fn=clock.now,
        monotonic_fn=clock.mono,
        start_thread=False,
    )
    bridge.start()
    return bridge, ctx, clock, tmp


def read_state(bridge, session_id):
    return json.loads((bridge.sessions_dir / f"{session_id}.json").read_text(encoding="utf-8"))


class SimplifyTitleTest(unittest.TestCase):
    def test_markdown_links_become_their_text(self):
        self.assertEqual(
            simplify_title("[月度报告](https://example.com/a/b) 请排版"),
            "月度报告 请排版",
        )

    def test_bare_urls_are_dropped(self):
        self.assertEqual(simplify_title("看这个 https://example.com/x 谢谢"), "看这个 谢谢")

    def test_cjk_counts_as_two_half_width_units(self):
        # 15 个汉字 = 30 半角宽，正好到上限，不截断。
        self.assertEqual(len(simplify_title("一二三四五六七八九十一二三四五")), 15)
        cut = simplify_title("一二三四五六七八九十一二三四五六")
        self.assertTrue(cut.endswith("…"))
        self.assertLessEqual(len(cut), 16)

    def test_empty_input_yields_none(self):
        self.assertIsNone(simplify_title(""))
        self.assertIsNone(simplify_title("   \n "))
        self.assertIsNone(simplify_title(None))


class StateMappingTest(unittest.TestCase):
    def test_turn_start_is_working(self):
        self.assertEqual(state_for_hook("pre_llm_call", {}, "idle"), "working")

    def test_approval_and_human_input_are_waiting(self):
        self.assertEqual(state_for_hook("pre_approval_request", {}, "working"), "waiting")
        self.assertEqual(state_for_hook("on_human_input_request", {}, "working"), "waiting")

    def test_resolution_returns_to_working(self):
        self.assertEqual(state_for_hook("post_approval_response", {}, "waiting"), "working")
        self.assertEqual(state_for_hook("on_human_input_resolved", {}, "waiting"), "working")

    def test_session_end_is_the_turn_boundary(self):
        self.assertEqual(state_for_hook("on_session_end", {"completed": True}, "working"), "done")
        self.assertEqual(state_for_hook("on_session_end", {"interrupted": True}, "working"), "interrupted")
        self.assertEqual(state_for_hook("on_session_end", {"failed": True}, "working"), "error")
        self.assertEqual(state_for_hook("on_session_end", {}, "working"), "error")

    def test_seed_keeps_a_live_state(self):
        self.assertEqual(state_for_hook("on_session_start", {}, "idle"), "idle")
        self.assertEqual(state_for_hook("on_session_start", {}, "working"), "working")

    def test_unknown_hook_changes_nothing(self):
        self.assertIsNone(state_for_hook("post_api_request", {}, "working"))


class BridgeFileTest(unittest.TestCase):
    def setUp(self):
        self.bridge, self.ctx, self.clock, self.tmp = make_bridge()

    def tearDown(self):
        self.tmp.close()

    def test_turn_lifecycle_writes_the_contract(self):
        self.bridge.handle(
            "pre_llm_call",
            {"session_id": "local-1", "platform": "tui", "user_message": "整理这周的会议纪要"},
        )
        data = read_state(self.bridge, "local-1")
        self.assertEqual(data["provider"], "hermes")
        self.assertEqual(data["state"], "working")
        self.assertEqual(data["display_name"], "整理这周的会议纪要")
        self.assertEqual(data["cwd"], "/mnt/d/work/example")
        self.assertIsNone(data["claude_pid"])
        self.assertEqual(data["state_since"], int(self.clock.t))

        self.clock.advance(30)
        self.bridge.handle("on_session_end", {"session_id": "local-1", "completed": True})
        data = read_state(self.bridge, "local-1")
        self.assertEqual(data["state"], "done")
        self.assertEqual(data["state_since"], int(self.clock.t))

    def test_state_since_does_not_move_while_the_state_is_unchanged(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        first = read_state(self.bridge, "local-1")["state_since"]
        self.clock.advance(120)
        # 同一回合里的第二个 pre_llm_call（例如续跑）不算状态变化。
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        self.assertEqual(read_state(self.bridge, "local-1")["state_since"], first)

    def test_approval_round_trip(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "cli"})
        self.bridge.handle(
            "pre_approval_request",
            {"session_id": "local-1", "session_key": "k", "command": "rm x"},
        )
        self.assertEqual(read_state(self.bridge, "local-1")["state"], "waiting")
        self.bridge.handle("post_approval_response", {"session_id": "local-1"})
        self.assertEqual(read_state(self.bridge, "local-1")["state"], "working")

    def test_messaging_platforms_are_hidden_by_default(self):
        self.bridge.handle("pre_llm_call", {"session_id": "feishu-1", "platform": "feishu"})
        self.assertEqual(list(self.bridge.sessions_dir.glob("*.json")), [])
        # 其他表面照写。
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        self.assertTrue((self.bridge.sessions_dir / "local-1.json").exists())

    def test_hidden_platforms_can_be_overridden(self):
        shown = Bridge(
            FakeCtx(),
            self.bridge.sessions_dir,
            now_fn=self.clock.now,
            monotonic_fn=self.clock.mono,
            start_thread=False,
            hidden_platforms=(),
        )
        shown.start()
        shown.handle("pre_llm_call", {"session_id": "feishu-1", "platform": "feishu"})
        self.assertTrue((self.bridge.sessions_dir / "feishu-1.json").exists())

    def test_hidden_surfaces_write_nothing(self):
        for platform in ("cron", "kanban", "subagent"):
            self.bridge.handle(
                "pre_llm_call", {"session_id": f"s-{platform}", "platform": platform}
            )
        self.assertEqual(list(self.bridge.sessions_dir.glob("*.json")), [])

    def test_nested_child_is_marked_and_hidden_by_the_hud(self):
        self.bridge.handle(
            "pre_llm_call",
            {"session_id": "child-1", "platform": "tui", "parent_session_id": "parent-1"},
        )
        self.assertTrue(read_state(self.bridge, "child-1")["nested"])

    def test_subagent_start_marks_the_child_as_a_fallback(self):
        self.bridge.handle("subagent_start", {"parent_session_id": "p", "child_session_id": "c1"})
        self.bridge.handle("pre_llm_call", {"session_id": "c1", "platform": "tui"})
        self.assertTrue(read_state(self.bridge, "c1")["nested"])

    def test_subagent_stop_removes_the_row_and_keeps_the_marker_until_the_ttl(self):
        self.bridge.handle("subagent_start", {"parent_session_id": "p", "child_session_id": "c1"})
        self.bridge.handle("pre_llm_call", {"session_id": "c1", "platform": "tui"})
        self.assertTrue(read_state(self.bridge, "c1")["nested"])

        self.bridge.handle(
            "subagent_stop", {"parent_session_id": "p", "child_session_id": "c1"}
        )
        self.assertFalse(
            (self.bridge.sessions_dir / "c1.json").exists(), "子会话停止后不该把行留到 TTL"
        )
        self.assertNotIn("c1", self.bridge.records)

        # 迟到的收尾事件（不带 parent_session_id）不许凭空建出一行"已完成"。
        self.bridge.handle(
            "on_session_end", {"session_id": "c1", "platform": "tui", "completed": True}
        )
        self.assertFalse(
            (self.bridge.sessions_dir / "c1.json").exists(), "未知会话的收尾事件不许建行"
        )

        # 但隐藏标记还在：迟到后真开一个新回合，写出的行仍须隐藏。
        self.bridge.handle("pre_llm_call", {"session_id": "c1", "platform": "tui"})
        self.assertTrue(read_state(self.bridge, "c1")["nested"], "写回的行仍须隐藏")

    def test_the_nested_marker_expires_after_the_ttl(self):
        self.bridge.handle("subagent_start", {"parent_session_id": "p", "child_session_id": "c1"})
        self.clock.advance(STATE_TTL_SECS + 1)
        self.bridge.maintain()
        self.bridge.handle("pre_llm_call", {"session_id": "c1", "platform": "tui"})
        self.assertFalse(
            read_state(self.bridge, "c1")["nested"], "TTL 之后标记过期，普通会话照常显示"
        )

    def test_merely_opening_a_session_writes_no_row(self):
        # TUI 后端启动/切标签会给"打开但没说话"的会话发 on_session_open。它的标题是空、
        # cwd 是进程目录，挂件只能回落到文件夹名（真机：/home/m → "m"）。不许建行。
        self.bridge.handle(
            "on_session_open",
            {"session_id": "local-open", "platform": "tui", "reason": "create"},
        )
        self.assertFalse((self.bridge.sessions_dir / "local-open.json").exists())

        # 真的开始回合了才建行；那之后打开它照旧刷新（不算新会话）。
        self.bridge.handle("pre_llm_call", {"session_id": "local-open", "platform": "tui"})
        self.assertTrue((self.bridge.sessions_dir / "local-open.json").exists())
        self.clock.advance(5)
        first = read_state(self.bridge, "local-open")["last_event_at"]
        self.bridge.handle("on_session_open", {"session_id": "local-open", "platform": "tui"})
        self.assertEqual(read_state(self.bridge, "local-open")["last_event_at"], int(self.clock.t))
        self.assertGreater(int(self.clock.t), first)

    def test_a_one_shot_turn_leaves_no_row(self):
        original = bridge_mod.is_oneshot_turn
        try:
            # `on_session_open` 在回合作用域之外（实测 finite=None），但它不建行。
            bridge_mod.is_oneshot_turn = lambda: False
            self.bridge.handle(
                "on_session_open", {"session_id": "local-oneshot", "platform": "cli"}
            )
            self.assertFalse((self.bridge.sessions_dir / "local-oneshot.json").exists())

            # 第一条回合内钩子明确判为 oneshot：整段会话都不写。
            bridge_mod.is_oneshot_turn = lambda: True
            self.bridge.handle(
                "pre_llm_call", {"session_id": "local-oneshot", "platform": "cli"}
            )
            self.assertFalse((self.bridge.sessions_dir / "local-oneshot.json").exists())
            self.assertNotIn("local-oneshot", self.bridge.records)

            self.bridge.handle(
                "on_session_end", {"session_id": "local-oneshot", "completed": True}
            )
            self.assertFalse((self.bridge.sessions_dir / "local-oneshot.json").exists())

            # 回合结束后（作用域外）再次 `on_session_open`：依旧不写。
            bridge_mod.is_oneshot_turn = lambda: False
            self.bridge.handle(
                "on_session_open", {"session_id": "local-oneshot", "platform": "cli"}
            )
            self.assertFalse((self.bridge.sessions_dir / "local-oneshot.json").exists())
        finally:
            bridge_mod.is_oneshot_turn = original

    def test_a_regular_cli_turn_is_still_listed(self):
        # 反向对照：oneshot 的判据只对一次性回合成立，普通 CLI 会话不受影响。
        self.bridge.handle("pre_llm_call", {"session_id": "local-cli", "platform": "cli"})
        self.assertFalse(read_state(self.bridge, "local-cli")["nested"])
        self.assertEqual(read_state(self.bridge, "local-cli")["state"], "working")

    def test_session_reset_removes_the_row(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        self.bridge.handle("on_session_reset", {"session_id": "local-1"})
        self.assertFalse((self.bridge.sessions_dir / "local-1.json").exists())

    def test_session_delete_removes_listed_ids_too(self):
        for sid in ("local-1", "local-2"):
            self.bridge.handle("pre_llm_call", {"session_id": sid, "platform": "tui"})
        self.bridge.handle(
            "on_session_delete", {"session_id": "local-1", "deleted_ids": ["local-2"]}
        )
        self.assertEqual(list(self.bridge.sessions_dir.glob("*.json")), [])

    def test_api_usage_supplies_context_tokens_and_limit(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        self.bridge.handle(
            "post_api_request",
            {
                "session_id": "local-1",
                "platform": "tui",
                "context_length": 1_048_576,
                "usage": {"prompt_tokens": 302_702, "total_tokens": 303_000},
            },
        )
        data = read_state(self.bridge, "local-1")
        self.assertEqual(data["context_tokens"], 302_702)
        self.assertEqual(data["context_limit"], 1_048_576)

    def test_api_hook_is_rate_limited_per_session(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        self.clock.m = 10.0
        self.bridge.handle(
            "post_api_request",
            {"session_id": "local-1", "context_length": 100, "usage": {"prompt_tokens": 10}},
        )
        self.assertEqual(read_state(self.bridge, "local-1")["context_tokens"], 10)
        # 200 ms 内第二次：内存更新，但不落盘。
        self.clock.m = 10.1
        self.bridge.handle(
            "post_api_request",
            {"session_id": "local-1", "context_length": 100, "usage": {"prompt_tokens": 20}},
        )
        self.assertEqual(read_state(self.bridge, "local-1")["context_tokens"], 10)
        # 过了 200 ms：落盘。
        self.clock.m = 10.3
        self.bridge.handle(
            "post_api_request",
            {"session_id": "local-1", "context_length": 100, "usage": {"prompt_tokens": 30}},
        )
        self.assertEqual(read_state(self.bridge, "local-1")["context_tokens"], 30)

    def test_maintain_drops_rows_past_the_ttl(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        self.clock.advance(STATE_TTL_SECS + 1)
        self.bridge.maintain()
        self.assertFalse((self.bridge.sessions_dir / "local-1.json").exists())

    def test_maintain_leaves_fresh_rows_and_other_providers_alone(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        foreign = self.bridge.sessions_dir / "claude-1.json"
        foreign.write_text(
            json.dumps({"session_id": "claude-1", "state": "working", "last_event_at": 1}),
            encoding="utf-8",
        )
        self.clock.advance(10)
        self.bridge.maintain()
        self.assertTrue((self.bridge.sessions_dir / "local-1.json").exists())
        self.assertTrue(foreign.exists(), "不属于本桥接的文件绝不能被删")

    def test_heartbeat_carries_the_contract(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        self.bridge.write_heartbeat()
        data = json.loads(
            (self.bridge.sessions_dir.parent / "hermes-bridge.json").read_text(encoding="utf-8")
        )
        self.assertEqual(data["contract"], CONTRACT)
        self.assertEqual(data["sessions"], 1)
        self.assertEqual(data["heartbeat_at"], int(self.clock.t))

    # ---- 对抗性用例（2026-11-30 测试子代理抓到的缺陷，修完钉死） ---------------

    def test_unsafe_session_ids_cannot_escape_the_state_directory(self):
        for bad in ("../escaped", "/abs/escaped", "sub/inside", "..", ".", "a\\b"):
            self.bridge.handle("pre_llm_call", {"session_id": bad, "platform": "cli"})
        # 状态目录里只有合法 id 的文件；目录外一个都不许出现。
        self.assertEqual(list(self.bridge.sessions_dir.glob("*.json")), [])
        self.assertFalse((self.bridge.sessions_dir.parent / "escaped.json").exists())
        self.assertFalse((self.bridge.sessions_dir.parent.parent / "escaped.json").exists())

    def test_deleted_ids_cannot_escape_the_state_directory(self):
        victim = self.bridge.sessions_dir.parent / "victim.json"
        victim.write_text('{"provider":"hermes"}', encoding="utf-8")
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "cli"})
        self.bridge.handle(
            "on_session_delete",
            {"session_id": "local-1", "deleted_ids": ["../victim", "/tmp/x", "local-2"]},
        )
        self.assertTrue(victim.exists(), "越界的 deleted_ids 不许删到目录外")

    def test_a_corrupt_existing_file_does_not_break_start(self):
        bad = self.bridge.sessions_dir / "bad.json"
        bad.write_text(
            '{"session_id":"bad","provider":"hermes","state":"done",'
            '"state_since":"abc","last_event_at":{"x":1}}',
            encoding="utf-8",
        )
        broken = self.bridge.sessions_dir / "notjson.json"
        broken.write_text("{", encoding="utf-8")
        other = Bridge(
            FakeCtx(),
            self.bridge.sessions_dir,
            now_fn=self.clock.now,
            monotonic_fn=self.clock.mono,
            start_thread=False,
        )
        other.start()  # 不许抛异常
        self.assertIn("bad", other.records, "坏字段按 0 归一化后仍可恢复")
        self.assertNotIn("notjson", other.records)

    def test_post_tool_call_refreshes_activity_for_long_turns(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        first = read_state(self.bridge, "local-1")["last_event_at"]
        self.clock.advance(120)
        self.bridge.handle(
            "post_tool_call",
            {"session_id": "local-1", "tool_name": "terminal", "duration_ms": 119_000},
        )
        data = read_state(self.bridge, "local-1")
        self.assertEqual(data["last_event"], "post_tool_call")
        self.assertEqual(data["last_event_at"], int(self.clock.t))
        self.assertGreater(data["last_event_at"], first)
        self.assertEqual(data["state"], "working", "工具调用不改变状态")

    def test_boolean_token_fields_are_ignored(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        self.bridge.handle(
            "post_api_request",
            {
                "session_id": "local-1",
                "context_length": True,
                "usage": {"prompt_tokens": True},
            },
        )
        data = read_state(self.bridge, "local-1")
        self.assertIsNone(data["context_tokens"])
        self.assertIsNone(data["context_limit"])

    def test_the_first_event_gets_a_sane_timer(self):
        # 种子钩子不带状态变化，但新建记录必须把 state_since 定在"现在"。
        self.bridge.handle("on_session_start", {"session_id": "local-1", "platform": "tui"})
        data = read_state(self.bridge, "local-1")
        self.assertEqual(data["state"], "idle")
        self.assertEqual(data["state_since"], int(self.clock.t), "计时不许从 1970 起")

    def test_tool_events_never_create_a_row(self):
        # 2026-12-03 真机：feishu 会话的 post_tool_call 不带 platform，绕过了隐藏过滤，
        # 建出一行无标题、状态恒 idle、cwd 回落到 /home/m 的幻影行（行名 `m`）。
        self.bridge.handle("post_tool_call", {"session_id": "ghost", "tool_name": "terminal"})
        self.bridge.handle("post_llm_call", {"session_id": "ghost"})
        self.bridge.handle("pre_approval_request", {"session_id": "ghost", "session_key": "k"})
        self.assertEqual(list(self.bridge.sessions_dir.glob("*.json")), [])
        self.assertNotIn("ghost", self.bridge.records)

    def test_a_hidden_platform_is_filtered_without_the_platform_field(self):
        # 载荷里没有 platform 时，用 ctx.session_surface() 兜底；feishu 同样被隐藏。
        bridge, ctx, clock, tmp = make_bridge(surface="feishu")
        try:
            bridge.handle("pre_llm_call", {"session_id": "feishu-1"})
            bridge.handle("post_tool_call", {"session_id": "feishu-1", "tool_name": "terminal"})
            self.assertEqual(list(tmp.sessions.glob("*.json")), [])
            self.assertNotIn("feishu-1", bridge.records)
        finally:
            tmp.close()

    def test_the_surface_fallback_rescues_an_event_that_lost_its_platform(self):
        bridge, ctx, clock, tmp = make_bridge(surface="tui")
        try:
            bridge.handle("on_session_start", {"session_id": "local-1"})
            data = json.loads((tmp.sessions / "local-1.json").read_text(encoding="utf-8"))
            self.assertEqual(data["state"], "idle")
            self.assertEqual(data["cwd"], "/mnt/d/work/example", "tui 表面照记 cwd")
        finally:
            tmp.close()

    def test_messaging_sessions_do_not_record_the_process_cwd(self):
        # 即便把 feishu 放出来显示，也不许把网关进程的 /home/m 记成会话目录。
        shown = Bridge(
            FakeCtx("/home/m", surface="feishu"),
            self.bridge.sessions_dir,
            now_fn=self.clock.now,
            monotonic_fn=self.clock.mono,
            start_thread=False,
            hidden_platforms=(),
        )
        shown.start()
        shown.handle("pre_llm_call", {"session_id": "feishu-1", "user_message": "看看进度"})
        data = read_state(shown, "feishu-1")
        self.assertEqual(data["cwd"], "")
        self.assertEqual(data["display_name"], "看看进度")

    def test_an_unresolvable_platform_is_not_hidden(self):
        # 取不到平台时按"未知"处理：多列一行，绝不误藏。
        bridge, ctx, clock, tmp = make_bridge(surface="")
        try:
            bridge.handle("pre_llm_call", {"session_id": "local-1"})
            self.assertTrue((tmp.sessions / "local-1.json").exists())
        finally:
            tmp.close()

    def test_a_new_record_adopts_the_row_another_process_already_wrote(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        self.bridge.handle(
            "on_session_end", {"session_id": "local-1", "platform": "tui", "completed": True}
        )
        # 另一个进程（空记录表）收到了这条会话的回合起点：不许把盘上的 done 覆盖成 idle。
        other = Bridge(
            FakeCtx(),
            self.bridge.sessions_dir,
            now_fn=self.clock.now,
            monotonic_fn=self.clock.mono,
            start_thread=False,
        )
        other.start()
        other.records.clear()
        other.handle("on_session_start", {"session_id": "local-1", "platform": "tui"})
        self.assertEqual(read_state(other, "local-1")["state"], "done")

    def test_a_failed_write_is_retried_by_the_maintenance_pass(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        original = self.bridge._write
        calls = {"n": 0}

        def flaky(rec):
            calls["n"] += 1
            return False if calls["n"] == 1 else original(rec)

        self.bridge._write = flaky
        self.bridge.handle("on_session_end", {"session_id": "local-1", "completed": True})
        self.assertTrue(self.bridge.records["local-1"].needs_write, "失败必须记账")
        self.clock.advance(60)
        self.bridge.maintain()
        self.assertFalse(self.bridge.records["local-1"].needs_write, "维护轮必须重试")
        self.assertEqual(read_state(self.bridge, "local-1")["state"], "done")

    def test_a_stale_tmp_file_is_cleaned_up(self):
        import os

        tmp = self.bridge.sessions_dir / "stale.json.1.2.tmp"
        tmp.write_text("{}", encoding="utf-8")
        old = self.clock.now() - 3600
        os.utime(tmp, (old, old))
        self.bridge.maintain()
        self.assertFalse(tmp.exists())

    def test_a_string_false_is_not_treated_as_interrupted(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        self.bridge.handle(
            "on_session_end",
            {"session_id": "local-1", "interrupted": "false", "completed": True},
        )
        self.assertEqual(read_state(self.bridge, "local-1")["state"], "done")

    def test_reload_adopts_only_hermes_rows(self):
        self.bridge.handle("pre_llm_call", {"session_id": "local-1", "platform": "tui"})
        (self.bridge.sessions_dir / "claude-1.json").write_text(
            json.dumps({"session_id": "claude-1", "state": "working"}), encoding="utf-8"
        )
        other = Bridge(
            FakeCtx(),
            self.bridge.sessions_dir,
            now_fn=self.clock.now,
            monotonic_fn=self.clock.mono,
            start_thread=False,
        )
        other.start()
        self.assertIn("local-1", other.records)
        self.assertNotIn("claude-1", other.records)


class RecordTest(unittest.TestCase):
    def test_record_round_trip(self):
        data = {
            "session_id": "local-1",
            "cwd": "/w",
            "display_name": "标题",
            "state": "done",
            "state_since": 5,
            "last_event": "on_session_end",
            "last_event_at": 6,
            "nested": True,
            "context_tokens": 7,
            "context_limit": 8,
        }
        rec = record_from_json(data)
        self.assertIsNotNone(rec)
        self.assertEqual(rec.as_json()["display_name"], "标题")
        self.assertTrue(rec.as_json()["nested"])
        self.assertIsNone(record_from_json({"cwd": "/w"}))


if __name__ == "__main__":
    unittest.main()
