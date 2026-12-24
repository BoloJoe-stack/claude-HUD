# 回传：ticket 05 交互与改名

- 改前 revision：`522fbdd`（ticket 04 验收提交）
- 改后 revision：`dac011ae911c3210af63698692b6973272973268`

## 结构计数

- 变更文件数：2（修改 `src/native.rs`、`src/ui.rs`；未新增模块）
  - `src/native.rs`：+279/−10 行——原生 `EDIT` 顶层小窗 `RenameEdit`（创建/定位/取文/跟随/销毁 + HFONT）、消息泵拦截 Enter/Esc/失焦并记标志、WM_KILLFOCUS 等常量与 FFI、`WM_CAPTURECHANGED` 仅在物理左键仍按下时记捕获丢失
  - `src/ui.rs`：+499/−12 行——`ClickState`/`ClickOutcome`/`classify_click`/`double_click_window_secs`、`RenameEditState`、`RenameCommit`/`commit_rename_text`、`edit_rect_px`、`RowHit` 新增 `name_rect`/`display_name`、`RowDrawOut` 新增 `name_rect`、`App::{enter_rename, cancel_rename, commit_rename}`、`on_release` 点击分类、`on_press`/`on_mouse_move` 协调、`render` 改名占位/跟随/行消失取消、主循环消费改名消息；`PressState.since` + `BUTTON_FALLBACK_GRACE_SECS=0.2`
- 依赖未改（仍只有 chrono / serde / serde_json）
- 测试总数：`cargo test --release --offline` = **352 bin + 2 e2e** 全绿（ticket 04 为 344+2，本票 +8）
  - 新增：`click_sequence_classifies_single_double_and_triple_on_the_same_row`、`double_click_window_comes_from_the_system_setting_with_a_sane_fallback`、`row_hit_name_rect_sits_in_the_name_slot_with_minimum_sixty_points`、`edge_band_presses_are_resize_not_row_clicks`、`edit_rect_px_converts_panel_origin_and_ppp`、`commit_rename_writes_names_json_atomically_and_blank_restores_default`、`commit_rename_unchanged_does_not_touch_disk`、`names_override_takes_effect_in_the_next_frame_layout`
- 编译警告：**20 条**（ticket 04 为 24 条，减少 4 条；均为既有的未接回/预留项：`window::set_region` 等 rgn FFI、`geom` 预留辅助、`view` 不渲染字段、`cursor::double_click_*` 之外的部分保留项等；无新增未知警告）

## 关键旧串残留

`grep -rnE "eframe|egui|wgpu|glow|winit|raw_window_handle" src Cargo.toml`：共 **62 行**，全部在注释/文档说明里（`Cargo.toml`、`Cargo.lock` 均 0 命中；唯一"代码行带注释"是 `src/ui.rs` 的 `post_wake(hwnd); // …替代 egui 重绘请求`）。

## 改动文件清单

- `src/native.rs`
  - `RenameEdit::open(client_x, client_y, client_w, client_h, text, face, font_px, topmost)`：以系统 `EDIT` 类创建 `WS_POPUP | WS_BORDER | ES_LEFT | ES_AUTOHSCROLL | WS_VISIBLE` 顶层小窗（`WS_EX_TOOLWINDOW`，置顶时加 `WS_EX_TOPMOST`）；`AdjustWindowRectEx` 换外框；`WM_SETFONT`（中文字体面 + `NAME_SIZE*ppp` 像素 HFONT）、`SetWindowTextW` 预填、`ShowWindow(SW_SHOW)` + `SetForegroundWindow` + `SetFocus`、`EM_SETSEL(-1,-1)` 光标置尾
  - `RenameEdit::text()`（同进程 `GetWindowTextLengthW`/`GetWindowTextW`）、`reposition(...)`（`SetWindowPos` 跟随会名槽位）、`Drop`（`DestroyWindow` + `DeleteObject(font)` + 清静态句柄与标志）
  - `pump_message`：编辑框为目标时拦截 `WM_KEYDOWN VK_RETURN/VK_ESCAPE`（置 `RENAME_COMMIT/RENAME_CANCEL` 并跳过 `TranslateMessage`/分发），吞掉残留 `WM_CHAR 13/27`，`WM_KILLFOCUS` 记 `RENAME_BLURRED` 后照常分发；`take_rename_commit/cancel/blurred`
  - `WM_CAPTURECHANGED` 改为仅在 `cursor::left_button_down()` 为真时记捕获丢失（物理键已抬起的正常松开/合成消息不再被误判）
- `src/ui.rs`
  - 点击序列：`ClickState{session_id, at, count}` + `classify_click(纯函数)`；`on_release` 仅在 `!armed && DragKind::Move` 时用释放点命中 `RowHit.rect` → 单击写 `row single click id=…`（并维护序列）、双击 `dbl=true tri=false` / 三击 `dbl=false tri=true` 进入改名；进入改名后清序列；`on_mouse_move` 越过拖动阈值 armed 时清序列；双击窗口 = `cursor::double_click_ms()` 经 `clamp_double_click_secs` 夹取（取不到 0.5s）
  - 行命中：`RowHit` 增 `name_rect`（x=内容左+色块+8、y 居中于会名行、宽=`name_budget.max(60)`、高=会名行高）与 `display_name`（当前显示全名）；`draw_row_layout` 中改名缓冲文本按 `budget.max(60)` 截断防溢出
  - 改名状态机：`enter_rename`（写 `row rename entry id=… dbl=… tri=…`、写 `rename edit open id=… rect=… font_px=…`、失败写 `rename open failed: …`）→ `RenameEditState{session_id, original, edit, last_rect}`；`cancel_rename(reason)` 写 `rename cancelled id=… reason=…`；`commit_rename`：同原名不写盘，否则写 `rename commit id=… chars=… dir=…` 并调 `commit_rename_text`（`names::load_from` → `names::set` → `names::save_to` 原子写；日志 `rename saved` / `改名写盘失败：…` / `rename set returned false`）；空/全空白经 `names::normalize` 删除覆盖恢复默认
  - 取消条件：Esc（`reason=escape`）、EDIT 失焦（`reason=focus lost`）、面板按下（`reason=panel press`，随后仍走原按下/拖动/缩放逻辑）、行消失（`reason=row gone`）、被新改名替换（`reason=replaced`）；`render` 每帧按布局里的同 session_id 命中重新定位编辑框（`last_rect` 去重）
  - `PressState.since` + `BUTTON_FALLBACK_GRACE_SECS = 0.2`：证据兜底（`left_button_down`）在按下后 0.2s 内不抢跑，避免松开消息尚未出队就被判死（也让注入的 WM_LBUTTONDOWN/UP 测试可走通）
  - `on_press` 顶部：编辑中在面板按下先取消改名再进入原按下逻辑；`run()` 主循环在 release/capture 之后消费 `take_rename_commit/cancel/blurred` 并触发重绘

## 验收实测

### 构建与测试

- `cargo build --release --offline`：成功；警告 20 条（24 → 20）；产物 `target/release/claude-hud.exe` 约 1.3 MB
- `cargo test --release --offline`：**352 passed + 2 e2e passed，0 failed**（ticket 01–04 的 344+2 无回归）

### 真机验证（隔离夹具：`run\` 下 s1 原名会话(working)、s2 第二个会话(waiting)，窗口 (320,180) 320×199，永远不碰用户正在运行的 PID 24920）

脚本与证据（均在 `D:\公司项目\claude\临时文件\`）：
- 夹具：`hud-ticket05\`（`run\config.json`、`run\sessions\s1|s2.json`、`run\names\`、`appdata\claude-hud\diag.enable`）
- 验证脚本：`hud-ticket05-rename3.ps1`；输出日志 `hud-ticket05-rename3.log`；诊断 `hud-ticket05\appdata\claude-hud\diagnostics.log`
- 截图：`hud-ticket05\after_commit.png`（显示「测试名」）、`hud-ticket05\after_blank.png`（恢复「第二个会话」）

> 说明：验证期间机器上真实鼠标在动（本机用户在场），真实 `mouse_event` 的点击会被物理鼠标干扰；点击/双击/改名流程改用**向面板窗口投递 `WM_LBUTTONDOWN/UP`（面板局部坐标）**驱动（消息路径与真实点击完全相同：`wnd_proc` → `on_press/on_release` → 点击序列分类），真实鼠标只用于最后两步拖动/边缘缩放。所有结果均经 `SendMessage(WM_GETTEXT)` 读控件文本与 `PrintWindow` 截图核对。

实测结果（均通过）：

1. **单击不进改名**：局部 (160,155) 点第二行 → `SINGLE_CLICK_EDIT_APPEARED=False`；诊断 `row single click id=s1` 计数 1；其后每次双击的第 1 次点击都只写 `row single click id=s2`。
2. **双击进入改名并预填当前名**：双击第一行 s2 → EDIT 弹窗出现，`EDIT_RECT=343,220 160x24`，`EDIT_PREFILL=[第二个会话]`（= 当前显示名，非截断名）；诊断 `row rename entry id=s2 dbl=true tri=false`、`rename edit open id=s2 rect=(344,221,158,22) font_px=17`。
3. **Enter 未改字不写盘**：预填文本直接 Enter → `UNCHANGED_EDIT_GONE=True`、`UNCHANGED_NAMES=<missing>`（不产生 `names.json`，也不产生覆盖条目）。
4. **中文输入并 Enter 提交**：`EM_SETSEL(0,-1)` 全选 + 投递 Unicode `WM_CHAR`（测 U+6D4B / 试 U+8BD5 / 名 U+540D）→ `EDIT2_AFTER_CHARS=[测试名]`；Enter → 编辑框关闭、`names.json = {"s2": "测试名"}`、`COMMIT_TMP_FILES=0`、诊断 `rename commit id=s2 chars=3 dir=…\names` + `rename saved`；截图 `after_commit.png` 第一行显示「测试名」。
   - 中文输入验证方式：原生 `EDIT` 控件本身支持中文输入法（IME）；本次用 `WM_CHAR` 直接投递 Unicode 汉字验证控件接收与落盘链路，真实 IME 组合输入由系统 EDIT 原生提供。
5. **重启后仍生效**：`WM_CLOSE` 优雅退出（`RESTART_CLOSED=True`）→ 重启同一环境 → 双击第一行，编辑框预填 `[测试名]`；Esc → `ESC_EDIT_GONE=True`、`names.json` 不变（仍为 测试名）、诊断 `rename cancelled id=s2 reason=escape`。
6. **清空 Enter 恢复默认**：双击后全选 + 退格 → `BLANK_EDIT_TEXT=[]` → Enter → `BLANK_NAMES={}`（覆盖被删除）、诊断 `rename commit id=s2 chars=0` + `rename saved`；再双击预填 `[第二个会话]`（回落默认名）；截图 `after_blank.png` 第一行恢复「第二个会话」。
7. **编辑中在面板按下 → 取消改名**：双击进入改名后在 (160,95) 投递按放 → `PRESS_CANCELS_EDIT=True`、诊断 `rename cancelled id=s2 reason=panel press`。
8. **取消后拖动链路仍正常**：真实鼠标按住面板中部拖 +30,+20 → 窗口 `320,180 320x199` → `350,200 320x199`（`DRAG_MOVED=True`）；边缘按住拖动 → 宽 320 → 350（`RESIZE_WIDENED=True`），`RESIZE_EDIT_APPEARED=False`，未新增 `row rename entry`（总数 6 = 预期 6 次双击）。
9. **退出**：脚本以 `WM_CLOSE` 正常退出，无残留测试进程（仅用户自身的 PID 24920 在运行）。

### 内存实测（隔离环境，新进程）

| 时点 | 工作集 | 私有提交 | 句柄 | 线程 | 模块数 | 显卡相关模块 |
|---|---:|---:|---:|---:|---:|---:|
| 启动 1.2s 后（`MEM_OPEN`） | 11.9 MB | 2.3 MB | 138 | 7 | 25 | 0 MB |
| 全流程结束（`MEM_END`，含多次 EDIT 弹窗/系统文本输入栈按需加载） | 16.2 MB | 2.6 MB | 179 | 6 | 31 | 0 MB |

仍处 20 MB 量级；模块增量来自原生 EDIT/焦点相关的系统 DLL（无任何 ig*/d3d*/dxgi/vulkan/opengl）。

### 已知取舍与说明

- 改名编辑窗是**独立顶层原生 EDIT 小窗**（不是面板内自绘），覆盖在原会名槽位上；面板该行仍按编辑缓冲文字绘制（旧版「原位换输入框」的语义），EDIT 失焦或点在面板别处即取消（不保存）。
- 改 `pump_message` 的 Enter/Esc 拦截只针对改名 EDIT 句柄；其他窗口/CLI 路径不受影响。
- `WM_CAPTURECHANGED` 在物理左键已抬起时不再记捕获丢失（正常松开/注入消息不误判）；证据兜底加了 200ms 宽限。两者对真实拖动/丢事件兜底的安全方向不变（物理按住期间的捕获丢失仍立即处理）。
- 三击：`classify_click` 纯逻辑测试覆盖（第三次返回 `Triple`）；真机上第二次点击已进入改名（原生 EDIT 接管焦点），三击兜底路径不单独可达。

## 未完成项

- ticket 06：24 小时长跑、非白背景圆角复核、CPU 开销核对（本票未做）。
- ticket 07：旧版 UI 渲染测试剩余未迁移部分与全量验收收口（本票 +8 条测试，未做全量迁移）。
- 真实中文输入法**组合输入**（候选窗/上屏）未自动化实测，仅以 Unicode `WM_CHAR` 验证控件接收 + 原生 EDIT 保证 IME 可用；建议 ticket 06 人工点验一次。
- 20 条编译警告（既有预留/未接回项）待后续清理；未发版、未 push、未替换桌面 exe、未改原 `claude-hud` 目录。
