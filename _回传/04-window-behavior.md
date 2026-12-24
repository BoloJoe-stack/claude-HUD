# 回传：ticket 04 窗口行为

- 改前 revision：`7a5153379294623dd325c1d7c2f69872829b2da3`（ticket 03 验收提交 7a51533）
- 改后 revision：`d0e9c60d2b52cbe2566761638e9cda0dafe43b4c`（`d0e9c60` feat(ticket-04): window drag/resize, auto-fit height, position memory, DPI）

## 结构计数

- 变更文件数：2（`src/native.rs`、`src/ui.rs`；未新增模块）
  - `src/native.rs`：+293 行（鼠标/DPI/显示消息槽位与 WndProc 分支、光标类型与 `cursor_kind_at`、`take_*` 事件接口、`release_capture`、`window_rect`、`set_topmost`、1 条光标映射单测）
  - `src/ui.rs`：+839/-75 行（`App` 重构、`PressState`/拖动阈值、`AutoFitState`、`on_press/on_mouse_move/on_release/on_capture_lost/check_button_fallback`、`remember_window_pos`、`on_dpi_changed`、`on_display_change`、`update_hover_cursor`、`log_geometry`、`clamp_startup_panel`、`suggested_rect_to_panel`、`render()` 自动贴合循环、9 条单测）
- 依赖未改（仍只有 chrono / serde / serde_json）
- 测试总数：`cargo test --release --offline` = **344 bin + 2 e2e** 全绿（ticket 03 为 334+2，本票 +10）
  - 新增：`drag_starts_only_after_moving_past_the_threshold`、`auto_fit_waits_for_the_first_scan_and_never_fights_the_user`、`a_layout_height_change_refits_even_though_the_row_count_is_unchanged`、`auto_fit_grows_even_by_a_single_point_but_tolerates_small_excess`、`a_scale_change_forces_exactly_one_refit`、`startup_position_is_clamped_into_the_visible_desktop`、`panel_geometry_roundtrips_through_physical_pixels_at_fractional_scales`、`auto_fit_metrics_come_from_the_real_layout`、`dpi_suggested_rect_is_converted_to_logical_points`（ui）、`cursor_kind_matches_edges_corners_and_interior`（native）
- 编译警告：**24 条**（ticket 03 为 33 条，减少 9 条）；全部为既有保留代码/后续 ticket 才接回的项：`geom` 预留辅助（pos2/shrink/from_rgba…）、`window::set_region` 及 rgn FFI、`native` 预留 `fill_rounded/fill_rounded_premul/ppp/WM_CLOSE/SWP_NOZORDER`、`paint` 预留 `to_px_size/text_rect`、`view` 不渲染字段与 `build_rows/aggregate/Tasks`、`names::set/save_to` 与 `cursor::double_click_*`（ticket 05 用）、`paint::text_rect` 等；无新增未知警告

## 关键旧串残留

`grep -rnE "eframe|egui|wgpu|glow|winit|raw_window_handle" src Cargo.toml`：

- 共 62 行命中，**全部在注释/文档说明里**；`Cargo.toml` 0 命中、`Cargo.lock` 0 命中。
- 唯一"代码行带注释"：`src/ui.rs:1433`（`post_wake(hwnd); // …替代 egui 重绘请求`）。

## 改动文件清单

- `src/native.rs`
  - 消息常量/静态槽位：`WM_MOUSEMOVE/LBUTTONDOWN/LBUTTONUP/LBUTTONDBLCLK/CAPTURECHANGED/SETCURSOR/DPICHANGED/DISPLAYCHANGE`；`PRESS/MOVE/RELEASE/CAPTURE_LOST/DPI/DISPLAY` 原子标志
  - `wnd_proc`：按下即 `SetCapture` 并记客户区坐标；松开 `ReleaseCapture`；捕获丢失记账；`WM_SETCURSOR` 无条件按当前光标与窗口矩形设置缩放/箭头光标；`WM_DPICHANGED` 记录新 DPI 与系统建议物理矩形；`WM_DISPLAYCHANGE` 记账
  - 取数接口：`take_press/take_mouse_move/take_release/take_capture_lost/take_dpi_changed/take_display_change/release_capture/window_rect`
  - 光标：`CursorKind`、`cursor_kind_for_direction`、`cursor_kind_at`、`set_cursor`、`cursor_for_window/cursor_kind_from_system`
  - `Window::set_topmost(on)` 替换原 `keep_topmost`
- `src/ui.rs`
  - `App` 结构持有：配置、账号位置、hwnd、ppp、字体面、`TextEngine`、`Surface`、`panel`（逻辑点屏幕矩形，唯一真源）、快照、`press`、位置稳定计时、`AutoFitState`、几何诊断去重、行命中矩形、上次光标类型
  - 拖动/缩放：`on_press` 按 8pt 边缘带判 `DragKind`（复用 `resize_direction_at`）；`on_mouse_move` 过 3pt 阈值才 armed（记 `→ drag_started: …`），随后每帧用 `cursor::screen_pos`（物理像素 / ppp）调 `plan_drag`，几何变化立即 `window::apply` + 重建 DIB + 同一轮重绘；`on_release`/`on_capture_lost`/`check_button_fallback`（`left_button_down` 证据兜底）结束会话并释放捕获；移动/缩放夹屏、最小 222×160
  - 位置记忆：`remember_window_pos` 在按下/拖动期间不动，停稳 ≥1 秒 + 真动 + 可信 + 整窗在屏才 `config::save_to`；启动初始夹取与创建后按窗口实际 DPI 的二次夹取沿用并写回配置
  - 自动贴合：`AutoFitState::plan` 四道闸门（`first_scan_done`、按下/拖动中、行数不变且目标变化 ≤2pt），`plan_auto_fit` 只改高度、长高差分哪怕 1pt 也长、变高后夹回屏幕；`render()` 在帧尾循环应用（最多 4 轮）立即按新尺寸重画
  - DPI/多屏：`on_dpi_changed`（新 DPI → ppp/engine 重建、`AutoFitState::on_scale_change` 清记录、建议矩形换算逻辑点 + 夹屏、重建 DIB）；`on_display_change`（重夹 + `auto_fit.reset()`）
  - 悬停光标：`WM_SETCURSOR` 与主循环 `update_hover_cursor` 双路；变化时写诊断 `hover cursor=…`
  - 诊断：`geom ppp=… win_px=[…] panel_pt=(…) mon@pt=[…]` 去重；保留 `→ drag_started: …`、`首次唤醒`、`dwm border removed`、`poll` 行；新增 `press client=… local=… kind=…`、`capture lost (armed=…)`、`dpi changed ppp … -> …`、`display changed: …`、`hover cursor=…`
  - 主循环：`pump_message` 后按固定顺序消费 press/move/release/capture/wake/timer/dpi/display；`woke||tick` 重绘；armed 期间每次循环再算一次拖动几何；`app.render()` 异常仅记诊断不退出
  - 新增纯函数：`drag_threshold_reached`、`clamp_startup_panel`、`suggested_rect_to_panel`、`AutoFitState::{on_scale_change, reset, plan}`

## 验收实测

### 构建与测试

- `cargo build --release --offline`：成功；警告 **24 条**（原因见上）；产物 `target/release/claude-hud.exe` 约 1.3 MB
- `cargo test --release --offline`：**344 passed + 2 e2e passed，0 failed**（ticket 03 的 334+2 无回归）
- 测试脚本与夹具（均在 `D:\公司项目\claude\临时文件\`）：
  - 夹具生成：`hud-ticket04-fixture.py` → `hud-ticket04\{one,four,grow,off,appdata}`
  - 行为测试：`hud-ticket04-behavior.ps1`（输出 `hud-ticket04-behavior.log`）
  - 旧版对照截图：`hud-ticket04-oldshot.ps1`（EnumWindows 按 PID 找旧窗口）

### 内存实测（隔离环境，新进程）

| 场景 | 工作集 | 私有提交 | 句柄 | 线程 | 模块数 | 显卡相关模块 |
|---|---:|---:|---:|---:|---:|---:|
| one（1 行，320×160） | 11.7～11.8 MB | 2.2～2.3 MB | 138 | 7 | 25 | 0 MB |
| four（4 行，320×387） | 12.3～12.4 MB | 2.5～2.6 MB | 138 | 7 | 25 | 0 MB |

20 MB 量级保持；无任何 ig*/d3d*/dxgi/vulkan/opengl 模块。

### 真机操作（新 exe，隔离环境变量；用户正在运行的 claude-hud PID 24920 未被触碰；测试窗口放在 [320,180] 不与用户 HUD 重叠；脚本结束后光标恢复原位）

**(a) 拖动 / 缩放 / 最小尺寸 / 夹屏 / 光标**
- 单会话窗口启动即自动贴合到 `320,180 320x160`（诊断日志：`412→160`）。
- 悬停右缘：`GetCursorInfo` 句柄由箭头 65539 变为 65553（与 `LoadCursor(32644)` 相同）；诊断日志 `hover cursor=SizeWE`，移到窗口内 `hover cursor=Arrow`，底边 `hover cursor=SizeNS`。
- 移动拖动（中间按下，+30,+20，6 步）：窗口 `320,180 320x160` → `350,200 320x160`；诊断 `press client=(160,80) kind=Move`、`→ drag_started: Move`、逐帧 `geom` 增量；停稳 1 秒后 `config.json` 写入 `"window_pos": [350.0, 200.0]`（`A_CONFIG_HAS_POS=True`）。
- 右缘缩放（+40）：`350,200 320x160` → `350,200 360x160`；诊断 `press client=(319,80) kind=Resize(East)`、`→ drag_started: Resize(East)`。
- 右缘向左拖 -300：宽度夹到 `222`（`350,200 222x160`）；`Resize(East)` 日志正常。
- 底边缩放 -60（4 行场景）：`320x387` → `320x327`；等待 2.5 秒后仍 `327`（手动高度不被自动贴合拽回）。
- 底边再拖 -400：夹到最小高度 `160`（`320x160`）。
- 优雅退出：`WM_CLOSE` 后 `WaitForExit(3000)` 成功（`A_CLOSE_GRACEFUL=True`）；轮询线程正常 join。

**(b) 自动贴合（启动与运行中增删会话）**
- 1 行启动：160（最小高度）；4 行启动：387（与旧版一致）。
- 运行中增长（`grow` 目录）：启动 1 行 160 → 拷贝 g2/g3/g4 后 2.4s 内变 `320x387`（截图 `hud-ticket04\grow4_new.png`，320×387）→ 拷贝 g5 后变 `320x481`（截图 `hud-ticket04\grow5_new.png`，320×481）；`poll 4 行/5 行` 与对应 `geom` 行在诊断日志中可见。
- 真布局量测（单测 `auto_fit_metrics_come_from_the_real_layout`）：`header_h=33 / row_h=48 / row_advance=94`；目标高度 1 行=160、4 行=387、5 行=481（与旧版 387 一致）。

**(c) 位置记忆与启动夹屏**
- 拖完停稳 1 秒后 `hud-ticket04\one\config.json` 写入 `[350.0, 200.0]`（行为测试 `A_CONFIG_HAS_POS=True`）。
- 屏幕外启动（配置 `[-484,603]`）：窗口落到 `0,603 320x160`（夹回左界），`config.json` 被改写为 `[0.0, 603.0]`（`B_CONFIG_CLAMPED=True`）。

**(d) 悬停光标**：见 (a)；`GetCursorInfo` 句柄变化 + 诊断 `hover cursor=SizeWE/SizeNS/Arrow` 两路一致。`native::cursor_kind_at` 单测覆盖四角/四边/内部。

**(e) 与旧版行为/画面对照（4 行夹具）**
- 旧 glow 版（`D:\公司项目\claude\开发\claude-hud\target\release\claude-hud.exe`，只读运行，按 PID 结束）：窗口 `2544x1424`，区域盒 `312,173` 尺寸 **320×387**（自动贴合高度），截图裁剪 320×387 → `hud-ticket04\four_old.png`。
- 新 CPU 版：窗口即面板 **320×387**，截图 → `hud-ticket04\four_new.png`。
- 同尺寸逐像素差（RGB 差和 >90）：dy=−1 对齐后 **4.28%**（dy=0 为 8.41%），来自 GDI 与旧 egui 字形栅格化边缘及 1px 垂直取整（与 ticket 03 同类差异），文字内容/颜色/间距/高度一致。
- 说明：`hud-ticket04-behavior.ps1` 的 E 段曾因旧 exe 启动期临时 16×16 隐藏窗口被 `MainWindowHandle` 误取而输出无效值；已用 `hud-ticket04-oldshot.ps1`（EnumWindows 按 PID 取可见最大窗口）重新测得上述有效结果，脚本脚本自身未改旧 exe。

**(f) DPI / 多屏 / 置顶**
- 真机未切换系统缩放/显示器（会改动用户桌面）；启动日志 `geom ppp=1.000 … mon@pt=[0,0 2560x1440]`。
- 单测覆盖 150% 像素换算往返（`320x412 → 480x618`）、`WM_DPICHANGED` 建议矩形换算（`150,150→630x768 @1.5 → 100,100 320x412`）、`AutoFitState::on_scale_change` 恰好重贴一次；`WM_DPICHANGED` / `WM_DISPLAYCHANGE` 处理代码路径已接（含 engine 重建、夹屏、重置贴合）。
- 置顶：创建时 `WS_EX_TOPMOST` + `Window::set_topmost(cfg.always_on_top)`；实测窗口在顶层且不抢焦点（`SW_SHOWNOACTIVATE`）。

### 诊断日志样例（`hud-ticket04\appdata\claude-hud\diagnostics.log`）

```
geom ppp=1.000 win_px=[320,180,640,412] panel_pt=(320.0,180.0 320.0x412.0) mon@pt=[0,0 2560x1440]
geom ppp=1.000 win_px=[320,180,640,340] panel_pt=(320.0,180.0 320.0x160.0) mon@pt=[0,0 2560x1440]
press client=(160,80) local=(160.0,80.0) kind=Move
→ drag_started: Move
geom ppp=1.000 win_px=[350,200,670,360] panel_pt=(350.0,200.0 320.0x160.0) mon@pt=[0,0 2560x1440]
hover cursor=SizeWE
hover cursor=Arrow
```

## 未完成项

- ticket 05：双击/三击进入改名与编辑弹窗/中文输入法/落盘（当前 `WM_LBUTTONDBLCLK` 暂按按下处理以保拖动；单击行会记 `row single click id=…` 诊断，命中矩形已由 `FrameResult::rows` 传入 `App.hits`）。
- ticket 06：24 小时长跑内存采样、非白背景圆角复核、CPU/每秒重绘开销核对。
- ticket 07：旧版 UI 渲染测试剩余未迁移部分与全量验收收口。
- 24 条编译警告（多为 ticket 05/保留逻辑未调用；`window::set_region` 因画布/区域方案取消不再需要）。
- 真机 DPI 切换/多显示器热插拔未实操（仅单测 + 代码路径；本机 100%）；未发版、未 push、未替换桌面 exe、未改原 `claude-hud` 目录。
