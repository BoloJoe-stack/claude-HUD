"""claude-hud Hermes bridge — pure logic and runtime glue.

The HUD is a read-only consumer of `%APPDATA%\\claude-hud\\sessions\\*.json`; this
module subscribes to Hermes plugin hooks and writes the same file format with
``provider: "hermes"`` (contract: docs/hermes桥接-方案-2026-11-30.md §4).

Design constraints:
  * never raise into Hermes (a hook callback that raises is logged and skipped by
    Hermes, but a slow one would still delay the turn);
  * never write outside the HUD state directory and the bridge log;
  * state is per session and only `state_since` matters to the HUD's timer, so a
    state value that did not change must not refresh it.
"""

from __future__ import annotations

import json
import os
import re
import threading
import time
import unicodedata
from pathlib import Path
from typing import Any, Callable, Iterable, Optional

CONTRACT = 1
PLUGIN_VERSION = "1.0.5"

#: State files older than this are removed by the maintenance thread. A finished
#: turn stays visible for half an hour — long enough to notice, short enough that
#: an idle bridge does not accumulate rows.
STATE_TTL_SECS = 30 * 60
HEARTBEAT_EVERY_SECS = 15
MAINTAIN_EVERY_SECS = 60
WRITE_GAP_MS = 200
LOG_MAX_BYTES = 256 * 1024

#: Hermes surfaces that must not produce HUD rows: background machinery rather
#: than conversations a person is watching.
HIDDEN_SURFACES = frozenset({"cron", "kanban", "subagent", "internal", "system"})

#: Messaging platforms hidden by default (user 2026-11-30: the IM conversation
#: should not appear on the HUD). Override with `"hidden_platforms": []` in the
#: plugin's config.json to show them, or list more platform names to hide.
DEFAULT_HIDDEN_PLATFORMS = ("feishu",)

#: Events that mean "a turn is running".
WORKING_HOOKS = frozenset({"pre_llm_call"})
#: Events that mean "a person has to answer something".
WAITING_HOOKS = frozenset({"pre_approval_request", "on_human_input_request"})
#: Events that end that wait.
RESUME_HOOKS = frozenset({"post_approval_response", "on_human_input_resolved"})
#: Events that create a row before anything has happened.
SEED_HOOKS = frozenset({"on_session_start", "on_session_open"})
#: Events that remove the row.
DELETE_HOOKS = frozenset({"on_session_reset", "on_session_finalize", "on_session_delete"})

#: 只有这些钩子可以**建行**（给未知 `session_id` 新建记录）。
#:
#: 2026-12-03 真机根因：Hermes 的钩子载荷里**只有一部分带 `platform`**
#: （`pre_llm_call` / `on_session_start` / `on_session_end` / `post_api_request` /
#: `post_llm_call` 带；`post_tool_call` 与审批钩子不带，见 `model_tools.py` 的
#: `_CallIds` 与 `_fire_approval_hook`）。原先"任何事件都能建行"，于是被
#: `hidden_platforms` 隐藏的 IM 会话（`feishu`）每跑一次工具就建出一行：无标题、`cwd` 回落成
#: 网关终端目录（`/home/m` → 行名 `m`）、状态恒 `idle`（能改成 `working` 的
#: `pre_llm_call` 带 platform 被过滤掉了）。这条规则把"存在性"只交给真正的回合起点。
CREATING_HOOKS = frozenset({"pre_llm_call", "on_session_start"})

#: 只有这些表面有"会话自己的工作目录"。消息平台与未知表面的 `ctx.session_cwd()`
#: 会回落到 profile 的终端目录（网关进程的 `/home/m`），写进 `cwd` 会让 HUD 的
#: 无标题回落显示成 `m`。
LOCAL_SURFACES = frozenset({"cli", "tui", "desktop", "acp"})


HOOKS = (
    "pre_llm_call",
    "post_llm_call",
    "post_tool_call",
    "on_session_start",
    "on_session_open",
    "on_session_end",
    "on_session_finalize",
    "on_session_reset",
    "on_session_delete",
    "pre_approval_request",
    "post_approval_response",
    "on_human_input_request",
    "on_human_input_resolved",
    "subagent_start",
    "subagent_stop",
    "post_api_request",
)


#: 状态文件名只允许这些字符。`session_id` 直接拼进文件名，必须挡住 `..`、`/`、
#: 绝对路径与 NUL —— 否则一个被篡改/异常的事件就能写到状态目录之外（2026-11-30
#: 对抗测试抓到的越界写与越界删）。Hermes 的真实 id 形如 `local-<hex>` /
#: `YYYYMMDD_HHMMSS_<hex>`，都落在这个集合内。
_SAFE_ID = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")


def safe_id(value: Any) -> Optional[str]:
    """返回可安全用作文件名的 session id，否则 None（调用方丢弃该事件）。"""
    if not isinstance(value, str):
        return None
    return value if _SAFE_ID.match(value) else None


def _as_int(value: Any, default: int = 0) -> int:
    """只接受真整数；`True`/`False` 是 `int` 的子类，必须排除（否则写成 JSON true）。"""
    if isinstance(value, int) and not isinstance(value, bool):
        return value
    return default


def _as_opt_int(value: Any) -> Optional[int]:
    if isinstance(value, int) and not isinstance(value, bool):
        return value
    return None


def _display_width(text: str) -> int:
    """Half-width units: CJK / full-width characters count as two."""
    return sum(
        2 if unicodedata.east_asian_width(ch) in ("W", "F", "A") else 1 for ch in text
    )


def simplify_title(text: Any, max_units: int = 30) -> Optional[str]:
    """Turn the first user message into a row name.

    Same job as the HUD's own `simplify_title` for Claude transcripts: drop links,
    keep the first line, cap the width. Returns None when nothing usable remains
    (the HUD then falls back to the folder name).
    """
    if not isinstance(text, str) or not text.strip():
        return None

    line = text.strip().splitlines()[0]
    # Markdown link -> its text; then bare URLs.
    line = re.sub(r"\[([^\]]*)\]\([^)]*\)", r"\1", line)
    line = re.sub(r"https?://\S+", "", line)
    line = re.sub(r"\s+", " ", line).strip(" \t-—·:：")
    if not line:
        return None
    out: list[str] = []
    used = 0
    for ch in line:
        w = 2 if unicodedata.east_asian_width(ch) in ("W", "F", "A") else 1
        if used + w > max_units:
            return "".join(out).rstrip() + "…"
        out.append(ch)
        used += w
    return "".join(out)


def is_oneshot_turn() -> bool:
    """当前钩子所在的回合是不是一次性运行（`hermes -z` / `chat -q` / `--oneshot`）。

    Hermes 把这件事存成会话行的 `created_source='oneshot'`，钩子载荷里看不见：
    `platform` 被 `session_policy.SURFACES` 映射成 `cli`，与真正的终端会话同名。
    唯一可靠的同进程判据是**回合作用域里的 finite 标记**（2026-11-30 探针实测：
    `on_session_start` / `pre_llm_call` / `post_api_request` / `post_llm_call` /
    `on_session_end` 全为 `True`，只有 `on_session_open` 在作用域之外）。

    网关路径读 `gateway.session_finite`；经典 CLI 路径退回启动器设的环境变量。
    两处都是尽力而为：取不到就按普通回合处理 —— **多列一行，绝不误藏真会话**。
    """
    try:
        from gateway.session_finite import finite_turn_required

        if finite_turn_required() is True:
            return True
    except Exception:  # noqa: BLE001 - 内部模块改名/移走都不许影响主流程
        pass
    return os.environ.get("HERMES_SINGLE_QUERY_SESSION") == "1"


def state_for_hook(hook: str, kw: dict, current: str) -> Optional[str]:
    """Map a hook to a HUD state value, or None when the hook does not change it.

    `on_session_end` is the authoritative turn boundary. `agent_loop_stopped` is
    deliberately not subscribed: its payload carries `session_key`, not the
    `session_id` this contract keys rows by, and the interrupted path already
    emits `on_session_end(interrupted=True)`.
    """
    if hook in WORKING_HOOKS:
        return "working"
    if hook in WAITING_HOOKS:
        return "waiting"
    if hook in RESUME_HOOKS:
        return "working"
    if hook in SEED_HOOKS:
        return "idle" if current in ("", "idle") else current
    if hook == "on_session_end":
        # 只认真正的 `True`：字符串 "false" 是真值，会把正常结束误判成被打断。
        if kw.get("interrupted") is True:
            return "interrupted"
        if kw.get("completed") is True:
            return "done"
        return "error"
    return None


class Record:
    __slots__ = (
        "session_id",
        "cwd",
        "display_name",
        "state",
        "state_since",
        "last_event",
        "last_event_at",
        "nested",
        "context_tokens",
        "context_limit",
        "dirty_at",
        "needs_write",
    )

    def __init__(self, session_id: str):
        self.session_id = session_id
        self.cwd = ""
        self.display_name: Optional[str] = None
        self.state = "idle"
        self.state_since = 0
        self.last_event = ""
        self.last_event_at = 0
        self.nested = False
        self.context_tokens: Optional[int] = None
        self.context_limit: Optional[int] = None
        #: monotonic ms of the last time this record was written.
        self.dirty_at = 0
        #: a previous write failed; retry from the maintenance thread.
        self.needs_write = False

    def as_json(self) -> dict:
        return {
            "session_id": self.session_id,
            "cwd": self.cwd,
            "display_name": self.display_name,
            "provider": "hermes",
            "state": self.state,
            "state_since": int(self.state_since),
            "last_event": self.last_event,
            "last_event_at": int(self.last_event_at),
            "nested": self.nested,
            "context_tokens": self.context_tokens,
            "context_limit": self.context_limit,
            "transcript_path": None,
            "claude_pid": None,
            "claude_start": None,
            "last_assistant_message": None,
            "notification_message": None,
            "transcript_offset": 0,
        }


def record_from_json(data: dict) -> Optional[Record]:
    sid = data.get("session_id")
    if not isinstance(sid, str) or not sid:
        return None
    r = Record(sid)
    r.cwd = data.get("cwd") if isinstance(data.get("cwd"), str) else ""
    dn = data.get("display_name")
    r.display_name = dn if isinstance(dn, str) and dn else None
    state = data.get("state")
    r.state = state if isinstance(state, str) and state else "idle"
    # 逐字段类型校验：一个手工写坏/旧版本写坏的文件不许让 `register(ctx)` 崩掉，
    # 也不许把坏类型原样写回（HUD 的 serde 会因此整行丢弃）。
    r.state_since = max(0, _as_int(data.get("state_since")))
    event = data.get("last_event")
    r.last_event = event if isinstance(event, str) else ""
    r.last_event_at = max(0, _as_int(data.get("last_event_at")))
    r.nested = data.get("nested") is True
    r.context_tokens = _as_opt_int(data.get("context_tokens"))
    r.context_limit = _as_opt_int(data.get("context_limit"))
    return r


def load_plugin_config(plugin_dir: Optional[Path] = None) -> dict:
    """The `config.json` written by the installer; empty dict when absent/broken."""
    base = plugin_dir or Path(__file__).resolve().parent
    try:
        data = json.loads((base / "config.json").read_text(encoding="utf-8"))
    except Exception:
        return {}
    return data if isinstance(data, dict) else {}


def resolve_sessions_dir(plugin_dir: Optional[Path] = None) -> Optional[Path]:
    """Where the HUD keeps its state files.

    Order: `CLAUDE_HUD_SESSIONS_DIR` (the HUD's own test override) -> the
    `config.json` next to this file (written by the installer) -> None, which
    disables the bridge with a logged reason. Never guessed: a wrong path would
    silently write rows nobody reads.
    """
    env = os.environ.get("CLAUDE_HUD_SESSIONS_DIR")
    if env:
        return Path(env)
    value = load_plugin_config(plugin_dir).get("sessions_dir")
    return Path(value) if isinstance(value, str) and value else None


class Bridge:
    """One bridge instance per Hermes process."""

    def __init__(
        self,
        ctx: Any,
        sessions_dir: Optional[Path] = None,
        *,
        now_fn: Callable[[], float] = time.time,
        monotonic_fn: Callable[[], float] = time.monotonic,
        start_thread: bool = True,
        hidden_platforms: Optional[Iterable[str]] = None,
    ):
        self.ctx = ctx
        self.sessions_dir = sessions_dir or resolve_sessions_dir()
        if hidden_platforms is None:
            configured = load_plugin_config().get(
                "hidden_platforms", DEFAULT_HIDDEN_PLATFORMS
            )
            hidden_platforms = (
                configured
                if isinstance(configured, (list, tuple, set, frozenset))
                else DEFAULT_HIDDEN_PLATFORMS
            )
        self.hidden_platforms = frozenset(
            item for item in hidden_platforms if isinstance(item, str)
        )
        self.now = now_fn
        self.monotonic = monotonic_fn
        self.records: dict[str, Record] = {}
        self._lock = threading.RLock()
        #: 子会话 id -> 最后一次被记下的时刻。值是字典而不是集合：`subagent_stop` 之后
        #: 还要留它一段（挡迟到的收尾事件），到 TTL 由维护线程回收。
        self._nested_ids: dict[str, float] = {}
        #: 已确认的一次性回合（`hermes -z` / `chat -q`）会话 id。它们的 `platform` 也是
        #: `cli`，只能靠回合作用域的 finite 标记认出；认出来之后整段会话都不写行。
        self._oneshot_ids: set[str] = set()
        self._last_heartbeat = 0.0
        self._last_maintain = 0.0
        self._thread: Optional[threading.Thread] = None
        self._start_thread = start_thread
        self._writes = 0

    # ---- 生命周期 ---------------------------------------------------------

    @property
    def enabled(self) -> bool:
        return self.sessions_dir is not None

    def start(self) -> None:
        if not self.enabled:
            self.log("未配置 sessions_dir，桥接停用（config.json 缺失或无效）")
            return
        try:
            self.sessions_dir.mkdir(parents=True, exist_ok=True)
        except Exception as exc:  # noqa: BLE001
            self.log(f"创建状态目录失败，桥接停用：{exc}")
            self.sessions_dir = None
            return
        try:
            self.load_existing()
        except Exception as exc:  # noqa: BLE001 - 恢复失败也要继续注册钩子
            self.log(f"恢复旧状态失败：{exc}")
        for hook in HOOKS:
            try:
                self.ctx.register_hook(hook, self._make_handler(hook))
            except Exception as exc:  # noqa: BLE001
                self.log(f"注册钩子 {hook} 失败：{exc}")
        if self._start_thread:
            self._thread = threading.Thread(
                target=self._maintain_loop, name="claude-hud-hermes-bridge", daemon=True
            )
            self._thread.start()
        self.log(f"桥接已启动 v{PLUGIN_VERSION}：恢复 {len(self.records)} 个会话")

    def _make_handler(self, hook: str):
        def handler(**kwargs: Any) -> None:
            try:
                self.handle(hook, kwargs)
            except Exception:  # noqa: BLE001
                pass

        return handler

    def _maintain_loop(self) -> None:
        while True:
            time.sleep(1.0)
            try:
                mono = self.monotonic()
                if mono - self._last_heartbeat >= HEARTBEAT_EVERY_SECS:
                    self._last_heartbeat = mono
                    self.write_heartbeat()
                if mono - self._last_maintain >= MAINTAIN_EVERY_SECS:
                    self._last_maintain = mono
                    self.maintain()
            except Exception:  # noqa: BLE001
                pass

    # ---- 事件 -------------------------------------------------------------

    def handle(self, hook: str, kw: dict) -> None:
        if not self.enabled:
            return
        # The subagent hooks carry the child id instead of `session_id`; they only
        # maintain the nested marker, so they run before the row lookup.
        if hook == "subagent_start":
            child = kw.get("child_session_id")
            if isinstance(child, str) and child:
                with self._lock:
                    self._nested_ids[child] = self.now()
            return
        if hook == "subagent_stop":
            child = kw.get("child_session_id") or kw.get("child_subagent_id")
            if isinstance(child, str) and child:
                with self._lock:
                    # 子会话不是对话：停止之后那一行没有意义，直接删掉（原来它会以
                    # `nested: true` 在盘上留到 TTL）。隐藏标记反过来要**留到 TTL** ——
                    # 收尾事件可能晚到、且不一定带 `parent_session_id`，没有标记就会
                    # 冒出一行"已完成"的子代理会话。
                    self._nested_ids[child] = self.now()
                    self.records.pop(child, None)
                    self._delete_file(child)
            return

        sid = safe_id(kw.get("session_id"))
        if sid is None:
            return
        platform = self._platform(kw)
        # 空串 = 这个钩子既没带 `platform`、`ctx.session_surface()` 也取不到（在回合
        # 作用域之外）。此时**不隐藏** —— 宁可多列一行，不可把真会话藏起来。
        if platform and (
            platform in HIDDEN_SURFACES or platform in self.hidden_platforms
        ):
            return

        # 只是"被打开"不算在跑。`on_session_open` 在 TUI 后端启动、切标签、恢复上次会话时
        # 都会触发，包括 `message_count=0` 的空会话（2026-11-30 真机：一个从没说过话的
        # TUI 会话在 HUD 上挂了一行「待命」，没有标题、名字回落到 `/home/m` → `m`）。
        # 已有行照旧刷新（读旧会话也算一次活动），没有行就等第一条回合事件再建 ——
        # `on_session_start` / `pre_llm_call` 距它只有几毫秒，不会漏掉真正开始的回合。
        if hook == "on_session_open" and sid not in self.records:
            return

        # 一次性运行（`hermes -z` / `chat -q`）：`platform` 同样是 `cli`，只能靠回合
        # 作用域的 finite 标记区分。`on_session_open` 先于回合执行（不在作用域内），
        # 可能已经写了一行种子，所以这里不是"跳过"，而是**把已有的行删掉**。
        if platform == "cli" and is_oneshot_turn():
            with self._lock:
                if hook in DELETE_HOOKS:
                    self._oneshot_ids.discard(sid)
                else:
                    self._oneshot_ids.add(sid)
                self.records.pop(sid, None)
                self._delete_file(sid)
            return
        if sid in self._oneshot_ids:
            if hook in DELETE_HOOKS:
                with self._lock:
                    self._oneshot_ids.discard(sid)
            return

        now = self.now()

        if hook in DELETE_HOOKS:
            ids = [sid]
            extra = kw.get("deleted_ids")
            if isinstance(extra, (list, tuple)):
                ids.extend(x for x in (safe_id(v) for v in extra) if x)
            with self._lock:
                for one in ids:
                    self.records.pop(one, None)
                    self._delete_file(one)
            return

        parent = kw.get("parent_session_id") or kw.get("parent")
        nested = bool(parent) and str(parent) != sid

        with self._lock:
            rec = self.records.get(sid)
            if rec is None:
                # 未知会话：只有回合起点类钩子可以建行。`post_tool_call` 等事件
                # 不足以证明"这是一次真回合"，建行会造出无标题的幻影行（2026-12-03）。
                if hook not in CREATING_HOOKS:
                    return
                # 先认领盘上已有的行：同一会话可能由另一个 Hermes 进程（网关 / 面板
                # 宿主）写过，直接新建会把它覆盖成默认的 `idle`。
                rec = self._adopt_or_new(sid)
                # 新记录从"现在"起算 idle：否则首个事件若不是状态事件
                # （post_api_request / post_tool_call），HUD 会显示约 56 年的计时。
                if rec.state_since == 0:
                    rec.state_since = int(now)
                self.records[sid] = rec
            changed = False

            if nested:
                rec.nested = True
            if sid in self._nested_ids:
                rec.nested = True
                self._nested_ids[sid] = now

            # 只给有自己工作目录的表面记 cwd。消息平台的 `ctx.session_cwd()` 回落到
            # 网关进程的终端目录（真机：`/home/m`），记下来只会让 HUD 的无标题回落
            # 显示成 `m`。
            if platform in LOCAL_SURFACES:
                cwd = self._session_cwd()
                if cwd and not rec.cwd:
                    rec.cwd = cwd

            if hook == "pre_llm_call":
                name = simplify_title(kw.get("user_message"))
                if name and not rec.display_name:
                    rec.display_name = name

            if hook == "post_api_request":
                usage = kw.get("usage")
                if isinstance(usage, dict):
                    tokens = _as_opt_int(usage.get("prompt_tokens"))
                    if tokens is not None and tokens >= 0:
                        rec.context_tokens = tokens
                limit = _as_opt_int(kw.get("context_length"))
                if limit is not None and limit > 0:
                    rec.context_limit = limit

            new_state = state_for_hook(hook, kw, rec.state)
            # `state_since == 0` is an unsaved/new record: seed it too, otherwise the
            # HUD would show a timer measured from 1970.
            if new_state is not None and (new_state != rec.state or rec.state_since == 0):
                rec.state = new_state
                rec.state_since = now
                changed = True

            rec.last_event = hook
            rec.last_event_at = int(now)

            # Writes: state changes are immediate; the high-frequency API hook is
            # rate limited per session so a long turn does not hammer the disk.
            force = changed or rec.dirty_at == 0 or hook != "post_api_request"
            mono_ms = int(self.monotonic() * 1000)
            if force or mono_ms - rec.dirty_at >= WRITE_GAP_MS:
                if self._write(rec):
                    rec.dirty_at = mono_ms
                    rec.needs_write = False
                else:
                    # 终态写失败（别的进程带着不共享删除的句柄打开着文件等）不能丢：
                    # 维护线程会重试，否则 HUD 会一直停在旧状态直到 TTL。
                    rec.needs_write = True

    # ---- 文件 -------------------------------------------------------------

    def _target(self, session_id: str) -> Path:
        return self.sessions_dir / f"{session_id}.json"

    def _write(self, rec: Record) -> bool:
        target = self._target(rec.session_id)
        tmp = target.with_name(
            f"{target.name}.{os.getpid()}.{threading.get_ident()}.tmp"
        )
        try:
            tmp.write_text(
                json.dumps(rec.as_json(), ensure_ascii=False, indent=2), encoding="utf-8"
            )
            os.replace(tmp, target)
            self._writes += 1
            return True
        except Exception as exc:  # noqa: BLE001
            self.log(f"写状态文件失败 {target.name}：{exc}")
            try:
                tmp.unlink(missing_ok=True)
            except Exception:  # noqa: BLE001
                pass
            return False

    def _delete_file(self, session_id: str) -> None:
        try:
            self._target(session_id).unlink(missing_ok=True)
        except Exception:  # noqa: BLE001
            pass

    def load_existing(self) -> None:
        """Adopt rows written before a gateway/plugin reload (same process family)."""
        try:
            entries = list(self.sessions_dir.glob("*.json"))
        except Exception:  # noqa: BLE001
            return
        for path in entries:
            try:
                data = json.loads(path.read_text(encoding="utf-8"))
                if not isinstance(data, dict) or data.get("provider") != "hermes":
                    continue
                rec = record_from_json(data)
            except Exception:  # noqa: BLE001 - 一个坏文件不许拖垮整个插件
                continue
            if rec is not None:
                self.records[rec.session_id] = rec

    def maintain(self) -> None:
        """Drop records and files that have been silent past the TTL; retry failed writes."""
        if not self.enabled:
            return
        cutoff = int(self.now()) - STATE_TTL_SECS
        mono_ms = int(self.monotonic() * 1000)
        with self._lock:
            for sid, rec in list(self.records.items()):
                if rec.last_event_at and rec.last_event_at < cutoff:
                    self.records.pop(sid, None)
                    self._delete_file(sid)
                elif rec.needs_write and self._write(rec):
                    rec.needs_write = False
                    rec.dirty_at = mono_ms
            # 子会话的隐藏标记留到 TTL：期间迟到的收尾事件仍然不会写出可见行。
            for child, seen in list(self._nested_ids.items()):
                if seen < cutoff:
                    self._nested_ids.pop(child, None)
            # oneshot 的 id 只用来挡迟到的非回合事件（例如再次 `on_session_open`）；
            # 会话早已结束，攒太多没有意义。超上限就整批忘掉 —— 代价是极旧的
            # oneshot 会话若再被打开会显示一行，可接受（真实场景是几分钟内的事）。
            if len(self._oneshot_ids) > 4096:
                self._oneshot_ids.clear()
        # Files not in memory (written by another process, or before a reload):
        # delete only our own provider's files, and only when their content says
        # they are stale. The re-check and the unlink happen **under the lock** so
        # a concurrent write in this process cannot slip in between them.
        try:
            entries = list(self.sessions_dir.glob("*.json"))
        except Exception:  # noqa: BLE001
            return
        for path in entries:
            try:
                data = json.loads(path.read_text(encoding="utf-8"))
                if not isinstance(data, dict) or data.get("provider") != "hermes":
                    continue
                at = _as_opt_int(data.get("last_event_at"))
                sid = data.get("session_id")
            except Exception:  # noqa: BLE001
                continue
            if at is None or at >= cutoff or not isinstance(sid, str):
                continue
            with self._lock:
                live = self.records.get(sid)
                if live is not None and live.last_event_at >= cutoff:
                    continue  # 刚被写活了，别删
                self.records.pop(sid, None)
                try:
                    path.unlink(missing_ok=True)
                except Exception:  # noqa: BLE001
                    pass
        # 崩溃在 "写 tmp / rename" 之间会留下残骸；正常路径不产生。
        try:
            now = self.now()
            for path in self.sessions_dir.glob("*.tmp"):
                try:
                    if now - path.stat().st_mtime > 600:
                        path.unlink(missing_ok=True)
                except Exception:  # noqa: BLE001
                    pass
        except Exception:  # noqa: BLE001
            pass

    def write_heartbeat(self) -> None:
        if not self.enabled:
            return
        heartbeat = self.sessions_dir.parent / "hermes-bridge.json"
        tmp = heartbeat.with_name(
            f"{heartbeat.name}.{os.getpid()}.{threading.get_ident()}.tmp"
        )
        # 多进程（网关 + 短命 CLI）各写一份，后写者胜出 ⇒ `pid` 与 `sessions`
        # 会来回跳。HUD 与 doctor 只认 `contract` / `heartbeat_at`，`sessions`
        # 是"这个写者自己看到的行数"，**不可作为全局读数**（2026-11-30 验收实测）。
        payload = {
            "contract": CONTRACT,
            "version": PLUGIN_VERSION,
            "pid": os.getpid(),
            "heartbeat_at": int(self.now()),
            "sessions": len(self.records),
        }
        try:
            tmp.write_text(json.dumps(payload), encoding="utf-8")
            os.replace(tmp, heartbeat)
        except Exception as exc:  # noqa: BLE001
            self.log(f"写心跳失败：{exc}")
            try:
                tmp.unlink(missing_ok=True)
            except Exception:  # noqa: BLE001
                pass

    # ---- 辅助 -------------------------------------------------------------

    def _platform(self, kw: dict) -> str:
        """钩子所属平台：载荷字段优先，缺失时问 `ctx.session_surface()`。

        `post_tool_call` 与审批钩子的载荷里没有 `platform`（2026-12-03 在 Hermes
        0.23.4 源码里逐处核对过），而它们确实在某个会话的回合里执行 ——
        `ctx.session_surface()` 能给出同一个答案（`feishu` / `tui` / `cli` …）。
        两者都取不到时返回空串，调用方按"未知"处理（不隐藏）。
        """
        raw = kw.get("platform")
        if isinstance(raw, str) and raw:
            return raw
        try:
            surface = self.ctx.session_surface()
        except Exception:  # noqa: BLE001 - 老版本/隔离宿主没有这个方法
            return ""
        return surface if isinstance(surface, str) else ""

    def _adopt_or_new(self, session_id: str) -> Record:
        """建行前先认领盘上已有的记录（同一会话可能被另一个 Hermes 进程写过）。"""
        try:
            data = json.loads(
                self._target(session_id).read_text(encoding="utf-8")
            )
            if isinstance(data, dict) and data.get("provider") == "hermes":
                rec = record_from_json(data)
                if rec is not None and rec.session_id == session_id:
                    return rec
        except Exception:  # noqa: BLE001 - 读不到/坏文件都按"没有旧记录"处理
            pass
        return Record(session_id)

    def _session_cwd(self) -> str:
        try:
            return str(self.ctx.session_cwd() or "")
        except Exception:  # noqa: BLE001
            return ""

    def log(self, message: str) -> None:
        if not self.enabled:
            return
        path = self.sessions_dir.parent / "hermes-bridge.log"
        line = f"[{time.strftime('%Y-%m-%dT%H:%M:%S')}] {message}\n"
        try:
            if path.exists() and path.stat().st_size > LOG_MAX_BYTES:
                rotated = path.with_suffix(".log.1")
                os.replace(path, rotated)
            with open(path, "a", encoding="utf-8") as fh:
                fh.write(line)
        except Exception:  # noqa: BLE001
            pass


__all__ = [
    "Bridge",
    "CONTRACT",
    "HIDDEN_SURFACES",
    "is_oneshot_turn",
    "PLUGIN_VERSION",
    "STATE_TTL_SECS",
    "record_from_json",
    "resolve_sessions_dir",
    "simplify_title",
    "state_for_hook",
]
