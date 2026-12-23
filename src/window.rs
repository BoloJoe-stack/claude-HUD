//! 窗口几何的**当场**应用（Win32 `SetWindowPos`）。
//!
//! ## 为什么不能再用 `ViewportCommand::OuterPosition` / `InnerSize`
//!
//! egui 的视口命令是**排队**的：`send_viewport_cmd` 只是往队列里放一条，真正落到窗口上
//! 是在**这一帧画完之后**（`egui-winit` 在事件循环末尾统一执行）。于是每一帧的形态是：
//!
//! ```text
//! 按"当前窗口尺寸 W"排版 → 画 → 把窗口改成 W'
//! ```
//!
//! 对**会移动原点**的边（左 / 上）来说，钉住的那条对边在屏幕上不动，而右对齐的内容
//! （右侧状态词与计时是 `max_rect().right() − offset` 画出来的）是按旧宽度 W 排的 ⇒
//! 合成到屏幕上时，它离真正的右边缘差**一个"这一帧的鼠标位移"**，下一帧再跳回来。
//!
//! 2026-12-03 用户报的「拖左边改宽度时，右边的状态词和时间在抖」就是它。实测（按帧抓
//! 桌面，量"最右文字像素到窗口右缘"的距离）：
//!
//! | 状态 | 距离 |
//! |---|---|
//! | 静止 | 恒 **9** px |
//! | 往左拖（变宽） | 9 / 11 / 13 / 15 之间跳 |
//! | 往右拖（变窄） | 5 / 7 / 9 之间跳 |
//!
//! 幅度正好等于每帧的鼠标位移。**右/下边不发作**：那两条边不移动原点，左对齐的内容
//! 跟着窗口一起动，看不出来；**上边**也不发作，因为面板里没有"贴着下缘"的内容。
//!
//! ## 改法
//!
//! 把几何**在排版之前**直接落到窗口上，并让这一帧的版面也按新尺寸排（`App::ui` 里
//! `ui.set_max_size`）。这样"合成时窗口多大、画的就是多大"，误差一个像素都没有；
//! 顺带把窗口跟手的**一帧延迟**也去掉（原先窗口总是落后光标一帧）。
//!
//! 风格与 `cursor.rs` / `screen.rs` 一致：`#[link]` 只声明用到的那一个函数，
//! 不引 `windows` crate。

use crate::geom::{Pos2, Vec2};

/// 不动尺寸（只挪位置）。
const SWP_NOSIZE: u32 = 0x0001;
/// 不改 Z 序（挂件可能置顶，改 Z 序会把它掉到别的窗口后面）。
const SWP_NOZORDER: u32 = 0x0004;
/// 不激活窗口（拖动过程中抢焦点会让别的窗口失焦）。
const SWP_NOACTIVATE: u32 = 0x0010;

#[link(name = "user32")]
unsafe extern "system" {
    fn SetWindowPos(
        hwnd: *mut core::ffi::c_void,
        insert_after: *mut core::ffi::c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateRectRgn(x1: i32, y1: i32, x2: i32, y2: i32) -> *mut core::ffi::c_void;
    fn DeleteObject(obj: *mut core::ffi::c_void) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SetWindowRgn(hwnd: *mut core::ffi::c_void, rgn: *mut core::ffi::c_void, redraw: i32) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn GetWindowLongPtrW(hwnd: *mut core::ffi::c_void, index: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: *mut core::ffi::c_void, index: i32, value: isize) -> isize;
}

// ⚠️ 与本模块其余部分无关：这条是**去窗口边框**用的，见 [`remove_border`]。
#[link(name = "dwmapi")]
unsafe extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: *mut core::ffi::c_void,
        attr: u32,
        value: *const core::ffi::c_void,
        size: u32,
    ) -> i32;
}

/// 逻辑点 → `SetWindowPos` 要的**物理像素**。
///
/// 纯函数（`ppp` 与坐标都在外面给），所以能被单测钉住 —— 这一层错一个比例，
/// 125% / 150% 下窗口就会"跑得比鼠标快"（与 `screen` 那次兼容性检查同源）。
///
/// `size` 为 `None` = 只动位置。返回值 `None` = 算不出来（NaN / 非正 `ppp`），
/// 调用方**什么都不做** —— 与 `cursor` / `screen` 同一条纪律：拿错数会把窗口推着跑。
pub fn to_pixels(
    pos: Pos2,
    size: Option<Vec2>,
    ppp: f32,
) -> Option<(i32, i32, Option<(i32, i32)>)> {
    if !(ppp.is_finite() && ppp > 0.0) || !pos.x.is_finite() || !pos.y.is_finite() {
        return None;
    }
    let px = (pos.x * ppp).round();
    let py = (pos.y * ppp).round();
    if !px.is_finite() || !py.is_finite() {
        return None;
    }
    let size = match size {
        None => None,
        Some(s) => {
            if !s.x.is_finite() || !s.y.is_finite() {
                return None;
            }
            let w = (s.x * ppp).round().max(1.0);
            let h = (s.y * ppp).round().max(1.0);
            if !w.is_finite() || !h.is_finite() {
                return None;
            }
            Some((w as i32, h as i32))
        }
    };
    Some((px as i32, py as i32, size))
}

/// 把窗口**立刻**挪到 `pos`（`outer` 为 `Some` 时同时改外框尺寸）。返回是否成功。
///
/// ⚠️ 尺寸参数是**外框**（`SetWindowPos` 的语义），不是内框：无边框窗口两者相等，
/// 但调用方仍要按外框传 —— 见 `ui::plan_drag` 里 `size` / `inner` 的分工。
///
/// 失败（极少见，例如窗口正在销毁）只返回 `false`：这一帧没动，下一帧会重算重发，
/// 不需要额外处理，也**不要**退回视口命令 —— 那条路正是本次要绕开的。
pub fn apply(hwnd: isize, ppp: f32, pos: Pos2, outer: Option<Vec2>) -> bool {
    let Some((x, y, size)) = to_pixels(pos, outer, ppp) else {
        return false;
    };
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
    let (cx, cy) = match size {
        Some((w, h)) => (w, h),
        None => {
            flags |= SWP_NOSIZE;
            (0, 0)
        }
    };
    // SAFETY: `hwnd` 是本进程的顶层窗口句柄（由 `eframe::Frame` 给的原生句柄转来）；
    // `insert_after` 传空且带 `SWP_NOZORDER` 时系统不看它。返回值 0 表示失败，
    // 只用于返回给调用方，不做别的。
    unsafe {
        SetWindowPos(
            hwnd as *mut core::ffi::c_void,
            core::ptr::null_mut(),
            x,
            y,
            cx,
            cy,
            flags,
        ) != 0
    }
}

/// 去掉 DWM 画在窗口**最外圈**的那 1px 边框。
///
/// ## 它为什么平时看不见、一拖动就冒出来
///
/// 窗口是 `with_decorations(false)` 建的，但 Win32 样式里仍带着
/// `WS_CAPTION | WS_THICKFRAME`（2026-12-04 实测 `style=0x16CF0000`），Windows 11 会给
/// 这种窗口在最外圈画一条 1px 边框。平时窗口正好等于面板，那条边被面板的纯白填充盖住；
/// **画布一铺开**（拖动期间窗口比面板大得多），它就成了一条从面板一路拉到屏幕边缘的
/// **白线** —— 用户 2026-12-04 报的「拖动后还是拉伸到贴近屏幕边缘，不过只有边框的白线」
/// 就是它，不是版面。
///
/// `DWMWA_BORDER_COLOR`（34）取 `DWMWA_COLOR_NONE`（0xFFFFFFFE）= 不画边框。
/// Windows 10 早期版本没有这个属性，调用失败即保持原样（无害，返回 `false`）。
pub fn remove_border(hwnd: isize) -> bool {
    const DWMWA_BORDER_COLOR: u32 = 34;
    const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;
    let value: u32 = DWMWA_COLOR_NONE;
    // SAFETY: `hwnd` 是本进程的顶层窗口句柄；`value` 指向一个存活的 u32，长度 4 与声明一致。
    let dwm_ok = unsafe {
        DwmSetWindowAttribute(
            hwnd as *mut core::ffi::c_void,
            DWMWA_BORDER_COLOR,
            &value as *const u32 as *const core::ffi::c_void,
            4,
        ) == 0
    };
    dwm_ok && ensure_borderless(hwnd)
}

/// **真正管用的那一半**：把 `WS_CAPTION | WS_THICKFRAME` 从窗口样式里拿掉，
/// 让客户区从 (0,0) 开始。幂等 —— 每帧调都行。
///
/// 只设 `DWMWA_BORDER_COLOR` **不够** —— 2026-12-04 实测：设完 `DwmSetWindowAttribute`
/// 返回 0（成功），但那 1px 还在。再用 `GetClientRect` / `ClientToScreen` 量一下就明白了：
///
/// ```text
/// winrect   = 2152,435,2309,839
/// client    = (0,0,157,404)   屏幕原点 = 2152,436   ← 客户区比窗口**低了 1px**
/// ```
///
/// 客户区被顶下去 1px ⇒ 窗口最上面那一行是**非客户区**，由系统按窗口边框色刷成浅色。
/// 平时窗口=面板，这一行被面板白底盖住；画布一铺开就成了一条横贯屏幕的白线。
/// DWM 的"边框颜色"属性管的不是它，必须把样式位去掉，让客户区从 (0,0) 开始。
///
/// 为什么要**每帧**调：建窗时改掉的样式位会被 **winit 自己再写回去**（它缓存着
/// "有无装饰 / 可否缩放"那套状态，在显示、换缩放比等时机整份重新应用）。实测：在建窗口
/// 的回调里改完、当场是对的，过一帧再看 `WS_CAPTION` 又回来了。之后每帧核一次：
/// 样式对了一次 `GetWindowLongPtr` 就返回，不对就改回去。
pub fn ensure_borderless(hwnd: isize) -> bool {
    const GWL_STYLE: i32 = -16;
    const WS_CAPTION: i32 = 0x00C0_0000;
    const WS_THICKFRAME: i32 = 0x0004_0000;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOZORDER: u32 = 0x0004;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_FRAMECHANGED: u32 = 0x0020;
    unsafe {
        let style = GetWindowLongPtrW(hwnd as *mut core::ffi::c_void, GWL_STYLE) as i32;
        let want = style & !(WS_CAPTION | WS_THICKFRAME);
        if want == style {
            return true;
        }
        SetWindowLongPtrW(hwnd as *mut core::ffi::c_void, GWL_STYLE, want as isize);
        // 样式改了必须让系统重算一次非客户区，否则窗口还按旧样式合成。
        SetWindowPos(
            hwnd as *mut core::ffi::c_void,
            core::ptr::null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) != 0
    }
}

/// 把窗口的**区域**设成矩形 `local`（**窗口局部坐标，逻辑点**）。
///
/// 区域之外的像素既不绘制也不接受点击 —— 这是"窗口常驻整块显示器、但只有面板那块能用"
/// 的关键：桌面别的地方照常点得到，而窗口的几何变化（`SetWindowPos`）在区域外看不见。
///
/// 成功时系统接管 `HRGN` 的所有权（不要 `DeleteObject`）；失败要自己删，否则泄漏。
pub fn set_region(hwnd: isize, local: crate::geom::Rect, ppp: f32) -> bool {
    let Some((x, y, Some((w, h)))) = to_pixels(local.min, Some(local.size()), ppp) else {
        return false;
    };
    // SAFETY: `hwnd` 是本进程的顶层窗口句柄；`CreateRectRgn` 返回的句柄在使用前判空，
    // 失败分支自己回收（`SetWindowRgn` 失败时系统**不**接管所有权）。
    unsafe {
        let rgn = CreateRectRgn(x, y, x.saturating_add(w), y.saturating_add(h));
        if rgn.is_null() {
            return false;
        }
        if SetWindowRgn(hwnd as *mut core::ffi::c_void, rgn, 1) == 0 {
            let _ = DeleteObject(rgn);
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_are_converted_to_physical_pixels() {
        // 150%：15pt 的位移必须是 22.5px → 23px（四舍五入），不是 15。
        let (x, y, size) = to_pixels(Pos2::new(10.0, 20.0), Some(Vec2::new(320.0, 380.0)), 1.5)
            .expect("正常输入");
        assert_eq!((x, y), (15, 30));
        assert_eq!(size, Some((480, 570)));
    }

    #[test]
    fn a_move_has_no_size() {
        let (_, _, size) = to_pixels(Pos2::new(1.0, 2.0), None, 1.0).expect("正常输入");
        assert_eq!(size, None, "移动不该带尺寸 —— 带了就会被按多余的尺寸重设一次");
    }

    #[test]
    fn absurd_inputs_are_rejected_instead_of_pushing_the_window_somewhere() {
        // `ppp` 非法：宁可这一帧不动，也不拿算出来的乱数去推窗口。
        for ppp in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(to_pixels(Pos2::ZERO, Some(Vec2::new(1.0, 1.0)), ppp).is_none());
        }
        assert!(to_pixels(Pos2::new(f32::NAN, 0.0), None, 1.0).is_none());
        assert!(to_pixels(Pos2::ZERO, Some(Vec2::new(f32::NAN, 1.0)), 1.0).is_none());
    }

    #[test]
    fn a_zero_size_is_clamped_to_one_pixel() {
        // `SetWindowPos` 收到 0 会被系统当成"不动尺寸"，与"缩到 0"是两件事 ——
        // 但真正的下限由 `MIN_INNER_*` 与 `WM_GETMINMAXINFO` 管，这里只保证不传 0。
        let (_, _, size) = to_pixels(Pos2::ZERO, Some(Vec2::new(0.0, 0.4)), 1.0).expect("正常输入");
        assert_eq!(size, Some((1, 1)));
    }
}
