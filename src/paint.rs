//! 绘制指令与 GDI 文本引擎（ticket 02）。
//!
//! 布局只产出 [`DrawOp`]（矩形、线、文本，逻辑点坐标），生产由 GDI 渲染到分层窗口的
//! DIB，测试用同一份指令列表做断言 —— 生产与测试走的是同一份版面代码。
//!
//! 字体规则与旧版一致：
//! - 比例族（`Family::Proportional`）：数字 `0-9` 与冒号走内嵌数码子集，其余字符走中文字体；
//! - 文本族（`Family::Text`，会名/顶栏）：全部走中文字体，**不**经过数码子集。
//!
//! 中文字体按候选文件映射到系统字体面（`msyh.ttc` → `Microsoft YaHei` 等），运行时
//! 不把整份字体文件字节常驻内存。

use crate::geom::{Color32, Pos2, Rect, Vec2};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::OnceLock;

/// 内嵌数码子集（只含 `0-9` 与 `:`）。
pub const DIGITS_BYTES: &[u8] = include_bytes!("../assets/claude-hud-digits.ttf");
/// 数码子集注册后的字体名（派生字体改名，见 assets 里的 NOTICE）。
pub const DIGITS_FACE: &str = "claude-hud-digits";
/// 一个中文字体都取不到时的拉丁兜底字体面（仅保证程序不崩、数字仍可画）。
pub const FALLBACK_FACE: &str = "Segoe UI";

/// 字体族。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// 比例族：数字/冒号走数码子集，其余走中文字体。
    Proportional,
    /// 会名 / 顶栏族：不经过数码子集，全部走中文字体。
    Text,
}

/// 一条绘制指令（逻辑点坐标，原点 = 面板左上角）。
#[derive(Debug, Clone, PartialEq)]
pub enum DrawOp {
    Rect {
        rect: Rect,
        radius: f32,
        color: Color32,
    },
    Line {
        from: Pos2,
        to: Pos2,
        width: f32,
        color: Color32,
    },
    Text {
        pos: Pos2,
        text: String,
        size: f32,
        family: Family,
        color: Color32,
        /// 布局阶段量出来的文字宽度（逻辑点）。记录器断言右缘对齐时用它。
        width: f32,
    },
}

/// 一个文本块在版面上的名义高度（逻辑点）。
///
/// 数值沿用旧版 egui 布局实测：会名/顶栏族（中文字体在前）约 1.294×字号
/// （17 → 22、13 → 17）；比例族（数码子集在前，行高由它决定）约 1.067×字号
/// （11.25 → 12、15 → 16、17 → 18）。间距常量按这些名义高度合成，见 `ui.rs`。
pub fn nominal_height(size: f32, family: Family) -> f32 {
    match family {
        Family::Proportional => (size * 12.0 / 11.25).round(),
        Family::Text => (size * 22.0 / 17.0).round(),
    }
}

/// 某字符在当前族里是否走数码子集：比例族里只有 `0-9` 与 `:` 走。
fn is_digit_run_char(c: char, family: Family) -> bool {
    family == Family::Proportional && (c.is_ascii_digit() || c == ':')
}

/// 把文本按字体切成若干段：`(是否数码子集, 该段文本)`。相邻同类字符合并。
pub fn runs(text: &str, family: Family) -> Vec<(bool, &str)> {
    let mut out: Vec<(bool, &str)> = Vec::new();
    let mut start = 0usize;
    let mut cur: Option<bool> = None;
    for (i, c) in text.char_indices() {
        let is_digits = is_digit_run_char(c, family);
        match cur {
            None => {
                cur = Some(is_digits);
                start = i;
            }
            Some(k) if k != is_digits => {
                out.push((k, &text[start..i]));
                cur = Some(is_digits);
                start = i;
            }
            _ => {}
        }
    }
    if let Some(k) = cur {
        out.push((k, &text[start..]));
    }
    out
}

/// 候选字体文件 → 系统字体面名（GDI `CreateFontW` 用）。
///
/// 文件名取自 `ui::font_candidates()`；未知文件名返回 `None`（调用方回落兜底面）。
pub fn face_for_font_file(file_name: &str) -> Option<&'static str> {
    match file_name.to_ascii_lowercase().as_str() {
        "msyh.ttc" | "msyh.ttf" => Some("Microsoft YaHei"),
        "deng.ttf" => Some("DengXian"),
        "simhei.ttf" => Some("SimHei"),
        "simkai.ttf" => Some("KaiTi"),
        "simfang.ttf" => Some("FangSong"),
        "simsun.ttc" => Some("SimSun"),
        "segoeui.ttf" => Some("Segoe UI"),
        _ => None,
    }
}

// ---- Win32 / GDI 声明 --------------------------------------------------------

const DEFAULT_CHARSET: u32 = 1;
const OUT_DEFAULT_PRECIS: u32 = 0;
const CLIP_DEFAULT_PRECIS: u32 = 0;
const ANTIALIASED_QUALITY: u32 = 4;
const DEFAULT_PITCH: u32 = 0;
const FF_DONTCARE: u32 = 0;

const TA_LEFT: u32 = 0;
const TA_BASELINE: u32 = 24;
const TRANSPARENT: i32 = 1;

#[repr(C)]
struct TextMetricW {
    height: i32,
    ascent: i32,
    descent: i32,
    internal_leading: i32,
    external_leading: i32,
    ave_char_width: i32,
    max_char_width: i32,
    weight: i32,
    overhang: i32,
    digitized_aspect_x: i32,
    digitized_aspect_y: i32,
    first_char: u16,
    last_char: u16,
    default_char: u16,
    break_char: u16,
    italic: u8,
    underlined: u8,
    struck_out: u8,
    pitch_and_family: u8,
    char_set: u8,
}

#[repr(C)]
struct Size {
    cx: i32,
    cy: i32,
}

#[repr(C)]
struct WinRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(dc: *mut c_void) -> *mut c_void;
    fn DeleteDC(dc: *mut c_void) -> i32;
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
    fn SelectObject(dc: *mut c_void, obj: *mut c_void) -> *mut c_void;
    fn DeleteObject(obj: *mut c_void) -> i32;
    fn GetTextMetricsW(dc: *mut c_void, metrics: *mut TextMetricW) -> i32;
    fn GetTextExtentPoint32W(
        dc: *mut c_void,
        text: *const u16,
        len: i32,
        size: *mut Size,
    ) -> i32;
    fn TextOutW(dc: *mut c_void, x: i32, y: i32, text: *const u16, len: i32) -> i32;
    fn SetTextColor(dc: *mut c_void, color: u32) -> u32;
    fn SetBkMode(dc: *mut c_void, mode: i32) -> i32;
    fn SetTextAlign(dc: *mut c_void, align: u32) -> u32;
    fn AddFontMemResourceEx(
        data: *mut c_void,
        size: u32,
        reserved: *mut c_void,
        num_fonts: *mut u32,
    ) -> *mut c_void;
    fn CreateSolidBrush(color: u32) -> *mut c_void;
    fn FillRect(dc: *mut c_void, rect: *const WinRect, brush: *mut c_void) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn register_digits_once() {
    static REGISTERED: OnceLock<()> = OnceLock::new();
    REGISTERED.get_or_init(|| {
        let mut num = 0u32;
        // 静态字节只在进程生命周期内使用；AddFontMemResourceEx 会复制字体数据。
        let ptr = DIGITS_BYTES.as_ptr() as *mut c_void;
        unsafe {
            AddFontMemResourceEx(ptr, DIGITS_BYTES.len() as u32, std::ptr::null_mut(), &mut num);
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Digits,
    Cjk,
}

/// GDI 文本引擎：按 `(字号, 字体种类)` 缓存字号对象；所有度量结果换算成逻辑点。
pub struct TextEngine {
    dc: *mut c_void,
    ppp: f32,
    cjk_face: String,
    fonts: RefCell<HashMap<(i32, Kind), *mut c_void>>,
}

impl TextEngine {
    /// 建一个文本引擎。`cjk_face` 为 `None` 时用拉丁兜底面（不崩溃，中文会缺字）。
    /// `ppp` 是设备像素 / 逻辑点的比例。
    pub fn new(cjk_face: Option<&str>, ppp: f32) -> Self {
        register_digits_once();
        let ppp = if ppp.is_finite() && ppp > 0.0 { ppp } else { 1.0 };
        let dc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
        Self {
            dc,
            ppp,
            cjk_face: cjk_face.unwrap_or(FALLBACK_FACE).to_string(),
            fonts: RefCell::new(HashMap::new()),
        }
    }

    pub fn ppp(&self) -> f32 {
        self.ppp
    }

    fn font(&self, size: f32, kind: Kind) -> *mut c_void {
        let key = ((size * 100.0).round() as i32, kind);
        if let Some(&f) = self.fonts.borrow().get(&key) {
            return f;
        }
        let face = match kind {
            Kind::Digits => DIGITS_FACE,
            Kind::Cjk => self.cjk_face.as_str(),
        };
        let face_w = wide(face);
        let px = ((size * self.ppp).round() as i32).max(1);
        let font = unsafe {
            CreateFontW(
                -px,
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
        self.fonts.borrow_mut().insert(key, font);
        font
    }

    fn select(&self, size: f32, kind: Kind) -> *mut c_void {
        let f = self.font(size, kind);
        unsafe { SelectObject(self.dc, f) }
    }

    fn extent_px(&self, text: &str) -> i32 {
        let w: Vec<u16> = text.encode_utf16().collect();
        if w.is_empty() {
            return 0;
        }
        let mut sz = Size { cx: 0, cy: 0 };
        unsafe {
            GetTextExtentPoint32W(self.dc, w.as_ptr(), w.len() as i32, &mut sz);
        }
        sz.cx.max(0)
    }

    /// 在**当前 DC 上选中 `(size, kind)` 的字体**之后量一段文字的步进宽度（物理像素）。
    ///
    /// ⚠️ 度量与绘制必须共用这一把尺子。`draw_text` 原先推进 x 时复用 `extent_px`
    /// 却没先把该段的字体选进测量 DC —— 那时候量的是上一次 [`Self::measure`] 留下的
    /// 那个字体，混排串（`上下文 9%`、`165.0M`、`子代理 12`）的段间步进因此错位：
    /// `%` 被画到排版框外、挤占了与今日 token 之间的 8pt 间隙（ticket 02 遗留缺陷，
    /// 旧版墨迹间隙 10px，改正前 4px）。
    fn extent_for(&self, size: f32, kind: Kind, text: &str) -> i32 {
        self.select(size, kind);
        self.extent_px(text)
    }

    /// 量文字宽度（逻辑点）。按字体分段相加，与渲染时的推进完全一致。
    pub fn measure(&self, text: &str, size: f32, family: Family) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let mut px = 0i32;
        for (digits, seg) in runs(text, family) {
            let kind = if digits { Kind::Digits } else { Kind::Cjk };
            px = px.saturating_add(self.extent_for(size, kind, seg));
        }
        px as f32 / self.ppp
    }

    /// 文本块的名义高度（逻辑点）。
    pub fn height(&self, size: f32, family: Family) -> f32 {
        nominal_height(size, family)
    }

    /// 把一条 `Text` 指令画到 `dc` 上（预乘处理由 [`crate::native::Surface::apply_rounding`] 统一做）。
    pub fn draw_text(&self, dc: *mut c_void, op: &DrawOp) {
        let DrawOp::Text {
            pos,
            text,
            size,
            family,
            color,
            ..
        } = op
        else {
            return;
        };
        if text.is_empty() || dc.is_null() {
            return;
        }
        // 用中文字体（或兜底）的度量决定共享基线：字形单元在名义框内垂直居中。
        let cjk_font = self.font(*size, Kind::Cjk);
        unsafe {
            let old = SelectObject(dc, cjk_font);
            let mut tm: TextMetricW = std::mem::zeroed();
            GetTextMetricsW(dc, &mut tm);
            SelectObject(dc, old);
            let h_nom_px = nominal_height(*size, *family) * self.ppp;
            let cell_top = pos.y * self.ppp + (h_nom_px - tm.height as f32) / 2.0;
            let baseline = (cell_top + tm.ascent as f32).round() as i32;
            SetBkMode(dc, TRANSPARENT);
            let colorref = (color.r() as u32) | ((color.g() as u32) << 8) | ((color.b() as u32) << 16);
            SetTextColor(dc, colorref);
            SetTextAlign(dc, TA_LEFT | TA_BASELINE);

            let mut x_px = (pos.x * self.ppp).round() as i32;
            for (digits, seg) in runs(text, *family) {
                let kind = if digits { Kind::Digits } else { Kind::Cjk };
                let font = self.font(*size, kind);
                let prev = SelectObject(dc, font);
                // 先量（在本引擎的测量 DC 上选中同一字体）再画；步进与 `measure` 逐像素一致。
                let w = self.extent_for(*size, kind, seg);
                let segw: Vec<u16> = seg.encode_utf16().collect();
                TextOutW(dc, x_px, baseline, segw.as_ptr(), segw.len() as i32);
                SelectObject(dc, prev);
                x_px += w;
            }
        }
    }
}

impl Drop for TextEngine {
    fn drop(&mut self) {
        unsafe {
            for (_, &f) in self.fonts.borrow().iter() {
                if !f.is_null() {
                    DeleteObject(f);
                }
            }
        }
        if !self.dc.is_null() {
            unsafe {
                DeleteDC(self.dc);
            }
        }
    }
}

fn fill_rect_color(dc: *mut c_void, x0: f32, y0: f32, x1: f32, y1: f32, color: Color32) {
    let l = x0.round() as i32;
    let t = y0.round() as i32;
    let r = x1.round() as i32;
    let b = y1.round() as i32;
    if r <= l || b <= t {
        return;
    }
    let colorref = (color.r() as u32) | ((color.g() as u32) << 8) | ((color.b() as u32) << 16);
    let rect = WinRect {
        left: l,
        top: t,
        right: r,
        bottom: b,
    };
    unsafe {
        let brush = CreateSolidBrush(colorref);
        if !brush.is_null() {
            FillRect(dc, &rect, brush);
            DeleteObject(brush);
        }
    }
}

/// 把一帧的绘制指令渲染到内存 DC 上（`ppp` = 设备像素 / 逻辑点）。
///
/// 文本由 [`TextEngine`] 画（共享基线）；矩形与线用 GDI 实心填充。圆角透明由调用方在
/// 绘制完成后用 `Surface::apply_rounding` 统一做。
pub fn render_ops(dc: *mut c_void, ops: &[DrawOp], engine: &TextEngine, ppp: f32) {
    if dc.is_null() {
        return;
    }
    for op in ops {
        match op {
            DrawOp::Rect { rect, color, .. } => {
                fill_rect_color(
                    dc,
                    rect.min.x * ppp,
                    rect.min.y * ppp,
                    rect.max.x * ppp,
                    rect.max.y * ppp,
                    *color,
                );
            }
            DrawOp::Line {
                from,
                to,
                width,
                color,
            } => {
                let w = (width * ppp).max(1.0);
                if (from.y - to.y).abs() <= (from.x - to.x).abs() {
                    // 水平线：以 y 为中心
                    let y0 = from.y * ppp - w / 2.0;
                    let xa = from.x.min(to.x) * ppp;
                    let xb = from.x.max(to.x) * ppp;
                    fill_rect_color(dc, xa, y0, xb, y0 + w, *color);
                } else {
                    let x0 = from.x * ppp - w / 2.0;
                    let ya = from.y.min(to.y) * ppp;
                    let yb = from.y.max(to.y) * ppp;
                    fill_rect_color(dc, x0, ya, x0 + w, yb, *color);
                }
            }
            DrawOp::Text { .. } => engine.draw_text(dc, op),
        }
    }
}

/// 把逻辑点尺寸取整为物理像素尺寸（供窗口/缓冲用）。
pub fn to_px_size(size: Vec2, ppp: f32) -> (usize, usize) {
    let w = (size.x * ppp).round().max(1.0) as usize;
    let h = (size.y * ppp).round().max(1.0) as usize;
    (w, h)
}

/// 文字块在版面上的矩形（记录器/测试用）：`pos` + `(width, nominal_height)`。
pub fn text_rect(pos: Pos2, width: f32, size: f32, family: Family) -> Rect {
    Rect::from_min_size(pos, Vec2::new(width, nominal_height(size, family)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_split_digits_and_cjk_only_in_the_proportional_family() {
        assert_eq!(
            runs("上下文 68%", Family::Proportional),
            vec![(false, "上下文 "), (true, "68"), (false, "%")]
        );
        assert_eq!(runs("02:13", Family::Proportional), vec![(true, "02:13")]);
        // 会名/顶栏族整串走中文字体，数字不切出去
        assert_eq!(runs("v3 报告 2026", Family::Text), vec![(false, "v3 报告 2026")]);
    }

    #[test]
    fn nominal_heights_match_the_old_layout_numbers() {
        assert_eq!(nominal_height(17.0, Family::Text), 22.0);
        assert_eq!(nominal_height(13.0, Family::Text), 17.0);
        assert_eq!(nominal_height(11.25, Family::Proportional), 12.0);
        assert_eq!(nominal_height(15.0, Family::Proportional), 16.0);
    }

    #[test]
    fn font_file_names_map_to_gdi_faces() {
        assert_eq!(face_for_font_file("msyh.ttc"), Some("Microsoft YaHei"));
        assert_eq!(face_for_font_file("Deng.ttf"), Some("DengXian"));
        assert_eq!(face_for_font_file("simsun.ttc"), Some("SimSun"));
        assert_eq!(face_for_font_file("nope.ttf"), None);
    }

    #[test]
    fn measure_is_additive_over_runs_and_never_panics_without_cjk() {
        let engine = TextEngine::new(Some("Microsoft YaHei"), 1.0);
        let whole = engine.measure("上下文 68%", 15.0, Family::Proportional);
        let parts = engine.measure("上下文 ", 15.0, Family::Proportional)
            + engine.measure("68", 15.0, Family::Proportional)
            + engine.measure("%", 15.0, Family::Proportional);
        assert!((whole - parts).abs() < 0.01, "整串宽 {whole} != 分段和 {parts}");
        assert!(whole > 0.0);

        let no_cjk = TextEngine::new(None, 1.0);
        assert!(no_cjk.measure("工作中", 15.0, Family::Proportional) >= 0.0);
    }

    #[test]
    fn digits_are_measured_with_the_digit_subset_and_names_with_the_cjk_font() {
        let engine = TextEngine::new(Some("Microsoft YaHei"), 1.0);
        // 比例族里的数字走数码子集：宽度应等于纯数码段之和，且与走中文字体的会名族不同
        let digit_prop = engine.measure("0", 15.0, Family::Proportional);
        let digit_expected = 12.0; // DSEG14 0-9 = 816/1000 em，@15pt
        assert!(
            (digit_prop - digit_expected).abs() <= 0.6,
            "比例族数字宽度应接近数码子集 {digit_expected}，实测 {digit_prop}"
        );
        let in_text_family = engine.measure("0", 15.0, Family::Text);
        assert!(
            (in_text_family - digit_prop).abs() > 1.0,
            "会名族里的数字不该走数码字体（{in_text_family} vs {digit_prop}）"
        );
    }

}
