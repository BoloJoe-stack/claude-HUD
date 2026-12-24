# 回传：ticket 03 接入真实快照数据

- 改前 revision：`831ddf6b759696af454252c93913c634e08a71a9`（ticket 02 验收提交）
- 改后 revision：`7183a54eb8e4fc451dbc1686c92215e5bf57bea0`（`feat(ticket-03): wire real snapshot data and fix mixed-font GDI text advance`）

## 结构计数

- 变更文件数：2（未新增模块）
  - `src/paint.rs`：+15/−4（新增 `extent_for`，`measure` 与 `draw_text` 共用同一字体的度量；同步注释）
  - `src/ui.rs`：+330/−15（`resolve_row_names`、`wrap_text` + 顶栏折行、5 条新测试）
- 依赖未改（仍只有 chrono / serde / serde_json）
- 测试总数：`cargo test --release --offline` = **334 bin + 2 e2e** 全绿（ticket 02 为 329+2，本票 +5）
  - 新增：`context_and_token_keep_the_ruled_ink_gap_in_the_rendered_dib`、`name_priority_is_hud_then_registry_then_default_and_reloads_from_disk`、`a_section_boundary_band_is_skipped_when_the_next_row_does_not_fit`、`before_the_first_scan_never_claims_counts_or_totals`、`a_long_multi_source_header_wraps_to_the_content_width_instead_of_clipping`
- 编译警告：**33 条**（与 ticket 02 相同，未新增；均为 ticket 04/05 才接回的保留代码无调用者）

## 关键旧串残留

`grep -rnE "eframe|egui|wgpu|glow|winit|raw_window_handle" src Cargo.toml`：

- 共 61 行命中，**全部是注释/文档说明**；`Cargo.toml` 0 命中、`Cargo.lock` 0 命中。
- 唯一带代码的命中是 `src/ui.rs:980` 行尾注释（`// …替代 egui 重绘请求`）。

## 改动文件清单

- `src/paint.rs`：新增 `TextEngine::extent_for(size, kind, text)`（在测量 DC 上先选中该段字体再量宽），`measure` 与 `draw_text` 的段间推进都改走它。修复 ticket 02 遗留缺陷：原先 `draw_text` 推进 x 时调用的 `extent_px` 没有选字体，量的是上一次 `measure` 留下的字体，混排串（`上下文 N%`、`363.0K`、`子代理 1 后台 1`）的段位置错位、`%` 被画出排版框并侵占与今日 token 之间的间隙。
- `src/ui.rs`：
  - 新增 `resolve_row_names(rows, registry, names_dir)`：先 `registry::apply` 再读盘 `names::load_from(names_dir)` + `names::apply`；`run()` 的每轮唤醒都调用它（原为启动时读一次），因此运行中改 `names.json` 与注册表变化都在下一次重绘生效；HUD 覆盖表优先级最高。
  - 新增 `wrap_text` 并把顶栏改为按 `content_width` 折行（旧版 `ui.label` 会在 320pt 窗宽下把多来源+总量折成两行；新布局原先单行被右缘裁掉，如「全部 2.8M」只剩「全部 2」）。折行后 `header_h` 由折行后的实际行数累计，会话整体下移，与旧版一致。
  - 其余数据接线逐项复核确认与旧版一致（快照行/账本视图/首扫标志/注册表；状态词、已退出、阈值色、计时；今日 token 只对 Claude 行、仅非 Claude 行不写全机总量；子代理/后台文案与窄窗退让、折线与退化；多来源段序与顶栏分项计数、边界条只在下一条也可见时画；默认 320×412 装四条与截断）。

## 验收实测

### 构建与测试

- `cargo build --release --offline`：成功；警告 33 条（同 ticket 02，无新增）；产物 `target/release/claude-hud.exe` 约 1.26 MB。
- `cargo test --release --offline`：**334 passed + 2 e2e passed，0 failed**（ticket 01/02 的 329+2 无回归）。

### token 间距缺陷修复（实测像素）

根因与修复见上。旧版 vs 改正前 vs 改正后的墨迹间隙（同一行内 `上下文 N%` 最后一个字的墨迹右缘 → 今日 token 第一个字的墨迹左缘，减 1）：

| 位置 | 旧版 | 改正前（ticket 02） | 改正后 |
|---|---|---|---|
| `上下文 9%` / `0`（hud-ticket02 夹具，320×100%） | 10px | 4px | **10px**（`上下文` 墨迹右缘 62、`0` 左缘 72） |
| S1 第 2 行 `上下文 78%` / `2.4M` | 9px（72→82） | — | **9px**（71→81） |
| S1 第 3 行 `上下文 36%` / `363.0K` | 10px（72→83） | — | **10px**（71→82） |
| S2 第 1 行 `上下文 12%` / `0` | 9px（72→82） | — | **9px**（71→81） |

布局侧仍按 `排版宽 + ITEM_SPACING_X(8)` 排 token（新回归测试断言 `tok.x == ctx.x + ctx.width + 8`，且渲染出的上下文墨迹不超出排版框、墨迹间隙 7～12px）。

### 截图比对（隔离环境变量夹具；脚本与证据在 `D:\公司项目\claude\临时文件\`）

夹具：`hud-ticket03-fixture.py` 生成 `hud-ticket03\s1|s2|s3`；截图脚本 `hud-ticket03-shot.ps1`（旧版用原 `claude-hud\target\release\claude-hud.exe` 只读运行；两版各自独立 PID 启动、只按自己的 PID 结束；旧版区域裁剪、新版窗口即面板；旧版自动贴合更高，按顶部 412 裁剪比对）。

- **S1 多来源 + 长名 + 子代理/后台并存 + 名字优先级 + 危险阈值色**（`s1_old.png` / `s1_new.png` 320×412）
  - 夹具：hermes 行（Done，95% 红）、claude 等待行（Waiting，78% 红，注册表有名字、`names.json` 也有覆盖 → 显示「HUD覆盖名」）、claude 长名行（Working，含 Agent 未回执 + Bash 后台命令 → 「子代理 1 后台 1」，36%，今日 token 363.0K）、dsh 行（Working，22%）。
  - 结果：顶栏两版都折行为「● 会话 · 4 个（hermes 1 · claude 2 · dsh 1） · 全部」/「2.8M」；分区条 hermes / claude、注册表名、HUD 覆盖名（压过注册表）、长名截断「这是一个非常非常长的…」、状态词/计时/上下文/今日 token/子代理+后台徽标/直角折线均与旧版一致。
  - 对齐后像素差（阈值 >90 的 RGB 差和）：**5.99%**（dy=1，旧版比新版整体高 1px：GDI 与 egui 的行高/栅格取整差），差异全部来自字形抗锯齿边缘（egui skrifa vs GDI 灰度）与 1px 级字宽取整；文字内容、颜色、四段间距、行距 94、左右缘基准一致。
  - 已知可见差异：新版窗口固定 320×412 只画得下前 3 行（旧版自动贴合更高，还能看到第 4 行 dsh 的上半截）——自动贴合属 ticket 04，不在本票；本票只比较前 3 行与顶部区域。
- **S2 宿主退出（已退出标签）**（`s2_old.png` / `s2_new.png`；poll_interval_ms=3000）
  - 夹具：一条正常会话 + 一条 `claude_pid` 指向临时 `claude.exe`（ping.exe 改名副本）的会话；启动后杀掉该进程，在「连续两轮确认」窗口内截图。
  - 结果：两版第二行均显示灰色「已退出」+ 原计时，且下一轮后该行被移除（调试截图 `s2\dbg_new_c.png` 顶栏变 1 个）；正常行、文案、颜色一致。对齐后像素差 **5.24%**（dy=1，同为字形边缘差异）。
  - ⚠️ 踩坑记录：PowerShell `Start-Process -PassThru` 的进程对象在杀进程后仍持有进程句柄，HUD 侧 `OpenProcess` 仍成功 → 一直判「活着」；脚本里 `WaitForExit()+Close()` 释放句柄后两版立即正确显示「已退出」。这是夹具脚本问题，不是挂件缺陷（旧版同样表现）。
- **S3 空列表**（`s3_old.png` / `s3_new.png`）
  - 两版均显示「● claude 会话 · 0 个」、分隔线、「没有活跃会话」；像素差 **1.27%**。
- **首扫前**（`first_scan_done=false`）：未做实时截图（首轮扫描在毫秒级完成，窗口太短），由单测 `before_the_first_scan_never_claims_counts_or_totals`、`the_context_text_covers_unknown_and_empty_list_cases` 覆盖：首扫前不写 `0 个`/数量/`全部 N`/`没有活跃会话`；多来源时也只写「● 会话」。
- **名字优先级**：单测 `name_priority_is_hud_then_registry_then_default_and_reloads_from_disk` 逐步验证「只有注册表 → 写 names.json（HUD 赢）→ 注册表再改名（HUD 仍赢）→ 删 names.json（回落注册表新名）→ 删注册表（回落默认名）」，且每次改文件后调用同一 `resolve_row_names` 即生效（无重启）；截图 S1 同时可见注册表名与 HUD 覆盖名。

### 内存实测（同一轮隔离运行，Windows PowerShell）

| 进程 | 工作集 | 私有提交 | 句柄 | 模块数 | 显卡相关模块 |
|---|---:|---:|---:|---:|---:|
| 旧 glow 版（只读参考） | 160.7～163.3 MB | 101.3～104.8 MB | 337 | 62 | 114.8 MB |
| **新 CPU 版** | **12.2～12.5 MB** | **2.5～2.7 MB** | 138 | 25 | **0** |

（`CommittedMemory` 在 PowerShell 上读回 0，沿用 ticket 01/02 口径以工作集/私有提交为准。）20 MB 量级保持。

## 未完成项

- ticket 04：窗口拖动/缩放/夹屏/位置记忆回写、按条数自动贴合高度（当前固定 320×412，S1 第 4 行因此不画）、DPI/换屏重贴合、置顶切换。
- ticket 05：双击/三击改名交互与编辑弹窗/中文输入法/落盘（布局层改名缓冲显示已保留）。
- ticket 06：24 小时长跑、非白背景圆角复核、diagnostics 几何行字段完善、CPU 开销核对。
- ticket 07：旧版 81 条 egui 渲染测试中尚未迁移的部分。
- 33 条编译警告待 ticket 04/05 接回后回落；未发版、未 push、未替换桌面 exe。
