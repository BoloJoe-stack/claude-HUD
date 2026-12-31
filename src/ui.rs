#![allow(dead_code)]
//! 界面层（ticket 01 骨架：Win32 分层窗口 + 纯 CPU 绘制）。
//!
//! 过渡说明：ticket 01 只交付空窗口与轮询链路；颜色分配、格式化、截断、拖动规划、
//! 自动贴合等纯逻辑暂时保留为后续 ticket（02–04）使用，尚未接回绘制，因此模块级
//! 暂挂 `#![allow(dead_code)]`（ticket 02/04 接回后删除）。

use crate::config;
use crate::cursor;
use crate::geom::{Color32, Pos2, Rect, ResizeDirection, Vec2, vec2};
use crate::model::State;
use crate::native;
use crate::paint::{self, DrawOp, Family, TextEngine};
use crate::paths;
use crate::poller;
use crate::procinfo;
use crate::screen;
use crate::state;
use crate::transcript;
use crate::usage;
use crate::view;
use crate::window;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 后台轮询线程写入、渲染线程每帧读取的快照。
///
/// 轮询**不在渲染线程**：首次轮询要读完整份 transcript（本机实测 5 个大会话共
/// 88 MB → 730 ms），放在帧里会把它变成一次可感的卡顿。
type Snapshot = Arc<Mutex<SnapshotData>>;

/// 快照里装的东西：这一轮的行 + 这一轮的今日 token 账本。
///
/// 账本与行**同一轮产出、同一把锁**：它们来自同一次后台扫描，分开放会出现
/// "行是这一轮的、数字是上一轮的"这种只有肉眼能看出来的错位。
#[derive(Default, Clone)]
struct SnapshotData {
    rows: Vec<view::Row>,
    ledger: usage::LedgerView,
    /// **第一次扫描是否已经落地。**
    ///
    /// 首轮要读完整份 transcript（本机实测 5 个大会话 88 MB → 730 ms），所以窗口开出来
    /// 的头一秒里快照还是 `Default` —— `rows` 空、`ledger` 空。**"空"有两种含义**：
    /// "扫过了，确实没有活跃会话"与"还没扫"。界面上原先把前者说了出来，于是每次启动都先
    /// 亮一句"● claude 会话 · **0 个** / 没有活跃会话"再改成真话（遗留 #6）。
    ///
    /// 这一位就是那个区分。与顶栏对 `ledger.day()` 的既有口径**同一条规矩**：
    /// **读不到 ≠ 0，读不到就少说一句，不编一个数出来。**
    first_scan_done: bool,
    /// 运行中会话的**实时名字**（`~/.claude/sessions/<pid>.json`，见 [`crate::registry`]）。
    ///
    /// 由轮询线程每轮重读（几个几百字节的小文件）；改名后不必等转录重写就能上屏。
    /// 渲染线程只拿它盖名字，不做 IO。
    registry: crate::registry::Registry,
}

// ---- 外观常量（用户 2026-09-14 裁定："UI 改成小游戏风格，白底黑边，数码字体"）----

/// 面板填充：**纯白、不透明**。用户上一版抱怨"背景和文字颜色一个颜色"（深灰底 +
/// 浅灰字），白底 + 黑字是这条抱怨的直接对策。
const PANEL_FILL: Color32 = Color32::WHITE;
/// 内容与面板边缘之间的留白。
///
/// ⚠️ 这里原本还挨着一个 `BORDER_WIDTH = 3.0`（粗黑描边）—— **2026-09-16 用户裁掉**：
/// "现在有一点点黑色的边框，**我希望去掉，纯白色**"。黑边是 2026-09-14 的"小游戏 HUD 框感"
/// 要求的，用户看过实机之后推翻了它。**这个常量连同描边一起删掉**，
/// 留白本身保留（去掉它文字会贴到窗口边上）。
///
/// 连带效果：内容区左右各让出 3pt（`inner_right` 不再扣描边），
/// 最小宽度那张退化表因此重测过。
const INNER_MARGIN: i8 = 8;
/// 白底上的正文颜色。用户点名要黑色（"背景和文字颜色一个颜色"的反面）。
const TEXT_COLOR: Color32 = Color32::BLACK;
/// 会名 / 状态词与计时 / 顶栏的字号。用户裁定：会名 17、状态 15（原为 13 / 12）。
const NAME_SIZE: f32 = 17.0;
const STATE_SIZE: f32 = 15.0;
const HEADER_SIZE: f32 = 13.0;

/// **第二行**（`上下文 N%` + 今日 token + `子代理 N`）的字号。
///
/// 两笔用户裁定叠起来：2026-09-15"**缩小 50%**"（= 状态词的一半），
/// 2026-09-22"**放大 1.5 倍**"（= 半个状态词再乘 1.5 = 状态词的 0.75）。
///
/// （旧注释叫它"第三行" —— 那是每会话**三行**那个版本的叫法，三行布局已被用户否掉，
/// 现在一行会话只有两行。同一个词残留在别处会让人以为界面上还有第三行。）
///
/// 写成 `STATE_SIZE * 0.75` 而不是 `11.25`：这个值**定义为状态词的一个比例**，
/// 状态词将来若改，它跟着走；写死数字会让两者悄悄脱钩。
///
/// ⚠️ 这一行**撑起整个会话块的高度**（见 `draw_row` 的 `ctx_row_h`）：字号一动，
/// 每条会话占的纵向空间就跟着动，默认窗口能装几条也会变 —— 别以为只是"字大了一点"。
const CONTEXT_SIZE: f32 = STATE_SIZE * 0.75;

/// 会话之间**额外**补的空白。用户 2026-09-15 裁定："每个会话的间距**扩大一倍**"。
///
/// ⚠️ 历史数字别再用：`29pt`（"第三行 → 下一行会名"）与 `52pt`（会名→会名）是
/// **每会话三行**那个版本（`881e951`）量的，而三行布局第二天就被用户否掉了。
/// 到本轮的基准版（`a407ba7`，两行布局）同一对量是 **58 / 88**（2026-09-16 复审实测）。
/// 也就是说：**"翻倍即 58"这句话只在三行时代成立**，两行时代是"补到 58"。
///
/// 见 `rows_are_spaced_twice_as_far_apart_as_before` —— 那个测试钉的是**最终效果 58**
/// （galley 原点差；同一处的视觉空隙是 46 = 58 − 第二行自己的 galley 高 12），将来谁动了
/// 行高、`rule()` 或 `item_spacing` 都会让它失败，而不是界面悄悄变回去。
///
/// ⚠️ **这个值随另外三个间距常量与行高联动。** 第三轮（行高显式钉死 + `item_spacing.y`
/// 清零 + 分隔线零占位 + `ROW_LINE_GAP`/`ROW_BOTTOM_GAP` 改写）把这条量到的间隔**整体压掉了
/// 9pt** —— 33 只能量到 49。故按实测补到 42，才回到 58。
/// （补偿量是**量出来的**，不是推出来的：`cargo test rows_are_spaced` 会把实测值打在
/// 失败信息里，"33 → 30"那版推算是错的，作废。）
///
/// 2026-09-22 又补了一次，**同一个手法、同一个理由**：第二行字号 7.5 → 11.25pt
/// ⇒ 那一行的 galley 高 8 → 12 ⇒ 会话块高 44 → 48、实测间距 58 → **62**，
/// 而默认窗 320×380 因此只装得下 3 条会话（`four_sessions_all_fit_at_the_default_size`
/// 立刻红 —— 用户 2026-09-17 专门报过"四个会话为什么只显示了 3 个"）。
/// 用户裁定**补这一头**：42 → **38**，于是 58 与"默认窗装 4 条"都回来，
/// 代价是会话之间**视觉空隙 50 → 46**（那一处的线上下不对称是刻意的：线属于上面那条会话）。
/// ⚠️ 别把 38 当成"审美值"去微调 —— 它是"让量到的效果回到裁定的 58"反解出来的。
/// 只要看见这条测试红，先想"是不是动了行高或另外三处间距"，别直接改这里的数字。
const EXTRA_ROW_GAP: f32 = 38.0;

/// 第一行 → 第二行（`上下文 N%`）的空隙 = **界面上量到的那个数**。
/// 用户 2026-09-15 第三轮裁定 **14pt**。
///
/// 这一条修的是**归属感**：改前是 8pt，而第二行 → 分隔线是 11pt —— 第二行离
/// **下面的线**比离**它注释的那一行**还远，读起来像掉队的注脚。
/// （注意 origin 间距给人的印象是反的：改前 origin 差 27pt，看起来很健康。
/// 差别全在第二行只有 8pt 高。）
const ROW_LINE_GAP: f32 = 14.0;

/// 第二行 → 分隔线的空隙 = **界面上量到的那个数**。
/// 用户 2026-09-15 第三轮裁定 **8pt**（改前 11pt）。
///
/// 与 [`ROW_LINE_GAP`] 配对：上大下小，第二行才明确"属于上面那一行"。
const ROW_BOTTOM_GAP: f32 = 8.0;

/// 分隔线 → 第一条会话的空隙 = **界面上量到的那个数**。
/// 用户 2026-09-15 第三轮裁定 **16pt**（改前 6pt）。
///
/// 改前顶栏到第一条会话只有 6pt，**比会话内部两行之间的 8pt 还紧** —— 顶栏（次要
/// 信息）与正文（主要信息）之间的空白比正文内部还小，层级是倒的。
const HEADER_GAP: f32 = 16.0;

/// 分隔线的线宽。与 egui 主题里那条 `1.0` 同值 —— 换掉画法前后像素不变。
const RULE_WIDTH: f32 = 1.0;

/// 分隔线（顶栏下一条、每两条会话之间一条）的颜色。**显式常量，不取主题。**
///
/// 2026-09-21 定：用户看过候选后裁定**保持现状的 `#BEBEBE`**（纯白底上对比 1.85:1，
/// 很淡 —— 与"线只出现在新模块开始处、模块内部不画线"的偏好一致）。
///
/// 为什么必须钉成常量：`egui::Separator` 的描边取自 **egui 主题**
/// （`visuals.noninteractive.bg_stroke`），浅色主题是 `gray(190)` = `#BEBEBE`、
/// **深色主题是 `gray(60)` = `#3C3C3C`**（画在纯白底上反而更重）。于是**同一个二进制
/// 在两台机器上长得不一样**，而这是本项目唯一一处主题依赖 —— 面板的底色、每个字、
/// 每根折线都是自己给的色值，只有这条线在跟着系统跑。
const RULE_COLOR: Color32 = Color32::from_rgb(0xBE, 0xBE, 0xBE);

/// 会话之间那条分隔线，**零占位、颜色自己给**。
///
/// 为什么不用 `egui::Separator`：
/// 1. 它自带一条 6pt 高的占位带（`spacing` 默认 6）、线画在正中间，于是"第二行 → 线"
///    会凭空多出 3pt —— 间距常量就不再等于界面上的数。与 [`row_line`] 钉死行高是同一个
///    目的：**凡是"间距"就不允许有隐式份量。**（原先靠 `spacing(0.0)` 取掉那条带。）
/// 2. **它的颜色没有任何参数可传**（`Separator` 结构体只有 `spacing` / `grow` /
///    `is_horizontal_line` / `classes`，没有 `stroke`），只能靠改写 `ui.visuals_mut()`
///    去影响它 —— 而那是**全局**的：同一个 `Ui` 上将来任何非交互控件都会连带变色。
///    自己画则颜色就地写死，见 [`RULE_COLOR`]。
///
/// 几何与原先逐点一致（`Separator` 内部也是 `painter.hline(rect 左..右, rect 中线 y)`），
/// 所以 [`EXTRA_ROW_GAP`] 与四段纵向间距里量到的数都不会动 ——
/// `the_four_vertical_gaps_are_the_ruled_ones` / `rows_are_spaced_twice_as_far_apart_as_before`
/// 就是这两条的守卫。
/// 会话行里"今日 token"那一格的字号与颜色。
///
/// 放在**第二行**（见 `draw_row` 里的说明：放第一行会把会名挤没，实测过）。
///
/// 字号**与同行的 `上下文 N%` 一致**（= `CONTEXT_SIZE`），这不是审美而是**代价**：
/// 同一行里两个字号不一致时，行高由**大的那个**说了算（见 `draw_row` 的 `ctx_row_h`），
/// 小的那个一分钱不省、还平白多一种字号要维护。这条是被一次试做钉下来的 ——
/// 当初把这格单独设成 15pt，行高直接从 8pt 涨到 16pt，`ROW_LINE_GAP` /
/// `ROW_BOTTOM_GAP` / `EXTRA_ROW_GAP` 连带都要重标。**用同一号字则不额外收费**：
/// 行高只由 `CONTEXT_SIZE` 决定、四段间距一个都不用动。
///
/// ⚠️ 那次 15pt 试做留在注释里的数字（"14 变 18"）**别再引用**：它与本次实测的口径对不上
/// （本次 7.5 → 11.25pt 实测：这一行 galley 高 8 → 12、会话块 44 → 48、会话间距 58 → 62，
/// 而"第一行→第二行"仍是 14 —— 那是 `add_space`，不随字高走）。同一个道理、另一组数。
///
/// 颜色取中性灰而不是纯黑：黑留给会名（主信息）。
const TOKENS_SIZE: f32 = CONTEXT_SIZE;
const TOKENS_COLOR: Color32 = Color32::from_rgb(0x5a, 0x5a, 0x5a);

/// 分区条（`claude` / `dsh` 两条通栏浅灰底）的字号。
///
/// 取第二行的字号（`CONTEXT_SIZE`），**不新增一种字号** —— 理由与 [`TOKENS_SIZE`]
/// 相同：同一号字不额外收费，行高与四段间距都不用重标。
const SECTION_SIZE: f32 = CONTEXT_SIZE;
/// 分区条的底色。用户 2026-11-24 在两版对比稿里选定的 `#f0f0f0`（两条同灰）。
const SECTION_BAND_FILL: Color32 = Color32::from_rgb(0xF0, 0xF0, 0xF0);
/// 分区条上文字的颜色（用户要求加粗；字重见 [`section_band`] 的说明）。
const SECTION_BAND_TEXT: Color32 = Color32::from_rgb(0x22, 0x22, 0x22);
/// 分区条的高度。
const SECTION_BAND_H: f32 = 20.0;
/// 条内文字距左缘的空隙（与行首色块的 `BAR_WIDTH + 间距` 对齐，读起来是同一列）。
const SECTION_BAND_PAD: f32 = 12.0;
/// 分区条下方的空隙。
const SECTION_BAND_BOTTOM_GAP: f32 = 12.0;
/// 分区条**作为两条会话之间的边界**时、上方补的空隙。
///
/// 合计必须与普通行距逐点相等：`ROW_BOTTOM_GAP 8 + 6 + 条高 20 + 12 = 46`
/// （原来那条细线 + `EXTRA_ROW_GAP 38` 也是 46）⇒ `row_advance` 与自动贴合零改动。
const SECTION_BAND_TOP_GAP: f32 = 6.0;

/// 顶栏那条**不含数码子集**的字体族名。用户 2026-09-15 裁定："大标题里的所有字体都
/// 统一，不用数码"。
///
/// **为什么需要单独一条族**：字体栈是逐字符回退的，数字段只要子集在栈里就会被它截走
/// （顶栏的 `3` 本来正是这么变成数码体的）。想让某段文字**避开**数码体，唯一的办法是
/// 给它一条不含子集的族 —— 这是本文件顶部"不选路线 A（两个族 + `FontId`）"那段注释的
/// 一个例外：那处回避 `FontId` 是为了不让**每一处**画字都手工切段，而这里是**整条顶栏
/// 统一避开**，一处指定即可，代价只是一条族。
const TEXT_FAMILY: &str = "claude-hud-text";

/// 宿主 Claude Code 进程已消失时显示的状态词（9b；用户 2026-09-15 裁定的措辞）。
///
/// 它**取代** `state` 对应的词，而不是并列 —— 这个会话的真实处境是"它已经不在了"，
/// 而不是它最后一个 hook 事件报的那个状态（那个状态会永远停在那里，因为不会再有事件了）。
const EXITED_LABEL: &str = "已退出";
/// "已退出"的颜色：中性灰，读起来就是"不活跃"。与 `State::Interrupted` 的灰（`0x757575`）
/// 刻意错开一点，免得两种灰在同一屏里被看成同一个东西。白底对比度 5.3:1（过 AA）。
const EXITED_COLOR: Color32 = Color32::from_rgb(0x6b, 0x6b, 0x6b);

/// 默认窗口尺寸（用户两次上调：240 → 360 → 380）。
///
/// 提到 380 的理由是**用户声明的上限 = 4 条会话**：一条会话 44pt 高、相邻两条相隔 94pt，
/// 4 条需要 `41 + 3×94 + 44 = 367pt`，加下内边距 ⇒ 380 才装得下。
/// 由 `four_sessions_all_fit_at_the_default_size` 守着。
///
/// 2026-11-24 加分区条后 **380 → 412**：顶栏下多一条 20pt 灰条 + 12pt 空隙，共 +32。
/// 不靠"启动后自动贴合再长高"来补 —— 那会让第一帧只画 3 条，正是用户 09-17 报过的
/// "四个会话为什么只显示了 3 个"。
///
/// 同日晚些时候灰条改成**只在两个来源同时存在时才画**，于是只有一个来源时这里会
/// 多出 32pt 的余量。**不回收**：那 32pt 由自动贴合在第二帧缩掉，而回收成 380 会让
/// 并跑 dsh 的那一档第一帧少画一条 —— 两种错误里只有前者是无害的。
const DEFAULT_INNER_W: f32 = 320.0;
const DEFAULT_INNER_H: f32 = 412.0;

/// 窗口**最小宽度**。**这个值现在只由"会名还剩几个字"决定。**
///
/// ⚠️ 它原来记的三条依据（"<191 第二行压过黑框 / <181 被右缘裁 / **<168 连计时都被裁**"）
/// **全部作废**，别再引用：那三条是 `CONTEXT_SIZE` 还是 15pt、且**第二行与计时都还是
/// 顺序左排**的年代量的。2026-09-15 第三轮立了右缘基准之后，计时与状态词由
/// [`paint_right`] **画在离右缘固定的位置**（不再参与布局），实测在 140pt 宽下
/// **右缘仍精确落在内容右界上** —— "计时被裁"这条下界已经不存在了。
///
/// 现在**右端**永不退化；**左端**还有两条线（2026-09-16 复审在真帧上量出来的）：
/// 约 **190pt** 以下状态词开始与会名的槽位抢地方、约 **125pt** 以下整组画出面板
/// （120pt 时「已退出」已经压到描边上、「等待确认」跑到窗口外）。**这个下限同时挡住了这两条。**
///
/// 会名那一维（最坏情况：`示例方法论系统` + `等待确认` + 一个 **5 字符**计时 + `子代理 12`）：
///
/// | 窗宽 | 会名 |
/// |---|---|
/// | 170 | **整个消失** |
/// | 190 | `…` |
/// | 200 | `示…` |
/// | 220 | `示例…` |
///
/// ⚠️ **这张表原先只写了"5 字符计时"，却没写它会变长** —— `fmt_elapsed` 改前是
/// `{:02}:{:02}(分)`、**分钟不封顶**，跑过 100 分钟就多一位，**同样是 220pt 会名掉成 `示…`**。
/// 2026-09-21 在真帧上逐格量了这一列：
///
/// | 窗宽 | 5 字符（`59:59`） | 6 字符（`999:59`） |
/// |---|---|---|
/// | 220.0 | `示例…` | **`示…`** |
/// | 221.0 | `示例…` | **`示…`** |
/// | 221.5 | `示例…` | `示例…` |
/// | 222.0 | `示例…` | `示例…` |
/// | 226.0 | `示例方…` | `示例…` |
///
/// ⇒ 6 字符那一列第一个够宽的宽度落在 **221～221.5 之间**，取整就是 **222**（由 220 上调 2pt）。
/// 这 2pt **只影响"窗口能拖到多窄"这一个边界**：默认 320pt 与任何实际使用宽度都不受影响。
///
/// **计时本身也改了**（用户同一天裁定）：满 1 小时从 `MM:SS` 换成 `H:MM`，于是
/// `8368:11` 那种既长又读不懂的数变成 `139:28`。**长度上界只是被推远、没被消灭** ——
/// `H:MM` 在 100 小时（4.2 天）后才变 6 个字符、1000 小时（41.7 天）后变 7 个。
/// **222 这个数就是按 6 个字符定的 ⇒ 它覆盖到 41.7 天**，在此之前不管会话开多久都成立。
/// 见 [`fmt_elapsed`]。
///
/// 📌 **这 2pt 是量出来的，别照抄第一版**：一开始只采了 220 / 228 两个宽度就报了 228
/// （"补 8pt"），细采之后真实门槛在 221.2 附近 —— **两点之间的东西全是猜的**。
/// 这正是本仓"实测数字不保鲜"的老毛病。
///
/// **两列都有测试守着**：`the_minimum_width_is_the_smallest_width_that_still_shows_two_name_characters`
/// 逐格钉 5 字符那张表；`a_long_timer_does_not_steal_the_second_name_character`
/// **搜出** 6 字符下第一个够宽的宽度再与本常量比对（不是"在 222 上断言两个字"——
/// 那种写法在字体变窄之后照样绿）。改字号/字体/额度公式之前先看这两条。
const MIN_INNER_WIDTH: f32 = 222.0;
/// 窗口**最小高度**：**顶栏 + 一条完整会话**刚好放得下的那个值。
///
/// 用户 2026-09-17："贴边就能拖，**并且设置最小的大小限制**" —— 下限的判据由此明确：
/// 不是"别压成一条缝"，而是"**至少得看清一条会话**"。
///
/// 构成（都是本文件里已实测的量）：
/// ```text
/// 面板上下内边距  8 + 8 = 16
/// 顶栏          17pt 字块 + 分隔线 + HEADER_GAP 16   ≈ 44
/// 一条会话      行高 22 + ROW_LINE_GAP 14 + 第二行 8 + ROW_BOTTOM_GAP 8 + EXTRA_ROW_GAP 42 = 94
/// ```
/// ⇒ 16 + 44 + 94 = **154**，取 **160** 留 6pt 余量（字体或间距若微调，不至于立刻切掉）。
///
/// ⚠️ 旧值 120 是**没有依据**的（注释里当时就写着"从来没实测过"），
/// 它连"顶栏 + 一条会话"都放不下（154 > 120）—— 拖到下限时看到的是**半条被切掉的会话**。
/// 由 `the_minimum_height_fits_the_header_and_one_whole_session` 守着。
const MIN_INNER_HEIGHT: f32 = 160.0;

/// 自动贴合在**最后一条会话下面**留的余量（点）。
///
/// `PanelFit::content_h(n)` 只算到第 n 行的**正文底**（行尾空白与会话间空白刻意不算，
/// 否则默认窗装不下四条）。结果是最后一条的第二行**正好贴住窗口底边**：看起来像被裁掉，
/// 而且窗口高度会按整点取整 —— 只要少 1pt，`draw_panel` 就把整行判成"装不下"而**整个不画**
/// （用户 2026-09-17 定的规矩：宁可看不到，也不画半条）。
/// 2026-12-03 用户报「增加/删除会话时，有时候空白，有时候显示不完全」，这一条与下面
/// [`App::auto_fit`] 的"重发"一起收掉。
const AUTO_FIT_BOTTOM_PAD: f32 = ROW_BOTTOM_GAP;


// ---- 面板外观 ---------------------------------------------------------------

/// 面板四角的圆角半径（pt）。与旧版一致：10pt。
const PANEL_ROUNDING: f32 = 10.0;

/// 按下后移动多少逻辑点才真正进入拖动（原 egui 的拖动阈值；点击/双击靠它区分）。
const DRAG_THRESHOLD: f32 = 3.0;

/// 按下点到当前光标的位移是否已超过拖动阈值。
fn drag_threshold_reached(press: Pos2, cursor: Vec2) -> bool {
    let dx = cursor.x - press.x;
    let dy = cursor.y - press.y;
    dx * dx + dy * dy > DRAG_THRESHOLD * DRAG_THRESHOLD
}

/// 双击/三击判定用的点击序列状态（同一行、双击窗口内的连续点击）。
#[derive(Debug, Clone, Default, PartialEq)]
struct ClickState {
    session_id: Option<String>,
    /// 上一次点击时刻（秒，`App::now` 的单调时钟）。
    at: f64,
    /// 本轮连续点击次数（1 = 单击、2 = 双击、3+ = 三击）。
    count: u32,
}

/// 一次未发生拖动（未越过拖动阈值）的点击在命中行上的结局。
#[derive(Debug, Clone, PartialEq)]
enum ClickOutcome {
    Single { id: String },
    Double { id: String },
    Triple { id: String },
}

/// 把系统双击间隔（ms）换算成秒并夹取；取不到时退回 Windows 默认 500 ms。
fn double_click_window_secs(ms: Option<u32>) -> f64 {
    ms.map(cursor::clamp_double_click_secs).unwrap_or(0.5)
}

/// 点击序列分类（纯函数）：同一行、距上次点击不超过 `window_secs` ⇒ 计数加一，
/// 第二次为双击、第三次及以上为三击；否则重新从单击开始。没有命中行 ⇒ 状态清空。
fn classify_click(
    state: &ClickState,
    session_id: Option<&str>,
    now: f64,
    window_secs: f64,
) -> (ClickState, Option<ClickOutcome>) {
    let Some(id) = session_id else {
        return (ClickState::default(), None);
    };
    let same = state.session_id.as_deref() == Some(id)
        && now >= state.at
        && (now - state.at) <= window_secs
        && state.count >= 1;
    if same {
        let count = state.count.saturating_add(1);
        let outcome = if count >= 3 {
            ClickOutcome::Triple { id: id.to_owned() }
        } else {
            ClickOutcome::Double { id: id.to_owned() }
        };
        (
            ClickState {
                session_id: Some(id.to_owned()),
                at: now,
                count,
            },
            Some(outcome),
        )
    } else {
        (
            ClickState {
                session_id: Some(id.to_owned()),
                at: now,
                count: 1,
            },
            Some(ClickOutcome::Single { id: id.to_owned() }),
        )
    }
}

/// 改名提交到 `names.json` 的结局（纯函数结果，便于单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
enum RenameCommit {
    /// 文本与进入改名时的原名完全一致：不写盘、不造覆盖。
    Unchanged,
    /// 已写入 `names.json`（含空串/全空白 ⇒ 删除覆盖）。
    Saved,
    /// `names::set` 返回 false（没有变化），未写盘。
    SetReturnedFalse,
    /// 写盘失败（本进程内不生效已无从谈起，但错误必须记日志）。
    SaveFailed(String),
}

/// 把一次改名提交落到 `names.json`（纯逻辑：只碰磁盘上的 names.json 与传入目录）。
///
/// 与旧版 `App::ui` 的提交分支逐条对齐：
/// - `text == original` ⇒ [`RenameCommit::Unchanged`]（不写盘）；
/// - 空/全空白 ⇒ `names::normalize` 为 `None` ⇒ 删除该会话覆盖、恢复默认/注册表名；
/// - 其他 ⇒ 设置覆盖并原子写盘（`.tmp` 不残留），写失败返回错误文本（调用方只记日志）。
fn commit_rename_text(
    session_id: &str,
    original: &str,
    text: &str,
    dir: &Path,
) -> RenameCommit {
    if text == original {
        return RenameCommit::Unchanged;
    }
    let mut names = crate::names::load_from(dir);
    if !crate::names::set(&mut names, session_id, text) {
        return RenameCommit::SetReturnedFalse;
    }
    match crate::names::save_to(dir, &names) {
        Ok(()) => RenameCommit::Saved,
        Err(e) => RenameCommit::SaveFailed(e.to_string()),
    }
}

/// 改名编辑框的跨帧状态（原生 EDIT 顶层小窗 + 进入时的原名）。
struct RenameEditState {
    session_id: String,
    /// 进入改名时该行显示的名字（提交内容与它完全相同时不写盘）。
    original: String,
    edit: native::RenameEdit,
    /// 上一次定位的客户区物理像素矩形（只有变化才重新 `SetWindowPos`）。
    last_rect: (i32, i32, i32, i32),
}

/// 自动贴合（窗口高度随会话条数伸缩）的跨帧状态与闸门。
///
/// 闸门：
/// 1. 首轮扫描还没落地时不动；
/// 2. 正在按下/拖动/缩放时不动；
/// 3. 条数没变、目标高度变化 ≤ 2pt **且当前高度装得下全部会话**时不动
///    （用户手动拉出来的高度不被拽回）。
/// 4. **装不下就必长回**（2026-12-31 加）：当前高度比目标还矮 ⇒ 最后一条会被整个
///    藏掉、底下却留一块空白 —— 这不算"用户想要的高度"，必须补回刚好装下的高度。
#[derive(Default, Clone, Debug)]
struct AutoFitState {
    rows: Option<usize>,
    need: Option<f32>,
    last_ppp: Option<f32>,
}

impl AutoFitState {
    /// 缩放系数变了 ⇒ 清空记录，强制下一帧重新贴合一次（同一缩放不重复触发）。
    fn on_scale_change(&mut self, ppp: f32) {
        if self.last_ppp == Some(ppp) {
            return;
        }
        self.last_ppp = Some(ppp);
        self.rows = None;
        self.need = None;
    }

    /// 显示设置变化（分辨率/换屏）后强制重新贴合。
    fn reset(&mut self) {
        self.rows = None;
        self.need = None;
    }

    /// 跑一帧自动贴合决策；返回 `None` = 不动，`Some((size, pos))` = 目标几何。
    fn plan(
        &mut self,
        rows: usize,
        first_scan_done: bool,
        dragging: bool,
        metrics: &PanelFit,
        panel: Rect,
        monitor: Option<Rect>,
    ) -> Option<(Vec2, Option<Pos2>)> {
        if !first_scan_done || dragging {
            return None;
        }
        let target = auto_fit_target(rows, metrics, panel, monitor);
        let layout_changed = self.need.is_none_or(|n| (n - target).abs() > 2.0);
        // **当前高度装不下全部会话 ⇒ 必须长回去**（2026-12-31 修，用户报「只显示一个，
        // 然后留出下方一段空白」）。旧闸门只看"条数/目标变没变"：用户手拖到比目标矮的
        // 位置（三条会话拖到 268 ⇒ 第三条被整条藏掉、底下还留一块空白）之后，条数与目标
        // 都没变 ⇒ 窗口就一直停在那儿（日志里 12-29 18:00 手拖到 286 后停了一整夜；
        // 隔离实例 268 用旧 exe 复现第三条消失），直到条数变化才顺手修好。
        // 往高里拖（留些空白）照旧不拽回，只有"矮到装不下"才管。
        let content_cut = target > panel.height() + 0.01;
        if self.rows == Some(rows) && !layout_changed && !content_cut {
            return None;
        }
        self.rows = Some(rows);
        self.need = Some(target);
        plan_auto_fit(rows, metrics, panel, Some(panel), monitor)
    }
}

/// 按下后的拖动/缩放会话（`armed` = 已越过拖动阈值、几何开始跟手）。
#[derive(Debug, Clone, Copy)]
struct PressState {
    kind: DragKind,
    session: DragSession,
    press_screen: Pos2,
    armed: bool,
    /// 按下时刻（秒）：证据兜底在按下后的宽限窗口内不抢跑（松开消息可能还在队列里；
    /// 合成/注入的按下也不会立刻被物理键状态判死）。
    since: f64,
}

/// 按下后多久才开始用物理键状态做「松开事件丢了」的兜底（秒）。
const BUTTON_FALLBACK_GRACE_SECS: f64 = 0.2;

/// 启动时把窗口原点夹回可见桌面（纯函数包装，便于单测）。
fn clamp_startup_panel(pos: Pos2, size: Vec2, monitor_at: &dyn Fn(Pos2) -> Option<Rect>) -> Pos2 {
    screen::clamp_with(pos, size, monitor_at)
}

/// `WM_DPICHANGED` 的物理像素建议矩形 → 逻辑点面板矩形（纯函数，便于单测）。
fn suggested_rect_to_panel(rect: (i32, i32, i32, i32), ppp: f32) -> Option<Rect> {
    if !(ppp.is_finite() && ppp > 0.0) {
        return None;
    }
    let (l, t, r, b) = rect;
    let pos = Pos2::new(l as f32 / ppp, t as f32 / ppp);
    let size = Vec2::new((r - l) as f32 / ppp, (b - t) as f32 / ppp);
    (size.x > 0.0 && size.y > 0.0).then(|| Rect::from_min_size(pos, size))
}

/// 挂件主线程的全部可变状态：窗口几何、分层表面、拖动会话与自动贴合记录。
struct App {
    cfg: config::Config,
    saved_pos: [f32; 2],
    hwnd: isize,
    ppp: f32,
    cjk_face: Option<String>,
    /// 中文字体的只读内存映射（交给 epaint 零拷贝使用，文件页共享）。
    cjk_bytes: Option<&'static [u8]>,
    engine: TextEngine,
    surface: native::Surface,
    /// 面板（= 窗口）在屏幕坐标里的逻辑点矩形 —— 位置与尺寸的唯一真源。
    panel: Rect,
    snapshot: Snapshot,
    /// 正在按下 / 拖动 / 缩放（`None` = 静止）。
    press: Option<PressState>,
    /// 最近一次记住的位置与它开始稳定的时刻（秒）。
    last_pos: Option<Pos2>,
    pos_stable_since: Option<f64>,
    started: Instant,
    auto_fit: AutoFitState,
    geom_diag: Option<String>,
    /// 最近一帧画出的行命中矩形（ticket 05 改名交互用；本票的单点日志也读它）。
    hits: Vec<RowHit>,
    /// 上一次悬停光标类型（变化时记诊断日志）。
    last_cursor: Option<native::CursorKind>,
    /// 双击/三击点击序列（同一行、双击窗口内连续点击）。
    click: ClickState,
    /// 正在改名的那一行（原生 EDIT 弹窗）。
    rename_edit: Option<RenameEditState>,
}

impl App {
    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    fn monitor_at(&self, p: Pos2) -> Option<Rect> {
        screen::monitor_rect_at_points(p, self.ppp)
    }

    /// 让绘制表面（DIB）与当前面板的逻辑尺寸 × ppp 一致；尺寸没变时不重建。
    fn sync_surface(&mut self) -> Result<(), String> {
        let Some((_, _, Some((w, h)))) =
            window::to_pixels(self.panel.min, Some(self.panel.size()), self.ppp)
        else {
            return Err("面板几何换算失败（ppp 或坐标非法）".into());
        };
        let (w, h) = (w as usize, h as usize);
        if self.surface.width() != w || self.surface.height() != h {
            self.surface = native::Surface::new(w, h)?;
        }
        Ok(())
    }

    /// 把新的面板几何立刻落到窗口上（`with_size=false` 时只移动、不改尺寸）。
    fn apply_panel(&mut self, new_panel: Rect, with_size: bool) -> Result<(), String> {
        self.panel = new_panel;
        let outer = if with_size { Some(new_panel.size()) } else { None };
        window::apply(self.hwnd, self.ppp, new_panel.min, outer);
        self.sync_surface()
    }

    /// 诊断（`diag.enable` 才生效）：几何变了才记一行，字段是纯 CPU 窗口模型的等价量。
    fn log_geometry(&mut self) {
        if std::fs::metadata(crate::paths::real_diag_enable_path()).is_err() {
            return;
        }
        let win_px = native::window_rect(self.hwnd)
            .map(|(l, t, r, b)| format!("{l},{t},{r},{b}"))
            .unwrap_or_else(|| "-".into());
        let mon = self
            .monitor_at(self.panel.center())
            .map(|r| {
                format!(
                    "{:.0},{:.0} {:.0}x{:.0}",
                    r.min.x,
                    r.min.y,
                    r.width(),
                    r.height()
                )
            })
            .unwrap_or_else(|| "-".into());
        let line = format!(
            "geom ppp={:.3} win_px=[{win_px}] panel_pt=({:.1},{:.1} {:.1}x{:.1}) mon@pt=[{mon}]",
            self.ppp,
            self.panel.min.x,
            self.panel.min.y,
            self.panel.width(),
            self.panel.height(),
        );
        if self.geom_diag.as_deref() == Some(line.as_str()) {
            return;
        }
        self.geom_diag = Some(line.clone());
        diag_log(&line);
    }

    /// 记住窗口位置：停稳 ≥1 秒、真的动了、坐标可信、整窗在屏幕里才写盘（写失败静默）。
    fn remember_window_pos(&mut self) {
        if self.press.is_some() {
            return;
        }
        let now = self.now();
        let cur = self.panel.min;
        if self.last_pos != Some(cur) {
            self.last_pos = Some(cur);
            self.pos_stable_since = Some(now);
            return;
        }
        let stable_for = now - self.pos_stable_since.unwrap_or(now);
        let cur_arr = [cur.x, cur.y];
        let on_screen =
            screen::clamp_onto_nearest_monitor_points(cur, self.panel.size(), self.ppp) == cur;
        if !should_save_pos(cur_arr, self.saved_pos, stable_for, on_screen) {
            return;
        }
        self.cfg.window_pos = cur_arr;
        if config::save_to(&paths::real_config_path(), &self.cfg).is_ok() {
            self.saved_pos = cur_arr;
        }
    }

    /// 没在按下/拖动时，按当前光标位置与窗口矩形刷新悬停光标（边缘 8pt 带显示缩放光标）。
    fn update_hover_cursor(&mut self) {
        let Some(c) = cursor::screen_pos() else {
            return;
        };
        let Some((l, t, r, b)) = native::window_rect(self.hwnd) else {
            return;
        };
        let local = Pos2::new(
            (c.x - l as f32) / self.ppp,
            (c.y - t as f32) / self.ppp,
        );
        let rect = Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new((r - l) as f32 / self.ppp, (b - t) as f32 / self.ppp),
        );
        let kind = native::cursor_kind_for_direction(resize_direction_at(rect, local));
        if self.last_cursor != Some(kind) {
            self.last_cursor = Some(kind);
            diag_log(&format!("hover cursor={kind:?}"));
        }
        native::set_cursor(kind);
    }

    /// 进入某一行改名：写诊断、弹出原生 EDIT 小窗并预填当前显示名。
    fn enter_rename(&mut self, session_id: &str, dbl: bool, tri: bool) {
        diag_log(&format!(
            "row rename entry id={session_id} dbl={dbl} tri={tri}"
        ));
        if self.rename_edit.is_some() {
            self.cancel_rename("replaced");
        }
        let Some(hit) = self
            .hits
            .iter()
            .find(|h| h.session_id == session_id)
            .cloned()
        else {
            return; // 行已不可见：改名入口只在行可见时有效
        };
        let (x, y, w, h) = edit_rect_px(self.panel, self.ppp, &hit);
        let face = self
            .cjk_face
            .as_deref()
            .unwrap_or(paint::FALLBACK_FACE);
        let font_px = (NAME_SIZE * self.ppp).round().max(1.0) as i32;
        match native::RenameEdit::open(
            x,
            y,
            w,
            h,
            &hit.display_name,
            face,
            font_px,
            self.cfg.always_on_top,
        ) {
            Ok(edit) => {
                diag_log(&format!(
                    "rename edit open id={} rect=({x},{y},{w},{h}) font_px={font_px}",
                    hit.session_id
                ));
                self.rename_edit = Some(RenameEditState {
                    session_id: hit.session_id,
                    original: hit.display_name,
                    edit,
                    last_rect: (x, y, w, h),
                });
            }
            Err(e) => diag_log(&format!("rename open failed: {e}")),
        }
    }

    /// 取消改名（Esc / 失焦 / 面板按下 / 行消失 / 被新的改名替换）：不写盘。
    fn cancel_rename(&mut self, reason: &str) {
        if let Some(state) = self.rename_edit.take() {
            diag_log(&format!(
                "rename cancelled id={} reason={reason}",
                state.session_id
            ));
        }
    }

    /// 提交改名（Enter）：与进入时原名完全相同 ⇒ 不写盘；空/全空白 ⇒ 删除覆盖恢复默认。
    fn commit_rename(&mut self) {
        let Some(state) = self.rename_edit.take() else {
            return;
        };
        let text = state.edit.text();
        if text == state.original {
            // 用户只是按了 Enter、没改字：不凭空造一条覆盖（旧版行为），也不写盘。
            return;
        }
        let dir = paths::real_names_dir();
        diag_log(&format!(
            "rename commit id={} chars={} dir={}",
            state.session_id,
            text.chars().count(),
            dir.display()
        ));
        match commit_rename_text(&state.session_id, state.original.as_str(), &text, &dir) {
            RenameCommit::Unchanged => {}
            RenameCommit::Saved => diag_log("rename saved"),
            RenameCommit::SaveFailed(e) => diag_log(&format!("改名写盘失败：{e}")),
            RenameCommit::SetReturnedFalse => diag_log("rename set returned false"),
        }
    }

    fn on_press(&mut self, cx: i32, cy: i32) {
        if self.press.is_some() {
            return;
        }
        // 点在面板上（EDIT 之外的区域）：改名失焦取消，再按原逻辑开始按下/拖动。
        if self.rename_edit.is_some() {
            self.cancel_rename("panel press");
        }
        let local = Pos2::new(cx as f32 / self.ppp, cy as f32 / self.ppp);
        let rect = Rect::from_min_size(Pos2::ZERO, self.panel.size());
        let kind = match resize_direction_at(rect, local) {
            Some(dir) => DragKind::Resize(dir),
            None => DragKind::Move,
        };
        let press_screen = match cursor::screen_pos() {
            Some(v) => Pos2::new(v.x / self.ppp, v.y / self.ppp),
            None => self.panel.min + local.to_vec2(),
        };
        diag_log(&format!(
            "press client=({cx},{cy}) local=({:.1},{:.1}) kind={kind:?}",
            local.x, local.y
        ));
        let session = DragSession {
            kind,
            outer: self.panel,
            inner: self.panel,
            pointer: press_screen.to_vec2(),
            last: None,
        };
        self.press = Some(PressState {
            kind,
            session,
            press_screen,
            armed: false,
            since: self.now(),
        });
    }

    /// 鼠标移动（按住期间）：越过阈值后按 `plan_drag` 跟手改窗口几何。
    /// 返回是否真的改了面板几何（调用方据此决定立刻重绘）。
    fn on_mouse_move(&mut self) -> bool {
        let Some(p) = self.press.as_ref() else {
            return false;
        };
        let Some(c) = cursor::screen_pos() else {
            return false;
        };
        let cursor_now = Vec2::new(c.x / self.ppp, c.y / self.ppp);
        let mut armed = p.armed;
        let press_screen = p.press_screen;
        let session = p.session;
        let kind = p.kind;
        if !armed {
            if !drag_threshold_reached(press_screen, cursor_now) {
                return false;
            }
            armed = true;
            // 移动过阈值 ⇒ 这次按下不是点击（也不延续上一轮的点击序列）。
            self.click = ClickState::default();
            diag_log(&format!("→ drag_started: {kind:?}"));
            let cur_kind = match kind {
                DragKind::Move => native::CursorKind::Arrow,
                DragKind::Resize(dir) => native::cursor_kind_for_direction(Some(dir)),
            };
            native::set_cursor(cur_kind);
        }
        let ppp = self.ppp;
        let geo = plan_drag(&session, cursor_now, Vec2::ZERO, &|pt| {
            screen::monitor_rect_at_points(pt, ppp)
        });
        let Some(mut p) = self.press.take() else {
            return false;
        };
        p.armed = armed;
        let Some(geo) = geo else {
            self.press = Some(p);
            return false;
        };
        if p.session.last == Some(geo) {
            self.press = Some(p);
            return false;
        }
        p.session.last = Some(geo);
        self.press = Some(p);
        let with_size = geo.outer.is_some() || geo.inner.is_some();
        let size = geo.inner.or(geo.outer).unwrap_or(self.panel.size());
        let new_panel = Rect::from_min_size(geo.pos, size);
        let _ = self.apply_panel(new_panel, with_size);
        true
    }

    fn on_release(&mut self, cx: i32, cy: i32) {
        let Some(p) = self.press.take() else {
            return;
        };
        if !p.armed && matches!(p.kind, DragKind::Move) {
            let local = Pos2::new(cx as f32 / self.ppp, cy as f32 / self.ppp);
            let hit = self.hits.iter().find(|h| h.rect.contains(local)).cloned();
            let now = self.now();
            let window = double_click_window_secs(cursor::double_click_ms());
            let (new_state, outcome) = classify_click(
                &self.click,
                hit.as_ref().map(|h| h.session_id.as_str()),
                now,
                window,
            );
            self.click = new_state;
            match outcome {
                Some(ClickOutcome::Single { id }) => {
                    diag_log(&format!("row single click id={id}"));
                }
                Some(ClickOutcome::Double { id }) => {
                    self.click = ClickState::default();
                    self.enter_rename(&id, true, false);
                }
                Some(ClickOutcome::Triple { id }) => {
                    self.click = ClickState::default();
                    self.enter_rename(&id, false, true);
                }
                None => {}
            }
        }
        self.last_pos = Some(self.panel.min);
        self.pos_stable_since = Some(self.now());
    }

    fn on_capture_lost(&mut self) {
        if let Some(p) = self.press.take() {
            diag_log(&format!("capture lost (armed={})", p.armed));
            if p.armed {
                self.last_pos = Some(self.panel.min);
                self.pos_stable_since = Some(self.now());
            }
        }
    }

    /// 证据兜底：左键已经松开但松开事件丢了 ⇒ 结束按下/拖动并释放捕获（本仓坑 #9）。
    /// 按下后先让出 [`BUTTON_FALLBACK_GRACE_SECS`] 的宽限，别抢在下一条消息之前误杀。
    fn check_button_fallback(&mut self) -> bool {
        let ready = self
            .press
            .as_ref()
            .is_some_and(|p| self.now() - p.since >= BUTTON_FALLBACK_GRACE_SECS);
        if ready && !cursor::left_button_down() {
            native::release_capture();
            self.on_capture_lost();
            return true;
        }
        false
    }

    fn on_dpi_changed(&mut self, dpi: u32, suggested: Option<(i32, i32, i32, i32)>) {
        let new_ppp = dpi as f32 / 96.0;
        if !(new_ppp.is_finite() && new_ppp > 0.0) {
            return;
        }
        let old_ppp = self.ppp;
        self.ppp = new_ppp;
        // 系统建议的矩形是物理像素；换算回逻辑点，并按新缩放夹回可见桌面。
        if let Some(panel) = suggested.and_then(|r| suggested_rect_to_panel(r, new_ppp)) {
            let clamped = screen::clamp_with(panel.min, panel.size(), &|p| {
                screen::monitor_rect_at_points(p, new_ppp)
            });
            self.panel = Rect::from_min_size(clamped, panel.size());
        } else {
            let clamped = screen::clamp_with(self.panel.min, self.panel.size(), &|p| {
                screen::monitor_rect_at_points(p, new_ppp)
            });
            self.panel = Rect::from_min_size(clamped, self.panel.size());
        }
        self.engine = TextEngine::new(self.cjk_bytes, new_ppp);
        self.auto_fit.on_scale_change(new_ppp);
        window::apply(self.hwnd, self.ppp, self.panel.min, Some(self.panel.size()));
        let _ = self.sync_surface();
        diag_log(&format!(
            "dpi changed ppp {:.3} -> {:.3}",
            old_ppp, new_ppp
        ));
    }

    fn on_display_change(&mut self) {
        let ppp = self.ppp;
        let clamped = screen::clamp_with(self.panel.min, self.panel.size(), &|p| {
            screen::monitor_rect_at_points(p, ppp)
        });
        let new_panel = Rect::from_min_size(clamped, self.panel.size());
        if new_panel != self.panel {
            let _ = self.apply_panel(new_panel, true);
        }
        self.auto_fit.reset();
        diag_log("display changed: reclamped + refit scheduled");
    }

    /// 排一帧、提交到窗口，并在帧尾按会话条数与版面高度自动贴合。
    fn render(&mut self) -> Result<(), String> {
        self.engine.begin_frame();
        self.auto_fit.on_scale_change(self.ppp);
        for _ in 0..4 {
            let snap: SnapshotData = self.snapshot.lock().map(|r| r.clone()).unwrap_or_default();
            let first_scan_done = snap.first_scan_done;
            let mut rows = snap.rows;
            resolve_row_names(&mut rows, &snap.registry, &paths::real_names_dir());
            let size = self.panel.size();
            // 改名中：面板原位继续显示编辑缓冲里的文字（旧版「原位换成单行输入框」语义），
            // 弹窗覆盖在同一槽位上。
            let renaming_input: Option<RenameState> = self.rename_edit.as_ref().map(|r| RenameState {
                session_id: r.session_id.clone(),
                buffer: r.edit.text(),
                focus_requested: false,
            });
            let frame = layout_panel(
                &self.engine,
                &rows,
                &snap.ledger,
                first_scan_done,
                &self.cfg,
                renaming_input.as_ref(),
                size,
            );
            self.hits = frame.rows.clone();
            // 编辑框跟随该行的会名槽位（面板移动/缩放/自动贴高后位置会变）；行没了就取消。
            let mut rename_row_missing = false;
            let mut rename_new_rect: Option<(i32, i32, i32, i32)> = None;
            if let Some(state) = self.rename_edit.as_ref() {
                if let Some(hit) = frame.rows.iter().find(|h| h.session_id == state.session_id) {
                    let rect = edit_rect_px(self.panel, self.ppp, hit);
                    if rect != state.last_rect {
                        rename_new_rect = Some(rect);
                    }
                } else {
                    rename_row_missing = true;
                }
            }
            if let Some(rect) = rename_new_rect {
                if let Some(state) = self.rename_edit.as_mut() {
                    state.edit.reposition(rect.0, rect.1, rect.2, rect.3);
                    state.last_rect = rect;
                }
            }
            if rename_row_missing {
                self.cancel_rename("row gone");
            }
            self.surface.clear_opaque(PANEL_FILL);
            paint::render_ops(&mut self.surface, &frame.ops, &self.engine, self.ppp);
            self.surface.apply_rounding(PANEL_ROUNDING * self.ppp);
            self.surface.present(self.hwnd)?;

            let monitor = self.monitor_at(self.panel.center());
            let dragging = self.press.is_some();
            if let Some((new_size, pos)) = self.auto_fit.plan(
                rows.len(),
                first_scan_done,
                dragging,
                &frame.fit,
                self.panel,
                monitor,
            ) {
                let new_panel = Rect::from_min_size(pos.unwrap_or(self.panel.min), new_size);
                if new_panel != self.panel {
                    self.apply_panel(new_panel, true)?;
                    continue; // 按新尺寸/新位置再画一帧
                }
            }
            break;
        }
        self.log_geometry();
        Ok(())
    }
}

// ---- 入口：窗口 + 轮询 + 消息循环 ---------------------------------------------

pub fn run() -> Result<(), String> {
    // 临时诊断：后台线程 panic 会**静默**（GUI 从 explorer 起，stderr 没人看）——
    // 那正好会表现为"界面冻在某一帧"，所以先把它记进探针日志。
    {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            diag_log(&format!("★ PANIC {info}"));
            prev(info);
        }));
    }
    native::set_dpi_awareness();

    let mut cfg = config::load_from(&paths::real_config_path());

    // 中文字体探测：与旧版相同的候选表与头部自洽性检查，但用内存映射零拷贝喂给
    // epaint（文件页共享、按需缺页，不把 19 MB 字体读进私有内存）。系统字体面名仍
    // 单独留着给原生 EDIT 改名框用。
    let picked = paint::pick_font_mapped(&font_candidates());
    let cjk_found = picked.is_some();
    let cjk_bytes = picked.as_ref().map(|(_, bytes)| *bytes);
    let cjk_face = picked
        .as_ref()
        .and_then(|(path, _)| path.file_name().and_then(|n| n.to_str()))
        .and_then(paint::face_for_font_file)
        .map(str::to_owned);
    if !cjk_found {
        crate::dialog::show_message(
            "claude-hud · 中文字体缺失",
            &no_cjk_message(&font_candidates()),
            true,
        );
    }

    let mut ppp = native::system_dpi() as f32 / 96.0;
    if !(ppp.is_finite() && ppp > 0.0) {
        ppp = 1.0;
    }
    let size = Vec2::new(DEFAULT_INNER_W, DEFAULT_INNER_H);
    let mut pos = if config::plausible_window_pos(cfg.window_pos) {
        Pos2::new(cfg.window_pos[0], cfg.window_pos[1])
    } else {
        Pos2::new(100.0, 100.0)
    };
    let clamped = clamp_startup_panel(pos, size, &|p| screen::monitor_rect_at_points(p, ppp));
    if clamped != pos {
        pos = clamped;
        cfg.window_pos = [pos.x, pos.y];
        let _ = config::save_to(&paths::real_config_path(), &cfg);
    }
    let Some((_x, _y, Some((mut wpx, mut hpx)))) = window::to_pixels(pos, Some(size), ppp)
    else {
        return Err("窗口几何换算失败（ppp 或坐标非法）".into());
    };
    let win = native::Window::create("claude-hud", _x, _y, wpx, hpx, cfg.always_on_top)?;
    let hwnd = win.hwnd();
    win.set_topmost(cfg.always_on_top);

    // 去掉 DWM 画在最外圈的 1px 边框（与旧版同一调用）。
    let removed = window::remove_border(hwnd);
    diag_log(&format!("dwm border removed = {removed}"));

    // 以窗口所在显示器的 DPI 为准；若与创建前的估计不同，按新 ppp 重算几何与初夹。
    if let Some(dpi) = native::dpi_for_window(hwnd) {
        let actual = dpi as f32 / 96.0;
        if actual.is_finite() && actual > 0.0 && (actual - ppp).abs() > f32::EPSILON {
            ppp = actual;
            let clamped = clamp_startup_panel(pos, size, &|p| {
                screen::monitor_rect_at_points(p, ppp)
            });
            if clamped != pos {
                pos = clamped;
                cfg.window_pos = [pos.x, pos.y];
                let _ = config::save_to(&paths::real_config_path(), &cfg);
            }
            if let Some((_nx, _ny, Some((nw, nh)))) = window::to_pixels(pos, Some(size), ppp) {
                window::apply(hwnd, ppp, pos, Some(size));
                wpx = nw;
                hpx = nh;
            }
        }
    }

    let surface = native::Surface::new(wpx as usize, hpx as usize)?;
    let engine = TextEngine::new(cjk_bytes, ppp);
    let panel = Rect::from_min_size(pos, size);
    let snapshot: Snapshot = Arc::new(Mutex::new(SnapshotData::default()));
    let alive = Arc::new(AtomicBool::new(true));
    let interval_ms = cfg.poll_interval_ms;
    let worker = spawn_poller(cfg.clone(), Arc::clone(&snapshot), hwnd, Arc::clone(&alive));

    let mut app = App {
        saved_pos: [pos.x, pos.y],
        cfg,
        hwnd,
        ppp,
        cjk_face,
        cjk_bytes,
        engine,
        surface,
        panel,
        snapshot,
        press: None,
        last_pos: None,
        pos_stable_since: None,
        started: Instant::now(),
        auto_fit: AutoFitState {
            rows: None,
            need: None,
            last_ppp: Some(ppp),
        },
        geom_diag: None,
        hits: Vec::new(),
        last_cursor: None,
        click: ClickState::default(),
        rename_edit: None,
    };

    // 首帧先画好再显示，避免出现空白/旧尺寸的闪帧。
    if let Err(e) = app.render() {
        diag_log(&format!("首帧提交失败：{e}"));
    }
    win.show();
    win.set_timer(interval_ms);

    while native::pump_message() {
        let mut rendered = false;
        if let Some((dpi, rect)) = native::take_dpi_changed() {
            app.on_dpi_changed(dpi, rect);
            rendered = true;
        }
        if native::take_display_change() {
            app.on_display_change();
            rendered = true;
        }
        if let Some((cx, cy)) = native::take_press() {
            app.on_press(cx, cy);
        }
        if native::take_mouse_move().is_some() && app.on_mouse_move() {
            rendered = true;
        }
        if let Some((cx, cy)) = native::take_release() {
            app.on_release(cx, cy);
            rendered = true;
        }
        if native::take_capture_lost() {
            app.on_capture_lost();
        }
        // 改名编辑框的键盘结局与失焦（消息泵拦截后记在这三个标志里）。
        if native::take_rename_commit() {
            app.commit_rename();
            rendered = true;
        }
        if native::take_rename_cancel() {
            app.cancel_rename("escape");
            rendered = true;
        }
        if native::take_rename_blurred() && app.rename_edit.is_some() {
            app.cancel_rename("focus lost");
            rendered = true;
        }
        let woke = native::take_wake();
        let tick = native::take_timer();
        static FIRST_WAKE_LOGGED: AtomicBool = AtomicBool::new(false);
        if woke && !FIRST_WAKE_LOGGED.swap(true, Ordering::AcqRel) {
            let snap = app.snapshot.lock().map(|r| r.clone()).unwrap_or_default();
            diag_log(&format!(
                "首次唤醒：rows={} first_scan_done={} today_total={}",
                snap.rows.len(),
                snap.first_scan_done,
                snap.ledger.total
            ));
        }
        if woke || tick {
            rendered = true;
        }
        // 拖动跟手兜底：即使移动消息丢了，定时器/唤醒也会按当前光标再算一次几何。
        if app.press.as_ref().is_some_and(|p| p.armed) && app.on_mouse_move() {
            rendered = true;
        }
        if app.check_button_fallback() {
            rendered = true;
        }
        if app.press.is_none() {
            app.update_hover_cursor();
        }
        if rendered && app.render().is_err() {
            // 单帧提交失败不终止挂件：下一轮会重画。
            diag_log("一帧提交失败（UpdateLayeredWindow），下一轮重试");
        }
        app.remember_window_pos();
    }

    alive.store(false, Ordering::Relaxed);
    let _ = worker.join();
    Ok(())
}

/// 把三级名字优先级落到行上：HUD 覆盖表（names.json）> 运行中注册表 > 默认名。
///
/// 每次重绘都从磁盘**重新读** names.json 与（快照里的）注册表，所以运行中：
/// - 在 VS Code / Claude Code 里改会话名 → 注册表变化在下一轮快照就反映；
/// - 直接改 `names.json` → 下一次重绘就反映；
/// - 两边都有 → HUD 覆盖表赢（用户 2026-12-03 裁定「HUD 上面改 ＞ 改会话名」）。
///
/// ⚠️ 顺序不能反：`names::apply` **必须**在 `registry::apply` 之后。
fn resolve_row_names(
    rows: &mut [view::Row],
    registry: &crate::registry::Registry,
    names_dir: &Path,
) {
    crate::registry::apply(rows, registry);
    let overrides = crate::names::load_from(names_dir);
    crate::names::apply(rows, &overrides);
}


// ---- 字体（数字走数码体 + 其余走微软雅黑）-------------------------------------
// 用户 2026-09-14 第二轮裁定："**数字用数码风格就好，其他的用微软雅黑**"。
// 起因是上一版把整条 ASCII 都交给了 DSEG14，于是 `Claude`、`web-lab` 也变成
// 数码管字形，用户觉得"不太好看"。
//
// **路线选择（B：字符子集）与理由。** 字体栈按序装成下面这条（比例族与等宽族
// 各一条，顺序相同）：
//
//     [claude-hud-digits] → [cjk] → [egui 自带：Ubuntu-Light / NotoEmoji / emoji-icon]
//
// `claude-hud-digits` 是 DSEG14 的**字符子集**，只留 `0-9` 与 `:`。于是"数字走
// 数码体、其余一律走微软雅黑"这条规则**在任意混合串里自动成立** —— egui 对族内
// 字体是**逐字符**回退的（中文一直以来就是这么落到 cjk 上的），所以：
//
//   · 计时 `02:13`        → 每个字符都在子集里 → 全是数码体
//   · `上下文 68%`         → 中文与 `%` 不在子集 → 微软雅黑；`68` → 数码体
//   · `● claude 会话 · 3 个` → 只有 `3` → 数码体，其余微软雅黑
//
// 另一条已知可行的路线是 **(A) 建两个字体族 + 在数字段上用 `FontId`**（egui 的
// `LayoutJob` 支持一段文本内按 section 混用字体）。**不选它的理由**：那样每一处
// 画字的地方都要手工把字符串切成段、逐段指定族，`text_width` / `truncate_to_width`
// 也得跟着改成"按段量宽再拼"，而**任何一处漏切都会静默地退回"整串一个字体"**。
// 子集路线只改一个地方（字体栈本身），混合串的正确性由 egui 的回退链在构造上保证，
// 不需要逐处维护。代价是**多了一份派生字体**（18 KB，已提交进仓库）。
//
// ⚠️ 子集是**派生字体**：OFL 1.1 条件 3 禁止派生版本沿用保留字体名 "DSEG"，故已
// 改名 `claude-hud-digits`，且仍整个按 OFL 1.1 分发 —— 改了什么、授权如何随附、
// 怎么从原版重放，全部写在 `assets/claude-hud-digits-NOTICE.txt`。子集是**一次性
// 离线产物**（fontTools，2026-09-14 跑过一次），**cargo 构建不依赖 Python**。

/// 数码**子集**（只含 `0`-`9` 与 `:`）**直接嵌进二进制**，不是运行时从磁盘读：
/// 便携版换台机器、或工作目录变了，字体都还在。
///
/// 字形轮廓与水平步进与原版 DSEG14 **逐字相同**（`0`-`9` = 816/1000 em、
/// `:` = 200/1000 em，已用 fontTools 比对），所以子集里的数字与"原版独装"同宽。
const DIGITS_BYTES: &[u8] = include_bytes!("../assets/claude-hud-digits.ttf");
const DIGITS_NAME: &str = "claude-hud-digits";
const CJK_NAME: &str = "cjk";

/// 候选中文字体，按序尝试。**微软雅黑排第一**：用户点名"其他的用微软雅黑"。
///
/// `.ttc`（字体集合）不再排到最后 —— 真机实测 egui 0.36（走 harfrust/skrifa 的
/// `FontRef::from_index`）**能**吃 index 0 的 `.ttc`，而本机的微软雅黑正是
/// `msyh.ttc`（index 0 = "Microsoft YaHei" Regular，已实测）。
/// 单文件 `msyh.ttf`（Win7 时代）排在第二位，只是老机器的兜底。
/// 最后是 `segoeui.ttf`：它不含中文，只在"所有中文字体都取不到"时兜底，
/// 至少保证拉丁字符正常而不是整体缺字。
///
/// ⚠️ 这张表**只管中文**。它不是整个字体栈 —— 栈的第一项是内嵌的数码子集，
/// 由 `build_font_definitions` 无条件插在最前（那是编译期就保证可用的）。
fn font_candidates() -> Vec<PathBuf> {
    let win = PathBuf::from("C:\\Windows\\Fonts");
    [
        "msyh.ttc",    // 微软雅黑（集合，index 0 = Microsoft YaHei）—— 用户点名的首选
        "msyh.ttf",    // 微软雅黑（单文件版，Win7 时代才有）
        "Deng.ttf",    // 等线（取不到雅黑时的次选，Win10+ 自带）
        "simhei.ttf",  // 黑体
        "simkai.ttf",  // 楷体
        "simfang.ttf", // 仿宋
        "simsun.ttc",  // 宋体（集合）
        "segoeui.ttf", // 无中文，最后兜底
    ]
    .iter()
    .map(|f| win.join(f))
    .collect()
}

/// 校验 sfnt 头，判断这段字节**值不值得交给 egui**。
///
/// egui 解析字体失败时是 `panic!`（`epaint-0.36.2/src/text/fonts.rs:990`），不是回退；
/// 而挂件的 `#![windows_subsystem = "windows"]` 会让这个 panic **无声无息**（没有控制台、
/// 没有对话框，用户看到的是"双击了，什么都没发生"）。
///
/// **只查前 4 字节 magic 是不够的** —— 这是本函数第二版修掉的洞：截断**恰恰保留**
/// magic。一份被写坏成 ≤32 字节残桩的 `msyh.ttc` 仍以 `ttcf` 开头，会被放行，然后在
/// 第一帧 panic（实测：截到 4/12/16/32 字节都 panic，64 字节以上才是静默退化）。
/// **旧注释把"截断文件"写成已挡住，实际没挡** —— 当时的测试也都只喂 4 字节 magic 的
/// 假字体，所以没有任何一条能发现这件事。
///
/// 所以这里连**长度与表目录的自洽性**一起查（纯字节运算，不做完整解析）：
///
/// - `\x00\x01\x00\x00` / `OTTO` / `true`：偏移 4 是 `numTables`（大端 u16），表目录
///   每项 16 字节 ⇒ 需要 `numTables > 0` 且 `len >= 12 + 16 * numTables`。
/// - `ttcf`（字体集合）：偏移 8 是 `numFonts`（大端 u32），其后紧跟 `numFonts` 个
///   4 字节字体偏移 ⇒ 需要 `numFonts > 0`、偏移表本身放得下、且每个偏移都指向文件内
///   一个能放下 12 字节 sfnt 头的位置。
///
/// **不保证穷尽**：长度充足但表目录内容错乱的文件仍可能在解析时 panic。要穷尽得把
/// egui 的解析器引进来预跑一遍 —— 那要多一个依赖，与本项目"不留不兑现的依赖"的口径
/// 不符。那一格由 `main.rs` 的全局 panic 兜底（把无声死亡变成可见弹框）。
fn looks_like_font(bytes: &[u8]) -> bool {
    match bytes.get(..4) {
        Some(b"ttcf") => ttc_header_is_coherent(bytes),
        Some(b"\x00\x01\x00\x00" | b"OTTO" | b"true") => sfnt_header_is_coherent(bytes),
        _ => false,
    }
}

/// `at` 处的大端 u16；越界或 `at + 2` 溢出都返回 `None`。
fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

/// `at` 处的大端 u32；越界或 `at + 4` 溢出都返回 `None`。
fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// 单个 sfnt 字体（TrueType / CFF / Apple）的头部自洽性。
fn sfnt_header_is_coherent(bytes: &[u8]) -> bool {
    match be_u16(bytes, 4) {
        Some(n) if n > 0 => 12usize
            .checked_add(16 * n as usize)
            .is_some_and(|need| need <= bytes.len()),
        _ => false,
    }
}

/// 字体集合（TTC）的头部自洽性。
fn ttc_header_is_coherent(bytes: &[u8]) -> bool {
    let Some(n) = be_u32(bytes, 8).and_then(|n| usize::try_from(n).ok()) else {
        return false;
    };
    if n == 0 {
        return false;
    }
    // 字体偏移表本身要放得下（`4 * n` 溢出即判否）。
    let Some(dir_end) = 4usize.checked_mul(n).and_then(|d| 12usize.checked_add(d)) else {
        return false;
    };
    if dir_end > bytes.len() {
        return false;
    }
    // 每个偏移都要指向文件内、且放得下一个 12 字节 sfnt 头。
    (0..n).all(|i| {
        be_u32(bytes, 12 + 4 * i)
            .and_then(|off| usize::try_from(off).ok())
            .and_then(|off| off.checked_add(12))
            .is_some_and(|end| end <= bytes.len())
    })
}

/// 从候选里挑**第一个能读且像是字体**的，返回路径与字节。全失败返回 `None`
/// （调用方回落 egui 默认字体，不得 panic）。
///
/// 抽成纯函数是为了可测：真实的 `C:\Windows\Fonts` 不进单测，用临时文件喂候选。
pub fn pick_font(candidates: &[PathBuf]) -> Option<(PathBuf, Vec<u8>)> {
    for p in candidates {
        let Ok(bytes) = std::fs::read(p) else { continue };
        if looks_like_font(&bytes) {
            return Some((p.clone(), bytes));
        }
    }
    None
}


/// "一个中文字体都取不到"那条对话框的正文。
///
/// 抽成纯函数是为了**可测**：`show_message` 本身要人点、测不了，但"候选路径有没有列全"
/// 是纯字符串 —— 没有理由不钉住（与账本第 77 条同一类：9c 的错误文案也是可测的）。
fn no_cjk_message(candidates: &[PathBuf]) -> String {
    format!(
        "本机一个中文字体都取不到，界面上的中文（状态词、中文会话名）会显示成缺字方框。\n\n\
         已按序试过这些候选：\n{}\n\n\
         数字与计时不受影响 —— 数码字体是内嵌在程序里的。",
        candidates
            .iter()
            .map(|p| format!("  {}", p.display()))
            .collect::<Vec<_>>()
            .join("\n")
    )
}

// （原先这里有个 `install_fonts(ctx, candidates) -> Option<PathBuf>`：自己探测、自己
// 安装、把用上的字体路径返回给一个**并不存在**的"启动诊断"。本轮把它拆开了 ——
// `run` 先 `pick_font` 探一次（好在窗口出现**之前**报"中文会变方框"，见那里的说明），
// 再在 eframe 的闭包里 `set_fonts`。函数因此没有留下的必要，删掉而不是留个转发壳。）


// ---- 轮询（后台线程）----------------------------------------------------------

/// 一轮轮询：列出状态目录 → 刷新每个会话的 transcript 派生信息 → 生成行。
///
/// ⚠️ 控制器裁定（Ruling #6，pre-flight）：**挂件绝不写状态文件。**
/// 每个状态文件只能有一个写者（hook 侧）。挂件手里的内存副本可能是旧的
/// （state=working），回写会覆盖 hook 刚写下的 state=waiting —— 原子写只
/// 保证不读到半截文件，不保证不丢更新。故 offset 与 Delta 一样只活在挂件
/// 进程内存里；重启后重扫一次 transcript 作一次性开销。
///
/// `offsets` 因此**必须由调用方跨轮次持有**：状态文件每轮都从磁盘重新读，
/// 而挂件不写回，所以盘上的 `transcript_offset` 恒为 0。若不复用内存里的
/// offset，每轮都会从头重读整份 transcript —— 实测 5 个会话 88 MB 每轮 730 ms，
/// 等于每秒白烧 0.7 秒 IO（这是"界面卡顿"的真正主因，不是只有第一轮慢）。
/// 心跳文件位置 = **状态目录的上一级**（如 `%APPDATA%\claude-hud\dsh-bridge.json`）。
///
/// 故意从 `sessions_dir` 推，而不是再取一次 `%APPDATA%`：集成测试用
/// `CLAUDE_HUD_SESSIONS_DIR` 指到临时目录时，心跳自然跟着落在它的兄弟位置，
/// 不需要再加一个环境变量。
fn bridge_heartbeat_path(sessions_dir: &Path, file: &str) -> PathBuf {
    sessions_dir
        .parent()
        .map(|p| p.join(file))
        .unwrap_or_else(|| sessions_dir.join(file))
}

/// 桥接心跳还活着吗。文件缺失 / 读不出 / `contract` 不是 1 / 时间戳在未来（超出容差）
/// / 超过 90 秒 一律算**不活** —— 口径在 [`crate::bridge`]，与 `--doctor` 共用。
fn bridge_alive(heartbeat: &Path, now: i64) -> bool {
    matches!(
        crate::bridge::inspect(heartbeat, now),
        crate::bridge::Heartbeat::Age(age) if age <= crate::bridge::STALE_SECS
    )
}

fn poll_once(
    dir: &Path,
    deltas: &mut HashMap<String, transcript::Delta>,
    offsets: &mut HashMap<String, u64>,
    dead_streak: &mut HashMap<String, u32>,
    cfg: &config::Config,
    now: i64,
) -> Vec<view::Row> {
    let mut states = state::list_all(dir);

    // 子会话（被另一个 Claude 会话拉起的 `claude -p` 子进程）**不列出来**。
    //
    // 用户 2026-09-18 裁定。根因：真机上那个子进程自己也是一个会话、也写状态文件，
    // 于是挂件把 token 实验的两个 arm 当成用户开的会话各列一行 —— **用户开 4 个，
    // 界面显示 6 个**（用户原话："我明明是四个却显示六个"）。它们是父会话干的活，
    // 由父会话那一行体现；挂件的头等职责是"我有几个会话"，多出来的行直接把这件事说错。
    //
    // 这个事实由 **hook 在 `SessionStart` 定好**（`state::SessionState::nested`），
    // 此处只读 —— 绝不在轮询热路径上再枚举一次进程表（7.5 ms/次，见 `procinfo` 顶部）。
    //
    // ⚠️ **只有 `Some(true)` 才藏**：`None` = 改造前留下的状态文件、没有这个事实，
    // 按"用户自己开的"处理。**宁可多列一行，不可把真会话藏起来。**
    //
    // 放在刷新 transcript **之前**：子会话的转录不必解析（它的行根本不画），
    // 而它可能很大 —— 实验 arm 的转录动辄几 MB。
    states.retain(|s| s.nested != Some(true));

    for s in states.iter_mut() {
        s.transcript_offset = offsets.get(&s.session_id).copied().unwrap_or(0);
        let _ = poller::refresh(s, deltas, now);
        offsets.insert(s.session_id.clone(), s.transcript_offset);
    }

    // 9b 的僵尸会话：宿主进程还在不在。`dead_streak` 与 `offsets` 一样跨轮持有 ——
    // 状态文件每轮从磁盘重读、而挂件不写回，所以"已经死了几轮"只能记在内存里。
    // 用户 2026-09-15 裁定：**先标"已退出"，连续两轮确认后再移除** —— 一次误判只让标签
    // 变一下，不会让一个活着的会话从界面上消失。
    //
    // ⚠️ **那条宽限只给本进程已经画过的会话**（2026-09-23 补）：`dead_streak` 里没有它 ⇒
    // 这是启动后（或它刚冒出来时）**第一次**见到它 ⇒ 已经判死的话**一帧都不画**。
    //
    // 理由：宽限的作用是"别让用户正看着的那一行突然消失"，而一行**从未画出来过**的会话
    // 没有"突然"可言。启动头一帧列出十几条早已退出的会话（2026-09-21 记下的"暖机"遗留，
    // 真机实测：844 ms 那一帧 14 行、约 4 s 收敛到 3 行）纯是白噪声 —— 而且它正好出现在
    // 用户刚双击、最想看"我现在有几个会话"的那一刻。9b 的状态目录清扫（2026-09-23）能让
    // 僵尸不再堆积，但"会话刚结束、文件还在"的那一小时窗口里重启挂件照样会闪。
    //
    // 判错不吃亏：真会话下一轮 `host_is_gone` 返回假 ⇒ streak 归零 ⇒ 照常画出来
    // （只晚一轮，且**不会被移除**）—— 与 09-15 那条裁定的安全方向一致。
    //
    // dsh / Hermes 行例外（各自方案 §4.2）：它们没有 `claude_pid`，存活完全由
    // **桥接心跳**承担。没有对应来源的行时连文件都不读（零开销）。
    let has = |provider: &str| states.iter().any(|s| s.provider.as_deref() == Some(provider));
    let dsh_alive =
        !has(state::PROVIDER_DSH) || bridge_alive(&bridge_heartbeat_path(dir, "dsh-bridge.json"), now);
    let hermes_alive = !has(state::PROVIDER_HERMES)
        || bridge_alive(&bridge_heartbeat_path(dir, "hermes-bridge.json"), now);

    let mut gone: HashSet<String> = HashSet::new();
    let mut never_shown: HashSet<String> = HashSet::new();
    for s in states.iter() {
        let first_sight = !dead_streak.contains_key(&s.session_id);
        let streak = dead_streak.entry(s.session_id.clone()).or_insert(0);
        let bridge_ok = match s.provider.as_deref() {
            Some(state::PROVIDER_DSH) => Some(dsh_alive),
            Some(state::PROVIDER_HERMES) => Some(hermes_alive),
            _ => None,
        };
        *streak = if let Some(alive) = bridge_ok {
            if alive {
                0
            } else {
                *streak + 1
            }
        } else if host_is_gone(s, procinfo::HOST_EXE) {
            *streak + 1
        } else {
            0
        };
        if *streak >= 1 {
            gone.insert(s.session_id.clone());
            if first_sight {
                never_shown.insert(s.session_id.clone());
            }
        }
    }
    // 在**画之前**摘掉它们（不是画完再删）：那一帧里它们连"已退出"都不出现。
    // 顶栏的"· N 个"数的是 `rows.len()`，所以这里摘掉多少，头一行就少说多少 —— 两处一致。
    states.retain(|s| !never_shown.contains(&s.session_id));

    let mut rows = view::build_rows_with_deltas(&states, deltas, cfg, now);
    rows.retain(|r| dead_streak.get(&r.session_id).copied().unwrap_or(0) < 2);
    view::mark_host_gone(&mut rows, &gone);

    // 诊断开关（默认关，见 `diag_log` 的头注释与 `paths::real_diag_enable_path`）。
    //
    // 记的是**每一条会话的"名字是从哪来的"**：`display_name`（转录里的 customTitle /
    // aiTitle / firstPrompt）还是**兜底**（`cwd` 末段，记成 `<★文件夹名>`）；顺带把
    // 判断这一步所需的旁证记上 —— `delta=`（本轮有没有吃到转录增量）、`tp=`（转录文件
    // 在不在）、`off=/len=`（读到哪了）。用户 2026-09-29 报的"开很久的老会话标题变成
    // 文件夹名"要靠它定位：那一刻只有这几种可能，而屏幕上它们长得一模一样。
    //
    // 只在**签名变了**（名字来源变了没有，**不含一直增长的 `len`**）或每 60 轮落盘一次，
    // 否则这个文件一小时就能长到几十 MB。
    if !rows.is_empty() {
        static LAST_SIG: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
        static POLLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = POLLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        let mut line = format!("poll {} 行 |", rows.len());
        let mut sig = String::new();
        for s in states.iter() {
            let dn = s.display_name.as_deref().filter(|n| !n.trim().is_empty());
            let (ext, len) = match s.transcript_path.as_deref() {
                None => ("无路径".to_string(), 0),
                Some(p) => match std::fs::metadata(p) {
                    Ok(m) => ("在".to_string(), m.len()),
                    Err(_) => ("★缺".to_string(), 0),
                },
            };
            let short = &s.session_id[..8.min(s.session_id.len())];
            line.push_str(&format!(
                " {short}=[{}|delta={}|tp={ext}|len={len}|off={}]",
                dn.unwrap_or("<★文件夹名>"),
                if deltas.contains_key(&s.session_id) { "Y" } else { "N" },
                offsets.get(&s.session_id).copied().unwrap_or(0),
            ));
            sig.push_str(&format!(
                "{short}|{}|{ext}|{},",
                dn.is_some(),
                deltas.contains_key(&s.session_id)
            ));
        }
        let changed = LAST_SIG.lock().map(|mut l| {
            let changed = *l != sig;
            if changed {
                *l = sig.clone();
            }
            changed
        })
        .unwrap_or(false);
        if changed || n % 60 == 0 {
            diag_log(&format!("{line}  [签名{}]", if changed { "变了" } else { "未变" }));
        }
    }
    rows
}

/// 会话的宿主 Claude Code 进程是否已经不在了。
///
/// **`claude_pid` 为 `None` 时一律返回 `false`（不做判定）**：那可能是改造前留下的状态
/// 文件、或 `SessionStart` 时没抓到（快照失败、权限不足）。此时退回改造前的行为 ——
/// **宁可漏报僵尸，不可误杀活人。**
///
/// "判不准"与"判为在"落在同一个分支，这是刻意的，理由见 `procinfo::alive` 的注释。
///
/// `exe_name` 是参数而不是写死 `HOST_EXE`，就为了一件事：**让这条判据在测试里能被钉住**。
/// 测试进程的映像名不叫 `claude.exe`（`cargo` 编出来的测试二进制），写死的话"创建时间"
/// 这一级在单测里**永远走不到** —— 于是"改了创建时间判据但没人发现"这种走样会一路绿灯。
/// 生产调用点传的仍然是 [`procinfo::HOST_EXE`]。
fn host_is_gone(s: &state::SessionState, exe_name: &str) -> bool {
    match s.claude_pid {
        // 创建时间是 2026-09-23 加的第二级（身份）：pid 会被 Windows 回收再发，
        // 只认 pid + 映像名时，一个僵尸状态文件的号落到新的 claude.exe 头上就会复活。
        Some(pid) => !procinfo::alive(pid, exe_name, s.claude_start),
        None => false,
    }
}

/// 起一个后台轮询线程：每轮把新快照写进 `snapshot`，然后唤醒 UI 重绘。
/// `poll_interval_ms` 仍是配置项，没有写死。
fn spawn_poller(
    cfg: config::Config,
    snapshot: Snapshot,
    hwnd: isize,
    alive: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let dir = paths::real_sessions_dir();
        let mut deltas: HashMap<String, transcript::Delta> = HashMap::new();
        let mut offsets: HashMap<String, u64> = HashMap::new();
        let mut dead_streak: HashMap<String, u32> = HashMap::new();
        // 今日 token 账本：**同一个后台线程**里增量扫（只读新增字节、mtime 预筛），
        // 与状态轮询共享一次唤醒 —— 不必再起第二个线程，也就没有第二把锁。
        let mut scanner = usage::Scanner::new(paths::real_projects_dir());
        let interval = Duration::from_millis(cfg.poll_interval_ms.max(1));
        // 睡眠切片：退出时不必等满一个周期（见 on_exit 的 join）
        let slice = Duration::from_millis(50).min(interval);

        let claude_sessions = paths::real_claude_sessions_dir();
        // 只有**变了**才记一行（改名是低频动作）：用来在真机上确认"注册表真的读到了、
        // 读出来的是哪几条"——目录写错时它会安静地返回空表，不记就看不出来。
        let mut last_registry: Option<crate::registry::Registry> = None;
        while alive.load(Ordering::Relaxed) {
            let now = chrono::Local::now().timestamp();
            // ⚠️ **一轮扫描里的 panic 不许带走整条轮询线程**：线程一死，`snapshot`
            // 就再没人写，界面会**永远冻在最后一帧**——2026-12-11 真机就是这样
            // （`truncate_units` 在汉字中间截断 panic，10:15 之后五个多小时仍画着
            // 早已退出的会话，用户报"出现了已经没有运行的对话"）。
            // 增量状态可能被 panic 打断在半路，所以整组清空、下一轮从磁盘重读。
            let polled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let rows = poll_once(&dir, &mut deltas, &mut offsets, &mut dead_streak, &cfg, now);
                scanner.scan(usage::today());
                // 运行中会话的实时名字：改名当场就落在这个目录里，不必等转录重写
                // （用户 2026-12-03 报的「VS Code 改名 HUD 不变」）。
                let registry = crate::registry::load_from(&claude_sessions);
                (rows, registry)
            }));
            let Ok((rows, registry)) = polled else {
                // 细节已由全局 panic hook 记成 `★ PANIC …`；这里只说明"这一轮作废"。
                deltas.clear();
                offsets.clear();
                dead_streak.clear();
                diag_log("★ poll 这一轮 panic：增量状态已清空，下一轮从头重读");
                // 不更新快照、不唤醒 UI，直接按正常间隔进下一轮（panic 连续发生也不会空转）。
                let mut slept = Duration::ZERO;
                while slept < interval && alive.load(Ordering::Relaxed) {
                    std::thread::sleep(slice);
                    slept += slice;
                }
                continue;
            };
            if last_registry.as_ref() != Some(&registry) {
                diag_log(&format!(
                    "registry {} 条：{registry:?}",
                    registry.len()
                ));
                last_registry = Some(registry.clone());
            }
            if let Ok(mut slot) = snapshot.lock() {
                // ⚠️ 交给 UI 的是**视图**而不是整本账：整本账每帧克隆要 172 µs，
                // 而 UI 只读其中三样（1.8 µs），差 97 倍 —— 见 `usage::Ledger::view`。
                *slot = SnapshotData {
                    rows,
                    ledger: scanner.ledger().view(),
                    // 走到这里说明**这一轮扫描已经完成**（哪怕它一条会话都没扫到）。
                    first_scan_done: true,
                    registry,
                };
            }
            if !alive.load(Ordering::Relaxed) {
                break;
            }
            crate::native::post_wake(hwnd); // 有新数据就唤醒 UI（窗口消息替代 egui 重绘请求）

            let mut slept = Duration::ZERO;
            while slept < interval && alive.load(Ordering::Relaxed) {
                std::thread::sleep(slice);
                slept += slice;
            }
        }
    })
}

// ---- 窗口拖动 / 缩放（两件都"自己算"）---------------------------------------
// `with_decorations(false)` 去掉了标题栏 → 系统不再提供任何可拖区域，也没有系统缩放热区。
//
// ⚠️⚠️ **两条"交给窗口系统"的路都栽过，而且都栽在同一个失效模式上：命令发出去了、
// 什么都没发生、也不报错。**
//
// 1. **缩放**（2026-09-17）：`ViewportCommand::BeginResize` 落到 winit 的
//    `WM_NCLBUTTONDOWN(HT*)`，靠窗口的"非客户区"判可缩放性 —— 而无边框窗口正是把
//    非客户区去掉换来的。命令发了、窗口不动。
// 2. **拖动**（2026-09-29）：`ViewportCommand::StartDrag` → winit `drag_window()` →
//    `WM_NCLBUTTONDOWN(HTCAPTION)`。这条路上有两道**静默**闸门：
//    · `egui-winit` 处理这条命令的第一句是 `if window.has_focus()` —— 窗口没在前台
//      就**直接丢掉**（源码：`egui-winit-0.36.2/src/lib.rs` 的 `StartDrag` 分支）；
//    · winit 在 `handle_os_dragging` 里有个**一次性**标志：`if guard.dragging { return }`，
//      只在收到 `WM_EXITSIZEMOVE` 时复位（源码：`winit-0.30.13`）。只要有一次没走到
//      那一步，**之后所有拖动都被默默 `return` 掉，直到进程重启**。
//    用户 2026-09-29 报的"以前能拖、后来拖不动"就是这个（真机证据：`config.json`
//    的位置在当天 14:14 被写过，而窗口尺寸仍是默认 320×380 ⇒ 那次是**移动**不是缩放）。
//
// 所以移动也改成**自己算**：按下时记下窗口几何与光标屏幕坐标，之后每帧按光标位移
// 直接发 `OuterPosition`。与缩放共用 [`DragSession`]，全程在手里、可单测、不会静默失效。
//
// 代价（有意取舍）：失去系统那套拖动附带的特性（Aero Snap、拖到标题栏双击最大化——
// 本窗口本来也没有标题栏）。换来的是"要么动、要么有断言红着"。
/// 边缘缩放热区的**带宽**（pt）。
///
/// 无边框窗口（`with_decorations(false)`）**没有系统给的缩放热区**，得自己划。
/// 不能太窄 —— 真机上 4pt 很难精准命中；也不能太宽 —— 它会从拖动区里挖掉一圈，
/// 太宽就不方便拖窗口了。**8pt**（2026-09-17 从 6 加宽：用户要"贴边就能拖"，
/// 而 6pt 那版还得往里凑一点才好命中）。
const RESIZE_BORDER: f32 = 8.0;

/// 位置稳定多久之后才回写配置（秒）。
///
/// 拖拽过程中每帧都会变；不等它停下来就写，会在一次拖拽里产生几十次写盘。
/// 1 秒足够区分"正在拖"与"拖完了"。
const SAVE_POS_AFTER_SECS: f64 = 1.0;

/// 位置移动多少才算"真的移动了"（pt）。小于它的抖动不值得写盘。
const POS_EPSILON: f32 = 1.0;

/// 现在该不该把窗口位置写回配置？**纯函数**，所以这条判据可以被单测钉住
/// （真窗口的拖动只能人工验收，理由与 `resize_direction_at` 同）。
///
/// 四个条件缺一不可：**停稳了**（`stable_for ≥ 1s`）、**真的动了**（超出 `POS_EPSILON`）、
/// **坐标可信**（不是 NaN / 天文数字）、**整窗在屏幕里**（`on_screen`）。只判"动了"会让
/// 拖拽过程疯狂写盘；只判"停稳"会在没动时也写一遍；不判可信会把屏幕外的坐标记下来，
/// 下次窗口就找不回来了。
///
/// ⚠️ `on_screen` 由调用方**向系统问**（`screen::clamp_*`），不在这里判：这条判据要
/// 保持纯函数（无平台依赖），而屏幕在哪只有系统知道。它挡的是"坐标可信"挡不住的那种 ——
/// `[-484, 603]` 在 `plausible_window_pos` 眼里完全合法，却正是 2026-09-30 把窗口弄丢
/// 的那个坐标（单屏 `0..2560` ⇒ 整窗落在左边界外，此后每次启动都回到那里）。
fn should_save_pos(cur: [f32; 2], saved: [f32; 2], stable_for: f64, on_screen: bool) -> bool {
    if stable_for < SAVE_POS_AFTER_SECS {
        return false; // 还在拖（或刚停下）
    }
    let moved = (cur[0] - saved[0]).abs() > POS_EPSILON || (cur[1] - saved[1]).abs() > POS_EPSILON;
    moved && config::plausible_window_pos(cur) && on_screen
}


/// 指针 `p` 压在 `rect` 的哪条边/哪个角上；不在边缘带里返回 `None`（= 该走移动）。
///
/// 纯函数，所以能单测。**"窗口真的被移动/缩放了吗"仍要人工验收**（发出去的是窗口
/// 系统要执行的几何命令，无头测试里没有人去执行它）—— 但那一步之前的一切
/// （边带判定、位移换算、互斥、收敛）都钉在断言上。
pub(crate) fn resize_direction_at(
    rect: Rect,
    p: Pos2,
) -> Option<ResizeDirection> {
    use ResizeDirection as Dir;
    // 按下点可能**略微落在窗口外**（描边外沿），所以判定前把 rect 外扩一个带宽。
    if !rect.expand(RESIZE_BORDER).contains(p) {
        return None;
    }
    let (west, east) = (
        (p.x - rect.left()).abs() <= RESIZE_BORDER,
        (p.x - rect.right()).abs() <= RESIZE_BORDER,
    );
    let (north, south) = (
        (p.y - rect.top()).abs() <= RESIZE_BORDER,
        (p.y - rect.bottom()).abs() <= RESIZE_BORDER,
    );
    match (north, south, west, east) {
        (true, _, true, _) => Some(Dir::NorthWest),
        (true, _, _, true) => Some(Dir::NorthEast),
        (_, true, true, _) => Some(Dir::SouthWest),
        (_, true, _, true) => Some(Dir::SouthEast),
        (true, _, _, _) => Some(Dir::North),
        (_, true, _, _) => Some(Dir::South),
        (_, _, true, _) => Some(Dir::West),
        (_, _, _, true) => Some(Dir::East),
        _ => None,
    }
}

// ═══ 诊断开关（默认关闭）═══════════════════════════════════════════════════
//
// 与 `probe.rs` 的**安静模式**同一套约定：存在哨兵文件就生效，删掉即失效 ——
// 挂件是个长驻进程，"测一次"的代价不能是重启它。未启用时只多一次 `metadata`。
//
// 现在记三件事，都是为了回答**已经在真机上出现过、但还没定论**的报障：
//
// 1. **每轮会话名是从哪来的**（`poll_once` 末尾）。用户 2026-09-29 报"开很久的老会话
//    标题变成文件夹名"，而那一刻的名只可能来自 `display_name`（转录里的 customTitle /
//    aiTitle / firstPrompt）或**兜底**（`cwd` 末段）。记下 `delta=`（这一轮有没有吃到
//    转录增量）、`tp=`（转录文件在不在）、`off=/len=`，出问题的那一轮就能一眼看出断在
//    哪一环 —— 否则只能靠猜。
// 2. **拖动起手是哪种**（`handle_window_drag`）：移动还是缩放。
// 3. **后台线程 panic**（`run` 里装了钩子）：GUI 从 `explorer.exe` 起，stderr 没人看，
//    一个 panic 掉的轮询线程与"界面正常但永远不更新"在屏幕上长得一模一样。
/// 临时诊断用：按标题找到本进程的窗口，取 Win32 **物理像素**矩形。
///
/// 进程是 per-monitor aware，所以这里不受系统缩放影响 —— 正好用来和 egui 的
/// 点坐标对照（跨 DPI 时"窗口到底多大"只能信这一份）。
fn physical_window_rect() -> Option<(i32, i32, i32, i32)> {
    #[repr(C)]
    struct WRect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn FindWindowW(class: *const u16, title: *const u16) -> *mut core::ffi::c_void;
        fn GetWindowRect(hwnd: *mut core::ffi::c_void, rect: *mut WRect) -> i32;
    }
    let title: Vec<u16> = "claude-hud\0".encode_utf16().collect();
    // SAFETY: 两个参数都是空指针/以 NUL 结尾的宽字符串；返回的是系统持有的窗口句柄，
    // 只用于紧接着的查询。找不到窗口时返回空指针，已在下面判掉。
    let hwnd = unsafe { FindWindowW(core::ptr::null(), title.as_ptr()) };
    if hwnd.is_null() {
        return None;
    }
    let mut r = WRect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: `r` 是本函数栈上的合法结构体；失败时返回 0，此时不读它的内容。
    let ok = unsafe { GetWindowRect(hwnd, &mut r) };
    if ok == 0 {
        return None;
    }
    Some((r.left, r.top, r.right, r.bottom))
}

fn diag_log(msg: &str) {
    if std::fs::metadata(crate::paths::real_diag_enable_path()).is_err() {
        return;
    }
    use std::io::Write as _;
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(crate::paths::real_diag_path())
        .and_then(|mut f| {
            writeln!(f, "{} {}", chrono::Local::now().format("%H:%M:%S%.3f"), msg)
        });
}

/// 这一拖**要干什么**：搬窗口，还是从某条边/某个角缩放。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragKind {
    /// 移动整个窗口（按在面板中间）。
    Move,
    /// 缩放（按在边缘带里）。
    Resize(ResizeDirection),
}

/// 一次"自己算"的窗口几何调整的起始快照（按下那一刻的窗口几何与指针位置）。
/// 移动与缩放共用 —— 两者的位移换算**一模一样**，区别只在把位移加到哪几条边上。
///
/// ## 为什么两件都自己做，不交给窗口系统
///
/// 见文件头那段：`BeginResize`（缩放）与 `StartDrag`（移动）都是"命令发出去、什么都没发生、
/// 也不报错"的 API —— 前者靠"非客户区"判可缩放性，无边框窗口没有；后者有两道静默闸门
/// （`window.has_focus()` + winit 的一次性 `dragging` 标志）。都栽在同一个失效模式上。
///
/// 现在改成**每一帧按指针位移自己算**：按下时记下窗口矩形与光标位置，之后推出新的位置
/// （移动）或位置+尺寸（缩放），再发 `OuterPosition`（+ `InnerSize`）。全程在我们手里，
/// 而且**能被单测断言**（见 `dragging_the_edge_resizes_the_window_...` /
/// `dragging_the_middle_moves_the_window_...`）。
#[derive(Debug, Clone, Copy)]
struct DragSession {
    kind: DragKind,
    /// 按下那一刻的**外框**（屏幕坐标，egui 点）。
    outer: Rect,
    /// 按下那一刻的**内框**（用来推算"外框比内框大多少"——描边/阴影，这里其实是 0）。
    inner: Rect,
    /// 按下那一刻的指针（**屏幕坐标**）。
    ///
    /// ⚠️ 必须存**屏幕坐标**而不是窗口内坐标：这两件事都会**移动窗口**（缩放的左/上边、
    /// 以及移动本身都会让原点跟着走），窗口内坐标会随之一跳，算出来的位移就是错的。
    ///
    /// ⚠️⚠️ 而且**每一帧的光标位置都要重新向系统要一次**（[`cursor::screen_pos`]），
    /// 不能用 egui 手里那份"窗口内坐标 + 窗口原点"折算 —— 那条路会**正反馈**，
    /// 见 [`plan_drag`] 的注释（2026-09-17 实测把窗口撑到 6582pt 宽后卡死）。
    pointer: Vec2,
    /// 上一次**已经报给窗口系统**的几何。与这一帧算出来的一样就**不再报** ——
    /// 每帧重复 `SetWindowPos` 等于让窗口按同一个值重设一次、还带一次整窗重画。
    last: Option<DragGeometry>,

}

/// 一次拖动算出来的**目标几何**（egui 逻辑点）。
///
/// 与"发一条视口命令"的区别：这里是**数**，不是副作用 —— 所以调用方可以先把它落到
/// 窗口上（[`crate::window::apply`]），再按 `inner` 去排版，两件事用的是同一份数。
#[derive(Debug, Clone, Copy, PartialEq)]
struct DragGeometry {
    /// 窗口外框的**目标原点**（屏幕坐标）。
    pos: Pos2,
    /// 缩放时的**外框**目标尺寸（`SetWindowPos` 要的就是它）；`None` = 只移动。
    outer: Option<Vec2>,
    /// 缩放时的**内框**目标尺寸 —— 这一帧的版面要按它排，否则画出来的宽度
    /// 与合成时的窗口宽度差一个鼠标位移，右对齐的内容就会抖（见 `window` 顶部）。
    inner: Option<Vec2>,
}

/// 面板在**屏幕坐标**里的矩形（无头 / 窗口还没建好时退回窗口局部矩形）。
fn panel_rect_screen(panel: Option<Rect>, local: Rect) -> Rect {
    panel.unwrap_or(local)
}

/// 按当前光标位置算出**这一帧的目标几何**（纯函数：不碰窗口、不碰 egui 状态）。
///
/// ## ⚠️⚠️ 光标位置为什么必须来自 `GetCursorPos`，而不是 egui 的指针
///
/// 那条路上的量是**混合时刻**的：`窗口原点` 是 egui 现在报的，`指针窗口内坐标` 是它
/// 上一帧收到的。窗口一移动，这两者就**对不上时间**，于是"窗口自己的位移"会被再算一遍
/// 成"鼠标移动了"：
///
/// ```text
/// 估出来的光标屏幕坐标 = 原点(现在) + 指针窗口内坐标(旧) = 真实光标 − 窗口位移
/// ```
///
/// 每帧多推这么一点 → **正反馈，永不收敛**。实测（2026-09-17，自动模拟按住左缘不动）：
/// 窗口 5942 → 6582pt 一路涨、原点跑到 x = −4020、每帧固定 +8pt，而指针**全程没动**；
/// 窗口被撑到几千像素后渲染越来越慢，最后整个程序死掉 —— 用户报的"拖动很慢然后卡死"
/// 就是它。探针还实测到：拖动期间 egui 手里的指针窗口内坐标会**僵在旧值**（`ptr` 全程 = 1
/// 而窗口在跑），所以"换个原点去加"也救不了，只能换数据源。
///
/// `GetCursorPos` 给的是**屏幕坐标**，与窗口在哪毫无关系，谁动都不影响它 ⇒ 回路不存在。
///
/// 拖**右/下缘**时窗口原点本来不动，这条回路不成立 —— 所以缺陷只在**会移动原点的边**
/// （左/上，以及含它们的角）上发作，藏了很久。
///
/// ⚠️ **移动**（`DragKind::Move`）同样吃这条纪律：位移也一律从"按下时的几何 + 光标位移"
/// 算出来，**绝不从当前窗口几何往回推** —— 否则同一个回路立刻出现（窗口每动一下，
/// "它自己的位移"就被当成"鼠标又动了"）。这正是把移动与缩放收进同一个函数的原因。
/// ⚠️ **单位**：`cursor_now`、`session` 里的几何、`monitor_at` 的输入输出**全是 egui
/// 逻辑点**。物理像素只在两处出现：`drag_step` 把光标从 `GetCursorPos` 的像素换成点，
/// 以及 `window::apply` 发 `SetWindowPos` 时再换回像素 —— 本函数内部不许出现物理像素。
fn plan_drag(
    session: &DragSession,
    cursor_now: Vec2,
    gap: Vec2,
    monitor_at: &dyn Fn(Pos2) -> Option<Rect>,
) -> Option<DragGeometry> {
    use ResizeDirection as Dir;
    let d = cursor_now - session.pointer;

    // ---- 移动：整块平移，尺寸不动 ----
    if session.kind == DragKind::Move {
        // 只改原点。**不动尺寸** —— 尺寸没变，多报一条只会让窗口被按同一个尺寸
        // 重设一次（`window::apply` 里用 `SWP_NOSIZE`，连 `SetWindowPos` 的尺寸参数都不传）。
        //
        // ⚠️ 报出去之前先夹进可见桌面（`screen` 模块）：无边框窗口拖出屏幕就**再也
        // 拖不回来**，而且位置会在停稳后被记进配置、之后每次启动都回到屏幕外 ——
        // 2026-09-30 用户报的"hud 又用不了了"就是这么来的（`window_pos` 被记成
        // `[-484, 603]`，单屏 0..2560 ⇒ 整窗在左边界外）。光标本身在屏幕内，所以正常
        // 拖动时这一夹是 **no-op**；它管的是那种"一旦发生就回不来"的越界。
        let want = session.outer.min + d;
        let pos = screen::clamp_with(want, session.outer.size(), monitor_at);
        return Some(DragGeometry {
            pos,
            outer: None,
            inner: None,
        });
    }

    let DragKind::Resize(dir) = session.kind else {
        unreachable!("上面已经处理过 Move")
    };

    let mut min = session.outer.min;
    let mut max = session.outer.max;
    if matches!(dir, Dir::West | Dir::NorthWest | Dir::SouthWest) {
        min.x += d.x;
    }
    if matches!(dir, Dir::East | Dir::NorthEast | Dir::SouthEast) {
        max.x += d.x;
    }
    if matches!(dir, Dir::North | Dir::NorthWest | Dir::NorthEast) {
        min.y += d.y;
    }
    if matches!(dir, Dir::South | Dir::SouthWest | Dir::SouthEast) {
        max.y += d.y;
    }

    // **最小尺寸**：用户 2026-09-17 要"设置最小的大小限制"。夹住之后要把**被拖的那条边**
    // 顶回去，否则窗口会一边缩一边跑（看起来像在飘）。
    //
    // 高度取 `min(MIN_INNER_HEIGHT, 当前高度)`：自动贴合在只有一两条会话时会给出比 160
    // **更矮**的窗口（2026-12-31 起，见 [`auto_fit_target`]）—— 那种窗口上手一拖不该反而
    // 被撑回 160（用户只是想拖它，不是要它变高）。比 160 高的窗口照旧夹在 160。
    let min_outer = vec2(MIN_INNER_WIDTH, MIN_INNER_HEIGHT.min(session.outer.height())) + gap;
    let mut size = max - min;
    // 夹住时**只需要动 `min`**：尺寸已经由 `size` 决定，`max` 是从它推出来的，
    // 再回写一遍是死代码（编译器会报 `value assigned to max is never read` —— 实测报过）。
    // 从**左/上边**拖时，右边/下边是钉住的，所以要把原点往回让；从右/下边拖则原点不动。
    if size.x < min_outer.x {
        size.x = min_outer.x;
        if matches!(dir, Dir::West | Dir::NorthWest | Dir::SouthWest) {
            min.x = max.x - size.x;
        }
    }
    if size.y < min_outer.y {
        size.y = min_outer.y;
        if matches!(dir, Dir::North | Dir::NorthWest | Dir::NorthEast) {
            min.y = max.y - size.y;
        }
    }

    // 缩放同样过一遍夹取：会移动原点的边（左/上，以及含它们的角）本来就有把窗口
    // 推出屏幕的能力，而"推出去"的代价与移动那条路完全一样。正常拖动时它是 no-op
    // （被拖的那条边跟着光标走，而光标到不了屏幕外）。
    let min = screen::clamp_with(min, size, monitor_at);
    Some(DragGeometry {
        pos: min,
        outer: Some(size),
        inner: Some(size - gap),
    })
}

/// 指针是否落在**缩放带**里（离窗口任一边不超过 `RESIZE_BORDER`）。

/// 指针是否落在**缩放带**里（离窗口任一边不超过 `RESIZE_BORDER`）。
///
/// 单独一个函数给光标用：光标要在**还没按下**时就变，而 `resize_direction_at` 只管方向。
fn is_in_resize_band(rect: Rect, p: Pos2) -> bool {
    rect.expand(RESIZE_BORDER).contains(p)
}


/// 状态色。**色相不变，明度整体压暗** —— 这套颜色原是为深灰底挑的（用户抱怨
/// "背景和文字颜色一个颜色"的那一版），换成纯白底之后原值对比度不够：
/// 尤其 `等待确认` 的琥珀 `#e3b341` 在白底上对比度只有 1.7:1，几乎看不见 ——
/// 那正是用户这次要消灭的观感。故按白底重新取值（每种 ≥ 4.5:1，即 WCAG AA 正文标准）。
///
/// 顺序语义不变：`被打断`(#757575) 仍比 `待命`(#4f4f4f) 淡 —— 前者是"已过去的事"，
/// 后者是"还活着的会话"。
fn state_color(s: State) -> Color32 {
    match s {
        State::Working => Color32::from_rgb(0x1e, 0x7a, 0x2e), // 绿，白底 5.4:1
        State::Waiting => Color32::from_rgb(0xa1, 0x62, 0x07), // 琥珀，白底 4.9:1
        State::Error => Color32::from_rgb(0xc0, 0x39, 0x2b),   // 红，白底 5.4:1
        State::Compacting => Color32::from_rgb(0x1f, 0x6f, 0xb2), // 蓝，白底 5.2:1
        State::Done => Color32::from_rgb(0x1f, 0x6f, 0xb2),    // 蓝，同 Compacting
        State::Interrupted => Color32::from_rgb(0x75, 0x75, 0x75), // 灰，白底 4.6:1
        State::Idle => Color32::from_rgb(0x4f, 0x4f, 0x4f),    // 灰，白底 8.3:1
    }
}

/// 行首**色块**的尺寸（pt）。用户 2026-09-16："**色块稍微大一点**"。
///
/// 改之前那根条是**字体里的半块字符 `▍`**（U+258D）—— 想放大就受两样掣肘：
/// 字号一大，行高（= 这一行里最高字块的 max）跟着涨，四段纵向间距全要重标；
/// 而且它**依赖中文字体提供这个字形**（子集里没有）。
/// 现在直接画矩形：尺寸完全由这两个常量决定，与字体、与行高都解耦。
const BAR_WIDTH: f32 = 8.0;
const BAR_HEIGHT: f32 = 20.0; // 行高是 22pt，上下各留 1pt —— 再高就会顶到相邻行
/// 色块圆角。1pt 只是别让它尖得像刀片，不是审美取向。
const BAR_ROUNDING: f32 = 1.0;

/// **会话色板**：行首色块的颜色，用来分辨"这是哪条会话"。
///
/// 用户 2026-09-16 两次裁定："色条区别度不高，每个会话一个颜色" → "**不明显，就用红黄蓝绿**"。
/// 前四色就是那四个：**红·金·蓝·绿**。
///
/// ⚠️ **"黄"只能是深金**：亮黄在白底上的对比度只有 **1.1:1**，怎么调都过不了 AA，
/// 所以取 `#a16207`（4.92:1）—— 它是这些色相里最接近"黄"、又能满足对比度的那个。
/// 每一色都过白底 WCAG AA（≥ 4.5:1），逐色对比度在下面逐行标着，并由
/// `every_session_colour_passes_contrast_on_white` 现算守住。
///
/// ⚠️ **前四支色相与状态色重合**（红=出错 / 金=等待确认 / 蓝=完成 / 绿=工作中）。
/// 这是用户点名要的效果（明显优先），代价是"红块 ≠ 出错"——**状态由状态词的颜色与文字表示**，
/// 色块只表示身份。改这一块时别把两件事混起来。
///
/// **为什么从 4 个扩到 8 个**（2026-11-26）：用户真机开到 **5 条**会话，第 1 条与第 3 条
/// 都是一样的绿 —— 色板只有 4 支，可见条数一超就必然撞色（`colors_for_display` 只能
/// 在色板还有空位时重排，全满就无解）。用户裁定："不能是一样的，如果没有备选了就新添颜色"。
///
/// 新增四色不是随手挑的：以 CIE Lab 距离衡量，**任意两色 ΔE ≥ 38.1**（最短的一对是
/// 蓝 `#1565c0` 与青 `#006080`；原来的红/金也才 40.9），且每色仍过白底 AA。
/// **旧备选石板蓝 `#3d4b6b` 仍然不用** —— 它和蓝只差明度、色相几乎相同，8×20 的小色块上
/// 分不开（2026-09-17 实测）；新的青换的是色相，不是亮度。
///
/// 8 条以内同时可见就互不同色；超过 8 条仍从头上重复（`colors_for_display` 只在可见集合
/// 真的撞色时才局部重排）。改色板长度会**一次性重排所有会话的颜色**（哈希按长度取模），
/// 这是已知代价。
const SESSION_COLORS: [Color32; 8] = [
    Color32::from_rgb(0xb3, 0x1f, 0x1f), // 红   6.70:1
    Color32::from_rgb(0xa1, 0x62, 0x07), // 金   4.92:1
    Color32::from_rgb(0x15, 0x65, 0xc0), // 蓝   5.75:1
    Color32::from_rgb(0x0f, 0x6b, 0x2e), // 绿   6.64:1
    Color32::from_rgb(0x6a, 0x1b, 0x9a), // 紫   9.39:1
    Color32::from_rgb(0xa0, 0x10, 0x60), // 玫红 7.67:1
    Color32::from_rgb(0x00, 0x60, 0x80), // 青   7.04:1
    Color32::from_rgb(0x5d, 0x40, 0x37), // 棕   9.32:1
];

/// 一条会话自己的**哈希色**（FNV-1a，确定性 —— 不用 `DefaultHasher`，它每进程随机种子，
/// 重启一次颜色就整体洗牌）。
fn hash_color(session_id: &str) -> Color32 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in session_id.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    SESSION_COLORS[(h % SESSION_COLORS.len() as u64) as usize]
}

/// 每一行的**期望色下标**（= 它 `session_id` 的哈希色在色板里的位置）。
fn want_of(rows: &[view::Row]) -> Vec<usize> {
    rows.iter()
        .map(|r| {
            let c = hash_color(&r.session_id);
            SESSION_COLORS.iter().position(|x| *x == c).unwrap_or(0)
        })
        .collect()
}

/// 贪心分配 —— **本文件唯一的一套规则**，`assign_colors` 与 `colors_for_display` 共用。
///
/// 给定每行的**期望色下标**，按 `(期望色, session_id)` 定序：先到先得，期望色被占了就取
/// 下标最小的空色，色板全满则重复自己的期望色。返回每行拿到的**色板下标**。
///
/// ⚠️ 定序刻意**不依赖行序**（用 `session_id`，不是行下标）：逐行贪心做不到这点 ——
/// 换个顺序，先来的那条就把色占了，整片跟着变样。列表顺序每次状态变化都会动，颜色不能跟着动。
fn greedy_palette(rows: &[view::Row], want: &[usize]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.sort_by(|&a, &b| (want[a], &rows[a].session_id).cmp(&(want[b], &rows[b].session_id)));

    let mut taken = [false; SESSION_COLORS.len()];
    let mut out = vec![0usize; rows.len()];
    for &i in &order {
        let pick = if !taken[want[i]] {
            want[i]
        } else {
            // 期望色被占了：取下标最小的空色；全满（会话数 > 色板）就重复用自己的期望色。
            match taken.iter().position(|t| !t) {
                Some(free) => free,
                None => want[i],
            }
        };
        taken[pick] = true;
        out[i] = pick;
    }
    out
}

/// **全局**分配：对着整份会话列表分配颜色。它要满足的性质只有一条 —— 但这一条正是
/// 整块代码存在的理由：**会话集合不变 ⇒ 颜色一个像素都不变**（不随行序、不随窗高、
/// 不随"这一屏画得下几条"）。
///
/// 为什么必须靠"整份列表"才拿得到：可见集合 = `rows[..fit]`，`fit` 随**窗口高度**变，
/// 成员又随**排序**变 —— 对着它分配，颜色就会在用户什么都没做的时候整体重排
/// （实测：4 条在屏 `[蓝,绿,红,金]`，第 5 条一进来 `5a0c7e13` 红→金、`9d2f6b04` 金→绿）。
/// 而色块**唯一的职责**就是回答"这是哪条会话"，颜色一跳，这件事就答不出来了。
///
/// 代价（用户已知情）：会话数超过色板长度（8）时从头上重复。
/// 可见集合里因此**可能**出现两条同色 —— 这一条由 [`colors_for_display`] 兜底。
fn assign_colors(rows: &[view::Row]) -> Vec<Color32> {
    greedy_palette(rows, &want_of(rows))
        .into_iter()
        .map(|i| SESSION_COLORS[i])
        .collect()
}

/// 真正画的时候用哪几个颜色 = **全局色**，外加"可见集合里撞了色"时的一次局部修复。
///
/// 分工的理由：全局色保证"用户不动手，颜色就不变"，但它对整份列表负责，会话数超过色板
/// 长度时可见的两条可能同色（注释里记着实测截图：不加这一步时第 1 条与第 3 条都是蓝的）。
/// 所以**只在可见集合真的有重复时才重排**，且**只重排可见的那几条** —— 没重复时
/// 原样返回，正是"颜色不跟着窗口大小/排序跑"的那一半。
///
/// ⚠️ 残留代价（据实写在下面，别当成没有）：会话数 > 色板长度时，一旦可见集合里撞了色，
/// 这几条的颜色仍会随"哪几条在屏"而变。要连这一档也钉死，只能让可见的两条同色 ——
/// 那是用户 2026-09-16 明确否掉的（"一眼分得开"），所以这里选了撞色才动。
fn colors_for_display(rows: &[view::Row], global: &[Color32], fit: usize) -> Vec<Color32> {
    let n = rows.len().min(fit);
    let mut out = global.to_vec();
    if n == 0 {
        return out;
    }
    let mut seen = std::collections::HashSet::new();
    let distinct = global[..n]
        .iter()
        .all(|c| seen.insert((c.r(), c.g(), c.b())));
    if distinct {
        return out; // 可见的本来就两两不同 ⇒ 一个像素都不动
    }
    // 期望色取**全局色**（不是哈希色）：这样没撞的那几条会稳稳留在原地，
    // 只有非让位的才换。
    let want: Vec<usize> = global[..n]
        .iter()
        .map(|c| SESSION_COLORS.iter().position(|x| x == c).unwrap_or(0))
        .collect();
    for (i, k) in greedy_palette(&rows[..n], &want).into_iter().enumerate() {
        out[i] = SESSION_COLORS[k];
    }
    out
}

fn state_label(s: State) -> &'static str {
    match s {
        State::Working => "工作中",
        State::Waiting => "等待确认",
        State::Error => "出错",
        State::Compacting => "压缩中",
        State::Done => "完成",
        State::Interrupted => "被打断",
        State::Idle => "待命",
    }
}

/// 「进入当前状态多久」的计时文字。**满 1 小时换单位**：
///
/// ```text
/// 0 .. 59:59      MM:SS   （恒 5 个字符）
/// 1:00 ..         H:MM    （4 个字符起，每跨一个数量级 +1）
/// ```
///
/// 用户 2026-09-21 裁定（遗留 #4 的收口）。改前的式子是 `{:02}:{:02}(分, 秒)`、
/// **分钟不封顶**，于是一个开了 5.8 天的会话右端写着 **`8368:11`** —— 既长（把会名挤掉）
/// 又根本读不懂（那是 139 小时 28 分）。真机上抓到了这一行，才把"计时长度无上界"
/// 这件事从推演变成事实。
///
/// **为什么切换点是 1 小时而不是"MM:SS 撑到 99:59"**：切换那一瞬数字看上去会往回跳，
/// 而 `59:59 → 1:00` 是时钟整点进位、谁都认得；`99:59 → 1:40` 则是纯粹的数字倒流，
/// 看着像 bug。两个方案的**长度收益完全一样**（都会把常见情形封在 6 个字符以内），
/// 所以选可读的那个。
///
/// ⚠️ **上界只是被推远，没有被消灭**：`H:MM` 在 100 小时（4.2 天）后变 6 个字符、
/// 1000 小时（41.7 天）后变 7 个 —— 时钟取消不了，只能让它在真实使用里够不着。
/// [`MIN_INNER_WIDTH`] 那个 222 就是按 **6 个字符**（= 41.7 天以内）定的。
///
/// 秒在 `H:MM` 档**不显示**（`139:28` 不是 `139:28:11`）：这一格是"多久了"的粗读，
/// 分钟级精度足够，而多两位就会把会名再挤掉一格。
fn fmt_elapsed(secs: i64) -> String {
    let mins = secs / 60;
    if mins < 60 {
        format!("{:02}:{:02}", mins, secs % 60)
    } else {
        format!("{}:{:02}", mins / 60, mins % 60)
    }
}

/// 上下文占比那一段的文字。**始终返回非空**（用户裁定"全程显示"，否掉了
/// "只在 >75% 时才显示"的提案）。
///
/// `None`（会话还没有 transcript、读不到 `usage`）时给 `--` 而不是 `0%`：
/// **"读不到"不等于"用了 0%"**，编一个 0 出来会让这一行在关键时候骗人。
/// 比例→百分比用四舍五入到整数（spec §9 的例子：0.68 → `68%`）。
fn fmt_context(pct: Option<f32>) -> String {
    match pct {
        Some(p) => format!("上下文 {:.0}%", p * 100.0),
        None => "上下文 --".to_owned(),
    }
}

/// 上下文占比的颜色：**< warn 用正文黑 / >= warn 用琥珀 / >= danger 用红**
/// （spec §4.6 的阈值口径，阈值取自 `config` 的 `warn_threshold` 50 /
/// `danger_threshold` 75，两个旋钮在本轮之前界面侧没有读者）。
///
/// 两种非黑颜色**直接复用状态色**（`等待确认` 的琥珀、`出错` 的红）—— 它们就是
/// 为纯白底按 WCAG AA（≥4.5:1）挑过的，另起一套只会有第二处要维护的色值。
/// `None` 用正文黑：没有数字可着色。
fn context_color(pct: Option<f32>, cfg: &config::Config) -> Color32 {
    let Some(p) = pct else { return TEXT_COLOR };
    let p100 = p * 100.0;
    if p100 >= cfg.danger_threshold as f32 {
        state_color(State::Error)
    } else if p100 >= cfg.warn_threshold as f32 {
        state_color(State::Waiting)
    } else {
        TEXT_COLOR
    }
}

/// 子代理那一段的文字。**只在 `n > 0` 时被调用** —— 没有子代理时这一段整个不画，
/// 而不是画一个 `子代理 0`（用户要的是"子代理任务情况"，一个恒为 0 的计数是噪音，
/// 也会让"有没有子代理"这个判断在扫视时失效）。
fn fmt_subagents(n: u32) -> String {
    format!("子代理 {}", n)
}

/// 后台命令那一段的文字（`Bash` 的 `run_in_background`，2026-10-30）。同样**只在 n > 0
/// 时被调用** —— 没有在跑的后台程序就整段不画。
fn fmt_background(n: u32) -> String {
    format!("后台 {}", n)
}

/// 子代理与后台命令**同时在跑**时的那一段。
///
/// 两样都要说，且不能说成"任务 N"：用户要的是分清"这是子代理在干"还是"这是后台脚本在跑"。
fn fmt_agents_and_background(agents: u32, bg: u32) -> String {
    format!("子代理 {} 后台 {}", agents, bg)
}

/// 会名截断用的省略号（U+2026）。**数码子集里没有这个字形**（它只有 `0-9` `:`），
/// 由中文/拉丁兜底字体提供 —— 与中文走同一条逐字符回退，见 `text_width` 的注释。
const ELLIPSIS: &str = "…";

/// 会名额度之外再留的余量，防子像素舍入把最后一个像素还回去。
///
/// ticket 02 从 1.0 调到 2.75：GDI 整数像素度量下，取 1.0 会让长计时（6 字符）
/// 档在 220pt 就挤进两个字（破坏 `MIN_INNER_WIDTH = 222` 的裁定）；2.75 使第一个
/// 够宽宽度精确落在 222。代价是 25 字长名的极限情形比旧版少显示 1 个字
/// （GDI 与 egui 浮点度量约 1.5pt 的差），见 ticket 02 回传。
const WIDTH_RESERVE: f32 = 1.0;


fn truncate_to_width(name: &str, budget: f32, measure: impl Fn(&str) -> f32) -> String {
    if measure(name) <= budget {
        return name.to_owned();
    }
    // 从尾部逐个字符地吐，直到"留下来的前缀 + …"放得下。
    // 逐个字符（而不是二分）是为了**极简可证**：循环不变量就是"当前 chars 是
    // 原名的前缀"，退出时得到的必然是最大可行前缀。
    let mut chars: Vec<char> = name.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let candidate: String = chars.iter().collect::<String>() + ELLIPSIS;
        if measure(&candidate) <= budget {
            return candidate;
        }
    }
    // 连"…"都放不下：宁可这一格空着，也不能把状态词与计时挤出去。
    String::new()
}

/// 这一行**实际要画**的状态词与它的颜色。**只允许有这一个来源。**
///
/// 为什么必须收成一个函数（2026-09-16 复审抓出的 Critical）：`name_budget` 按状态词
/// 扣额度、`draw_row` 按它画字 —— 这两处原来是**各算一遍**的表达式，于是宿主退出时
/// 分叉：额度按 `state_label`（2 字，30pt）扣，画出来的却是 `EXITED_LABEL`（3 字，45pt）。
/// 右组是**画**上去的（不参与布局、不会把会名挤走），少留的 15pt 只能靠余量兜 ——
/// **实测会名叠在「已退出」上**（220pt 宽 + 拉丁长名：会名右缘 109.09 vs「已退出」左缘
/// 104.03，压 5.06pt；默认 320pt 下同样压 2.28pt）。
///
/// 这正是本项目反复出事的结构："两处各算一遍、只有一处改"。
fn state_text(row: &view::Row) -> (&'static str, Color32) {
    if row.host_gone {
        (EXITED_LABEL, EXITED_COLOR)
    } else {
        (state_label(row.state), state_color(row.state))
    }
}


/// 这一帧量到的**纵向版面**，给"窗口跟着会话条数自动贴合"用（见 [`App::auto_fit`]）。
///
/// 为什么不在外面再推一遍常数：行高、顶栏高度、两条会话之间的前进量都随字号与字体栈
/// 走，外面照抄一组数字，改字号那天就会**悄悄**贴合错（本仓"实测数字不保鲜"的老毛病）。
/// 这里只报**这一帧真的量到的**，贴合用同一把尺子。
/// 改名弹窗的跨帧状态。
///
/// `buffer` 是用户正在敲的文本；`focus_requested` 保证输入框只在**进入那一帧**
/// 抢一次焦点（每帧都抢会把点击吃掉）。
struct RenameState {
    session_id: String,
    buffer: String,
    focus_requested: bool,
}

/// 这一帧改名编辑的结局（由 `draw_row` 带出，`App::ui` 落盘）。
#[derive(Clone, Debug)]
enum RenameAction {
    Commit { session_id: String, text: String },
    Cancel,
}

#[derive(Clone, Debug)]
struct PanelFit {
    /// 内容区顶 → 第一条会话顶（顶栏 + 分隔线 + `HEADER_GAP`）。
    header_h: f32,
    /// 一条会话自己的内容高度（不含行尾与会话之间的空白）。
    row_h: f32,
    /// 相邻两条会话的前进量（`row_h + ROW_BOTTOM_GAP + EXTRA_ROW_GAP`）。
    row_advance: f32,
    /// "没有活跃会话"那一行的高度（没有会话时顶上去）。
    empty_h: f32,
    /// 这一帧内容区的高度（`ui.max_rect().height()`，不含面板内边距）。
    available_h: f32,
    /// 这一帧被**双击**的会话（用户 2026-11-30：双击行改会话名）。
    /// `None` = 没有双击；不参与自动贴合的算账。
    double_clicked: Option<String>,
    /// 这一帧改名编辑的结局（Enter / Esc）。
    rename_action: Option<RenameAction>,
}

impl PanelFit {
    /// 装下 `n` 条会话所需的内容高度。
    fn content_h(&self, n: usize) -> f32 {
        if n == 0 {
            self.header_h + self.empty_h
        } else {
            self.header_h + (n - 1) as f32 * self.row_advance + self.row_h
        }
    }

    /// 要装下 `n` 条会话，内容区还差多少高度（负数 = 多出来多少）。
    fn delta(&self, n: usize) -> f32 {
        self.content_h(n) - self.available_h
    }
}


/// 按这一帧的版面算出的**绝对目标高度**（点）。
///
/// 绝对而不是增量：`inner.height() − metrics.available_h` 是面板上下内边距，同一帧里
/// 两个数一起量出来 ⇒ `content_h + 内边距` 与窗口当前高矮无关。这样"窗口没落在目标上"
/// （命令被系统吃掉、被屏幕高度夹住、被手动拖过）时，目标值仍然只有一个，重发不会漂。
fn auto_fit_target(
    rows: usize,
    metrics: &PanelFit,
    inner: Rect,
    monitor: Option<Rect>,
) -> f32 {
    // `inner − available_h` 是面板上下内边距，**同一帧里**量出来的两个数相减 ⇒ 这条
    // 式子的结果与窗口当前高矮无关（窗口没落在目标上时算出来的仍是同一个目标）。
    //
    // ⚠️ **不套 `MIN_INNER_HEIGHT` 的下限**（2026-12-31 修，用户报「只显示一个，然后
    // 留出下方一段空白」）。那个 160 是**手动拖动**的下限（"至少看得清一条会话"），
    // 它的算式把行尾空白与会话间空白（`ROW_BOTTOM_GAP 8 + EXTRA_ROW_GAP 38`）也算进了
    // "一条会话"；而自动贴合用的 `content_h` 刻意只算到正文底。拿 160 去顶自动贴合，
    // 只有一条会话时内容只要 105pt、窗口却被撑到 160 ⇒ 一条会话底下平白空出 55pt。
    // 贴合的目标就是"刚好装下内容 + 底部余量"，不再另设地板（0 条会话时按顶栏 +
    // 「没有活跃会话」算，同样不会塌成一条缝）。
    let mut height = inner.height() + metrics.delta(rows) + AUTO_FIT_BOTTOM_PAD;
    // 上限 = 最近那块屏的高度：会话再多也不许把窗口长到屏幕外。
    if let Some(monitor) = monitor {
        height = height.min(monitor.height());
    }
    height
}

/// "按会话条数贴合窗口"的**纯计算**部分：给定这一帧的版面和窗口几何，算出新的尺寸
/// （以及必要时的新原点）。返回 `None` = 不用动。
///
/// 抽成纯函数是为了能钉住"到底算成多少" —— 它不依赖 egui 上下文，也不问系统要显示器；
/// 取数（`monitor_at`）留在调用方，测试可以喂一块假屏幕。
fn plan_auto_fit(
    rows: usize,
    metrics: &PanelFit,
    inner: Rect,
    outer: Option<Rect>,
    monitor: Option<Rect>,
) -> Option<(Vec2, Option<Pos2>)> {
    let height = auto_fit_target(rows, metrics, inner, monitor);
    // 2pt 以内当作"不用动"：默认窗 320×380 装四条会话时差 1pt（实测量的余量），
    // 为这 1pt 发一条窗口命令没有意义，还会让"启动后窗口是否跳了一下"变成一个话题。
    //
    // ⚠️ **只对"不变 / 变小"宽容**：要长高的时候差多少都得长。`draw_panel` 对放不下的
    // 最后一条是**整个不画**的，1pt 之差就会静默掉一行（2026-11-23：200% 缩放下
    // 四条要 383pt 而窗口还是 380pt，差 3pt；差 1pt 的同类情形也不许漏）。
    let diff = height - inner.height();
    if diff.abs() <= 2.0 && diff <= 0.0 {
        return None;
    }
    let mut pos = None;
    // 变高之后整窗仍要可见。`outer` 拿不到时不夹（宁可不夹，也不拿猜的坐标去推窗口）。
    if let (Some(outer), Some(monitor)) = (outer, monitor) {
        let new_outer = vec2(outer.width(), outer.height() + (height - inner.height()));
        let clamped = screen::clamp_origin(outer.min, new_outer, monitor);
        if clamped != outer.min {
            pos = Some(clamped);
        }
    }
    Some((vec2(inner.width(), height), pos))
}


// ---- 版面布局（ticket 02：显示列表）-----------------------------------------
//
// 旧版用 egui 的隐式布局（`Ui` 游标、`allocate_ui_with_layout`、`painter.galley`）。
// 这里改为显式纵向游标 + 绘制指令列表：同一份布局同时供生产 GDI 渲染与测试记录器。
// 字号、颜色、文案、四段间距（16 / 14 / 8 / 38）与所有裁定都沿用旧版 `src/ui.rs`。

/// 横向控件间隙（原 egui 默认 `item_spacing.x`）。
const ITEM_SPACING_X: f32 = 8.0;

/// 一行的命中矩形（窗口局部 / 面板逻辑点）：整行点击区 + 会名槽位（改名编辑框定位）。
#[derive(Debug, Clone)]
struct RowHit {
    session_id: String,
    /// 整行点击区域（行顶 → 行尾含行间空白，与旧版 `ui.interact` 的矩形一致）。
    rect: Rect,
    /// 会名槽位（改名弹窗的客户区目标矩形，逻辑点）。
    name_rect: Rect,
    /// 进入改名时预填的当前显示名（全名，不是截断后的布局文本）。
    display_name: String,
}

/// 编辑框客户区物理像素矩形：面板原点 + 行内会名槽位，按 ppp 换算（纯函数）。
fn edit_rect_px(panel: Rect, ppp: f32, hit: &RowHit) -> (i32, i32, i32, i32) {
    let x = ((panel.min.x + hit.name_rect.min.x) * ppp).round() as i32;
    let y = ((panel.min.y + hit.name_rect.min.y) * ppp).round() as i32;
    let w = (hit.name_rect.width() * ppp).round().max(1.0) as i32;
    let h = (hit.name_rect.height() * ppp).round().max(1.0) as i32;
    (x, y, w, h)
}

/// 一帧的布局产物。
#[derive(Debug, Clone)]
struct FrameResult {
    ops: Vec<DrawOp>,
    fit: PanelFit,
    rows: Vec<RowHit>,
}

fn push_text(
    ops: &mut Vec<DrawOp>,
    pos: Pos2,
    text: &str,
    size: f32,
    family: Family,
    color: Color32,
    width: f32,
) {
    if text.is_empty() {
        return;
    }
    ops.push(DrawOp::Text {
        pos,
        text: text.to_owned(),
        size,
        family,
        color,
        width,
        wrap: None,
    });
}

fn rule_op(ops: &mut Vec<DrawOp>, left: f32, right: f32, y: f32) {
    ops.push(DrawOp::Line {
        from: Pos2::new(left, y),
        to: Pos2::new(right, y),
        width: RULE_WIDTH,
        color: RULE_COLOR,
    });
}

fn section_band_ops(
    te: &TextEngine,
    ops: &mut Vec<DrawOp>,
    left: f32,
    right: f32,
    y: f32,
    label: &str,
) {
    ops.push(DrawOp::Rect {
        rect: Rect::from_min_size(Pos2::new(left, y), Vec2::new(right - left, SECTION_BAND_H)),
        radius: 0.0,
        color: SECTION_BAND_FILL,
    });
    let w = te.measure(label, SECTION_SIZE, Family::Proportional);
    let h = te.height(SECTION_SIZE, Family::Proportional);
    let pos = Pos2::new(left + SECTION_BAND_PAD, y + (SECTION_BAND_H - h) / 2.0);
    // egui 没有字重：粗体靠同一段文字向右 0.4pt 重绘一次模拟（旧版裁定）。
    push_text(ops, pos, label, SECTION_SIZE, Family::Proportional, SECTION_BAND_TEXT, w);
    push_text(
        ops,
        Pos2::new(pos.x + 0.4, pos.y),
        label,
        SECTION_SIZE,
        Family::Proportional,
        SECTION_BAND_TEXT,
        w,
    );
}

/// 顶栏按可用宽度折行（旧版 `ui.label` 会按 `max_rect` 自动折行）。
///
/// 多来源 + 全机总量同时出现时 320pt 窗宽放不下一行：旧版 egui 折成两行
/// （`... · 全部` / `2.8M`），顶栏高度随之加一行、下面的会话整体下移。新布局若只画
/// 单行会被窗口右缘裁掉（"全部 2.8M" 只剩半截），必须照旧折行。
///
/// 折行点取空格（顶栏文案的词都是空格分隔的短词）；空行不产生；放得下原样一行。
fn wrap_text(
    te: &TextEngine,
    text: &str,
    size: f32,
    family: Family,
    max_width: f32,
) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    if te.measure(text, size, family) <= max_width {
        return vec![text.to_owned()];
    }
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split(' ').filter(|w| !w.is_empty()) {
        let cand = if cur.is_empty() {
            word.to_owned()
        } else {
            format!("{cur} {word}")
        };
        if !cur.is_empty() && te.measure(&cand, size, family) > max_width {
            lines.push(cur);
            cur = word.to_owned();
        } else {
            cur = cand;
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.is_empty() {
        lines.push(text.to_owned());
    }
    lines
}

fn header_text(rows: &[view::Row], ledger: &usage::LedgerView, first_scan_done: bool) -> String {
    let hermes_count = rows
        .iter()
        .filter(|r| r.source == view::Source::Hermes)
        .count();
    let dsh_count = rows
        .iter()
        .filter(|r| r.source == view::Source::Dsh)
        .count();
    let claude_count = rows.len() - dsh_count - hermes_count;
    let mut header = if dsh_count + hermes_count > 0 {
        "● 会话".to_owned()
    } else {
        "● claude 会话".to_owned()
    };
    if first_scan_done {
        if dsh_count + hermes_count > 0 {
            let mut parts: Vec<String> = Vec::new();
            if hermes_count > 0 {
                parts.push(format!("hermes {hermes_count}"));
            }
            if claude_count > 0 {
                parts.push(format!("claude {claude_count}"));
            }
            if dsh_count > 0 {
                parts.push(format!("dsh {dsh_count}"));
            }
            header.push_str(&format!(" · {} 个（{}）", rows.len(), parts.join(" · ")));
        } else {
            header.push_str(&format!(" · {} 个", rows.len()));
        }
    }
    if ledger.day().is_some() && claude_count > 0 {
        header.push_str(&format!(" · 全部 {}", usage::fmt_tokens(ledger.total)));
    }
    header
}

/// 把一段文字贴到**内容右缘**，从右往左排（旧 `paint_right`）：返回（新偏移、文字框）。
fn paint_right(
    te: &TextEngine,
    ops: &mut Vec<DrawOp>,
    right_edge: f32,
    text: &str,
    size: f32,
    color: Color32,
    row_top: f32,
    row_height: f32,
    right_offset: f32,
) -> (f32, Rect) {
    let w = te.measure(text, size, Family::Proportional);
    let h = te.height(size, Family::Proportional);
    let pos = Pos2::new(right_edge - right_offset - w, row_top + (row_height - h) / 2.0);
    push_text(ops, pos, text, size, Family::Proportional, color, w);
    (w + ITEM_SPACING_X, Rect::from_min_size(pos, Vec2::new(w, h)))
}

/// 会名这一格能用多少宽度（旧 `name_budget`）：扣色块、状态词、计时与 3 个间隙。
fn name_budget(te: &TextEngine, row: &view::Row, content_width: f32) -> f32 {
    let fixed = BAR_WIDTH
        + te.measure(state_text(row).0, STATE_SIZE, Family::Proportional)
        + te.measure(&fmt_elapsed(row.elapsed_secs), STATE_SIZE, Family::Proportional)
        + 3.0 * ITEM_SPACING_X;
    content_width - fixed - WIDTH_RESERVE
}

/// 这一行实际要画的会名（放不下按字符截断加 `…`；额度按会名实际字体量）。
fn row_name(te: &TextEngine, row: &view::Row, content_width: f32) -> String {
    let budget = name_budget(te, row, content_width);
    if !budget.is_finite() {
        return row.name.clone();
    }
    truncate_to_width(&row.name, budget, |s| te.measure(s, NAME_SIZE, Family::Text))
}

/// 第二行右段文字：子代理 / 后台 / 两者并存时按宽度退让（旧 `running_label`）。
fn running_label(
    te: &TextEngine,
    row: &view::Row,
    content_right: f32,
    left_widget_right: f32,
) -> Option<String> {
    match (row.subagent_count, row.bg_task_count) {
        (0, 0) => None,
        (agents, 0) => Some(fmt_subagents(agents)),
        (0, bg) => Some(fmt_background(bg)),
        (agents, bg) => {
            let both = fmt_agents_and_background(agents, bg);
            let room = content_right - left_widget_right - ITEM_SPACING_X;
            if te.measure(&both, CONTEXT_SIZE, Family::Proportional) <= room {
                Some(both)
            } else {
                Some(fmt_background(bg))
            }
        }
    }
}

/// 子代理直角折线（旧 `draw_subagent_link`）：端点全部从两块文字框推出。
fn subagent_link_ops(ops: &mut Vec<DrawOp>, state_rect: Rect, sub_rect: Rect, color: Color32) {
    const GAP: f32 = 2.0;
    let x = state_rect.center().x;
    let y_top = state_rect.bottom() + GAP;
    let y_mid = sub_rect.center().y;
    let x_end = sub_rect.left() - GAP;
    let line = |from: Pos2, to: Pos2| DrawOp::Line {
        from,
        to,
        width: 1.0,
        color,
    };
    if x_end > x {
        if y_mid > y_top {
            ops.push(line(Pos2::new(x, y_top), Pos2::new(x, y_mid)));
        }
        ops.push(line(Pos2::new(x, y_mid), Pos2::new(x_end, y_mid)));
    } else {
        let y_bottom = sub_rect.top() - GAP;
        if y_bottom > y_top {
            ops.push(line(Pos2::new(x, y_top), Pos2::new(x, y_bottom)));
        }
    }
}

struct RowDrawOut {
    y_after: f32,
    rename_action: Option<RenameAction>,
    /// 会名槽位（逻辑点，面板局部）：改名编辑框按它定位与定宽。
    name_rect: Rect,
}

#[allow(clippy::too_many_arguments)]
fn draw_row_layout(
    te: &TextEngine,
    ops: &mut Vec<DrawOp>,
    content_left: f32,
    content_right: f32,
    content_width: f32,
    y: f32,
    row: &view::Row,
    ledger: &usage::LedgerView,
    bar_color: Color32,
    cfg: &config::Config,
    next_section: Option<&str>,
    renaming: Option<&RenameState>,
) -> RowDrawOut {
    let name_row_h = te
        .height(NAME_SIZE, Family::Text)
        .max(te.height(NAME_SIZE, Family::Proportional))
        .max(te.height(STATE_SIZE, Family::Proportional));
    let ctx_row_h = te
        .height(CONTEXT_SIZE, Family::Proportional)
        .max(te.height(TOKENS_SIZE, Family::Proportional));
    let top = y;

    // 行首色块（8×20，垂直居中于第一行）
    ops.push(DrawOp::Rect {
        rect: Rect::from_center_size(
            Pos2::new(content_left + BAR_WIDTH / 2.0, top + name_row_h / 2.0),
            Vec2::new(BAR_WIDTH, BAR_HEIGHT),
        ),
        radius: BAR_ROUNDING,
        color: bar_color,
    });

    // 会名（改名中显示编辑缓冲里的文字，按可用额度截断避免溢出面板）
    let name_budget_w = name_budget(te, row, content_width);
    let display_name = match renaming {
        Some(state) => truncate_to_width(&state.buffer, name_budget_w.max(60.0), |s| {
            te.measure(s, NAME_SIZE, Family::Text)
        }),
        None => row_name(te, row, content_width),
    };
    let name_h = te.height(NAME_SIZE, Family::Text);
    let name_w = te.measure(&display_name, NAME_SIZE, Family::Text);
    let name_x = content_left + BAR_WIDTH + ITEM_SPACING_X;
    let name_y = top + (name_row_h - name_h) / 2.0;
    push_text(
        ops,
        Pos2::new(name_x, name_y),
        &display_name,
        NAME_SIZE,
        Family::Text,
        TEXT_COLOR,
        name_w,
    );
    // 改名编辑框的目标槽位：与原会名同 x/y，宽 = name_budget（至少 60 逻辑点），高 = 会名行高。
    let name_rect = Rect::from_min_size(
        Pos2::new(name_x, top + (name_row_h - name_h) / 2.0),
        Vec2::new(name_budget_w.max(60.0), name_row_h),
    );

    // 右组：计时在最右，状态词在它左边
    let (label, color) = state_text(row);
    let (off, _timer_rect) = paint_right(
        te,
        ops,
        content_right,
        &fmt_elapsed(row.elapsed_secs),
        STATE_SIZE,
        TEXT_COLOR,
        top,
        name_row_h,
        0.0,
    );
    let (_, state_rect) = paint_right(
        te,
        ops,
        content_right,
        label,
        STATE_SIZE,
        color,
        top,
        name_row_h,
        off,
    );

    // 第二行
    let ctx_top = top + name_row_h + ROW_LINE_GAP;
    let ctx_h = te.height(CONTEXT_SIZE, Family::Proportional);
    let ctx_text = fmt_context(row.context_pct);
    let ctx_w = te.measure(&ctx_text, CONTEXT_SIZE, Family::Proportional);
    push_text(
        ops,
        Pos2::new(content_left, ctx_top + (ctx_row_h - ctx_h) / 2.0),
        &ctx_text,
        CONTEXT_SIZE,
        Family::Proportional,
        context_color(row.context_pct, cfg),
        ctx_w,
    );
    let mut left_widget_right = content_left + ctx_w;

    if row.source == view::Source::Claude {
        let tokens = ledger.session_tokens(&row.session_id);
        let tokens_text = usage::fmt_tokens(tokens);
        let tok_w = te.measure(&tokens_text, TOKENS_SIZE, Family::Proportional);
        let tok_h = te.height(TOKENS_SIZE, Family::Proportional);
        let tok_x = left_widget_right + ITEM_SPACING_X;
        push_text(
            ops,
            Pos2::new(tok_x, ctx_top + (ctx_row_h - tok_h) / 2.0),
            &tokens_text,
            TOKENS_SIZE,
            Family::Proportional,
            TOKENS_COLOR,
            tok_w,
        );
        left_widget_right = tok_x + tok_w;
    }

    let sub_rect = running_label(te, row, content_right, left_widget_right).map(|text| {
        paint_right(
            te,
            ops,
            content_right,
            &text,
            CONTEXT_SIZE,
            TEXT_COLOR,
            ctx_top,
            ctx_row_h,
            0.0,
        )
        .1
    });

    if let Some(sub_rect) = sub_rect {
        subagent_link_ops(ops, state_rect, sub_rect, color);
    }

    let mut y_after = ctx_top + ctx_row_h + ROW_BOTTOM_GAP;
    match next_section {
        Some(label) => {
            y_after += SECTION_BAND_TOP_GAP;
            section_band_ops(te, ops, content_left, content_right, y_after, label);
            y_after += SECTION_BAND_H + SECTION_BAND_BOTTOM_GAP;
        }
        None => {
            rule_op(ops, content_left, content_right, y_after);
            y_after += EXTRA_ROW_GAP;
        }
    }
    RowDrawOut {
        y_after,
        rename_action: None,
        name_rect,
    }
}

/// 面板版面：生成一帧的全部绘制指令与自动贴合所需的量测值。
///
/// `size` 是面板的**逻辑点**尺寸；坐标原点为面板左上角。
fn layout_panel(
    te: &TextEngine,
    rows: &[view::Row],
    ledger: &usage::LedgerView,
    first_scan_done: bool,
    cfg: &config::Config,
    renaming: Option<&RenameState>,
    size: Vec2,
) -> FrameResult {
    let mut ops: Vec<DrawOp> = Vec::new();
    let left = INNER_MARGIN as f32;
    let right = size.x - INNER_MARGIN as f32;
    let content_top = INNER_MARGIN as f32;
    let content_bottom = size.y - INNER_MARGIN as f32;
    let content_width = (right - left).max(0.0);
    let mut y = content_top;

    // 顶栏（按可用宽度折行；旧版 label 在窄窗下会把「全部 N」折到第二行）。
    // 折行与行距由 epaint 的多行 galley 决定（行偏移取 galley 自带的 row.pos.y），
    // 每行仍单独产出指令以便测试断言；整个顶栏占高 = galley 总高。
    let header = header_text(rows, ledger, first_scan_done);
    let header_size = te.wrapped_size(&header, HEADER_SIZE, Family::Text, content_width);
    ops.push(DrawOp::Text {
        pos: Pos2::new(left, y),
        text: header,
        size: HEADER_SIZE,
        family: Family::Text,
        color: TEXT_COLOR,
        width: header_size.x,
        wrap: Some(content_width),
    });
    y += header_size.y;
    rule_op(&mut ops, left, right, y);
    y += HEADER_GAP;

    let bands = view::section_count(rows) > 0;
    if bands {
        if let Some(first) = rows.first() {
            section_band_ops(te, &mut ops, left, right, y, first.source.label());
            y += SECTION_BAND_H + SECTION_BAND_BOTTOM_GAP;
        }
    }

    let header_h = y - content_top;
    let one_row_h = te
        .height(NAME_SIZE, Family::Text)
        .max(te.height(NAME_SIZE, Family::Proportional))
        .max(te.height(STATE_SIZE, Family::Proportional))
        + ROW_LINE_GAP
        + te.height(CONTEXT_SIZE, Family::Proportional);
    let row_advance = one_row_h + ROW_BOTTOM_GAP + EXTRA_ROW_GAP;
    let mut fit = PanelFit {
        header_h,
        row_h: one_row_h,
        row_advance,
        empty_h: te.height(STATE_SIZE, Family::Proportional),
        available_h: size.y - 2.0 * INNER_MARGIN as f32,
        double_clicked: None,
        rename_action: None,
    };

    if rows.is_empty() {
        if first_scan_done {
            let text = "没有活跃会话";
            let w = te.measure(text, STATE_SIZE, Family::Proportional);
            push_text(
                &mut ops,
                Pos2::new(left, y),
                text,
                STATE_SIZE,
                Family::Proportional,
                Color32::from_rgb(0x6a, 0x6a, 0x6a),
                w,
            );
        }
        return FrameResult {
            ops,
            fit,
            rows: Vec::new(),
        };
    }

    let start_y = y;
    let bottom = content_bottom;
    let visible_fit = if bottom - start_y < one_row_h {
        0
    } else {
        (((bottom - start_y - one_row_h) / row_advance).floor() + 1.0) as usize
    };
    let colors = colors_for_display(rows, &assign_colors(rows), visible_fit);
    let mut hits: Vec<RowHit> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if y + one_row_h > bottom {
            break;
        }
        let boundary_label = (bands
            && i + 1 < rows.len()
            && i + 1 < visible_fit
            && rows[i + 1].source != row.source)
            .then(|| rows[i + 1].source.label());
        let row_top = y;
        let row_rename = renaming.filter(|state| state.session_id == row.session_id);
        let out = draw_row_layout(
            te,
            &mut ops,
            left,
            right,
            content_width,
            row_top,
            row,
            ledger,
            colors
                .get(i)
                .copied()
                .unwrap_or_else(|| hash_color(&row.session_id)),
            cfg,
            boundary_label,
            row_rename,
        );
        if out.rename_action.is_some() {
            fit.rename_action = out.rename_action;
        }
        hits.push(RowHit {
            session_id: row.session_id.clone(),
            rect: Rect::from_min_max(Pos2::new(left, row_top), Pos2::new(right, out.y_after)),
            name_rect: out.name_rect,
            display_name: row.name.clone(),
        });
        y = out.y_after;
    }

    FrameResult {
        ops,
        fit,
        rows: hits,
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::pos2;
    use crate::state::SessionState;
    use crate::view::Progress;
    use std::fs;
    use crate::testtmp::TempDir;

    const NO_SUCH_PID: u32 = u32::MAX - 3;

    fn relative_luminance(c: Color32) -> f32 {
        let ch = |v: u8| {
            let v = v as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
    }


    fn tempdir(tag: &str) -> TempDir {
        TempDir::new("ui", tag)
    }


    /// 造一个**头部自洽**的假字体。
    ///
    /// 这里刻意不写真字体内容 —— `looks_like_font` 只做头部自洽性检查，不解析表目录
    /// 内容。但**头部必须自洽**：第一版这个辅助只写 `magic + 64 个零字节`，于是所有
    /// "不是字体的字节要被挡掉"的测试都只验到了 4 字节 magic 这一层，`looks_like_font`
    /// 声称挡住"截断文件"而实际没挡的洞，一条测试都发现不了。
    fn fake_font(path: &Path, magic: &[u8; 4]) {
        let mut b = magic.to_vec();
        if magic == b"ttcf" {
            b.extend_from_slice(&[0x00, 0x01, 0x00, 0x00]); // version
            b.extend_from_slice(&1u32.to_be_bytes()); // numFonts = 1
            b.extend_from_slice(&16u32.to_be_bytes()); // 唯一字体的偏移 = 16
            b.resize(28, 0); // 让"偏移 16 + 12 字节 sfnt 头"落在文件内
        } else {
            b.extend_from_slice(&2u16.to_be_bytes()); // numTables = 2
            b.resize(12 + 16 * 2, 0); // 12 字节头 + 2 项表目录
        }
        fs::write(path, b).unwrap();
    }


    fn state_file(dir: &Path, session_id: &str, transcript: &Path) {
        // 老状态文件里没有 `claude_pid`（`#[serde(default)]` ⇒ `None`）。多数用例关心的是
        // 别的通路，保持 `None` 就等于"不做僵尸判定"；要测僵尸判定用下面那个。
        state_file_with_pid(dir, session_id, transcript, None);
    }


    fn state_file_with_pid(
        dir: &Path,
        session_id: &str,
        transcript: &Path,
        claude_pid: Option<u32>,
    ) {
        state_file_full(dir, session_id, transcript, claude_pid, None);
    }


    /// 全字段的那个：`nested` 也要能指定（其余辅助函数都转调它）。
    fn state_file_full(
        dir: &Path,
        session_id: &str,
        transcript: &Path,
        claude_pid: Option<u32>,
        nested: Option<bool>,
    ) {
        let s = session_state(session_id, transcript, claude_pid, nested, None);
        crate::state::save_atomic(dir, &s).unwrap();
    }


    /// 造一个会话状态（不落盘），`claude_start` 由调用方给 —— 见
    /// `a_recycled_pid_stops_being_the_host`：身份那一级只能拿真进程的创建时间来试。
    fn session_state(
        session_id: &str,
        transcript: &Path,
        claude_pid: Option<u32>,
        nested: Option<bool>,
        claude_start: Option<u64>,
    ) -> SessionState {
        SessionState {
            session_id: session_id.into(),
            cwd: "D:\\w".into(),
            provider: None,
            context_tokens: None,
            context_limit: None,
            transcript_path: Some(transcript.to_string_lossy().to_string()),
            display_name: None,
            claude_pid,
            claude_start,
            nested,
            state: "working".into(),
            state_since: 1000,
            last_event: "UserPromptSubmit".into(),
            last_event_at: 1000,
            last_assistant_message: None,
            notification_message: None,
            // 盘上恒为 0：挂件不写状态文件（Ruling #6），所以 offset 只能靠内存复用
            transcript_offset: 0,
        }
    }


    fn dsh_session(id: &str) -> SessionState {
        // dsh 不写 claude_pid：存活完全靠心跳，不是 pid 判据
        let mut s = session_state(id, Path::new("nope.jsonl"), None, None, None);
        s.provider = Some("dsh".into());
        s.transcript_path = None;
        s.context_tokens = Some(300_000);
        s.context_limit = Some(1_000_000);
        s
    }


    fn write_heartbeat(root: &Path, at: i64) {
        write_named_heartbeat(root, "dsh-bridge.json", at, 1);
    }


    fn write_named_heartbeat(root: &Path, file: &str, at: i64, contract: i64) {
        std::fs::write(
            root.join(file),
            format!(
                r#"{{"contract":{contract},"version":"1.0.5","pid":1,"heartbeat_at":{at},"sessions":1}}"#
            ),
        )
        .unwrap();
    }


    fn hermes_session(id: &str) -> SessionState {
        let mut s = session_state(id, Path::new("nope.jsonl"), None, None, None);
        s.provider = Some(state::PROVIDER_HERMES.into());
        s.transcript_path = None;
        s.context_tokens = Some(300_000);
        s.context_limit = Some(1_048_576);
        s
    }


    fn row(name: &str, state: State, elapsed: i64) -> view::Row {
        view::Row {
            session_id: "s1".into(),
            source: view::Source::Claude,
            name: name.into(),
            state,
            elapsed_secs: elapsed,
            // 用户点名"不要显示"的**三样**（当前工具 / 步数 / 摘要）全都塞上非空值：
            // 它们**一个都不许出现在画出来的文字里**（否则又漏回界面了）。
            // `context_pct` 从第二轮起**要**显示，所以它不再是"不该出现"的一员。
            detail: Some("Bash · cargo test".into()),
            context_tokens: Some(363_026),
            context_limit: Some(1_000_000),
            context_pct: Some(0.36),
            progress: Progress::Steps(12),
            subtitle: Some("已修复排版，共 12 处".into()),
            subagent_count: 0,
            bg_task_count: 0,
            host_gone: false,
        }
    }


    #[test]
    fn the_font_candidate_table_prefers_microsoft_yahei() {
        // 用户点名"其他的用微软雅黑"，而本机的雅黑是 `msyh.ttc`（TTC）。
        // 这里钉的是**表的顺序**（与磁盘无关）：雅黑必须排在等线等其它候选之前。
        let c = font_candidates();
        assert!(
            c[0].ends_with("msyh.ttc"),
            "候选表第一项应当是微软雅黑（msyh.ttc），实际 {:?}",
            c[0]
        );
        assert!(c[1].ends_with("msyh.ttf"), "单文件版雅黑紧随其后：{:?}", c[1]);
        assert!(
            c.iter().position(|p| p.ends_with("Deng.ttf"))
                < c.iter().position(|p| p.ends_with("simsun.ttc")),
            "取不到雅黑时要按序回落，不能把宋体排到等线前面"
        );
    }


    #[test]
    fn dsh_rows_are_hidden_once_the_bridge_heartbeat_goes_stale() {
        let root = tempdir("dshhb");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        crate::state::save_atomic(&sessions, &dsh_session("session-1")).unwrap();
        write_heartbeat(&root, 10_000);
        let cfg = config::Config::default();

        let mut deltas = HashMap::new();
        let mut offsets = HashMap::new();
        let mut streak = HashMap::new();

        // 差 90 秒整：方案写的是「> 90 秒才算过期」，边界上仍算活着
        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut streak, &cfg, 10_090);
        assert_eq!(rows.len(), 1, "心跳仍在容忍范围内时必须画出来");
        assert!(!rows[0].host_gone);

        // 91 秒：标「已退出」，但这一轮还画（沿用两轮确认的老裁定）
        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut streak, &cfg, 10_091);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].host_gone, "心跳过期后必须显示「已退出」");

        // 再一轮：移除
        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut streak, &cfg, 10_092);
        assert!(rows.is_empty(), "连续两轮确认后必须移除 dsh 行");
    }


    #[test]
    fn a_dsh_row_without_any_heartbeat_is_dropped_on_first_sight() {
        let root = tempdir("dshnohb");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        crate::state::save_atomic(&sessions, &dsh_session("session-1")).unwrap();
        // 没有心跳文件 = 桥接不可用（残留状态文件多半来自上一次 dsh 崩溃）

        let rows = poll_once(
            &sessions,
            &mut HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &config::Config::default(),
            5_000,
        );
        assert!(rows.is_empty(), "从未显示过的 dsh 残骸不许闪一下");
    }


    #[test]
    fn a_stale_bridge_heartbeat_does_not_touch_claude_rows() {
        let root = tempdir("dshmixed");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        crate::state::save_atomic(&sessions, &dsh_session("session-1")).unwrap();
        // Claude 侧：没有 claude_pid ⇒ 不做 pid 判定，永远照常画
        state_file(&sessions, "claude-1", &root.join("claude.jsonl"));

        let rows = poll_once(
            &sessions,
            &mut HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &config::Config::default(),
            5_000,
        );
        assert_eq!(rows.len(), 1, "dsh 行被摘掉，Claude 行必须留下：{rows:?}");
        assert_eq!(rows[0].session_id, "claude-1");
    }


    #[test]
    fn hermes_rows_are_hidden_once_its_own_heartbeat_goes_stale() {
        let root = tempdir("hermeshb");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        crate::state::save_atomic(&sessions, &hermes_session("local-1")).unwrap();
        write_named_heartbeat(&root, "hermes-bridge.json", 10_000, 1);
        let cfg = config::Config::default();

        let mut deltas = HashMap::new();
        let mut offsets = HashMap::new();
        let mut streak = HashMap::new();

        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut streak, &cfg, 10_090);
        assert_eq!(rows.len(), 1, "心跳仍在容忍范围内时必须画出来");
        assert_eq!(rows[0].source, view::Source::Hermes);

        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut streak, &cfg, 10_091);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].host_gone, "心跳过期后必须显示「已退出」");

        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut streak, &cfg, 10_092);
        assert!(rows.is_empty(), "连续两轮确认后必须移除 Hermes 行");
    }


    #[test]
    fn a_hermes_row_without_any_heartbeat_is_dropped_on_first_sight() {
        let root = tempdir("hermesnohb");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        crate::state::save_atomic(&sessions, &hermes_session("local-1")).unwrap();

        let rows = poll_once(
            &sessions,
            &mut HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &config::Config::default(),
            5_000,
        );
        assert!(rows.is_empty(), "从未显示过的 Hermes 残骸不许闪一下");
    }


    #[test]
    fn a_stale_dsh_heartbeat_does_not_touch_hermes_rows() {
        let root = tempdir("mixedbridge");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        crate::state::save_atomic(&sessions, &dsh_session("session-1")).unwrap();
        crate::state::save_atomic(&sessions, &hermes_session("local-1")).unwrap();
        write_named_heartbeat(&root, "dsh-bridge.json", 5_000, 1);
        write_named_heartbeat(&root, "hermes-bridge.json", 5_000, 1);

        let mut deltas = HashMap::new();
        let mut offsets = HashMap::new();
        let mut streak = HashMap::new();
        // 第一轮两个桥接都活着：两行都要画（`dead_streak` 的宽限只给画过的行，
        // 一上来就判死的话第一帧根本不会画，这条测试就看不到"谁被摘掉"）。
        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut streak, &config::Config::default(), 5_000);
        assert_eq!(rows.len(), 2, "两个桥接都活着时两条都在：{rows:?}");

        // 时间前进 100 秒：dsh 心跳过期，Hermes 心跳被刷新（只写它自己的文件）。
        write_named_heartbeat(&root, "hermes-bridge.json", 5_100, 1);
        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut streak, &config::Config::default(), 5_100);
        assert_eq!(rows.len(), 2, "两条都还在（dsh 这轮标已退出）：{rows:?}");
        let dsh = rows.iter().find(|r| r.source == view::Source::Dsh).unwrap();
        let hermes = rows
            .iter()
            .find(|r| r.source == view::Source::Hermes)
            .unwrap();
        assert!(dsh.host_gone, "dsh 心跳过期 ⇒ dsh 行标已退出");
        assert!(!hermes.host_gone, "Hermes 心跳新鲜 ⇒ 它的行不受牵连");

        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut streak, &config::Config::default(), 5_101);
        assert_eq!(rows.len(), 1, "dsh 行第二轮移除，Hermes 行留下：{rows:?}");
        assert_eq!(rows[0].source, view::Source::Hermes);
    }


    #[test]
    fn a_bridge_contract_mismatch_hides_its_rows() {
        let root = tempdir("hermescontract");
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        crate::state::save_atomic(&sessions, &hermes_session("local-1")).unwrap();
        write_named_heartbeat(&root, "hermes-bridge.json", 5_000, 2);

        let rows = poll_once(
            &sessions,
            &mut HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &config::Config::default(),
            5_000,
        );
        assert!(rows.is_empty(), "contract != 1 的桥接写出的行不许显示");
    }


    #[test]
    fn pick_font_takes_the_first_candidate_that_works() {
        let d = tempdir("pickfirst");
        let missing = d.join("nope.ttf");
        let second = d.join("second.ttf");
        fake_font(&second, b"\x00\x01\x00\x00");
        let third = d.join("third.ttf");
        fake_font(&third, b"OTTO");

        let got = pick_font(&[missing, second.clone(), third]).unwrap();
        assert_eq!(got.0, second, "第一个可用的候选必须胜出");
        assert!(!got.1.is_empty());
    }


    #[test]
    fn pick_font_skips_files_that_are_not_fonts() {
        // egui 在字体解析失败时是 **panic**（不是回退），所以明显不是字体的数据
        // 必须在交给它之前挡掉：截断文件、写错路径的文本文件、空文件。
        let d = tempdir("pickjunk");
        let junk = d.join("a.ttf");
        fs::write(&junk, b"<html>not a font</html>").unwrap();
        let empty = d.join("b.ttf");
        fs::write(&empty, b"").unwrap();
        let good = d.join("c.ttf");
        fake_font(&good, b"\x00\x01\x00\x00");

        let got = pick_font(&[junk, empty, good.clone()]).unwrap();
        assert_eq!(got.0, good);
    }


    #[test]
    fn pick_font_returns_none_instead_of_panicking() {
        let d = tempdir("picknone");
        assert!(pick_font(&[]).is_none());
        assert!(pick_font(&[d.join("missing1.ttf"), d.join("missing2.ttc")]).is_none());
    }


    #[test]
    fn truncated_font_bytes_are_rejected() {
        // 反例的形状：magic 完好、长度残缺。旧实现全部放行，然后在第一帧 panic。
        for len in [4usize, 8, 12, 16, 24, 32] {
            let mut b = b"\x00\x01\x00\x00".to_vec();
            b.resize(len, 0);
            assert!(
                !looks_like_font(&b),
                "{len} 字节的截断 sfnt 必须被挡下：magic 对、结构残缺，放行会 panic"
            );
        }
        // 同形状的 TTC 残桩（复审在真机上复现过的那一种：截到 4/12/16/32 字节都 panic）。
        for len in [4usize, 8, 12, 16, 24, 32] {
            let mut b = b"ttcf".to_vec();
            b.resize(len, 0);
            assert!(!looks_like_font(&b), "{len} 字节的截断 ttcf 必须被挡下");
        }
    }


    #[test]
    fn a_coherent_header_is_accepted() {
        // 与上一条成对：校验不能严到把正常字体也挡掉。
        for magic in [b"\x00\x01\x00\x00", b"OTTO", b"true", b"ttcf"] {
            let d = tempdir("coherent");
            let p = d.join("f.ttf");
            fake_font(&p, magic);
            assert!(
                looks_like_font(&fs::read(&p).unwrap()),
                "{:?} 这种头部自洽的字体被误判了",
                std::str::from_utf8(magic).unwrap_or("<binary>")
            );
        }
    }


    #[test]
    fn sfnt_claiming_more_tables_than_it_holds_is_rejected() {
        let mut b = b"\x00\x01\x00\x00".to_vec();
        b.extend_from_slice(&100u16.to_be_bytes()); // numTables = 100 ⇒ 需要 1612 字节
        b.resize(64, 0);
        assert!(!looks_like_font(&b), "表目录声明超出文件长度，必须挡下");

        // 边界：numTables 恰好吃满长度就要放行（不能差一字节就把好字体误杀）。
        let mut exact = b"\x00\x01\x00\x00".to_vec();
        exact.extend_from_slice(&2u16.to_be_bytes());
        exact.resize(12 + 16 * 2, 0);
        assert!(looks_like_font(&exact), "刚好放得下的表目录不能被误判");
    }


    #[test]
    fn ttc_with_a_dangling_font_offset_is_rejected() {
        // numFonts = 0：一个字体都没有的集合，不是字体。
        let mut zero = b"ttcf".to_vec();
        zero.extend_from_slice(&[0, 1, 0, 0]);
        zero.extend_from_slice(&0u32.to_be_bytes());
        zero.resize(32, 0);
        assert!(!looks_like_font(&zero), "numFonts = 0 的 ttcf 必须挡下");

        // 偏移指向文件末尾之外。
        let mut dangling = b"ttcf".to_vec();
        dangling.extend_from_slice(&[0, 1, 0, 0]);
        dangling.extend_from_slice(&1u32.to_be_bytes());
        dangling.extend_from_slice(&9_999u32.to_be_bytes());
        dangling.resize(32, 0);
        assert!(!looks_like_font(&dangling), "字体偏移越界的 ttcf 必须挡下");

        // 偏移表本身就超出文件长度。
        let mut short_dir = b"ttcf".to_vec();
        short_dir.extend_from_slice(&[0, 1, 0, 0]);
        short_dir.extend_from_slice(&1_000_000u32.to_be_bytes());
        short_dir.resize(16, 0);
        assert!(
            !looks_like_font(&short_dir),
            "numFonts 大到装不下偏移表的 ttcf 必须挡下"
        );
    }


    #[test]
    fn every_real_candidate_font_on_this_machine_passes_the_check() {
        // **本组最重要的一条，也是上面几条的反向对照。**
        // 上面验的都是"该挡的挡住了"，这条验"不该挡的没挡"。后者更不能出错：
        // 校验过严 ⇒ 中文字体被拒 ⇒ 整屏缺字方框，而且不 panic、不报错，比崩溃更难
        // 发现（正是 spec §4.3 点名的失效模式）。
        //
        // 不能只靠 `the_ttc_actually_loads_and_its_glyphs_are_the_ones_used` 兜底：
        // 那条在取不到字体时会**跳过并通过**，校验过严时它给的是假绿。
        let mut checked = 0usize;
        for p in font_candidates() {
            let Ok(bytes) = fs::read(&p) else { continue };
            assert!(
                looks_like_font(&bytes),
                "真实存在的候选字体 {p:?} 被校验挡掉了 —— 中文会退回方框"
            );
            checked += 1;
        }
        assert!(checked > 0, "本机一个候选字体都不存在，这条测试没有验到东西");
        eprintln!("已核验 {checked} 个真实候选字体全部通过头部校验");
    }


    #[test]
    fn the_no_cjk_message_lists_every_candidate_and_the_impact() {
        // "取不到中文字体"原先**完全沉默** —— 整屏缺字方框，不 panic 也不报错。
        // 现在有对话框了，而弹框本身要人点、测不了；所以至少把**正文**钉住：
        // 文案错了等于没说（账本第 77 条同一类）。
        let msg = no_cjk_message(&font_candidates());
        for p in font_candidates() {
            let shown = p.display().to_string();
            assert!(
                msg.contains(&shown),
                "候选 {shown} 没被列进对话框 —— 用户就不知道去哪儿补字体"
            );
        }
        // 必须说清两件事：坏的是哪一部分、哪一部分没坏。
        assert!(msg.contains("缺字方框"), "要讲明症状是什么：{msg}");
        assert!(
            msg.contains("内嵌"),
            "要讲明数字与计时不受影响（数码字体内嵌），否则用户会以为整个挂件都坏了：{msg}"
        );
    }


    #[test]
    fn the_global_assignment_ignores_the_row_order() {
        let ids = [
            "92276658-1e27-a1c0-8a6a-63ec24ede6a4",
            "ae97ba94-d0ed-a82f-8f6d-05584ef8aa38",
            "923a7369-94e3-bf91-1a61-dbe22e44158b",
            "18f135d2-5f55-7203-3018-50c5a38fd547",
        ];
        let mk = |id: &str| {
            let mut r = row("会话", State::Done, 100);
            r.session_id = id.to_string();
            r
        };
        let in_order: Vec<view::Row> = ids.iter().map(|i| mk(i)).collect();
        let reversed: Vec<view::Row> = ids.iter().rev().map(|i| mk(i)).collect();

        let by_id = |rows: &[view::Row]| -> Vec<(String, (u8, u8, u8))> {
            let colors = assign_colors(rows);
            let mut v: Vec<(String, (u8, u8, u8))> = rows
                .iter()
                .zip(colors)
                .map(|(r, c)| (r.session_id.clone(), (c.r(), c.g(), c.b())))
                .collect();
            v.sort();
            v
        };
        assert_eq!(
            by_id(&in_order),
            by_id(&reversed),
            "同一条会话在两种行序下必须拿到同一个颜色"
        );
    }


    #[test]
    fn state_colors_stay_legible_on_a_white_panel() {
        // 旧配色是为深灰底挑的：琥珀 #e3b341 在白底上对比度只有 1.7:1，几乎看不见
        // ——正是用户这次抱怨的那类问题。白底必须重挑明度，且各状态要**互不相同**
        // （否则"一眼看出哪个在等待确认"这个功能就没了）。
        let all = [
            State::Working,
            State::Waiting,
            State::Error,
            State::Compacting,
            State::Done,
            State::Interrupted,
            State::Idle,
        ];
        for s in all {
            let c = state_color(s);
            let l = relative_luminance(c);
            let ratio = 1.05 / (l + 0.05);
            assert!(
                ratio >= 4.5,
                "{s:?} 的 {c:?} 在白底上只有 {ratio:.2}:1，看不清（要求 >= 4.5:1）"
            );
        }
        assert_ne!(state_color(State::Working), state_color(State::Waiting));
        assert_ne!(state_color(State::Error), state_color(State::Working));
        // 顺序语义：被打断（已过去）比待命（还活着）淡
        assert!(
            relative_luminance(state_color(State::Interrupted))
                > relative_luminance(state_color(State::Idle)),
            "被打断必须比待命更淡"
        );
    }


    #[test]
    fn font_sizes_are_the_ones_the_user_asked_for() {
        // 用户裁定：会名 17 / 状态 15（原来是 13 / 12）。字号是常量，直接钉住，
        // 免得以后"顺手"改回去。顶栏不在裁定里，保持 13。
        assert_eq!(NAME_SIZE, 17.0);
        assert_eq!(STATE_SIZE, 15.0);
        assert!(NAME_SIZE > STATE_SIZE, "会名要比状态大一号，层级才成立");
        // 第二行（`上下文 N%` + token + `子代理 N`）：2026-09-15 减半、2026-09-22 放大 1.5 倍。
        // 钉**字面量**而不是只钉那个比例式 —— 只写 `CONTEXT_SIZE == STATE_SIZE * 0.75` 的话，
        // 状态词一改，两边一起动，照样绿（本仓"空断言"的老毛病）。
        assert_eq!(CONTEXT_SIZE, 11.25);
        assert_eq!(TOKENS_SIZE, CONTEXT_SIZE, "token 那一格与 `上下文 N%` 同号字");
    }


    #[test]
    fn the_context_text_covers_the_unknown_case_and_rounds_to_whole_percent() {
        // 文字口径（纯函数，与字体无关）：
        assert_eq!(fmt_context(Some(0.363026)), "上下文 36%");
        assert_eq!(fmt_context(Some(0.68)), "上下文 68%");
        assert_eq!(fmt_context(Some(0.50)), "上下文 50%");
        assert_eq!(fmt_context(Some(0.999)), "上下文 100%");
        assert_eq!(fmt_context(Some(1.5)), "上下文 150%");
        // 读不到 usage 时**不编造 0%**：那是"未知"，不是"没用量"
        assert_eq!(fmt_context(None), "上下文 --");
    }


    #[test]
    fn fmt_subagents_is_the_only_place_the_subagent_text_is_built() {
        assert_eq!(fmt_subagents(1), "子代理 1");
        assert_eq!(fmt_subagents(12), "子代理 12");
    }


    #[test]
    fn truncate_to_width_is_char_based_and_respects_the_budget() {
        // 用一把"每个字符 10 宽"的**假尺子**，把"截断逻辑"与"字体怎么量宽"解耦：
        // 本用例只钉截断本身（真字体栈的宽度由下面的窗口用例覆盖）。
        let measure = |s: &str| s.chars().count() as f32 * 10.0;

        // 放得下 → 原样返回，不画蛇添足加省略号
        assert_eq!(truncate_to_width("样例项目", 40.0, measure), "样例项目");
        assert_eq!(truncate_to_width("样例项目", 1000.0, measure), "样例项目");
        assert_eq!(truncate_to_width("", 50.0, measure), "");

        // 放不下 → 以 … 结尾、不超额度、是原名的前缀、且**极大**（再多留一个字就超）
        let name = "示例项目报告排版修复"; // 10 个字 = 100 宽
        for budget in [10.0, 20.0, 37.0, 60.0, 95.0] {
            let got = truncate_to_width(name, budget, measure);
            assert!(got.ends_with('…'), "budget={budget} 时必须以 … 结尾：{got:?}");
            assert!(
                measure(&got) <= budget,
                "budget={budget} 时 {got:?} 宽 {} 超了",
                measure(&got)
            );
            let kept: Vec<char> = got.chars().filter(|c| *c != '…').collect();
            assert!(
                name.chars().take(kept.len()).eq(kept.iter().copied()),
                "budget={budget} 时 {got:?} 不是原名的前缀"
            );
            let mut one_more: String = name.chars().take(kept.len() + 1).collect();
            one_more.push('…');
            assert!(
                measure(&one_more) > budget,
                "budget={budget} 时明明还放得下却只留了 {got:?}（应该能留到 {one_more:?}）"
            );
        }

        // **按字符而不是字节**：中文一个字 3 个 UTF-8 字节，按字节切会 panic 或切出半个字。
        // 这里逐个额度扫一遍，只要有一次返回非法 UTF-8（Rust 里不可能）或 panic 就挂；
        // 顺带钉住结果永远是完整字符。
        let multi = "中文会话名混排abc";
        for b in 0..=multi.len() * 10 {
            let got = truncate_to_width(multi, b as f32, measure);
            assert!(
                got.chars().all(|c| c == '…' || multi.contains(c)),
                "额度 {b} 时切出了半个字：{got:?}"
            );
        }

        // 额度小到连 … 都放不下 → 宁可空着（这一格全让给状态词与计时），也不要溢出
        assert_eq!(truncate_to_width("样例项目", 10.0, measure), "…");
        assert_eq!(truncate_to_width("样例项目", 9.9, measure), "");
        assert_eq!(truncate_to_width("样例项目", 0.0, measure), "");
        assert_eq!(truncate_to_width("样例项目", -5.0, measure), "");
    }


    #[test]
    fn poll_once_wires_transcript_deltas_into_rows() {
        // 覆盖 T11 留下的三个空分支（detail / context_pct / progress）—— 这次走的是
        // 真实通路：状态目录里的状态文件 + 真实 transcript 文件。
        let d = tempdir("wire");
        let t = d.join("t.jsonl");
        fs::write(
            &t,
            concat!(
                r#"{"type":"ai-title","aiTitle":"示例项目报告排版修复"}"#, "\n",
                r#"{"type":"assistant","message":{"usage":{"input_tokens":146,"cache_read_input_tokens":362880,"cache_creation_input_tokens":0}}}"#, "\n",
                r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash","input":{"command":"cargo test"}}]}}"#, "\n"
            ),
        )
        .unwrap();
        let sessions = tempdir("wire-sessions");
        state_file(&sessions, "s1", &t);

        let mut cfg = config::Config::default();
        cfg.context_limit = Some(1_000_000);
        let rows = poll_once(
            &sessions,
            &mut HashMap::new(),
            &mut HashMap::new(),
            &mut HashMap::new(),
            &cfg,
            2000,
        );

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].name, "示例项目报告排版修复", "aiTitle 必须成为会话名");
        assert_eq!(rows[0].detail.as_deref(), Some("Bash · cargo test"));
        assert_eq!(rows[0].context_tokens, Some(363_026));
        assert!((rows[0].context_pct.unwrap() - 0.363026).abs() < 1e-6);
        assert_eq!(rows[0].progress, Progress::Steps(1));
    }


    #[test]
    fn poll_once_reuses_offsets_so_later_polls_only_read_new_bytes() {
        // 状态文件每轮都从磁盘重读，而盘上的 `transcript_offset` 恒为 0（挂件按
        // Ruling #6 不写回）。若不复用内存里的 offset，每轮都全量重扫整份 transcript
        // —— 实测 5 个会话 88 MB 时每轮 719 ms（这是"卡顿"的真正主因）。
        //
        // 步数是这条的行为判据：
        //   复用内存 offset → 第二轮只读新增那一行：prior 1 + 1 = 2
        //   不复用（全量重扫）→ 第二轮重扫全文件：prior 1 + 2 = 3
        let d = tempdir("offsets");
        let t = d.join("t.jsonl");
        let line = |name: &str, arg: &str| {
            format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","name":"{name}","input":{{"command":"{arg}"}}}}]}}}}"#
            )
        };
        fs::write(&t, format!("{}\n", line("Read", "a.rs"))).unwrap();
        let sessions = tempdir("offsets-sessions");
        state_file(&sessions, "s1", &t);

        let cfg = config::Config::default();
        let mut deltas = HashMap::new();
        let mut offsets = HashMap::new();
        let mut dead_streak = HashMap::new();

        let first = poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);
        assert_eq!(first[0].progress, Progress::Steps(1));
        assert!(offsets["s1"] > 0, "offset 必须推进（且只活在内存里）");

        let mut f = fs::OpenOptions::new().append(true).open(&t).unwrap();
        use std::io::Write;
        writeln!(f, "{}", line("Bash", "ls")).unwrap();
        drop(f);

        let second = poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);
        assert_eq!(
            second[0].progress,
            Progress::Steps(2),
            "只读增量：不是重扫全文件得到的 3"
        );
    }


    #[test]
    fn a_sub_session_spawned_by_another_session_is_not_listed() {
        // 真机形态（2026-09-18 取证）：用户开 4 个会话，其中一个在跑 token 实验，
        // 用 Bash 拉起两个 `claude -p` 子进程 —— 子进程**自己也是会话**、也写状态文件，
        // 于是界面列出 6 行。用户裁定：子会话不显示，只列用户自己开的。
        //
        // 这个事实由 hook 在 `SessionStart` 定好（`procinfo::host_and_parent`：
        // 宿主之上还有没有第二个 `claude.exe`），此处只读。
        let d = tempdir("nested");
        let sessions = tempdir("nested-sessions");
        let t = d.join("t.jsonl");
        fs::write(&t, "").unwrap();
        state_file_full(&sessions, "mine", &t, None, Some(false));
        state_file_full(&sessions, "child-mcp", &t, None, Some(true));
        state_file_full(&sessions, "child-plain", &t, None, Some(true));

        let cfg = config::Config::default();
        let mut deltas = HashMap::new();
        let mut offsets = HashMap::new();
        let mut dead_streak = HashMap::new();
        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);

        let ids: Vec<&str> = rows.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(ids, vec!["mine"], "子会话一行都不许占 —— 用户开几个就该显示几个");
    }


    #[test]
    fn a_session_without_the_nested_field_is_listed_not_hidden() {
        // 反向对照（这条是安全阀）：改造前写下的状态文件**没有** `nested` 这个字段，
        // 读出来是 `None` —— 必须**照旧列出来**。
        //
        // 若谁把判据写成"不是 `Some(false)` 就藏"（很容易顺手写成 `!= Some(false)`），
        // 用户盘上所有老会话文件会**整片消失**，而且是静默的（`list_all` 不报错）。
        let d = tempdir("oldstate");
        let sessions = tempdir("oldstate-sessions");
        let t = d.join("t.jsonl");
        fs::write(&t, "").unwrap();
        state_file_full(&sessions, "old", &t, None, None);

        let cfg = config::Config::default();
        let mut deltas = HashMap::new();
        let mut offsets = HashMap::new();
        let mut dead_streak = HashMap::new();
        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);

        assert_eq!(rows.len(), 1, "没有这个事实的老文件必须照常列出");
        assert_eq!(rows[0].session_id, "old");
    }


    #[test]
    fn a_session_already_dead_when_first_seen_is_never_drawn() {
        // 2026-09-23：**第一次见就已经死了**的会话，一帧都不画。
        //
        // 这是"启动头两三秒列出十几条早已退出的会话"（2026-09-21 记下的暖机遗留）的修复。
        // 它跟下面那条 09-15 的裁定不冲突：那条宽限给的是"用户**已经在看**的行"，
        // 而这里这一行本进程从来没画过 —— 没有"突然消失"可言，画出来只是噪声。
        let d = tempdir("startup-zombie");
        let sessions = tempdir("startup-zombie-sessions");
        let t = d.join("t.jsonl");
        fs::write(&t, "").unwrap();
        state_file_with_pid(&sessions, "dead", &t, Some(NO_SUCH_PID));

        let cfg = config::Config::default();
        let mut deltas = HashMap::new();
        let mut offsets = HashMap::new();
        let mut dead_streak = HashMap::new();

        let first =
            poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);
        assert!(
            first.is_empty(),
            "第一次见就已经判死的会话不许出现在任何一帧里（含标记为'已退出'的那一帧）"
        );
        assert_eq!(dead_streak["dead"], 1, "streak 照常累计，回收节奏没变");

        let second =
            poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);
        assert!(second.is_empty(), "之后也不许复活");
        assert_eq!(dead_streak["dead"], 2);
    }


    #[test]
    fn a_host_that_dies_while_we_watch_it_is_labelled_before_being_removed() {
        // 用户 2026-09-15 裁定（**仍然有效的那一半**）：**已经画在屏幕上**的会话，宿主
        // 消失时先标"已退出"，连续两轮确认后再移除 —— 一次误判只让标签变一下，
        // 不会让一个活着的会话从界面上消失。
        //
        // "已经画过"的造法：先给一份 `claude_pid = None` 的文件（= 不做判定 ⇒ 照常画），
        // 再把 pid 换成不存在的 —— 这一轮才是"看着它死的"。
        let d = tempdir("watched");
        let sessions = tempdir("watched-sessions");
        let t = d.join("t.jsonl");
        fs::write(&t, "").unwrap();
        state_file(&sessions, "watched", &t);

        let cfg = config::Config::default();
        let mut deltas = HashMap::new();
        let mut offsets = HashMap::new();
        let mut dead_streak = HashMap::new();

        let first = poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);
        assert_eq!(first.len(), 1, "没有 pid ⇒ 不判定 ⇒ 照常画（这是那半条安全阀的前提）");
        assert!(!first[0].host_gone);

        state_file_with_pid(&sessions, "watched", &t, Some(NO_SUCH_PID));
        let second = poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);
        assert_eq!(second.len(), 1, "已经画过的会话：第 1 轮**不能**移除，只标记");
        assert!(second[0].host_gone, "第 1 轮必须标成已退出");

        let third = poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);
        assert!(third.is_empty(), "连续两轮确认之后才移除");
    }


    #[test]
    fn a_session_with_no_recorded_host_is_never_called_gone() {
        // `claude_pid` 为 `None` ⇒ **不做判定**，退回改造前的行为。
        // 这条是整套机制的安全阀：老状态文件、或 `SessionStart` 没抓到 pid 时，
        // 绝不能把会话判死 —— 宁可漏报僵尸，不可误杀活人。
        let d = tempdir("nohost");
        let sessions = tempdir("nohost-sessions");
        let t = d.join("t.jsonl");
        fs::write(&t, "").unwrap();
        state_file(&sessions, "s1", &t); // 这个辅助写下的就是 claude_pid = None

        let cfg = config::Config::default();
        let mut deltas = HashMap::new();
        let mut offsets = HashMap::new();
        let mut dead_streak = HashMap::new();
        for round in 0..5 {
            let rows =
                poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);
            assert_eq!(rows.len(), 1, "第 {round} 轮：没有 claude_pid 的会话永不被移除");
            assert!(!rows[0].host_gone);
        }
    }


    #[test]
    fn a_host_that_comes_back_resets_the_streak() {
        // 反向对照：**判错一次不该累积成移除**。第 2 轮如果宿主又"活着"（进程回来了，
        // 或第 1 轮是误判），streak 必须归零、行必须留下。
        let d = tempdir("revive");
        let sessions = tempdir("revive-sessions");
        let t = d.join("t.jsonl");
        fs::write(&t, "").unwrap();
        state_file_with_pid(&sessions, "rev", &t, Some(NO_SUCH_PID));

        let cfg = config::Config::default();
        let mut deltas = HashMap::new();
        let mut offsets = HashMap::new();
        let mut dead_streak = HashMap::new();
        let _ = poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);
        assert_eq!(dead_streak["rev"], 1);

        // 状态文件里把 pid 换成**本进程**的：它活着，只是名字不叫 claude.exe ——
        // 于是 `alive` 仍然判"不是宿主"，这一轮还是 gone。要造"回来了"，
        // 直接把 streak 归零的路径走一遍：换成 None（不判定）。
        state_file_with_pid(&sessions, "rev", &t, None);
        let rows = poll_once(&sessions, &mut deltas, &mut offsets, &mut dead_streak, &cfg, 2000);
        assert_eq!(dead_streak["rev"], 0, "宿主（或判定依据）回来了，streak 必须归零");
        assert_eq!(rows.len(), 1, "归零之后那一行必须留下");
        assert!(!rows[0].host_gone);
    }


    #[test]
    fn a_recycled_pid_stops_being_the_host() {
        // 第二级身份判据（2026-09-23）：pid 还在、但**不是当初那个进程** ⇒ 判"已退出"。
        //
        // 这条在 ui 层的价值不是复测 `procinfo::alive`（那边有真机用例），而是钉住**接线**：
        // `host_is_gone` 必须把状态文件里的 `claude_start` 交给它。传 `None` 的话，
        // 僵尸状态文件在 pid 被回收之后照样复活 —— 而那正是用户报的那个现象。
        //
        // 测试进程的映像名不叫 `claude.exe`，所以这里自己指定 exe 名（写死 `HOST_EXE` 的话
        // 这条用例永远走不到身份那一级，见 `host_is_gone` 的注释）。
        let exe = std::env::current_exe()
            .expect("测试二进制必然有路径")
            .file_name()
            .expect("必然有文件名")
            .to_string_lossy()
            .to_string();
        let me = std::process::id();
        let real = procinfo::start_time(me).expect("本进程必须有创建时间");
        let t = PathBuf::from("C:\\t.jsonl");

        let good = session_state("good", &t, Some(me), Some(false), Some(real));
        assert!(!host_is_gone(&good, &exe), "记的就是本进程的创建时间 ⇒ 宿主还在");

        let recycled = session_state("recycled", &t, Some(me), Some(false), Some(real + 1));
        assert!(
            host_is_gone(&recycled, &exe),
            "同一个 pid 上换了进程（创建时间对不上）⇒ 必须判已退出 —— 这就是那条僵尸复活的路"
        );

        let old = session_state("old", &t, Some(me), Some(false), None);
        assert!(
            !host_is_gone(&old, &exe),
            "改造前写下的状态文件没有创建时间 ⇒ 退回老判据（判活），不许判死"
        );
    }


    #[test]
    fn mark_host_gone_sinks_gone_rows_and_keeps_the_rest_in_order() {
        let mut rows = vec![
            row("a", State::Working, 10),
            row("b", State::Waiting, 20),
            row("c", State::Done, 30),
        ];
        // 用会名当 session_id，断言才读得懂
        for r in rows.iter_mut() {
            r.session_id = r.name.clone();
        }
        let gone: HashSet<String> = ["a".to_owned()].into_iter().collect();
        view::mark_host_gone(&mut rows, &gone);

        let order: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(order, vec!["b", "c", "a"], "僵尸行沉到最后，其余保持原有相对顺序");
        assert!(rows[2].host_gone, "被标的那一行才置位");
        assert!(!rows[0].host_gone && !rows[1].host_gone);
    }


    #[test]
    fn visible_sessions_get_distinct_colours_and_keep_them_while_the_set_is_unchanged() {
        let mk = |id: &str| {
            let mut r = row("会话", State::Working, 10);
            r.session_id = id.into();
            r
        };
        // ① 八条（= 色板长度）→ 八种颜色，两两不同
        let ids: Vec<String> = (0..8).map(|i| format!("palette-{i}")).collect();
        let rows: Vec<view::Row> = ids.iter().map(|i| mk(i)).collect();
        let cs = assign_colors(&rows);
        let uniq: std::collections::HashSet<_> = cs.iter().map(|c| (c.r(), c.g(), c.b())).collect();
        assert_eq!(uniq.len(), 8, "八条会话必须拿到八种颜色（实测 {cs:?}）");

        // ② 同一条会话在集合不变时颜色不变（换个顺序也一样 —— 颜色认 id，不认行号）
        let rev: Vec<view::Row> = ids.iter().rev().map(|i| mk(i)).collect();
        let cs2 = assign_colors(&rev);
        for (id, c) in ids.iter().zip(cs.iter()) {
            let idx = rev.iter().position(|r| r.session_id == *id).unwrap();
            assert_eq!(
                cs2[idx], *c,
                "会话 {id} 换了位置就换了颜色 —— 说明分配认了行号"
            );
        }

        // ③ 超过色板长度就从头上重复（已知代价，写在这里免得被当成 bug）
        let many: Vec<view::Row> = (0..12).map(|i| mk(&format!("s{i}"))).collect();
        let cm = assign_colors(&many);
        let uniq_m: std::collections::HashSet<_> = cm.iter().map(|c| (c.r(), c.g(), c.b())).collect();
        assert_eq!(uniq_m.len(), 8, "超过 8 条只能重复用色板（实测 {uniq_m:?}）");
    }


    #[test]
    fn the_window_position_is_saved_only_when_it_settles_and_really_moved() {
        let saved = [100.0_f32, 100.0];
        // 还在拖（没停稳）—— 哪怕位置已经变了也不写：一次拖拽会写几十次
        assert!(!should_save_pos([300.0, 400.0], saved, 0.0, true));
        assert!(!should_save_pos([300.0, 400.0], saved, 0.99, true));
        // 停稳了但没动 —— 不写（否则每次启动都会把配置重写一遍）
        assert!(!should_save_pos(saved, saved, 5.0, true));
        assert!(!should_save_pos([100.5, 100.0], saved, 5.0, true), "半像素抖动不算动");
        assert!(!should_save_pos([101.0, 100.0], saved, 5.0, true), "正好一个 epsilon 不算动（判据是严格大于）");
        // 停稳 + 真的动了 —— 写
        assert!(should_save_pos([101.5, 100.0], saved, 1.0, true));
        assert!(should_save_pos([100.0, 260.0], saved, 1.0, true), "只动一个轴也算");
        // 坐标不可信时不写（NaN / 天文数字）
        assert!(!should_save_pos([f32::NAN, 100.0], saved, 5.0, true));
        assert!(!should_save_pos([1.0e9, 100.0], saved, 5.0, true));
        // **整窗在屏幕外时不写** —— 这条与"可信"是两回事：`[-484, 603]` 在
        // `plausible_window_pos` 眼里完全合法，却正是 2026-09-30 把窗口弄丢的那个坐标。
        // 记住一个屏幕外的位置，等于把下次启动也一起赔进去。
        assert!(
            !should_save_pos([101.5, 100.0], saved, 5.0, false),
            "停稳了、也真的动了，但窗口整块在屏幕外 ⇒ 不许写"
        );
    }


    #[test]
    fn the_timer_switches_to_hours_at_the_hour_mark() {
        for (secs, expected) in [
            (0_i64, "00:00"),
            (59, "00:59"),
            (600, "10:00"),
            (3598, "59:58"),
            (3599, "59:59"),      // MM:SS 档的**最长值**（5 字符）
            (3600, "1:00"),       // ← 切换点：整 1 小时
            (3661, "1:01"),
            (35_994, "9:59"),
            (36_000, "10:00"),    // 字符串开始变长（5 字符）
            (3_599_940, "999:59"),// 6 字符档的最长值（≈41.7 天）
            (502_091, "139:28"),  // 真机那一行：5.8 天的会话
        ] {
            assert_eq!(
                fmt_elapsed(secs),
                expected,
                "{secs}s 应显示成 {expected:?}"
            );
        }
        // 上界只是被推远、没有被消灭：再往上还是会变长。这一条**故意钉住"它会变长"**，
        // 免得有人读上面的表以为 `H:MM` 恒为 5 个字符。
        assert_eq!(fmt_elapsed(360_000_000), "100000:00");
    }


    #[test]
    fn every_session_colour_passes_contrast_on_white() {
        fn lum(c: Color32) -> f64 {
            fn ch(v: u8) -> f64 {
                let v = v as f64 / 255.0;
                if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            }
            0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
        }
        for c in SESSION_COLORS {
            let ratio = 1.05 / (lum(c) + 0.05);
            assert!(
                ratio >= 4.5,
                "色 #{:02x}{:02x}{:02x} 的白底对比度只有 {ratio:.2}（AA 要 ≥ 4.5）",
                c.r(), c.g(), c.b()
            );
        }
    }


    #[test]
    fn resize_direction_covers_corners_and_edges_but_not_the_middle() {
        use ResizeDirection as Dir;
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(320.0, 360.0));
        let at = |x: f32, y: f32| resize_direction_at(r, pos2(x, y));

        assert_eq!(at(0.0, 0.0), Some(Dir::NorthWest));
        assert_eq!(at(320.0, 0.0), Some(Dir::NorthEast));
        assert_eq!(at(0.0, 360.0), Some(Dir::SouthWest));
        assert_eq!(at(320.0, 360.0), Some(Dir::SouthEast));
        assert_eq!(at(160.0, 0.0), Some(Dir::North));
        assert_eq!(at(160.0, 360.0), Some(Dir::South));
        assert_eq!(at(0.0, 180.0), Some(Dir::West));
        assert_eq!(at(320.0, 180.0), Some(Dir::East));

        // **中间必须是 `None`** —— 否则整个窗口都成了缩放区，就拖不动了。
        assert_eq!(at(160.0, 180.0), None);
        // 下面的点**跟着 `RESIZE_BORDER` 走**，不写死具体数字：加宽带宽时
        // （2026-09-17 从 6 → 8）写死的那个点会从"不算边缘"变成"算边缘"，
        // 于是这条用例变红、而红的原因与被测行为无关。（实测踩过。）
        let just_inside = RESIZE_BORDER - 1.0;
        let just_outside = RESIZE_BORDER + 1.0;
        assert_eq!(at(just_inside, 180.0), Some(Dir::West), "带宽内侧一点仍算边缘");
        assert_eq!(at(just_outside, 180.0), None, "离边超过一个带宽就不算边缘");
        assert_eq!(at(-40.0, 180.0), None, "离得太远也不算");
    }


    // ---- 拖动 / 缩放：纯几何判据（ticket 01 由旧 egui 夹具改写为直接调 plan_drag）----

    fn big_desktop() -> impl Fn(Pos2) -> Option<Rect> {
        |_| Some(Rect::from_min_max(Pos2::new(-10_000.0, -10_000.0), Pos2::new(10_000.0, 10_000.0)))
    }

    fn drag_geo(
        press: Pos2,
        delta: Vec2,
        outer: Rect,
        monitor_at: &dyn Fn(Pos2) -> Option<Rect>,
    ) -> Option<DragGeometry> {
        let kind = match resize_direction_at(outer, press) {
            Some(d) => DragKind::Resize(d),
            None => DragKind::Move,
        };
        let session = DragSession {
            kind,
            outer,
            inner: outer,
            pointer: press.to_vec2(),
            last: None,
        };
        plan_drag(&session, press.to_vec2() + delta, Vec2::ZERO, monitor_at)
    }

    #[test]
    fn dragging_the_very_edge_resizes_the_window_and_keeps_the_opposite_edge_fixed() {
        let outer = Rect::from_min_max(Pos2::ZERO, Pos2::new(320.0, 360.0));
        let desk = big_desktop();
        for (name, press, dx, dy, want_min, want_size) in [
            ("左缘往左拖 14", pos2(1.0, 180.0), -14.0, 0.0, (-14.0, 0.0), (334.0, 360.0)),
            ("右缘往右拖 14", pos2(319.0, 180.0), 14.0, 0.0, (0.0, 0.0), (334.0, 360.0)),
            ("上缘往上拖 14", pos2(160.0, 1.0), 0.0, -14.0, (0.0, -14.0), (320.0, 374.0)),
            ("右下角往右下拖 14", pos2(319.0, 359.0), 14.0, 14.0, (0.0, 0.0), (334.0, 374.0)),
        ] {
            let geo = drag_geo(press, vec2(dx, dy), outer, &desk)
                .unwrap_or_else(|| panic!("{name}：应当算出几何"));
            assert!((geo.pos.x - want_min.0).abs() < 0.5 && (geo.pos.y - want_min.1).abs() < 0.5,
                "{name}：原点应为 {want_min:?}，实测 ({}, {})", geo.pos.x, geo.pos.y);
            let size = geo.inner.expect("缩放应带内框尺寸");
            assert!((size.x - want_size.0).abs() < 0.5 && (size.y - want_size.1).abs() < 0.5,
                "{name}：尺寸应为 {want_size:?}，实测 ({}, {})", size.x, size.y);
        }
    }

    #[test]
    fn dragging_cannot_push_the_window_off_the_screen() {
        let desk = |_p: Pos2| Some(Rect::from_min_max(Pos2::ZERO, Pos2::new(1920.0, 1080.0)));
        let outer = Rect::from_min_max(Pos2::ZERO, Pos2::new(320.0, 380.0));
        for (name, delta, want) in [
            ("往左拖 800：只能贴左缘", vec2(-800.0, 0.0), (0.0, 0.0)),
            ("往右拖 2000：贴右缘（1920−320）", vec2(2000.0, 0.0), (1600.0, 0.0)),
            ("往上拖 500：只能贴上缘", vec2(0.0, -500.0), (0.0, 0.0)),
            ("往下拖 1000：贴下缘（1080−380）", vec2(0.0, 1000.0), (0.0, 700.0)),
        ] {
            let geo = drag_geo(pos2(160.0, 180.0), delta, outer, &desk).expect("应算出几何");
            assert!((geo.pos.x - want.0).abs() < 0.5 && (geo.pos.y - want.1).abs() < 0.5,
                "{name}：期望原点 {want:?}，实测 ({}, {})", geo.pos.x, geo.pos.y);
            assert!(geo.inner.is_none(), "{name}：移动不该带尺寸");
        }
    }

    #[test]
    fn resizing_cannot_push_the_window_off_the_screen_either() {
        let desk = |_p: Pos2| Some(Rect::from_min_max(Pos2::ZERO, Pos2::new(1920.0, 1080.0)));
        let outer = Rect::from_min_max(Pos2::ZERO, Pos2::new(320.0, 380.0));
        let geo = drag_geo(pos2(1.0, 180.0), vec2(-800.0, 0.0), outer, &desk).expect("应算出几何");
        assert!(geo.pos.x >= -0.5, "左缘缩放把原点推到 {}（屏幕左界是 0）", geo.pos.x);
    }

    #[test]
    fn resizing_stops_at_the_minimum_size_and_keeps_the_anchored_edge() {
        let desk = big_desktop();
        let outer = Rect::from_min_max(Pos2::ZERO, Pos2::new(320.0, 360.0));
        let geo = drag_geo(pos2(1.0, 180.0), vec2(400.0, 0.0), outer, &desk).expect("应算出几何");
        let size = geo.inner.expect("缩放应带尺寸");
        assert!((size.x - MIN_INNER_WIDTH).abs() < 0.5, "宽度应夹在最小宽度 {MIN_INNER_WIDTH}，实测 {}", size.x);
        assert!((geo.pos.x - (320.0 - MIN_INNER_WIDTH)).abs() < 0.5,
            "右缘必须钉在原处（x=320）⇒ 原点应到 {}，实测 {}", 320.0 - MIN_INNER_WIDTH, geo.pos.x);
    }

    #[test]
    fn resizing_a_window_shorter_than_the_minimum_never_snaps_it_up() {
        // 自动贴合在一条会话时会把窗口贴到 105pt（矮于 MIN_INNER_HEIGHT 160，见
        // auto_fit_target）：这种窗口上手拖，往**上**拖（想变矮）不该反而被撑回 160。
        let desk = big_desktop();
        let outer = Rect::from_min_max(Pos2::ZERO, Pos2::new(320.0, 105.0));
        let geo = drag_geo(pos2(260.0, 104.0), vec2(0.0, -30.0), outer, &desk).expect("应算出几何");
        let size = geo.inner.expect("缩放应带尺寸");
        assert!(
            (size.y - 105.0).abs() < 0.5,
            "矮于最小高度的窗口不能被拖得反而变高：实测 {}",
            size.y
        );
        let geo = drag_geo(pos2(260.0, 104.0), vec2(0.0, 20.0), outer, &desk).expect("应算出几何");
        let size = geo.inner.expect("缩放应带尺寸");
        assert!((size.y - 125.0).abs() < 0.5, "往下拖照常变高：实测 {}", size.y);
    }

    #[test]
    fn pressing_in_the_middle_drags_the_window_instead_of_resizing_it() {
        let desk = big_desktop();
        let outer = Rect::from_min_max(Pos2::ZERO, Pos2::new(320.0, 360.0));
        let geo = drag_geo(pos2(160.0, 180.0), vec2(30.0, 12.0), outer, &desk).expect("应算出几何");
        assert_eq!(geo.pos, pos2(30.0, 12.0), "中间按下应当把窗口整体搬走 (30,12)");
        assert!(geo.inner.is_none(), "移动不该动尺寸（有尺寸就说明被当成缩放了）");
    }


    // ---- ticket 02：显示列表与 GDI 绘制的判据测试 -----------------------------

    fn test_engine() -> TextEngine {
        let bytes = paint::pick_font_mapped(&font_candidates()).map(|(_, b)| b);
        TextEngine::new(bytes, 1.0)
    }

    fn run_frame_full(
        rows: &[view::Row],
        width: f32,
        height: f32,
        ledger: &usage::LedgerView,
        first_scan_done: bool,
        cfg: &config::Config,
        renaming: Option<&RenameState>,
    ) -> FrameResult {
        let te = test_engine();
        layout_panel(
            &te,
            rows,
            ledger,
            first_scan_done,
            cfg,
            renaming,
            Vec2::new(width, height),
        )
    }

    fn run_ops(rows: &[view::Row]) -> FrameResult {
        run_frame_full(
            rows,
            360.0,
            260.0,
            &usage::LedgerView::default(),
            true,
            &config::Config::default(),
            None,
        )
    }

    fn run_ops_sized(
        rows: &[view::Row],
        width: f32,
        height: f32,
        cfg: &config::Config,
    ) -> FrameResult {
        run_frame_full(
            rows,
            width,
            height,
            &usage::LedgerView::default(),
            true,
            cfg,
            None,
        )
    }

    fn run_at(rows: &[view::Row], width: f32) -> FrameResult {
        run_ops_sized(rows, width, 260.0, &config::Config::default())
    }

    fn drawn_texts(frame: &FrameResult) -> Vec<(String, Pos2, f32)> {
        frame
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Text {
                    pos, text, width, ..
                } => Some((text.clone(), *pos, *width)),
                _ => None,
            })
            .collect()
    }

    fn painted_texts(frame: &FrameResult) -> String {
        drawn_texts(frame)
            .into_iter()
            .map(|(t, _, _)| t)
            .collect::<Vec<_>>()
            .join("")
    }

    fn text_rect_of(frame: &FrameResult, needle: &str) -> Rect {
        // 从后往前找：顶栏折行后可能单独画出与行内 token 同名的片段（如 "165.0M"），
        // 行内那一段总是后画、才是调用方要的几何。
        frame
            .ops
            .iter()
            .rev()
            .find_map(|op| match op {
                DrawOp::Text {
                    pos,
                    text,
                    size,
                    family,
                    width,
                    ..
                } if text == needle => Some(paint::text_rect(*pos, *width, *size, *family)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("没画出文字 {needle:?}"))
    }

    fn x_span(texts: &[(String, Pos2, f32)], needle: &str) -> (f32, f32) {
        texts
            .iter()
            .find(|(t, _, _)| t == needle)
            .map(|(_, p, w)| (p.x, p.x + w))
            .unwrap_or_else(|| panic!("这一帧里没有画出 {needle:?}"))
    }

    fn horizontal_rule_ys(frame: &FrameResult) -> Vec<f32> {
        frame
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Line {
                    from, to, color, ..
                } if (from.y - to.y).abs() < 0.01
                    && *color == RULE_COLOR
                    && (to.x - from.x).abs() > 50.0 =>
                {
                    Some(from.y)
                }
                _ => None,
            })
            .collect()
    }

    fn band_rects(frame: &FrameResult) -> usize {
        frame
            .ops
            .iter()
            .filter(|op| {
                matches!(op, DrawOp::Rect { color, .. } if *color == SECTION_BAND_FILL)
            })
            .count()
    }

    fn inner_right(width: f32) -> f32 {
        width - INNER_MARGIN as f32
    }

    fn ledger_with(session: &str, n: u64) -> usage::Ledger {
        let mut l = usage::Ledger::for_day(chrono::Local::now().date_naive());
        let raw = serde_json::json!({
            "type": "assistant",
            "timestamp": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "uuid": format!("u-{session}-{n}"),
            "cwd": "D:/p/proj",
            "message": { "usage": { "cache_read_input_tokens": n } }
        })
        .to_string();
        let line = usage::parse_usage_line(&raw).expect("夹具必须是合法 JSON 行");
        assert!(l.add(session, &line), "夹具必须真的被计入");
        l
    }

    #[test]
    fn a_row_draws_name_state_timer_and_always_the_context_line() {
        let frame = run_ops(&[row("样例项目", State::Waiting, 72)]);
        let text = painted_texts(&frame);
        let has = |s: &str| text.contains(s);
        assert!(has("样例项目"), "会名必须画出来：{text}");
        assert!(has("等待确认"), "状态词必须画出来：{text}");
        assert!(has("01:12"), "计时必须画出来：{text}");
        assert!(has("claude 会话 · 1 个"), "顶栏必须保留：{text}");
        assert!(has("上下文 36%"), "上下文占比必须始终画出来：{text}");
        for gone in [
            "Bash · cargo test",
            "第 12 步",
            "任务 0/0",
            "已修复排版，共 12 处",
            "子代理",
        ] {
            assert!(!has(gone), "{gone:?} 不该出现在界面上：{text}");
        }
    }

    #[test]
    fn the_header_and_every_visible_latin_word_are_lowercase() {
        let text = painted_texts(&run_ops(&[row("样例项目", State::Waiting, 72)]));
        let upper: Vec<char> = text.chars().filter(|c| c.is_ascii_uppercase()).collect();
        assert!(upper.is_empty(), "画出来的文字里出现大写拉丁字母 {upper:?}：{text}");
        assert!(text.contains("● claude 会话"), "{text}");
    }

    #[test]
    fn four_sessions_all_fit_at_the_default_size() {
        let rows: Vec<view::Row> = (0..4)
            .map(|i| {
                let mut r = row(&format!("会话{i}"), State::Done, 10 * (i + 1));
                r.session_id = format!("s{i}");
                r.context_pct = Some(0.1 * (i + 1) as f32);
                r
            })
            .collect();
        let frame = run_ops_sized(
            &rows,
            DEFAULT_INNER_W,
            DEFAULT_INNER_H,
            &config::Config::default(),
        );
        let texts = drawn_texts(&frame);
        for i in 0..4 {
            assert!(
                texts.iter().any(|(t, _, _)| *t == format!("会话{i}")),
                "第 {} 条会话没画出来：{:?}",
                i + 1,
                texts.iter().map(|(t, _, _)| t.as_str()).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn the_four_vertical_gaps_are_the_ruled_ones() {
        let mut second = row("BBB", State::Done, 20);
        second.session_id = "s2".into();
        second.context_pct = Some(0.41);
        let rows = vec![row("AAA", State::Done, 10), second];
        let frame = run_at(&rows, 320.0);
        let rules = horizontal_rule_ys(&frame);
        assert_eq!(rules.len(), 3, "顶栏下 + 每个会话各一条：{rules:?}");
        let header = text_rect_of(&frame, "● claude 会话 · 2 个");
        let gap_header = text_rect_of(&frame, "AAA").top() - rules[0];
        assert!((gap_header - 16.0).abs() < 0.01, "顶栏→第一条会话应为 16pt，实测 {gap_header}");
        assert!(
            (rules[0] - header.bottom()).abs() < 0.01,
            "分隔线应该紧贴顶栏（0pt），实测 {}",
            rules[0] - header.bottom()
        );
        for (i, (name, ctx_text, rule_y)) in [("AAA", "上下文 36%", rules[1]), ("BBB", "上下文 41%", rules[2])]
            .into_iter()
            .enumerate()
        {
            let name_rect = text_rect_of(&frame, name);
            let ctx = text_rect_of(&frame, ctx_text);
            let gap_line = ctx.top() - name_rect.bottom();
            let gap_bottom = rule_y - ctx.bottom();
            assert!((gap_line - 14.0).abs() < 0.01, "第 {i} 个会话：第一行→第二行应为 14pt，实测 {gap_line}");
            assert!((gap_bottom - 8.0).abs() < 0.01, "第 {i} 个会话：第二行→分隔线应为 8pt，实测 {gap_bottom}");
            assert!(gap_line > gap_bottom);
        }

        let mut dsh_row = row("DDD", State::Done, 30);
        dsh_row.session_id = "s3".into();
        dsh_row.source = view::Source::Dsh;
        let banded = run_ops_sized(
            &[row("AAA", State::Done, 10), dsh_row],
            320.0,
            420.0,
            &config::Config::default(),
        );
        let top_rule = horizontal_rule_ys(&banded)[0];
        let first_top = text_rect_of(&banded, "AAA").top();
        let gap_banded = first_top - top_rule;
        assert!((gap_banded - 48.0).abs() < 0.01, "两个来源都在时顶栏→第一条会话应为 48pt，实测 {gap_banded}");
    }

    #[test]
    fn rows_are_spaced_twice_as_far_apart_as_before() {
        let mut second = row("BBB", State::Done, 20);
        second.session_id = "s2".into();
        let frame = run_at(&[row("AAA", State::Done, 10), second], 320.0);
        let texts = drawn_texts(&frame);
        let y_of = |needle: &str| {
            texts
                .iter()
                .find(|(t, _, _)| t == needle)
                .map(|(_, p, _)| p.y)
                .unwrap_or_else(|| panic!("没画出 {needle:?}"))
        };
        let gap = y_of("BBB") - y_of("上下文 36%");
        assert!((gap - 58.0).abs() < 0.01, "会话间距应为 58pt，实测 {gap}");
    }

    #[test]
    fn the_state_word_and_timer_are_flush_with_the_right_edge() {
        for w in [200.0_f32, 220.0, 320.0, 520.0] {
            let mut r = row("示例方法论系统", State::Working, 125);
            r.subagent_count = 12;
            let texts = drawn_texts(&run_at(&[r], w));
            let lim = inner_right(w);
            for needle in ["02:05", "子代理 12"] {
                let (_, right) = x_span(&texts, needle);
                assert!(
                    (right - lim).abs() < 0.01,
                    "窗口宽 {w}：{needle:?} 的右缘 {right} 必须正好落在内容右界 {lim} 上"
                );
            }
        }
    }

    #[test]
    fn the_right_group_shares_the_left_groups_center_line() {
        let mut r = row("x", State::Working, 125);
        r.subagent_count = 12;
        let frame = run_at(&[r], 320.0);
        let name = text_rect_of(&frame, "x");
        let state = text_rect_of(&frame, "工作中");
        let timer = text_rect_of(&frame, "02:05");
        for (needle, rect) in [("工作中", state), ("02:05", timer)] {
            assert!(
                (rect.center().y - name.center().y).abs() < 0.01,
                "第一行：{needle:?} 中心 y {} 与会名 {} 不共线",
                rect.center().y,
                name.center().y
            );
        }
        let ctx = text_rect_of(&frame, "上下文 36%");
        let sub = text_rect_of(&frame, "子代理 12");
        assert!(
            (sub.center().y - ctx.center().y).abs() < 0.01,
            "第二行：子代理中心 {} 与上下文 {} 不共线",
            sub.center().y,
            ctx.center().y
        );
    }

    fn name_text_of(frame: &FrameResult, prefix: char) -> String {
        drawn_texts(frame)
            .into_iter()
            .find(|(t, _, _)| t.starts_with(prefix) || t == "…")
            .map(|(t, _, _)| t)
            .unwrap_or_default()
    }

    #[test]
    fn the_minimum_width_table_holds() {
        for (width, expected) in [(170.0, ""), (190.0, "…"), (200.0, "示…"), (220.0, "示例…")] {
            let mut r = row("示例方法论系统", State::Waiting, 3599);
            r.subagent_count = 12;
            let frame = run_at(&[r], width);
            let drawn = name_text_of(&frame, '示');
            assert_eq!(drawn, expected, "窗宽 {width}：会名应退化成 {expected:?}，实测 {drawn:?}");
        }
    }

    #[test]
    fn a_long_timer_does_not_steal_the_second_name_character() {
        // 与旧版同一取法：按**整数**宽度扫描（旧注释实测门槛落在 221～221.5 之间，取整 222）。
        let mut first_ok: Option<f32> = None;
        for w in 200..=260 {
            let mut r = row("示例方法论系统", State::Waiting, 3599 + 360_000); // H:MM 6 字符档
            r.subagent_count = 12;
            let frame = run_at(&[r], w as f32);
            let drawn = name_text_of(&frame, '示');
            if drawn.chars().count() >= 2 && drawn.starts_with("示例") {
                first_ok = Some(w as f32);
                break;
            }
        }
        let first_ok = first_ok.expect("260pt 内应当能显示两个字");
        assert!(
            first_ok >= MIN_INNER_WIDTH - 0.01,
            "最小宽度 {MIN_INNER_WIDTH} 之下不该能显示两个字（实测第一个够宽是 {first_ok}）"
        );
        assert_eq!(
            first_ok, MIN_INNER_WIDTH,
            "MIN_INNER_WIDTH 必须是长计时下第一个给得出两个字会名的宽度"
        );
    }

    #[test]
    fn a_long_name_is_ellipsized_and_the_timer_stays_inside_the_panel() {
        let r = row("这是一个非常非常长的会话标题会被截断而且还要更长更长更长更长更长更长", State::Working, 125);
        for w in [220.0_f32, 320.0, 520.0] {
            let frame = run_at(&[r.clone()], w);
            let texts = drawn_texts(&frame);
            let drawn = texts
                .iter()
                .find(|(t, _, _)| t.starts_with("这是"))
                .unwrap_or_else(|| panic!("会名没画出来"));
            assert!(drawn.0.ends_with('…'), "长名必须截断加省略号，实测 {:?}", drawn.0);
            let (_, right) = x_span(&texts, "02:05");
            assert!(right <= inner_right(w) + 0.01, "计时越出面板右界：{right} > {}", inner_right(w));
        }
    }

    #[test]
    fn widening_the_window_lets_more_of_the_name_show() {
        let r = row("这是一个非常非常长的会话标题会被截断而且还要更长更长更长更长更长更长", State::Working, 125);
        let narrow = drawn_texts(&run_at(&[r.clone()], 220.0));
        let wide = drawn_texts(&run_at(&[r], 360.0));
        let name_of = |texts: &[(String, Pos2, f32)]| {
            texts
                .iter()
                .find(|(t, _, _)| t.starts_with("这是"))
                .map(|(t, _, _)| t.chars().count())
                .expect("会名没画出来")
        };
        assert!(name_of(&wide) > name_of(&narrow), "拉宽窗口后应显示更多会名字符");
    }

    #[test]
    fn a_long_name_never_runs_into_the_right_group_even_at_the_minimum_width() {
        let cases = [
            ("计算机基础学习国内视频资源替换", State::Working, false),
            ("abcdefghijklmnopqrstuvwxyz", State::Done, true),
            ("abcdefghijklmnopqrstuvwxyz", State::Idle, true),
            ("计算机基础学习国内视频资源替换", State::Error, true),
        ];
        for (name, state, host_gone) in cases {
            for width in [MIN_INNER_WIDTH, 320.0] {
                let mut r = row(name, state, 3599);
                r.host_gone = host_gone;
                r.subagent_count = 12;
                let (label, _) = state_text(&r);
                let prefix: String = name.chars().take(3).collect();
                let texts = drawn_texts(&run_at(&[r], width));
                let drawn = texts
                    .iter()
                    .find(|(t, _, _)| t.starts_with(&prefix))
                    .unwrap_or_else(|| panic!("{name:?} 的会名没画出来"))
                    .clone();
                let (label_l, _) = x_span(&texts, label);
                let name_r = drawn.1.x + drawn.2;
                assert!(
                    name_r <= label_l + 0.01,
                    "窗宽 {width} · {state:?} · gone={host_gone}：会名右缘 {name_r} 压到 {label:?} 左缘 {label_l}"
                );
                assert!(drawn.0.ends_with('…'), "长会名必须加省略号：{:?}", drawn.0);
            }
        }
    }

    #[test]
    fn context_percentage_colours_follow_the_configured_thresholds() {
        let cfg = config::Config::default(); // warn 50 / danger 75
        for (pct, want) in [
            (0.49_f32, TEXT_COLOR),
            (0.50, state_color(State::Waiting)),
            (0.74, state_color(State::Waiting)),
            (0.75, state_color(State::Error)),
            (0.9, state_color(State::Error)),
        ] {
            let mut r = row("x", State::Working, 10);
            r.context_pct = Some(pct);
            let frame = run_at(&[r], 320.0);
            let op = frame
                .ops
                .iter()
                .find_map(|op| match op {
                    DrawOp::Text { text, color, .. } if text.starts_with("上下文") => Some((text.clone(), *color)),
                    _ => None,
                })
                .expect("必须画出上下文占比");
            assert!(op.0.contains(&format!("{:.0}%", pct * 100.0)), "文案：{}", op.0);
            assert_eq!(op.1, want, "上下文 {pct} 的颜色不对");
        }
    }

    #[test]
    fn the_context_text_covers_unknown_and_empty_list_cases() {
        let mut r = row("x", State::Working, 10);
        r.context_pct = None;
        let frame = run_at(&[r], 320.0);
        assert!(painted_texts(&frame).contains("上下文 --"), "读不到占比必须显示 --");
        let empty = run_ops(&[]);
        assert!(painted_texts(&empty).contains("没有活跃会话"));
        let before = run_frame_full(&[], 360.0, 260.0, &usage::LedgerView::default(), false, &config::Config::default(), None);
        let text = painted_texts(&before);
        assert!(!text.contains("没有活跃会话"), "首扫前不许说没有活跃会话：{text}");
        assert!(!text.contains("0 个"), "首扫前不许说 0 个：{text}");
        assert!(text.contains("● claude 会话"));
    }

    #[test]
    fn a_running_subagent_is_shown_on_the_context_line_and_none_means_no_badge() {
        let mut r = row("样例项目", State::Working, 72);
        r.subagent_count = 3;
        let frame = run_at(&[r], 320.0);
        let texts = drawn_texts(&frame);
        let text = painted_texts(&frame);
        assert!(text.contains("子代理 3"), "{text}");
        let ctx_pos = texts.iter().find(|(t, _, _)| t.starts_with("上下文")).unwrap().1;
        let sub_pos = texts.iter().find(|(t, _, _)| t.starts_with("子代理")).unwrap().1;
        assert!((sub_pos.y - ctx_pos.y).abs() < 0.5, "子代理必须与上下文同一行");
        assert!(sub_pos.x >= ctx_pos.x);

        let plain = run_ops(&[row("样例项目", State::Working, 72)]);
        assert!(!painted_texts(&plain).contains("子代理"), "没有子代理不画这一段");
        // 无子代理时不得出现折线：只有顶栏下与行尾两条水平分隔线
        assert_eq!(horizontal_rule_ys(&plain).len(), 2);
        let link_lines = plain
            .ops
            .iter()
            .filter(|op| matches!(op, DrawOp::Line { color, .. } if *color != RULE_COLOR))
            .count();
        assert_eq!(link_lines, 0, "无子代理不该画折线");
    }

    #[test]
    fn a_subagent_gets_a_right_angle_link_to_its_state_word() {
        let mut r = row("样例项目", State::Working, 72);
        r.subagent_count = 2;
        let frame = run_at(&[r], 320.0);
        let state = text_rect_of(&frame, "工作中");
        let sub = text_rect_of(&frame, "子代理 2");
        let color = state_color(State::Working);
        let links: Vec<(Pos2, Pos2)> = frame
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Line { from, to, color: c, .. } if *c == color => Some((*from, *to)),
                _ => None,
            })
            .collect();
        assert!(!links.is_empty(), "有子代理必须画折线");
        let x = state.center().x;
        let y_top = state.bottom() + 2.0;
        let y_mid = sub.center().y;
        let x_end = sub.left() - 2.0;
        let vertical = links
            .iter()
            .find(|(a, b)| (a.x - x).abs() < 0.01 && (b.x - x).abs() < 0.01)
            .unwrap_or_else(|| panic!("缺少竖段 x={x}: {links:?}"));
        assert!((vertical.0.y.min(vertical.1.y) - y_top).abs() < 0.01);
        assert!((vertical.0.y.max(vertical.1.y) - y_mid).abs() < 0.01);
        let horizontal = links
            .iter()
            .find(|(a, b)| (a.y - y_mid).abs() < 0.01 && (b.y - y_mid).abs() < 0.01)
            .unwrap_or_else(|| panic!("缺少横段 y={y_mid}: {links:?}"));
        let right_end = horizontal.0.x.max(horizontal.1.x);
        assert!((right_end - x_end).abs() < 0.01, "横段右端 {right_end} 应落在徽标左缘外 2pt（{x_end}）");
    }

    #[test]
    fn the_link_never_crosses_the_badge_text_when_both_badges_are_shown() {
        // 窄窗 + 两枚徽标并存：徽标左缘越过状态词中点时只能画竖段，且止于徽标上缘外 2pt
        let mut r = row("示例方法论系统", State::Working, 3599);
        r.subagent_count = 12;
        r.bg_task_count = 12;
        let frame = run_at(&[r], 222.0);
        let state = text_rect_of(&frame, "工作中");
        let texts = drawn_texts(&frame);
        let sub_text = texts
            .iter()
            .find(|(t, _, _)| t.starts_with("后台") || t.starts_with("子代理"))
            .expect("必须有右边徽标")
            .clone();
        let sub_rect = frame
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text { pos, text, size, family, width, .. } if *text == sub_text.0 => {
                    Some(paint::text_rect(*pos, *width, *size, *family))
                }
                _ => None,
            })
            .unwrap();
        let color = state_color(State::Working);
        let links: Vec<(Pos2, Pos2)> = frame
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Line { from, to, color: c, .. } if *c == color => Some((*from, *to)),
                _ => None,
            })
            .collect();
        let x = state.center().x;
        let y_top = state.bottom() + 2.0;
        if sub_rect.left() - 2.0 > x {
            // 常规 ∟：有横段
            assert!(links.len() >= 2);
        } else {
            // 退化：只画竖段，止于徽标上缘外 2pt；绝不出现横穿徽标的横段
            let vertical = links
                .iter()
                .find(|(a, b)| (a.x - x).abs() < 0.01 && (b.x - x).abs() < 0.01)
                .unwrap_or_else(|| panic!("缺少竖段：{links:?}"));
            let bottom = vertical.0.y.max(vertical.1.y);
            assert!((bottom - (sub_rect.top() - 2.0)).abs() < 0.01, "退化竖段应止于徽标上缘外 2pt");
            assert_eq!(links.len(), 1, "退化情形只许有一条竖段（横段会横穿字）：{links:?}");
            assert!((vertical.0.y.min(vertical.1.y) - y_top).abs() < 0.01);
        }
    }

    #[test]
    fn the_token_number_never_runs_into_the_subagent_count() {
        for width in [MIN_INNER_WIDTH, 320.0] {
            let mut r = row("x", State::Working, 72);
            r.session_id = "sess-a".into();
            r.context_pct = Some(1.0);
            r.subagent_count = 12;
            let ledger = ledger_with("sess-a", 165_000_000);
            let frame = run_frame_full(
                &[r],
                width,
                300.0,
                &ledger.view(),
                true,
                &config::Config::default(),
                None,
            );
            let ctx = text_rect_of(&frame, "上下文 100%");
            let tok = text_rect_of(&frame, "165.0M");
            let sub = text_rect_of(&frame, "子代理 12");
            assert!(tok.left() >= ctx.right() - 0.01, "token 压到上下文：{width} ctx={ctx:?} tok={tok:?}");
            assert!(tok.right() <= sub.left() + 0.01, "token 压到子代理：宽 {width} tok={tok:?} sub={sub:?}");
        }
    }

    #[test]
    fn the_running_label_never_runs_into_the_token_number() {
        let mut r = row("x", State::Working, 72);
        r.session_id = "sess-a".into();
        r.context_pct = Some(1.0);
        r.subagent_count = 1;
        r.bg_task_count = 1;
        let ledger = ledger_with("sess-a", 165_000_000);
        let narrow = run_frame_full(&[r.clone()], MIN_INNER_WIDTH, 300.0, &ledger.view(), true, &config::Config::default(), None);
        let narrow_texts = drawn_texts(&narrow);
        let tok = text_rect_of(&narrow, "165.0M");
        let label = narrow_texts
            .iter()
            .find(|(t, _, _)| t.starts_with("后台") || t.starts_with("子代理"))
            .map(|(t, _, _)| t.clone())
            .expect("必须有右段徽标");
        let label_rect = narrow
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text { pos, text, size, family, width, .. } if *text == label => Some(paint::text_rect(*pos, *width, *size, *family)),
                _ => None,
            })
            .unwrap();
        assert!(tok.right() <= label_rect.left() + 0.01, "窄窗下 token 压到运行徽标：tok={tok:?} label={label_rect:?}");
        // 窄窗放不下完整文案时退让为只留后台
        assert_eq!(label, "后台 1", "窄窗下应退让为只留后台文案");

        let wide = run_frame_full(&[r], 420.0, 300.0, &ledger.view(), true, &config::Config::default(), None);
        assert!(painted_texts(&wide).contains("子代理 1 后台 1"), "宽窗下应显示合并文案");
    }

    #[test]
    fn the_header_shows_the_whole_machines_total_and_the_row_shows_its_own() {
        let mut a = row("会话甲", State::Working, 125);
        a.session_id = "sess-a".into();
        let mut b = row("会话乙", State::Done, 125);
        b.session_id = "sess-b".into();
        let mut ledger = ledger_with("sess-a", 72_000_000);
        let extra = usage::parse_usage_line(
            &serde_json::json!({
                "type": "assistant",
                "timestamp": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "uuid": "u-gone",
                "cwd": "D:/p/proj",
                "message": {"usage": {"cache_read_input_tokens": 93_000_000u64}}
            })
            .to_string(),
        )
        .unwrap();
        assert!(ledger.add("sess-gone", &extra));
        let frame = run_frame_full(
            &[a, b],
            320.0,
            400.0,
            &ledger.view(),
            true,
            &config::Config::default(),
            None,
        );
        let texts: Vec<String> = drawn_texts(&frame).into_iter().map(|(t, _, _)| t).collect();
        assert!(texts.iter().any(|t| t == "● claude 会话 · 2 个 · 全部 165.0M"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "72.0M"));
        assert!(texts.iter().any(|t| t == "0"));
    }

    #[test]
    fn a_non_claude_row_does_not_print_an_unknown_token_count_as_zero() {
        for src in [view::Source::Dsh, view::Source::Hermes] {
            let mut r = row("外部会话", State::Working, 10);
            r.session_id = "external-1".into();
            r.source = src;
            let frame = run_at(&[r], 320.0);
            let texts: Vec<String> = drawn_texts(&frame).into_iter().map(|(t, _, _)| t.clone()).collect();
            assert!(
                !texts.iter().any(|t| t == "0"),
                "{src:?} 行不该把不知道的 token 画成 0：{texts:?}"
            );
            assert!(!painted_texts(&frame).contains("全部 "), "没有 Claude 行时不显示全机总量");
        }
        // Claude 行的 0 是真值，照旧画
        let frame = run_at(&[row("claude 会话", State::Done, 10)], 320.0);
        assert!(drawn_texts(&frame).iter().any(|(t, _, _)| t == "0"));
    }

    #[test]
    fn sources_draw_section_bands_and_count_only_present_sources() {
        let mut c = row("Claude 会话", State::Working, 10);
        c.session_id = "c1".into();
        let mut d = row("dsh 会话", State::Working, 20);
        d.session_id = "session-1".into();
        d.source = view::Source::Dsh;

        let two = run_ops_sized(
            &[c.clone(), d.clone()],
            320.0,
            420.0,
            &config::Config::default(),
        );
        let texts: Vec<String> = drawn_texts(&two).into_iter().map(|(t, _, _)| t).collect();
        assert!(texts.iter().any(|t| t == "● 会话 · 2 个（claude 1 · dsh 1）"), "{texts:?}");
        assert_eq!(band_rects(&two), 2, "claude 与 dsh 各一块实心灰底");
        assert_eq!(texts.iter().filter(|t| *t == "claude").count(), 2, "分区条假粗体重绘两遍");
        assert_eq!(texts.iter().filter(|t| *t == "dsh").count(), 2);

        let only_c = run_ops_sized(&[c.clone()], 320.0, 300.0, &config::Config::default());
        let tc = painted_texts(&only_c);
        assert!(tc.contains("● claude 会话 · 1 个"));
        assert_eq!(band_rects(&only_c), 0, "只有 claude 时一块灰底都没有");
        let labels: Vec<String> = drawn_texts(&only_c).into_iter().map(|(t, _, _)| t).collect();
        assert!(!labels.iter().any(|t| t == "claude" || t == "dsh"));

        let only_d = run_ops_sized(&[d.clone()], 320.0, 300.0, &config::Config::default());
        assert!(painted_texts(&only_d).contains("● 会话 · 1 个（dsh 1）"));
        assert_eq!(band_rects(&only_d), 0);

        let mut h = row("Hermes 会话", State::Done, 30);
        h.session_id = "local-1".into();
        h.source = view::Source::Hermes;
        let three = run_ops_sized(&[h, c, d], 320.0, 520.0, &config::Config::default());
        let texts: Vec<String> = drawn_texts(&three).into_iter().map(|(t, _, _)| t).collect();
        for label in ["claude", "dsh", "hermes"] {
            assert!(texts.iter().any(|t| t == label), "缺少 {label} 分区条");
        }
        assert_eq!(band_rects(&three), 3);
        assert!(texts.iter().position(|t| t == "hermes") < texts.iter().position(|t| t == "claude"));
        assert!(texts.iter().any(|t| t == "● 会话 · 3 个（hermes 1 · claude 1 · dsh 1）"), "{texts:?}");
    }

    #[test]
    fn a_gone_host_shows_exited_and_not_the_stale_state_word() {
        let mut r = row("样例项目", State::Working, 10);
        r.host_gone = true;
        let frame = run_at(&[r], 320.0);
        let text = painted_texts(&frame);
        assert!(text.contains(EXITED_LABEL), "宿主退出必须显示已退出：{text}");
        assert!(!text.contains("工作中"), "不许再画过期状态词：{text}");
        let op = frame
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text { text, color, .. } if text == EXITED_LABEL => Some(*color),
                _ => None,
            })
            .unwrap();
        assert_eq!(op, EXITED_COLOR);
    }

    #[test]
    fn a_renaming_row_shows_the_edit_buffer_instead_of_the_name() {
        let mut r = row("原名", State::Working, 10);
        r.session_id = "s1".into();
        let renaming = RenameState {
            session_id: "s1".into(),
            buffer: "新名字".into(),
            focus_requested: true,
        };
        let frame = run_frame_full(
            &[r],
            360.0,
            300.0,
            &usage::LedgerView::default(),
            true,
            &config::Config::default(),
            Some(&renaming),
        );
        let texts: Vec<String> = drawn_texts(&frame).into_iter().map(|(t, _, _)| t).collect();
        assert!(texts.iter().any(|t| t == "新名字"), "编辑缓冲必须画出来：{texts:?}");
        assert!(!texts.iter().any(|t| t == "原名"), "编辑中不再画原名");
        assert!(frame.fit.rename_action.is_none());
    }

    #[test]
    fn font_families_follow_the_old_stack_rules() {
        let mut r = row("v3 报告 2026", State::Working, 125);
        r.subagent_count = 2;
        let frame = run_at(&[r], 320.0);
        let family_of = |needle: &str| {
            frame
                .ops
                .iter()
                .find_map(|op| match op {
                    DrawOp::Text { text, family, .. } if text == needle => Some(*family),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("没画出 {needle:?}"))
        };
        // 顶栏、会名不走数码字体（Text 族）
        assert_eq!(family_of("● claude 会话 · 1 个"), Family::Text);
        assert_eq!(family_of("v3 报告 2026"), Family::Text);
        // 计时、状态词、上下文、子代理走比例族（数字由数码子集提供）
        assert_eq!(family_of("02:05"), Family::Proportional);
        assert_eq!(family_of("工作中"), Family::Proportional);
        assert_eq!(family_of("上下文 36%"), Family::Proportional);
        assert_eq!(family_of("子代理 2"), Family::Proportional);

        // 宽度对照：同一字号下比例族的数字是数码宽度，会名族不是
        let te = test_engine();
        let prop0 = te.measure("0", 15.0, Family::Proportional);
        let text0 = te.measure("0", 15.0, Family::Text);
        assert!(prop0 > 0.0);
        assert!((prop0 - text0).abs() > 1.0, "会名族的 0 不该等于数码宽度：{prop0} vs {text0}");
    }

    #[test]
    fn bar_colours_identify_sessions_and_separator_uses_our_constant() {
        let mut a = row("甲", State::Done, 10);
        a.session_id = "sess-a".into();
        let mut b = row("乙", State::Working, 20);
        b.session_id = "sess-b".into();
        let rows = vec![a, b];
        let frame = run_at(&rows, 320.0);
        let bars: Vec<(f32, Color32)> = frame
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Rect { rect, color, .. }
                    if (rect.width() - BAR_WIDTH).abs() < 0.01
                        && (rect.height() - BAR_HEIGHT).abs() < 0.01 =>
                {
                    Some((rect.center().y, *color))
                }
                _ => None,
            })
            .collect();
        let expect = colors_for_display(&rows, &assign_colors(&rows), 2);
        assert_eq!(bars.len(), 2, "两条会话两根色块");
        assert_eq!(bars[0].1, expect[0]);
        assert_eq!(bars[1].1, expect[1]);
        assert_ne!(bars[0].1, bars[1].1, "两条可见会话必须不同色");

        let rules: Vec<&DrawOp> = frame
            .ops
            .iter()
            .filter(|op| matches!(op, DrawOp::Line { color, .. } if *color == RULE_COLOR))
            .collect();
        assert!(!rules.is_empty(), "必须有分隔线");
        for op in rules {
            assert!(matches!(op, DrawOp::Line { color, .. } if *color == RULE_COLOR));
        }
    }


    #[test]
    fn rendering_ops_reaches_the_dib_with_ink_and_rounded_corners() {
        let te = test_engine();
        let frame = layout_panel(
            &te,
            &[row("样例项目", State::Working, 72)],
            &usage::LedgerView::default(),
            true,
            &config::Config::default(),
            None,
            Vec2::new(DEFAULT_INNER_W, DEFAULT_INNER_H),
        );
        let mut surf = native::Surface::new(DEFAULT_INNER_W as usize, DEFAULT_INNER_H as usize).unwrap();
        surf.clear_opaque(PANEL_FILL);
        paint::render_ops(&mut surf, &frame.ops, &te, 1.0);
        surf.apply_rounding(PANEL_ROUNDING);
        let px = surf.pixels_mut();
        assert_eq!(px[0], 0, "圆角外应全透明（预乘 alpha=0）");
        assert_eq!(px[100 * DEFAULT_INNER_W as usize + 160], 0xFFFF_FFFF, "面板内部空白处应为不透明白");
        let ink = px.iter().filter(|&&p| (p >> 24) == 255 && (p & 0x00FF_FFFF) != 0x00FF_FFFF).count();
        assert!(ink > 200, "GDI 必须真的把文字和线画进 DIB（非白不透明像素只有 {ink} 个）");
    }

    // ---- ticket 03：真实快照数据接线判据 ---------------------------------------

    /// 墨迹列（非白像素）找出一段文字实际画到哪 —— 用来验证 GDI 绘制步进与排版量宽一致。
    fn ink_columns(surf: &mut native::Surface, x0: usize, x1: usize, y0: usize, y1: usize) -> Vec<usize> {
        let w = surf.width();
        let h = surf.height();
        let px = surf.pixels_mut();
        let mut cols = Vec::new();
        for x in x0..x1.min(w) {
            let mut ink = false;
            for y in y0..y1.min(h) {
                let p = px[y * w + x];
                if (p & 0x00FF_FFFF) != 0x00FF_FFFF {
                    ink = true;
                    break;
                }
            }
            if ink {
                cols.push(x);
            }
        }
        cols
    }

    #[test]
    fn context_and_token_keep_the_ruled_ink_gap_in_the_rendered_dib() {
        // ticket 02 遗留缺陷的回归：`上下文 9%` 与今日 token `0` 之间在旧版里墨迹间隙
        // 是 10px（`%` 墨迹右缘 63、`0` 墨迹左缘 73）；改正前 GDI 绘制步进量错了字体，
        // `%` 被推右 5px、间隙只剩 4px。这里按真实渲染出的像素断言。
        let mut r = row("x", State::Working, 10);
        r.session_id = "s-gap".into();
        r.context_pct = Some(0.09);
        let frame = run_ops(&[r]);
        let te = test_engine();
        let ctx = frame
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text { pos, text, width, .. } if text == "上下文 9%" => Some((*pos, *width)),
                _ => None,
            })
            .expect("必须画出上下文");
        let tok = frame
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text { pos, text, width, .. } if text == "0" => Some((*pos, *width)),
                _ => None,
            })
            .expect("Claude 行的 0 必须照画");
        assert!(
            (tok.0.x - (ctx.0.x + ctx.1 + ITEM_SPACING_X)).abs() < 0.01,
            "token 必须按 排版宽 + ITEM_SPACING_X 排：ctx={:?} tok={:?}",
            ctx,
            tok
        );

        let mut surf = native::Surface::new(DEFAULT_INNER_W as usize, DEFAULT_INNER_H as usize).unwrap();
        surf.clear_opaque(PANEL_FILL);
        paint::render_ops(&mut surf, &frame.ops, &te, 1.0);
        let y0 = ctx.0.y.floor() as usize;
        let y1 = (ctx.0.y + 12.0).ceil() as usize;
        let cols = ink_columns(&mut surf, 0, DEFAULT_INNER_W as usize, y0, y1);
        let ctx_box_right = (ctx.0.x + ctx.1).ceil() as usize + 1;
        let tok_box_left = tok.0.x.floor() as usize;
        let left_ink_right = *cols
            .iter()
            .filter(|&&x| x < tok_box_left)
            .max()
            .expect("上下文必须有墨迹");
        let right_ink_left = *cols
            .iter()
            .filter(|&&x| x >= tok_box_left)
            .min()
            .expect("token 必须有墨迹");
        assert!(
            left_ink_right < ctx_box_right,
            "上下文墨迹右缘 {left_ink_right} 超出了排版框右缘 {ctx_box_right}（步进量错了字体）"
        );
        let gap = right_ink_left - left_ink_right - 1;
        assert!(
            (7..=12).contains(&gap),
            "上下文与 token 的墨迹间隙应为旧版的 ~10px，实测 {gap}px（左簇右缘 {left_ink_right}、右簇左缘 {right_ink_left}）"
        );
    }

    #[test]
    fn name_priority_is_hud_then_registry_then_default_and_reloads_from_disk() {
        let reg_dir = tempdir("names-priority-reg");
        let names_dir = tempdir("names-priority-hud");
        let mut template = row("默认名", State::Working, 10);
        template.session_id = "s-np".into();
        // 每帧生产里 rows 都是快照里的新克隆（默认名未被上一帧的覆盖写脏），测试照此办理。
        let mut rows = vec![template.clone()];

        let write_reg = |name: &str| {
            fs::write(
                reg_dir.join("1.json"),
                format!(
                    r#"{{"pid":1,"sessionId":"s-np","name":"{name}","nameSource":"user","nameSince":1,"updatedAt":1}}"#
                ),
            )
            .unwrap();
        };

        // ① 只有注册表：用运行中会话的名字
        write_reg("注册表名");
        let reg = crate::registry::load_from(&reg_dir);
        rows = vec![template.clone()];
        resolve_row_names(&mut rows, &reg, &names_dir);
        assert_eq!(rows[0].name, "注册表名");

        // ② 写入 names.json：重新解析后 HUD 覆盖表赢
        fs::write(names_dir.join("names.json"), r#"{"s-np":"HUD 名"}"#).unwrap();
        rows = vec![template.clone()];
        resolve_row_names(&mut rows, &reg, &names_dir);
        assert_eq!(rows[0].name, "HUD 名");

        // ③ 注册表再改名：HUD 覆盖表仍然赢
        write_reg("又改了一次");
        let reg = crate::registry::load_from(&reg_dir);
        rows = vec![template.clone()];
        resolve_row_names(&mut rows, &reg, &names_dir);
        assert_eq!(rows[0].name, "HUD 名");

        // ④ 删掉 HUD 覆盖：回落到注册表最新名字（改文件后无需重启）
        fs::remove_file(names_dir.join("names.json")).unwrap();
        rows = vec![template.clone()];
        resolve_row_names(&mut rows, &reg, &names_dir);
        assert_eq!(rows[0].name, "又改了一次");

        // ⑤ 注册表也没了：回落到默认名
        fs::remove_file(reg_dir.join("1.json")).unwrap();
        let reg = crate::registry::load_from(&reg_dir);
        rows = vec![template.clone()];
        resolve_row_names(&mut rows, &reg, &names_dir);
        assert_eq!(rows[0].name, "默认名");
    }

    #[test]
    fn a_section_boundary_band_is_skipped_when_the_next_row_does_not_fit() {
        let mut c = row("Claude 会话", State::Working, 10);
        c.session_id = "c1".into();
        let mut d = row("dsh 会话", State::Working, 20);
        d.session_id = "d1".into();
        d.source = view::Source::Dsh;
        // 高度只放得下第一条会话（首条分区条 32 + 会话行 48 之后放不下第二行）
        let frame = run_ops_sized(&[c, d], 320.0, 180.0, &config::Config::default());
        let texts: Vec<String> = drawn_texts(&frame).into_iter().map(|(t, _, _)| t).collect();
        assert!(texts.iter().any(|t| t == "Claude 会话"));
        assert!(!texts.iter().any(|t| t == "dsh 会话"), "第二条装不下，整条不画：{texts:?}");
        assert_eq!(band_rects(&frame), 1, "只画首个来源的顶部分区条；边界条不能画在看不见的下一条前面");
        assert!(!texts.iter().any(|t| t == "dsh"), "边界条标签不应出现：{texts:?}");
    }

    #[test]
    fn before_the_first_scan_never_claims_counts_or_totals() {
        let ledger = ledger_with("sess-a", 72_000_000);
        let frame = run_frame_full(
            &[],
            320.0,
            260.0,
            &ledger.view(),
            false,
            &config::Config::default(),
            None,
        );
        let text = painted_texts(&frame);
        assert!(text.contains("● claude 会话"), "{text}");
        assert!(!text.contains("0 个"), "{text}");
        assert!(!text.contains("没有活跃会话"), "{text}");
        assert!(!text.contains("全部 "), "首扫前不写全机总量：{text}");

        // 多来源但首扫未完成：只写「● 会话」，不写计数也不写分项
        let mut d = row("dsh 会话", State::Working, 20);
        d.session_id = "d1".into();
        d.source = view::Source::Dsh;
        let frame = run_frame_full(
            &[d],
            320.0,
            260.0,
            &ledger.view(),
            false,
            &config::Config::default(),
            None,
        );
        let text = painted_texts(&frame);
        assert!(text.contains("● 会话"), "{text}");
        assert!(!text.contains("个"), "首扫前不写数量：{text}");
        assert!(!text.contains("全部 "), "{text}");
    }

    #[test]
    fn a_long_multi_source_header_wraps_to_the_content_width_instead_of_clipping() {
        let mut h = row("Hermes 会话", State::Done, 10);
        h.session_id = "h1".into();
        h.source = view::Source::Hermes;
        let mut c = row("Claude 会话", State::Working, 20);
        c.session_id = "c1".into();
        let mut d = row("dsh 会话", State::Working, 30);
        d.session_id = "d1".into();
        d.source = view::Source::Dsh;
        let ledger = ledger_with("c1", 72_000_000);
        let extra = usage::parse_usage_line(
            &serde_json::json!({
                "type": "assistant",
                "timestamp": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "uuid": "u-extra-total",
                "cwd": "D:/p/proj",
                "message": {"usage": {"cache_read_input_tokens": 2_700_000u64}}
            })
            .to_string(),
        )
        .unwrap();
        let mut ledger = ledger;
        assert!(ledger.add("other", &extra));
        let frame = run_frame_full(
            &[h, c, d],
            DEFAULT_INNER_W,
            DEFAULT_INNER_H,
            &ledger.view(),
            true,
            &config::Config::default(),
            None,
        );
        let first_rule = horizontal_rule_ys(&frame)[0];
        let te = test_engine();
        let (header_pos, header_text_drawn, header_w, header_wrap) = frame
            .ops
            .iter()
            .find_map(|op| match op {
                DrawOp::Text { pos, text, width, wrap, .. } if text.starts_with('●') => {
                    Some((*pos, text.clone(), *width, *wrap))
                }
                _ => None,
            })
            .expect("顶栏必须画出");
        assert!(header_text_drawn.contains("● 会话 · 3 个（hermes 1 · claude 1 · dsh 1）"));
        assert!(header_text_drawn.contains("全部 74.7M"), "总量不能被裁掉");
        assert_eq!(header_wrap, Some(DEFAULT_INNER_W - 2.0 * INNER_MARGIN as f32));
        assert!(
            header_w <= DEFAULT_INNER_W - 2.0 * INNER_MARGIN as f32 + 0.01,
            "顶栏折行后的最宽行 {header_w} 超出内容宽"
        );
        let size = te.wrapped_size(&header_text_drawn, HEADER_SIZE, Family::Text, header_wrap.unwrap());
        assert!(
            size.y >= 2.0 * te.height(HEADER_SIZE, Family::Text),
            "320pt 窄窗下多来源+总量顶栏必须折行（折行后高 {}）",
            size.y
        );
        assert_eq!(first_rule, header_pos.y + size.y, "分隔线紧跟折行后的顶栏 galley");
    }

    // ---- ticket 04：窗口行为（拖动阈值 / 自动贴合 / 启动夹取 / DPI）----------

    fn auto_fit_fixture() -> PanelFit {
        PanelFit {
            header_h: 33.0,
            row_h: 48.0,
            row_advance: 94.0,
            empty_h: 16.0,
            available_h: 364.0,
            double_clicked: None,
            rename_action: None,
        }
    }

    fn desk_2560() -> Rect {
        Rect::from_min_max(Pos2::ZERO, Pos2::new(2560.0, 1440.0))
    }

    #[test]
    fn drag_starts_only_after_moving_past_the_threshold() {
        let press = pos2(160.0, 180.0);
        assert!(!drag_threshold_reached(press, vec2(162.9, 180.0)), "2.9pt 还只是点击");
        assert!(
            !drag_threshold_reached(press, vec2(162.0, 182.0)),
            "斜向 2.83pt 也没到阈值"
        );
        assert!(drag_threshold_reached(press, vec2(163.1, 180.0)), "超过 3pt 才算拖动");
        assert!(drag_threshold_reached(press, vec2(160.0, 184.0)));
    }

    #[test]
    fn auto_fit_waits_for_the_first_scan_and_never_fights_the_user() {
        let fit = auto_fit_fixture();
        let monitor = desk_2560();
        let panel = Rect::from_min_size(pos2(100.0, 100.0), vec2(320.0, 380.0));
        let mut st = AutoFitState::default();
        st.on_scale_change(1.0);

        assert!(
            st.plan(1, false, false, &fit, panel, Some(monitor)).is_none(),
            "首轮扫描还没落地时不许照 0 行缩窗"
        );
        let (size, _) = st
            .plan(1, true, false, &fit, panel, Some(monitor))
            .expect("首扫落地后必须补上这次贴合");
        // 一条会话：content_h(1) = 33 + 48 = 81 ⇒ 380 + (81 − 364) + 8 = 105。
        // 不再套 MIN_INNER_HEIGHT(160)：那会让一条会话底下空出 55pt（2026-12-31 修）。
        assert_eq!(size, vec2(320.0, 105.0));

        let panel2 = Rect::from_min_size(panel.min, size);
        let fit2 = PanelFit {
            available_h: 105.0 - 16.0,
            ..fit.clone()
        };
        assert!(
            st.plan(1, true, false, &fit2, panel2, Some(monitor)).is_none(),
            "条数没变时不许再改尺寸（手动拉出来的高度不被拽回）"
        );

        let mut st2 = AutoFitState {
            last_ppp: Some(1.0),
            ..Default::default()
        };
        assert!(
            st2.plan(1, true, true, &fit, panel, Some(monitor)).is_none(),
            "用户正在拖动/缩放，面板归他管"
        );
    }

    #[test]
    fn a_manual_shrink_that_hides_the_last_session_is_grown_back() {
        // 三条会话的贴合目标是 293；用户手拖到 286（矮 7pt，底部余量被吃光，再矮 1pt 以上
        // 第三条就直接不画了）。旧闸门只看条数/目标 ⇒ 窗口一直停在 286（日志里 12-29
        // 18:00 手拖之后停了一整夜），直到条数变化才被顺手修好。
        let fit = auto_fit_fixture();
        let monitor = desk_2560();
        let panel = Rect::from_min_size(pos2(100.0, 100.0), vec2(320.0, 380.0));
        let mut st = AutoFitState::default();
        st.on_scale_change(1.0);
        let (size, _) = st.plan(3, true, false, &fit, panel, Some(monitor)).expect("先贴到 293");
        assert!((size.y - 293.0).abs() < 0.01);

        // 用户把窗口拖到 286（比目标 293 矮 7pt；内容底线是 285，286 已经贴着底）。
        // 条数没变、目标也没变。
        let cut = Rect::from_min_size(panel.min, vec2(320.0, 286.0));
        let cut_fit = PanelFit {
            available_h: 286.0 - 16.0,
            ..fit.clone()
        };
        let (size, _) = st
            .plan(3, true, false, &cut_fit, cut, Some(monitor))
            .expect("装不下全部会话时必须长回去");
        assert!((size.y - 293.0).abs() < 0.01, "应长回 293，实测 {}", size.y);

        // 反向对照：往高里拖（留些空白）照旧不拽回。
        let tall = Rect::from_min_size(panel.min, vec2(320.0, 400.0));
        let tall_fit = PanelFit {
            available_h: 400.0 - 16.0,
            ..fit.clone()
        };
        assert!(
            st.plan(3, true, false, &tall_fit, tall, Some(monitor)).is_none(),
            "用户手动拉高的高度不许被拽回"
        );
    }

    #[test]
    fn a_layout_height_change_refits_even_though_the_row_count_is_unchanged() {
        let fit = auto_fit_fixture();
        let monitor = desk_2560();
        let panel = Rect::from_min_size(pos2(100.0, 100.0), vec2(320.0, 380.0));
        let mut st = AutoFitState::default();
        st.on_scale_change(1.0);
        let (size, _) = st
            .plan(4, true, false, &fit, panel, Some(monitor))
            .expect("第一帧要贴");
        // content_h(4) = 33 + 3×94 + 48 = 363；目标 = 380 + (363 − 364) + 8 = 387。
        assert!((size.y - 387.0).abs() < 0.01);

        let after_panel = Rect::from_min_size(panel.min, size);
        let after = PanelFit {
            available_h: 371.0,
            ..fit.clone()
        };
        assert!(
            st.plan(4, true, false, &after, after_panel, Some(monitor)).is_none(),
            "版面没变时不动"
        );
        let taller = PanelFit {
            header_h: 50.0,
            ..after.clone()
        };
        let (size, _) = st
            .plan(4, true, false, &taller, after_panel, Some(monitor))
            .expect("顶栏换行后必须重贴，否则最后一条会被整个跳过");
        assert!((size.y - 404.0).abs() < 0.01);
    }

    #[test]
    fn auto_fit_grows_even_by_a_single_point_but_tolerates_small_excess() {
        let fit = auto_fit_fixture();
        let monitor = desk_2560();
        let tight = PanelFit {
            available_h: 364.0,
            row_h: 50.5,
            ..fit.clone()
        };
        let at_386 = PanelFit {
            available_h: 372.0,
            ..tight.clone()
        };
        let inner = Rect::from_min_size(pos2(100.0, 100.0), vec2(320.0, 388.0));
        let (size, _) = plan_auto_fit(4, &at_386, inner, Some(inner), Some(monitor))
            .expect("差 1.5pt 也是装不下：必须长高");
        assert!((size.y - 389.5).abs() < 0.01);

        let at_391 = PanelFit {
            available_h: 375.0,
            ..tight.clone()
        };
        let inner = Rect::from_min_size(pos2(100.0, 100.0), vec2(320.0, 391.0));
        assert!(
            plan_auto_fit(4, &at_391, inner, Some(inner), Some(monitor)).is_none(),
            "只多 1.5pt 的空白不值得改窗口"
        );
    }

    #[test]
    fn a_scale_change_forces_exactly_one_refit() {
        let mut st = AutoFitState {
            rows: Some(4),
            need: Some(387.0),
            last_ppp: Some(1.0),
        };
        st.on_scale_change(2.0);
        assert_eq!(st.rows, None, "缩放变了 ⇒ 下一帧必须重新贴合高度");
        assert_eq!(st.need, None);
        assert_eq!(st.last_ppp, Some(2.0));

        st.rows = Some(4);
        st.on_scale_change(2.0);
        assert_eq!(st.rows, Some(4), "同一个缩放不许每帧重贴");
    }

    #[test]
    fn startup_position_is_clamped_into_the_visible_desktop() {
        let monitor = desk_2560();
        let monitor_at = |_p: Pos2| Some(monitor);
        let size = vec2(DEFAULT_INNER_W, DEFAULT_INNER_H);
        assert_eq!(
            clamp_startup_panel(pos2(-484.0, 603.0), size, &monitor_at),
            pos2(0.0, 603.0),
            "历史事故坐标 [-484, 603] 必须夹回左界"
        );
        assert_eq!(
            clamp_startup_panel(pos2(100.0, 100.0), size, &monitor_at),
            pos2(100.0, 100.0),
            "屏内位置一个像素都不动"
        );
        assert_eq!(
            clamp_startup_panel(pos2(3000.0, -50.0), size, &monitor_at),
            pos2(2560.0 - DEFAULT_INNER_W, 0.0)
        );
    }

    #[test]
    fn panel_geometry_roundtrips_through_physical_pixels_at_fractional_scales() {
        let pos = pos2(100.0, 100.0);
        let size = vec2(DEFAULT_INNER_W, DEFAULT_INNER_H);
        let (x, y, Some((w, h))) = window::to_pixels(pos, Some(size), 1.5).unwrap() else {
            panic!("150% 下几何换算失败");
        };
        assert_eq!((x, y, w, h), (150, 150, 480, 618));
        assert!((w as f32 / 1.5 - size.x).abs() < 0.01);
        assert!((h as f32 / 1.5 - size.y).abs() < 0.01);
    }

    #[test]
    fn auto_fit_metrics_come_from_the_real_layout() {
        let make_rows = |n: usize| -> Vec<view::Row> {
            (0..n)
                .map(|i| {
                    let mut r = row(&format!("会话{i}"), State::Done, 10);
                    r.session_id = format!("s{i}");
                    r
                })
                .collect()
        };
        let rows = make_rows(4);
        let frame = run_ops_sized(
            &rows,
            DEFAULT_INNER_W,
            DEFAULT_INNER_H,
            &config::Config::default(),
        );
        assert!((frame.fit.header_h - 33.0).abs() < 0.01, "实测 header_h={}", frame.fit.header_h);
        assert!((frame.fit.row_h - 48.0).abs() < 0.01, "实测 row_h={}", frame.fit.row_h);
        assert!((frame.fit.row_advance - 94.0).abs() < 0.01);
        let monitor = desk_2560();
        let panel = Rect::from_min_size(pos2(100.0, 100.0), vec2(DEFAULT_INNER_W, DEFAULT_INNER_H));
        assert!(
            (auto_fit_target(4, &frame.fit, panel, Some(monitor)) - 387.0).abs() < 0.01,
            "四条会话目标高度应为 387（与旧版实测一致）"
        );
        let mut st = AutoFitState::default();
        st.on_scale_change(1.0);
        let (size, _) = st
            .plan(4, true, false, &frame.fit, panel, Some(monitor))
            .expect("四条应贴到 387");
        assert!((size.y - 387.0).abs() < 0.01);

        let one = run_ops_sized(
            &rows[..1],
            DEFAULT_INNER_W,
            DEFAULT_INNER_H,
            &config::Config::default(),
        );
        // 一条会话：content_h(1) = 33 + 48 = 81 ⇒ 上下边距 16 + 81 + 底部余量 8 = 105。
        // 关键是**没有**被 MIN_INNER_HEIGHT(160) 顶上去 —— 那会让一条会话底下空出 55pt
        // （用户 2026-12-31 报的「只显示一个，然后留出下方一段空白」）。
        let one_target = auto_fit_target(1, &one.fit, panel, Some(monitor));
        assert!(
            (one_target - 105.0).abs() < 0.01,
            "一条会话的目标高度应为 105，实测 {one_target}"
        );
        let tail_blank = one_target - (one.fit.content_h(1) + 2.0 * INNER_MARGIN as f32);
        assert!(
            tail_blank <= AUTO_FIT_BOTTOM_PAD + 0.01,
            "一条会话底下只该留 AUTO_FIT_BOTTOM_PAD ({AUTO_FIT_BOTTOM_PAD})，实测留 {tail_blank}"
        );

        let rows5 = make_rows(5);
        let five = run_ops_sized(
            &rows5,
            DEFAULT_INNER_W,
            DEFAULT_INNER_H,
            &config::Config::default(),
        );
        assert!(
            (auto_fit_target(5, &five.fit, panel, Some(monitor)) - 481.0).abs() < 0.01,
            "五条会话长到 481，最后一条完整可见"
        );
    }

    #[test]
    fn dpi_suggested_rect_is_converted_to_logical_points() {
        // 150% 下系统建议物理矩形 150,150 → 630x768 ⇒ 逻辑点 100,100 320x412。
        let panel = suggested_rect_to_panel((150, 150, 630, 768), 1.5).expect("合法建议矩形");
        assert!((panel.min.x - 100.0).abs() < 0.01 && (panel.min.y - 100.0).abs() < 0.01);
        assert!((panel.width() - 320.0).abs() < 0.01 && (panel.height() - 412.0).abs() < 0.01);
        assert!(suggested_rect_to_panel((10, 10, 10, 100), 1.5).is_none(), "零宽矩形不算");
        assert!(suggested_rect_to_panel((0, 0, 100, 100), 0.0).is_none(), "非法 ppp 不算");
    }

    // ---- ticket 05：点击序列 / 改名编辑框 / names 落盘 -------------------------

    #[test]
    fn click_sequence_classifies_single_double_and_triple_on_the_same_row() {
        let w = 0.5;
        let (st, out) = classify_click(&ClickState::default(), Some("s1"), 10.0, w);
        assert_eq!(out, Some(ClickOutcome::Single { id: "s1".into() }));
        assert_eq!((st.count, st.at), (1, 10.0));

        let (st, out) = classify_click(&st, Some("s1"), 10.3, w);
        assert_eq!(out, Some(ClickOutcome::Double { id: "s1".into() }));
        assert_eq!((st.count, st.at), (2, 10.3), "窗口内第二次 → 双击");

        let (st, out) = classify_click(&st, Some("s1"), 10.6, w);
        assert_eq!(out, Some(ClickOutcome::Triple { id: "s1".into() }));
        assert_eq!(st.count, 3, "窗口内第三次 → 三击");

        // 换一行 ⇒ 重新从单击开始
        let (st2, out) = classify_click(&st, Some("s2"), 10.7, w);
        assert_eq!(out, Some(ClickOutcome::Single { id: "s2".into() }));
        assert_eq!(st2.count, 1);

        // 超过双击窗口 ⇒ 也重新从单击开始
        let (st3, out) = classify_click(&st2, Some("s2"), 11.3, w);
        assert_eq!(out, Some(ClickOutcome::Single { id: "s2".into() }));
        assert_eq!(st3.count, 1);

        // 没命中行 ⇒ 状态清空、无结局
        let (st4, out) = classify_click(&st3, None, 11.4, w);
        assert!(out.is_none());
        assert_eq!(st4, ClickState::default());
    }

    #[test]
    fn double_click_window_comes_from_the_system_setting_with_a_sane_fallback() {
        assert!((double_click_window_secs(Some(500)) - 0.5).abs() < 1e-9);
        assert!((double_click_window_secs(Some(100)) - 0.2).abs() < 1e-9, "下限 0.2s");
        assert!((double_click_window_secs(Some(9000)) - 1.0).abs() < 1e-9, "上限 1.0s");
        assert!((double_click_window_secs(None) - 0.5).abs() < 1e-9, "取不到退回系统默认 500ms");
    }

    #[test]
    fn row_hit_name_rect_sits_in_the_name_slot_with_minimum_sixty_points() {
        let mut r = row("示例会话", State::Working, 10);
        r.session_id = "s1".into();
        let cfg = config::Config::default();
        let frame = run_ops_sized(&[r.clone()], DEFAULT_INNER_W, DEFAULT_INNER_H, &cfg);
        let hit = frame.rows.first().expect("必须有一行命中");
        let te = test_engine();
        let expect_budget = name_budget(&te, &r, DEFAULT_INNER_W - 2.0 * INNER_MARGIN as f32)
            .max(60.0);
        assert!((hit.name_rect.min.x - (INNER_MARGIN as f32 + BAR_WIDTH + ITEM_SPACING_X)).abs() < 0.01,
            "会名槽位从色块+间隙之后开始：{:?}", hit.name_rect);
        assert!((hit.name_rect.width() - expect_budget).abs() < 0.01,
            "改名框宽度 = name_budget（至少 60）：{} vs {}", hit.name_rect.width(), expect_budget);
        assert!(
            (hit.name_rect.height() - te.height(NAME_SIZE, Family::Text)).abs() < 0.01
                || hit.name_rect.height() >= te.height(NAME_SIZE, Family::Text) - 0.01,
            "高度贴合会名行"
        );
        assert_eq!(hit.display_name, "示例会话", "预填的是当前显示名（全名）");
        assert!(hit.rect.contains(Pos2::new(hit.name_rect.center().x, hit.name_rect.center().y)),
            "会名槽位必须落在整行命中区里");
    }

    #[test]
    fn edge_band_presses_are_resize_not_row_clicks() {
        // 边缘 8pt 带内按下 → kind=Resize（不进点击分类）；行内中部 → Move。
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(DEFAULT_INNER_W, DEFAULT_INNER_H));
        assert!(resize_direction_at(rect, pos2(3.0, 100.0)).is_some());
        assert!(resize_direction_at(rect, pos2(DEFAULT_INNER_W - 2.0, 100.0)).is_some());
        assert!(resize_direction_at(rect, pos2(160.0, 3.0)).is_some());
        assert!(resize_direction_at(rect, pos2(160.0, 100.0)).is_none());
        // 行命中区不含 8pt 内边距那一圈：边缘按下即便没拖动也点不到行。
        let mut r = row("示例", State::Working, 10);
        r.session_id = "s1".into();
        let frame = run_ops_sized(&[r], DEFAULT_INNER_W, DEFAULT_INNER_H, &config::Config::default());
        let hit = frame.rows.first().unwrap();
        assert!(!hit.rect.contains(pos2(2.0, hit.rect.center().y)));
        assert!(!hit.rect.contains(pos2(DEFAULT_INNER_W - 2.0, hit.rect.center().y)));
    }

    #[test]
    fn edit_rect_px_converts_panel_origin_and_ppp() {
        let hit = RowHit {
            session_id: "s1".into(),
            rect: Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 90.0)),
            name_rect: Rect::from_min_size(Pos2::new(24.0, 10.0), Vec2::new(100.0, 22.0)),
            display_name: "原名".into(),
        };
        let panel = Rect::from_min_size(Pos2::new(100.0, 200.0), Vec2::new(320.0, 412.0));
        assert_eq!(edit_rect_px(panel, 1.0, &hit), (124, 210, 100, 22));
        assert_eq!(edit_rect_px(panel, 1.5, &hit), (186, 315, 150, 33));
    }

    #[test]
    fn commit_rename_writes_names_json_atomically_and_blank_restores_default() {
        let d = tempdir("rename-commit");
        // 预先放一条别的会话覆盖，验证不会被顺手清掉。
        let mut seed = crate::names::Names::new();
        seed.insert("other".into(), "别的名字".into());
        crate::names::save_to(&d, &seed).unwrap();

        assert_eq!(
            commit_rename_text("s1", "原名", "新名字", &d),
            RenameCommit::Saved
        );
        let loaded = crate::names::load_from(&d);
        assert_eq!(loaded.get("s1").map(String::as_str), Some("新名字"));
        assert_eq!(loaded.get("other").map(String::as_str), Some("别的名字"));
        assert!(
            std::fs::read_dir(&d)
                .unwrap()
                .flatten()
                .all(|e| e.path().extension().and_then(|x| x.to_str()) != Some("tmp")),
            "原子写不许留下 .tmp"
        );

        // 空串 / 全空白 ⇒ 删除该会话覆盖，恢复默认；其他会话不受影响
        assert_eq!(
            commit_rename_text("s1", "新名字", "", &d),
            RenameCommit::Saved
        );
        let loaded = crate::names::load_from(&d);
        assert!(!loaded.contains_key("s1"), "空串必须删掉覆盖");
        assert_eq!(loaded.get("other").map(String::as_str), Some("别的名字"));

        assert_eq!(
            commit_rename_text("other", "别的名字", "   ", &d),
            RenameCommit::Saved
        );
        assert!(crate::names::load_from(&d).is_empty(), "全空白同样恢复默认");
    }

    #[test]
    fn commit_rename_unchanged_does_not_touch_disk() {
        let d = tempdir("rename-unchanged");
        assert_eq!(
            commit_rename_text("s1", "原名", "原名", &d),
            RenameCommit::Unchanged
        );
        assert!(
            std::fs::metadata(d.join("names.json")).is_err(),
            "按 Enter 没改字：不得写出 names.json（也不得凭空造覆盖）"
        );
    }

    #[test]
    fn names_override_takes_effect_in_the_next_frame_layout() {
        let d = tempdir("rename-next-frame");
        assert_eq!(
            commit_rename_text("s1", "原名", "改名后的标题", &d),
            RenameCommit::Saved
        );
        let mut r = row("原名", State::Working, 10);
        r.session_id = "s1".into();
        let mut rows = vec![r];
        resolve_row_names(&mut rows, &crate::registry::Registry::new(), &d);
        assert_eq!(rows[0].name, "改名后的标题");
        let frame = run_ops_sized(&rows, DEFAULT_INNER_W, DEFAULT_INNER_H, &config::Config::default());
        let texts: Vec<String> = drawn_texts(&frame).into_iter().map(|(t, _, _)| t).collect();
        assert!(texts.iter().any(|t| t == "改名后的标题"), "下一帧必须画新名：{texts:?}");
        assert!(!texts.iter().any(|t| t == "原名"), "旧名不该再出现：{texts:?}");
    }

    // ---- ticket 06：分数 DPI 像素级验证 / 缺中文字体仍可绘制 --------------------

    fn test_engine_at(ppp: f32) -> TextEngine {
        let bytes = paint::pick_font_mapped(&font_candidates()).map(|(_, b)| b);
        TextEngine::new(bytes, ppp)
    }

    #[test]
    fn fractional_ppp_scales_the_surface_and_rounding_but_keeps_logical_layout() {
        let rows = vec![row("缩放验证一", State::Working, 72)];
        let te10 = test_engine();
        let te15 = test_engine_at(1.5);
        let layout10 = layout_panel(
            &te10,
            &rows,
            &usage::LedgerView::default(),
            true,
            &config::Config::default(),
            None,
            vec2(DEFAULT_INNER_W, DEFAULT_INNER_H),
        );
        let layout15 = layout_panel(
            &te15,
            &rows,
            &usage::LedgerView::default(),
            true,
            &config::Config::default(),
            None,
            vec2(DEFAULT_INNER_W, DEFAULT_INNER_H),
        );
        // 换回 epaint 后与旧版同一行为：字形按物理像素取整，同一份版面在 100% 与
        // 150% 下高度可差 1~3pt（旧版 `a_scale_change_needs_a_refit` 记的就是这条）。
        assert!((layout15.fit.header_h - layout10.fit.header_h).abs() < 4.0);
        assert!((layout15.fit.row_h - layout10.fit.row_h).abs() < 4.0);
        assert!((layout15.fit.row_advance - layout10.fit.row_advance).abs() < 4.0);
        let (px_w, px_h) = paint::to_px_size(vec2(DEFAULT_INNER_W, DEFAULT_INNER_H), 1.5);
        assert_eq!((px_w, px_h), (480, 618));
        let mut surf = native::Surface::new(px_w, px_h).unwrap();
        surf.clear_opaque(PANEL_FILL);
        paint::render_ops(&mut surf, &layout15.ops, &te15, 1.5);
        surf.apply_rounding(PANEL_ROUNDING * 1.5);
        let px = surf.pixels_mut();
        assert_eq!(px[0], 0, "1.5x 下圆角外仍应全透明");
        assert_eq!(px[300 * 480 + 240], 0xFFFF_FFFF, "面板内部空白处应不透明白");
        let ink = px
            .iter()
            .filter(|&&p| (p >> 24) == 255 && (p & 0x00FF_FFFF) != 0x00FF_FFFF)
            .count();
        assert!(ink > 500, "1.5x 下必须真的画进文字与色块（非白像素 {}）", ink);
        // 圆角半径按像素放大：半径 15px 时顶行完全不透明的起点必须比半径 10px 更靠右。
        let mut s10 = native::Surface::new(px_w, px_h).unwrap();
        s10.clear_opaque(PANEL_FILL);
        s10.apply_rounding(PANEL_ROUNDING);
        let first_opaque = |s: &mut native::Surface| {
            let w = s.width();
            (0..w)
                .find(|&x| (s.pixels_mut()[x] >> 24) == 255)
                .unwrap_or(w)
        };
        let x10 = first_opaque(&mut s10);
        let x15 = first_opaque(&mut surf);
        assert!(
            x15 > x10,
            "半径 15px 的顶行不透明起点应晚于半径 10px（x10={x10} x15={x15}）"
        );
    }

    #[test]
    fn missing_cjk_font_still_renders_digits_and_timer_without_panicking() {
        let te = TextEngine::new(None, 1.0);
        // 回落到 Segoe UI：不 panic，数字与计时仍有正宽度。
        let w = te.measure("01:23", STATE_SIZE, Family::Proportional);
        assert!(w > 0.0, "缺中文字体时计时宽度仍须可量：{w}");
        assert!(te.measure("工作中", STATE_SIZE, Family::Proportional) >= 0.0);
        let mut surf = native::Surface::new(160, 60).unwrap();
        surf.clear_opaque(PANEL_FILL);
        let ops = vec![paint::DrawOp::Text {
            pos: Pos2::new(8.0, 8.0),
            text: "01:23".into(),
            size: STATE_SIZE,
            family: Family::Proportional,
            color: TEXT_COLOR,
            width: w,
            wrap: None,
        }];
        paint::render_ops(&mut surf, &ops, &te, 1.0);
        let ink = surf
            .pixels_mut()
            .iter()
            .filter(|&&p| (p & 0x00FF_FFFF) != 0x00FF_FFFF)
            .count();
        assert!(ink > 30, "缺中文字体时数字计时仍必须画出来（墨迹像素 {}）", ink);
    }

    // ---- ticket 07：补齐原版 124 条 UI 判据测试中缺失的可迁移项 ------------------

    #[test]
    fn the_minimum_height_fits_the_header_and_one_whole_session() {
        let mut a = row("会话甲", State::Working, 3599);
        a.session_id = "a".into();
        a.subagent_count = 3;
        let mut b = row("会话乙", State::Done, 12);
        b.session_id = "b".into();
        let frame = run_ops_sized(
            &[a, b],
            MIN_INNER_WIDTH,
            MIN_INNER_HEIGHT,
            &config::Config::default(),
        );
        let header = text_rect_of(&frame, "● claude 会话 · 2 个");
        assert!(header.bottom() < MIN_INNER_HEIGHT, "顶栏超出最小高度：{header:?}");
        let ctx = text_rect_of(&frame, "上下文 36%");
        assert!(
            ctx.bottom() < MIN_INNER_HEIGHT,
            "最小高度 {MIN_INNER_HEIGHT} 下第一条会话第二行画到 {}（窗口外）",
            ctx.bottom()
        );
        let texts = drawn_texts(&frame);
        assert!(
            !texts.iter().any(|(t, _, _)| t == "会话乙"),
            "装不下的第二条会话必须整条不画：{texts:?}"
        );
    }

    #[test]
    fn in_the_right_group_the_state_word_sits_left_of_the_timer() {
        let texts = drawn_texts(&run_at(&[row("x", State::Working, 125)], 320.0));
        let (state_l, state_r) = x_span(&texts, "工作中");
        let (clock_l, _) = x_span(&texts, "02:05");
        assert!(state_l < clock_l, "状态词必须在计时左边：{state_l} vs {clock_l}");
        assert!(
            ((clock_l - state_r) - ITEM_SPACING_X).abs() < 0.01,
            "状态词与计时之间应正好一个 item_spacing.x（{ITEM_SPACING_X}pt），实测 {}",
            clock_l - state_r
        );
    }

    #[test]
    fn every_session_is_drawn_when_there_are_more_sessions_than_fit() {
        let rows: Vec<view::Row> = (0..4)
            .map(|i| {
                let mut r = row(&format!("会{i}"), State::Done, 10 * (i + 1));
                r.session_id = format!("s{i}");
                r.context_pct = Some(0.1 * (i + 1) as f32);
                r
            })
            .collect();
        let frame = run_ops_sized(&rows, 320.0, 700.0, &config::Config::default());
        let texts = drawn_texts(&frame);
        for i in 0..4 {
            for needle in [format!("会{i}"), format!("上下文 {}%", (i + 1) * 10)] {
                assert!(
                    texts.iter().any(|(t, _, _)| *t == needle),
                    "{needle:?} 没画出来：{:?}",
                    texts.iter().map(|(t, _, _)| t.as_str()).collect::<Vec<_>>()
                );
            }
        }
        let lim = inner_right(320.0);
        for needle in ["00:10", "00:40"] {
            let (_, right) = x_span(&texts, needle);
            assert!(
                (right - lim).abs() < 0.01,
                "{needle:?} 右缘 {right} 未落在内容右界 {lim}"
            );
        }
        assert_eq!(horizontal_rule_ys(&frame).len(), 5, "顶栏下 1 条 + 每个会话各 1 条（含最后一条）");
    }

    #[test]
    fn a_digit_heavy_name_gets_the_full_budget_not_a_digit_shrunk_one() {
        let te = test_engine();
        let width_in = |s: &str| te.measure(s, NAME_SIZE, Family::Text);
        let shown = |name: &str| {
            drawn_texts(&run_at(&[row(name, State::Done, 10)], 260.0))
                .into_iter()
                .map(|(t, _, _)| t)
                .find(|t| {
                    let stem = t.trim_end_matches('…');
                    stem.chars().count() >= 4 && name.starts_with(stem)
                })
                .unwrap_or_else(|| panic!("没认出会名 {name:?}（可能没被截断）"))
        };
        let digits_name = "2026-09-15 v3 示例项目报告排版修复 20260915 第二版";
        let cjk_name = "示例项目报告排版修复第二版第三次修订最终稿再改一版";
        let (a, b) = (shown(digits_name), shown(cjk_name));
        assert!(
            a.ends_with('…') && b.ends_with('…'),
            "构造失败：两个名字都必须在 260pt 下被截断（拿到 {a:?} / {b:?}）"
        );
        let (wa, wb) = (width_in(&a), width_in(&b));
        assert!(
            (wa - wb).abs() < 15.0,
            "带数字的名字占 {wa}pt、纯中文占 {wb}pt（两者都该用满额度）"
        );
    }

    #[test]
    fn the_context_line_is_three_quarters_of_the_state_word() {
        let frame = run_at(&[row("AAA", State::Done, 10)], 320.0);
        let size_of = |needle: &str| {
            frame
                .ops
                .iter()
                .find_map(|op| match op {
                    DrawOp::Text { text, size, family, .. } if text == needle => Some((*size, *family)),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("没画出 {needle:?}"))
        };
        let (ctx_size, ctx_fam) = size_of("上下文 36%");
        let (state_size, state_fam) = size_of("完成");
        let ratio = ctx_size / state_size;
        assert!(
            (ratio - 0.75).abs() < 0.01,
            "占比行字号 {ctx_size} / 状态词字号 {state_size} = {ratio}，应为 0.75"
        );
        let h_ctx = paint::nominal_height(ctx_size, ctx_fam);
        let h_state = paint::nominal_height(state_size, state_fam);
        assert!(
            (h_ctx / h_state - 0.75).abs() < 0.06,
            "占比行名义字高 {h_ctx} / 状态词名义字高 {h_state} 应约为 0.75"
        );
    }

    #[test]
    fn panel_is_plain_white_opaque_rounded_and_has_no_border() {
        assert_eq!(PANEL_FILL, Color32::WHITE);
        assert_eq!(PANEL_FILL.a(), 255);
        assert_eq!(PANEL_ROUNDING, 10.0);
        let te = test_engine();
        let frame = layout_panel(
            &te,
            &[row("样例项目", State::Working, 72)],
            &usage::LedgerView::default(),
            true,
            &config::Config::default(),
            None,
            Vec2::new(DEFAULT_INNER_W, DEFAULT_INNER_H),
        );
        let borders = frame.ops.iter().filter(|op| {
            matches!(op, DrawOp::Rect { rect, color, .. }
                if *color == PANEL_FILL && rect.width() >= DEFAULT_INNER_W - 0.01)
        }).count();
        assert_eq!(borders, 0, "面板白底不该作为内容矩形重复绘制");
        let mut surf = native::Surface::new(DEFAULT_INNER_W as usize, DEFAULT_INNER_H as usize).unwrap();
        surf.clear_opaque(PANEL_FILL);
        paint::render_ops(&mut surf, &frame.ops, &te, 1.0);
        surf.apply_rounding(PANEL_ROUNDING);
        let px = surf.pixels_mut();
        assert_eq!(px[0], 0, "圆角外应透明");
        assert_eq!(px[206 * DEFAULT_INNER_W as usize + 160], 0xFFFF_FFFF, "面板空白处应为不透明白");
        let semi = px.iter().filter(|&&p| {
            let a = p >> 24;
            a > 0 && a < 255
        }).count();
        assert!(semi > 0, "圆角边缘必须有抗锯齿半透明像素");
    }

    #[test]
    fn pressing_on_text_still_drags_the_window() {
        let desk = big_desktop();
        let outer = Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 360.0));
        for (name, press) in [
            ("顶栏文字", pos2(40.0, 16.0)),
            ("会名文字", pos2(60.0, 54.0)),
        ] {
            let geo = drag_geo(press, vec2(20.0, 0.0), outer, &desk)
                .unwrap_or_else(|| panic!("{name}：按下应能拖动窗口"));
            assert_eq!(geo.pos, pos2(20.0, 0.0), "{name}：窗口原点应右移 20");
            assert!(geo.inner.is_none(), "{name}：不该被当成缩放");
        }
    }

    #[test]
    fn the_interactive_rect_is_the_whole_window_not_the_content_area() {
        let win = Rect::from_min_size(Pos2::ZERO, Vec2::new(DEFAULT_INNER_W, MIN_INNER_HEIGHT));
        assert!(resize_direction_at(win, pos2(1.0, 80.0)).is_some(), "左缘 1pt 处应可缩放");
        assert!(resize_direction_at(win, pos2(4.0, 80.0)).is_some(), "内边距里的 4pt 也算边缘带");
        assert!(resize_direction_at(win, pos2(160.0, 80.0)).is_none(), "中间是移动区");
        let geo = drag_geo(
            pos2(4.0, 80.0),
            vec2(12.0, 0.0),
            win,
            &big_desktop(),
        )
        .expect("内边距处按下应开始缩放");
        let size = geo.inner.expect("宽度缩放应改尺寸");
        assert!((size.x - (DEFAULT_INNER_W - 12.0)).abs() < 0.01, "应往右拖变窄 12");
    }

    #[test]
    fn a_drag_at_150_percent_follows_the_cursor_in_physical_pixels() {
        let ppp = 1.5_f32;
        let outer = Rect::from_min_size(pos2(100.0, 100.0), vec2(320.0, 380.0));
        let press = pos2(260.0, 280.0);
        let session = DragSession {
            kind: DragKind::Move,
            outer,
            inner: outer,
            pointer: press.to_vec2(),
            last: None,
        };
        let delta_logical = vec2(30.0 / ppp, 15.0 / ppp);
        let geo = plan_drag(
            &session,
            press.to_vec2() + delta_logical,
            Vec2::ZERO,
            &big_desktop(),
        )
        .expect("应算出移动几何");
        assert!((geo.pos.x - 120.0).abs() < 0.01 && (geo.pos.y - 110.0).abs() < 0.01, "逻辑原点 {geo:?}");
        let (x, y, _) = window::to_pixels(geo.pos, None, ppp).unwrap();
        let (x0, y0, _) = window::to_pixels(outer.min, None, ppp).unwrap();
        assert_eq!((x - x0, y - y0), (30, 15), "物理像素位移必须跟手 (30,15)");
    }

    #[test]
    fn resizing_from_the_left_edge_converges_while_the_cursor_stands_still() {
        let outer = Rect::from_min_size(pos2(100.0, 100.0), vec2(320.0, 360.0));
        let press = pos2(101.0, 280.0);
        let session = DragSession {
            kind: DragKind::Resize(ResizeDirection::West),
            outer,
            inner: outer,
            pointer: press.to_vec2(),
            last: None,
        };
        let cursor_now = pos2(51.0, 280.0);
        let g1 = plan_drag(&session, cursor_now.to_vec2(), Vec2::ZERO, &big_desktop()).unwrap();
        let g2 = plan_drag(&session, cursor_now.to_vec2(), Vec2::ZERO, &big_desktop()).unwrap();
        assert_eq!(g1, g2, "光标不动时几何必须收敛（不许正反馈漂移）");
        let size = g1.inner.expect("应带尺寸");
        assert!((g1.pos.x - 50.0).abs() < 0.01, "原点应左移到 50：{}", g1.pos.x);
        assert!((size.x - 370.0).abs() < 0.01, "宽度应变成 370：{}", size.x);
        assert!((g1.pos.x + size.x - 420.0).abs() < 0.01, "右缘必须钉死在原处 420");
    }

    fn bar_colors_by_y(frame: &FrameResult) -> Vec<((u8, u8, u8), f32)> {
        let mut v: Vec<((u8, u8, u8), f32)> = frame
            .ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Rect { rect, color, .. }
                    if (rect.width() - BAR_WIDTH).abs() < 0.01
                        && (rect.height() - BAR_HEIGHT).abs() < 0.01 =>
                {
                    Some(((color.r(), color.g(), color.b()), rect.center().y))
                }
                _ => None,
            })
            .collect();
        v.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
        v
    }

    #[test]
    fn the_visible_sessions_are_all_differently_coloured_even_if_more_sessions_exist() {
        let rows: Vec<view::Row> = (0..8)
            .map(|i| {
                let mut r = row(&format!("会话{i}"), State::Done, 10 * (i + 1));
                r.session_id = format!("t0-{i}");
                r.context_pct = Some(0.1 * (i + 1) as f32);
                r
            })
            .collect();
        let frame = run_ops_sized(&rows, DEFAULT_INNER_W, DEFAULT_INNER_H, &config::Config::default());
        let drawn = bar_colors_by_y(&frame);
        assert_eq!(drawn.len(), 4, "默认尺寸下该画出 4 条色块：{drawn:?}");
        let uniq: std::collections::HashSet<_> = drawn.iter().map(|(c, _)| *c).collect();
        assert_eq!(uniq.len(), drawn.len(), "画出来的可见会话必须两两不同色：{drawn:?}");
    }

    #[test]
    fn a_session_keeps_its_colour_when_the_visible_count_changes() {
        // 夹具挑过：老算法（只按可见集合分配）在可见 3 条与 4 条时给第 2 条不同色。
        let ids = [
            "92276658-1e27-a1c0-8a6a-63ec24ede6a4",
            "ae97ba94-d0ed-a82f-8f6d-05584ef8aa38",
            "923a7369-94e3-bf91-1a61-dbe22e44158b",
            "18f135d2-5f55-7203-3018-50c5a38fd547",
        ];
        let rows: Vec<view::Row> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let mut r = row(&format!("会话{i}"), State::Done, 10 * (i as i64 + 1));
                r.session_id = (*id).to_string();
                r
            })
            .collect();
        let old_style = |fit: usize| -> Vec<Color32> {
            greedy_palette(&rows[..fit], &want_of(&rows[..fit]))
                .into_iter()
                .map(|i| SESSION_COLORS[i])
                .collect()
        };
        assert_ne!(
            &old_style(3)[..3],
            &old_style(4)[..3],
            "夹具必须能区分新旧实现"
        );
        let global = assign_colors(&rows);
        let three = colors_for_display(&rows, &global, 3);
        let four = colors_for_display(&rows, &global, 4);
        assert_eq!(&three[..3], &four[..3], "可见条数从 3 变 4，前 3 条颜色不许动");
        let uniq: std::collections::HashSet<_> = four.iter().map(|c| (c.r(), c.g(), c.b())).collect();
        assert_eq!(uniq.len(), four.len(), "可见 4 条仍须互不同色");
    }

    #[test]
    fn resizing_the_window_does_not_recolour_the_rows_that_stay_visible() {
        let ids = [
            "92276658-1e27-a1c0-8a6a-63ec24ede6a4",
            "ae97ba94-d0ed-a82f-8f6d-05584ef8aa38",
            "923a7369-94e3-bf91-1a61-dbe22e44158b",
            "18f135d2-5f55-7203-3018-50c5a38fd547",
        ];
        let rows: Vec<view::Row> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let mut r = row(&format!("会话{i}"), State::Done, 10 * (i as i64 + 1));
                r.session_id = (*id).to_string();
                r
            })
            .collect();
        let tall = bar_colors_by_y(&run_ops_sized(&rows, DEFAULT_INNER_W, DEFAULT_INNER_H, &config::Config::default()));
        let short = bar_colors_by_y(&run_ops_sized(&rows, DEFAULT_INNER_W, 330.0, &config::Config::default()));
        assert_eq!(tall.len(), 4, "默认窗高应画 4 条：{tall:?}");
        assert_eq!(short.len(), 3, "330pt 窗高应画 3 条：{short:?}");
        for i in 0..3 {
            assert_eq!(short[i].0, tall[i].0, "第 {i} 条会话在窗高变矮前后换了色");
        }
    }

    #[test]
    fn the_bar_colour_identifies_the_session_not_its_state_or_position() {
        let a = hash_color("sess-a");
        assert_eq!(a, hash_color("sess-a"));
        assert_eq!(hash_color("sess-a"), hash_color(&"sess-a".to_string()));
        let mut done = row("会话甲", State::Done, 10);
        done.session_id = "sess-a".into();
        let mut working = row("会话甲", State::Working, 10);
        working.session_id = "sess-a".into();
        let c1 = bar_colors_by_y(&run_at(&[done], 320.0))[0].0;
        let c2 = bar_colors_by_y(&run_at(&[working], 320.0))[0].0;
        let rgb = |c: Color32| (c.r(), c.g(), c.b());
        assert_eq!(c1, rgb(a), "色条要用会话哈希色，不是状态色");
        assert_eq!(c2, c1, "同一会话换状态不该换色");
        let ids = ["sess-a", "sess-b", "sess-c", "sess-d"];
        let colours: std::collections::HashSet<_> = ids
            .iter()
            .map(|i| {
                let c = hash_color(i);
                (c.r(), c.g(), c.b())
            })
            .collect();
        assert!(colours.len() >= 3, "四个 id 至少落在 3 个不同色上");
    }

    #[test]
    fn a_background_command_is_shown_on_the_context_line_and_both_badges_merge() {
        let mut bg = row("样例项目", State::Working, 72);
        bg.bg_task_count = 2;
        let frame = run_at(&[bg], 320.0);
        assert!(painted_texts(&frame).contains("后台 2"), "只有后台命令时应显示后台 2");
        assert!(!painted_texts(&frame).contains("子代理"), "没有子代理时不得写子代理");

        let mut both = row("样例项目", State::Working, 72);
        both.subagent_count = 1;
        both.bg_task_count = 3;
        let wide = run_frame_full(
            &[both],
            420.0,
            300.0,
            &usage::LedgerView::default(),
            true,
            &config::Config::default(),
            None,
        );
        assert!(
            painted_texts(&wide).contains("子代理 1 后台 3"),
            "两者都在跑且放得下时应合并成「子代理 N 后台 M」：{}",
            painted_texts(&wide)
        );
    }

    #[test]
    fn only_hermes_rows_draw_no_band_and_count_only_hermes() {
        let mut h = row("Hermes 会话", State::Done, 30);
        h.session_id = "local-1".into();
        h.source = view::Source::Hermes;
        let frame = run_ops_sized(&[h], 320.0, 300.0, &config::Config::default());
        let text = painted_texts(&frame);
        assert!(text.contains("● 会话 · 1 个（hermes 1）"), "{text}");
        assert!(!text.contains("claude"), "只有 hermes 时顶栏不列 claude：{text}");
        assert_eq!(band_rects(&frame), 0, "只有一个来源时不画分区条");
        let labels: Vec<String> = drawn_texts(&frame).into_iter().map(|(t, _, _)| t).collect();
        assert!(!labels.iter().any(|t| t == "hermes"), "单来源不画分区条标签");
    }
}
