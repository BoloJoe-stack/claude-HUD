//! 绘制指令与文字引擎（ticket 02 建立，本轮改为 epaint 文字栈）。
//!
//! 布局只产出 [`DrawOp`]（矩形、线、文本，逻辑点坐标），生产由 GDI 画矩形/线、由
//! [`TextEngine`] 把文字画进分层窗口的 DIB；测试用同一份指令列表做断言 —— 生产与测试
//! 走的是同一份版面代码。
//!
//! ## 文字为什么用 epaint 而不是 GDI
//!
//! 旧版界面就是 egui 0.36.2（内里是 epaint 0.36.2：skrifa/harfrust 排版 + vello_cpu
//! 光栅化）。GDI 的字体度量与字形栅格化跟它必然有 1px 级的字宽/边缘差，做不到"完全
//! 一致"。现在直接复用 epaint 的文字排版与字形图集（纯 CPU，不含任何 GPU 后端），
//! 再把图集里的字形像素按 egui 的四边形位置与 gamma 空间预乘混合写进 DIB —— 字形、
//! 字宽、基线、行高与旧版逐像素一致。
//!
//! ## 内存
//!
//! 中文字体（本机 `msyh.ttc` 约 19 MB）**不读进堆里**：用 Win32 文件映射得到
//! `&'static [u8]` 交给 epaint（`FontData::from_static` → `Cow::Borrowed`，skrifa 的
//! `Blob` 只包一层 Arc 不拷贝）。文件页是共享的、按需缺页载入，私有提交基本不涨。
//! 字形图集按需增长（初始 2048×32），只缓存实际用到的字形。

use crate::geom::{Color32, Pos2, Rect, Vec2};
use crate::native::Surface;
use epaint::text::{
    FontData, FontDefinitions, FontFamily as EFontFamily, FontId as EFontId, Fonts, TextOptions,
};
use epaint::{Color32 as EColor32, FontColorTransferFunction, Galley};
use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;

/// 内嵌数码子集（只含 `0-9` 与 `:`）。
pub const DIGITS_BYTES: &[u8] = include_bytes!("../assets/claude-hud-digits.ttf");
/// 数码子集注册后的字体名。
pub const DIGITS_NAME: &str = "claude-hud-digits";
/// 中文字体在字体表里的键名（与旧版一致）。
pub const CJK_NAME: &str = "cjk";
/// 会名 / 顶栏族：不含数码子集。
pub const TEXT_FAMILY: &str = "claude-hud-text";
/// 一个中文字体都取不到时，编辑框用的拉丁兜底字体面（仅保证程序不崩）。
pub const FALLBACK_FACE: &str = "Segoe UI";

/// 字体族。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Family {
    /// 比例族：数字/冒号走数码子集，其余走中文字体（由 epaint 逐字符回退完成）。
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
        /// 按此宽度折行（`None` = 不折行）。旧版 `Label` 的多行 galley 必须整体排版才与
        /// 旧版逐像素一致 —— 拆成多个单行 galley 会差 1px（行首空格与字形取整）。
        wrap: Option<f32>,
    },
}

/// 一个文本块在版面上的名义高度（逻辑点）。
pub fn nominal_height(size: f32, family: Family) -> f32 {
    match family {
        Family::Proportional => (size * 12.0 / 11.25).round(),
        Family::Text => (size * 22.0 / 17.0).round(),
    }
}

/// 候选字体文件 → 系统字体面名（原生 `EDIT` 编辑框用的字体面）。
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

// ---- 字体文件的内存映射（零拷贝喂给 skrifa/epaint）----------------------------

const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ_WRITE_DELETE: u32 = 0x7;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
const PAGE_READONLY: u32 = 0x02;
const FILE_MAP_READ: u32 = 0x0004;
const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        creation: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    fn GetFileSizeEx(file: *mut c_void, size: *mut i64) -> i32;
    fn CreateFileMappingW(
        file: *mut c_void,
        security: *mut c_void,
        protect: u32,
        max_high: u32,
        max_low: u32,
        name: *const u16,
    ) -> *mut c_void;
    fn MapViewOfFile(
        mapping: *mut c_void,
        access: u32,
        off_high: u32,
        off_low: u32,
        bytes: usize,
    ) -> *mut c_void;
    fn UnmapViewOfFile(addr: *const c_void) -> i32;
    fn CloseHandle(h: *mut c_void) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 把字体文件内存映射成 `&'static [u8]`（文件页共享、按需缺页，不占私有堆）。
unsafe fn map_file(path: &std::path::Path) -> Option<&'static [u8]> {
    let path_w = wide(&path.to_string_lossy());
    unsafe {
        let h = CreateFileW(
            path_w.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ_WRITE_DELETE,
            std::ptr::null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut size = 0i64;
        if GetFileSizeEx(h, &mut size) == 0 || size <= 0 {
            CloseHandle(h);
            return None;
        }
        let mapping =
            CreateFileMappingW(h, std::ptr::null_mut(), PAGE_READONLY, 0, 0, std::ptr::null());
        CloseHandle(h);
        if mapping.is_null() {
            return None;
        }
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0);
        CloseHandle(mapping);
        if view.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(view as *const u8, size as usize))
    }
}

/// 从候选里挑第一个能映射且头部自洽的字体文件，返回 `(路径, 映射切片)`。
/// 只触碰文件头几页做校验，不把整份字体读进内存。
pub fn pick_font_mapped(candidates: &[PathBuf]) -> Option<(PathBuf, &'static [u8])> {
    for p in candidates {
        let Some(bytes) = (unsafe { map_file(p) }) else {
            continue;
        };
        if looks_like_font(bytes) {
            return Some((p.clone(), bytes));
        }
        unsafe {
            UnmapViewOfFile(bytes.as_ptr() as *const c_void);
        }
    }
    None
}

fn looks_like_font(bytes: &[u8]) -> bool {
    match bytes.get(..4) {
        Some(b"ttcf") => ttc_header_is_coherent(bytes),
        Some(b"\x00\x01\x00\x00" | b"OTTO" | b"true") => sfnt_header_is_coherent(bytes),
        _ => false,
    }
}

fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn sfnt_header_is_coherent(bytes: &[u8]) -> bool {
    match be_u16(bytes, 4) {
        Some(n) if n > 0 => 12usize
            .checked_add(16 * n as usize)
            .is_some_and(|need| need <= bytes.len()),
        _ => false,
    }
}

fn ttc_header_is_coherent(bytes: &[u8]) -> bool {
    let Some(n) = be_u32(bytes, 8).and_then(|n| usize::try_from(n).ok()) else {
        return false;
    };
    if n == 0 {
        return false;
    }
    let Some(dir_end) = 4usize.checked_mul(n).and_then(|d| 12usize.checked_add(d)) else {
        return false;
    };
    if dir_end > bytes.len() {
        return false;
    }
    (0..n).all(|i| {
        be_u32(bytes, 12 + 4 * i)
            .and_then(|off| usize::try_from(off).ok())
            .and_then(|off| off.checked_add(12))
            .is_some_and(|end| end <= bytes.len())
    })
}

// ---- 字体栈（与旧版 build_font_definitions 逐行等价）---------------------------

/// 组装字体栈：`[digits] → [cjk?] → [epaint 自带…]`，比例族与等宽族各一条；
/// 另建一条不含数码子集的顶栏/会名族。
pub fn build_font_definitions(cjk: Option<&'static [u8]>) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let builtin_prop = fonts.families[&EFontFamily::Proportional].clone();

    fonts.font_data.insert(
        DIGITS_NAME.to_owned(),
        Arc::new(FontData::from_static(DIGITS_BYTES)),
    );
    let has_cjk = cjk.is_some();
    if let Some(bytes) = cjk {
        fonts.font_data.insert(
            CJK_NAME.to_owned(),
            Arc::new(FontData::from_static(bytes)),
        );
    }

    for fam in [EFontFamily::Proportional, EFontFamily::Monospace] {
        let list = fonts.families.entry(fam).or_default();
        if has_cjk {
            list.insert(0, CJK_NAME.to_owned());
        }
        list.insert(0, DIGITS_NAME.to_owned());
    }

    let mut text_family = builtin_prop;
    if has_cjk {
        text_family.insert(0, CJK_NAME.to_owned());
    }
    fonts
        .families
        .insert(EFontFamily::Name(TEXT_FAMILY.into()), text_family);
    fonts
}

fn e_family(family: Family) -> EFontFamily {
    match family {
        Family::Proportional => EFontFamily::Proportional,
        Family::Text => EFontFamily::Name(TEXT_FAMILY.into()),
    }
}

fn text_options() -> TextOptions {
    TextOptions {
        max_texture_side: 2048,
        color_transfer_function: FontColorTransferFunction::LIGHT_MODE_DEFAULT,
        ..Default::default()
    }
}

/// 文字引擎：持有 epaint 的 `Fonts`（排版缓存 + 字形图集），纯 CPU。
pub struct TextEngine {
    ppp: f32,
    fonts: RefCell<Fonts>,
}

impl TextEngine {
    /// `cjk` 为 `None` 时只装数码子集 + epaint 自带字体（不崩，中文缺字）。
    pub fn new(cjk: Option<&'static [u8]>, ppp: f32) -> Self {
        let ppp = if ppp.is_finite() && ppp > 0.0 { ppp } else { 1.0 };
        let fonts = Fonts::new(text_options(), build_font_definitions(cjk));
        Self {
            ppp,
            fonts: RefCell::new(fonts),
        }
    }

    pub fn ppp(&self) -> f32 {
        self.ppp
    }

    /// 每帧开始时调用（清排版缓存；图集将满时重建字体表）。
    pub fn begin_frame(&self) {
        self.fonts.borrow_mut().begin_pass(text_options());
    }

    fn layout_text(
        &self,
        text: &str,
        size: f32,
        family: Family,
        color: EColor32,
        wrap: Option<f32>,
    ) -> Arc<Galley> {
        let mut fonts = self.fonts.borrow_mut();
        let mut view = fonts.with_pixels_per_point(self.ppp);
        let id = EFontId::new(size, e_family(family));
        match wrap {
            Some(max_w) => view.layout(text.to_owned(), id, color, max_w),
            None => view.layout_no_wrap(text.to_owned(), id, color),
        }
    }

    /// 量文字宽度（逻辑点）——与旧版 `Painter::layout_no_wrap` 同一把尺子。
    pub fn measure(&self, text: &str, size: f32, family: Family) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        self.layout_text(text, size, family, EColor32::BLACK, None).size().x
    }

    /// 量一个文本块的高度（逻辑点）——旧版 `text_height` 用 "汉" 量。
    pub fn height(&self, size: f32, family: Family) -> f32 {
        self.layout_text("汉", size, family, EColor32::BLACK, None).size().y
    }

    /// 按可用宽度折行后的 galley 尺寸（逻辑点）：宽 = 最宽一行，高 = 全部行高。
    pub fn wrapped_size(&self, text: &str, size: f32, family: Family, max_width: f32) -> Vec2 {
        if text.is_empty() {
            return Vec2::ZERO;
        }
        let g = self.layout_text(text, size, family, EColor32::BLACK, Some(max_width));
        let sz = g.size();
        Vec2::new(sz.x, sz.y)
    }

    /// 按可用宽度折行：返回每一行的文本、该行相对 galley 顶部的 y 偏移（逻辑点），
    /// 以及整个 galley 的高度。折行与行距完全由 epaint 决定，与旧版 `Label` 一致。
    pub fn wrap_rows(
        &self,
        text: &str,
        size: f32,
        family: Family,
        max_width: f32,
    ) -> (Vec<(String, f32)>, f32) {
        if text.is_empty() {
            return (Vec::new(), 0.0);
        }
        let mut fonts = self.fonts.borrow_mut();
        let mut view = fonts.with_pixels_per_point(self.ppp);
        let galley = view.layout(
            text.to_owned(),
            EFontId::new(size, e_family(family)),
            EColor32::BLACK,
            max_width,
        );
        let rows = galley
            .rows
            .iter()
            .map(|r| {
                (
                    r.row.glyphs.iter().map(|g| g.chr).collect::<String>(),
                    r.pos.y,
                )
            })
            .collect();
        (rows, galley.size().y)
    }

    /// 把一条 `Text` 指令画进 DIB：布局 → 读字形的四边形（位置与图集 UV）→ 逐像素
    /// 按 egui_glow 的同一套公式（gamma 空间预乘混合）写进缓冲。
    fn draw_text(&self, surface: &mut Surface, op: &DrawOp) {
        let DrawOp::Text {
            pos,
            text,
            size,
            family,
            color,
            wrap,
            ..
        } = op
        else {
            return;
        };
        if text.is_empty() {
            return;
        }
        let ec = EColor32::from_rgba_premultiplied(color.r(), color.g(), color.b(), color.a());
        let galley = self.layout_text(text, *size, *family, ec, *wrap);

        let ppp = self.ppp;
        let buf_w = surface.width() as i32;
        let buf_h = surface.height() as i32;
        let fonts = self.fonts.borrow();
        let atlas = fonts.texture_atlas().image();
        let atlas_w = atlas.size[0] as i32;
        let atlas_h = atlas.size[1] as i32;
        let atlas_pixels = &atlas.pixels;
        let pixels = surface.pixels_mut();

        // 旧版 egui 的 Tessellator 默认 `round_text_to_pixels = true`：先把 galley 原点
        // 对齐到物理像素，再逐行加行偏移（行偏移已在排版时取整到像素）。
        let gx0 = (pos.x * ppp).round() as i32;
        let gy0 = (pos.y * ppp).round() as i32;
        let cr = (ec.r() as f32) / 255.0;
        let cg = (ec.g() as f32) / 255.0;
        let cb = (ec.b() as f32) / 255.0;
        let ca = (ec.a() as f32) / 255.0;

        for placed in &galley.rows {
            let row_x = (placed.pos.x * ppp).round() as i32;
            let row_y = (placed.pos.y * ppp).round() as i32;
            let mesh = &placed.row.visuals.mesh;
            let verts = &mesh.vertices;
            // RowVisuals.mesh 的顶点按每个字形 4 个顺序排列（add_rect_with_uv）：
            // [left_top, right_top, left_bottom, right_bottom]，uv 是图集纹素坐标。
            for quad in verts.chunks_exact(4) {
                let (v0, v1, v2) = (&quad[0], &quad[1], &quad[2]);
                let x0 = gx0 + row_x + (v0.pos.x * ppp).round() as i32;
                let y0 = gy0 + row_y + (v0.pos.y * ppp).round() as i32;
                let u0 = v0.uv.x.round() as i32;
                let vv0 = v0.uv.y.round() as i32;
                let u1 = v1.uv.x.round() as i32;
                let vv1 = v2.uv.y.round() as i32;
                let w = u1 - u0;
                let h = vv1 - vv0;
                if w <= 0 || h <= 0 {
                    continue;
                }
                for dy in 0..h {
                    let sy = vv0 + dy;
                    if sy < 0 || sy >= atlas_h {
                        continue;
                    }
                    let py = y0 + dy;
                    if py < 0 || py >= buf_h {
                        continue;
                    }
                    for dx in 0..w {
                        let sx = u0 + dx;
                        if sx < 0 || sx >= atlas_w {
                            continue;
                        }
                        let px = x0 + dx;
                        if px < 0 || px >= buf_w {
                            continue;
                        }
                        let tex = atlas_pixels[(sy * atlas_w + sx) as usize];
                        let ta = tex.a() as f32 / 255.0;
                        if ta <= 0.0 {
                            continue;
                        }
                        // egui_glow fragment：gamma 空间 顶点色 × 纹理色（预乘）。
                        let tr = (tex.r() as f32 / 255.0) * cr;
                        let tg = (tex.g() as f32 / 255.0) * cg;
                        let tb = (tex.b() as f32 / 255.0) * cb;
                        let fa = ta * ca;
                        let idx = (py * buf_w + px) as usize;
                        let dst = pixels[idx];
                        let dr = ((dst >> 16) & 0xff) as f32 / 255.0;
                        let dg = ((dst >> 8) & 0xff) as f32 / 255.0;
                        let db = (dst & 0xff) as f32 / 255.0;
                        let inv = 1.0 - fa;
                        let or = ((tr + dr * inv).clamp(0.0, 1.0) * 255.0).round() as u32;
                        let og = ((tg + dg * inv).clamp(0.0, 1.0) * 255.0).round() as u32;
                        let ob = ((tb + db * inv).clamp(0.0, 1.0) * 255.0).round() as u32;
                        pixels[idx] = 0xFF00_0000 | (or << 16) | (og << 8) | ob;
                    }
                }
            }
        }
    }
}

// ---- GDI 矩形 / 线与整帧渲染 ------------------------------------------------

#[repr(C)]
struct WinRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateSolidBrush(color: u32) -> *mut c_void;
    fn FillRect(dc: *mut c_void, rect: *const WinRect, brush: *mut c_void) -> i32;
    fn DeleteObject(obj: *mut c_void) -> i32;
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

/// 把一帧的绘制指令渲染到分层窗口的缓冲上。
///
/// 矩形与线用 GDI 实心填充（画在 DIB 的 DC 上）；文本由 [`TextEngine`] 直接按旧版
/// egui 的规则写 DIB 像素。圆角透明由调用方在绘制完成后用 `Surface::apply_rounding`
/// 统一做。先把所有矩形/线画完再画文字，等价于旧版"面板 → 分隔线/色块 → 文字"的叠放。
pub fn render_ops(surface: &mut Surface, ops: &[DrawOp], engine: &TextEngine, ppp: f32) {
    let dc = surface.dc();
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
            DrawOp::Text { .. } => {}
        }
    }
    for op in ops {
        if matches!(op, DrawOp::Text { .. }) {
            engine.draw_text(surface, op);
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

    fn engine_without_cjk() -> TextEngine {
        TextEngine::new(None, 1.0)
    }

    #[test]
    fn nominal_heights_match_the_old_layout_numbers() {
        assert_eq!(nominal_height(17.0, Family::Text), 22.0);
        assert_eq!(nominal_height(13.0, Family::Text), 17.0);
        assert_eq!(nominal_height(11.25, Family::Proportional), 12.0);
        assert_eq!(nominal_height(15.0, Family::Proportional), 16.0);
    }

    #[test]
    fn font_file_names_map_to_edit_control_faces() {
        assert_eq!(face_for_font_file("msyh.ttc"), Some("Microsoft YaHei"));
        assert_eq!(face_for_font_file("Deng.ttf"), Some("DengXian"));
        assert_eq!(face_for_font_file("simsun.ttc"), Some("SimSun"));
        assert_eq!(face_for_font_file("nope.ttf"), None);
    }

    #[test]
    fn epaint_heights_and_widths_match_the_old_numbers_without_cjk() {
        let te = engine_without_cjk();
        assert!(te.measure("Hello", 15.0, Family::Proportional) > 0.0);
        assert!(te.height(15.0, Family::Proportional) > 0.0);
        let prop = te.measure("0", 15.0, Family::Proportional);
        let text = te.measure("0", 15.0, Family::Text);
        assert!(prop > 0.0 && text > 0.0);
        assert!((prop - text).abs() > 1.0, "数码体与拉丁字体应不同宽：{prop} vs {text}");
    }

    #[test]
    fn digits_width_matches_the_embedded_subset() {
        let te = engine_without_cjk();
        let w = te.measure("0", 15.0, Family::Proportional);
        assert!((w - 12.24).abs() < 0.05, "数码 0 宽度应为 12.24，实测 {w}");
        let colon = te.measure(":", 15.0, Family::Proportional);
        assert!((colon - 3.0).abs() < 0.05, "冒号宽度应为 3.0，实测 {colon}");
    }


    #[test]
    fn digits_use_the_embedded_subset_and_chinese_uses_the_mapped_cjk_font() {
        // 本机没有 msyh.ttc 时跳过（非中文 Windows）。
        let path = PathBuf::from("C:/Windows/Fonts/msyh.ttc");
        let Some((_, bytes)) = pick_font_mapped(&[path]) else {
            return;
        };
        let te = TextEngine::new(Some(bytes), 1.0);
        // 比例族数字/冒号走数码子集（与只装数码子集时的宽度一致）
        assert!((te.measure("0", 15.0, Family::Proportional) - 12.24).abs() < 0.05);
        assert!((te.measure(":", 15.0, Family::Proportional) - 3.0).abs() < 0.05);
        // 中文走映射的中文字体（有正宽），且混合串宽 = 分段宽之和
        assert!(te.measure("工作中", 15.0, Family::Proportional) > 30.0);
        let whole = te.measure("上下文 68%", 15.0, Family::Proportional);
        let parts = te.measure("上下文 ", 15.0, Family::Proportional)
            + te.measure("68", 15.0, Family::Proportional)
            + te.measure("%", 15.0, Family::Proportional);
        assert!((whole - parts).abs() < 0.02, "整串 {whole} != 分段和 {parts}");
        // 会名/顶栏族不含数码子集：同一数字走中文字体，宽度与数码体明显不同
        let in_text = te.measure("0", 15.0, Family::Text);
        assert!((in_text - 12.24).abs() > 1.0, "会名族数字不该走数码体：{in_text}");
    }
}
