# 回传：ticket 02 显示列表与 GDI 绘制

- 改前 revision：`cc8ad4a`（ticket 01 验收提交）
- 改后 revision：`7c1b8a3`（`feat(ticket-02): display-list layout and GDI CPU rendering`）

## 结构计数

- 变更文件数：4（修改 3 + 新增 1）
  - 新增：`src/paint.rs`（536 行：DrawOp、GDI TextEngine、`render_ops`、字号名义高度、字体文件→字体面映射）
  - 修改：`src/ui.rs`（+1439/-22：显式游标版面、`layout_panel`、`render_frame`、33 条新测试）、`src/native.rs`（+87/-22：`Surface::dc/clear_opaque/apply_rounding`、圆角覆盖率抽取）、`src/main.rs`（+1：`mod paint`）
- 依赖：未改（仍只有 chrono / serde / serde_json）
- 测试总数：`cargo test --release --offline` = **329 bin + 2 e2e** 全绿
  - ticket 01 为 296 bin + 2 e2e；本票 +33（paint 5、native +1、ui 记录器/渲染 27）
  - 新增覆盖：四段间距 16/14/8/38、分隔线紧贴顶栏 0pt、行距 58、分区条合计 48、默认 320×412 装四条、最小宽度退化表（170/190/200/220）、6 字符长计时门槛=222（`first_two_char == MIN_INNER_WIDTH`）、右缘对齐、右组共中心线、长名截断与不压右组、上下文阈值色/`上下文 --`、子代理/后台文案与窄窗退让、徽标与 token 不重叠、折线端点与越界退化、顶栏总量与行 token、非 Claude 不显示 0 token、多来源分区条/计数/段序/假粗体重绘两遍、已退出标签、改名缓冲显示、字体族规则、色块与分隔线颜色、空列表/首扫前文案、DIB 实际落墨与圆角透明
- 编译警告：**33 条**（ticket 01 为 41 条，减少 8 条）；全部为 ticket 04/05 才接回的保留代码无调用者（`cursor::*`、`screen::clamp_onto_nearest_monitor_points`、`window::set_region`、`names::save_to`、`view::aggregate/build_rows`、`geom` 预留辅助、`native` 预留常量等），无新增未知警告

## 关键旧串残留

对 `src` 与 `Cargo.toml` 执行 `grep -rnE "eframe|egui|wgpu|glow|winit|raw_window_handle"`：

- 共 60 行，**全部在注释里**；`Cargo.toml` **0 命中**、`Cargo.lock` **0 命中**。
- 唯一"代码行带注释"：`src/ui.rs:964` 的 `crate::native::post_wake(hwnd); // …替代 egui 重绘请求`（只是注释提到 egui）。
- 其余为 ticket 01 保留的历史说明注释（`paint.rs` 顶部对比旧版 egui、`ui.rs` 常量注释等），无实际依赖。

## 改动文件清单

- `src/paint.rs`（新增）
  - `Family::{Proportional,Text}`、`DrawOp::{Rect,Line,Text}`（逻辑点坐标，Text 带布局量得的 width）
  - `nominal_height`：沿用旧版实测名义高度（Text 族 17→22、13→17；比例族 11.25→12、15→16、17→18）
  - `runs`：比例族中 `0-9` 与 `:` 走数码子集、其余中文字体；Text 族全部中文字体
  - `TextEngine`：`AddFontMemResourceEx` 注册内嵌数码子集一次；中文字体用系统字体面（`msyh.ttc`→Microsoft YaHei、`Deng.ttf`→DengXian、`simhei`→SimHei、`simkai`→KaiTi、`simfang`→FangSong、`simsun.ttc`→SimSun、`segoeui`→Segoe UI），不把字体文件字节常驻内存；按 `(字号, 种类)` 缓存 HFONT；`GetTextExtentPoint32W` 分段量宽、文本按共享基线（`TA_BASELINE`）绘制，灰度抗锯齿（`ANTIALIASED_QUALITY`）
  - `render_ops`：矩形/线用 GDI 实心填充，文本走 TextEngine
- `src/native.rs`：`Surface` 新增 `dc()`、`clear_opaque()`（清不透明底）、`apply_rounding()`（按圆角覆盖率写回 alpha 并预乘 RGB，覆盖 GDI 写入的 alpha 字节）；圆角覆盖率抽成 `rounded_coverage`；新增 1 条单测
- `src/ui.rs`
  - 布局：`layout_panel`（显式纵向游标 + 绘制指令，含顶栏/分隔线/分区条/首扫前省略/空列表/可见条数 fit/颜色分配/行命中矩形 `RowHit`）；`draw_row_layout`（色块、会名截断与改名缓冲、右组计时+状态词、第二行上下文+Claude 行 token、子代理/后台徽标与退让、直角折线、行尾线或分区条）；`header_text`、`paint_right`、`name_budget`、`row_name`、`running_label`、`subagent_link_ops`
  - 生产接线：`ui::run` 建 `TextEngine`（字体面来自 `pick_font` 路径映射），每帧读快照并应用 `registry`/`names` 覆盖，调 `render_frame` → `clear_opaque` + `render_ops` + `apply_rounding` + `present`
  - `WIDTH_RESERVE` 1.0 → 2.75（GDI 整数像素度量下使 6 字符长计时门槛精确回到 222，见下）
- 测试：paint 5 条 + native 1 条 + ui 27 条（均走同一份 `layout_panel` 指令列表；另有 1 条直接渲染到 `Surface` 检查 DIB 落墨与圆角透明）

## 验收实测

### 构建与测试

- `cargo build --release --offline`：成功；警告 33 条（原因见上）；产物 `target/release/claude-hud.exe` **1,255,936 B**
- `cargo test --release --offline`：**329 passed + 2 e2e passed，0 failed**

### 内存实测（隔离环境，运行 5 秒后读取，新旧同一夹具同时启动）

| 进程 | 工作集 | 私有提交 | 句柄 | 模块数/合计 | 显卡相关模块 |
|---|---:|---:|---:|---:|---:|
| 旧 glow 版（只读参考） | 160.6 MB | 101.4 MB | 337 | 62 / 188.9 MB | 114.8 MB（igc64 79.7、igxelpgicd 21.5…） |
| **新 CPU 版** | **12.8 MB** | **2.7 MB** | 138 | 25 / 34.2 MB | **0**（仅 gdi32/gdi32full 等） |

新进程已加载模块只有系统基础 DLL + claude-hud.exe（1.2 MB）与 GDI 相关，无 ig*/d3d*/dxgi/vulkan/opengl。20 MB 量级达成。

### 截图比对（隔离夹具：4 条会话，含 working/waiting/error/done→idle、长名、不同 token/上下文）

- 夹具与截图：`D:\公司项目\claude\临时文件\hud-ticket02\`（`config.json`、`sessions\s1..s4.json`、`old.png`、`new.png`；脚本 `D:\公司项目\claude\临时文件\hud-ticket02-shot.ps1`）
- 进程：旧版与新版本各自以独立 PID 启动并只按该 PID 结束（旧版窗口为整屏画布 + 区域裁剪，截取区域盒 320×387；新版窗口即面板 320×412，高度自动贴合属 ticket 04）。原 `claude-hud` 目录、桌面 exe、用户正在运行的进程均未触碰。
- 对齐：旧截图面板比新截图低 1px（旧窗口边框/区域盒偏移），内容坐标为 dy=+1 后对齐。对齐后：
  - 顶栏文字、分隔线 y、色块（x=8..15，高 20）、四段行内/行间位置逐项一致（例：行首色块 old y43..62 / new y42..61；行距 94；上下文行 bbox x8..88 vs 8..87）
  - 色块颜色逐条一致（绿 `#0f6b2e`、蓝 `#1565c0`、红 `#b31f1f`、金 `#a16207`）；状态词与分隔线颜色一致（ticket 02 期间修正了 GDI COLORREF 通道顺序 R/B 互换问题）
  - 像素差（阈值 >30，排除 1px 对齐后）：整图 6.57%（header 7.3%、各行约 6%）。差异来源逐项核对：
    1. **字形栅格化**：旧 egui（skrifa 灰度）与新 GDI `ANTIALIASED_QUALITY` 边缘像素不同（主体形状/位置/bbxx 一致，属不同光栅器）；
    2. **计时 ±1 秒**：两进程先后启动，旧 `04:05/05:12/02:10` vs 新 `04:06/05:13/02:11`；
    3. **25 字长名少显示 1 字**：旧显示 11 字+`…`，新显示 10 字+`…`。原因：GDI 整数像素度量与旧 egui 浮点度量差约 1.4pt（本行旧预算约 201.8、新 200.25，差一字门槛 201）；为保住 `MIN_INNER_WIDTH=222`（6 字符长计时门槛）把 `WIDTH_RESERVE` 定在 2.75，属于已知的 1px 级取舍，已在 `WIDTH_RESERVE` 注释与测试中写明。
  - 结论：版式、颜色、间距、右对齐基准与截断规则一致；可肉眼见差异仅为上述长名 1 字与光栅化边缘。

### 字体高度与宽度实测（GDI，ppp=1）

- 名义高度（`nominal_height`）：Text 17→22、Text 13→17、Prop 11.25→12、Prop 15→16（与旧版 egui 版式数值一致，四段间距与行距 58 的测试以此为准）。
- GDI 实际 `CreateFont(-round(size))` 度量（Microsoft YaHei）：17→tmH 23、15→20、13→19、11→11；绘制时按 `(名义高 - tmHeight)/2` 在名义框内垂直居中，并用共享基线对齐数码/中文混排 run。
- 宽度（GDI 实测）：`等待确认`@15=60、`工作中`@15=45、`上下文 36%`@11=57、`子代理 12`@11=51、`子代理 1 后台 1`@11=85、数码 `02:05`@15=51、`59:59`@15=51、`999:59`@15=63、`…`@17=14、`示例…`@17=48、`示例方…`@17=65。
- 与旧版差异：宽 1px 级（如 `上下文 36%` 旧 bbox 81px、新 80px）；为保 222 门槛的 `WIDTH_RESERVE` 调整如上。
- 缺中文字体路径：`TextEngine::new(None, …)` 回落 `Segoe UI` 不 panic（paint 测试 `measure_is_additive_over_runs_and_never_panics_without_cjk`），`ui::run` 仍按旧逻辑弹「中文字体缺失」说明。

## 未完成项

- ticket 03：完整数据口径接线复核（本票已把快照的行、注册表、names 覆盖、账本视图接上；03 剩余的边界文案/优先级细节测试与复核按流程留给 03）。
- ticket 04：窗口拖动/缩放/夹屏/位置记忆回写、按条数自动贴合高度（当前窗口固定 320×412，旧版对齐时会自动缩到 387）、DPI/换屏重贴合、置顶切换。
- ticket 05：双击/三击改名交互（当前仅支持布局层显示改名缓冲文字）与编辑弹窗/中文输入法/落盘。
- ticket 06：24 小时长跑内存采样、非白背景圆角复核、诊断 geom 行更新为纯 CPU 窗口模型字段（目前仍用 ticket 01 的等价行）、CPU/重绘开销核对。
- ticket 07：旧版 81 条 egui 渲染测试中尚未迁移的部分（本票已移植核心版式/配色/来源/子代理/截断 27 条；egui 字体栈内部行为类测试按 spec 重写为 GDI 字体规则 5 条）。
- 33 条编译警告（ticket 04/05 接回后回落）；未发版、未 push、未替换桌面 exe。
