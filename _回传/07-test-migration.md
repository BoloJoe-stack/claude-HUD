# 回传：ticket 07 测试迁移与验收收口

- 改前 revision：`370aa12`（ticket 06 验收提交）
- 改后 revision：`fef9e26`（代码测试提交 `bd83334` + 验收报告提交 `fef9e26`）

## 结构计数

- 变更文件数：2（未新增模块、未改生产代码）
  - `src/ui.rs`：+408 行（仅在 `#[cfg(test)]` 模块追加 16 条测试 + 1 个 `bar_colors_by_y` 测试辅助）
  - `docs\验收报告-无GPU渲染改造.md`（新增，约 130 行）
- 测试总数：`cargo test --release --offline` = **370 bin + 2 e2e** 全绿（ticket 06 为 354+2，本票 +16）
  - UI 测试 94 → **110** 条；非 UI 260 条 = 原版非 UI 247 条全保留 + 新增模块自带 13 条（geom 2 / native 6 / paint 5）
- 原版 124 条 UI 测试统计：
  - **79 条同名存在**（65 条此前已保留 + 14 条本票补齐同名迁移：`the_minimum_height_fits_the_header_and_one_whole_session`、`in_the_right_group_the_state_word_sits_left_of_the_timer`、`every_session_is_drawn_when_there_are_more_sessions_than_fit`、`a_digit_heavy_name_gets_the_full_budget_not_a_digit_shrunk_one`、`the_context_line_is_three_quarters_of_the_state_word`、`pressing_on_text_still_drags_the_window`、`the_interactive_rect_is_the_whole_window_not_the_content_area`、`a_drag_at_150_percent_follows_the_cursor_in_physical_pixels`、`resizing_from_the_left_edge_converges_while_the_cursor_stands_still`、`the_visible_sessions_are_all_differently_coloured_even_if_more_sessions_exist`、`a_session_keeps_its_colour_when_the_visible_count_changes`、`resizing_the_window_does_not_recolour_the_rows_that_stay_visible`、`the_bar_colour_identifies_the_session_not_its_state_or_position`、`only_hermes_rows_draw_no_band_and_count_only_hermes`）
  - **37 条由改名/合并/等价测试覆盖**（含 egui 字体栈内部机制 6 条改写为 GDI 字体规则测试；背景命令/两者并存/无子代理连线/多来源系列/首扫前省略/分隔线颜色/最小宽度/中文名测量/顶栏与会名不走数码/自动贴合两条等）
  - **8 条删除**：旧「整屏透明画布 + 区域裁剪」架构或 egui 帧内去重机制专属（面板偏移绘制、版面尺寸与屏幕矩形不同、静止光标只报一次、去重帧不动面板、仅画在画布槽位、画布不覆盖整屏、角落面板拉回画布、面板大于画布裁剪）；新模型窗口=面板，等价风险由启动夹取/拖动缩放夹屏/自动贴合/整窗交互区测试与真机验证覆盖
  - 逐条映射写在 `docs\验收报告-无GPU渲染改造.md` §6 与 ticket 07 报告中
- 编译警告：**20 条**（与 ticket 06 相同，本票无新增）

## 关键旧串残留

`grep -rnE "eframe|egui|wgpu|glow|winit|raw_window_handle" src Cargo.toml`：共 **62 行**，全部为注释/文档说明；`Cargo.toml` 0 命中、`Cargo.lock` 0 命中（唯一代码行带注释为 `src/ui.rs` 的 `post_wake(hwnd); // …替代 egui 重绘请求`）。

## 改动文件清单

- `src/ui.rs`：追加 ticket 07 迁移测试 16 条 + `bar_colors_by_y` 辅助（仅测试模块）
- `docs\验收报告-无GPU渲染改造.md`：完整验收报告（目标背景、提交链、内存/CPU 对比、功能外观清单、测试统计与删除说明、新旧截图差异报告、已知差异与风险、换装与回滚步骤、未发版与只读核对、结论）
- 临时目录（非仓库）新增：`hud-ticket07-fixture.py`、`hud-ticket07-compare.ps1`、`hud-ticket07-addtests.py`、`hud-ticket07-addtests2.py`；证据 `hud-ticket07\compare.log`、`diff_stats.json`、`band_stats.json`、`s1_* / four_* / s2_* / s3_*` 截图

## 验收实测

### 构建与测试

- `cargo build --release --offline`：成功；产物 `target\release\claude-hud.exe` 1,313,792 字节，MD5 `cfaa14ec697e3c3b5ea4ed08812595c6`；警告 20 条。
- `cargo test --release --offline`：**370 passed + 2 e2e passed，0 failed**。

### 全量截图比对（隔离环境变量夹具；旧 glow 版只读运行，两版各自独立 PID，仅按自身 PID 结束；无鼠标模拟）

夹具：s1（多来源 hermes/claude×2/dsh、长名、子代理+后台、HUD 覆盖 > 注册表名、危险阈值色）、four（4 行自动贴合）、s2（宿主退出「已退出」）、s3（空列表）。脚本 `D:\公司项目\claude\临时文件\hud-ticket07-compare.ps1`，日志 `hud-ticket07\compare.log`。

| 夹具 | 尺寸（两版一致） | 最佳 dy | diff>30 | diff>90 | diff>250 | 旧/新墨迹行带数 |
|---|---|---:|---:|---:|---:|---|
| s1 | 320×436 | +1 | 6.51% | 5.18% | 3.16% | 17 / 17 |
| four | 320×387 | +1 | 5.89% | 4.71% | 3.10% | 15 / 15 |
| s2 | 320×199 | +1 | 6.33% | 4.98% | 3.01% | 9 / 9 |
| s3 | 320×160 | +1 | 1.92% | 1.28% | 0.44% | 5 / 5 |

- 差异归类：dy=+1 为旧版窗口/区域盒 1px 非客户区偏移；主体为 egui（skrifa 灰度）与 GDI `ANTIALIASED_QUALITY` 字形光栅化边缘差异 + 1px 字宽/取整；文字内容、颜色、字号、间距、行距、自动贴合高度（s1 436 / four 387 / s2 199 / s3 160）与旧版一致；计时同秒一致；无可消除的明显版式差异，未改生产代码。
- 内存同步复核：旧 161.0–163.3 MB WS / 101.6–104.5 MB 私有 / 337 句柄 / 114.8 MB 显卡模块；新 11.7–12.7 MB WS / 2.2–2.7 MB 私有 / 138 句柄 / 0 MB 显卡模块。

### 报告与原目录/桌面只读核对

- 验收报告：`D:\公司项目\claude\开发\claude-hud-cpu\docs\验收报告-无GPU渲染改造.md`
- 原 `D:\公司项目\claude\开发\claude-hud`：`git status --short` 仍只有此前 glow 改动的 4 个修改文件（Cargo.lock、Cargo.toml、docs\工作日志.md、src\ui.rs），HEAD `d7f991c`；`target\release\claude-hud.exe` MD5 `38928115adae42f7b4eeb2fdd9b87b55`（8,604,160 B）未变。
- 桌面 `C:\Users\m\Desktop\claude-hud.exe`：MD5 `38928115adae42f7b4eeb2fdd9b87b55`、8,604,160 B、mtime 2026-12-23 15:58:20，未被改动；用户运行进程 PID 24920 全程未触碰（17:55 检查仍在，WS 168.8 MB）。
- 提交链：`791a24b ... 370aa12 bd83334 fef9e26`（完整链见报告 §2）。

## 未完成项

- 24 小时长跑未在本次会话内完成（ticket 06 已做 20 分钟采样 + 3000 帧/拖动/改名压力，脚本 `临时文件\hud-ticket06-soak24h.ps1` 已备）。
- 真实中文输入法组合输入未自动化/人工实测（原生 EDIT + Unicode WM_CHAR 已验证）。
- 系统 DPI 热切换 / 多显示器热插拔未实机操作（1.5× 临时构建 + 单测覆盖）。
- 缺中文字体弹框未真机触发（代码路径 + 单测覆盖）。
- 20 条编译警告为保留/预留项，未清理。
- 未发版、未 push、未替换桌面 exe（版本仍 1.2.6）。
