//! 光标的**屏幕坐标**（Win32 直调）。
//!
//! ## 为什么需要一个独立模块
//!
//! 挂件的移动与缩放都是"自己算"的（见 `ui::apply_drag`）：每帧读光标位置，推出新的窗口几何，
//! 再发 `OuterPosition` + `InnerSize`。**光标位置必须与窗口位置无关** —— 否则会形成
//! 正反馈：窗口被自己推着跑，每帧越推越远。
//!
//! egui 手里的指针是"窗口内坐标"，窗口一移动它就过期；把它与"当前窗口原点"相加，
//! 相当于把**窗口自己的位移**又算了一遍成"鼠标移动"。实测（2026-09-17）：按住左缘不动
//! 6 秒，窗口从 5942 涨到 6582pt、原点跑到 x = −4020，最后整个程序卡死。
//!
//! `GetCursorPos` 给的是**屏幕坐标**，窗口怎么动都不影响它 ⇒ 那条回路根本不存在。
//!
//! ## 风格
//!
//! 与 `dialog.rs` / `procinfo.rs` 一致：`#[link]` 只声明需要的那一个函数，
//! **不引 `windows` crate** —— 本项目依赖保持精简（edition 2024 起 extern 块必须是
//! `unsafe extern`；rustdoc 不为 extern 块生成文档，故用普通注释）。
//!
//! ⚠️ **本模块的函数没有单测**（要真有鼠标与屏幕）。它是"取数"那一层；
//! 用这个数的几何计算（`ui::apply_drag`）是纯函数，那边有测试钉着 ——
//! 包括"光标不动 ⇒ 几何不动"这条**正是本次事故的不变量**。

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetCursorPos(p: *mut Point) -> i32;
    fn GetAsyncKeyState(v_key: i32) -> i16;
    fn GetDoubleClickTime() -> u32;
}

/// 左键**此刻**是不是还按着（向系统要，不猜）。
///
/// 为什么需要它：拖动会话的结束条件是"egui 说松手了"—— 那是个**事件**。事件会丢：
/// 2026-09-29 的合成输入实测里，`WM_LBUTTONUP` 被 egui-winit 丢掉（那一步要求
/// `pointer_pos_in_points` 是 `Some`，而指针当时被判为"已离开窗口"），于是
/// `down` 一直是 `true`、会话永不结束、**窗口会一直跟着光标跑**。
///
/// 这不是新坑，是本仓坑 #9 的同一条教训：**事件驱动的状态必须有一条证据驱动的兜底**
/// （那边是"转录在长 ⇒ 覆盖成工作中"）。这里就是"键还按着吗"问系统一句。
pub fn left_button_down() -> bool {
    const VK_LBUTTON: i32 = 0x01;
    // SAFETY: 无参数、无指针；`GetAsyncKeyState` 返回的是键状态位，
    // 最高位（0x8000）为 1 表示"此刻按着"。
    let state = unsafe { GetAsyncKeyState(VK_LBUTTON) };
    (state as u16 & 0x8000) != 0
}

/// 光标的屏幕坐标，单位是 **Win32 的物理像素**（`GetCursorPos` 的原生单位）。
///
/// ⚠️ egui 的窗口矩形 / 指针 / `OuterPosition` 都是**逻辑点**：拿这个数进拖拽数学
/// 之前必须除以 `ctx.pixels_per_point()`（见 `ui::handle_window_drag` 的"单位边界"）。
/// 100% 缩放下两者同值，125% / 150% 下直接混用会让窗口"跑得比鼠标快"。
///
/// 失败（极少见，例如会话被切换）时返回 `None` —— 调用方**什么都不做**，
/// 而不是拿别的数顶上：缩放期间少发一帧命令无害，拿错数会推着窗口跑。
pub fn screen_pos() -> Option<crate::geom::Vec2> {
    let mut p = Point { x: 0, y: 0 };
    // SAFETY: `p` 是本函数栈上的合法结构体；`GetCursorPos` 只写这一个结构，
    // 且按文档在失败时返回 0（此时我们不读它的内容）。
    let ok = unsafe { GetCursorPos(&mut p) };
    if ok == 0 {
        None
    } else {
        Some(crate::geom::vec2(p.x as f32, p.y as f32))
    }
}

/// 系统设定的**双击间隔**（毫秒），即控制面板「鼠标 → 双击速度」那个值。
///
/// Windows 默认 **500 ms**，而 egui 0.36 的 `InputOptions::max_double_click_delay`
/// 默认只有 **0.3 s** —— 用户 2026-12-03 报的「HUD 上改名要点好几次才成功」与这个
/// 差异吻合（比系统慢的双击在 egui 眼里是两次单击）。挂件启动时用这个数覆盖 egui 的默认值。
///
/// 取不到（返回 0）时返回 `None`，调用方**保持 egui 的默认值**，不猜一个数。
pub fn double_click_ms() -> Option<u32> {
    // SAFETY: 无参数、无指针，返回系统设置的一个整数。
    let ms = unsafe { GetDoubleClickTime() };
    (ms > 0).then_some(ms)
}

/// 把系统给的双击间隔（ms）换算成 egui 要的秒数，并夹到 `[0.2, 1.0]`。
///
/// - **下限 0.2 s**：系统设置允许 100–900 ms，但低于 0.2 s 的双击窗口会让"点两下"
///   几乎不可能命中；0.2 只是兜底，正常机器不会走到。
/// - **上限 1.0 s**：再长会把两次**无关的**单击粘成一次双击 —— 改名的入口会变得
///   过于敏感（用户点一下行、隔一秒再点另一处，就被判成双击）。
///
/// 纯函数：取值来自系统，但换算与夹取可以在测试里钉住。
pub fn clamp_double_click_secs(ms: u32) -> f64 {
    (ms as f64 / 1000.0).clamp(0.2, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_double_click_time_is_converted_to_seconds() {
        // Windows 默认 500 ms —— 正是 egui 默认 0.3 s 之外的那一档。
        assert!((clamp_double_click_secs(500) - 0.5).abs() < 1e-9);
        assert!((clamp_double_click_secs(300) - 0.3).abs() < 1e-9);
    }

    #[test]
    fn absurd_system_values_are_clamped_on_both_ends() {
        // 下限：再快也不低于 0.2 s（否则双击不可能命中）
        assert!((clamp_double_click_secs(100) - 0.2).abs() < 1e-9);
        assert!((clamp_double_click_secs(0) - 0.2).abs() < 1e-9);
        // 上限：再慢也不超过 1.0 s（否则两次无关单击会被粘成双击）
        assert!((clamp_double_click_secs(900) - 0.9).abs() < 1e-9);
        assert!((clamp_double_click_secs(5000) - 1.0).abs() < 1e-9);
    }
}
