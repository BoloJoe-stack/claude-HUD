use crate::config::Config;
use crate::model::{decay, State};
use crate::state::SessionState;
use crate::transcript::Delta;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Progress {
    Tasks { done: u32, total: u32 },
    Steps(u32),
    None,
}

/// 界面一行 = "会名 + 状态 + 计时"（另有第二段的上下文占比 / 子代理，见各字段说明）。
///
/// ⚠️ **界面改造（2026-09-14，用户两轮裁定）**：挂件只显示**工作状态**，不显示具体
/// 内容。下面标了"不渲染"的字段因此**只被赋值、不再有读者** —— `cargo build` 会报
/// "field is never read"，那是**如实反映**，不是待清理的噪音：
///
/// - **不要加 `#[allow(dead_code)]` 掩盖**：那会让"M4 要不要加回来"的决策依据消失。
/// - **也不要删字段**：用户裁定**保留待 M4**。`poll_once` → `poller::refresh` →
///   `parse_delta` 这条解析管线照旧跑（每轮已经付了这份 IO/解析成本，多填几个字段
///   是零边际成本），删掉反而要重写 `view::build_rows_with_deltas` 与一批测试。
///
/// ⚠️ **"不渲染"是逐字段的，不是这一整段的性质。** 第二轮把**上下文占比**加回来了，
/// 所以 `context_pct` **正在渲染**（`ui.rs` 的 `fmt_context` / `context_color`），
/// 它**不在**下面那串"没有读者"的名单里。判断某字段到底有没有读者的**唯一可靠依据
/// 是 `cargo build` 的 never-read 列表**，不是这段注释。同理，M4 现在要恢复的是
/// **当前工具**（`detail`），不是占比。
/// 一条会话来自哪个工具。
///
/// 排序的第一关键字、分区条的标签、顶栏的分项计数都以它为准。枚举顺序即界面上
/// 的段序（`Hermes` → `Claude` → `Dsh`），`derive(Ord)` 直接用这个顺序。
/// Hermes 置顶是用户 2026-11-30 的裁定（"hermes 的会话显示放在最上面"）；
/// Claude 仍在 dsh 之前。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Hermes,
    Claude,
    Dsh,
}

impl Source {
    /// 状态文件的 `provider` 字段 → 来源。缺失或未知值按 Claude 处理
    /// （见 `state::SessionState::provider`：宁可归错区，不能把行藏起来）。
    pub fn from_provider(provider: Option<&str>) -> Source {
        match provider {
            Some(crate::state::PROVIDER_DSH) => Source::Dsh,
            Some(crate::state::PROVIDER_HERMES) => Source::Hermes,
            _ => Source::Claude,
        }
    }

    /// 分区条上的小字；与状态文件里的 `provider` 取值一致，便于和桥接日志对照。
    pub fn label(self) -> &'static str {
        match self {
            Source::Claude => "claude",
            Source::Dsh => "dsh",
            Source::Hermes => "hermes",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Row {
    pub session_id: String,
    /// 这条会话来自哪个工具。界面按它**分区**（用户 2026-11-24：
    /// "claude 会话和 dsh 会话要分开"；2026-11-30 增加 Hermes），排序也先按它分组，
    /// 组内沿用原来的四组优先级与"越久越前"。
    pub source: Source,
    pub name: String,
    pub state: State,
    pub elapsed_secs: i64,
    /// **不渲染**（保留待 M4）：当前工具，如 `Bash · cargo test`。解析与拼接照旧。
    pub detail: Option<String>,
    /// **不渲染**（保留待 M4）：上下文 token 数。解析照旧。
    pub context_tokens: Option<u64>,
    /// **不渲染**（保留待 M4）：上下文上限（来自 `Config::context_limit`）。
    /// `None` = 用户还没配置 —— 此时 `context_pct` 也必须是 `None`，不编造百分比。
    pub context_limit: Option<u64>,
    /// **渲染中**（第二轮加回，用户要求"显示上下文占比"）：上下文占比 = tokens / limit。
    pub context_pct: Option<f32>,
    /// **不渲染**（保留待 M4）：步数 / 任务进度。解析照旧。
    pub progress: Progress,
    /// **不渲染**（保留待 M4）：终态会话的最后一条助手消息（摘要）。解析照旧。
    pub subtitle: Option<String>,
    /// **在跑的子代理个数**（第二轮新增，用户要求"显示子代理任务情况"）。
    ///
    /// 口径 = 主 transcript 里尚未收到 `tool_result` 的 `Agent` 工具调用数，**加上**
    /// 已启动 / 被 `SendMessage` 续跑、还没等到 `<task-notification>` 的后台代理
    /// （推导过程与"为什么不用另外三条信号"见 `transcript::Delta::pending_agents`
    /// 与 `Delta::bg_agents`）。
    /// **没有子代理时恒为 0**，界面据此**不画**这一段（而不是画一个 0）。
    pub subagent_count: u32,
    /// **在跑的后台命令个数**（`Bash` 的 `run_in_background`，2026-10-30 新增）。
    ///
    /// 口径 = 主 transcript 里已收到"已启动"回执、还没等到完成通知（或被 `TaskStop`
    /// 停掉）的后台任务数，推导见 `transcript::Delta::bg_tasks`。
    ///
    /// 与 `subagent_count` **分开记**：两者的完成信号不同，界面上也要分得开
    /// （"子代理 N" / "后台 N"）。状态覆盖一视同仁（见 `build_rows_with_deltas`）。
    /// **没有后台任务时恒为 0**，界面据此不画这一段。
    pub bg_task_count: u32,
    /// **宿主 Claude Code 进程已经不在了**（9b 的僵尸会话）。
    ///
    /// 由 `ui` 判存活后经 [`mark_host_gone`] 置位 —— **不在本模块里算**，因为判存活要调
    /// Win32（有 syscall），而本模块是纯的、测试全靠喂合成数据。
    ///
    /// 置位时界面显示"已退出"而**不是** `state` 对应的词：这个会话的真实处境是
    /// "它已经不在了"，而不是它最后一个 hook 事件报的那个状态。
    pub host_gone: bool,
}

/// 把"宿主已经不在"的会话标出来，并**把它们沉到列表最后**。
///
/// 单独一个函数而不是塞进 [`build_rows_with_deltas`]，理由见 `Row::host_gone` 的注释：
/// 判定归 `ui`（要 syscall），**排序规则归这里**（纯逻辑）。
///
/// 用**稳定**的 `sort_by_key` 而不是重新算一遍完整排序键：非僵尸行保持
/// `build_rows_with_deltas` 已经排好的顺序，僵尸行整体后移、彼此相对顺序也不变 ——
/// 这样就不必把"最近活动时间"这个排序键的来源再抄一遍（它不在 `Row` 上）。
pub fn mark_host_gone(rows: &mut [Row], gone: &std::collections::HashSet<String>) {
    if gone.is_empty() {
        return;
    }
    for r in rows.iter_mut() {
        r.host_gone = gone.contains(&r.session_id);
    }
    rows.sort_by_key(|r| r.host_gone);
}

/// 排序用的状态分组：**数值越小越靠前**。折叠态聚合与列表排序共用这一个顺序。
///
/// 用户 2026-09-17 裁定的新口径（原话："工作中的会话放在下面，待办或者工作完毕的放在前面…
/// 网络问题或者错误等优先级高于所有…完成的优先级高于待办"）：
///
/// | 组 | 状态 | 为什么在这 |
/// |---|---|---|
/// | 0 | `Error` | "网络问题或者错误等优先级高于所有" —— 出错是唯一需要你**介入修复**的 |
/// | 1 | `Done` / `Interrupted` / `Idle` | **完成组**。用户："完成的优先级高于待办"；"待命"并进来（它本来就是完成降级来的） |
/// | 2 | `Waiting` | **待办**（= 等待确认）：要你动手，但性质是"配合一下"，低于"出事了"和"干完了" |
/// | 3 | `Working` / `Compacting` | 用户："工作中的会话放在下面" |
///
/// ⚠️ 这与 2026-09-14 的首版**正好相反**（那版把 `Waiting` 排第 0、`Done` 排到第 4）。
/// 改的是"谁更该被先看见"，不是 bug 修复 —— 旧注释里"越小越需要你"这句话跟着换成了本表。
fn priority(s: State) -> u8 {
    match s {
        State::Error => 0,
        State::Done => 1,
        State::Interrupted => 1,
        State::Idle => 1,
        State::Waiting => 2,
        State::Working => 3,
        State::Compacting => 3,
    }
}

// 字符串→枚举的转换由 model::State::from_str 提供（Ruling #2：集中定义在
// model.rs，供 Task 6 与 Task 10 共用，不要在此重复实现）。

/// "活动胜过终态"用的余量（秒）。见 `build_rows_with_deltas` 里那条覆盖的说明：
/// 没有它，每个回合结束时最后一行与 `Stop` 的毫秒级先后抖动会让状态闪一下。
const ACTIVITY_SLACK_SECS: i64 = 2;

fn basename(p: &str) -> String {
    p.replace('\\', "/")
        .rsplit('/')
        .next()
        .unwrap_or(p)
        .to_string()
}

/// 无 delta 的入口：Task 10 的老签名保持可用，行为与接线前一致（detail / 上下文占比 /
/// 步数一律留空）。真实数据由挂件走 [`build_rows_with_deltas`]。
pub fn build_rows(states: &[SessionState], cfg: &Config, now: i64) -> Vec<Row> {
    build_rows_with_deltas(states, &HashMap::new(), cfg, now)
}

pub fn build_rows_with_deltas(
    states: &[SessionState],
    deltas: &HashMap<String, Delta>,
    cfg: &Config,
    now: i64,
) -> Vec<Row> {
    // 排序键就是 `Row` 自己（`elapsed_secs` = 进入当前状态多久），排完不需要丢弃任何东西。
    let mut keyed: Vec<(Row, i64)> = states
        .iter()
        .map(|s| {
            let delta = deltas.get(&s.session_id);

            let raw = State::from_str(&s.state);
            let state = decay(raw, s.state_since, cfg, now);

            // 子代理还在跑 ⇒ 整体仍是**工作中**。
            //
            // 用户 2026-09-15 实测反馈：子代理在干活、main 已经 `Stop` 在等它的时候，
            // 界面显示的是"完成/待命" —— **与事实相反**（活还在干）。main 的 `Stop`
            // 只说明"主循环把控制权交出去了"，不说明这个会话闲下来了。
            //
            // ⚠️ 只覆盖 `Done` 与 `Idle` 两档：`Waiting`（等你确认）/ `Error` /
            // `Interrupted` 都**更需要你动手**，把它们降级成"工作中"会把真正该看的
            // 那个提示藏掉。（`Interrupted` 紧接着会被下面那段覆盖，顺序无碍。）
            // 前台（还在等回执）+ 后台（已启动、还没收到终止通知）**都算"在跑"**。
            // 分开记是因为两者的完成信号不同，见 `Delta::bg_agents`。
            let subagent_count = delta.map_or(0, |d| {
                (d.pending_agents.len() + d.bg_agents.len()) as u32
            });
            // 后台**命令**（`run_in_background` 的 Bash）同理：主代理 `Stop` 之后脚本还在跑，
            // 界面不能写"完成/待命"（用户 2026-10-30 报的"后台在运行程序，但是 HUD 不显示"）。
            // 与子代理共用同一条覆盖、同样只压 `Done` / `Idle` —— `Waiting`（等你确认）/
            // `Error` / `Interrupted` 更需要你动手，不能被这里降级藏掉。
            let bg_task_count = delta.map_or(0, |d| d.bg_tasks.len() as u32);
            let state = if (subagent_count + bg_task_count) > 0
                && matches!(state, State::Done | State::Idle)
            {
                State::Working
            } else {
                state
            };

            // **活动胜过终态**：转录在"这个状态定下来的时刻"之后又动过 ⇒ 它其实在干活。
            //
            // 用户 2026-09-16 报："明明是在工作中，却显示是等待确认或者工作完成"。
            // 这不是延迟，是**状态机缺两条出路**（`model::transition` 的表里明摆着）——
            // 有两段真实的工作期一个事件都不会发：
            //
            // 1. **权限批了之后**：`Notification(permission_prompt)` → 「等待确认」，而用户点
            //    "允许"**不触发任何已注册事件**；Waiting 的出路只有下一次 `UserPromptSubmit`
            //    / `Stop` / `SessionEnd`，都在回合末尾 ⇒ 从批准到回合结束，界面一直挂着"等待确认"，
            //    人却在看它疯狂干活。
            // 2. **后台子代理干完、主代理被自动唤醒**：那种回合由 `<task-notification>` 驱动，
            //    **没有 `UserPromptSubmit`** ⇒ 上一个 `Stop` 的「完成」会一直挂到回合结束。
            //
            // 转录是唯一能看见"此刻真的在动"的信号：状态文件只在事件边界更新，**转录是流**。
            // 判据用 `last_line_at > last_event_at`（**最后一次收到事件**之后还有新行）。
            //
            // ⚠️ 四处小心：
            // - **只覆盖 `Waiting` / `Done` / `Idle`**。`Error`（API 挂了）与 `Interrupted`
            //   与 `Compacting` 是"要你动手"或"本来就对"的档，被自动顶掉会把该看的提示藏起来。
            // - ⭐ **`Idle` 必须在列**（2026-09-18 补，此前漏了，真机上复发过用户 09-16 报的那句
            //   "明明是在工作中，却显示工作完成"）：`decay` 会在 `idle_after_sec`（默认 300s）
            //   之后把 `Done` **降级成 `Idle`**，而这里判的是**降级之后**的 state ⇒ 上一个
            //   `Stop` 只要过了 5 分钟，"被通知唤醒的回合"就再也顶不上去了。真机场景：
            //   后台子代理跑 > 5 分钟 → 主代理被 `<task-notification>` 唤醒开新回合
            //   （这类回合**不发任何已注册事件**）⇒ 界面上一个正在烧 token 的会话写着"待命"、
            //   计时还在走，排序还把它扔进"完成/待命"组排到前面。
            //   **判据本身（转录有没有动）才是真正的鉴别器**，所以放进 `Idle` 不会误伤：
            //   真空闲的会话 `last_line_at` 就停在 `last_event_at` 那一带（`Stop` 是读完转录
            //   才发的），过不了下面那道严格大于 + 2s 余量的关 —— 这条由用例里的**反向对照**
            //   ⑦'（转录没再动 ⇒ 老实待命）守着。
            // - ⭐⭐ **锚点必须是 `last_event_at`，不是 `state_since`**（2026-10-12 修，用户当天报
            //   "暂停下来等我决策，HUD 还是显示工作中"）：
            //   `state_since` 只在**状态真的变化**时刷新（`hook.rs` 的 `if state_changed`），
            //   而 `Notification(permission_prompt)` 落在一个**已经是 `Waiting`** 的会话上时
            //   `state_changed == false` ⇒ **`state_since` 原地不动**，从此 `last_line_at >
            //   state_since + 2` 恒真 —— 这个会话**再也画不出"等待确认"**，哪怕它正卡在框上。
            //   真机现场（会话 `4473e021`，2026-10-12）：`state_since` 停在 10:45:33（那次等待），
            //   会话随后干了 20 分钟活（转录一直推进），11:08:16 又弹一个 `AskUserQuestion`
            //   （业务问句此处不抄），通知 11:08:22 按时到达（= 弹框 + 6s 防抖）——
            //   但界面从 11:08 一直写到 **11:28**（用户 11:20:46 就是看着这个来报的）。
            //   `last_event_at` 是**每个事件都刷新**的（`hook.rs` 里无条件 `= now`），
            //   且恒有 `last_event_at >= state_since`（两者同一个时钟、`state_since` 是更早那次
            //   事件的 `now`），所以换锚点**只会收紧、不会松口**。
            // - **留 2 秒余量**：`Stop` 事件是读完 transcript 才发的（payload 里带着
            //   `last_assistant_message`），所以正常情况下最后一行**早于** `last_event_at`；
            //   但毫秒级抖动与时钟粒度可能让它们几乎相等，没余量会每回合末闪一下"工作中"。
            // - **真的在等授权时不会误判**：那时主代理是**阻塞**的，转录不写新行，
            //   `last_line_at` 停在发起工具调用那一刻（早于通知到达的 `last_event_at`；
            //   通知本身还自带 6s 防抖，余量更足）。
            let transcript_moved_on = delta
                .and_then(|d| d.last_line_at)
                .is_some_and(|t| t > s.last_event_at + ACTIVITY_SLACK_SECS);
            let state = if transcript_moved_on
                && matches!(state, State::Waiting | State::Done | State::Idle)
            {
                State::Working
            } else {
                state
            };

            // spec §7 第一个坑：Esc 打断不触发任何 hook，只有 transcript 侧的
            // `interruptedMessageId` 能看见它。它是权威的，优先于 hook 推出来的状态。
            //
            // ⚠️ 必须在 `step_count` 之前判：被打断那行的 `content` 是空串 → 不是
            // tool_result 载体 → `parse_delta` 同时把 `step_count` 归零。若让步数参与
            // 判断，"被打断"会被误读成"刚开新一轮"。
            let state = if delta.is_some_and(|d| d.interrupted) {
                State::Interrupted
            } else {
                state
            };

            let name = s
                .display_name
                .clone()
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| {
                    let b = basename(&s.cwd);
                    if b.is_empty() {
                        s.session_id.chars().take(8).collect()
                    } else {
                        b
                    }
                });

            // 当前动作行（spec §9）："Bash · cargo test"。
            // 拼接放在这里而不是 `transcript::summarize_tool` 里 —— 后者只认工具名与入参，
            // 不知道界面想怎么显示。
            let detail = delta.and_then(|d| match (&d.last_tool, &d.last_tool_detail) {
                (Some(t), Some(x)) => Some(format!("{} · {}", t, x)),
                (Some(t), None) => Some(t.clone()),
                _ => None,
            });

            // 上下文 token 与占比由 Task 12 的 `build_rows_with_deltas` 从
            // `transcript::Delta` 提供（`poller::refresh` 每轮把 transcript 增量折叠进去）。
            // 没有 delta（会话无 transcript 路径、或文件还没读到）时留空。
            // 来源优先级（方案 `dsh桥接` §6）：**会话自带的数**优先，读不到才回落到
            // 转录派生的 `Delta`。dsh 行没有转录可解析，它的数只能来自状态文件。
            let context_tokens = s.context_tokens.or_else(|| delta.and_then(|d| d.context_tokens));
            // 上限同理：dsh 上报的 `context_limit`（实测大多是 `None`）优先，否则用全局配置。
            let context_limit = s.context_limit.or(cfg.context_limit);
            // 上限拿不到（`None`）时**不算百分比**：0 或 1M 都是编出来的数，
            // 而"看起来合理但错 5 倍"正是本项目点名的危险失效。界面会显示 `上下文 --`。
            let context_pct = match (context_tokens, context_limit) {
                (Some(t), Some(limit)) if limit > 0 => Some((t as f64 / limit as f64) as f32),
                _ => None,
            };

            // spec §2 的"智能回退"：有任务清单时本应显示 n/N，但 spec §4.2 实测
            // TodoWrite / Task 各 0 次，且 §6 的事件集不含 TaskCreated/TaskCompleted，
            // 故当前恒走 Steps 分支。Progress::Tasks 保留定义，等真有数据源再接。
            // 完全没有 delta 时留空（而非 Steps(0)）——"第 0 步"是没有信息量的噪音。
            let progress = match delta {
                Some(d) => Progress::Steps(d.step_count),
                None => Progress::None,
            };

            let subtitle = match state {
                State::Done | State::Error | State::Interrupted => s
                    .last_assistant_message
                    .clone()
                    .or_else(|| s.notification_message.clone()),
                State::Waiting => s.notification_message.clone(),
                _ => None,
            };

            // 在跑的子代理数。没有 delta（会话无 transcript 路径）时恒为 0 ——
            // "读不到"不等于"有子代理在跑"，宁可少报也不凭空多画一段。
            // （它的计算已上移到状态判定那里 —— 状态覆盖要用到它。）

            (
                Row {
                    session_id: s.session_id.clone(),
                    source: Source::from_provider(s.provider.as_deref()),
                    name,
                    state,
                    elapsed_secs: (now - s.state_since).max(0),
                    detail,
                    context_tokens,
                    context_limit,
                    context_pct,
                    progress,
                    subtitle,
                    subagent_count,
                    bg_task_count,
                    // `mark_host_gone` 之后才置位（它要 syscall，本模块保持纯函数）。
                    host_gone: false,
                },
                s.last_event_at,
            )
        })
        .collect();

    // 组内**一律"越久越靠前"**（用户 2026-09-17 裁定："越久没有处理的优先级越高"、
    // "工作时间越长的优先级越高"，并且选了"四组统一这一条"）。
    //
    // 判据是 `elapsed_secs` = 进入**当前状态**多久 —— 不是"最近一次活动"（那是旧口径：
    // 同级按 `last_event_at` 降序）。两者在本机常常同向，但语义完全不同：
    // 一条"工作中干了 40 分钟"的会话，最近一次活动是 2 秒前，按旧口径它会排到最后、
    // 按新口径排到最前 —— 用户要的是后者。
    keyed.sort_by(|(a, _), (b, _)| {
        // 第一关键字是来源：Hermes → Claude → dsh（用户 2026-11-24："要分开"；
        // 2026-11-30 增补 Hermes 并置顶）。组内仍然用原来的口径，各段各自排各自的。
        a.source
            .cmp(&b.source)
            .then_with(|| priority(a.state).cmp(&priority(b.state)))
            .then_with(|| b.elapsed_secs.cmp(&a.elapsed_secs))
    });

    keyed.into_iter().map(|(row, _)| row).collect()
}

pub fn aggregate(rows: &[Row]) -> Option<State> {
    rows.iter().map(|r| r.state).min_by_key(|s| priority(*s))
}

/// 界面上要画几条**分区标题**（分隔线 + 来源小字）。
///
/// 口径 = 「实际出现的来源数 − 1」：相邻两段之间各一条。只有一个来源时是 0
/// （没有必要分隔，顶栏的计数已经把来源说清楚了）。`rows` 已按来源排好序，
/// 所以来源变更点与这个数一一对应。
pub fn section_count(rows: &[Row]) -> usize {
    let mut present: Vec<Source> = rows.iter().map(|r| r.source).collect();
    present.sort();
    present.dedup();
    present.len().saturating_sub(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::SessionState;

    fn st(id: &str, state: &str, since: i64, last_at: i64) -> SessionState {
        SessionState {
            session_id: id.into(),
            cwd: format!("D:\\work\\{}", id),
            provider: None,
            context_tokens: None,
            context_limit: None,
            transcript_path: None,
            display_name: None,
            claude_pid: None,
            claude_start: None,
            nested: None,
            state: state.into(),
            state_since: since,
            last_event: "X".into(),
            last_event_at: last_at,
            last_assistant_message: None,
            notification_message: None,
            transcript_offset: 0,
        }
    }

    /// **四组顺序**：错误 > 完成组（完成/被打断/待命）> 待办（等待确认）> 工作中（含压缩中）。
    ///
    /// 用户 2026-09-17 裁定。注意这与首版**正好相反**（首版是 等待确认 > 出错 > 工作中 > 完成/待命）。
    #[test]
    fn the_list_order_is_error_then_done_then_waiting_then_working() {
        let states = vec![
            st("working", "working", 0, 10),
            st("waiting", "waiting", 0, 20),
            st("done", "done", 0, 30),
            st("error", "error", 0, 40),
            st("idle", "idle", 0, 50),
            st("interrupted", "interrupted", 0, 60),
            st("compacting", "compacting", 0, 70),
        ];
        let rows = build_rows(&states, &Config::default(), 100);
        let order: Vec<&str> = rows.iter().map(|r| r.session_id.as_str()).collect();
        assert_eq!(
            order,
            // 组内同 `state_since` ⇒ 并列，稳定排序保持输入顺序
            vec!["error", "done", "idle", "interrupted", "waiting", "working", "compacting"],
            "错误 > 完成(完成/待命/被打断) > 待办(等待确认) > 工作中(含压缩中)"
        );
    }

    /// **组内一律"越久越靠前"** —— 判据是"进入当前状态多久"，**不是**"最近有没有活动"。
    ///
    /// 用户原话："越久没有处理的优先级越高"、"工作时间越长的优先级越高"，
    /// 并且选了"四组统一这一条"。
    #[test]
    fn within_a_group_the_longest_in_that_state_comes_first() {
        // 两条都在"工作中"，但**两个时间字段故意相反**：
        //   `long`：干了很久（since=0，elapsed=100），但**很久没活动**（last_at=10）
        //   `just`：刚开始（since=90，elapsed=10），但**刚有过活动**（last_at=99）
        //
        // 于是新口径（按"进入状态多久"）排 long 在前，旧口径（按 last_at 降序）排 just 在前
        // —— **夹具必须让两种口径给出相反结果**，否则这条用例测不出任何差别（空断言）。
        let states = vec![st("just", "working", 90, 99), st("long", "working", 0, 10)];
        assert!(
            states[0].last_event_at > states[1].last_event_at,
            "夹具失效：旧口径也会把 long 排前面，这条用例就白写了"
        );
        let rows = build_rows(&states, &Config::default(), 100);
        assert_eq!(
            rows[0].session_id, "long",
            "工作时间越长越靠前（新口径按「进入状态多久」，不是「最近有没有活动」）"
        );
    }

    #[test]
    fn name_falls_back_to_cwd_basename_then_id() {
        let mut named = st("n1", "working", 0, 10);
        named.display_name = Some("示例项目报告排版修复".into());
        let plain = st("n2", "working", 0, 20);

        let rows = build_rows(&[named, plain], &Config::default(), 100);
        let by_id = |id: &str| rows.iter().find(|r| r.session_id == id).unwrap();
        assert_eq!(by_id("n1").name, "示例项目报告排版修复");
        assert_eq!(by_id("n2").name, "n2", "cwd 末段 = n2");
    }

    // 此处原有 context_pct_divides_by_configured_limit 一个用例，**已被 pre-flight
    // 扫描裁定删除**：它先调 build_rows，再手工覆写 rows[0].context_tokens /
    // context_pct，然后断言自己刚赋的值 —— 一行生产代码都没测到（评审规则里的
    // "tests that assert nothing"）。上下文占比的真正覆盖在 Task 12 的
    // delta_supplies_detail_progress_and_context_pct，那里走的是真实数据通路。

    #[test]
    fn done_state_decays_to_idle_after_threshold() {
        let cfg = Config::default(); // idle_after_sec = 300
        let states = vec![st("d1", "done", 1000, 1000)];
        assert_eq!(build_rows(&states, &cfg, 1100)[0].state, State::Done);
        assert_eq!(build_rows(&states, &cfg, 1400)[0].state, State::Idle);
    }

    #[test]
    fn working_never_decays() {
        let cfg = Config::default();
        let states = vec![st("w1", "working", 1000, 1000)];
        assert_eq!(build_rows(&states, &cfg, 999_999)[0].state, State::Working);
    }

    #[test]
    fn elapsed_is_measured_from_state_since() {
        let states = vec![st("e1", "working", 1000, 1000)];
        assert_eq!(build_rows(&states, &Config::default(), 1133)[0].elapsed_secs, 133);
    }

    #[test]
    fn done_row_carries_last_assistant_message_as_subtitle() {
        let mut s = st("s1", "done", 1000, 1000);
        s.last_assistant_message = Some("已修复排版，共 12 处".into());
        let rows = build_rows(&[s], &Config::default(), 1100);
        assert_eq!(rows[0].subtitle.as_deref(), Some("已修复排版，共 12 处"));
    }

    #[test]
    fn aggregate_picks_highest_priority_state() {
        // 与列表排序**共用** `priority`，所以它也随 2026-09-17 的新口径而变化：
        // 完成组（这里用 `idle`）现在高于"待办"（`waiting`）。
        let states = vec![st("a", "idle", 0, 1), st("b", "working", 0, 2), st("c", "waiting", 0, 3)];
        let rows = build_rows(&states, &Config::default(), 100);
        assert_eq!(aggregate(&rows), Some(State::Idle), "完成组 > 待办 > 工作中");
        // 出错仍然压过一切
        let with_error = vec![st("a", "idle", 0, 1), st("b", "error", 0, 2)];
        let rows = build_rows(&with_error, &Config::default(), 100);
        assert_eq!(aggregate(&rows), Some(State::Error));
    }

    #[test]
    fn aggregate_of_empty_is_none() {
        assert_eq!(aggregate(&[]), None);
    }

    #[test]
    fn empty_input_yields_no_rows() {
        assert!(build_rows(&[], &Config::default(), 100).is_empty());
    }

    // ── 来源分区（2026-11-24 用户裁定："claude 会话和 dsh 会话要分开"） ──

    fn dsh(id: &str, state: &str, since: i64) -> SessionState {
        let mut s = st(id, state, since, since);
        s.provider = Some("dsh".into());
        s
    }

    fn hermes(id: &str, state: &str, since: i64) -> SessionState {
        let mut s = st(id, state, since, since);
        s.provider = Some("hermes".into());
        s
    }

    #[test]
    fn sessions_are_grouped_by_source_in_the_ruled_order() {
        // 故意让后两段处于"更该靠前"的状态（错误组），Claude 行处于工作中组：
        // 来源是**第一关键字**，组内优先级不能把 dsh / hermes 提到 Claude 前面。
        let states = vec![
            hermes("hermes-err", "error", 10),
            dsh("session-err", "error", 10),
            st("claude-work", "working", 10, 10),
            dsh("session-work", "working", 10),
            st("claude-done", "done", 10, 10),
            hermes("hermes-work", "working", 10),
        ];
        let rows = build_rows(&states, &Config::default(), 100);
        let sources: Vec<Source> = rows.iter().map(|r| r.source).collect();
        assert_eq!(
            sources,
            vec![
                Source::Hermes,
                Source::Hermes,
                Source::Claude,
                Source::Claude,
                Source::Dsh,
                Source::Dsh
            ],
            "Hermes → Claude → dsh（Hermes 置顶，用户 2026-11-30）；组内仍按错误>完成>待办>工作"
        );
        assert_eq!(rows[0].session_id, "hermes-err", "hermes 组内仍是错误优先");
        assert_eq!(rows[4].session_id, "session-err", "dsh 组内仍是错误优先");
    }

    #[test]
    fn section_count_is_the_number_of_source_boundaries() {
        let two = build_rows(
            &[st("c", "working", 10, 10), dsh("d", "working", 10)],
            &Config::default(),
            100,
        );
        assert_eq!(section_count(&two), 1, "两个来源 ⇒ 一条分区标题");

        let three = build_rows(
            &[
                st("c", "working", 10, 10),
                dsh("d", "working", 10),
                hermes("h", "working", 10),
            ],
            &Config::default(),
            100,
        );
        assert_eq!(section_count(&three), 2, "三个来源 ⇒ 两条分区标题");

        let only_claude = build_rows(&[st("c", "working", 10, 10)], &Config::default(), 100);
        assert_eq!(section_count(&only_claude), 0, "只有 Claude 时不需要分区标题");

        let only_dsh = build_rows(&[dsh("d", "working", 10)], &Config::default(), 100);
        assert_eq!(section_count(&only_dsh), 0, "只有 dsh 时也不需要");

        let only_hermes = build_rows(&[hermes("h", "working", 10)], &Config::default(), 100);
        assert_eq!(section_count(&only_hermes), 0, "只有 hermes 时也不需要");
    }

    // ── 上下文来源（方案 §6）：会话自带的数优先，缺失才回落 ──

    #[test]
    fn a_sessions_own_context_beats_the_global_limit() {
        let mut d = dsh("session-1", "working", 10);
        d.context_tokens = Some(250_000);
        d.context_limit = Some(1_000_000);
        let mut cfg = Config::default();
        cfg.context_limit = Some(100_000); // 全局配置必须输给会话自带的
        let rows = build_rows(&[d], &cfg, 100);
        assert_eq!(rows[0].context_tokens, Some(250_000));
        assert_eq!(rows[0].context_limit, Some(1_000_000));
        assert!((rows[0].context_pct.unwrap() - 0.25).abs() < 1e-6);
    }

    #[test]
    fn a_session_without_its_own_limit_falls_back_to_the_global_one() {
        let mut d = dsh("session-1", "working", 10);
        d.context_tokens = Some(50_000);
        let mut cfg = Config::default();
        cfg.context_limit = Some(100_000);
        let rows = build_rows(&[d], &cfg, 100);
        assert_eq!(rows[0].context_limit, Some(100_000));
        assert!((rows[0].context_pct.unwrap() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn no_context_facts_means_no_percentage() {
        // 没有 token 数、也没有上限 ⇒ 不许编百分比（界面显示 `上下文 --`）
        let rows = build_rows(&[dsh("session-1", "working", 10)], &Config::default(), 100);
        assert_eq!(rows[0].context_tokens, None);
        assert_eq!(rows[0].context_pct, None);
    }
}

#[cfg(test)]
mod wire_tests {
    use super::*;
    use crate::config::Config;
    use crate::state::SessionState;
    use crate::transcript::Delta;
    use std::collections::HashMap;

    fn st(id: &str) -> SessionState {
        SessionState {
            session_id: id.into(),
            cwd: "D:\\work\\proj".into(),
            provider: None,
            context_tokens: None,
            context_limit: None,
            transcript_path: None,
            display_name: Some("样例项目".into()),
            claude_pid: None,
            claude_start: None,
            nested: None,
            state: "working".into(),
            state_since: 0,
            last_event: "X".into(),
            last_event_at: 0,
            last_assistant_message: None,
            notification_message: None,
            transcript_offset: 0,
        }
    }

    #[test]
    fn pending_subagents_keep_a_stopped_session_showing_as_working() {
        // 用户 2026-09-15 实测反馈：子代理在干活、main 已经 `Stop` 在等它的时候，
        // 界面显示的是"完成" —— **与事实相反**（活还在干）。main 的 `Stop` 只说明
        // "主循环把控制权交出去了"，不说明会话闲下来了。
        let cfg = Config::default();
        let mut stopped = st("a");
        stopped.state = "done".into();
        stopped.state_since = 100; // 刚完成、还没到 idle 衰减

        let with_agents = Delta {
            pending_agents: ["call_1".to_string()].into(),
            ..Default::default()
        };
        let rows = build_rows_with_deltas(
            &[stopped.clone()],
            &HashMap::from([("a".to_string(), with_agents)]),
            &cfg,
            100,
        );
        assert_eq!(rows[0].state, State::Working, "有子代理在跑时不能显示完成");

        // **后台/续跑**的子代理走的是另一个集合（`bg_agents`），覆盖必须一视同仁：
        // 2026-10-26 用户报的"明明有子代理，但是还是显示完成"就是 `SendMessage` 续跑
        // 没有进集合 —— 状态文件里写着 `done`，而子代理正在干活。
        let resumed = Delta {
            bg_agents: ["send_1".to_string()].into(),
            ..Default::default()
        };
        let rows = build_rows_with_deltas(
            &[stopped.clone()],
            &HashMap::from([("a".to_string(), resumed)]),
            &cfg,
            100,
        );
        assert_eq!(
            rows[0].state,
            State::Working,
            "续跑（SendMessage）的后台子代理也必须把完成顶成工作中"
        );
        assert_eq!(rows[0].subagent_count, 1, "子代理计数要含后台/续跑的");

        // **反向对照**：没有子代理时**必须**保持 Done —— 别把这条覆盖写成无条件的，
        // 那会让所有完成态永远显示"工作中"。
        let no_agents = Delta { pending_agents: Default::default(), ..Default::default() };
        let rows = build_rows_with_deltas(
            &[stopped],
            &HashMap::from([("a".to_string(), no_agents)]),
            &cfg,
            100,
        );
        assert_eq!(rows[0].state, State::Done, "没有子代理时该是什么就是什么");
    }

    #[test]
    fn a_running_background_command_keeps_a_stopped_session_showing_as_working() {
        // 用户 2026-10-30 报："有时候后台在运行程序，但是 HUD 不显示" —— 主代理 `Stop`
        // 之后 `Bash run_in_background` 起的脚本还在跑，界面不能写"完成/待命"。
        let cfg = Config::default();
        let mut stopped = st("a");
        stopped.state = "done".into();
        stopped.state_since = 100;
        let bg = Delta {
            bg_tasks: [("b6h12wle0".to_string(), "call_b1".to_string())].into(),
            ..Default::default()
        };
        let rows = build_rows_with_deltas(
            &[stopped.clone()],
            &HashMap::from([("a".to_string(), bg.clone())]),
            &cfg,
            100,
        );
        assert_eq!(rows[0].state, State::Working, "后台命令在跑时不能显示完成");
        assert_eq!(rows[0].bg_task_count, 1);
        assert_eq!(rows[0].subagent_count, 0, "后台命令不是子代理，两个计数不能混");

        // `Waiting`（等你确认）不能被降级 —— 与子代理那条覆盖同一口径。
        let mut waiting = stopped.clone();
        waiting.state = "waiting".into();
        let rows = build_rows_with_deltas(
            &[waiting],
            &HashMap::from([("a".to_string(), bg)]),
            &cfg,
            100,
        );
        assert_eq!(rows[0].state, State::Waiting, "等你确认不能被后台命令降级成工作中");
    }

    #[test]
    fn pending_subagents_do_not_downgrade_a_call_for_help() {
        // **只覆盖 `Done` / `Idle` 两档**：`Waiting`（等你确认）与 `Error` 更**需要你
        // 动手**，把它们降级成"工作中"会把真正该看的那个提示藏掉。
        let cfg = Config::default();
        let mut waiting = st("a");
        waiting.state = "waiting".into();
        let with_agents = Delta {
            pending_agents: ["call_1".to_string()].into(),
            ..Default::default()
        };
        let rows = build_rows_with_deltas(
            &[waiting],
            &HashMap::from([("a".to_string(), with_agents)]),
            &cfg,
            100,
        );
        assert_eq!(rows[0].state, State::Waiting, "等你确认不能被降级成工作中");

        // 出错同理
        let mut failed = st("a");
        failed.state = "error".into();
        let rows = build_rows_with_deltas(
            &[failed],
            &HashMap::from([(
                "a".to_string(),
                Delta {
                    pending_agents: ["call_1".to_string()].into(),
                    ..Default::default()
                },
            )]),
            &cfg,
            100,
        );
        assert_eq!(rows[0].state, State::Error, "出错不能被降级成工作中");
    }

    /// **活动胜过终态**：转录在本状态定下来之后又动过 ⇒ 它其实在干活。
    ///
    /// 用户 2026-09-16 报的"明明在工作，却显示等待确认或完成"，根因不是延迟，是两个
    /// **一个 hook 事件都不会发**的工作期（权限批了之后 / 后台子代理干完自动唤醒的回合），
    /// 详见 `build_rows_with_deltas` 里那条覆盖的注释。这组用例把四种组合钉死：
    /// 两个"该被顶成工作中"，两个**反向对照**（不许无条件顶）。
    #[test]
    fn transcript_activity_beats_a_stale_waiting_or_done() {
        let cfg = Config::default();
        let moved = |t: i64| Delta { last_line_at: Some(t), ..Default::default() };
        let idle_transcript = Delta { last_line_at: Some(50), ..Default::default() };

        // 夹具：`state_since` 与 `last_event_at` **一起给**。
        //
        // 真机上两者恒有 `last_event_at >= state_since`（同一个时钟；`state_since` 抄的是
        // 更早那次事件的 `now`，见 `hook.rs`）。旧夹具只写 `state_since`、把 `last_event_at`
        // 留在 0 —— 那是**现实里不存在的组合**。2026-10-12 把判据锚点从前者换成后者时，
        // ③④⑥⑦' 四条集体变红（`last_line_at=50 > 0+2`）；红得好：说明这些夹具从来没测到
        // "锚点是哪一个"，**夹具与真实对象不一致就是测另一个世界**（本项目的账）。
        let at = |state: &str, t: i64| {
            let mut s = st("a");
            s.state = state.into();
            s.state_since = t;
            s.last_event_at = t;
            s
        };

        // ① 等待确认 + 转录在那之后动过（用户刚点了"允许"）⇒ 工作中
        let waiting = at("waiting", 100);
        let rows = build_rows_with_deltas(
            &[waiting],
            &HashMap::from([("a".to_string(), moved(200))]),
            &cfg,
            300,
        );
        assert_eq!(rows[0].state, State::Working, "批了权限之后就该是工作中");

        // ② 完成 + 转录在那之后动过（后台子代理干完把主代理唤醒了）⇒ 工作中
        let done = at("done", 100);
        let rows = build_rows_with_deltas(
            &[done],
            &HashMap::from([("a".to_string(), moved(200))]),
            &cfg,
            300,
        );
        assert_eq!(rows[0].state, State::Working, "被唤醒的回合也是工作中");

        // ③ **反向对照**：真的在等授权时主代理是阻塞的、转录不写新行 ⇒ 必须保持"等待确认"。
        //    写成无条件覆盖的话，这条会红 —— 那会把"真的在等你"藏成"工作中"。
        let waiting = at("waiting", 100);
        let rows = build_rows_with_deltas(
            &[waiting],
            &HashMap::from([("a".to_string(), idle_transcript.clone())]),
            &cfg,
            300,
        );
        assert_eq!(rows[0].state, State::Waiting, "转录没动就该老实显示等待确认");

        // ④ **反向对照**：回合正常结束（最后一行早于 Stop）⇒ 必须保持"完成"。
        //    没有这条，每个回合结束时都会闪成"工作中"。
        let done = at("done", 100);
        let rows = build_rows_with_deltas(
            &[done],
            &HashMap::from([("a".to_string(), idle_transcript)]),
            &cfg,
            300,
        );
        assert_eq!(rows[0].state, State::Done, "正常的完成态不许被顶掉");

        // ⑤ `Error` 不在覆盖范围内：API 挂了是要你动手的档，藏掉就看不见了。
        let failed = at("error", 100);
        let rows = build_rows_with_deltas(
            &[failed],
            &HashMap::from([("a".to_string(), moved(200))]),
            &cfg,
            300,
        );
        assert_eq!(rows[0].state, State::Error, "出错不许被转录活动顶掉");

        // ⑥ 边界：正好等于 `state_since + 余量` **不算**动过（判据是严格大于）。
        //    这条钉的是"余量"的存在 —— 去掉 `+ ACTIVITY_SLACK_SECS` 它就会红。
        let done = at("done", 100);
        let rows = build_rows_with_deltas(
            &[done],
            &HashMap::from([("a".to_string(), moved(102))]),
            &cfg,
            300,
        );
        assert_eq!(rows[0].state, State::Done, "刚结束那一瞬不该闪成工作中");

        // ⑦ ⭐ **上一个 `Stop` 已经过去 5 分钟以上**（超过 `idle_after_sec`）时，
        //    被唤醒的回合仍必须是"工作中"。
        //
        //    这条是上面②的**同一场景、真实时长**版本，也是这组用例原先唯一的漏洞：
        //    ②③④⑤⑥ 的夹具全是 `state_since=100 / now=300`（相隔 200s < 阈值 300s），
        //    **一次都没跨过 `decay`**。而真机上"后台子代理跑超过 5 分钟"是常事 ——
        //    那时 `decay` 先把 `done@T0` 降级成 `Idle`，而覆盖只认 `Waiting | Done`
        //    ⇒ **打不上**，界面上是一个正在烧 token 的会话写着"待命"，计时还在走，
        //    排序还把它扔进"完成/待命"组排到前面（用户 09-17 拍板"工作中的放下边"）。
        //    用户 09-16 报的那句"明明是在工作中，却显示工作完成"在这里**原样复发**。
        let done = at("done", 100);
        let rows = build_rows_with_deltas(
            &[done],
            &HashMap::from([("a".to_string(), moved(400))]),
            &cfg,
            500, // ← now: 距 state_since 400s > idle_after_sec(300) ⇒ 已经 decay 成 Idle
        );
        assert_eq!(
            rows[0].state,
            State::Working,
            "被唤醒的回合哪怕上一个 Stop 已过 5 分钟，也还是工作中"
        );

        // ⑦' **反向对照**：同一个"早就 Stop 过"的会话，转录**没有**再动 ⇒ 必须老实待命。
        //     没有这一条，"把所有 Idle 一律顶成工作中"这种实现也能过 ——
        //     而那样每个空闲会话都会永远显示"工作中"。
        let done = at("done", 100);
        let rows = build_rows_with_deltas(
            &[done],
            &HashMap::from([("a".to_string(), Delta { last_line_at: Some(98), ..Default::default() })]),
            &cfg,
            500,
        );
        assert_eq!(rows[0].state, State::Idle, "转录没再动，就该按 decay 老实显示待命");
    }

    /// ⭐ **同一会话的第二个确认框，界面再也画不出"等待确认"** —— 2026-10-12 真机事故。
    ///
    /// `state_since` 只在状态**真的变化**时刷新（`hook.rs` 的 `if state_changed`）；而
    /// `Notification(permission_prompt)` 落在一个**已经是 `Waiting`** 的会话上时不算变化
    /// ⇒ `state_since` 停在**上一次**等待那一刻，中间那段干活又把转录推得更远
    /// ⇒ `last_line_at > state_since + 2` 恒真 ⇒ 这个会话**从此永远画成"工作中"**，
    /// 哪怕它正卡在框上等你。
    ///
    /// 下面三个数字**全是真机的**（会话 `4473e021`，2026-10-12 上午，epoch 秒）：
    /// `state_since` = 10:45:33（那次等待定格的时刻）→ 接着干了 20 分钟活（转录一直在推进）
    /// → 11:08:16 弹出 `AskUserQuestion`（业务问句此处不抄，一直挂到 11:28:07）
    /// → 通知 11:08:22 到达（= 弹框 + 6s 防抖，分秒对得上）。
    /// 用户 11:20:46 就是看着这个来报的"暂停下来等我决策，HUD 还是显示工作中"。
    #[test]
    fn a_second_prompt_is_not_overwritten_by_activity_from_between_the_two() {
        let cfg = Config::default();
        const SINCE_1ST: i64 = 1_791_773_133; // 10:45:33 第一次等待定格的时刻
        const LINE_BEFORE_2ND: i64 = 1_791_774_496; // 11:08:16 弹框那一刻转录的最后一行
        const NOTIFY_2ND: i64 = 1_791_774_502; // 11:08:22 通知到达（+6s 防抖）
        const ANSWERED: i64 = 1_791_775_687; // 11:28:07 用户答了，转录才又动

        let mut second = st("4473e021");
        second.state = "waiting".into();
        second.state_since = SINCE_1ST; // ← 陈旧：第二次等待**不会**刷新它
        second.last_event_at = NOTIFY_2ND; // ← 每个事件都刷新

        // ① 真机那一刻：转录停在弹框之前 ⇒ 必须老实显示"等待确认"。
        //    锚点若用 `state_since`（1_791_773_133），`LINE_BEFORE_2ND` 比它晚 1363s ⇒
        //    被顶成"工作中" —— 这条用例就是钉这个的。
        let rows = build_rows_with_deltas(
            &[second.clone()],
            &HashMap::from([(
                "4473e021".to_string(),
                Delta { last_line_at: Some(LINE_BEFORE_2ND), ..Default::default() },
            )]),
            &cfg,
            NOTIFY_2ND + 120,
        );
        assert_eq!(
            rows[0].state,
            State::Waiting,
            "第二个确认框弹出来之后，转录没再动 ⇒ 就是等待确认（不许被框前的活动顶掉）"
        );

        // ② **反向对照**：用户答了 ⇒ 转录在**通知之后**又来一行 ⇒ 必须顶成"工作中"。
        //    没有这条，把锚点一棍子打死（干脆不顶）也能过，而那会复发 09-16 报的
        //    "明明在工作，却显示等待确认"。
        let rows = build_rows_with_deltas(
            &[second],
            &HashMap::from([(
                "4473e021".to_string(),
                Delta { last_line_at: Some(ANSWERED), ..Default::default() },
            )]),
            &cfg,
            ANSWERED + 120,
        );
        assert_eq!(rows[0].state, State::Working, "答完就该是工作中");
    }

    #[test]
    fn delta_supplies_detail_progress_and_context_pct() {
        let mut cfg = Config::default();
        cfg.context_limit = Some(1_000_000);
        let mut deltas = HashMap::new();
        deltas.insert(
            "a".to_string(),
            Delta {
                context_tokens: Some(363_026),
                ai_title: None,
                last_tool: Some("Bash".into()),
                last_tool_detail: Some("cargo test".into()),
                interrupted: false,
                step_count: 12,
                pending_agents: ["call_1".to_string(), "call_2".to_string()].into(),
                // 会话名那三档与本用例无关，用 `..Default::default()` 免得每次加字段
                // 都要回来补（本文件里其余的 `Delta` 构造早已是这个写法）。
                ..Default::default()
            },
        );

        let rows = build_rows_with_deltas(&[st("a")], &deltas, &cfg, 100);
        let r = &rows[0];
        assert_eq!(r.detail.as_deref(), Some("Bash · cargo test"));
        assert_eq!(r.context_tokens, Some(363_026));
        assert!((r.context_pct.unwrap() - 0.363026).abs() < 1e-6);
        assert_eq!(r.progress, Progress::Steps(12));
        assert_eq!(r.subagent_count, 2, "两个未配对的 Agent 调用 = 两个在跑的子代理");
    }

    #[test]
    fn an_unset_context_limit_yields_no_percentage() {
        // 用户跳过首次运行的询问（或手删了配置里的 context_limit）时，
        // 百分比必须是"没有"，而不是按某个默认值算出来的数 —— 后者看起来合理但会错数倍。
        let cfg = Config::default();
        assert_eq!(cfg.context_limit, None);
        let mut deltas = HashMap::new();
        deltas.insert(
            "a".to_string(),
            Delta { context_tokens: Some(363_026), ..Default::default() },
        );
        let rows = build_rows_with_deltas(&[st("a")], &deltas, &cfg, 100);
        assert_eq!(rows[0].context_tokens, Some(363_026), "token 数照常给");
        assert!(rows[0].context_pct.is_none(), "上限未知时不得编造百分比");
    }

    #[test]
    fn session_without_delta_degrades_gracefully() {
        let cfg = Config::default();
        let rows = build_rows_with_deltas(&[st("a")], &HashMap::new(), &cfg, 100);
        assert!(rows[0].detail.is_none());
        assert!(rows[0].context_pct.is_none());
        assert_eq!(rows[0].progress, Progress::None);
        // 读不到 transcript ≠ 有子代理在跑：这条必须钉住，否则"没子代理却显示
        // 子代理 0/1"这类误报会从 view 层漏进界面。
        assert_eq!(rows[0].subagent_count, 0);
    }

    #[test]
    fn delta_with_no_pending_agents_yields_zero() {
        // 有 delta、但里面没有任何未配对的 Agent（就是"没有子代理"的日常状态）。
        let cfg = Config::default();
        let mut deltas = HashMap::new();
        deltas.insert(
            "a".to_string(),
            Delta { context_tokens: Some(1000), step_count: 3, ..Default::default() },
        );
        let rows = build_rows_with_deltas(&[st("a")], &deltas, &cfg, 100);
        assert_eq!(rows[0].subagent_count, 0);
    }

    #[test]
    fn interrupted_delta_beats_zero_step_count() {
        // 账本 #98：interrupted 的优先级在 view 层没有任何测试。真实数据里
        // interrupted 总是伴随 `step_count == 0`（被打断那行的 content 是空串 →
        // 不算 tool_result 载体 → `parse_delta` 同时把步数归零），所以这正是
        // "让步数参与判断"的写法会走错的那个输入：它会把"被打断"误读成"刚开新一轮"。
        let cfg = Config::default();
        let mut deltas = HashMap::new();
        deltas.insert(
            "a".to_string(),
            Delta {
                interrupted: true,
                step_count: 0,
                ..Default::default()
            },
        );
        let rows = build_rows_with_deltas(&[st("a")], &deltas, &cfg, 100);
        assert_eq!(rows[0].state, State::Interrupted, "打断是权威信号，优先于步数");
        assert_eq!(rows[0].progress, Progress::Steps(0), "步数照常为 0，不影响状态判定");
    }

    #[test]
    fn build_rows_still_works_as_before() {
        // Task 10 的老签名必须保持可用，而且必须与**委托目标的行为逐字段等价**：
        // 只断言 `len() == 1` 是用例账本点名的那种"只测签名可用性、一行生产代码都没
        // 测到"的写法 —— 委托时传错参数（例如传了非空 map）、或将来两边分叉都不会
        // 被发现。取两个状态不同的会话，让排序、subtitle 分支也被覆盖到。
        let cfg = Config::default();

        let mut waiting = st("a");
        waiting.state = "waiting".into();
        waiting.last_event_at = 10;
        waiting.notification_message = Some("需要授权".into());
        let mut done = st("b");
        done.state = "done".into();
        done.last_event_at = 20;
        done.last_assistant_message = Some("已修复排版，共 12 处".into());
        let states = vec![waiting, done];

        let via_old = build_rows(&states, &cfg, 100);
        let via_new = build_rows_with_deltas(&states, &HashMap::new(), &cfg, 100);

        assert_eq!(via_old.len(), 2, "老签名必须保持可用");
        assert_eq!(via_old.len(), via_new.len());
        for (a, b) in via_old.iter().zip(via_new.iter()) {
            assert_eq!(a.session_id, b.session_id);
            assert_eq!(a.name, b.name);
            assert_eq!(a.state, b.state);
            assert_eq!(a.elapsed_secs, b.elapsed_secs);
            assert_eq!(a.detail, b.detail);
            assert_eq!(a.context_tokens, b.context_tokens);
            assert_eq!(a.context_limit, b.context_limit);
            assert_eq!(a.context_pct, b.context_pct);
            assert_eq!(a.progress, b.progress);
            assert_eq!(a.subtitle, b.subtitle);
            assert_eq!(a.subagent_count, b.subagent_count);
        }
        // 顺带：老签名走的是"无 delta"通路，所以 detail/占比/步数一律留空
        assert!(via_old.iter().all(|r| r.detail.is_none() && r.progress == Progress::None));
    }
}
