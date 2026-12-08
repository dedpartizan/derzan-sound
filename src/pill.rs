use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowLongPtrW,
    LoadCursorW, PostMessageW, RegisterClassExW, SetCursor, SetWindowLongPtrW, ShowWindow,
    UpdateLayeredWindow, CREATESTRUCTW, CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA,
    IDC_ARROW, IDC_HAND, IDC_SIZEALL, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE, SW_SHOWNOACTIVATE,
    ULW_ALPHA, WM_CAPTURECHANGED, WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_RBUTTONUP,
    WM_SETCURSOR, WM_USER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

#[link(name = "user32")]
extern "system" {
    fn GetCursorPos(lp_point: *mut POINT) -> i32;
    fn ScreenToClient(hwnd: HWND, lp_point: *mut POINT) -> i32;
    fn TrackMouseEvent(lp_event_track: *mut TrackMouseEventStruct) -> i32;
    fn SetCapture(hwnd: HWND) -> HWND;
    fn ReleaseCapture() -> i32;
}

#[repr(C)]
struct TrackMouseEventStruct {
    cb_size: u32,
    dw_flags: u32,
    hwnd_track: HWND,
    dw_hover_time: u32,
}

const TME_LEAVE_FLAG: u32 = 0x0000_0002;
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

use crate::d2d::{
    lerp_color, mul_alpha, rgba, with_alpha_helper, ButtonStyle, D2DContext, FontKind, HAlign,
    RectF, COLOR_HIGHLIGHT, COLOR_MUTED, COLOR_TEXT,
};
use crate::metadata::{self, RADIAL_BARS};

const PILL_CLASS: &str = "DerzanSoundPillWindow";
pub const WM_APP_PILL_CMD: u32 = WM_USER + 34;

pub const PILL_CMD_RESTORE: usize = 1;
pub const PILL_CMD_HIDE: usize = 2;
pub const PILL_CMD_PLAY_PAUSE: usize = 3;
pub const PILL_CMD_PREV: usize = 4;
pub const PILL_CMD_NEXT: usize = 5;
pub const PILL_CMD_SEEK_PERMILLE: usize = 6;
pub const PILL_CMD_WAKE: usize = 7;
pub const PILL_CMD_LAYOUT_CHANGED: usize = 8;
pub const PILL_CMD_VOLUME_PERMILLE: usize = 9;
pub const PILL_CMD_SEEK_HOLD_START: usize = 10;
pub const PILL_CMD_SEEK_HOLD_END: usize = 11;
pub const PILL_CMD_SCRUB_STATE: usize = 12;
pub const PILL_CMD_PLAY_TRACK_IDX: usize = 13;
pub const PILL_CMD_BOOK_TOGGLE: usize = 14;
pub const PILL_CMD_BOOK_SCROLL: usize = 15;

const CANVAS_W: i32 = 560;
const CANVAS_H: i32 = 430;

#[allow(dead_code)]
pub const H_COMPACT_W: f32 = 382.0;
#[allow(dead_code)]
pub const H_COMPACT_H: f32 = 52.0;
#[allow(dead_code)]
const H_COMPACT_RAD: f32 = 26.0;
const H_EXPANDED_W: f32 = 446.0;
const H_EXPANDED_H: f32 = 112.0;
const H_EXPANDED_RAD: f32 = 22.0;

const V_COMPACT_W: f32 = 64.0;
const V_COMPACT_H: f32 = 248.0;
const V_COMPACT_RAD: f32 = 32.0;
const V_EXPANDED_W: f32 = 192.0;
const V_EXPANDED_H: f32 = 376.0;
const V_EXPANDED_RAD: f32 = 24.0;

#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DotPulseStyle {
    #[default]
    Glow,
    Bars,
    Both,
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LightFillMode {
    #[default]
    Left,
    Right,
    Sides,
    Top,
    Bottom,
    TopBottom,
}

#[derive(Clone, Copy)]
pub enum PillAction {
    Restore,
    Hide,
    Rotate,
    ToggleBook,
    BookPlay(usize),
    BookScroll(i8),
    SeekBack,
    Prev,
    PlayPause,
    Next,
    SeekFwd,
    Seek,
    Volume,
}

pub struct PillRenderInput<'a> {
    pub snap: &'a PillSnapshot,
    pub cover_bmp: Option<&'a ID2D1Bitmap>,
    pub aura_circle_bmp: Option<&'a ID2D1Bitmap>,
    pub aura_rect_bmp: Option<&'a ID2D1Bitmap>,
    pub center_x: f32,
    pub center_y: f32,
    pub slide_t: f32,
    pub expand_t: f32,
    pub orient_t: f32,
    pub dot_mode: bool,
    pub dot_size: f32,
    pub compact_w: f32,
    pub compact_h: f32,
    pub compact_big_lyrics: bool,
    pub compact_eq_mode: bool,
    pub lyric_swap_t: f32,
    pub light_fill: f32,
    pub light_fill_mode: LightFillMode,
    pub smooth_subtitles: bool,
    pub subtitle_dir: u8,
    pub prev_subtitle: &'a str,
    pub subtitle_slide_t: f32,
    pub seek_step_secs: f32,
    pub dot_tap_flash: f32,
    pub dot_pulse_level: f32,
    pub dot_pulse_style: DotPulseStyle,
    pub pulse_sharpness: f32,
    pub pulse_phase: f32,
    pub opacity_mul: f32,
    pub is_preview: bool,
    pub custom_bg_bmp: Option<&'a ID2D1Bitmap>,
    pub book_t: f32,
    pub book_covers: [Option<&'a ID2D1Bitmap>; 5],
    pub book_side_left: bool,
    pub book_hover: [f32; 5],
    pub book_scroll_frac: f32,
    pub mx: f32,
    pub my: f32,
    pub hovered: bool,
}

pub struct PillRenderOutput {
    pub body: RectF,
    pub rad: f32,
    pub seek_rect: RectF,
    pub vol_rect: RectF,
    pub seek_vertical: bool,
    pub hit_zones: Vec<(RectF, PillAction)>,
    pub book_card_rects: [Option<RectF>; 5],
}

pub fn pill_dimensions(
    expand_t: f32,
    orient_t: f32,
    dot_mode: bool,
    dot_size: f32,
    compact_w: f32,
    compact_h: f32,
) -> (f32, f32, f32) {
    let e = expand_t.clamp(0.0, 1.0);
    let e_smooth = e * e * (3.0 - 2.0 * e);
    let o = orient_t.clamp(0.0, 1.0);
    let o_smooth = o * o * (3.0 - 2.0 * o);
    let dot_sz = dot_size.clamp(12.0, 56.0);
    let cw = compact_w.clamp(240.0, 500.0);
    let ch = compact_h.clamp(42.0, 80.0);
    let crad = ch * 0.5;

    let (hw, hh, hrad, vw, vh, vrad) = if dot_mode {
        (
            dot_sz + (H_EXPANDED_W - dot_sz) * e_smooth,
            dot_sz + (H_EXPANDED_H - dot_sz) * e_smooth,
            dot_sz * 0.5 + (H_EXPANDED_RAD - dot_sz * 0.5) * e_smooth,
            dot_sz + (V_EXPANDED_W - dot_sz) * e_smooth,
            dot_sz + (V_EXPANDED_H - dot_sz) * e_smooth,
            dot_sz * 0.5 + (V_EXPANDED_RAD - dot_sz * 0.5) * e_smooth,
        )
    } else {
        (
            cw + (H_EXPANDED_W - cw) * e_smooth,
            ch + (H_EXPANDED_H - ch) * e_smooth,
            crad + (H_EXPANDED_RAD - crad) * e_smooth,
            V_COMPACT_W + (V_EXPANDED_W - V_COMPACT_W) * e_smooth,
            V_COMPACT_H + (V_EXPANDED_H - V_COMPACT_H) * e_smooth,
            V_COMPACT_RAD + (V_EXPANDED_RAD - V_COMPACT_RAD) * e_smooth,
        )
    };

    (
        hw + (vw - hw) * o_smooth,
        hh + (vh - hh) * o_smooth,
        hrad + (vrad - hrad) * o_smooth,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SliderKind {
    Seek,
    Volume,
}

#[derive(Clone)]
pub struct PillSnapshot {
    pub title: String,
    pub subtitle: String,
    pub artist: String,
    pub is_playing: bool,
    pub pos_secs: f32,
    pub dur_secs: f32,
    pub volume: f32,
    pub bars: [f32; 5],
    pub spectrum: [f32; RADIAL_BARS],
    pub peaks: [f32; RADIAL_BARS],
    pub edge_rgb: [u8; 3],
    pub ring_rgb: [[u8; 3]; RADIAL_BARS],
    pub book_tracks: Vec<(usize, String)>,
    pub book_scroll_frac: f32,
    pub book_scroll_pos: f32,
    pub bg_color: [u8; 3],
    pub bg_color_intensity: f32,
    pub bg_dim: f32,
    pub bg_blur: f32,
    pub bg_image_path: Option<String>,
    pub bg_fill_pill_compact: f32,
    pub bg_fill_pill_expanded: f32,
    pub bg_fill_vpill_compact: f32,
    pub bg_fill_vpill_expanded: f32,
    pub dot_ring_color: [u8; 3],
    pub eq_cover_color: bool,
    pub eq_colors: [[u8; 3]; RADIAL_BARS],
    pub is_en: bool,
}

impl Default for PillSnapshot {
    fn default() -> Self {
        Self {
            title: String::new(),
            subtitle: String::new(),
            artist: String::new(),
            is_playing: false,
            pos_secs: 0.0,
            dur_secs: 0.0,
            volume: 0.78,
            bars: [0.0; 5],
            spectrum: [0.0; RADIAL_BARS],
            peaks: [0.0; RADIAL_BARS],
            edge_rgb: [230, 232, 245],
            ring_rgb: [[230, 232, 245]; RADIAL_BARS],
            book_tracks: Vec::new(),
            book_scroll_frac: 0.0,
            book_scroll_pos: 1.0,
            bg_color: [9, 9, 11],
            bg_color_intensity: 1.0,
            bg_dim: 0.52,
            bg_blur: 0.0,
            bg_image_path: None,
            bg_fill_pill_compact: 0.85,
            bg_fill_pill_expanded: 0.90,
            bg_fill_vpill_compact: 0.85,
            bg_fill_vpill_expanded: 0.90,
            dot_ring_color: [14, 14, 18],
            eq_cover_color: false,
            eq_colors: [[230, 232, 245]; RADIAL_BARS],
            is_en: false,
        }
    }
}

pub struct PillState {
    pub hwnd: HWND,
    main_hwnd: HWND,
    d2d: Option<D2DContext>,
    mem_dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    visible: bool,
    slide_t: f32,
    expand_t: f32,
    orient_t: f32,
    expanded: bool,
    hovered_inside: bool,
    tracking_leave: bool,
    vertical: bool,
    dot_mode: bool,
    dot_size: f32,
    compact_w: f32,
    compact_h: f32,
    compact_big_lyrics: bool,
    compact_eq_mode: bool,
    title_intro_secs: f32,
    light_fill: f32,
    light_fill_mode: LightFillMode,
    smooth_subtitles: bool,
    subtitle_dir: u8,
    last_title: String,
    last_compact_active: bool,
    title_intro_elapsed: f32,
    lyric_swap_t: f32,
    prev_subtitle_anim: String,
    cur_subtitle_anim: String,
    subtitle_slide_t: f32,
    prev_hovered: bool,
    prev_title: String,
    prev_artist: String,
    prev_subtitle: String,
    prev_pos_tenths: i32,
    prev_dur_tenths: i32,
    prev_vol_pct: i32,
    prev_playing: bool,
    prev_bg_sig: u64,
    prev_is_en: bool,
    prev_mx: f32,
    prev_my: f32,
    force_repaint: bool,
    last_render: std::time::Instant,
    dot_double_tap_pause: bool,
    seek_step_secs: f32,
    pending_dot_expand: Option<std::time::Instant>,
    pending_rmb_prev: Option<std::time::Instant>,
    dot_tap_flash: f32,
    translucency_enabled: bool,
    translucency_pct: f32,
    dot_pulse_level: f32,
    dot_pulse_style: DotPulseStyle,
    pulse_sharpness: f32,
    pulse_phase: f32,
    book_open: bool,
    book_t: f32,
    book_cover_cache: HashMap<usize, ID2D1Bitmap>,
    pending_book_covers: Vec<(usize, Option<(u32, u32, Vec<u8>)>)>,
    book_card_rects: [Option<RectF>; 5],
    book_draw_order: Vec<usize>,
    book_hover_map: HashMap<usize, f32>,
    last_book_scroll_pos: f32,
    last_seek_post: Option<Instant>,
    last_vol_post: Option<Instant>,
    last_vol_permille: isize,
    holding_seek: i8,
    drag_seek_frac: Option<f32>,
    anchor_x: f32,
    anchor_y: f32,
    win_x: i32,
    win_y: i32,
    dragging: bool,
    drag_moved: bool,
    drag_start_x: i32,
    drag_start_y: i32,
    drag_orig_ax: f32,
    drag_orig_ay: f32,
    active_slider: Option<SliderKind>,
    cover_bmp: Option<ID2D1Bitmap>,
    aura_circle_bmp: Option<ID2D1Bitmap>,
    aura_rect_bmp: Option<ID2D1Bitmap>,
    cover_raw: Option<(u32, u32, Vec<u8>)>,
    pending_cover: Option<(u32, u32, Vec<u8>)>,
    custom_bg_loaded_path: Option<String>,
    custom_bg_raw: Option<(u32, u32, Vec<u8>)>,
    custom_bg_blur_px: u32,
    custom_bg_bmp: Option<ID2D1Bitmap>,
    snap: PillSnapshot,
    cur_pill_rect: RectF,
    seek_rect: RectF,
    vol_rect: RectF,
    seek_vertical: bool,
    hit_zones: Vec<(RectF, PillAction)>,
    over_clickable: bool,
    destroyed_flag: Arc<AtomicBool>,
}

impl Drop for PillState {
    fn drop(&mut self) {
        self.cover_bmp = None;
        self.aura_circle_bmp = None;
        self.aura_rect_bmp = None;
        self.custom_bg_bmp = None;
        self.custom_bg_raw = None;
        self.cover_raw = None;
        self.pending_cover = None;
        self.book_cover_cache.clear();
        self.pending_book_covers.clear();
        self.book_hover_map.clear();
        if let Some(d2d) = &mut self.d2d {
            d2d.drop_target();
        }
        self.d2d = None;
        unsafe {
            if !self.mem_dc.is_null() {
                if !self.old_obj.is_null() {
                    SelectObject(self.mem_dc, self.old_obj);
                    self.old_obj = ptr::null_mut();
                }
                if !self.dib.is_null() {
                    DeleteObject(self.dib as HGDIOBJ);
                    self.dib = ptr::null_mut();
                }
                DeleteDC(self.mem_dc);
                self.mem_dc = ptr::null_mut();
            }
        }
        self.destroyed_flag.store(true, Ordering::Release);
    }
}

pub struct PillWindow {
    state_ptr: *mut PillState,
    destroyed_flag: Arc<AtomicBool>,
}

impl Drop for PillWindow {
    fn drop(&mut self) {
        if !self.state_ptr.is_null() && !self.destroyed_flag.load(Ordering::Acquire) {
            unsafe {
                let hwnd = (*self.state_ptr).hwnd;
                if !hwnd.is_null() {
                    DestroyWindow(hwnd);
                }
            }
        }
        self.state_ptr = ptr::null_mut();
    }
}

unsafe fn virtual_screen_bounds() -> (f32, f32, f32, f32) {
    let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
    if vw > 0 && vh > 0 {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN) as f32;
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN) as f32;
        (vx, vy, vx + vw as f32, vy + vh as f32)
    } else {
        (
            0.0,
            0.0,
            GetSystemMetrics(SM_CXSCREEN) as f32,
            GetSystemMetrics(SM_CYSCREEN) as f32,
        )
    }
}

impl PillWindow {
    pub unsafe fn create(
        main_hwnd: HWND,
        init_x: Option<f32>,
        init_y: Option<f32>,
        init_vertical: bool,
        init_dot_mode: bool,
        init_dot_size: f32,
        init_dot_double_tap_pause: bool,
        init_seek_step_secs: f32,
        init_translucency_enabled: bool,
        init_translucency_pct: f32,
        init_dot_pulse_level: f32,
        init_dot_pulse_style: DotPulseStyle,
        init_pulse_sharpness: f32,
        init_compact_w: f32,
        init_compact_h: f32,
        init_compact_big_lyrics: bool,
        init_compact_eq_mode: bool,
        init_title_intro_secs: f32,
        init_light_fill: f32,
        init_light_fill_mode: LightFillMode,
        init_smooth_subtitles: bool,
        init_subtitle_dir: u8,
    ) -> Option<Self> {
        let dot_sz = init_dot_size.clamp(12.0, 56.0);
        let cw = init_compact_w.clamp(240.0, 500.0);
        let ch = init_compact_h.clamp(42.0, 80.0);
        let instance: HINSTANCE = GetModuleHandleW(ptr::null());
        let cls = wide(PILL_CLASS);
        let title = wide("Derzan Pill");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(pill_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: ptr::null_mut(),
            hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        RegisterClassExW(&wc);

        let mem_dc = CreateCompatibleDC(ptr::null_mut());
        if mem_dc.is_null() {
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = CANVAS_W;
        bmi.bmiHeader.biHeight = -CANVAS_H; // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
        if dib.is_null() {
            DeleteDC(mem_dc);
            return None;
        }
        let old_obj = SelectObject(mem_dc, dib as HGDIOBJ);

        let sx = GetSystemMetrics(SM_CXSCREEN) as f32;
        let vbounds = virtual_screen_bounds();
        let def_ax = sx * 0.5;
        let def_ay = 36.0;
        let (ax, ay) = clamp_anchor(
            init_x.unwrap_or(def_ax),
            init_y.unwrap_or(def_ay),
            init_vertical,
            init_dot_mode,
            dot_sz,
            cw,
            ch,
            false,
            vbounds,
        );
        let init_wx = (ax - CANVAS_W as f32 * 0.5).round() as i32;
        let init_wy = (ay - CANVAS_H as f32 * 0.5).round() as i32;

        let destroyed_flag = Arc::new(AtomicBool::new(false));
        let st = Box::new(PillState {
            hwnd: ptr::null_mut(),
            main_hwnd,
            d2d: D2DContext::new().ok(),
            mem_dc,
            dib,
            old_obj,
            visible: false,
            slide_t: 0.0,
            expand_t: 0.0,
            orient_t: if init_vertical { 1.0 } else { 0.0 },
            expanded: false,
            hovered_inside: false,
            tracking_leave: false,
            vertical: init_vertical,
            dot_mode: init_dot_mode,
            dot_size: dot_sz,
            compact_w: cw,
            compact_h: ch,
            compact_big_lyrics: init_compact_big_lyrics,
            compact_eq_mode: init_compact_eq_mode,
            title_intro_secs: init_title_intro_secs.clamp(1.0, 6.0),
            light_fill: init_light_fill.clamp(0.0, 1.0),
            light_fill_mode: init_light_fill_mode,
            smooth_subtitles: init_smooth_subtitles,
            subtitle_dir: init_subtitle_dir.min(1),
            last_title: String::new(),
            last_compact_active: false,
            title_intro_elapsed: 0.0,
            lyric_swap_t: 0.0,
            prev_subtitle_anim: String::new(),
            cur_subtitle_anim: String::new(),
            subtitle_slide_t: 1.0,
            prev_hovered: false,
            prev_title: String::new(),
            prev_artist: String::new(),
            prev_subtitle: String::new(),
            prev_pos_tenths: -1,
            prev_dur_tenths: -1,
            prev_vol_pct: -1,
            prev_playing: false,
            prev_bg_sig: 0,
            prev_is_en: false,
            prev_mx: -1.0,
            prev_my: -1.0,
            force_repaint: true,
            last_render: std::time::Instant::now(),
            dot_double_tap_pause: init_dot_double_tap_pause,
            seek_step_secs: init_seek_step_secs.clamp(1.0, 60.0),
            pending_dot_expand: None,
            pending_rmb_prev: None,
            dot_tap_flash: 0.0,
            translucency_enabled: init_translucency_enabled,
            translucency_pct: init_translucency_pct.clamp(0.0, 100.0),
            dot_pulse_level: init_dot_pulse_level.clamp(0.0, 1.0),
            dot_pulse_style: init_dot_pulse_style,
            pulse_sharpness: init_pulse_sharpness.clamp(0.0, 1.0),
            pulse_phase: 0.0,
            book_open: false,
            book_t: 0.0,
            book_cover_cache: HashMap::new(),
            pending_book_covers: Vec::new(),
            book_card_rects: [None, None, None, None, None],
            book_draw_order: Vec::new(),
            book_hover_map: HashMap::new(),
            last_book_scroll_pos: 1.0,
            last_seek_post: None,
            last_vol_post: None,
            last_vol_permille: -1,
            holding_seek: 0,
            drag_seek_frac: None,
            anchor_x: ax,
            anchor_y: ay,
            win_x: init_wx,
            win_y: init_wy,
            dragging: false,
            drag_moved: false,
            drag_start_x: 0,
            drag_start_y: 0,
            drag_orig_ax: ax,
            drag_orig_ay: ay,
            active_slider: None,
            cover_bmp: None,
            aura_circle_bmp: None,
            aura_rect_bmp: None,
            cover_raw: None,
            pending_cover: None,
            custom_bg_loaded_path: None,
            custom_bg_raw: None,
            custom_bg_blur_px: 0,
            custom_bg_bmp: None,
            snap: PillSnapshot::default(),
            cur_pill_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            seek_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            vol_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
            seek_vertical: false,
            hit_zones: Vec::with_capacity(16),
            over_clickable: false,
            destroyed_flag: destroyed_flag.clone(),
        });
        let ptr = Box::into_raw(st);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            init_wx,
            init_wy,
            CANVAS_W,
            CANVAS_H,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr as *const _,
        );
        if hwnd.is_null() {
            if !destroyed_flag.load(Ordering::Acquire) {
                drop(Box::from_raw(ptr));
            }
            return None;
        }
        Some(Self {
            state_ptr: ptr,
            destroyed_flag,
        })
    }

    pub unsafe fn is_visible(&self) -> bool {
        (*self.state_ptr).visible
    }

    pub unsafe fn layout_state(&self) -> (f32, f32, bool) {
        let st = &*self.state_ptr;
        (st.anchor_x, st.anchor_y, st.vertical)
    }

    pub unsafe fn set_config(
        &self,
        dot_mode: bool,
        dot_size: f32,
        vertical: bool,
        dot_double_tap_pause: bool,
        seek_step_secs: f32,
        translucency_enabled: bool,
        translucency_pct: f32,
        dot_pulse_level: f32,
        dot_pulse_style: DotPulseStyle,
        pulse_sharpness: f32,
    ) {
        let st = &mut *self.state_ptr;
        st.dot_mode = dot_mode;
        st.dot_size = dot_size.clamp(12.0, 56.0);
        st.vertical = vertical;
        st.dot_double_tap_pause = dot_double_tap_pause;
        st.seek_step_secs = seek_step_secs.clamp(1.0, 60.0);
        st.translucency_enabled = translucency_enabled;
        st.translucency_pct = translucency_pct.clamp(0.0, 100.0);
        st.dot_pulse_level = dot_pulse_level.clamp(0.0, 1.0);
        st.dot_pulse_style = dot_pulse_style;
        st.pulse_sharpness = pulse_sharpness.clamp(0.0, 1.0);
        if !dot_mode || !dot_double_tap_pause {
            st.pending_dot_expand = None;
        }
        st.force_repaint = true;
        if st.visible {
            render_layered_pill(st);
            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
        }
    }

    pub unsafe fn set_compact_settings(
        &self,
        compact_w: f32,
        compact_h: f32,
        big_lyrics: bool,
        eq_mode: bool,
        intro_secs: f32,
        light_fill: f32,
        light_fill_mode: LightFillMode,
        smooth_subtitles: bool,
        subtitle_dir: u8,
        replay_intro: bool,
    ) {
        let st = &mut *self.state_ptr;
        let old_big = st.compact_big_lyrics;
        let old_eq = st.compact_eq_mode;
        st.compact_w = compact_w.clamp(240.0, 500.0);
        st.compact_h = compact_h.clamp(42.0, 80.0);
        st.compact_big_lyrics = big_lyrics;
        st.compact_eq_mode = eq_mode;
        st.title_intro_secs = intro_secs.clamp(1.0, 6.0);
        st.light_fill = light_fill.clamp(0.0, 1.0);
        st.light_fill_mode = light_fill_mode;
        st.smooth_subtitles = smooth_subtitles;
        st.subtitle_dir = subtitle_dir.min(1);
        if (!old_big && big_lyrics) || (!old_eq && eq_mode) || replay_intro {
            st.title_intro_elapsed = 0.0;
            st.lyric_swap_t = 0.0;
        }
        st.force_repaint = true;
        if st.visible {
            render_layered_pill(st);
            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
        }
    }

    pub unsafe fn set_book_cover_by_idx(&self, track_idx: usize, bgra: Option<(u32, u32, Vec<u8>)>) {
        let st = &mut *self.state_ptr;
        st.pending_book_covers.retain(|(id, _)| *id != track_idx);
        st.pending_book_covers.push((track_idx, bgra));
        if st.visible {
            render_layered_pill(st);
        }
    }

    pub unsafe fn show(&self) {
        let st = &mut *self.state_ptr;
        if !st.visible {
            st.visible = true;
            st.slide_t = 0.0;
            st.expand_t = 0.0;
            st.expanded = false;
            st.title_intro_elapsed = 0.0;
            st.lyric_swap_t = 0.0;
            st.force_repaint = true;
            render_layered_pill(st);
            ShowWindow(st.hwnd, SW_SHOWNOACTIVATE);
        }
    }

    pub unsafe fn show_immediate(&self) {
        let st = &mut *self.state_ptr;
        st.visible = true;
        st.slide_t = 1.0;
        st.expand_t = 0.0;
        st.orient_t = if st.vertical { 1.0 } else { 0.0 };
        st.expanded = false;
        st.hovered_inside = false;
        st.tracking_leave = false;
        st.title_intro_elapsed = 0.0;
        st.lyric_swap_t = 0.0;
        st.force_repaint = true;
        render_layered_pill(st);
        ShowWindow(st.hwnd, SW_SHOWNOACTIVATE);
    }

    pub unsafe fn collapsed_screen_rect(&self) -> (RectF, f32) {
        let st = &*self.state_ptr;
        let init_o = if st.vertical { 1.0 } else { 0.0 };
        let (pw, ph, rad) = pill_dimensions(0.0, init_o, st.dot_mode, st.dot_size, st.compact_w, st.compact_h);
        let (vx, vy, vr, vb) = virtual_screen_bounds();
        let margin = 8.0;
        let left = (st.anchor_x - pw * 0.5).clamp(vx + margin, (vr - pw - margin).max(vx + margin));
        let top = (st.anchor_y - ph * 0.5).clamp(vy + margin, (vb - ph - margin).max(vy + margin));
        (RectF::new(left, top, left + pw, top + ph), rad)
    }

    pub unsafe fn current_screen_rect(&self) -> (RectF, f32) {
        let st = &*self.state_ptr;
        let r = st.cur_pill_rect;
        if r.width() > 8.0 && r.height() > 8.0 {
            let (_, _, rad) = pill_dimensions(st.expand_t, st.orient_t, st.dot_mode, st.dot_size, st.compact_w, st.compact_h);
            (
                RectF::new(
                    st.win_x as f32 + r.left,
                    st.win_y as f32 + r.top,
                    st.win_x as f32 + r.right,
                    st.win_y as f32 + r.bottom,
                ),
                rad,
            )
        } else {
            self.collapsed_screen_rect()
        }
    }

    pub unsafe fn hide(&self) {
        let (hwnd, main_hwnd, was_hold, was_seek, was_book) = {
            let st = &mut *self.state_ptr;
            if !st.visible {
                return;
            }
            let was_hold = st.holding_seek != 0;
            let was_seek = st.active_slider == Some(SliderKind::Seek) || st.drag_seek_frac.is_some();
            let was_book = st.book_open;
            st.visible = false;
            st.expanded = false;
            st.hovered_inside = false;
            st.tracking_leave = false;
            st.dragging = false;
            st.active_slider = None;
            st.holding_seek = 0;
            st.drag_seek_frac = None;
            st.pending_dot_expand = None;
            st.pending_rmb_prev = None;
            st.dot_tap_flash = 0.0;
            st.book_open = false;
            st.book_t = 0.0;
            st.book_cover_cache.clear();
            st.pending_book_covers.clear();
            st.book_card_rects = [None, None, None, None, None];
            st.book_draw_order.clear();
            st.book_hover_map.clear();
            st.last_book_scroll_pos = 1.0;
            if let Some(d2d) = &st.d2d {
                d2d.clear_bitmap_brush_cache();
            }
            (st.hwnd, st.main_hwnd, was_hold, was_seek, was_book)
        };
        if was_hold {
            PostMessageW(main_hwnd, WM_APP_PILL_CMD, PILL_CMD_SEEK_HOLD_END, 0);
        }
        if was_seek {
            PostMessageW(main_hwnd, WM_APP_PILL_CMD, PILL_CMD_SCRUB_STATE, 0);
        }
        if was_book {
            PostMessageW(main_hwnd, WM_APP_PILL_CMD, PILL_CMD_BOOK_TOGGLE, 0);
        }
        ShowWindow(hwnd, SW_HIDE);
    }

    pub unsafe fn set_cover_bgra(&self, w: u32, h: u32, bgra: Option<&[u8]>) {
        let st = &mut *self.state_ptr;
        st.cover_bmp = None;
        st.aura_circle_bmp = None;
        st.aura_rect_bmp = None;
        if let Some(d2d) = &st.d2d {
            d2d.clear_bitmap_brush_cache();
        }
        let raw = bgra.map(|bytes| (w, h, bytes.to_vec()));
        st.cover_raw = raw.clone();
        st.pending_cover = raw;
        st.force_repaint = true;
        if st.visible {
            render_layered_pill(st);
        }
    }

    pub unsafe fn sync(&self, snap: PillSnapshot, dt: f32) -> bool {
        let st = &mut *self.state_ptr;
        st.snap = snap;
        if let Some(frac) = st.drag_seek_frac {
            st.snap.pos_secs = frac * st.snap.dur_secs;
        }
        if !st.visible {
            return false;
        }

        let mut pt = POINT { x: -1, y: -1 };
        let mut inside = false;
        let mut cur_mx = -1.0_f32;
        let mut cur_my = -1.0_f32;
        if GetCursorPos(&mut pt) != 0 && ScreenToClient(st.hwnd, &mut pt) != 0 {
            cur_mx = pt.x as f32;
            cur_my = pt.y as f32;
            let pad = 6.0;
            let r = st.cur_pill_rect;
            inside = cur_mx >= r.left - pad
                && cur_mx <= r.right + pad
                && cur_my >= r.top - pad
                && cur_my <= r.bottom + pad;
            if !inside && st.book_t > 0.05 {
                inside = st.hit_zones.iter().any(|(zr, _)| zr.contains(cur_mx, cur_my));
            }
        }
        st.hovered_inside = inside || st.dragging;

        let mut fast_moving = false;
        let mut passive_moving = false;
        let compact_active = !st.dot_mode && !st.vertical && !st.expanded;
        if st.snap.title != st.last_title || (compact_active && !st.last_compact_active) {
            st.title_intro_elapsed = 0.0;
            st.lyric_swap_t = 0.0;
            st.last_title = st.snap.title.clone();
            fast_moving = true;
        }
        st.last_compact_active = compact_active;
        if compact_active && (st.compact_big_lyrics || st.compact_eq_mode) {
            st.title_intro_elapsed = (st.title_intro_elapsed + dt).min(60.0);
            let intro_dur = st.title_intro_secs.clamp(1.0, 6.0);
            let want_swap = if st.compact_eq_mode {
                st.title_intro_elapsed >= intro_dur
            } else {
                !st.snap.subtitle.is_empty() && st.title_intro_elapsed >= intro_dur
            };
            let target = if want_swap { 1.0 } else { 0.0 };
            if (target - st.lyric_swap_t).abs() > 0.002 {
                st.lyric_swap_t += (target - st.lyric_swap_t) * (1.0 - (-5.5 * dt).exp());
                fast_moving = true;
            } else {
                st.lyric_swap_t = target;
            }
            if !want_swap && (st.compact_eq_mode || !st.snap.subtitle.is_empty()) && st.title_intro_elapsed < intro_dur {
                passive_moving = true;
            }
        } else if st.lyric_swap_t > 0.002 {
            st.lyric_swap_t = (st.lyric_swap_t - dt * 6.0).max(0.0);
            fast_moving = true;
        } else {
            st.lyric_swap_t = 0.0;
        }

        if st.snap.subtitle != st.cur_subtitle_anim {
            st.prev_subtitle_anim = std::mem::replace(&mut st.cur_subtitle_anim, st.snap.subtitle.clone());
            st.subtitle_slide_t = if st.smooth_subtitles && compact_active {
                0.0
            } else {
                1.0
            };
            fast_moving = true;
        }
        if st.subtitle_slide_t < 0.999 {
            if st.smooth_subtitles {
                st.subtitle_slide_t = (st.subtitle_slide_t + dt * 4.8).min(1.0);
                fast_moving = true;
            } else {
                st.subtitle_slide_t = 1.0;
            }
        }

        if st.snap.is_playing {
            st.pulse_phase = (st.pulse_phase + dt * 2.4) % std::f32::consts::TAU;
            if st.dot_pulse_level > 0.01 {
                passive_moving = true;
            }
        }
        let spec_active = st.snap.spectrum.iter().any(|&v| v > 0.005)
            || st.snap.peaks.iter().any(|&p| p > 0.005);
        if spec_active {
            passive_moving = true;
        }
        if !st.expanded && st.book_open {
            st.book_open = false;
            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_BOOK_TOGGLE, 0);
        }
        let book_target = if st.book_open && st.expanded { 1.0 } else { 0.0 };
        let b_alpha = 1.0 - (-10.0 * dt).exp();
        if (book_target - st.book_t).abs() > 0.002 {
            st.book_t += (book_target - st.book_t) * b_alpha;
            fast_moving = true;
        } else {
            st.book_t = book_target;
        }
        let mut hov_idx: Option<usize> = None;
        if st.book_t > 0.15 {
            if !st.book_draw_order.is_empty() {
                for &k in st.book_draw_order.iter().rev() {
                    if let Some(Some(r)) = st.book_card_rects.get(k) {
                        if r.contains(cur_mx, cur_my) {
                            hov_idx = st.snap.book_tracks.get(k).map(|(idx, _)| *idx);
                            break;
                        }
                    }
                }
            } else {
                for k in 0..5 {
                    if let Some(r) = st.book_card_rects[k] {
                        if r.contains(cur_mx, cur_my) {
                            hov_idx = st.snap.book_tracks.get(k).map(|(idx, _)| *idx);
                            break;
                        }
                    }
                }
            }
        }
        let bh_alpha = 1.0 - (-14.0 * dt).exp();
        for (idx, _) in &st.snap.book_tracks {
            st.book_hover_map.entry(*idx).or_insert(0.0);
        }
        let mut drop_keys = Vec::new();
        for (&idx, val) in st.book_hover_map.iter_mut() {
            let tgt = if hov_idx == Some(idx) { 1.0 } else { 0.0 };
            if (tgt - *val).abs() > 0.004 {
                *val += (tgt - *val) * bh_alpha;
                fast_moving = true;
            } else {
                *val = tgt;
                if tgt == 0.0 && !st.snap.book_tracks.iter().any(|(i, _)| *i == idx) {
                    drop_keys.push(idx);
                }
            }
        }
        for k in drop_keys {
            st.book_hover_map.remove(&k);
        }
        if (st.snap.book_scroll_pos - st.last_book_scroll_pos).abs() > 0.0005 {
            st.last_book_scroll_pos = st.snap.book_scroll_pos;
            fast_moving = true;
        }
        if st.snap.book_scroll_frac > 0.001 && st.snap.book_scroll_frac < 0.999 {
            fast_moving = true;
        }
        if let Some(t0) = st.pending_dot_expand {
            fast_moving = true;
            if t0.elapsed().as_millis() >= 230 {
                st.pending_dot_expand = None;
                st.expanded = true;
            }
        }
        if let Some(t0) = st.pending_rmb_prev {
            fast_moving = true;
            if t0.elapsed().as_millis() >= 250 {
                st.pending_rmb_prev = None;
                unsafe {
                    PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_PREV, 0);
                    PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
                }
            }
        }
        if st.dot_tap_flash > 0.005 {
            st.dot_tap_flash = (st.dot_tap_flash - dt * 3.2).max(0.0);
            fast_moving = true;
        } else {
            st.dot_tap_flash = 0.0;
        }
        if st.slide_t < 0.999 {
            st.slide_t = (st.slide_t + dt * 4.5).min(1.0);
            fast_moving = true;
        }
        let exp_target = if st.expanded { 1.0 } else { 0.0 };
        let alpha = 1.0 - (-16.0 * dt).exp();
        if (exp_target - st.expand_t).abs() > 0.002 {
            st.expand_t += (exp_target - st.expand_t) * alpha;
            fast_moving = true;
        } else {
            st.expand_t = exp_target;
        }

        let orient_target = if st.vertical { 1.0 } else { 0.0 };
        let orient_diff = orient_target - st.orient_t;
        if orient_diff.abs() > 0.001 {
            let step = (dt * 3.8).min(orient_diff.abs());
            st.orient_t += orient_diff.signum() * step;
            fast_moving = true;
        } else {
            st.orient_t = orient_target;
        }

        if !st.dragging {
            let vbounds = virtual_screen_bounds();
            let (target_ax, target_ay) = clamp_anchor(
                st.anchor_x,
                st.anchor_y,
                st.vertical,
                st.dot_mode,
                st.dot_size,
                st.compact_w,
                st.compact_h,
                false,
                vbounds,
            );
            let dx = target_ax - st.anchor_x;
            let dy = target_ay - st.anchor_y;
            if dx.abs() > 0.5 || dy.abs() > 0.5 {
                let anchor_alpha = 1.0 - (-12.0 * dt).exp();
                st.anchor_x += dx * anchor_alpha;
                st.anchor_y += dy * anchor_alpha;
                fast_moving = true;
            } else {
                st.anchor_x = target_ax;
                st.anchor_y = target_ay;
            }
        }

        let pos_tenths = (st.snap.pos_secs * 10.0).round() as i32;
        let dur_tenths = (st.snap.dur_secs * 10.0).round() as i32;
        let vol_pct = (st.snap.volume * 100.0).round() as i32;
        let bg_sig = {
            let mut h: u64 = ((st.snap.bg_color[0] as u64) << 16)
                | ((st.snap.bg_color[1] as u64) << 8)
                | (st.snap.bg_color[2] as u64);
            h = h.wrapping_mul(31).wrapping_add((st.snap.bg_color_intensity * 200.0).round() as u64);
            h = h.wrapping_mul(31).wrapping_add((st.snap.bg_dim * 200.0).round() as u64);
            h = h.wrapping_mul(31).wrapping_add((st.snap.bg_blur * 200.0).round() as u64);
            h = h.wrapping_mul(31).wrapping_add((st.snap.bg_fill_pill_compact * 200.0).round() as u64);
            h = h.wrapping_mul(31).wrapping_add((st.snap.bg_fill_pill_expanded * 200.0).round() as u64);
            h = h.wrapping_mul(31).wrapping_add((st.snap.bg_fill_vpill_compact * 200.0).round() as u64);
            h = h.wrapping_mul(31).wrapping_add((st.snap.bg_fill_vpill_expanded * 200.0).round() as u64);
            h = h.wrapping_mul(31).wrapping_add(st.snap.eq_cover_color as u64);
            h = h.wrapping_mul(31).wrapping_add(((st.snap.dot_ring_color[0] as u64) << 16) | ((st.snap.dot_ring_color[1] as u64) << 8) | (st.snap.dot_ring_color[2] as u64));
            h = h.wrapping_mul(31).wrapping_add(((st.snap.edge_rgb[0] as u64) << 16) | ((st.snap.edge_rgb[1] as u64) << 8) | (st.snap.edge_rgb[2] as u64));
            h = h.wrapping_mul(31).wrapping_add(st.snap.book_tracks.len() as u64);
            for (bi, _) in &st.snap.book_tracks {
                h = h.wrapping_mul(31).wrapping_add(*bi as u64);
            }
            for b in st.snap.bg_image_path.as_deref().unwrap_or("").as_bytes() {
                h = h.wrapping_mul(131).wrapping_add(*b as u64);
            }
            h
        };
        let mouse_moved_inside = (st.hovered_inside || st.expanded)
            && ((cur_mx - st.prev_mx).abs() > 1.0 || (cur_my - st.prev_my).abs() > 1.0);
        let urgent_change = st.force_repaint
            || fast_moving
            || bg_sig != st.prev_bg_sig
            || st.dragging
            || st.active_slider.is_some()
            || st.pending_cover.is_some()
            || !st.pending_book_covers.is_empty()
            || st.hovered_inside != st.prev_hovered
            || st.snap.title != st.prev_title
            || st.snap.artist != st.prev_artist
            || st.snap.subtitle != st.prev_subtitle
            || dur_tenths != st.prev_dur_tenths
            || vol_pct != st.prev_vol_pct
            || st.snap.is_playing != st.prev_playing
            || st.snap.is_en != st.prev_is_en;
        let need_repaint = urgent_change
            || passive_moving
            || st.snap.is_playing
            || pos_tenths != st.prev_pos_tenths
            || mouse_moved_inside;

        if need_repaint {
            let min_interval_ms = if spec_active || st.snap.is_playing || mouse_moved_inside {
                14
            } else {
                32
            };
            let throttle_passive = !urgent_change
                && st.last_render.elapsed().as_millis() < min_interval_ms;
            if !throttle_passive {
                st.force_repaint = false;
                st.prev_hovered = st.hovered_inside;
                st.prev_title = st.snap.title.clone();
                st.prev_artist = st.snap.artist.clone();
                st.prev_subtitle = st.snap.subtitle.clone();
                st.prev_pos_tenths = pos_tenths;
                st.prev_dur_tenths = dur_tenths;
                st.prev_vol_pct = vol_pct;
                st.prev_playing = st.snap.is_playing;
                st.prev_bg_sig = bg_sig;
                st.prev_is_en = st.snap.is_en;
                st.prev_mx = cur_mx;
                st.prev_my = cur_my;
                render_layered_pill(st);
                st.last_render = std::time::Instant::now();
            }
        }
        fast_moving
    }

    pub unsafe fn destroy(mut self) {
        if !self.state_ptr.is_null() && !self.destroyed_flag.load(Ordering::Acquire) {
            let hwnd = (*self.state_ptr).hwnd;
            if !hwnd.is_null() {
                DestroyWindow(hwnd);
            }
        }
        self.state_ptr = ptr::null_mut();
    }
}

fn clamp_anchor(
    ax: f32,
    ay: f32,
    vertical: bool,
    dot_mode: bool,
    dot_size: f32,
    compact_w: f32,
    compact_h: f32,
    expanded: bool,
    vbounds: (f32, f32, f32, f32),
) -> (f32, f32) {
    let (cw, ch) = if expanded {
        if vertical {
            (V_EXPANDED_W, V_EXPANDED_H)
        } else {
            (H_EXPANDED_W, H_EXPANDED_H)
        }
    } else if dot_mode {
        let d = dot_size.clamp(12.0, 56.0);
        (d, d)
    } else if vertical {
        (V_COMPACT_W, V_COMPACT_H)
    } else {
        (compact_w.clamp(240.0, 500.0), compact_h.clamp(42.0, 80.0))
    };
    let (vx, vy, vr, vb) = vbounds;
    let margin = 8.0;
    let min_x = vx + cw * 0.5 + margin;
    let max_x = (vr - cw * 0.5 - margin).max(min_x);
    let min_y = vy + ch * 0.5 + margin;
    let max_y = (vb - ch * 0.5 - margin).max(min_y);
    (ax.clamp(min_x, max_x), ay.clamp(min_y, max_y))
}

unsafe fn toggle_orientation(st: &mut PillState) {
    st.vertical = !st.vertical;
    render_layered_pill(st);
    PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
    PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_LAYOUT_CHANGED, 0);
}

unsafe fn apply_slider(st: &mut PillState, kind: SliderKind, mx: f32, my: f32) {
    match kind {
        SliderKind::Seek => {
            let frac = if st.seek_vertical {
                let h = st.seek_rect.height().max(1.0);
                ((st.seek_rect.bottom - my) / h).clamp(0.0, 1.0)
            } else {
                let w = st.seek_rect.width().max(1.0);
                ((mx - st.seek_rect.left) / w).clamp(0.0, 1.0)
            };
            st.drag_seek_frac = Some(frac);
            st.snap.pos_secs = frac * st.snap.dur_secs;
            render_layered_pill(st);
            let due = st
                .last_seek_post
                .map(|t| t.elapsed().as_millis() >= 25)
                .unwrap_or(true);
            if due {
                st.last_seek_post = Some(Instant::now());
                let permille = (frac * 1000.0).round() as isize;
                PostMessageW(
                    st.main_hwnd,
                    WM_APP_PILL_CMD,
                    PILL_CMD_SEEK_PERMILLE,
                    permille,
                );
            }
        }
        SliderKind::Volume => {
            let w = st.vol_rect.width().max(1.0);
            let frac = ((mx - st.vol_rect.left) / w).clamp(0.0, 1.0);
            st.snap.volume = frac;
            render_layered_pill(st);
            let permille = (frac * 1000.0).round() as isize;
            let due = st
                .last_vol_post
                .map(|t| t.elapsed().as_millis() >= 25)
                .unwrap_or(true);
            if permille != st.last_vol_permille && due {
                st.last_vol_permille = permille;
                st.last_vol_post = Some(Instant::now());
                PostMessageW(
                    st.main_hwnd,
                    WM_APP_PILL_CMD,
                    PILL_CMD_VOLUME_PERMILLE,
                    permille,
                );
            }
        }
    }
}

unsafe extern "system" fn pill_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        let st_ptr = cs.lpCreateParams as *mut PillState;
        (*st_ptr).hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        return 1;
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PillState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    if msg == WM_DESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        let boxed = Box::from_raw(ptr);
        drop(boxed);
        return 0;
    }

    if msg == WM_LBUTTONUP {
        // Сначала сбрасываем состояние и читаем данные до ReleaseCapture(), чтобы избежать
        // реентерабельного &mut aliasing при синхронном WM_CAPTURECHANGED.
        enum UpAction {
            None,
            EndHold(HWND),
            EndSeek(HWND, Option<f32>),
            EndVol(HWND, isize),
            DragMoved(HWND),
            DotPendingExpand(HWND),
            ToggleExpand,
        }
        let mut need_release = false;
        let act = {
            let st = &mut *ptr;
            if st.holding_seek != 0 {
                st.holding_seek = 0;
                need_release = true;
                UpAction::EndHold(st.main_hwnd)
            } else if let Some(sk) = st.active_slider.take() {
                need_release = true;
                match sk {
                    SliderKind::Seek => UpAction::EndSeek(st.main_hwnd, st.drag_seek_frac.take()),
                    SliderKind::Volume => {
                        let permille = (st.snap.volume.clamp(0.0, 1.0) * 1000.0).round() as isize;
                        st.last_vol_permille = permille;
                        UpAction::EndVol(st.main_hwnd, permille)
                    }
                }
            } else if st.dragging {
                st.dragging = false;
                need_release = true;
                if st.drag_moved {
                    UpAction::DragMoved(st.main_hwnd)
                } else if st.dot_mode && !st.expanded && st.dot_double_tap_pause {
                    st.pending_dot_expand = Some(std::time::Instant::now());
                    UpAction::DotPendingExpand(st.main_hwnd)
                } else {
                    st.expanded = !st.expanded;
                    UpAction::ToggleExpand
                }
            } else {
                UpAction::None
            }
        };
        if need_release {
            ReleaseCapture();
        }
        match act {
            UpAction::None => {}
            UpAction::EndHold(mh) => {
                PostMessageW(mh, WM_APP_PILL_CMD, PILL_CMD_SEEK_HOLD_END, 0);
            }
            UpAction::EndSeek(mh, frac_opt) => {
                if let Some(frac) = frac_opt {
                    let permille = (frac * 1000.0).round() as isize;
                    PostMessageW(mh, WM_APP_PILL_CMD, PILL_CMD_SEEK_PERMILLE, permille);
                }
                PostMessageW(mh, WM_APP_PILL_CMD, PILL_CMD_SCRUB_STATE, 0);
            }
            UpAction::EndVol(mh, permille) => {
                PostMessageW(mh, WM_APP_PILL_CMD, PILL_CMD_VOLUME_PERMILLE, permille);
            }
            UpAction::DragMoved(mh) => {
                PostMessageW(mh, WM_APP_PILL_CMD, PILL_CMD_LAYOUT_CHANGED, 0);
            }
            UpAction::DotPendingExpand(mh) => {
                PostMessageW(mh, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
            }
            UpAction::ToggleExpand => {
                let p2 = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PillState;
                if !p2.is_null() {
                    let st2 = &mut *p2;
                    render_layered_pill(st2);
                    PostMessageW(st2.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
                }
            }
        }
        return 0;
    }

    let st = &mut *ptr;

    match msg {
        WM_ERASEBKGND => 1,
        WM_SETCURSOR => {
            let ht = (lparam & 0xFFFF) as u32;
            if ht == 1 {
                let cursor_id = if st.dragging {
                    IDC_SIZEALL
                } else if st.over_clickable {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                SetCursor(LoadCursorW(ptr::null_mut(), cursor_id));
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let mx = (lparam & 0xFFFF) as i16 as f32;
            let my = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            if let Some(sk) = st.active_slider {
                apply_slider(st, sk, mx, my);
                return 0;
            }
            if st.dragging {
                let mut cur_pt = POINT { x: 0, y: 0 };
                if GetCursorPos(&mut cur_pt) != 0 {
                    let dx = (cur_pt.x - st.drag_start_x) as f32;
                    let dy = (cur_pt.y - st.drag_start_y) as f32;
                    if !st.drag_moved && (dx.abs() > 3.0 || dy.abs() > 3.0) {
                        st.drag_moved = true;
                    }
                    if st.drag_moved {
                        let vbounds = virtual_screen_bounds();
                        let (ax, ay) = clamp_anchor(
                            st.drag_orig_ax + dx,
                            st.drag_orig_ay + dy,
                            st.vertical,
                            st.dot_mode,
                            st.dot_size,
                            st.compact_w,
                            st.compact_h,
                            st.expanded,
                            vbounds,
                        );
                        st.anchor_x = ax;
                        st.anchor_y = ay;
                        render_layered_pill(st);
                    }
                }
                return 0;
            }

            if !st.tracking_leave {
                let mut tme = TrackMouseEventStruct {
                    cb_size: std::mem::size_of::<TrackMouseEventStruct>() as u32,
                    dw_flags: TME_LEAVE_FLAG,
                    hwnd_track: hwnd,
                    dw_hover_time: 0,
                };
                TrackMouseEvent(&mut tme);
                st.tracking_leave = true;
            }
            let new_over = st.hit_zones.iter().any(|(r, _)| r.contains(mx, my));
            let over_changed = new_over != st.over_clickable;
            st.over_clickable = new_over;
            if !st.hovered_inside {
                st.hovered_inside = true;
                PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
            } else if over_changed || (st.expanded && st.last_render.elapsed().as_millis() >= 24) {
                render_layered_pill(st);
                st.last_render = std::time::Instant::now();
                if st.book_t > 0.15 {
                    PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
                }
            }
            0
        }
        WM_MOUSELEAVE_MSG => {
            st.tracking_leave = false;
            st.over_clickable = false;
            if !st.dragging && st.hovered_inside {
                st.hovered_inside = false;
                render_layered_pill(st);
                PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let mx = (lparam & 0xFFFF) as i16 as f32;
            let my = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let pad = if st.dot_mode && !st.expanded { 4.0 } else { 0.0 };
            let hit_body = RectF::new(
                st.cur_pill_rect.left - pad,
                st.cur_pill_rect.top - pad,
                st.cur_pill_rect.right + pad,
                st.cur_pill_rect.bottom + pad,
            );
            if st.dot_mode
                && st.dot_double_tap_pause
                && (!st.expanded || st.expand_t < 0.85)
                && hit_body.contains(mx, my)
            {
                st.pending_dot_expand = None;
                st.expanded = false;
                st.dot_tap_flash = 1.0;
                PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_PLAY_PAUSE, 0);
                render_layered_pill(st);
                PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
                return 0;
            }
            let on_btn = st.hit_zones.iter().any(|(r, _)| r.contains(mx, my));
            if !on_btn && st.cur_pill_rect.contains(mx, my) {
                PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_RESTORE, 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let mx = (lparam & 0xFFFF) as i16 as f32;
            let my = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let mut handled = false;
            for (rect, act) in st.hit_zones.iter().rev() {
                if rect.contains(mx, my) {
                    handled = true;
                    match act {
                        PillAction::Restore => {
                            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_RESTORE, 0);
                        }
                        PillAction::Hide => {
                            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_HIDE, 0);
                        }
                        PillAction::Rotate => {
                            toggle_orientation(st);
                        }
                        PillAction::ToggleBook => {
                            st.book_open = !st.book_open;
                            PostMessageW(
                                st.main_hwnd,
                                WM_APP_PILL_CMD,
                                PILL_CMD_BOOK_TOGGLE,
                                if st.book_open { 1 } else { 0 },
                            );
                            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
                        }
                        PillAction::BookPlay(t_idx) => {
                            PostMessageW(
                                st.main_hwnd,
                                WM_APP_PILL_CMD,
                                PILL_CMD_PLAY_TRACK_IDX,
                                *t_idx as isize,
                            );
                        }
                        PillAction::BookScroll(dir) => {
                            PostMessageW(
                                st.main_hwnd,
                                WM_APP_PILL_CMD,
                                PILL_CMD_BOOK_SCROLL,
                                *dir as isize,
                            );
                        }
                        PillAction::SeekBack => {
                            st.holding_seek = -1;
                            SetCapture(hwnd);
                            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_SEEK_HOLD_START, -1);
                        }
                        PillAction::Prev => {
                            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_PREV, 0);
                        }
                        PillAction::PlayPause => {
                            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_PLAY_PAUSE, 0);
                        }
                        PillAction::Next => {
                            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_NEXT, 0);
                        }
                        PillAction::SeekFwd => {
                            st.holding_seek = 1;
                            SetCapture(hwnd);
                            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_SEEK_HOLD_START, 1);
                        }
                        PillAction::Seek => {
                            st.active_slider = Some(SliderKind::Seek);
                            st.last_seek_post = None;
                            PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_SCRUB_STATE, 1);
                            SetCapture(hwnd);
                            apply_slider(st, SliderKind::Seek, mx, my);
                        }
                        PillAction::Volume => {
                            st.active_slider = Some(SliderKind::Volume);
                            st.last_vol_post = None;
                            st.last_vol_permille = -1;
                            SetCapture(hwnd);
                            apply_slider(st, SliderKind::Volume, mx, my);
                        }
                    }
                    break;
                }
            }
            let pad = if st.dot_mode && !st.expanded { 4.0 } else { 0.0 };
            let hit_body = RectF::new(
                st.cur_pill_rect.left - pad,
                st.cur_pill_rect.top - pad,
                st.cur_pill_rect.right + pad,
                st.cur_pill_rect.bottom + pad,
            );
            if !handled && hit_body.contains(mx, my) {
                if st.dot_mode
                    && !st.expanded
                    && st.dot_double_tap_pause
                    && st.pending_dot_expand.take().is_some()
                {
                    st.dot_tap_flash = 1.0;
                    PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_PLAY_PAUSE, 0);
                    render_layered_pill(st);
                    PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
                    return 0;
                }
                let mut cur_pt = POINT { x: 0, y: 0 };
                if GetCursorPos(&mut cur_pt) != 0 {
                    st.dragging = true;
                    st.drag_moved = false;
                    st.drag_start_x = cur_pt.x;
                    st.drag_start_y = cur_pt.y;
                    st.drag_orig_ax = st.anchor_x;
                    st.drag_orig_ay = st.anchor_y;
                    SetCapture(hwnd);
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            if st.holding_seek != 0 {
                st.holding_seek = 0;
                PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_SEEK_HOLD_END, 0);
            }
            let was_seek = st.active_slider == Some(SliderKind::Seek);
            if let Some(frac) = st.drag_seek_frac.take() {
                if was_seek {
                    let permille = (frac * 1000.0).round() as isize;
                    PostMessageW(
                        st.main_hwnd,
                        WM_APP_PILL_CMD,
                        PILL_CMD_SEEK_PERMILLE,
                        permille,
                    );
                }
                PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_SCRUB_STATE, 0);
            } else if was_seek {
                PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_SCRUB_STATE, 0);
            }
            st.dragging = false;
            st.active_slider = None;
            0
        }
        WM_RBUTTONUP => {
            let mx = (lparam & 0xFFFF) as i16 as f32;
            let my = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let pad = if st.dot_mode && !st.expanded { 6.0 } else { 0.0 };
            let hit_body = RectF::new(
                st.cur_pill_rect.left - pad,
                st.cur_pill_rect.top - pad,
                st.cur_pill_rect.right + pad,
                st.cur_pill_rect.bottom + pad,
            );
            if hit_body.contains(mx, my) {
                if st.pending_rmb_prev.take().is_some() {
                    PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_NEXT, 0);
                } else {
                    st.pending_rmb_prev = Some(std::time::Instant::now());
                }
                PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
            }
            0
        }
        WM_MBUTTONUP => {
            let mx = (lparam & 0xFFFF) as i16 as f32;
            let my = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            let pad = if st.dot_mode && !st.expanded { 6.0 } else { 0.0 };
            let hit_body = RectF::new(
                st.cur_pill_rect.left - pad,
                st.cur_pill_rect.top - pad,
                st.cur_pill_rect.right + pad,
                st.cur_pill_rect.bottom + pad,
            );
            if hit_body.contains(mx, my) {
                toggle_orientation(st);
            }
            0
        }
        WM_MOUSEWHEEL => {
            if st.book_open && st.expanded {
                let delta = ((wparam >> 16) as i16) as f32 / 120.0;
                if delta != 0.0 {
                    let d_dir: i8 = if delta > 0.0 { -1 } else { 1 };
                    PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_BOOK_SCROLL, d_dir as isize);
                    PostMessageW(st.main_hwnd, WM_APP_PILL_CMD, PILL_CMD_WAKE, 0);
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn render_pill_card(d2d: &D2DContext, input: &PillRenderInput<'_>) -> PillRenderOutput {
    let mut out = PillRenderOutput {
        body: RectF::new(0.0, 0.0, 0.0, 0.0),
        rad: 0.0,
        seek_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        vol_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        seek_vertical: false,
        hit_zones: Vec::with_capacity(16),
        book_card_rects: [None, None, None, None, None],
    };

    let e_slide = 1.0 - (1.0 - input.slide_t.clamp(0.0, 1.0)).powi(3);
    let e = input.expand_t.clamp(0.0, 1.0);
    let e_smooth = e * e * (3.0 - 2.0 * e);
    let o = input.orient_t.clamp(0.0, 1.0);
    let o_smooth = o * o * (3.0 - 2.0 * o);
    let dot_sz = input.dot_size.clamp(12.0, 56.0);
    let cw = input.compact_w.clamp(240.0, 500.0);
    let ch = input.compact_h.clamp(42.0, 80.0);

    let (pw, ph, rad) = pill_dimensions(e, o, input.dot_mode, dot_sz, cw, ch);
    let slide_dy = if input.slide_t < 0.999 {
        -10.0 * (1.0 - e_slide)
    } else {
        0.0
    };
    let left = input.center_x - pw * 0.5;
    let top = input.center_y - ph * 0.5 + slide_dy;
    let body = RectF::new(left, top, left + pw, top + ph);
    out.body = body;
    out.rad = rad;

    let op_m = input.opacity_mul.clamp(0.05, 1.0);
    let lvl = input.dot_pulse_level.clamp(0.0, 1.0);
    let sharp = input.pulse_sharpness.clamp(0.0, 1.0);
    let bass_avg = (input.snap.bars[0] * 0.45
        + input.snap.bars[1] * 0.30
        + input.snap.bars[2] * 0.15
        + input.snap.bars[3] * 0.10)
        .clamp(0.0, 1.0);
    let bass_peak = input.snap.bars[0]
        .max(input.snap.bars[1] * 0.95)
        .max(input.snap.bars[2] * 0.70)
        .clamp(0.0, 1.0);
    let bass_mix = bass_avg + (bass_peak - bass_avg) * sharp;
    let bass = bass_mix.powf(1.0 + 0.85 * sharp);
    let drive = if input.snap.is_playing {
        let base_idle = 0.36 * (1.0 - 0.85 * sharp);
        let hit_gain = 1.18 + 1.15 * sharp;
        (base_idle + bass * hit_gain).clamp(0.0, 2.25)
    } else if input.is_preview {
        let wave = (0.5 + 0.5 * (input.pulse_phase * 2.0).sin()).powf(1.4 + 2.8 * sharp);
        0.46 * (1.0 - 0.70 * sharp) + (0.38 + 0.72 * sharp) * wave
    } else {
        0.22 + 0.06 * (0.5 + 0.5 * input.pulse_phase.sin())
    };

    // Многоцветный импульс вокруг точки (свечение, радиальный эквалайзер или оба)
    if input.dot_mode && lvl > 0.01 {
        let pulse_vis = ((0.40 - e_smooth) / 0.40).clamp(0.0, 1.0) * e_slide;
        if pulse_vis > 0.01 {
            let dot_r = dot_sz * 0.5;
            let pulse_cy = input.center_y + slide_dy;
            if matches!(input.dot_pulse_style, DotPulseStyle::Glow | DotPulseStyle::Both) {
                let glow_mul = if input.dot_pulse_style == DotPulseStyle::Both { 0.65 } else { 1.0 };
                let reach = (10.0 + dot_sz * 0.56) * lvl * drive;
                if let Some(aura) = input.aura_circle_bmp {
                    let cx = input.center_x;
                    let cy = pulse_cy;
                    let h1 = dot_r * 1.95 + reach * 0.85;
                    let a1 = ((0.78 + 0.22 * lvl) * pulse_vis * op_m * glow_mul).clamp(0.0, 1.0);
                    d2d.draw_bitmap_fast(aura, RectF::new(cx - h1, cy - h1, cx + h1, cy + h1), a1);

                    let h2 = dot_r * 2.18 + reach * 1.48;
                    let beat_amp = bass.max(if input.is_preview { 0.45 } else { 0.0 });
                    let a2 = ((0.40 + 0.44 * beat_amp) * lvl * pulse_vis * op_m * glow_mul).clamp(0.0, 1.0);
                    d2d.draw_bitmap_fast(aura, RectF::new(cx - h2, cy - h2, cx + h2, cy + h2), a2);
                } else {
                    let [er, eg, eb] = input.snap.edge_rgb;
                    let pa = pulse_vis * op_m * (0.45 + 0.55 * lvl) * glow_mul;
                    let reach_fb = (7.0 + dot_sz * 0.46) * lvl * drive;
                    d2d.fill_circle(input.center_x, pulse_cy, dot_r + reach_fb, rgba(er, eg, eb, 0.09 * pa));
                    d2d.fill_circle(input.center_x, pulse_cy, dot_r + reach_fb * 0.68, rgba(er, eg, eb, 0.16 * pa));
                    d2d.fill_circle(input.center_x, pulse_cy, dot_r + reach_fb * 0.36, rgba(er, eg, eb, 0.28 * pa));
                    let ring_a = (0.42 + 0.38 * bass.max(if input.is_preview { 0.45 } else { 0.0 })) * pa;
                    d2d.draw_circle(
                        input.center_x,
                        pulse_cy,
                        dot_r + reach_fb * 0.78,
                        rgba(er, eg, eb, ring_a),
                        1.5,
                    );
                }
            }
            if matches!(input.dot_pulse_style, DotPulseStyle::Bars | DotPulseStyle::Both) {
                draw_radial_spectrum_pulse(d2d, input, pulse_cy, dot_r, lvl, sharp, pulse_vis, op_m);
            }
        }
    }

    let sh_scale = (pw.min(ph) / 48.0).clamp(0.25, 1.0);
    let shadow = RectF::new(
        body.left + 2.0 * sh_scale,
        body.top + 5.0 * sh_scale,
        body.right - 2.0 * sh_scale,
        body.bottom + 7.0 * sh_scale,
    );
    d2d.fill_round_rect(
        shadow,
        rad + 2.0 * sh_scale,
        rgba(0, 0, 0, 0.36 * e_slide * op_m),
    );

    let base_border = if input.dot_mode && e_smooth < 0.4 {
        if input.hovered {
            rgba(255, 255, 255, 0.44 * op_m)
        } else {
            rgba(255, 255, 255, 0.22 * op_m)
        }
    } else {
        lerp_color(
            rgba(255, 255, 255, 0.16 * op_m),
            rgba(255, 255, 255, 0.26 * op_m),
            e_smooth,
        )
    };
    let h_fill = input.snap.bg_fill_pill_compact + (input.snap.bg_fill_pill_expanded - input.snap.bg_fill_pill_compact) * e_smooth;
    let v_fill = input.snap.bg_fill_vpill_compact + (input.snap.bg_fill_vpill_expanded - input.snap.bg_fill_vpill_compact) * e_smooth;
    let mode_fill = (h_fill + (v_fill - h_fill) * o_smooth).clamp(0.0, 1.0);
    let tint_amt = (input.snap.bg_color_intensity.clamp(0.0, 1.0) * mode_fill).clamp(0.0, 1.0);
    let dim_f = input.snap.bg_dim.clamp(0.0, 1.0);
    let [cr, cg, cb] = input.snap.bg_color;
    let has_custom_col = cr != 9 || cg != 9 || cb != 11;
    let tint_top = if has_custom_col {
        let dark_mul = 1.0 - dim_f * 0.65;
        let tr = (cr as f32 * dark_mul).clamp(0.0, 255.0) as u8;
        let tg = (cg as f32 * dark_mul).clamp(0.0, 255.0) as u8;
        let tb = (cb as f32 * dark_mul).clamp(0.0, 255.0) as u8;
        lerp_color(rgba(15, 15, 19, op_m), rgba(tr, tg, tb, op_m), tint_amt)
    } else {
        rgba(15, 15, 19, op_m)
    };
    let tint_bot = if has_custom_col {
        let dark_mul = (1.0 - dim_f * 0.72) * 0.76;
        let tr = (cr as f32 * dark_mul).clamp(0.0, 255.0) as u8;
        let tg = (cg as f32 * dark_mul).clamp(0.0, 255.0) as u8;
        let tb = (cb as f32 * dark_mul).clamp(0.0, 255.0) as u8;
        lerp_color(rgba(8, 8, 11, op_m), rgba(tr, tg, tb, op_m), tint_amt)
    } else {
        rgba(8, 8, 11, op_m)
    };
    d2d.draw_card(
        body,
        rad,
        tint_top,
        tint_bot,
        rgba(0, 0, 0, 0.0),
        mul_alpha(COLOR_HIGHLIGHT, op_m),
    );

    if let Some(bg_bmp) = input.custom_bg_bmp {
        if mode_fill > 0.01 {
            let photo_op = (mode_fill * op_m * (1.0 - dim_f * 0.80)).clamp(0.0, 1.0);
            if photo_op > 0.01 {
                d2d.draw_bitmap_cover_round(bg_bmp, body, rad, photo_op);
            }
        }
    }
    if input.snap.bg_blur > 0.02 && has_custom_col && input.custom_bg_bmp.is_none() && tint_amt > 0.05 {
        d2d.fill_round_rect(
            body,
            rad,
            rgba(cr, cg, cb, (0.14 * input.snap.bg_blur * tint_amt * op_m).clamp(0.0, 0.25)),
        );
    }
    d2d.draw_round_rect(body, rad, base_border, 1.0);

    d2d.push_clip(body);

    let hh = if input.dot_mode {
        dot_sz + (H_EXPANDED_H - dot_sz) * e_smooth
    } else {
        ch + (H_EXPANDED_H - ch) * e_smooth
    };
    let compact_cov = (ch - 18.0).clamp(26.0, 56.0);
    let h_cov_sz = compact_cov + (42.0 - compact_cov) * e_smooth;
    let h_cov_x = body.left + 10.0 + 30.0 * e_smooth;
    let h_cov_y = body.top + (1.0 - e_smooth) * ((hh - h_cov_sz) * 0.5) + e_smooth * 11.0;
    let compact_cov_rad = (compact_cov * 0.26).clamp(7.0, 14.0);
    let h_cov_rad = compact_cov_rad + (9.0 - compact_cov_rad) * e_smooth;

    let v_cov_sz = 44.0 + (128.0 - 44.0) * e_smooth;
    let v_cov_x = (body.left + body.right) * 0.5 - v_cov_sz * 0.5;
    let v_cov_y = body.top + 10.0 + 32.0 * e_smooth;
    let v_cov_rad = 12.0 + 4.0 * e_smooth;

    let exp_cov_sz = h_cov_sz + (v_cov_sz - h_cov_sz) * o_smooth;
    let exp_cov_x = h_cov_x + (v_cov_x - h_cov_x) * o_smooth;
    let exp_cov_y = h_cov_y + (v_cov_y - h_cov_y) * o_smooth;
    let exp_cov_rad = h_cov_rad + (v_cov_rad - h_cov_rad) * o_smooth;
    let exp_cov_r = RectF::new(exp_cov_x, exp_cov_y, exp_cov_x + exp_cov_sz, exp_cov_y + exp_cov_sz);

    let h_op = ((0.40 - o_smooth) / 0.40).clamp(0.0, 1.0);
    let v_op = ((o_smooth - 0.60) / 0.40).clamp(0.0, 1.0);

    if input.dot_mode {
        let dot_op = ((0.40 - e_smooth) / 0.40).clamp(0.0, 1.0) * op_m;
        let exp_k = ((e_smooth - 0.22) / 0.78).clamp(0.0, 1.0);
        let exp_op = exp_k * op_m;
        let b_cx = (body.left + body.right) * 0.5;
        let b_cy = (body.top + body.bottom) * 0.5;
        let energy = if input.snap.is_playing {
            (input.snap.bars.iter().sum::<f32>() / 5.0).clamp(0.0, 1.0)
        } else {
            0.0
        };

        if dot_op > 0.01 {
            let dot_frac = if input.snap.dur_secs > 0.1 {
                (input.snap.pos_secs / input.snap.dur_secs).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if dot_sz >= 26.0 {
                let inset = 0.4;
                let d_sz = (dot_sz - inset * 2.0).max(8.0);
                let d_rad = d_sz * 0.5;
                let d_r = RectF::new(
                    b_cx - d_sz * 0.5,
                    b_cy - d_sz * 0.5,
                    b_cx + d_sz * 0.5,
                    b_cy + d_sz * 0.5,
                );
                if let Some(bmp) = input.cover_bmp {
                    d2d.draw_bitmap_rounded(bmp, d_r, d_rad, dot_op);
                } else {
                    d2d.fill_circle(
                        b_cx,
                        b_cy,
                        (d_sz * 0.28 + energy * d_sz * 0.08).min(d_sz * 0.42),
                        rgba(250, 250, 252, (if input.snap.is_playing { 0.85 } else { 0.55 }) * dot_op),
                    );
                }
                draw_dot_progress_ring(
                    d2d,
                    b_cx,
                    b_cy,
                    dot_sz * 0.5 - 1.4,
                    2.8,
                    dot_frac,
                    input.snap.dot_ring_color,
                    dot_op,
                );
                if input.hovered {
                    d2d.draw_circle(
                        b_cx,
                        b_cy,
                        dot_sz * 0.5 - 0.5,
                        rgba(255, 255, 255, 0.55 * dot_op),
                        1.2,
                    );
                }
            } else {
                let core_r = (dot_sz * 0.22 + energy * dot_sz * 0.12).min(dot_sz * 0.36);
                let core_col = if input.snap.is_playing {
                    rgba(250, 250, 252, 0.94 * dot_op)
                } else {
                    rgba(168, 168, 182, 0.62 * dot_op)
                };
                d2d.fill_circle(b_cx, b_cy, core_r, core_col);
                draw_dot_progress_ring(
                    d2d,
                    b_cx,
                    b_cy,
                    (dot_sz * 0.5 - 1.1).max(3.0),
                    2.1,
                    dot_frac,
                    input.snap.dot_ring_color,
                    dot_op,
                );
                if input.hovered {
                    d2d.draw_circle(
                        b_cx,
                        b_cy,
                        (dot_sz * 0.5 - 1.5).max(core_r + 1.0),
                        rgba(255, 255, 255, 0.35 * dot_op),
                        1.0,
                    );
                }
            }
            if input.dot_tap_flash > 0.01 {
                d2d.draw_circle(
                    b_cx,
                    b_cy,
                    (dot_sz * 0.5 - 1.0).max(4.0),
                    rgba(255, 255, 255, 0.85 * input.dot_tap_flash * dot_op),
                    2.0,
                );
            }
        }

        if exp_k > 0.01 {
            let start_sz = (dot_sz - 6.0).max(8.0);
            let cur_sz = start_sz + (exp_cov_sz - start_sz) * exp_k;
            let cur_cx = b_cx + ((exp_cov_r.left + exp_cov_r.right) * 0.5 - b_cx) * exp_k;
            let cur_cy = b_cy + ((exp_cov_r.top + exp_cov_r.bottom) * 0.5 - b_cy) * exp_k;
            let cur_rad = (start_sz * 0.5) + (exp_cov_rad - start_sz * 0.5) * exp_k;
            let cur_cov_r = RectF::new(
                cur_cx - cur_sz * 0.5,
                cur_cy - cur_sz * 0.5,
                cur_cx + cur_sz * 0.5,
                cur_cy + cur_sz * 0.5,
            );
            draw_cover_aura(
                d2d,
                input.aura_rect_bmp,
                cur_cov_r,
                body,
                rad,
                input.snap.edge_rgb,
                input.light_fill,
                input.light_fill_mode,
                lvl,
                bass,
                drive,
                input.is_preview,
                exp_op,
            );
            d2d.fill_round_grad(
                cur_cov_r,
                cur_rad,
                rgba(28, 28, 35, exp_op),
                rgba(15, 15, 19, exp_op),
            );
            if let Some(bmp) = input.cover_bmp {
                d2d.draw_bitmap_rounded(bmp, cur_cov_r, cur_rad, exp_op);
            } else {
                d2d.fill_circle(
                    cur_cx,
                    cur_cy,
                    cur_sz * 0.2,
                    rgba(250, 250, 250, 0.72 * exp_op),
                );
            }
            d2d.draw_round_rect(
                cur_cov_r,
                cur_rad,
                rgba(255, 255, 255, (0.16 + 0.02 * o_smooth) * exp_op),
                1.0,
            );
        }

        if h_op * exp_k > 0.01 {
            render_horizontal_pill(
                d2d,
                input.snap,
                &mut out,
                body,
                ph,
                e_smooth,
                h_op * exp_op,
                h_op > 0.5 && exp_k > 0.5,
                exp_cov_r,
                input.mx,
                input.my,
                true,
                input.compact_big_lyrics,
                input.compact_eq_mode,
                input.lyric_swap_t,
                input.smooth_subtitles,
                input.subtitle_dir,
                input.prev_subtitle,
                input.subtitle_slide_t,
                input.seek_step_secs,
            );
        }
        if v_op * exp_k > 0.01 {
            render_vertical_pill(
                d2d,
                input.snap,
                &mut out,
                body,
                e_smooth,
                v_op * exp_op,
                v_op > 0.5 && exp_k > 0.5,
                exp_cov_r,
                input.mx,
                input.my,
                true,
                input.seek_step_secs,
            );
        }
    } else {
        draw_cover_aura(
            d2d,
            input.aura_rect_bmp,
            exp_cov_r,
            body,
            rad,
            input.snap.edge_rgb,
            input.light_fill,
            input.light_fill_mode,
            lvl,
            bass,
            drive,
            input.is_preview,
            op_m,
        );
        d2d.fill_round_grad(
            exp_cov_r,
            exp_cov_rad,
            rgba(28, 28, 35, op_m),
            rgba(15, 15, 19, op_m),
        );
        if let Some(bmp) = input.cover_bmp {
            d2d.draw_bitmap_rounded(bmp, exp_cov_r, exp_cov_rad, op_m);
        } else {
            d2d.fill_circle(
                (exp_cov_r.left + exp_cov_r.right) * 0.5,
                (exp_cov_r.top + exp_cov_r.bottom) * 0.5,
                exp_cov_sz * 0.2,
                rgba(250, 250, 250, 0.72 * op_m),
            );
        }
        d2d.draw_round_rect(
            exp_cov_r,
            exp_cov_rad,
            rgba(255, 255, 255, (0.16 + 0.02 * o_smooth) * op_m),
            1.0,
        );

        if h_op > 0.01 {
            render_horizontal_pill(
                d2d,
                input.snap,
                &mut out,
                body,
                ph,
                e_smooth,
                h_op * op_m,
                h_op > 0.5,
                exp_cov_r,
                input.mx,
                input.my,
                false,
                input.compact_big_lyrics,
                input.compact_eq_mode,
                input.lyric_swap_t,
                input.smooth_subtitles,
                input.subtitle_dir,
                input.prev_subtitle,
                input.subtitle_slide_t,
                input.seek_step_secs,
            );
        }
        if v_op > 0.01 {
            render_vertical_pill(
                d2d,
                input.snap,
                &mut out,
                body,
                e_smooth,
                v_op * op_m,
                v_op > 0.5,
                exp_cov_r,
                input.mx,
                input.my,
                false,
                input.seek_step_secs,
            );
        }
    }

    if e_smooth > 0.65 {
        let cov_hov = exp_cov_r.contains(input.mx, input.my);
        if cov_hov || input.book_t > 0.05 {
            d2d.draw_round_rect(
                exp_cov_r,
                exp_cov_rad,
                rgba(255, 255, 255, (0.35 + 0.35 * input.book_t.max(if cov_hov { 0.8 } else { 0.0 })) * op_m),
                1.4,
            );
        }
        out.hit_zones.push((exp_cov_r, PillAction::ToggleBook));
    }

    d2d.pop_clip();

    if input.book_t > 0.01 && e_smooth > 0.5 && !input.snap.book_tracks.is_empty() {
        render_book_cascade(d2d, input, &mut out, body, o_smooth, op_m);
    }

    out
}

fn draw_radial_spectrum_pulse(
    d2d: &D2DContext,
    input: &PillRenderInput<'_>,
    pulse_cy: f32,
    dot_r: f32,
    lvl: f32,
    sharp: f32,
    pulse_vis: f32,
    op_m: f32,
) {
    let cx = input.center_x;
    let cy = pulse_cy;
    let dot_sz = dot_r * 2.0;
    let inner_r = dot_r + 3.5;
    let max_bar_len = (10.0 + dot_sz * 0.58) * lvl;
    let slot_w = std::f32::consts::TAU * inner_r / RADIAL_BARS as f32;
    let bar_w = (slot_w * 0.56).clamp(1.6, 4.2);

    for i in 0..RADIAL_BARS {
        let theta = (i as f32 / RADIAL_BARS as f32) * std::f32::consts::TAU
            - std::f32::consts::FRAC_PI_2;
        let (sin_t, cos_t) = theta.sin_cos();

        let sym = if i < RADIAL_BARS / 2 {
            i
        } else {
            RADIAL_BARS - 1 - i
        };
        let b0 = ((sym as f32 / 11.0) * 16.0).round() as usize;
        let b1 = (b0 + 1).min(RADIAL_BARS - 1);
        let raw_v = (input.snap.spectrum[b0] * 0.72 + input.snap.spectrum[b1] * 0.28).clamp(0.0, 1.0);
        let raw_p = input.snap.peaks[b0]
            .max(input.snap.peaks[b1] * 0.85)
            .clamp(0.0, 1.0);

        let (val, pk) = if input.is_preview && !input.snap.is_playing {
            let w1 = (0.5 + 0.5 * (input.pulse_phase * 2.2 + sym as f32 * 0.55).sin())
                .powf(1.3 + 2.2 * sharp);
            let w2 = 0.5 + 0.5 * (input.pulse_phase * 1.1 - i as f32 * 0.35).cos();
            let v = (0.14 + (0.68 * w1 + 0.18 * w2) * (0.85 + 0.35 * sharp)).clamp(0.0, 1.15);
            let p = (v + 0.16).clamp(0.0, 1.25);
            (v, p)
        } else {
            let idle = if input.snap.is_playing { 0.0 } else { 0.06 };
            let v = (idle + raw_v.powf(1.0 + 0.85 * sharp) * (1.0 + 0.45 * sharp)).clamp(0.0, 1.35);
            let p = (raw_p.powf(1.0 + 0.70 * sharp) * (1.0 + 0.45 * sharp)).clamp(0.0, 1.35);
            (v, p)
        };

        let bar_len = (val * max_bar_len).max(2.0 * lvl);
        let [cr, cg, cb] = input.snap.ring_rgb[i];
        let t_bright = (val * 0.22).clamp(0.0, 0.25);
        let br = (cr as f32 + (255.0 - cr as f32) * t_bright)
            .round()
            .clamp(0.0, 255.0) as u8;
        let bg = (cg as f32 + (255.0 - cg as f32) * t_bright)
            .round()
            .clamp(0.0, 255.0) as u8;
        let bb = (cb as f32 + (255.0 - cb as f32) * t_bright)
            .round()
            .clamp(0.0, 255.0) as u8;
        let bar_a = ((0.58 + 0.40 * val.min(1.0)) * pulse_vis * op_m).clamp(0.0, 1.0);

        d2d.draw_line(
            (cx + cos_t * inner_r, cy + sin_t * inner_r),
            (cx + cos_t * (inner_r + bar_len), cy + sin_t * (inner_r + bar_len)),
            rgba(br, bg, bb, bar_a),
            bar_w,
        );

        if pk > 0.05 {
            let peak_len = (pk * max_bar_len).max(bar_len + 1.0);
            let cap_r = inner_r + peak_len + 3.0;
            let cap_x = cx + cos_t * cap_r;
            let cap_y = cy + sin_t * cap_r;
            let tx = -sin_t;
            let ty = cos_t;
            let hw = bar_w * 0.52;
            let pr = (cr as f32 + (255.0 - cr as f32) * 0.45)
                .round()
                .clamp(0.0, 255.0) as u8;
            let pg = (cg as f32 + (255.0 - cg as f32) * 0.45)
                .round()
                .clamp(0.0, 255.0) as u8;
            let pb = (cb as f32 + (255.0 - cb as f32) * 0.45)
                .round()
                .clamp(0.0, 255.0) as u8;
            let cap_a = (0.82 * pulse_vis * op_m).clamp(0.0, 1.0);
            d2d.draw_line(
                (cap_x - tx * hw, cap_y - ty * hw),
                (cap_x + tx * hw, cap_y + ty * hw),
                rgba(pr, pg, pb, cap_a),
                1.5,
            );
        }
    }
}

fn draw_cover_aura(
    d2d: &D2DContext,
    aura_rect_bmp: Option<&ID2D1Bitmap>,
    cov_r: RectF,
    clip_body: RectF,
    clip_rad: f32,
    edge_rgb: [u8; 3],
    light_fill: f32,
    light_fill_mode: LightFillMode,
    lvl: f32,
    bass: f32,
    drive: f32,
    is_preview: bool,
    vis_op: f32,
) {
    if lvl <= 0.01 || vis_op <= 0.01 {
        return;
    }
    let lf = light_fill.clamp(0.0, 1.0);
    let cx = (cov_r.left + cov_r.right) * 0.5;
    let cy = (cov_r.top + cov_r.bottom) * 0.5;
    let half = cov_r.width() * 0.5;
    let reach = (7.0 + cov_r.width() * 0.28) * lvl * drive;
    let beat_amp = bass.max(if is_preview { 0.45 } else { 0.0 });

    if lf > 0.01 {
        let [er, eg, eb] = edge_rgb;
        let grad_a = ((0.18 + 0.24 * beat_amp) * lvl * (0.35 + 0.65 * lf) * vis_op).clamp(0.0, 0.52);
        let col_on = rgba(er, eg, eb, grad_a);
        let col_off = rgba(er, eg, eb, 0.0);
        let bw = clip_body.width();
        let bh = clip_body.height();
        let h_frac = (0.16 + 0.84 * lf).clamp(0.08, 1.0);
        let side_frac = (0.12 + 0.38 * lf).clamp(0.06, 0.50);
        let v_frac = (0.20 + 0.80 * lf).clamp(0.10, 1.0);
        let v_both_frac = (0.16 + 0.34 * lf).clamp(0.08, 0.50);

        match light_fill_mode {
            LightFillMode::Left => {
                let fill_r = RectF::new(
                    clip_body.left,
                    clip_body.top,
                    clip_body.left + bw * h_frac,
                    clip_body.bottom,
                );
                d2d.fill_round_grad_horiz(fill_r, clip_rad, col_on, col_off);
            }
            LightFillMode::Right => {
                let fill_r = RectF::new(
                    clip_body.right - bw * h_frac,
                    clip_body.top,
                    clip_body.right,
                    clip_body.bottom,
                );
                d2d.fill_round_grad_horiz(fill_r, clip_rad, col_off, col_on);
            }
            LightFillMode::Sides => {
                let lr = RectF::new(
                    clip_body.left,
                    clip_body.top,
                    clip_body.left + bw * side_frac,
                    clip_body.bottom,
                );
                let rr = RectF::new(
                    clip_body.right - bw * side_frac,
                    clip_body.top,
                    clip_body.right,
                    clip_body.bottom,
                );
                d2d.fill_round_grad_horiz(lr, clip_rad, col_on, col_off);
                d2d.fill_round_grad_horiz(rr, clip_rad, col_off, col_on);
            }
            LightFillMode::Top => {
                let tr = RectF::new(
                    clip_body.left,
                    clip_body.top,
                    clip_body.right,
                    clip_body.top + bh * v_frac,
                );
                d2d.fill_round_grad(tr, clip_rad, col_on, col_off);
            }
            LightFillMode::Bottom => {
                let br = RectF::new(
                    clip_body.left,
                    clip_body.bottom - bh * v_frac,
                    clip_body.right,
                    clip_body.bottom,
                );
                d2d.fill_round_grad(br, clip_rad, col_off, col_on);
            }
            LightFillMode::TopBottom => {
                let tr = RectF::new(
                    clip_body.left,
                    clip_body.top,
                    clip_body.right,
                    clip_body.top + bh * v_both_frac,
                );
                let br = RectF::new(
                    clip_body.left,
                    clip_body.bottom - bh * v_both_frac,
                    clip_body.right,
                    clip_body.bottom,
                );
                d2d.fill_round_grad(tr, clip_rad, col_on, col_off);
                d2d.fill_round_grad(br, clip_rad, col_off, col_on);
            }
        }
    }

    let Some(aura) = aura_rect_bmp else {
        return;
    };

    let cov_glow_mul = match light_fill_mode {
        LightFillMode::Left => 1.0,
        _ => 0.42,
    };
    let stretch_r = if light_fill_mode == LightFillMode::Left {
        clip_body.width() * 0.42 * lf
    } else {
        0.0
    };
    let stretch_r2 = if light_fill_mode == LightFillMode::Left {
        clip_body.width() * 0.82 * lf
    } else {
        0.0
    };

    let h1 = half * (1.88 + 0.55 * lf * cov_glow_mul) + reach * (0.80 + 0.35 * lf * cov_glow_mul);
    let a1 = ((0.76 + 0.24 * lvl) * vis_op * cov_glow_mul).clamp(0.0, 1.0);
    d2d.draw_bitmap_clipped_round(
        aura,
        RectF::new(cx - h1, cy - h1, cx + h1 + stretch_r, cy + h1),
        clip_body,
        clip_rad,
        a1,
    );

    let h2 = half * (2.10 + 0.85 * lf * cov_glow_mul) + reach * (1.40 + 0.65 * lf * cov_glow_mul);
    let a2 = ((0.36 + 0.44 * beat_amp) * lvl * vis_op * cov_glow_mul).clamp(0.0, 1.0);
    d2d.draw_bitmap_clipped_round(
        aura,
        RectF::new(cx - h2, cy - h2, cx + h2 + stretch_r2, cy + h2),
        clip_body,
        clip_rad,
        a2,
    );
}

fn render_book_cascade(
    d2d: &D2DContext,
    input: &PillRenderInput<'_>,
    out: &mut PillRenderOutput,
    body: RectF,
    o_smooth: f32,
    op_m: f32,
) {
    let bt = input.book_t.clamp(0.0, 1.0);
    let bt_e = 1.0 - (1.0 - bt).powi(3);
    let tracks = &input.snap.book_tracks;
    let count = tracks.len().min(5);
    if count == 0 {
        return;
    }
    let scroll_frac = input.book_scroll_frac.clamp(0.0, 1.0);
    let vis_slots = count.min(4) as f32;

    if o_smooth < 0.5 {
        // Горизонтальный режим: плавный каскад книжкой с нахлёстом
        let cx = (body.left + body.right) * 0.5;
        let base_top = body.bottom + 8.0 - (1.0 - bt_e) * 14.0;
        let step_x = 64.0;
        let start_x = cx - ((vis_slots - 1.0) * step_x) * 0.5;
        let last_kf = (vis_slots - 1.0).max(0.0);
        let last_half_w = ((60.0 - last_kf * 4.0).max(44.0) + 18.0) * 0.5;

        let b_prev_pg = RectF::new(start_x - 70.0, base_top + 26.0, start_x - 46.0, base_top + 54.0);
        let b_next_pg = RectF::new(
            start_x + last_kf * step_x + last_half_w + 8.0,
            base_top + 26.0,
            start_x + last_kf * step_x + last_half_w + 32.0,
            base_top + 54.0,
        );
        d2d.draw_button_alpha(
            b_prev_pg,
            8.0,
            if b_prev_pg.contains(input.mx, input.my) { 1.0 } else { 0.0 },
            ButtonStyle::Default,
            "‹",
            FontKind::Small,
            bt_e * op_m,
        );
        d2d.draw_button_alpha(
            b_next_pg,
            8.0,
            if b_next_pg.contains(input.mx, input.my) { 1.0 } else { 0.0 },
            ButtonStyle::Default,
            "›",
            FontKind::Small,
            bt_e * op_m,
        );
        if bt > 0.4 {
            out.hit_zones.push((b_prev_pg, PillAction::BookScroll(-1)));
            out.hit_zones.push((b_next_pg, PillAction::BookScroll(1)));
        }

        let mut order: Vec<usize> = (0..count).rev().collect();
        order.sort_by(|&a, &b| {
            let ha = input.book_hover[a];
            let hb = input.book_hover[b];
            let a_hi = ha > 0.05;
            let b_hi = hb > 0.05;
            match (a_hi, b_hi) {
                (false, false) => b.cmp(&a),
                (false, true) => std::cmp::Ordering::Less,
                (true, false) => std::cmp::Ordering::Greater,
                (true, true) => ha.partial_cmp(&hb).unwrap_or(std::cmp::Ordering::Equal),
            }
        });

        let mut card_rects = Vec::with_capacity(count);
        for &k in &order {
            let kf = (k as f32) - scroll_frac;
            let raw_fade = if kf < 0.0 {
                (1.0 + kf).clamp(0.0, 1.0)
            } else if kf > 3.0 {
                (4.0 - kf).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let edge_fade = raw_fade * raw_fade * (3.0 - 2.0 * raw_fade);
            if edge_fade <= 0.02 {
                continue;
            }
            let kf_pos = kf.max(0.0);
            let delay = kf_pos * 0.09;
            let raw_t = ((bt - delay) / (1.0 - delay).max(0.25)).clamp(0.0, 1.0);
            let card_op_e = 1.0 - (1.0 - raw_t).powi(3);
            let u = raw_t - 1.0;
            let card_pos_e = (1.0 + 1.45 * u.powi(3) + 0.45 * u.powi(2)).clamp(0.0, 1.02);
            let hov_w = input.book_hover[k].clamp(0.0, 1.0);

            let cov_sz = (60.0 - kf_pos * 4.0).max(44.0) + hov_w * 4.0;
            let card_w = cov_sz + 18.0 + hov_w * 3.0;
            let card_h = cov_sz + 32.0 + hov_w * 2.0;
            let card_cx = start_x + kf * step_x * card_pos_e;
            let card_top = base_top + kf_pos * 12.0 * card_pos_e - hov_w * 9.0;
            let card_r = RectF::new(
                card_cx - card_w * 0.5,
                card_top,
                card_cx + card_w * 0.5,
                card_top + card_h,
            );
            let depth_op = card_op_e * op_m * edge_fade * (1.0 - kf_pos * 0.06).clamp(0.5, 1.0);
            let hov = hov_w > 0.35;

            d2d.fill_round_rect(
                RectF::new(card_r.left - 1.0, card_r.top + 3.0, card_r.right + 1.5, card_r.bottom + 5.5),
                12.0,
                rgba(0, 0, 0, 0.52 * depth_op),
            );
            d2d.draw_card(
                card_r,
                11.0,
                rgba(22, 22, 29, 0.985 * depth_op),
                rgba(11, 11, 16, 0.985 * depth_op),
                rgba(255, 255, 255, (0.16 + 0.30 * hov_w) * depth_op),
                mul_alpha(COLOR_HIGHLIGHT, depth_op),
            );

            let cov_r = RectF::new(
                card_cx - cov_sz * 0.5,
                card_r.top + 7.0,
                card_cx + cov_sz * 0.5,
                card_r.top + 7.0 + cov_sz,
            );
            if let Some(bmp) = input.book_covers.get(k).and_then(|o| *o) {
                d2d.draw_bitmap_rounded(bmp, cov_r, 8.0, depth_op);
            } else {
                d2d.fill_round_grad(
                    cov_r,
                    8.0,
                    rgba(32, 32, 42, depth_op),
                    rgba(18, 18, 24, depth_op),
                );
                d2d.fill_circle(
                    card_cx,
                    (cov_r.top + cov_r.bottom) * 0.5,
                    cov_sz * 0.16,
                    rgba(250, 250, 255, 0.55 * depth_op),
                );
            }
            d2d.draw_round_rect(cov_r, 8.0, rgba(255, 255, 255, if hov { 0.28 } else { 0.14 } * depth_op), 1.0);

            let (_, ref title) = tracks[k];
            let lbl = if title.is_empty() {
                if input.snap.is_en { "Track" } else { "Трек" }
            } else {
                title.as_str()
            };
            d2d.draw_text(
                lbl,
                RectF::new(card_r.left + 4.0, cov_r.bottom + 3.0, card_r.right - 4.0, card_r.bottom - 3.0),
                FontKind::Badge,
                rgba(244, 244, 248, depth_op),
                HAlign::Center,
            );
            if edge_fade > 0.25 {
                out.book_card_rects[k] = Some(card_r);
                card_rects.push((k, card_r, tracks[k].0));
            }
        }
        if bt > 0.4 {
            for &(_, r, idx) in card_rects.iter() {
                out.hit_zones.push((r, PillAction::BookPlay(idx)));
            }
        }
    } else {
        // Вертикальный режим: плавный каскад книжкой с реальным нахлёстом
        let card_w = 132.0;
        let base_x = if input.book_side_left {
            body.left - 10.0 - card_w + (1.0 - bt_e) * 14.0
        } else {
            body.right + 10.0 - (1.0 - bt_e) * 14.0
        };
        let top_y = body.top + 4.0;
        let start_y = top_y + 26.0;
        let step_y = 66.0;
        let btn_x = if input.book_side_left {
            base_x + card_w - 30.0
        } else {
            base_x
        };

        let stack_bot = start_y + (vis_slots - 1.0).max(0.0) * step_y + 78.0;
        let dn_top = (stack_bot + 4.0).clamp(body.bottom - 26.0, body.bottom - 22.0);
        let b_up = RectF::new(btn_x, top_y, btn_x + 30.0, top_y + 22.0);
        let b_dn = RectF::new(btn_x, dn_top, btn_x + 30.0, dn_top + 22.0);
        d2d.draw_button_alpha(
            b_up,
            7.0,
            if b_up.contains(input.mx, input.my) { 1.0 } else { 0.0 },
            ButtonStyle::Default,
            "▲",
            FontKind::Badge,
            bt_e * op_m,
        );
        d2d.draw_button_alpha(
            b_dn,
            7.0,
            if b_dn.contains(input.mx, input.my) { 1.0 } else { 0.0 },
            ButtonStyle::Default,
            "▼",
            FontKind::Badge,
            bt_e * op_m,
        );
        if bt > 0.4 {
            out.hit_zones.push((b_up, PillAction::BookScroll(-1)));
            out.hit_zones.push((b_dn, PillAction::BookScroll(1)));
        }

        let mut order: Vec<usize> = (0..count).rev().collect();
        order.sort_by(|&a, &b| {
            let ha = input.book_hover[a];
            let hb = input.book_hover[b];
            let a_hi = ha > 0.05;
            let b_hi = hb > 0.05;
            match (a_hi, b_hi) {
                (false, false) => b.cmp(&a),
                (false, true) => std::cmp::Ordering::Less,
                (true, false) => std::cmp::Ordering::Greater,
                (true, true) => ha.partial_cmp(&hb).unwrap_or(std::cmp::Ordering::Equal),
            }
        });

        let mut card_rects = Vec::with_capacity(count);
        for &k in &order {
            let kf = (k as f32) - scroll_frac;
            let raw_fade = if kf < 0.0 {
                (1.0 + kf).clamp(0.0, 1.0)
            } else if kf > 3.0 {
                (4.0 - kf).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let edge_fade = raw_fade * raw_fade * (3.0 - 2.0 * raw_fade);
            if edge_fade <= 0.02 {
                continue;
            }
            let kf_pos = kf.max(0.0);
            let delay = kf_pos * 0.09;
            let raw_t = ((bt - delay) / (1.0 - delay).max(0.25)).clamp(0.0, 1.0);
            let card_op_e = 1.0 - (1.0 - raw_t).powi(3);
            let u = raw_t - 1.0;
            let card_pos_e = (1.0 + 1.45 * u.powi(3) + 0.45 * u.powi(2)).clamp(0.0, 1.02);
            let hov_w = input.book_hover[k].clamp(0.0, 1.0);

            let shift_x = if input.book_side_left {
                -kf_pos * 2.5 - hov_w * 7.0
            } else {
                kf_pos * 2.5 + hov_w * 7.0
            };
            let cw = card_w - kf_pos * 5.0 + hov_w * 5.0;
            let ch = 78.0 - kf_pos * 2.0 + hov_w * 3.0;
            let cx_left = if input.book_side_left {
                base_x + (card_w - cw) + shift_x
            } else {
                base_x + shift_x
            };
            let cy_top = start_y + kf * step_y * card_pos_e - hov_w * 7.5;
            let card_r = RectF::new(cx_left, cy_top, cx_left + cw, cy_top + ch);
            let depth_op = card_op_e * op_m * edge_fade * (1.0 - kf_pos * 0.06).clamp(0.5, 1.0);
            let hov = hov_w > 0.35;

            d2d.fill_round_rect(
                RectF::new(card_r.left + 1.5, card_r.top + 3.0, card_r.right - 1.5, card_r.bottom + 6.0),
                11.0,
                rgba(0, 0, 0, 0.54 * depth_op),
            );
            d2d.draw_card(
                card_r,
                10.0,
                rgba(22, 22, 29, 0.985 * depth_op),
                rgba(11, 11, 16, 0.985 * depth_op),
                rgba(255, 255, 255, (0.16 + 0.30 * hov_w) * depth_op),
                mul_alpha(COLOR_HIGHLIGHT, depth_op),
            );

            let top_pad = 7.0 + (kf_pos.clamp(0.0, 1.0)) * 6.0;
            let cov_sz = (44.0 - kf_pos * 2.0).max(34.0);
            let card_mid_x = (card_r.left + card_r.right) * 0.5;
            let cov_r = RectF::new(
                card_mid_x - cov_sz * 0.5,
                card_r.top + top_pad,
                card_mid_x + cov_sz * 0.5,
                card_r.top + top_pad + cov_sz,
            );
            if let Some(bmp) = input.book_covers.get(k).and_then(|o| *o) {
                d2d.draw_bitmap_rounded(bmp, cov_r, 7.0, depth_op);
            } else {
                d2d.fill_round_grad(
                    cov_r,
                    7.0,
                    rgba(32, 32, 42, depth_op),
                    rgba(18, 18, 24, depth_op),
                );
                d2d.fill_circle(
                    card_mid_x,
                    (cov_r.top + cov_r.bottom) * 0.5,
                    cov_sz * 0.18,
                    rgba(250, 250, 255, 0.55 * depth_op),
                );
            }
            d2d.draw_round_rect(cov_r, 7.0, rgba(255, 255, 255, if hov { 0.28 } else { 0.14 } * depth_op), 1.0);

            let (_, ref title) = tracks[k];
            let lbl = if title.is_empty() {
                if input.snap.is_en { "Track" } else { "Трек" }
            } else {
                title.as_str()
            };
            d2d.draw_text(
                lbl,
                RectF::new(card_r.left + 6.0, cov_r.bottom + 2.0, card_r.right - 6.0, card_r.bottom - 2.0),
                FontKind::Badge,
                rgba(244, 244, 248, depth_op),
                HAlign::Center,
            );
            if edge_fade > 0.25 {
                out.book_card_rects[k] = Some(card_r);
                card_rects.push((k, card_r, tracks[k].0));
            }
        }
        if bt > 0.4 {
            for &(_, r, idx) in card_rects.iter() {
                out.hit_zones.push((r, PillAction::BookPlay(idx)));
            }
        }
    }
}

unsafe fn render_layered_pill(st: &mut PillState) {
    if st.d2d.is_none() {
        st.d2d = D2DContext::new().ok();
    }
    let Some(mut d2d) = st.d2d.take() else { return };
    if d2d.ensure_dc_target().is_err() {
        st.d2d = Some(d2d);
        return;
    }

    let desired_blur_px = (st.snap.bg_blur.clamp(0.0, 1.0) * 18.0).round() as u32;
    if st.custom_bg_loaded_path != st.snap.bg_image_path {
        st.custom_bg_loaded_path = st.snap.bg_image_path.clone();
        st.custom_bg_bmp = None;
        d2d.clear_bitmap_brush_cache();
        st.custom_bg_raw = st
            .snap
            .bg_image_path
            .as_deref()
            .and_then(|p| metadata::decode_image_file_bgra_max(std::path::Path::new(p), 720));
        st.custom_bg_blur_px = u32::MAX;
    }
    if st.custom_bg_raw.is_some() && (st.custom_bg_bmp.is_none() || st.custom_bg_blur_px != desired_blur_px) {
        if let Some((bw, bh, ref raw)) = st.custom_bg_raw {
            d2d.clear_bitmap_brush_cache();
            let blurred;
            let bytes: &[u8] = if desired_blur_px > 0 {
                blurred = metadata::blur_bgra(bw, bh, raw, desired_blur_px);
                &blurred
            } else {
                raw
            };
            st.custom_bg_bmp = d2d.create_bitmap_bgra(bw, bh, bytes);
            st.custom_bg_blur_px = desired_blur_px;
        }
    }

    if let Some((cw, ch, bytes)) = st.pending_cover.take() {
        d2d.clear_bitmap_brush_cache();
        st.cover_bmp = d2d.create_bitmap_bgra(cw, ch, &bytes);
        st.aura_circle_bmp = metadata::build_directional_aura_bgra(cw, ch, &bytes, true)
            .and_then(|(aw, ah, ab)| d2d.create_bitmap_bgra(aw, ah, &ab));
        st.aura_rect_bmp = metadata::build_directional_aura_bgra(cw, ch, &bytes, false)
            .and_then(|(aw, ah, ab)| d2d.create_bitmap_bgra(aw, ah, &ab));
    }
    for (idx, opt) in st.pending_book_covers.drain(..) {
        if let Some((cw, ch, bytes)) = opt {
            if let Some(bmp) = d2d.create_bitmap_bgra(cw, ch, &bytes) {
                st.book_cover_cache.insert(idx, bmp);
            }
        } else {
            st.book_cover_cache.remove(&idx);
        }
    }
    if st.book_cover_cache.len() > 24 {
        let keep: Vec<usize> = st.snap.book_tracks.iter().map(|(i, _)| *i).collect();
        st.book_cover_cache.retain(|k, _| keep.contains(k));
        d2d.clear_bitmap_brush_cache();
    }

    let dc_handle = std::mem::transmute::<HDC, windows::Win32::Graphics::Gdi::HDC>(st.mem_dc);
    if d2d.bind_dc(dc_handle, CANVAS_W, CANVAS_H).is_err() {
        st.d2d = Some(d2d);
        return;
    }

    let (pw, ph, _) = pill_dimensions(
        st.expand_t,
        st.orient_t,
        st.dot_mode,
        st.dot_size,
        st.compact_w,
        st.compact_h,
    );
    let (vx, vy, vr, vb) = virtual_screen_bounds();
    let margin = 8.0;
    let screen_left = (st.anchor_x - pw * 0.5).clamp(vx + margin, (vr - pw - margin).max(vx + margin));
    let screen_top = (st.anchor_y - ph * 0.5).clamp(vy + margin, (vb - ph - margin).max(vy + margin));

    let pl = (CANVAS_W as f32 - pw) * 0.5;
    let pt_y = (CANVAS_H as f32 - ph) * 0.5;
    st.win_x = (screen_left - pl).round() as i32;
    st.win_y = (screen_top - pt_y).round() as i32;

    let mut pt = POINT { x: -10000, y: -10000 };
    let (mx, my) = if GetCursorPos(&mut pt) != 0 {
        ((pt.x - st.win_x) as f32, (pt.y - st.win_y) as f32)
    } else {
        (-1.0, -1.0)
    };

    let e_slide = 1.0 - (1.0 - st.slide_t).powi(3);
    let book_side_left = st.anchor_x > vx + (vr - vx) * 0.62;
    let book_cov_refs: [Option<&ID2D1Bitmap>; 5] = [
        st.snap.book_tracks.first().and_then(|(i, _)| st.book_cover_cache.get(i)),
        st.snap.book_tracks.get(1).and_then(|(i, _)| st.book_cover_cache.get(i)),
        st.snap.book_tracks.get(2).and_then(|(i, _)| st.book_cover_cache.get(i)),
        st.snap.book_tracks.get(3).and_then(|(i, _)| st.book_cover_cache.get(i)),
        st.snap.book_tracks.get(4).and_then(|(i, _)| st.book_cover_cache.get(i)),
    ];
    let book_hov_arr: [f32; 5] = [
        st.snap.book_tracks.first().and_then(|(i, _)| st.book_hover_map.get(i).copied()).unwrap_or(0.0),
        st.snap.book_tracks.get(1).and_then(|(i, _)| st.book_hover_map.get(i).copied()).unwrap_or(0.0),
        st.snap.book_tracks.get(2).and_then(|(i, _)| st.book_hover_map.get(i).copied()).unwrap_or(0.0),
        st.snap.book_tracks.get(3).and_then(|(i, _)| st.book_hover_map.get(i).copied()).unwrap_or(0.0),
        st.snap.book_tracks.get(4).and_then(|(i, _)| st.book_hover_map.get(i).copied()).unwrap_or(0.0),
    ];
    // Вычисляем порядок отрисовки карточек книжки для согласованного Z-order при hover
    let bk_cnt = st.snap.book_tracks.len().min(5);
    let mut bk_order: Vec<usize> = (0..bk_cnt).rev().collect();
    bk_order.sort_by(|&a, &b| {
        let ha = book_hov_arr[a];
        let hb = book_hov_arr[b];
        let a_hi = ha > 0.05;
        let b_hi = hb > 0.05;
        match (a_hi, b_hi) {
            (false, false) => b.cmp(&a),
            (false, true) => std::cmp::Ordering::Less,
            (true, false) => std::cmp::Ordering::Greater,
            (true, true) => ha.partial_cmp(&hb).unwrap_or(std::cmp::Ordering::Equal),
        }
    });
    st.book_draw_order = bk_order;
    d2d.begin_draw_transparent();

    let out = render_pill_card(
        &d2d,
        &PillRenderInput {
            snap: &st.snap,
            cover_bmp: st.cover_bmp.as_ref(),
            aura_circle_bmp: st.aura_circle_bmp.as_ref(),
            aura_rect_bmp: st.aura_rect_bmp.as_ref(),
            center_x: CANVAS_W as f32 * 0.5,
            center_y: CANVAS_H as f32 * 0.5,
            slide_t: st.slide_t,
            expand_t: st.expand_t,
            orient_t: st.orient_t,
            dot_mode: st.dot_mode,
            dot_size: st.dot_size,
            compact_w: st.compact_w,
            compact_h: st.compact_h,
            compact_big_lyrics: st.compact_big_lyrics,
            compact_eq_mode: st.compact_eq_mode,
            lyric_swap_t: st.lyric_swap_t,
            light_fill: st.light_fill,
            light_fill_mode: st.light_fill_mode,
            smooth_subtitles: st.smooth_subtitles,
            subtitle_dir: st.subtitle_dir,
            prev_subtitle: &st.prev_subtitle_anim,
            subtitle_slide_t: st.subtitle_slide_t,
            seek_step_secs: st.seek_step_secs,
            dot_tap_flash: st.dot_tap_flash,
            dot_pulse_level: st.dot_pulse_level,
            dot_pulse_style: st.dot_pulse_style,
            pulse_sharpness: st.pulse_sharpness,
            pulse_phase: st.pulse_phase,
            opacity_mul: 1.0,
            is_preview: false,
            custom_bg_bmp: st.custom_bg_bmp.as_ref(),
            book_t: st.book_t,
            book_covers: book_cov_refs,
            book_side_left,
            book_hover: book_hov_arr,
            book_scroll_frac: st.snap.book_scroll_frac,
            mx,
            my,
            hovered: st.hovered_inside,
        },
    );

    st.cur_pill_rect = out.body;
    st.seek_rect = out.seek_rect;
    st.vol_rect = out.vol_rect;
    st.seek_vertical = out.seek_vertical;
    st.hit_zones = out.hit_zones;
    st.book_card_rects = out.book_card_rects;
    st.over_clickable = st.hit_zones.iter().any(|(r, _)| r.contains(mx, my));

    let ok = d2d.end_draw();
    st.d2d = Some(d2d);
    if !ok {
        st.cover_bmp = None;
        st.aura_circle_bmp = None;
        st.aura_rect_bmp = None;
        st.custom_bg_bmp = None;
        st.book_cover_cache.clear();
        if st.pending_cover.is_none() {
            st.pending_cover = st.cover_raw.clone();
        }
        st.force_repaint = true;
        return;
    }

    let dst_pt = POINT { x: st.win_x, y: st.win_y };
    let src_pt = POINT { x: 0, y: 0 };
    let sz = SIZE { cx: CANVAS_W, cy: CANVAS_H };
    let op_mul = if st.translucency_enabled {
        (1.0 - st.translucency_pct.clamp(0.0, 100.0) / 100.0).clamp(0.04, 1.0)
    } else {
        1.0
    };
    let const_alpha = (255.0 * e_slide * op_mul).round().clamp(0.0, 255.0) as u8;
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: const_alpha,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    UpdateLayeredWindow(
        st.hwnd,
        ptr::null_mut(),
        &dst_pt,
        &sz,
        st.mem_dc,
        &src_pt,
        0,
        &blend,
        ULW_ALPHA,
    );
}

fn render_horizontal_pill(
    d2d: &D2DContext,
    snap: &PillSnapshot,
    out: &mut PillRenderOutput,
    body: RectF,
    ph: f32,
    e_smooth: f32,
    content_op: f32,
    interactive: bool,
    cov_r: RectF,
    mx: f32,
    my: f32,
    dot_mode: bool,
    compact_big_lyrics: bool,
    compact_eq_mode: bool,
    lyric_swap_t: f32,
    smooth_subtitles: bool,
    subtitle_dir: u8,
    prev_subtitle: &str,
    subtitle_slide_t: f32,
    seek_step_secs: f32,
) {
    let text_l = cov_r.right + 11.0;
    let text_r = (body.right - if e_smooth > 0.35 { 76.0 } else { 58.0 }).max(text_l + 40.0);
    let title_str = if snap.title.is_empty() {
        "Derzan Sound"
    } else {
        snap.title.as_str()
    };
    let time_str = format!(
        "{} / {}",
        metadata::format_time(snap.pos_secs),
        metadata::format_time(snap.dur_secs)
    );
    let sub_str = if e_smooth < 0.4 {
        if !snap.subtitle.is_empty() && snap.is_playing {
            snap.subtitle.clone()
        } else if snap.artist.is_empty() {
            time_str.clone()
        } else {
            format!("{} • {}", snap.artist, time_str)
        }
    } else if snap.artist.is_empty() {
        time_str.clone()
    } else {
        snap.artist.clone()
    };

    let slide_e = {
        let t = subtitle_slide_t.clamp(0.0, 1.0);
        1.0 - (1.0 - t).powi(3)
    };
    let dir_sign = if subtitle_dir == 0 { -1.0_f32 } else { 1.0_f32 };

    if !dot_mode && (compact_big_lyrics || compact_eq_mode) && e_smooth < 0.45 {
        let compact_blend = (1.0 - e_smooth / 0.45).clamp(0.0, 1.0) * content_op;
        let swap = lyric_swap_t.clamp(0.0, 1.0);
        let swap_e = swap * swap * (3.0 - 2.0 * swap);
        let center_top = body.top + 4.0;
        let center_bot = body.bottom - 7.0;
        let clip_l = if compact_eq_mode { cov_r.right + 8.0 } else { text_l - 2.0 };
        let clip_r = if compact_eq_mode { body.right - 14.0 } else { text_r + 2.0 };
        let text_clip = RectF::new(clip_l, center_top, clip_r, center_bot);
        let title_max_pt = ((center_bot - center_top) * 0.44).clamp(13.5, 24.0);
        let lyr_max_pt = ((center_bot - center_top) * 0.40).clamp(12.5, 22.0);
        let slide_dist = ((center_bot - center_top) * 0.55).clamp(14.0, 32.0);

        d2d.push_clip(text_clip);
        if compact_eq_mode {
            if swap_e < 0.99 {
                let t_fade = 1.0 - (swap_e * 1.45).clamp(0.0, 1.0);
                let t_a = t_fade * compact_blend;
                if t_a > 0.01 {
                    let t_dy = dir_sign * 8.0 * swap_e;
                    d2d.draw_text_fitted(
                        title_str,
                        RectF::new(text_l, center_top + t_dy, text_r, center_bot + t_dy),
                        11.0,
                        title_max_pt,
                        true,
                        with_alpha_helper(COLOR_TEXT, COLOR_TEXT.a * t_a),
                        HAlign::Left,
                    );
                }
            }
            if swap_e > 0.01 {
                let eq_a = ((swap_e - 0.16) / 0.84).clamp(0.0, 1.0) * compact_blend;
                if eq_a > 0.01 {
                    let eq_rect = RectF::new(cov_r.right + 14.0, center_top, body.right - 20.0, center_bot);
                    draw_wide_pill_eq(d2d, eq_rect, snap, eq_a, swap_e);
                }
            }
        } else {
            if swap_e < 0.99 || snap.subtitle.is_empty() {
                let t_fade = if snap.subtitle.is_empty() {
                    1.0
                } else {
                    1.0 - (swap_e * 1.45).clamp(0.0, 1.0)
                };
                let t_a = t_fade * compact_blend;
                if t_a > 0.01 {
                    let t_dy = if snap.subtitle.is_empty() { 0.0 } else { dir_sign * 8.0 * swap_e };
                    d2d.draw_text_fitted(
                        title_str,
                        RectF::new(text_l, center_top + t_dy, text_r, center_bot + t_dy),
                        11.0,
                        title_max_pt,
                        true,
                        with_alpha_helper(COLOR_TEXT, COLOR_TEXT.a * t_a),
                        HAlign::Left,
                    );
                }
            }
            if swap_e > 0.01 && !snap.subtitle.is_empty() {
                let l_a_base = ((swap_e - 0.16) / 0.84).clamp(0.0, 1.0) * compact_blend;
                if smooth_subtitles && slide_e < 0.999 && !prev_subtitle.is_empty() && swap_e > 0.65 {
                    let old_a = (1.0 - slide_e) * l_a_base;
                    let old_dy = dir_sign * slide_dist * slide_e;
                    if old_a > 0.01 {
                        d2d.draw_text_fitted(
                            prev_subtitle,
                            RectF::new(text_l, center_top + old_dy, text_r, center_bot + old_dy),
                            10.5,
                            lyr_max_pt,
                            false,
                            rgba(240, 242, 250, old_a),
                            HAlign::Left,
                        );
                    }
                    let new_a = slide_e * l_a_base;
                    let new_dy = -dir_sign * slide_dist * (1.0 - slide_e);
                    if new_a > 0.01 {
                        d2d.draw_text_fitted(
                            &snap.subtitle,
                            RectF::new(text_l, center_top + new_dy, text_r, center_bot + new_dy),
                            10.5,
                            lyr_max_pt,
                            false,
                            rgba(252, 252, 255, new_a),
                            HAlign::Left,
                        );
                    }
                } else if l_a_base > 0.01 {
                    let l_dy = if smooth_subtitles {
                        -dir_sign * slide_dist * 0.45 * (1.0 - swap_e)
                    } else {
                        6.0 * (1.0 - swap_e)
                    };
                    d2d.draw_text_fitted(
                        &snap.subtitle,
                        RectF::new(text_l, center_top + l_dy, text_r, center_bot + l_dy),
                        10.5,
                        lyr_max_pt,
                        false,
                        rgba(252, 252, 255, l_a_base),
                        HAlign::Left,
                    );
                }
            }
        }
        d2d.pop_clip();

        if e_smooth > 0.04 {
            let exp_txt_op = (e_smooth / 0.45).clamp(0.0, 1.0) * content_op;
            let t_y = body.top + 8.0 + 3.0 * e_smooth;
            d2d.draw_text(
                title_str,
                RectF::new(text_l, t_y, text_r, t_y + 19.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, COLOR_TEXT.a * exp_txt_op),
                HAlign::Left,
            );
            d2d.draw_text(
                &sub_str,
                RectF::new(text_l, t_y + 18.0, text_r, t_y + 34.0),
                FontKind::Small,
                with_alpha_helper(COLOR_MUTED, COLOR_MUTED.a * exp_txt_op),
                HAlign::Left,
            );
        }
    } else {
        let compact_title_pt = if e_smooth < 0.05 && !dot_mode {
            ((ph - 12.0) * 0.28).clamp(12.5, 16.5)
        } else {
            13.5
        };
        let compact_sub_pt = if e_smooth < 0.05 && !dot_mode {
            ((ph - 12.0) * 0.23).clamp(11.0, 14.0)
        } else {
            11.5
        };
        let t_h = (compact_title_pt * 1.4).clamp(18.0, 25.0);
        let s_h = (compact_sub_pt * 1.4).clamp(15.0, 22.0);
        let total_h = t_h + s_h;
        let t_y = if e_smooth < 0.05 && !dot_mode {
            (body.top + body.bottom - 5.0 - total_h) * 0.5
        } else {
            body.top + 8.0 + 3.0 * e_smooth
        };
        d2d.draw_text_fitted(
            title_str,
            RectF::new(text_l, t_y, text_r, t_y + t_h),
            10.5,
            compact_title_pt,
            true,
            with_alpha_helper(COLOR_TEXT, COLOR_TEXT.a * content_op),
            HAlign::Left,
        );
        let sub_rect = RectF::new(text_l, t_y + t_h - 1.0, text_r, t_y + t_h - 1.0 + s_h);
        if !dot_mode
            && snap.is_playing
            && e_smooth < 0.15
            && smooth_subtitles
            && slide_e < 0.999
            && !prev_subtitle.is_empty()
            && !snap.subtitle.is_empty()
        {
            d2d.push_clip(sub_rect);
            let old_dy = dir_sign * 14.0 * slide_e;
            let new_dy = -dir_sign * 14.0 * (1.0 - slide_e);
            d2d.draw_text_fitted(
                prev_subtitle,
                RectF::new(sub_rect.left, sub_rect.top + old_dy, sub_rect.right, sub_rect.bottom + old_dy),
                9.5,
                compact_sub_pt,
                false,
                with_alpha_helper(COLOR_MUTED, COLOR_MUTED.a * content_op * (1.0 - slide_e)),
                HAlign::Left,
            );
            d2d.draw_text_fitted(
                &sub_str,
                RectF::new(sub_rect.left, sub_rect.top + new_dy, sub_rect.right, sub_rect.bottom + new_dy),
                9.5,
                compact_sub_pt,
                false,
                with_alpha_helper(COLOR_MUTED, COLOR_MUTED.a * content_op * slide_e),
                HAlign::Left,
            );
            d2d.pop_clip();
        } else {
            d2d.draw_text_fitted(
                &sub_str,
                sub_rect,
                9.5,
                compact_sub_pt,
                false,
                with_alpha_helper(COLOR_MUTED, COLOR_MUTED.a * content_op),
                HAlign::Left,
            );
        }
    }

    let eq_x = body.right - (46.0 + 10.0 * e_smooth);
    let eq_cy = body.top + (1.0 - e_smooth) * (ph * 0.5) + e_smooth * (ph - 22.0);
    let mini_eq_fade = if !dot_mode && compact_eq_mode {
        1.0 - (1.0 - e_smooth).clamp(0.0, 1.0) * lyric_swap_t.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if mini_eq_fade > 0.01 {
        draw_mini_eq(d2d, eq_x, eq_cy, snap, content_op * mini_eq_fade);
    }

    let frac = if snap.dur_secs > 0.1 {
        (snap.pos_secs / snap.dur_secs).clamp(0.0, 1.0)
    } else {
        0.0
    };

    if !dot_mode && e_smooth < 0.55 {
        let op = (1.0 - e_smooth / 0.55) * content_op;
        let bar_l = body.left + 24.0;
        let bar_r = body.right - 24.0;
        let bar_y = body.bottom - 5.0;
        d2d.fill_round_rect(
            RectF::new(bar_l, bar_y, bar_r, bar_y + 2.2),
            1.1,
            rgba(255, 255, 255, 0.12 * op),
        );
        if frac > 0.005 {
            d2d.fill_round_rect(
                RectF::new(bar_l, bar_y, bar_l + (bar_r - bar_l) * frac, bar_y + 2.2),
                1.1,
                rgba(250, 250, 250, op),
            );
        }
    }

    if e_smooth > 0.25 {
        let op = ((e_smooth - 0.25) / 0.75).clamp(0.0, 1.0) * content_op;
        let btn_rot = RectF::new(body.left + 10.0, body.top + 13.0, body.left + 34.0, body.top + 37.0);
        let btn_open = RectF::new(body.right - 68.0, body.top + 13.0, body.right - 42.0, body.top + 37.0);
        let btn_hide = RectF::new(body.right - 38.0, body.top + 13.0, body.right - 12.0, body.top + 37.0);
        d2d.draw_button_alpha(
            btn_rot,
            7.0,
            if btn_rot.contains(mx, my) { 1.0 } else { 0.0 },
            ButtonStyle::Default,
            "",
            FontKind::Small,
            op,
        );
        d2d.draw_icon_rotate((btn_rot.left + btn_rot.right) * 0.5, (btn_rot.top + btn_rot.bottom) * 0.5, 7.5, rgba(235, 235, 245, op));
        d2d.draw_button_alpha(
            btn_open,
            7.0,
            if btn_open.contains(mx, my) { 1.0 } else { 0.0 },
            ButtonStyle::Default,
            "",
            FontKind::Small,
            op,
        );
        d2d.draw_icon_external((btn_open.left + btn_open.right) * 0.5, (btn_open.top + btn_open.bottom) * 0.5, 6.5, rgba(235, 235, 245, op));
        d2d.draw_button_alpha(
            btn_hide,
            7.0,
            if btn_hide.contains(mx, my) { 1.0 } else { 0.0 },
            ButtonStyle::Default,
            "",
            FontKind::Small,
            op,
        );
        d2d.draw_icon_close((btn_hide.left + btn_hide.right) * 0.5, (btn_hide.top + btn_hide.bottom) * 0.5, 6.2, rgba(235, 235, 245, op));
        if interactive {
            out.hit_zones.push((btn_rot, PillAction::Rotate));
            out.hit_zones.push((btn_open, PillAction::Restore));
            out.hit_zones.push((btn_hide, PillAction::Hide));
        }

        let cur_s = metadata::format_time(snap.pos_secs);
        let dur_s = metadata::format_time(snap.dur_secs);
        let sy = body.top + 64.0;
        d2d.draw_text(
            &cur_s,
            RectF::new(body.left + 14.0, sy - 9.0, body.left + 54.0, sy + 9.0),
            FontKind::Mono,
            rgba(160, 160, 172, op),
            HAlign::Left,
        );
        d2d.draw_text(
            &dur_s,
            RectF::new(body.right - 54.0, sy - 9.0, body.right - 14.0, sy + 9.0),
            FontKind::Mono,
            rgba(160, 160, 172, op),
            HAlign::Right,
        );

        out.seek_rect = RectF::new(body.left + 58.0, sy - 2.5, body.right - 58.0, sy + 2.5);
        out.seek_vertical = false;
        let seek_hit = RectF::new(out.seek_rect.left - 4.0, sy - 11.0, out.seek_rect.right + 4.0, sy + 11.0);
        d2d.fill_round_rect(out.seek_rect, 2.5, rgba(255, 255, 255, 0.14 * op));
        if frac > 0.002 {
            let fw = out.seek_rect.width() * frac;
            d2d.fill_round_rect(
                RectF::new(out.seek_rect.left, out.seek_rect.top, out.seek_rect.left + fw, out.seek_rect.bottom),
                2.5,
                rgba(250, 250, 250, op),
            );
            d2d.fill_circle(out.seek_rect.left + fw, sy, 4.5, rgba(255, 255, 255, op));
        }
        if interactive {
            out.hit_zones.push((seek_hit, PillAction::Seek));
        }

        let cx = (body.left + body.right) * 0.5;
        let tcx = cx + 30.0;
        let cy = body.bottom - 22.0;
        let step = seek_step_secs.round().clamp(1.0, 60.0) as u32;
        let lbl_back = format!("-{step}");
        let lbl_fwd = format!("+{step}");

        let b_seek_back = RectF::new(tcx - 84.0, cy - 13.0, tcx - 53.0, cy + 13.0);
        let b_prev = RectF::new(tcx - 48.0, cy - 13.0, tcx - 21.0, cy + 13.0);
        let b_play = RectF::new(tcx - 16.0, cy - 16.0, tcx + 16.0, cy + 16.0);
        let b_next = RectF::new(tcx + 21.0, cy - 13.0, tcx + 48.0, cy + 13.0);
        let b_seek_fwd = RectF::new(tcx + 53.0, cy - 13.0, tcx + 84.0, cy + 13.0);

        d2d.draw_button_alpha(b_seek_back, 9.0, if b_seek_back.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, &lbl_back, FontKind::Badge, op);
        d2d.draw_button_alpha(b_prev, 13.0, if b_prev.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, "", FontKind::Small, op);
        d2d.draw_icon_prev((b_prev.left + b_prev.right) * 0.5, cy, 6.2, rgba(240, 240, 248, op));
        d2d.draw_button_alpha(b_play, 16.0, if b_play.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Accent, "", FontKind::Small, op);
        if snap.is_playing {
            d2d.draw_icon_pause(tcx, cy, 6.5, rgba(10, 10, 14, op));
        } else {
            d2d.draw_icon_play(tcx, cy, 6.8, rgba(10, 10, 14, op));
        }
        d2d.draw_button_alpha(b_next, 13.0, if b_next.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, "", FontKind::Small, op);
        d2d.draw_icon_next((b_next.left + b_next.right) * 0.5, cy, 6.2, rgba(240, 240, 248, op));
        d2d.draw_button_alpha(b_seek_fwd, 9.0, if b_seek_fwd.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, &lbl_fwd, FontKind::Badge, op);
        if interactive {
            out.hit_zones.push((b_seek_back, PillAction::SeekBack));
            out.hit_zones.push((b_prev, PillAction::Prev));
            out.hit_zones.push((b_play, PillAction::PlayPause));
            out.hit_zones.push((b_next, PillAction::Next));
            out.hit_zones.push((b_seek_fwd, PillAction::SeekFwd));
        }

        // Регулятор громкости слева снизу
        draw_pill_volume(
            d2d,
            snap,
            out,
            body.left + 12.0,
            body.left + 122.0,
            cy,
            op,
            interactive,
        );
    }
}

fn render_vertical_pill(
    d2d: &D2DContext,
    snap: &PillSnapshot,
    out: &mut PillRenderOutput,
    body: RectF,
    e_smooth: f32,
    content_op: f32,
    interactive: bool,
    cov_r: RectF,
    mx: f32,
    my: f32,
    dot_mode: bool,
    seek_step_secs: f32,
) {
    let cx = (body.left + body.right) * 0.5;
    let frac = if snap.dur_secs > 0.1 {
        (snap.pos_secs / snap.dur_secs).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // Компактный вертикальный дизайн: мини-эквалайзер + вертикальный столбик прогресса + быстрая Play/Pause
    if !dot_mode && e_smooth < 0.55 {
        let op = (1.0 - e_smooth / 0.55) * content_op;
        draw_mini_eq(d2d, cx - 11.8, cov_r.bottom + 18.0, snap, op);

        let bar_top = cov_r.bottom + 36.0;
        let bar_bot = body.bottom - 72.0;
        let vbar = RectF::new(cx - 2.5, bar_top, cx + 2.5, bar_bot);
        d2d.fill_round_rect(vbar, 2.5, rgba(255, 255, 255, 0.14 * op));
        if frac > 0.005 {
            let fh = (bar_bot - bar_top) * frac;
            d2d.fill_round_rect(
                RectF::new(cx - 2.5, bar_bot - fh, cx + 2.5, bar_bot),
                2.5,
                rgba(250, 250, 250, op),
            );
        }
        out.seek_rect = vbar;
        out.seek_vertical = true;
        if interactive {
            out.hit_zones.push((
                RectF::new(cx - 12.0, bar_top, cx + 12.0, bar_bot),
                PillAction::Seek,
            ));
        }

        let cur_s = metadata::format_time(snap.pos_secs);
        d2d.draw_text(
            &cur_s,
            RectF::new(body.left + 4.0, bar_bot + 5.0, body.right - 4.0, bar_bot + 21.0),
            FontKind::Mono,
            rgba(160, 160, 172, op),
            HAlign::Center,
        );

        let b_play = RectF::new(cx - 18.0, body.bottom - 46.0, cx + 18.0, body.bottom - 10.0);
        d2d.draw_button_alpha(
            b_play,
            18.0,
            if b_play.contains(mx, my) { 1.0 } else { 0.0 },
            ButtonStyle::Accent,
            "",
            FontKind::Small,
            op,
        );
        if snap.is_playing {
            d2d.draw_icon_pause(cx, body.bottom - 28.0, 6.8, rgba(10, 10, 14, op));
        } else {
            d2d.draw_icon_play(cx, body.bottom - 28.0, 7.2, rgba(10, 10, 14, op));
        }
        if interactive {
            out.hit_zones.push((b_play, PillAction::PlayPause));
        }
    }

    // Расширенный вертикальный дизайн: полноценная карточка трека
    if e_smooth > 0.25 {
        let op = ((e_smooth - 0.25) / 0.75).clamp(0.0, 1.0) * content_op;

        let btn_rot = RectF::new(body.left + 12.0, body.top + 10.0, body.left + 38.0, body.top + 34.0);
        let btn_open = RectF::new(body.right - 68.0, body.top + 10.0, body.right - 42.0, body.top + 34.0);
        let btn_hide = RectF::new(body.right - 38.0, body.top + 10.0, body.right - 12.0, body.top + 34.0);

        d2d.draw_button_alpha(btn_rot, 7.0, if btn_rot.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, "", FontKind::Small, op);
        d2d.draw_icon_rotate((btn_rot.left + btn_rot.right) * 0.5, (btn_rot.top + btn_rot.bottom) * 0.5, 7.5, rgba(235, 235, 245, op));
        d2d.draw_button_alpha(btn_open, 7.0, if btn_open.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, "", FontKind::Small, op);
        d2d.draw_icon_external((btn_open.left + btn_open.right) * 0.5, (btn_open.top + btn_open.bottom) * 0.5, 6.5, rgba(235, 235, 245, op));
        d2d.draw_button_alpha(btn_hide, 7.0, if btn_hide.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, "", FontKind::Small, op);
        d2d.draw_icon_close((btn_hide.left + btn_hide.right) * 0.5, (btn_hide.top + btn_hide.bottom) * 0.5, 6.2, rgba(235, 235, 245, op));
        if interactive {
            out.hit_zones.push((btn_rot, PillAction::Rotate));
            out.hit_zones.push((btn_open, PillAction::Restore));
            out.hit_zones.push((btn_hide, PillAction::Hide));
        }

        let title_str = if snap.title.is_empty() {
            "Derzan Sound"
        } else {
            snap.title.as_str()
        };
        let sub_str = if snap.artist.is_empty() {
            if snap.is_en { "Local library" } else { "Локальная медиатека" }
        } else {
            snap.artist.as_str()
        };

        let ty = cov_r.bottom + 12.0;
        d2d.draw_text(
            title_str,
            RectF::new(body.left + 14.0, ty, body.right - 14.0, ty + 20.0),
            FontKind::SemiBold,
            rgba(250, 250, 250, op),
            HAlign::Center,
        );
        d2d.draw_text(
            sub_str,
            RectF::new(body.left + 14.0, ty + 20.0, body.right - 14.0, ty + 36.0),
            FontKind::Small,
            rgba(160, 160, 172, op),
            HAlign::Center,
        );

        let sy = ty + 52.0;
        out.seek_rect = RectF::new(body.left + 16.0, sy - 2.5, body.right - 16.0, sy + 2.5);
        out.seek_vertical = false;
        let seek_hit = RectF::new(out.seek_rect.left - 4.0, sy - 11.0, out.seek_rect.right + 4.0, sy + 11.0);
        d2d.fill_round_rect(out.seek_rect, 2.5, rgba(255, 255, 255, 0.14 * op));
        if frac > 0.002 {
            let fw = out.seek_rect.width() * frac;
            d2d.fill_round_rect(
                RectF::new(out.seek_rect.left, out.seek_rect.top, out.seek_rect.left + fw, out.seek_rect.bottom),
                2.5,
                rgba(250, 250, 250, op),
            );
            d2d.fill_circle(out.seek_rect.left + fw, sy, 4.5, rgba(255, 255, 255, op));
        }
        if interactive {
            out.hit_zones.push((seek_hit, PillAction::Seek));
        }

        let cur_s = metadata::format_time(snap.pos_secs);
        let dur_s = metadata::format_time(snap.dur_secs);
        d2d.draw_text(
            &cur_s,
            RectF::new(body.left + 16.0, sy + 7.0, body.left + 64.0, sy + 23.0),
            FontKind::Mono,
            rgba(160, 160, 172, op),
            HAlign::Left,
        );
        d2d.draw_text(
            &dur_s,
            RectF::new(body.right - 64.0, sy + 7.0, body.right - 16.0, sy + 23.0),
            FontKind::Mono,
            rgba(160, 160, 172, op),
            HAlign::Right,
        );

        let cy = sy + 44.0;
        let step = seek_step_secs.round().clamp(1.0, 60.0) as u32;
        let lbl_back = format!("-{step}");
        let lbl_fwd = format!("+{step}");

        let b_seek_back = RectF::new(cx - 84.0, cy - 13.0, cx - 52.0, cy + 13.0);
        let b_prev = RectF::new(cx - 48.0, cy - 14.0, cx - 21.0, cy + 14.0);
        let b_play = RectF::new(cx - 17.0, cy - 17.0, cx + 17.0, cy + 17.0);
        let b_next = RectF::new(cx + 21.0, cy - 14.0, cx + 48.0, cy + 14.0);
        let b_seek_fwd = RectF::new(cx + 52.0, cy - 13.0, cx + 84.0, cy + 13.0);

        d2d.draw_button_alpha(b_seek_back, 9.0, if b_seek_back.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, &lbl_back, FontKind::Badge, op);
        d2d.draw_button_alpha(b_prev, 14.0, if b_prev.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, "", FontKind::Small, op);
        d2d.draw_icon_prev((b_prev.left + b_prev.right) * 0.5, cy, 6.2, rgba(240, 240, 248, op));
        d2d.draw_button_alpha(b_play, 17.0, if b_play.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Accent, "", FontKind::Small, op);
        if snap.is_playing {
            d2d.draw_icon_pause(cx, cy, 6.6, rgba(10, 10, 14, op));
        } else {
            d2d.draw_icon_play(cx, cy, 7.0, rgba(10, 10, 14, op));
        }
        d2d.draw_button_alpha(b_next, 14.0, if b_next.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, "", FontKind::Small, op);
        d2d.draw_icon_next((b_next.left + b_next.right) * 0.5, cy, 6.2, rgba(240, 240, 248, op));
        d2d.draw_button_alpha(b_seek_fwd, 9.0, if b_seek_fwd.contains(mx, my) { 1.0 } else { 0.0 }, ButtonStyle::Default, &lbl_fwd, FontKind::Badge, op);
        if interactive {
            out.hit_zones.push((b_seek_back, PillAction::SeekBack));
            out.hit_zones.push((b_prev, PillAction::Prev));
            out.hit_zones.push((b_play, PillAction::PlayPause));
            out.hit_zones.push((b_next, PillAction::Next));
            out.hit_zones.push((b_seek_fwd, PillAction::SeekFwd));
        }

        // Регулятор громкости под кнопками управления
        draw_pill_volume(
            d2d,
            snap,
            out,
            body.left + 16.0,
            body.right - 16.0,
            cy + 32.0,
            op,
            interactive,
        );

        draw_mini_eq(d2d, cx - 11.8, body.bottom - 16.0, snap, op);
    }
}

fn draw_pill_volume(
    d2d: &D2DContext,
    snap: &PillSnapshot,
    out: &mut PillRenderOutput,
    left: f32,
    right: f32,
    cy: f32,
    op: f32,
    interactive: bool,
) {
    let vol = snap.volume.clamp(0.0, 1.0);
    d2d.draw_icon_volume(left + 7.5, cy, 6.8, vol, rgba(210, 210, 224, op));
    let pct = format!("{}%", (vol * 100.0).round() as u32);
    d2d.draw_text(
        &pct,
        RectF::new(right - 32.0, cy - 8.0, right, cy + 8.0),
        FontKind::Mono,
        rgba(160, 160, 172, op),
        HAlign::Right,
    );
    let bar_l = left + 20.0;
    let bar_r = (right - 36.0).max(bar_l + 20.0);
    out.vol_rect = RectF::new(bar_l, cy - 2.0, bar_r, cy + 2.0);
    d2d.fill_round_rect(out.vol_rect, 2.0, rgba(255, 255, 255, 0.14 * op));
    if vol > 0.005 {
        let vw = out.vol_rect.width() * vol;
        d2d.fill_round_rect(
            RectF::new(bar_l, cy - 2.0, bar_l + vw, cy + 2.0),
            2.0,
            rgba(250, 250, 250, op),
        );
        d2d.fill_circle(bar_l + vw, cy, 4.0, rgba(255, 255, 255, op));
    }
    if interactive {
        out.hit_zones.push((
            RectF::new(bar_l, cy - 9.0, bar_r, cy + 9.0),
            PillAction::Volume,
        ));
    }
}

fn draw_mini_eq(d2d: &D2DContext, x: f32, cy: f32, snap: &PillSnapshot, op: f32) {
    const MINI_BAND_IDX: [usize; 5] = [1, 5, 10, 15, 20];
    for (i, &band_idx) in MINI_BAND_IDX.iter().enumerate() {
        let v = if snap.is_playing {
            snap.bars[i].clamp(0.10, 1.0)
        } else {
            0.16
        };
        let bh = (v * 18.0).max(3.5);
        let bx = x + i as f32 * 5.2;
        let col = if snap.eq_cover_color {
            let [r, g, b] = snap.eq_colors[band_idx];
            lerp_color(rgba(r, g, b, 0.45 * op), rgba(r, g, b, op), v)
        } else {
            lerp_color(rgba(180, 180, 195, 0.55 * op), rgba(250, 250, 250, op), v)
        };
        d2d.fill_round_rect(
            RectF::new(bx, cy - bh * 0.5, bx + 2.8, cy + bh * 0.5),
            1.4,
            col,
        );
    }
}

fn draw_wide_pill_eq(d2d: &D2DContext, rect: RectF, snap: &PillSnapshot, op: f32, swap_e: f32) {
    let w = rect.width();
    if w <= 16.0 {
        return;
    }
    let n = ((w / 7.5).floor() as usize).clamp(10, RADIAL_BARS);
    let cy = (rect.top + rect.bottom) * 0.5;
    let max_h = (rect.height() - 6.0).clamp(16.0, 46.0);
    let pitch = w / n as f32;
    let bar_w = (pitch * 0.54).clamp(2.4, 4.6);
    for i in 0..n {
        let spec_idx = (i * RADIAL_BARS / n).min(RADIAL_BARS - 1);
        let v = if snap.is_playing {
            snap.spectrum[spec_idx].clamp(0.06, 1.0)
        } else {
            0.14
        };
        let bh = (v * max_h * (0.35 + 0.65 * swap_e)).max(3.5);
        let bx = rect.left + i as f32 * pitch + (pitch - bar_w) * 0.5;
        let col = if snap.eq_cover_color {
            let [r, g, b] = snap.eq_colors[spec_idx];
            lerp_color(rgba(r, g, b, 0.45 * op), rgba(r, g, b, op), v)
        } else {
            lerp_color(rgba(180, 182, 198, 0.55 * op), rgba(252, 252, 255, op), v)
        };
        d2d.fill_round_rect(
            RectF::new(bx, cy - bh * 0.5, bx + bar_w, cy + bh * 0.5),
            bar_w * 0.5,
            col,
        );
    }
}

fn draw_dot_progress_ring(
    d2d: &D2DContext,
    cx: f32,
    cy: f32,
    r: f32,
    width: f32,
    frac: f32,
    col: [u8; 3],
    op: f32,
) {
    if frac <= 0.003 || op <= 0.01 || r <= 2.0 {
        return;
    }
    let f = frac.clamp(0.0, 1.0);
    let segs = ((f * 72.0).ceil() as usize).clamp(2, 72);
    let mut pts = Vec::with_capacity(segs + 1);
    for i in 0..=segs {
        let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * f * (i as f32 / segs as f32);
        pts.push((cx + a.cos() * r, cy + a.sin() * r));
    }
    d2d.draw_polyline(&pts, rgba(col[0], col[1], col[2], 0.96 * op), width);
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}
