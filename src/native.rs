//! Win32 窗口与 GDI CPU 绘制（ticket 01 骨架；后续 ticket 在此扩展版式与交互）。
//!
//! 与 `window` / `cursor` / `screen` / `dialog` 一致：`#[link]` 只声明用到的函数，
//! 不引 `windows` crate —— 依赖保持精简。
//!
//! ## 窗口模型
//!
//! 窗口 = 面板：`WS_POPUP` + `WS_EX_LAYERED`（`UpdateLayeredWindow` 提交预乘 BGRA 位图）。
//! 圆角之外的像素 alpha = 0（分层窗口对 alpha=0 的像素天然点击穿透）。不再使用
//! “覆盖显示器的透明画布 + 区域裁剪”：CPU 绘制下直接改窗口几何即可，且整屏 ARGB
//! 缓冲会占掉 ~14.5 MB，20 MB 目标无法达成（见 spec）。

use crate::geom::Color32;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};

/// 轮询线程通知 UI 线程“有新城快照”的自定义消息。
pub const WM_APP_WAKE: u32 = 0x8000 + 1;
/// 定时器 id（`WM_TIMER` 用）。
const TIMER_ID: usize = 1;

const WM_DESTROY: u32 = 0x0002;
const WM_KILLFOCUS: u32 = 0x0008;
const WM_PAINT: u32 = 0x000F;
const WM_CLOSE: u32 = 0x0010;
const WM_ERASEBKGND: u32 = 0x0014;
const WM_SETCURSOR: u32 = 0x0020;
const WM_DISPLAYCHANGE: u32 = 0x007E;
const WM_KEYDOWN: u32 = 0x0100;
const WM_CHAR: u32 = 0x0102;
const WM_TIMER: u32 = 0x0113;
const WM_MOUSEMOVE: u32 = 0x0200;
const WM_LBUTTONDOWN: u32 = 0x0201;
const WM_LBUTTONUP: u32 = 0x0202;
const WM_LBUTTONDBLCLK: u32 = 0x0203;
const WM_CAPTURECHANGED: u32 = 0x0215;
const WM_DPICHANGED: u32 = 0x02E0;
const WM_SETFONT: u32 = 0x0030;
const WM_SETTEXT: u32 = 0x000C;
const EM_SETSEL: u32 = 0x00B1;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;

const WS_POPUP: u32 = 0x8000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
const WS_SYSMENU: u32 = 0x0008_0000;
const WS_BORDER: u32 = 0x0080_0000;
const ES_LEFT: u32 = 0x0000;
const ES_AUTOHSCROLL: u32 = 0x0080;
const WS_EX_LAYERED: u32 = 0x0008_0000;
const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
const WS_EX_APPWINDOW: u32 = 0x0004_0000;
const WS_EX_TOPMOST: u32 = 0x0000_0008;
/// `LoadIconW` 的系统默认应用图标（与 v1.x 任务栏上的图标同一个）。
const IDI_APPLICATION: usize = 32512;
const DEFAULT_CHARSET: u32 = 1;
const OUT_DEFAULT_PRECIS: u32 = 0;
const CLIP_DEFAULT_PRECIS: u32 = 0;
const ANTIALIASED_QUALITY: u32 = 4;
const DEFAULT_PITCH: u32 = 0;
const FF_DONTCARE: u32 = 0;

const SW_SHOWNOACTIVATE: i32 = 4;
const SW_SHOW: i32 = 5;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;

const ULW_ALPHA: u32 = 0x0000_0002;
const AC_SRC_OVER: u8 = 0;
const AC_SRC_ALPHA: u8 = 1;
const DIB_RGB_COLORS: u32 = 0;
const BI_RGB: u32 = 0;
const IDC_ARROW: usize = 32512;
const IDC_SIZENWSE: usize = 32642;
const IDC_SIZENESW: usize = 32643;
const IDC_SIZEWE: usize = 32644;
const IDC_SIZENS: usize = 32645;

const CS_VREDRAW: u32 = 0x0001;
const CS_HREDRAW: u32 = 0x0002;
const CS_DBLCLKS: u32 = 0x0008;

const PER_MONITOR_AWARE_V2: isize = -4;

static WAKE_PENDING: AtomicBool = AtomicBool::new(false);
static TIMER_TICK: AtomicBool = AtomicBool::new(false);
// 鼠标 / 显示器事件：`wnd_proc` 只记账，主循环逐条取走（与 wake/timer 同一模式）。
static PRESS_PENDING: AtomicBool = AtomicBool::new(false);
static PRESS_X: AtomicI32 = AtomicI32::new(0);
static PRESS_Y: AtomicI32 = AtomicI32::new(0);
static MOVE_PENDING: AtomicBool = AtomicBool::new(false);
static MOVE_X: AtomicI32 = AtomicI32::new(0);
static MOVE_Y: AtomicI32 = AtomicI32::new(0);
static RELEASE_PENDING: AtomicBool = AtomicBool::new(false);
static RELEASE_X: AtomicI32 = AtomicI32::new(0);
static RELEASE_Y: AtomicI32 = AtomicI32::new(0);
static CAPTURE_LOST: AtomicBool = AtomicBool::new(false);
static DPI_CHANGED: AtomicBool = AtomicBool::new(false);
static DPI_VALUE: AtomicU32 = AtomicU32::new(0);
static DPI_RECT_VALID: AtomicBool = AtomicBool::new(false);
static DPI_RECT_L: AtomicI32 = AtomicI32::new(0);
static DPI_RECT_T: AtomicI32 = AtomicI32::new(0);
static DPI_RECT_R: AtomicI32 = AtomicI32::new(0);
static DPI_RECT_B: AtomicI32 = AtomicI32::new(0);
static DISPLAY_CHANGED: AtomicBool = AtomicBool::new(false);

// 改名编辑框（原生 EDIT 顶层小窗）的消息槽位：Enter/Esc/失焦由消息泵拦截后记在这里。
static RENAME_EDIT_HWND: AtomicIsize = AtomicIsize::new(0);
static RENAME_COMMIT: AtomicBool = AtomicBool::new(false);
static RENAME_CANCEL: AtomicBool = AtomicBool::new(false);
static RENAME_BLURRED: AtomicBool = AtomicBool::new(false);

#[repr(C)]
struct WndClassExW {
    cb_size: u32,
    style: u32,
    lpfn_wnd_proc: Option<unsafe extern "system" fn(*mut c_void, u32, usize, isize) -> isize>,
    cb_cls_extra: i32,
    cb_wnd_extra: i32,
    h_instance: *mut c_void,
    h_icon: *mut c_void,
    h_cursor: *mut c_void,
    hbr_background: *mut c_void,
    lpsz_menu_name: *const u16,
    lpsz_class_name: *const u16,
    h_icon_sm: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Size {
    cx: i32,
    cy: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct WRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt: Point,
}

#[repr(C)]
struct BlendFunction {
    blend_op: u8,
    blend_flags: u8,
    source_constant_alpha: u8,
    alpha_format: u8,
}

#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels_per_meter: i32,
    bi_y_pels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassExW(class: *const WndClassExW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class_name: *const u16,
        window_name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: *mut c_void,
        menu: *mut c_void,
        instance: *mut c_void,
        param: *mut c_void,
    ) -> *mut c_void;
    fn DefWindowProcW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
    fn ShowWindow(hwnd: *mut c_void, cmd_show: i32) -> i32;
    fn DestroyWindow(hwnd: *mut c_void) -> i32;
    fn IsWindow(hwnd: *mut c_void) -> i32;
    fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    fn TranslateMessage(msg: *const Msg) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn PostQuitMessage(exit_code: i32);
    fn PostMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> i32;
    fn SetTimer(hwnd: *mut c_void, id: usize, elapse: u32, func: *mut c_void) -> usize;
    fn KillTimer(hwnd: *mut c_void, id: usize) -> i32;
    fn LoadCursorW(instance: *mut c_void, name: *const u16) -> *mut c_void;
    fn LoadIconW(instance: *mut c_void, name: *const u16) -> *mut c_void;
    fn ValidateRect(hwnd: *mut c_void, rect: *const c_void) -> i32;
    fn SetWindowPos(
        hwnd: *mut c_void,
        insert_after: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
    fn GetDC(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseDC(hwnd: *mut c_void, dc: *mut c_void) -> i32;
    fn GetModuleHandleW(name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
    fn UpdateLayeredWindow(
        hwnd: *mut c_void,
        dst_dc: *mut c_void,
        dst_point: *const Point,
        size: *const Size,
        src_dc: *mut c_void,
        src_point: *const Point,
        key: u32,
        blend: *const BlendFunction,
        flags: u32,
    ) -> i32;
    fn SetProcessDpiAwarenessContext(ctx: isize) -> i32;
    fn GetDpiForSystem() -> u32;
    fn GetDpiForWindow(hwnd: *mut c_void) -> u32;
    fn SetCapture(hwnd: *mut c_void) -> *mut c_void;
    fn ReleaseCapture() -> i32;
    fn SetCursor(cursor: *mut c_void) -> *mut c_void;
    fn GetWindowRect(hwnd: *mut c_void, rect: *mut WRect) -> i32;
    fn SetFocus(hwnd: *mut c_void) -> *mut c_void;
    fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
    fn AdjustWindowRectEx(rect: *mut WRect, style: u32, menu: i32, ex_style: u32) -> i32;
    fn GetWindowTextLengthW(hwnd: *mut c_void) -> i32;
    fn GetWindowTextW(hwnd: *mut c_void, buf: *mut u16, max: i32) -> i32;
    fn SetWindowTextW(hwnd: *mut c_void, text: *const u16) -> i32;
    fn SendMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: *mut c_void) -> *mut c_void;
    fn DeleteDC(dc: *mut c_void) -> i32;
    fn CreateDIBSection(
        dc: *mut c_void,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut c_void,
        section: *mut c_void,
        offset: u32,
    ) -> *mut c_void;
    fn SelectObject(dc: *mut c_void, obj: *mut c_void) -> *mut c_void;
    fn DeleteObject(obj: *mut c_void) -> i32;
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike_out: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> *mut c_void;
}

fn lparam_xy(lparam: isize) -> (i32, i32) {
    let x = (lparam & 0xFFFF) as u16 as i16 as i32;
    let y = ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32;
    (x, y)
}

/// 浅层窗口过程：只把事件记进静态槽位，真正的处理在主循环里（`ui` 拥有面板状态）。
unsafe extern "system" fn wnd_proc(
    hwnd: *mut c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    match msg {
        WM_APP_WAKE => {
            WAKE_PENDING.store(true, Ordering::Release);
            0
        }
        WM_TIMER => {
            TIMER_TICK.store(true, Ordering::Release);
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lparam);
            PRESS_X.store(x, Ordering::Relaxed);
            PRESS_Y.store(y, Ordering::Relaxed);
            PRESS_PENDING.store(true, Ordering::Release);
            // 捕获鼠标：拖动/缩放期间光标可能离开窗口。
            unsafe { SetCapture(hwnd); }
            0
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lparam);
            MOVE_X.store(x, Ordering::Relaxed);
            MOVE_Y.store(y, Ordering::Relaxed);
            MOVE_PENDING.store(true, Ordering::Release);
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lparam);
            RELEASE_X.store(x, Ordering::Relaxed);
            RELEASE_Y.store(y, Ordering::Relaxed);
            RELEASE_PENDING.store(true, Ordering::Release);
            unsafe { ReleaseCapture(); }
            0
        }
        WM_CAPTURECHANGED => {
            // 只在左键**确实还按着**时才算「拖动中途丢了捕获」：我们自己松开/释放捕获时
            // 物理键已经抬起，不该把一个尚未处理的点击判成捕获丢失（合成的
            // WM_LBUTTONDOWN/UP 消息也会走到这里，物理键同样没按着）。
            if crate::cursor::left_button_down() {
                CAPTURE_LOST.store(true, Ordering::Release);
            }
            0
        }
        WM_SETCURSOR => {
            // 无边框窗口没有系统缩放热区：悬停到 8pt 边缘带时由我们自己换光标。
            // 无条件接管：交给 DefWindowProc 会把光标写回类默认箭头，覆盖掉边缘光标。
            let cur = cursor_for_window(hwnd);
            unsafe { SetCursor(cur); }
            1
        }
        WM_DPICHANGED => {
            let dpi = (wparam & 0xFFFF) as u32;
            DPI_VALUE.store(dpi, Ordering::Relaxed);
            if lparam != 0 {
                let r = unsafe { *(lparam as *const WRect) };
                DPI_RECT_L.store(r.left, Ordering::Relaxed);
                DPI_RECT_T.store(r.top, Ordering::Relaxed);
                DPI_RECT_R.store(r.right, Ordering::Relaxed);
                DPI_RECT_B.store(r.bottom, Ordering::Relaxed);
                DPI_RECT_VALID.store(true, Ordering::Release);
            } else {
                DPI_RECT_VALID.store(false, Ordering::Relaxed);
            }
            DPI_CHANGED.store(true, Ordering::Release);
            0
        }
        WM_DISPLAYCHANGE => {
            DISPLAY_CHANGED.store(true, Ordering::Release);
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_PAINT => {
            // 分层窗口的内容由 UpdateLayeredWindow 提交；这里只需把脏区确认掉，
            // 避免系统持续投递 WM_PAINT。
            unsafe { ValidateRect(hwnd, std::ptr::null()); }
            0
        }
        WM_ERASEBKGND => 1,
        WM_DESTROY => {
            unsafe {
                KillTimer(hwnd, TIMER_ID);
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 声明每显示器 DPI 感知（进程入口处调用一次即可）。
pub fn set_dpi_awareness() {
    unsafe {
        SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2);
    }
}

/// 系统 DPI（用于创建窗口前的初始缩放估计）。
pub fn system_dpi() -> u32 {
    let d = unsafe { GetDpiForSystem() };
    if d == 0 { 96 } else { d }
}

/// 窗口所在显示器的 DPI。
pub fn dpi_for_window(hwnd: isize) -> Option<u32> {
    let d = unsafe { GetDpiForWindow(hwnd as *mut c_void) };
    (d > 0).then_some(d)
}

/// 取走“有唤醒消息”标志（`swap` 清零）。
pub fn take_wake() -> bool {
    WAKE_PENDING.swap(false, Ordering::AcqRel)
}

/// 取走“定时器到点”标志。
pub fn take_timer() -> bool {
    TIMER_TICK.swap(false, Ordering::AcqRel)
}

/// 取走一次左键按下 `(client_x, client_y)`（物理像素）。
pub fn take_press() -> Option<(i32, i32)> {
    if PRESS_PENDING.swap(false, Ordering::AcqRel) {
        Some((PRESS_X.load(Ordering::Relaxed), PRESS_Y.load(Ordering::Relaxed)))
    } else {
        None
    }
}

/// 取走一次鼠标移动 `(client_x, client_y)`（物理像素）。
pub fn take_mouse_move() -> Option<(i32, i32)> {
    if MOVE_PENDING.swap(false, Ordering::AcqRel) {
        Some((MOVE_X.load(Ordering::Relaxed), MOVE_Y.load(Ordering::Relaxed)))
    } else {
        None
    }
}

/// 取走一次左键松开 `(client_x, client_y)`（物理像素）。
pub fn take_release() -> Option<(i32, i32)> {
    if RELEASE_PENDING.swap(false, Ordering::AcqRel) {
        Some((RELEASE_X.load(Ordering::Relaxed), RELEASE_Y.load(Ordering::Relaxed)))
    } else {
        None
    }
}

/// 取走“鼠标捕获丢失”标志（`WM_CAPTURECHANGED`）。
pub fn take_capture_lost() -> bool {
    CAPTURE_LOST.swap(false, Ordering::AcqRel)
}

/// 取走一次 DPI 变化：`(new_dpi, Some(系统建议的物理像素矩形))`。
pub fn take_dpi_changed() -> Option<(u32, Option<(i32, i32, i32, i32)>)> {
    if !DPI_CHANGED.swap(false, Ordering::AcqRel) {
        return None;
    }
    let dpi = DPI_VALUE.load(Ordering::Relaxed);
    let rect = if DPI_RECT_VALID.swap(false, Ordering::AcqRel) {
        Some((
            DPI_RECT_L.load(Ordering::Relaxed),
            DPI_RECT_T.load(Ordering::Relaxed),
            DPI_RECT_R.load(Ordering::Relaxed),
            DPI_RECT_B.load(Ordering::Relaxed),
        ))
    } else {
        None
    };
    Some((dpi, rect))
}

/// 取走“显示设置变化”标志（`WM_DISPLAYCHANGE`）。
pub fn take_display_change() -> bool {
    DISPLAY_CHANGED.swap(false, Ordering::AcqRel)
}


/// 释放鼠标捕获（事件兜底或即将销毁窗口时调用）。
pub fn release_capture() {
    unsafe {
        ReleaseCapture();
    }
}

/// 窗口的物理像素矩形（`GetWindowRect` 的原生单位）。
pub fn window_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    let mut r = WRect::default();
    let ok = unsafe { GetWindowRect(hwnd as *mut c_void, &mut r) };
    (ok != 0).then_some((r.left, r.top, r.right, r.bottom))
}

/// 悬停/拖动时应显示的系统光标类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorKind {
    Arrow,
    SizeNS,
    SizeWE,
    SizeNWSE,
    SizeNESW,
}

/// 把边缘方向映射成光标类型（纯函数，可单测）。
pub fn cursor_kind_for_direction(dir: Option<crate::geom::ResizeDirection>) -> CursorKind {
    use crate::geom::ResizeDirection as Dir;
    match dir {
        None => CursorKind::Arrow,
        Some(Dir::North | Dir::South) => CursorKind::SizeNS,
        Some(Dir::East | Dir::West) => CursorKind::SizeWE,
        Some(Dir::NorthEast | Dir::SouthWest) => CursorKind::SizeNESW,
        Some(Dir::NorthWest | Dir::SouthEast) => CursorKind::SizeNWSE,
    }
}

/// 窗口局部逻辑坐标 `p` 落在外框 `rect` 上时应显示的光标（纯函数，可单测）。
pub fn cursor_kind_at(rect: crate::geom::Rect, p: crate::geom::Pos2) -> CursorKind {
    cursor_kind_for_direction(crate::ui::resize_direction_at(rect, p))
}

fn load_cursor(kind: CursorKind) -> *mut c_void {
    let id = match kind {
        CursorKind::Arrow => IDC_ARROW,
        CursorKind::SizeNS => IDC_SIZENS,
        CursorKind::SizeWE => IDC_SIZEWE,
        CursorKind::SizeNWSE => IDC_SIZENWSE,
        CursorKind::SizeNESW => IDC_SIZENESW,
    };
    unsafe { LoadCursorW(std::ptr::null_mut(), id as *const u16) }
}

/// 直接设置当前光标形状（拖动期间由 UI 线程保底调用）。
pub fn set_cursor(kind: CursorKind) {
    unsafe {
        SetCursor(load_cursor(kind));
    }
}

/// 按当前系统光标位置与窗口矩形决定悬停光标（`WM_SETCURSOR` 用）。
fn cursor_for_window(hwnd: *mut c_void) -> *mut c_void {
    let kind = cursor_kind_from_system(hwnd);
    let cur = load_cursor(kind);
    if cur.is_null() {
        load_cursor(CursorKind::Arrow)
    } else {
        cur
    }
}

fn cursor_kind_from_system(hwnd: *mut c_void) -> CursorKind {
    use crate::geom::{Pos2, Rect, Vec2};
    let ppp = dpi_for_window(hwnd as isize)
        .map(|d| d as f32 / 96.0)
        .filter(|p| p.is_finite() && *p > 0.0)
        .unwrap_or(1.0);
    let Some(cursor) = crate::cursor::screen_pos() else {
        return CursorKind::Arrow;
    };
    let Some((l, t, r, b)) = window_rect(hwnd as isize) else {
        return CursorKind::Arrow;
    };
    let local = Pos2::new((cursor.x - l as f32) / ppp, (cursor.y - t as f32) / ppp);
    let rect = Rect::from_min_size(
        Pos2::ZERO,
        Vec2::new((r - l) as f32 / ppp, (b - t) as f32 / ppp),
    );
    cursor_kind_at(rect, local)
}

/// 投递一条唤醒消息（轮询线程调用）。
pub fn post_wake(hwnd: isize) {
    unsafe {
        PostMessageW(hwnd as *mut c_void, WM_APP_WAKE, 0, 0);
    }
}

/// 从消息队列取一条并分发。返回 `false` = 收到 `WM_QUIT` 或队列出错。
///
/// 改名编辑框的 Enter/Esc 在这里拦截：Enter/Esc 的 `WM_KEYDOWN` 直接记标志并吞掉，
/// 不交给 EDIT 也不调 `TranslateMessage`（否则会再生成一个会响铃的 `WM_CHAR '\r'`）；
/// 残留的 `WM_CHAR 13/27` 同样吞掉。失焦（`WM_KILLFOCUS`）记标志后照常分发。
pub fn pump_message() -> bool {
    loop {
        let mut msg: Msg = unsafe { std::mem::zeroed() };
        let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
        if r <= 0 {
            return false;
        }
        let edit = RENAME_EDIT_HWND.load(Ordering::Relaxed);
        let is_edit = edit != 0 && msg.hwnd as isize == edit;
        if is_edit && msg.message == WM_KEYDOWN {
            if msg.wparam == VK_RETURN {
                RENAME_COMMIT.store(true, Ordering::Release);
                continue;
            }
            if msg.wparam == VK_ESCAPE {
                RENAME_CANCEL.store(true, Ordering::Release);
                continue;
            }
        }
        if is_edit && msg.message == WM_CHAR && (msg.wparam == 13 || msg.wparam == 27) {
            continue;
        }
        if is_edit && msg.message == WM_KILLFOCUS {
            RENAME_BLURRED.store(true, Ordering::Release);
        }
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        return true;
    }
}

/// 取走一次改名编辑框的提交请求（Enter）。
pub fn take_rename_commit() -> bool {
    RENAME_COMMIT.swap(false, Ordering::AcqRel)
}

/// 取走一次改名编辑框的取消请求（Esc）。
pub fn take_rename_cancel() -> bool {
    RENAME_CANCEL.swap(false, Ordering::AcqRel)
}

/// 取走一次改名编辑框的失焦事件（点到了面板别处 / 切走窗口）。
pub fn take_rename_blurred() -> bool {
    RENAME_BLURRED.swap(false, Ordering::AcqRel)
}

/// 改名用的原生 `EDIT` 顶层小窗（保证中文输入法原生可用）。
///
/// 定位在原会名位置：调用方给的是**客户区**的物理像素矩形 `(x, y, w, h)`；
/// 外框按 `WS_BORDER` 用 `AdjustWindowRectEx` 换算。窗口带 `WS_EX_TOOLWINDOW`
/// 不占任务栏；主窗口置顶时它同样置顶。
pub struct RenameEdit {
    hwnd: isize,
    font: *mut c_void,
    style: u32,
    ex_style: u32,
}

impl RenameEdit {
    pub fn open(
        client_x: i32,
        client_y: i32,
        client_w: i32,
        client_h: i32,
        text: &str,
        face: &str,
        font_px: i32,
        topmost: bool,
    ) -> Result<Self, String> {
        let style = WS_POPUP | WS_BORDER | ES_LEFT | ES_AUTOHSCROLL | WS_VISIBLE;
        let ex_style = WS_EX_TOOLWINDOW | if topmost { WS_EX_TOPMOST } else { 0 };
        let mut r = WRect {
            left: 0,
            top: 0,
            right: client_w.max(1),
            bottom: client_h.max(1),
        };
        unsafe {
            AdjustWindowRectEx(&mut r, style, 0, ex_style);
        }
        let w = (r.right - r.left).max(1);
        let h = (r.bottom - r.top).max(1);
        let class_name = wide("EDIT");
        let window_name = wide("");
        let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
        // 先清掉可能残留的旧标志，再挂上新句柄（消息泵按它拦截按键）。
        RENAME_COMMIT.store(false, Ordering::Release);
        RENAME_CANCEL.store(false, Ordering::Release);
        RENAME_BLURRED.store(false, Ordering::Release);
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                class_name.as_ptr(),
                window_name.as_ptr(),
                style,
                client_x + r.left,
                client_y + r.top,
                w,
                h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null_mut(),
            )
        };
        if hwnd.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!("创建改名编辑框失败：Win32 错误 {err}"));
        }
        RENAME_EDIT_HWND.store(hwnd as isize, Ordering::Release);
        let face_w = wide(face);
        let font = unsafe {
            CreateFontW(
                -font_px.max(1),
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                DEFAULT_PITCH | FF_DONTCARE,
                face_w.as_ptr(),
            )
        };
        let text_w = wide(text);
        unsafe {
            SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
            SetWindowTextW(hwnd, text_w.as_ptr());
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
            SetFocus(hwnd);
            // 光标放到末尾（与旧版进入改名时的编辑习惯一致）。
            SendMessageW(hwnd, EM_SETSEL, usize::MAX, -1);
        }
        Ok(Self {
            hwnd: hwnd as isize,
            font,
            style,
            ex_style,
        })
    }

    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    /// 取编辑框当前文字（UTF-16 → String）。
    pub fn text(&self) -> String {
        let hwnd = self.hwnd as *mut c_void;
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return String::new();
        }
        let cap = (len as usize).saturating_add(2).min(65_536);
        let mut buf: Vec<u16> = vec![0; cap];
        let n = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), cap as i32) };
        if n <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..n as usize])
    }

    /// 把编辑框移到新的客户区物理像素矩形（面板移动/换行位置时跟随）。
    pub fn reposition(&self, client_x: i32, client_y: i32, client_w: i32, client_h: i32) {
        if self.hwnd == 0 {
            return;
        }
        let (style, ex_style) = (self.style, self.ex_style);
        let mut r = WRect {
            left: 0,
            top: 0,
            right: client_w.max(1),
            bottom: client_h.max(1),
        };
        unsafe {
            AdjustWindowRectEx(&mut r, style, 0, ex_style);
            SetWindowPos(
                self.hwnd as *mut c_void,
                std::ptr::null_mut(),
                client_x + r.left,
                client_y + r.top,
                (r.right - r.left).max(1),
                (r.bottom - r.top).max(1),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
}

impl Drop for RenameEdit {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.hwnd as *mut c_void) != 0 {
                DestroyWindow(self.hwnd as *mut c_void);
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
        }
        if RENAME_EDIT_HWND.load(Ordering::Relaxed) == self.hwnd {
            RENAME_EDIT_HWND.store(0, Ordering::Release);
        }
        RENAME_COMMIT.store(false, Ordering::Release);
        RENAME_CANCEL.store(false, Ordering::Release);
        RENAME_BLURRED.store(false, Ordering::Release);
    }
}

/// 主窗口扩展样式：分层 + **任务栏按钮**（`WS_EX_APPWINDOW`），置顶时再加 `WS_EX_TOPMOST`。
///
/// ⚠️ 2026-12-24 的 CPU 改写把主窗口建成了 `WS_EX_TOOLWINDOW`，窗口因此从任务栏与
/// Alt+Tab 里消失（v1.x 的 eframe 窗口是有任务栏按钮的）；2026-12-30 用户报「HUD
/// 现在怎么没有图标了，后台程序也不显示」即因此。`WS_EX_APPWINDOW` 与
/// `WS_EX_TOOLWINDOW` 互斥，这里只给后者留给改名编辑框（小 EDIT 窗不该占任务栏）。
fn main_window_ex_style(always_on_top: bool) -> u32 {
    let mut s = WS_EX_LAYERED | WS_EX_APPWINDOW;
    if always_on_top {
        s |= WS_EX_TOPMOST;
    }
    s
}

/// 主窗口样式：`WS_POPUP`（无边框）+ `WS_MINIMIZEBOX | WS_SYSMENU` ——
/// 与 v1.x 相同，点任务栏按钮可以最小化/还原（只有 `WS_EX_APPWINDOW` 没有
/// `WS_MINIMIZEBOX` 时，点任务栏按钮不会最小化）。
fn main_window_style() -> u32 {
    WS_POPUP | WS_MINIMIZEBOX | WS_SYSMENU
}

/// 应用图标：优先取 exe 内嵌资源（`assets/claude-hud.ico`，资源 ID 1，见 `build.rs`），
/// 取不到时退回系统默认应用图标（与 v1.x 相同）。
fn app_icon() -> *mut c_void {
    let h = unsafe { LoadIconW(GetModuleHandleW(std::ptr::null()), 1 as *const u16) };
    if !h.is_null() {
        return h;
    }
    unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION as *const u16) }
}

/// 顶层分层窗口句柄的薄封装。
pub struct Window {
    hwnd: isize,
}

impl Window {
    /// 创建无边框分层窗口（初始隐藏，等首次 `present` 后再 `show`）。
    pub fn create(
        title: &str,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        always_on_top: bool,
    ) -> Result<Self, String> {
        let class_name = wide("ClaudeHudWndClass");
        let window_name = wide(title);
        let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
        // 任务栏按钮 / Alt+Tab 的图标：exe 内嵌的 HUD 图标（`assets/claude-hud.ico`）。
        let icon = app_icon();
        let class = WndClassExW {
            cb_size: std::mem::size_of::<WndClassExW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfn_wnd_proc: Some(wnd_proc),
            cb_cls_extra: 0,
            cb_wnd_extra: 0,
            h_instance: hinstance,
            h_icon: icon,
            h_cursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW as *const u16) },
            hbr_background: std::ptr::null_mut(),
            lpsz_menu_name: std::ptr::null(),
            lpsz_class_name: class_name.as_ptr(),
            h_icon_sm: icon,
        };
        let registered = unsafe { RegisterClassExW(&class) };
        if registered == 0 {
            // 1410 = ERROR_CLASS_ALREADY_EXISTS（同进程重复注册）。其它错误照实报。
            let err = unsafe { GetLastError() };
            if err != 1410 {
                return Err(format!("RegisterClassExW 失败：Win32 错误 {err}"));
            }
        }
        let hwnd = unsafe {
            CreateWindowExW(
                main_window_ex_style(always_on_top),
                class_name.as_ptr(),
                window_name.as_ptr(),
                main_window_style(),
                x,
                y,
                width.max(1),
                height.max(1),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null_mut(),
            )
        };
        if hwnd.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!("CreateWindowExW 失败：Win32 错误 {err}"));
        }
        Ok(Self {
            hwnd: hwnd as isize,
        })
    }

    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    /// 显示窗口（不抢焦点）。
    pub fn show(&self) {
        unsafe {
            ShowWindow(self.hwnd as *mut c_void, SW_SHOWNOACTIVATE);
        }
    }

    /// 按配置设置 / 取消置顶（创建时已按 `WS_EX_TOPMOST` 建过，这里用于运行时确认）。
    pub fn set_topmost(&self, on: bool) {
        let after = if on {
            -1isize as *mut c_void // HWND_TOPMOST
        } else {
            -2isize as *mut c_void // HWND_NOTOPMOST
        };
        unsafe {
            SetWindowPos(
                self.hwnd as *mut c_void,
                after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    /// 启动周期定时器（毫秒）。
    pub fn set_timer(&self, interval_ms: u64) {
        let ms = interval_ms.max(1).min(u32::MAX as u64) as u32;
        unsafe {
            SetTimer(self.hwnd as *mut c_void, TIMER_ID, ms, std::ptr::null_mut());
        }
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.hwnd as *mut c_void) != 0 {
                DestroyWindow(self.hwnd as *mut c_void);
            }
        }
    }
}

/// 32 位 DIB 与内存 DC：把预乘 BGRA 像素提交给分层窗口。
pub struct Surface {
    dc: *mut c_void,
    bitmap: *mut c_void,
    old_bitmap: *mut c_void,
    bits: *mut u32,
    width: usize,
    height: usize,
}

impl Surface {
    pub fn new(width: usize, height: usize) -> Result<Self, String> {
        if width == 0 || height == 0 || width > 32_768 || height > 32_768 {
            return Err(format!("无效的画面尺寸：{width}x{height}"));
        }
        let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        if dc.is_null() {
            return Err("CreateCompatibleDC 失败".into());
        }
        let info = BitmapInfo {
            header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: width as i32,
                bi_height: -(height as i32), // 负高度 = 自上而下
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: BI_RGB,
                bi_size_image: 0,
                bi_x_pels_per_meter: 0,
                bi_y_pels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            colors: [0],
        };
        let mut bits_ptr: *mut c_void = std::ptr::null_mut();
        let bitmap = unsafe {
            CreateDIBSection(
                dc,
                &info,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                std::ptr::null_mut(),
                0,
            )
        };
        if bitmap.is_null() || bits_ptr.is_null() {
            unsafe {
                DeleteDC(dc);
            }
            return Err("CreateDIBSection 失败".into());
        }
        let old_bitmap = unsafe { SelectObject(dc, bitmap) };
        Ok(Self {
            dc,
            bitmap,
            old_bitmap,
            bits: bits_ptr as *mut u32,
            width,
            height,
        })
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    /// 缓冲区视图（预乘 BGRA，小端表示为 `0xAARRGGBB`）。
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.width * self.height) }
    }

    /// 内存 DC（GDI 绘制用）：把 DIB 当画布，文字/矩形/线由 `paint` 模块画上去。
    pub fn dc(&self) -> *mut c_void {
        self.dc
    }

    /// 把整块缓冲清成不透明纯色（GDI 绘制前的底）。alpha 字节此处只是占位，
    /// 绘制完成后由 [`Self::apply_rounding`] 按圆角覆盖率统一写回。
    pub fn clear_opaque(&mut self, color: Color32) {
        let p = 0xFF00_0000u32 | ((color.r() as u32) << 16) | ((color.g() as u32) << 8) | color.b() as u32;
        for px in self.pixels_mut().iter_mut() {
            *px = p;
        }
    }

    /// 绘制完成后：按圆角覆盖率给每个像素写回 alpha 并预乘 RGB。
    ///
    /// 面板内部覆盖率为 1（alpha = 255，RGB 原样）；圆角外的角落覆盖率为 0（全透明）；
    /// 弧上像素得到抗锯齿的半透明预乘值。GDI 写出的 alpha 字节在这里被覆盖。
    pub fn apply_rounding(&mut self, radius_px: f32) {
        let (w, h) = (self.width, self.height);
        let buf = self.pixels_mut();
        for y in 0..h {
            for x in 0..w {
                let a = (rounded_coverage(w, h, radius_px, x, y) * 255.0).round().clamp(0.0, 255.0) as u32;
                let p = buf[y * w + x];
                let r = (p >> 16) & 0xff;
                let g = (p >> 8) & 0xff;
                let b = p & 0xff;
                let r8 = (r * a + 127) / 255;
                let g8 = (g * a + 127) / 255;
                let b8 = (b * a + 127) / 255;
                buf[y * w + x] = (a << 24) | (r8 << 16) | (g8 << 8) | b8;
            }
        }
    }

    /// 填充纯色圆角面板（圆角外全透明，边缘像素按覆盖率抗锯齿）。
    pub fn fill_rounded(&mut self, radius_px: f32, color: Color32) {
        let (w, h) = (self.width, self.height);
        fill_rounded_premul(self.pixels_mut(), w, h, radius_px, color);
    }

    /// 用 `UpdateLayeredWindow` 把整块位图提交到窗口（窗口位置/尺寸由 `SetWindowPos` 决定）。
    pub fn present(&self, hwnd: isize) -> Result<(), String> {
        let dst = unsafe { GetDC(std::ptr::null_mut()) };
        let size = Size {
            cx: self.width as i32,
            cy: self.height as i32,
        };
        let src = Point::default();
        let blend = BlendFunction {
            blend_op: AC_SRC_OVER,
            blend_flags: 0,
            source_constant_alpha: 255,
            alpha_format: AC_SRC_ALPHA,
        };
        let ok = unsafe {
            UpdateLayeredWindow(
                hwnd as *mut c_void,
                dst,
                std::ptr::null(),
                &size,
                self.dc,
                &src,
                0,
                &blend,
                ULW_ALPHA,
            )
        };
        if !dst.is_null() {
            unsafe {
                ReleaseDC(std::ptr::null_mut(), dst);
            }
        }
        if ok == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("UpdateLayeredWindow 失败：Win32 错误 {err}"));
        }
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            if !self.old_bitmap.is_null() {
                SelectObject(self.dc, self.old_bitmap);
            }
            DeleteObject(self.bitmap as *mut c_void);
            DeleteDC(self.dc);
        }
    }
}

/// 像素 `(x, y)` 落在圆角矩形内的覆盖率（0..=1，边缘按几何距离做一像素抗锯齿）。
fn rounded_coverage(width: usize, height: usize, radius: f32, x: usize, y: usize) -> f32 {
    let w = width as f32;
    let h = height as f32;
    let r = radius.max(0.0).min(w / 2.0).min(h / 2.0);
    let half_w = w / 2.0;
    let half_h = h / 2.0;
    let corners = (half_w - r).max(0.0);
    let corners_y = (half_h - r).max(0.0);
    let px = x as f32 + 0.5;
    let py = y as f32 + 0.5;
    let qx = (px - half_w).abs() - corners;
    let qy = (py - half_h).abs() - corners_y;
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    let dist = outside + inside - r;
    (0.5 - dist).clamp(0.0, 1.0)
}

/// 纯像素函数：把 `width × height` 的缓冲区填成带圆角抗锯齿的预乘 BGRA 纯色面板。
pub fn fill_rounded_premul(
    buf: &mut [u32],
    width: usize,
    height: usize,
    radius: f32,
    color: Color32,
) {
    let base_alpha = color.a() as f32;
    for y in 0..height {
        for x in 0..width {
            let coverage = rounded_coverage(width, height, radius, x, y);
            let a = (coverage * base_alpha).round().clamp(0.0, 255.0) as u32;
            let r8 = (color.r() as u32 * a + 127) / 255;
            let g8 = (color.g() as u32 * a + 127) / 255;
            let b8 = (color.b() as u32 * a + 127) / 255;
            buf[y * width + x] = (a << 24) | (r8 << 16) | (g8 << 8) | b8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_window_stays_on_the_taskbar_and_can_be_minimized() {
        let ex = main_window_ex_style(false);
        assert_ne!(ex & WS_EX_APPWINDOW, 0, "主窗口必须出现在任务栏（有图标/按钮）");
        assert_eq!(ex & WS_EX_TOOLWINDOW, 0, "TOOLWINDOW 会把窗口从任务栏藏掉");
        assert_eq!(ex & WS_EX_LAYERED, WS_EX_LAYERED, "分层窗口是圆角透明的前提");
        assert_eq!(ex & WS_EX_TOPMOST, 0, "不置顶时不带 TOPMOST");
        assert_ne!(main_window_ex_style(true) & WS_EX_TOPMOST, 0);

        let st = main_window_style();
        assert_eq!(st & WS_POPUP, WS_POPUP, "仍是无边框弹出窗");
        assert_ne!(st & WS_MINIMIZEBOX, 0, "点任务栏按钮要能最小化");
        assert_ne!(st & WS_SYSMENU, 0, "Alt+F4 / 任务栏还原要能走系统菜单");
    }

    #[test]
    fn the_taskbar_icon_loads() {
        let icon = app_icon();
        assert!(!icon.is_null(), "应用图标（内嵌资源或系统默认）必须取得到（否则任务栏是空白图标）");
    }

    #[test]
    fn centre_is_opaque_white_and_the_corner_is_transparent() {
        let (w, h) = (40, 30);
        let mut buf = vec![0u32; w * h];
        fill_rounded_premul(&mut buf, w, h, 10.0, Color32::WHITE);
        assert_eq!(buf[15 * w + 20], 0xFFFF_FFFF, "中心像素必须是不透明白");
        assert_eq!(buf[0], 0, "圆角外（左上角像素）必须完全透明");
        assert_eq!(buf[(h - 1) * w + (w - 1)], 0, "右下角同样透明");
    }

    #[test]
    fn radius_zero_fills_the_whole_rectangle() {
        let (w, h) = (8, 8);
        let mut buf = vec![0u32; w * h];
        fill_rounded_premul(&mut buf, w, h, 0.0, Color32::WHITE);
        assert!(buf.iter().all(|&p| p == 0xFFFF_FFFF));
    }

    #[test]
    fn corner_pixels_are_partially_covered_on_the_arc() {
        let (w, h) = (20, 20);
        let mut buf = vec![0u32; w * h];
        fill_rounded_premul(&mut buf, w, h, 10.0, Color32::WHITE);
        // 半径 10 的圆心在 (10,10)：45°方向上的边界约在 (2.93, 2.93)。
        // 像素 (2,2) 的中心 (2.5,2.5) 距圆心 10.6 → 落在弧外但邻近边界（有部分覆盖，
        // 也可能因舍入为 0）；只需断言“在 0..=255 之间且不越界”，并检查直边内侧全不透明。
        let c = buf[2 * w + 2] >> 24;
        assert!(c <= 255);
        assert_eq!(buf[10 * w + 1], 0xFFFF_FFFF, "左边中部（直边内）应完全不透明");
        // 至少存在部分透明（0 < alpha < 255）的边缘像素，证明不是硬切。
        let has_soft = buf.iter().any(|&p| {
            let a = p >> 24;
            a > 0 && a < 255
        });
        assert!(has_soft, "圆角边缘应有抗锯齿产生的半透明像素");
    }

    #[test]
    fn clear_and_apply_rounding_yields_premultiplied_corners() {
        let mut s = Surface::new(40, 30).unwrap();
        s.clear_opaque(Color32::WHITE);
        s.apply_rounding(10.0);
        let px = s.pixels_mut();
        assert_eq!(px[15 * 40 + 20], 0xFFFF_FFFF, "面板内部应是不透明白");
        assert_eq!(px[0], 0, "左上角圆角外必须全透明");
        let mut black = Surface::new(40, 30).unwrap();
        black.clear_opaque(Color32::BLACK);
        black.apply_rounding(10.0);
        let buf = black.pixels_mut();
        assert_eq!(buf[15 * 40 + 20], 0xFF00_0000, "黑色面板内部预乘后 alpha=255、RGB=0");
        assert_eq!(buf[0], 0);
    }

    #[test]
    fn premultiplied_channels_never_exceed_alpha() {
        let (w, h) = (24, 24);
        let mut buf = vec![0u32; w * h];
        fill_rounded_premul(&mut buf, w, h, 6.0, Color32::from_rgb(0xb3, 0x1f, 0x1f));
        for &p in &buf {
            let a = p >> 24;
            assert!(((p >> 16) & 0xff) <= a);
            assert!(((p >> 8) & 0xff) <= a);
            assert!((p & 0xff) <= a);
        }
    }

    #[test]
    fn cursor_kind_matches_edges_corners_and_interior() {
        use crate::geom::{Pos2, Rect, Vec2};
        use CursorKind::*;
        let r = Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 412.0));
        assert_eq!(cursor_kind_at(r, Pos2::new(0.0, 0.0)), SizeNWSE);
        assert_eq!(cursor_kind_at(r, Pos2::new(320.0, 0.0)), SizeNESW);
        assert_eq!(cursor_kind_at(r, Pos2::new(0.0, 412.0)), SizeNESW);
        assert_eq!(cursor_kind_at(r, Pos2::new(320.0, 412.0)), SizeNWSE);
        assert_eq!(cursor_kind_at(r, Pos2::new(160.0, 0.0)), SizeNS);
        assert_eq!(cursor_kind_at(r, Pos2::new(160.0, 412.0)), SizeNS);
        assert_eq!(cursor_kind_at(r, Pos2::new(0.0, 200.0)), SizeWE);
        assert_eq!(cursor_kind_at(r, Pos2::new(320.0, 200.0)), SizeWE);
        assert_eq!(
            cursor_kind_at(r, Pos2::new(160.0, 200.0)),
            Arrow,
            "窗口中间不是缩放热区"
        );
        assert_eq!(
            cursor_kind_for_direction(Some(crate::geom::ResizeDirection::NorthWest)),
            SizeNWSE
        );
        assert_eq!(cursor_kind_for_direction(None), Arrow);
    }
}
