# 回传：ticket 06 外观收尾与稳定性验证

- 改前 revision：`acd4b73`（ticket 05 验收提交）
- 改后 revision：`c93edf4`（`feat(ticket-06): polish and stability verification`）

## 结构计数

- 变更文件数：2（`src/ui.rs`、`docs\工作日志.md`；未新增模块，未改生产逻辑）
  - `src/ui.rs`：+97 行（tests 模块新增 2 条测试 + 1 个测试辅助）
  - `docs\工作日志.md`：+74 行（2026-12-23 无 GPU 渲染改造记录）
- 依赖未改（仍只有 chrono / serde / serde_json）
- 测试总数：`cargo test --release --offline` = **354 bin + 2 e2e** 全绿（ticket 05 为 352+2，本票 +2：`fractional_ppp_scales_the_surface_and_rounding_but_keeps_logical_layout`、`missing_cjk_font_still_renders_digits_and_timer_without_panicking`）
- 编译警告：**20 条**（与 ticket 05 相同，无新增）：保留字段 `detail/context_tokens/context_limit/progress/subtitle` 与 `permission_mode/title/source`；未用的 `window::set_region` 及 rgn FFI（画布/区域方案已取消）、`fill_rounded/fill_rounded_premul/to_px_size/text_rect/pos2/shrink/ppp/hwnd/from_rgba_unmultiplied/a/Tasks/aggregate/build_rows` 等预留/保留辅助；`native` 的 `WM_CLOSE/WM_SETTEXT` 常量。均未清理（避免动已验证代码引入风险）。

## 关键旧串残留

`grep -rnE "eframe|egui|wgpu|glow|winit|raw_window_handle" src Cargo.toml`：共 62 行，全部在注释/文档说明里；`Cargo.toml` 0 命中、`Cargo.lock` 0 命中（唯一代码行带注释为 `ui.rs` 的 `post_wake(hwnd); // …替代 egui 重绘请求`）。

## 改动文件清单

- `src/ui.rs`：仅在 `#[cfg(test)]` 模块末尾新增 `test_engine_at(ppp)` 与上述 2 条测试；临时 `ppp=1.5` 注入为构建验证后已完全还原（`grep TICKET06 TEMP src/ui.rs` 无命中）。
- `docs\工作日志.md`：按原格式追加本次改造记录（背景、实测、验证、已知差异、未发版与回滚）。
- 未改 Cargo.toml/Cargo.lock、未改任何生产代码与渲染逻辑。

## 验收实测

### 构建与测试

- `cargo build --release --offline`：成功，产物 `target/release/claude-hud.exe` 约 1.31 MB；警告 20 条。
- `cargo test --release --offline`：**354 passed + 2 e2e passed，0 failed**。

### 圆角透明（非白背景实机证据）

- 方法：PowerShell 创建深色顶层测试窗（RGB `12,48,96`，位于 400,240 440×350）→ 以隔离环境启动新 exe（`hud-ticket06\corner` 夹具，`window_pos=[420,260]`，2 条会话自动贴合 320×199）→ 将 HUD 提升到顶层 → `Graphics.CopyFromScreen` 实屏截图。
- 证据：`D:\公司项目\claude\临时文件\hud-ticket06\corner_screen.png`、脚本 `hud-ticket06-corner.ps1`。
- 像素采样：四角角点 `(0,0)/(319,0)/(0,198)/(319,198)` 均为 `12,48,96`（透出背景）；`(1,1)/(2,2)/(318,1)/(1,197)/(318,197)` 同为背景；`(3,3)/(4,4)/(5,5)` 与边中 `(3,100)/(160,3)/(160,196)`、内部 `(160,100)` 均为 `255,255,255`。左上 12×12 区域统计：纯背景 17 像素、纯白 115 像素、抗锯齿混合 **12 像素**（0<覆盖<1）。四角无白色方角、无黑块。

### 分数 DPI 验证范围

- 实机临时构建：在 `run()` 临时注入 `ppp=1.5`（仅用于验证的构建，已还原并重建正常版本，未提交；临时 exe 存 `hud-ticket06\claude-hud-ppp150.exe`，源码备份 `hud-ticket06\ui.rs.bak`）。隔离运行 `hud-ticket06\dpi` 夹具（3 条会话，`window_pos=[60,60]`）：
  - 实测窗口矩形 `90,90 480×440`（逻辑宽 320×1.5=480；3 行自动贴合逻辑高 293.3×1.5≈440）；
  - `PrintWindow` 截图 `hud-ticket06\dpi150.png`：文字/排版完整放大；行首红色块墨迹 bbox `12..23 × 63..92`，即 12×30 px = 逻辑 8×20 的 1.5 倍（x=8×1.5=12）；截图目视布局与 100% 版一致。
- 单测：`fractional_ppp_scales_the_surface_and_rounding_but_keeps_logical_layout` 断言 1.5× 下 `header_h/row_h/row_advance` 与 1.0× 相同、`to_px_size(320×412,1.5)=(480,618)`、`Surface` 渲染后内部不透明白、圆角外透明、墨迹 >500 像素、半径 15px 的顶行不透明起点晚于半径 10px。既有 `panel_geometry_roundtrips_through_physical_pixels_at_fractional_scales`（150% 像素往返 480×618）、`dpi_suggested_rect_is_converted_to_logical_points`、`edit_rect_px_converts_panel_origin_and_ppp` 继续通过。
- 未验证项：未实机切换 Windows 系统缩放（会改动用户桌面）；`WM_DPICHANGED` 热切换路径仍为单测+代码路径覆盖。

### 中文字体缺失路径

- 代码路径确认：`ui::run` 中 `pick_font(&font_candidates())` 为 `None` 时先调用 `dialog::show_message("claude-hud · 中文字体缺失", &no_cjk_message(...), true)`（原版文案与候选清单），随后 `TextEngine::new(None, ppp)` 回落 `Segoe UI` 继续运行，不 panic。
- 测试：新增 `missing_cjk_font_still_renders_digits_and_timer_without_panicking`（`TextEngine::new(None,1.0)` 下 `"01:23"` 宽度 >0、渲染 `01:23` 到 Surface 得墨迹 >30 像素、中文测量不 panic）；既有 `pick_font_returns_none_instead_of_panicking`、`the_no_cjk_message_lists_every_candidate_and_the_impact`、`measure_is_additive_over_runs_and_never_panics_without_cjk` 通过。
- 未真机触发原因：触发需让系统字体候选全部不可用（需改动系统字体目录）且 `show_message` 为阻塞模态框；已通过可控单测与代码路径确认覆盖。

### 诊断几何日志

- `hud-ticket06\soak\appdata\claude-hud\diagnostics.log` 实际样例（仅启动时 2 行，去重生效；20 分钟内无新增重复行）：
```text
17:29:32.335 geom ppp=1.000 win_px=[320,180,640,592] panel_pt=(320.0,180.0 320.0x412.0) mon@pt=[0,0 2560x1440]
17:29:32.351 geom ppp=1.000 win_px=[320,180,640,567] panel_pt=(320.0,180.0 320.0x387.0) mon@pt=[0,0 2560x1440]
```
- 字段为纯 CPU 窗口模型（`ppp / win_px / panel_pt / mon@pt`），无 egui 的 `outer/inner/min/occl/mon_size` 旧字段；`poll` 行仍每 60 轮落盘一次（`[签名未变]`），`registry`、`dwm border removed`、`首次唤醒` 正常。

### CPU 与重绘开销（120 s 空闲采样，隔离夹具，各自独立 PID）

- 记录（`hud-ticket06\soak.log` 首部）：`CPU_120S wall=120s old_cpu=2.016s old_pct=1.679 new_cpu=1.656s new_pct=1.38`。
- 旧 glow 版 2.016 s / 1.679 %（单核占比），新 CPU 版 1.656 s / 1.38 %，新版本略低（约低 18 %）。
- 每秒定时重绘：同一 soak 实例相隔 65 s 的截图 `soak_t0.png` / `soak_t65.png` 计时由 `05:26` 变为 `06:31`（+65 s，四条会话一致）；`poll` 签名日志每 60 s 一行、无刷屏。空闲期间 `cpu_delta20` 平均值 0.276 s/20 s（1.377 %），无空转。

### 长跑与压力验证

- 连续采样总时长约 20 分钟（120 s CPU 对照 + 18 分钟 soak 采样 54 点，每 20 s；记录 `hud-ticket06\soak.log`，脚本 `hud-ticket06-cpu-soak.ps1`）：
  - t=20–580 s（29 点）：工作集 **12.45–12.68 MB**、私有 **2.49–2.66 MB**、句柄 **138–140**、线程 4–7；
  - t≈590 s 期间测试窗口被真实鼠标拖动（同夹具诊断日志出现 `hover cursor`、`press ... kind=Move`、`→ drag_started: Move` 与逐帧 `geom` 行，窗口从 320,180 被拖至 ~111,107），系统按需加载 `textinputframework.dll` (1.3 MB)、`TextShaping.dll` (1.0 MB) 等，基线一次性升至工作集 **16.75–16.86 MB**、私有 **2.89–3.03 MB**、句柄 **176–178**（模块 25→31）；
  - t=600–1080 s（25 点）：稳定在 16.75–16.86 MB / 176–178 句柄 / 线程 4–7，无增长趋势；结束时 `SOAK_END closed=True`（`WM_CLOSE` 后优雅退出，轮询线程 join）。
- 压力（`hud-ticket06\stress.log`，脚本 `hud-ticket06-stress.ps1`，隔离 `stress` 夹具，`poll_interval_ms=200`）：
  - 高频唤醒 3000 次（20 轮 ×150）：WS 11.96 → 11.98 MB、私有 2.30 MB 不变、句柄 138 不变、CPU +1.50 s（约 0.5 ms/帧）；
  - 10 次拖动：WS 12.00 MB、私有 2.41 MB、句柄 138；
  - 10 轮改名弹窗开/Esc：首次弹出后 WS 16.34 MB / 句柄 179（系统加载 EDIT/输入模块的一次性开销），其后 RENAME_10 16.12 MB / 179 句柄、结束 16.36 MB / 179 句柄稳定无累积；`RESIDUAL_EDIT=False`（无残留 EDIT 窗口）；`STRESS_END closed=True`。
- **24 小时长跑未在本次会话内完成**（已做 20 分钟连续采样 + 3000 帧压力 + 10 轮拖动/改名替代验证，未见泄漏趋势）。已提供可直接运行的脚本 `D:\公司项目\claude\临时文件\hud-ticket06-soak24h.ps1`（隔离 `soak24` 夹具与 APPDATA、每 60 s 采样 1440 点写入 `hud-ticket06\soak24.log`、可 Ctrl+C 中断、只结束脚本自身启动的 PID、`soak24_pid.txt` 记录 PID）。

### 内存实测汇总（新 CPU 版）

| 场景 | 工作集 | 私有提交 | 句柄 | 线程 | 模块数 | 显卡相关模块 |
|---|---:|---:|---:|---:|---:|---:|
| 基线空闲（4 条，soak t≤580 s） | 12.45–12.68 MB | 2.49–2.66 MB | 138–140 | 4–7 | 25 | 0 MB |
| 真实用户拖动后（soak t≥600 s） | 16.75–16.86 MB | 2.89–3.03 MB | 176–178 | 4–7 | 31 | 0 MB |
| 改名弹窗使用后（stress END） | 16.36 MB | 2.69 MB | 179 | 7 | – | 0 MB |
| 旧 glow 版对照 | 160.6–163.3 MB | 101.3–104.8 MB | 337 | – | 62 | 114.8 MB |

20 MB 量级保持；无任何 `ig*/d3d*/dxgi/vulkan/opengl` 模块；仅剩用户原有 HUD 进程（PID 24920）在运行，所有测试进程均已按自身 PID 结束（含旧 glow 对照 PID 2740）。

## 未完成项

- **24 小时长跑**：未在会话内跑满 24 h（已做约 20 分钟连续采样与压力替代；24h 脚本已提供，待安排长跑）。
- 实机切换系统 DPI 缩放 / 多显示器热插拔未实操（仅 1.5× 临时构建 + 单测 + 代码路径）；临时 ppp=1.5 构建已还原。
- 真实中文输入法 IME 组合输入（候选窗上屏）未自动化/人工实测；仅以原生 EDIT + Unicode `WM_CHAR` 验证（ticket 05 已做）。
- 20 条编译警告为保留/预留项，未清理。
- ticket 07（全量测试迁移与最终验收报告）未做。
