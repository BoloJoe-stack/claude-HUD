# 回传：ticket 01 骨架与空窗口

- 改前 revision：`791a24bbc22101d7ce1552f8c458142bd1656a77`
- 改后 revision：`59669c5`（完整哈希见 `git log -1`，提交 `feat(ticket-01): Win32 layered window skeleton with CPU-painted panel`）

## 结构计数

- 变更文件数：9
  - 修改：`Cargo.toml`、`Cargo.lock`、`src/main.rs`、`src/ui.rs`、`src/window.rs`、`src/cursor.rs`、`src/screen.rs`
  - 新增模块：`src/geom.rs`、`src/native.rs`
- 新增模块 2 个：`geom`（内部几何/颜色类型，替代 egui 基础类型）、`native`（Win32 分层窗口 + GDI 32 位 DIB 双缓冲）
- 行数：`src/ui.rs` 2916（原 8400）、`src/geom.rs` 273、`src/native.rs` 622、`Cargo.toml` 12
- Cargo.lock 包数：398 → 44（已无 eframe/egui/wgpu/glow/winit/raw-window-handle）
- 依赖仅保留：chrono、serde、serde_json
- 测试数：`cargo test --release --offline` = **296 bin + 2 e2e** 全绿
  - 原 bin 371 中保留 296（非 UI 模块 247 全部保留 + 原 UI 纯逻辑 43 + 新增 geom 2 + native 4，UI 保留清单见下）
  - 删除原 UI 中依赖 egui 渲染夹具的测试 **81 条**（egui 字体栈内部行为、run_frame/shapes 判据、App 自动贴合会话状态等），按 spec「测试迁移」留待 ticket 07 迁到显示列表记录器
  - UI 保留的 43 条：字体候选/校验/缺字说明、桥接心跳与 dsh/hermes 过滤、pick_font 系列、颜色分配与对比度、状态色对比度、字号常量、上下文文案、fmt_subagents、truncate_to_width、poll_once 系列与僵尸判定/回收 pid、mark_host_gone、should_save_pos、计时切换、颜色稳定性、resize_direction_at，以及 5 条由旧 egui 拖动夹具改写为直接调 `plan_drag` 的拖动/缩放测试

## 关键旧串残留

对 `src` 与 `Cargo.toml` 执行 `grep -rnE "eframe|egui|wgpu|glow|winit|raw_window_handle"`：

- 总命中 55 行：**全部是注释/文档**，无代码依赖引用；`Cargo.toml` 无命中；`Cargo.lock` 无命中。
- 唯一的「代码行带注释」是 `src/ui.rs` 中 `crate::native::post_wake(hwnd); // ...替代 egui 重绘请求`（注释里出现 egui 二字）。
- 其余命中为旧注释中保留的历史说明（如 `window.rs`/`screen.rs` 模块头解释「为什么不再用 egui 视口命令」、ui.rs 常量注释等），未逐条删除，属可接受残留。

## 改动文件清单

- `Cargo.toml`：移除 eframe/egui/raw-window-handle 依赖；保留 chrono/serde/serde_json
- `Cargo.lock`：重新生成（398 → 44 包）
- `src/geom.rs`（新增）：`Pos2`/`Vec2`/`Rect`/`Color32`/`ResizeDirection` 与 `pos2`/`vec2` 辅助，含运算与 2 条单测
- `src/native.rs`（新增）：Win32 FFI（`WS_POPUP` + `WS_EX_LAYERED|TOOLWINDOW`，配置置顶加 `WS_EX_TOPMOST`）、消息循环（`WM_APP+1` 唤醒、`WM_TIMER`、`WM_PAINT`/`WM_ERASEBKGND`/`WM_DESTROY`→`KillTimer`+`PostQuitMessage`）、`Surface`（CreateDIBSection 32bpp 自上而下 + `UpdateLayeredWindow` 预乘 BGRA）、`fill_rounded_premul` 纯函数（10pt 圆角逐像素覆盖率抗锯齿）、DPI 声明与查询、4 条单测
- `src/main.rs`：注册 `mod geom;`、`mod native;`；`ui::run()` 返回类型改为 `Result<(), String>`（失败路径的 `show_message` 逻辑不变，CLI 分支未改）
- `src/ui.rs`：重写为 ticket 01 骨架
  - 保留：`SnapshotData`、常量、字体探测/校验与 `no_cjk_message`、`poll_once`/`host_is_gone`/`bridge_*`、`diag_log`/`physical_window_rect`、纯逻辑（颜色分配、状态色、格式化、`truncate_to_width`、`state_text`、`plan_drag`/`resize_direction_at`、`PanelFit`/`auto_fit_target`/`plan_auto_fit`）及 43 条测试
  - 新 `run()`：DPI 感知 → 配置读取 + 中文字体缺失检查（读完即丢字节）→ 位置可信性判定 + `screen::clamp_with` 夹回可见桌面（夹动则回写配置）→ 创建分层窗口（初始 320×412 逻辑点）→ `window::remove_border` → 按窗口 DPI 复核 ppp 并必要重算 → DIB 渲染白色圆角面板（radius=10×ppp，`PANEL_FILL` 纯白）→ `UpdateLayeredWindow` → `ShowWindow(SW_SHOWNOACTIVATE)` → 1 秒定时器 → 启动轮询线程（唤醒改为 `PostMessageW(WM_APP+1)`）→ 消息循环（每次唤醒/定时器读快照并重绘；首次唤醒写诊断行）→ 退出置 `alive=false` 并 join 轮询线程
  - `spawn_poller`：参数由 `egui::Context` 改为 `hwnd: isize`；`ctx.request_repaint()` 改为 `crate::native::post_wake(hwnd)`；其余 poll_once/增量/账本/注册表/僵尸逻辑原样
  - 模块级临时 `#![allow(dead_code)]`（注释说明：未接回的纯逻辑在 ticket 02–04 启用后删除）
- `src/window.rs`、`src/cursor.rs`、`src/screen.rs`：`egui::` 类型改为 `crate::geom::`；`window::set_region` 签名同步改为 `crate::geom::Rect`（ticket 01 无调用者，因画布/区域方案取消）；其余行为与测试未动

## 验收实测

- 构建：`cargo build --release --offline` 成功；警告 **41 条**（原 5 条 + 新增 36 条，均来自「ticket 02–07 才接回」的保留代码：`names`/`cursor`/`screen`/`window::set_region`/`view::aggregate`/`build_rows`/`section_count` 等当前无调用者；`geom`/`native` 中少量预留辅助；无未知警告）。测试：`cargo test --release --offline` **296 bin + 2 e2e** 全绿。
- 产物体积：`target/release/claude-hud.exe` **1,148,416 B**（原 glow 版 8,604,160 B）。

### 真机验证（隔离环境：临时 APPDATA / config / sessions / projects / claude-sessions / names；脚本：`D:\公司项目\claude\临时文件\hud-ticket01-test.ps1` 与 `-b.ps1`，数据目录 `临时文件\hud-ticket01*`）

- 进程：PID 自启自停（只按自己启动的 PID 结束）；用户正在运行的 claude-hud 未被触碰；原 `claude-hud` 目录未改动。
- 运行 8 秒实测（配置 `window_pos=[100,100]`、`always_on_top=true`）：
  - 工作集 **11.44 MB**（PeakWS 28.01 MB，来自启动时读取 `msyh.ttc` 做字体校验的瞬时分配，随后释放）
  - 私有提交 **2.36 MB**，句柄 135，线程 7
  - 已加载模块 24 个 / 合计 33.1 MB（Top：Shell32 7.98 MB、KERNELBASE 4.12 MB、combase 3.73 MB、ntdll 2.48 MB、USER32 1.92 MB、claude-hud.exe 1.14 MB、gdi32full 1.19 MB；**无任何 ig* Intel 显卡驱动 / DXGI / Vulkan / OpenGL 模块**）
- 窗口：`HWND=8684` 可见；`GetWindowRect=100,100,420,512`（= 320×412 逻辑点 @100%）；`EXSTYLE=0x80088`（LAYERED=True、TOPMOST=True、TOOLWINDOW=True）
- 截图：`D:\公司项目\claude\临时文件\hud-ticket01\shot.png`（320×412，整窗白色面板，中心像素 RGB(255,255,255)）。备注：截图处桌面底色为白，屏幕上圆角与背景同色无法肉眼分辨；圆角透明/抗锯齿由 `native` 单测（角像素 alpha=0、中心 0xFFFFFFFF、存在 0<alpha<255 边缘像素、预乘通道 ≤ alpha）守住，待 ticket 02/06 接真实内容时再在非白背景上复核。
- `diagnostics.log`（临时 APPDATA 下，未污染真实日志）：
  ```
  dwm border removed = true
  geom win_px=[100,100,420,512] panel_pt=(100.0,100.0 320.0x412.0) ppp=1.000
  poll 1 行 | t01-sess=[T01测试会话|delta=N|tp=无路径|len=0|off=0]  [签名变了]
  registry 0 条：{}
  首次唤醒：rows=1 first_scan_done=true today_total=0
  ```
  ⇒ 轮询线程运行、`poll` 行落盘、快照更新触发唤醒并读到 `rows=1`、重绘路径执行。
- 启动夹回：第二组配置 `window_pos=[-484,603]`（历史事故坐标）→ 窗口矩形 `0,603,320,1015`（夹回左界），`config.json` 回写 `"window_pos": [0,603]`。
- 退出：向窗口 `PostMessage WM_CLOSE` → 进程 **4 秒内正常退出，ExitCode=0**（`WM_DESTROY`→`PostQuitMessage`→消息循环结束→`alive=false` 并 join 轮询线程）。

## 未完成项

- ticket 02–07 的全部内容（显示列表与 GDI 文本/版式、真实快照渲染、拖动/缩放/自动贴合、改名交互、圆角与多屏/DPI 收尾、测试迁移与验收）按计划未做。
- 81 条原 UI 渲染相关测试已删除，尚未迁移（ticket 07）。
- 41 条编译警告为过渡期保留代码无调用者所致；ticket 02/04 接回后应回落，`ui.rs` 的临时 `#![allow(dead_code)]` 届时删除。
- `window::set_region` 在 ticket 01 无调用者（画布/区域方案已取消，保留待 ticket 04 决定去留）；`native::Window::keep_topmost` 暂未被调用（创建时已用 `WS_EX_TOPMOST` 设好）；警告中两处 `apply` never used 是 `names::apply` 与 `registry::apply`（行渲染未接回，ticket 03 使用）。
- 未在真实生产数据目录上跑（按隔离要求用最小 state 夹具）；未做 24 小时长跑（ticket 06）。
