# 验收报告：claude-hud 无 GPU 渲染改造

日期：2026-12-23
工作目录：`D:\公司项目\claude\开发\claude-hud-cpu`（独立副本；原 `claude-hud` 只读）

## 1. 目标与背景

挂件（claude-hud）原以 eframe/egui 构建，常驻内存过高：

- wgpu 构建：工作集 423.8 MB、私有提交 352.3 MB；
- glow 构建：工作集约 160–170 MB、私有提交约 101–108 MB。

根因为 egui 渲染后端通过 OpenGL/DX12 调用显卡，加载 Intel 显卡驱动整套模块并产生驱动私有分配（约 110 MB 模块 + 约 100 MB 进程私有内存），与挂件自身数据量无关。

本次目标：在不改变功能、外观、数据口径与交互行为的前提下，把常驻内存降到 20 MB 量级；所有改动落在独立副本，验收前不动原目录与桌面运行版。

## 2. 交付物与版本

- 规格与 tickets：`claude-hud-cpu\.scratch\cpu-render\spec.md` 与 `issues\01..07`。
- 提交链（副本仓）：
  - `791a24b` 基线副本（glow 构建 + spec/tickets）
  - `59669c5` ticket 01 骨架与空窗口
  - `7c1b8a3` ticket 02 显示列表与 GDI 绘制
  - `7183a54` ticket 03 接入真实快照数据
  - `d0e9c60` ticket 04 窗口行为
  - `dac011a` ticket 05 交互与改名
  - `c93edf4` ticket 06 外观收尾与稳定性
  - `bd83334` ticket 07 测试迁移（本报告随后一次提交）
- 产物：`target\release\claude-hud.exe`，1,313,792 字节，MD5 `cfaa14ec697e3c3b5ea4ed08812595c6`（文字测试改动不影响二进制，与 ticket 06 产物一致）。
- 依赖：仅 `chrono`、`serde`、`serde_json`；已移除 eframe、egui、wgpu、glow、winit、raw-window-handle。`Cargo.lock` 包数 398 → 44。
- 渲染实现：Win32 无边框分层窗口（窗口 = 面板）+ GDI 文本/矩形/线段绘制到 32 位 DIB，逐像素 alpha 圆角（10pt）；显示列表（DrawOp）与生产绘制、测试记录器共用同一份布局函数。

## 3. 内存对比

| 版本 | 工作集 | 私有提交 | 句柄 | 显卡相关模块 |
|---|---:|---:|---:|---:|
| wgpu（原 1.2.6，ticket 00 实测） | 423.8 MB | 352.3 MB | 445 | 约 229 MB |
| glow（本地优化版） | 160.6–163.3 MB | 101.3–107.6 MB | 337 | 114.8 MB |
| **CPU 版（空闲，1–4 行）** | **11.7–12.7 MB** | **2.2–2.7 MB** | **138** | **0 MB** |
| CPU 版（拖动/改名后系统按需加载输入相关 DLL） | 16.1–16.9 MB | 2.6–3.0 MB | 176–179 | 0 MB |

- ticket 07 复核（隔离夹具，旧 glow 与新 CPU 各起独立 PID）：s1 320×436：旧 161.9/102.2 MB vs 新 12.7/2.7 MB；four 320×387：旧 161.5/102.3 vs 新 12.5/2.5；s2 320×199：旧 163.3/104.5 vs 新 11.9/2.3；s3 320×160：旧 161.0/101.6 vs 新 11.7/2.2 MB。新进程均 138 句柄、25 个模块、显卡相关模块 0。
- 长跑采样（ticket 06，`临时文件\hud-ticket06\soak.log`，约 20 分钟、54 点每 20 秒）：空闲基线 12.45–12.68 MB / 私有 2.49–2.66 MB / 句柄 138–140，无增长趋势；期间被真实鼠标拖动一次后系统按需加载 `textinputframework.dll` 等，一次性升至 16.75–16.86 MB / 私有 2.89–3.03 MB / 句柄 176–178，随后 25 点稳定无增长。
- 压力（`hud-ticket06\stress.log`）：3000 次高频唤醒工作集 11.96 → 11.98 MB、句柄 138 不变（约 0.5 ms/帧）；10 次拖动句柄不变；10 轮改名弹窗开/Esc 后稳定在 16.1–16.4 MB / 179 句柄，无残留 EDIT 窗口。
- 结论：常驻内存由约 160–170 MB 降至 12–17 MB，处于 20 MB 量级，主要构成为 Rust 堆（2.2–3.0 MB 私有）与系统基础 DLL；无任何 `ig*`/`d3d*`/`dxgi`/`vulkan`/`opengl` 模块。

## 4. CPU 与重绘开销

- 120 秒空闲对照（ticket 06）：旧 glow 版 CPU 累计 2.016 s（1.679% 单核）；新 CPU 版 1.656 s（1.380%），略低约 18%。
- 每秒定时器重绘正常：相隔 65 秒截图计时由 `05:26` 变 `06:31`（+65 s）；空闲 `poll` 日志无刷屏（每 60 轮一行 `[签名未变]`）。
- 事件驱动重绘：仅在快照唤醒、鼠标/键盘消息、拖拽、定时器到期时重绘；空闲无空转。

## 5. 功能与外观验收结果（ticket 01–06）

| 项 | 结论 | 证据 |
|---|---|---|
| 窗口与面板外观 | 通过 | 白底、10pt 圆角、无描边；旧版截图对照一致；非白深色背景实屏截图四角透出背景、12 像素抗锯齿过渡（`hud-ticket06\corner_screen.png`） |
| 版式间距 | 通过 | 顶栏→分隔线 0pt、顶栏→首行 16pt、首行→第二行 14pt、第二行→分隔线 8pt、行距 58pt、分区条合计 48pt；默认 320×412 装四条；行距实测 94 |
| 字体与混排 | 通过 | 内嵌数码子集（0-9、:）+ 系统微软雅黑；比例族数字/冒号走数码、其余中文字体；顶栏/会名不走数码；分区条 0.4pt 假粗体双绘；`上下文 N%` 与 token 墨迹间隙 9–10px 与旧版一致 |
| 多来源分区 | 通过 | Hermes→Claude→Dsh 段序；仅多来源画条；边界条仅在下一条可画时画；顶栏分项计数仅列存在来源；320pt 下多来源+总量自动折行不裁切 |
| 状态/计时/上下文/token/子代理 | 通过 | 状态色、已退出标签、计时 `MM:SS`/`H:MM`、上下文阈值色、上下文 `--`、仅 Claude 行画 token（真 0 照画）、子代理/后台文案与窄窗退让、直角折线端点与退化、token/徽标不重叠 |
| 拖动/缩放/夹屏 | 通过 | 8pt 边缘带、最小 222×160；真机移动拖动 +30/+20、右缘缩放 +40/-300 夹到 222、底边缩放与最小高度；越界夹回；悬停光标箭头↔SizeWE/SizeNS |
| 位置记忆 | 通过 | 停稳 1 秒后写 `window_pos`（实测 `[350,200]`）；重启恢复；屏幕外 `[-484,603]` 启动夹回 `[0,603]` 并回写 |
| 自动贴合 | 通过 | 1 行→160、4 行→387、5 行→481；运行中 1→2→4→5 行自动伸缩；手动拉高不被拽回；装不下整条不画 |
| 改名 | 通过 | 双击/三击进入、原生 EDIT 预填当前名、中文 Unicode 输入、Enter 提交落盘 `names.json`（原子写无 tmp 残留）、Esc 取消、空串恢复默认、未改字不写盘、重启生效、面板点击取消、笔画/失焦取消；HUD 覆盖 > 注册表 > 默认名热重载 |
| 圆角透明与 DPI | 部分通过 | 100% 实机圆角透明通过；1.5× 用临时构建验证窗口 480×440、色块 12×30、布局逻辑尺寸不变；未实机切换系统缩放/多屏热插拔（仅单测与代码路径） |
| 缺中文字体路径 | 通过（单测+路径核对） | 仍弹原版「中文字体缺失」说明；`TextEngine::new(None)` 回落 Segoe UI，数字/计时可画不 panic；未真机触发 |
| 诊断日志 | 通过 | `geom ppp=… win_px=[…] panel_pt=(…) mon@pt=[…]` 去重；`poll`/`registry`/`dwm border removed`/`首次唤醒`/`drag_started`/`hover cursor`/`rename …` 正常 |
| 优雅退出 | 通过 | `WM_CLOSE` 后置停止标志并 join 轮询线程，ExitCode 0；测试进程均按自身 PID 清理 |
| 原功能未改 | 通过 | hook、bridge、doctor、CLI、配置/状态/转录/用量/名字/注册表模块原样保留，非 UI 测试全部通过 |

## 6. 测试结果

- `cargo test --release --offline`：**370 passed（bin）+ 2 passed（e2e），0 failed**；编译警告 20 条（均为保留/预留项，见 §8）。
- 非 UI 模块：原版 247 条测试全部保留并通过；新增模块自带 13 条（`geom` 2、`native` 6、`paint` 5）。
- UI 模块：110 条测试。原版 `ui.rs` 124 条测试的对应情况：
  - **79 条同名保留或补齐**：65 条在 ticket 01–06 原样保留/改写为显示列表与纯函数判据；14 条由 ticket 07 补迁移（最小高度、右组状态词在计时左侧、4 条会话全部绘制、带数字会名额度、上下文四分之三字号、按文字拖动、整窗交互区、150% 拖动、左缘缩放收敛、可见会话互异色、可见条数变化不换色、窗口变矮不换色、色条认会话不认状态/位置、仅 hermes 无分区条）。
  - **45 条不同名**：37 条由改名/合并/等价测试覆盖（例如：子代理文案合并为 `a_running_subagent_is_shown_on_the_context_line_and_none_means_no_badge`，阈值色改名 `context_percentage_colours_follow_the_configured_thresholds`，多来源系列合并为 `sources_draw_section_bands_and_count_only_present_sources` + `a_section_boundary_band_is_skipped_when_the_next_row_does_not_fit` + `only_hermes_rows_draw_no_band_and_count_only_hermes`，首扫前省略由 `before_the_first_scan_never_claims_counts_or_totals` 覆盖，分隔线颜色由 `bar_colours_identify_sessions_and_separator_uses_our_constant` 覆盖，背景命令/两者并存由 `a_background_command_is_shown_on_the_context_line_and_both_badges_merge` 覆盖，字体栈内部机制类 6 条改写为 GDI 字体规则：`runs_split_digits_and_cjk_only_in_the_proportional_family`、`digits_are_measured_with_the_digit_subset_and_names_with_the_cjk_font`、`font_file_names_map_to_gdi_faces`、`font_families_follow_the_old_stack_rules`、`missing_cjk_font_still_renders_digits_and_timer_without_panicking` 等）。
  - **8 条删除**：均属已取消的「整屏透明画布 + 区域裁剪」架构或 egui 帧内去重机制（面板偏移绘制、版面尺寸与屏幕矩形不同、静止光标几何只报一次、去重帧不动面板、仅画在画布槽位、画布不覆盖整屏、角落面板拉回画布、面板大于画布裁剪）。新架构窗口即面板，对应风险由 `startup_position_is_clamped_into_the_visible_desktop`、拖动/缩放夹屏、自动贴合、`the_interactive_rect_is_the_whole_window_not_the_content_area` 与真机验证覆盖；不再存在整屏画布，整屏黑屏类风险随之消失。
- ticket 02–06 还新增了本版专属判据：DIB 落墨与圆角透明、墨迹间隙、名字三级优先级热重载、拖动阈值、自动贴合闸门与真实版面量测、DPI 像素换算、点击序列/双击窗口/改名框几何/names 原子写等。

## 7. 新旧截图比对

脚本与夹具：`临时文件\hud-ticket07-fixture.py`、`hud-ticket07-compare.ps1`、差异统计 `hud-ticket07\diff_stats.json`、`band_stats.json`、截图 `s1_*`（多来源+长名+子代理/后台+名字优先级+危险阈值）、`four_*`（4 行自动贴合 320×387）、`s2_*`（宿主退出）、`s3_*`（空列表）。旧 glow 版只读运行，两版各用独立 PID 启动并只按该 PID 结束；无鼠标模拟、无光标残留。

| 夹具 | 尺寸（两版一致） | 最佳对齐 dy | 像素差 >30 | >90 | >250 | 墨迹行带数（旧/新） |
|---|---|---:|---:|---:|---:|---|
| s1 多来源综合 | 320×436 | +1 | 6.51% | 5.18% | 3.16% | 17 / 17 |
| four 四行 | 320×387 | +1 | 5.89% | 4.71% | 3.10% | 15 / 15 |
| s2 已退出 | 320×199 | +1 | 6.33% | 4.98% | 3.01% | 9 / 9 |
| s3 空列表 | 320×160 | +1 | 1.92% | 1.28% | 0.44% | 5 / 5 |

差异来源归类：

1. **整体 1px 纵向偏移（dy=+1）**：旧 glow 版窗口带 1px 非客户区/区域盒偏移，截图区域顶行比客户区多 1px 白边；对齐后版式一致，非版面差异。
2. **字形栅格化边缘**：旧 egui（skrifa 灰度）与新 GDI `ANTIALIASED_QUALITY` 光栅器不同，文字轮廓主体一致、边缘像素不同；这是差异的主体（>250 强差异仅 0.4–3.2%）。
3. **1px 级字宽/行高取整与抗锯齿**：GDI 整数像素度量与旧版浮点度量差约 1px；四段间距、行距、右缘基准、分区条与色块位置逐项核对一致。
4. 计时文本：两版同时启动，截图计时一致，未计入差异；无“长名少 1 字”可见差异（s1 长名两版截断结果相同）。

结论：文字内容、颜色、字号、间距、行距、自动贴合高度（四档全部一致）与交互几何一致；可接受差异仅为光栅化边缘与 1px 取整。

## 8. 已知差异与残留风险

- **24 小时长跑未在本次会话内完成**：已做约 20 分钟连续采样（54 点）、3000 帧唤醒压力、10 轮拖动与 10 轮改名压力，无增长趋势；24 小时脚本 `D:\公司项目\claude\临时文件\hud-ticket06-soak24h.ps1` 可直接运行（隔离夹具，每 60 s 采样 1440 点，可按 Ctrl+C 中断，只结束自身启动的 PID）。标为未完成项。
- **真实中文输入法组合输入**（候选窗/上屏）未自动化实测；当前以原生 `EDIT` 控件承载并验证了中文 Unicode `WM_CHAR` 输入与落盘，IME 组合输入依赖系统 EDIT 原生能力，建议换装前人工点验一次。
- **系统 DPI 热切换 / 多显示器热插拔**未实机操作（会改动用户桌面）；已用 1.5× 临时构建验证窗口与 DIB 缩放、单测覆盖 `WM_DPICHANGED` 建议矩形换算与重贴合。
- **缺中文字体真机触发**未做（需改动系统字体目录并弹阻塞对话框）；已核对代码路径与 `TextEngine::new(None)` 单测。
- **编译警告 20 条**（与 ticket 06 相同，ticket 07 未新增）：保留字段 `detail/context_tokens/context_limit/progress/subtitle/permission_mode/title/source`；未用的 `window::set_region` 及 rgn FFI（画布/区域方案已取消）、`geom`/`native`/`paint` 预留辅助、`view::build_rows/aggregate/Tasks` 等；均未清理以避免改动已验证代码。
- 子进程/窗口焦点极端场景（如改名前被系统强制夺焦）仅按失焦取消处理；按住面板拖动时改名为取消改名再进入原按下逻辑，已实测。

## 9. 换装步骤（用户批准后执行）

1. 备份当前桌面 glow 版：复制 `C:\Users\m\Desktop\claude-hud.exe`（当前 MD5 `38928115adae42f7b4eeb2fdd9b87b55`）到 `D:\公司项目\claude\临时文件\claude-hud-glow-v1.2.6.exe`。
2. 记录当前运行进程 PID（2026-12-23 17:55 为 PID 24920，工作集 168.8 MB），仅按该 PID 结束进程（不得用 `taskkill /IM` 通配）。
3. 复制 `D:\公司项目\claude\开发\claude-hud-cpu\target\release\claude-hud.exe` 覆盖桌面副本；核对 MD5 为 `cfaa14ec697e3c3b5ea4ed08812595c6`。
4. 以 `explorer.exe "C:\Users\m\Desktop\claude-hud.exe"` 启动（不继承终端环境变量）。
5. 验证：新 PID 工作集 12–17 MB；`%APPDATA%\claude-hud\diagnostics.log` 出现 `poll` 行与 `geom` 行；面板外观、会话行、拖动、双击改名正常；无残留测试进程。

## 10. 回滚步骤

- 停当前新进程（按 PID）；将 §9 第 1 步备份的 glow 版复制回桌面；`explorer.exe` 启动；核对 MD5 `38928115…`、诊断日志恢复 `geom ppp=… win_px=…` 与内存约 170 MB。
- 更早的 wgpu 原始 1.2.6 备份在 `D:\公司项目\claude\临时文件\claude-hud-v1.2.6-old.exe`（MD5 `b18004c9e6eafa1b7a07244ee4fe77d2`，非必要不回到该版本）。
- 源码回滚：副本仓 `git checkout <ticket 提交>` 即可；原 `claude-hud` 目录未改动，不需要回滚。

## 11. 未发版与只读核对

- 版本号仍为 `1.2.6`；未 `git push`、未创建 GitHub Release、未替换桌面 exe。
- 原目录 `D:\公司项目\claude\开发\claude-hud`：`git status --short` 仅余此前已存在的 4 个修改文件（`Cargo.lock`、`Cargo.toml`、`docs\工作日志.md`、`src\ui.rs`，即本地 glow 构建改动），HEAD `d7f991c`；本次 tickets 未新增任何改动。
- 桌面 `C:\Users\m\Desktop\claude-hud.exe`：MD5 `38928115adae42f7b4eeb2fdd9b87b55`、8,604,160 字节、mtime 2026-12-23 15:58:20，与原 glow 构建一致；用户运行 PID 24920 全程未被触碰。
- 副本 `grep -rnE "eframe|egui|wgpu|glow|winit|raw_window_handle" src Cargo.toml`：62 行命中全部为注释/文档说明；`Cargo.toml` 0 命中、`Cargo.lock` 0 命中。

## 12. 结论

改造达成目标：常驻内存 12–17 MB（20 MB 量级），CPU 略低于旧版，无显卡驱动模块；外观与功能经记录器测试、DIB 测试、真机操作与新旧截图比对验证与现行版一致。建议在补做 24 小时长跑（可用已备脚本）与人工点验中文输入法组合输入后换装。
