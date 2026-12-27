use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use windows::Win32::Graphics::Direct2D::{Common::D2D1_COLOR_F, ID2D1Bitmap};
use windows_sys::Win32::Foundation::{
    GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EndPaint,
    GetDC, InvalidateRect, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::{
    EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows_sys::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcess, GetCurrentThreadId,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END,
    VK_ESCAPE, VK_F2, VK_HOME, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    SHBrowseForFolderW, SHGetPathFromIDListW, Shell_NotifyIconW, BIF_NEWDIALOGSTYLE,
    BIF_RETURNONLYFSDIRS, BROWSEINFOW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, BringWindowToTop, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GetClientRect, GetForegroundWindow,
    GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowThreadProcessId, KillTimer,
    LoadCursorW, LoadImageW, PeekMessageW, PostMessageW, PostQuitMessage,
    RegisterClassExW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, TrackPopupMenu, TranslateMessage, CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW,
    GWLP_USERDATA, HWND_NOTOPMOST, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_IBEAM, IMAGE_ICON,
    LR_DEFAULTSIZE, LR_SHARED, MF_SEPARATOR, MF_STRING, MINMAXINFO, MSG,
    PM_REMOVE, SM_CXSCREEN, SM_CYSCREEN, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_CAPTURECHANGED,
    WM_CHAR, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE,
    WM_PAINT, WM_RBUTTONUP, WM_SETCURSOR, WM_SIZE, WM_TIMER, WM_USER, WNDCLASSEXW,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

const QS_ALLINPUT_FLAG: u32 = 0x04FF;
const GWL_EXSTYLE_IDX: i32 = -20;
const WS_EX_LAYERED_FLAG: i32 = 0x0008_0000;
const LWA_ALPHA_FLAG: u32 = 0x0000_0002;

#[link(name = "user32")]
extern "system" {
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    fn GetCursorPos(lp_point: *mut POINT) -> i32;
    fn ScreenToClient(hwnd: HWND, lp_point: *mut POINT) -> i32;
    fn ClientToScreen(hwnd: HWND, lp_point: *mut POINT) -> i32;
    fn IsIconic(hwnd: HWND) -> i32;
    fn UpdateWindow(hwnd: HWND) -> i32;
    fn GetWindowLongW(hwnd: HWND, n_index: i32) -> i32;
    fn SetWindowLongW(hwnd: HWND, n_index: i32, dw_new_long: i32) -> i32;
    fn SetLayeredWindowAttributes(hwnd: HWND, cr_key: u32, b_alpha: u8, dw_flags: u32) -> i32;
    fn MsgWaitForMultipleObjects(
        n_count: u32,
        p_handles: *const isize,
        f_wait_all: i32,
        dw_milliseconds: u32,
        dw_wake_mask: u32,
    ) -> u32;
    fn GetWindowRect(hwnd: HWND, lp_rect: *mut RECT) -> i32;
    fn SetWindowTextW(hwnd: HWND, lp_string: *const u16) -> i32;
    fn IsWindow(hwnd: HWND) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoTaskMemFree(pv: *mut core::ffi::c_void);
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmGetWindowAttribute(hwnd: HWND, attr: u32, val: *mut core::ffi::c_void, sz: u32) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(
        lp_mutex_attributes: *const core::ffi::c_void,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> *mut core::ffi::c_void;
}

#[link(name = "winmm")]
extern "system" {
    fn timeBeginPeriod(u_period: u32) -> u32;
    fn timeEndPeriod(u_period: u32) -> u32;
}

#[repr(C)]
#[allow(non_snake_case)]
struct OPENFILENAMEW {
    lStructSize: u32,
    hwndOwner: HWND,
    hInstance: HINSTANCE,
    lpstrFilter: *const u16,
    lpstrCustomFilter: *mut u16,
    nMaxCustFilter: u32,
    nFilterIndex: u32,
    lpstrFile: *mut u16,
    nMaxFile: u32,
    lpstrFileTitle: *mut u16,
    nMaxFileTitle: u32,
    lpstrInitialDir: *const u16,
    lpstrTitle: *const u16,
    Flags: u32,
    nFileOffset: u16,
    nFileExtension: u16,
    lpstrDefExt: *const u16,
    lCustData: isize,
    lpfnHook: isize,
    lpTemplateName: *const u16,
    pvReserved: *mut core::ffi::c_void,
    dwReserved: u32,
    FlagsEx: u32,
}

#[repr(C)]
#[allow(non_snake_case)]
struct CHOOSECOLORW {
    lStructSize: u32,
    hwndOwner: HWND,
    hInstance: HWND,
    rgbResult: u32,
    lpCustColors: *mut u32,
    Flags: u32,
    lCustData: isize,
    lpfnHook: isize,
    lpTemplateName: *const u16,
}

#[link(name = "comdlg32")]
extern "system" {
    fn GetOpenFileNameW(lpofn: *mut OPENFILENAMEW) -> i32;
    fn ChooseColorW(lpcc: *mut CHOOSECOLORW) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: HWND,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

use crate::audio::{AudioEngine, BANDS};
use crate::d2d::{
    lerp_color, rgb, rgba, with_alpha_helper, ButtonStyle, D2DContext, FontKind, HAlign, RectF,
    COLOR_BG_HEADER, COLOR_BORDER, COLOR_BORDER_LIGHT, COLOR_CARD_ACTIVE_BOT,
    COLOR_CARD_ACTIVE_TOP, COLOR_CARD_BOT, COLOR_CARD_HOVER_BOT, COLOR_CARD_HOVER_TOP,
    COLOR_CARD_TOP, COLOR_FAINT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHT_HOVER, COLOR_MUTED,
    COLOR_SECONDARY, COLOR_TEXT,
};
use crate::lyrics::{self, LyricsData};
use crate::metadata::{self, TrackMeta};
use crate::morph::{rect_to_screen, MorphDir, MorphOverlay, MorphParams};
use crate::onboarding;
use crate::online;
use crate::studio;
use crate::pill::{
    pill_dimensions, render_pill_card, DotPulseStyle, LightFillMode, PillAction, PillRenderInput,
    PillSnapshot, PillWindow, PILL_CMD_BOOK_SCROLL, PILL_CMD_BOOK_TOGGLE, PILL_CMD_HIDE,
    PILL_CMD_LAYOUT_CHANGED, PILL_CMD_NEXT, PILL_CMD_PLAY_PAUSE, PILL_CMD_PLAY_TRACK_IDX,
    PILL_CMD_PREV, PILL_CMD_RESTORE, PILL_CMD_SCRUB_STATE, PILL_CMD_SEEK_HOLD_END,
    PILL_CMD_SEEK_HOLD_START, PILL_CMD_SEEK_PERMILLE, PILL_CMD_VOLUME_PERMILLE, PILL_CMD_WAKE,
    WM_APP_PILL_CMD,
};
use crate::sync::{self, SyncEvent};
use crate::updater;

const CLASS_NAME: &str = "DerzanSoundNativeWindow";
const WINDOW_TITLE: &str = "Derzan Sound";

static GLOBAL_IS_EN: AtomicBool = AtomicBool::new(false);

pub fn is_en_global() -> bool {
    GLOBAL_IS_EN.load(Ordering::Relaxed)
}

pub fn set_en_global(en: bool) {
    GLOBAL_IS_EN.store(en, Ordering::Relaxed);
}

pub fn display_artist<'a>(artist: &'a str, is_en: bool) -> &'a str {
    let tr = artist.trim();
    if tr.is_empty() || tr == "Неизвестный исполнитель" || tr == "Unknown Artist" {
        if is_en {
            "Unknown Artist"
        } else {
            "Неизвестный исполнитель"
        }
    } else {
        artist
    }
}
const TOPBAR_H: f32 = 58.0;
const LEFT_PANEL_W: f32 = 334.0;
const ROW_H: f32 = 56.0;
const ROW_GAP: f32 = 6.0;
const LYRIC_ROW_H: f32 = 62.0;
const WM_APP_COVER: u32 = WM_USER + 31;
const WM_APP_LYRICS: u32 = WM_USER + 32;
const WM_APP_TRAY: u32 = WM_USER + 33;
const WM_APP_THUMB: u32 = WM_USER + 35;
const WM_APP_ONLINE: u32 = WM_USER + 36;
const WM_APP_SYNC: u32 = WM_USER + 37;
const WM_APP_UPDATE: u32 = WM_USER + 38;
const ANIM_TIMER_ID: usize = 1;
const RAM_TIMER_ID: usize = 2;
const GROUP_MENU_BASE: usize = 2000;
const TRACK_MENU_LYRICS: usize = 2997;
const TRACK_MENU_DELETE: usize = 2998;
const GROUP_MENU_NEW: usize = 2999;

const TRAY_CMD_OPEN: usize = 1001;
const TRAY_CMD_PLAY_PAUSE: usize = 1002;
const TRAY_CMD_NEXT: usize = 1003;
const TRAY_CMD_TOGGLE_PILL: usize = 1004;
const TRAY_CMD_EXIT: usize = 1005;

static OVER_CLICKABLE: AtomicBool = AtomicBool::new(false);
static OVER_TEXT_INPUT: AtomicBool = AtomicBool::new(false);
static MOUSE_X: AtomicI32 = AtomicI32::new(-1);
static MOUSE_Y: AtomicI32 = AtomicI32::new(-1);

pub fn init_dpi() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(-4); // PER_MONITOR_AWARE_V2
    }
}

pub fn check_single_instance() -> bool {
    let name = wide("Local\\DerzanSoundNativeMutex");
    unsafe {
        let _ = CreateMutexW(ptr::null(), 0, name.as_ptr());
        GetLastError() == 183
    }
}

pub fn activate_existing() -> bool {
    let class = wide(CLASS_NAME);
    let title = wide(WINDOW_TITLE);
    unsafe {
        let mut hwnd = FindWindowW(class.as_ptr(), title.as_ptr());
        if hwnd.is_null() {
            hwnd = FindWindowW(class.as_ptr(), ptr::null());
        }
        if !hwnd.is_null() {
            PostMessageW(hwnd, WM_APP_PILL_CMD, PILL_CMD_RESTORE, 0);
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            }
            let cur_thread = GetCurrentThreadId();
            let target_thread = GetWindowThreadProcessId(hwnd, ptr::null_mut());
            if cur_thread != target_thread && target_thread != 0 {
                AttachThreadInput(cur_thread, target_thread, 1);
            }
            SetForegroundWindow(hwnd);
            BringWindowToTop(hwnd);
            if cur_thread != target_thread && target_thread != 0 {
                AttachThreadInput(cur_thread, target_thread, 0);
            }
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum EqColorMode {
    Monochrome,
    Auto,
    Cover,
    CustomBrush,
}

impl Default for EqColorMode {
    fn default() -> Self {
        Self::Monochrome
    }
}

fn default_eq_custom_colors() -> Vec<[u8; 3]> {
    (0..BANDS)
        .map(|i| {
            let hue = (i as f32 / BANDS as f32) * 300.0;
            hsl_to_rgb(hue, 0.88, 0.62)
        })
        .collect()
}

fn hsl_to_rgb(h_deg: f32, s: f32, l: f32) -> [u8; 3] {
    let h = h_deg.rem_euclid(360.0) / 60.0;
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h % 2.0 - 1.0).abs());
    let m = l - c * 0.5;
    let (r1, g1, b1) = match h as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((g1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((b1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct TextCursor {
    pub pos: usize,
    pub anchor: Option<usize>,
    pub scroll_x: f32,
}

impl TextCursor {
    fn byte_idx(buf: &str, char_idx: usize) -> usize {
        buf.char_indices()
            .nth(char_idx)
            .map(|(b, _)| b)
            .unwrap_or(buf.len())
    }

    pub fn clamp(&mut self, buf: &str) {
        let len = buf.chars().count();
        self.pos = self.pos.min(len);
        if let Some(a) = self.anchor {
            if a.min(len) == self.pos {
                self.anchor = None;
            } else {
                self.anchor = Some(a.min(len));
            }
        }
    }

    pub fn selection_range(&self, buf: &str) -> Option<(usize, usize)> {
        let len = buf.chars().count();
        let a = self.anchor?.min(len);
        let p = self.pos.min(len);
        if a == p {
            None
        } else {
            Some((a.min(p), a.max(p)))
        }
    }

    pub fn selected_text(&self, buf: &str) -> Option<String> {
        let (s, e) = self.selection_range(buf)?;
        let sb = Self::byte_idx(buf, s);
        let eb = Self::byte_idx(buf, e);
        Some(buf[sb..eb].to_string())
    }

    pub fn delete_selection(&mut self, buf: &mut String) -> bool {
        self.clamp(buf);
        let Some((s, e)) = self.selection_range(buf) else {
            return false;
        };
        let sb = Self::byte_idx(buf, s);
        let eb = Self::byte_idx(buf, e);
        buf.replace_range(sb..eb, "");
        self.pos = s;
        self.anchor = None;
        true
    }

    pub fn insert_char(&mut self, buf: &mut String, ch: char, max_chars: usize) {
        self.delete_selection(buf);
        if buf.chars().count() >= max_chars {
            return;
        }
        let b = Self::byte_idx(buf, self.pos);
        buf.insert(b, ch);
        self.pos += 1;
        self.anchor = None;
    }

    pub fn insert_str(&mut self, buf: &mut String, s: &str, max_chars: usize) {
        self.delete_selection(buf);
        for ch in s.chars() {
            if ch == '\r' || ch == '\n' {
                continue;
            }
            if buf.chars().count() >= max_chars {
                break;
            }
            let b = Self::byte_idx(buf, self.pos);
            buf.insert(b, ch);
            self.pos += 1;
        }
        self.anchor = None;
    }

    fn prev_word_pos(buf: &str, pos: usize) -> usize {
        let chars: Vec<char> = buf.chars().collect();
        let mut p = pos.min(chars.len());
        while p > 0 && chars[p - 1].is_whitespace() {
            p -= 1;
        }
        while p > 0 && !chars[p - 1].is_whitespace() {
            p -= 1;
        }
        p
    }

    fn next_word_pos(buf: &str, pos: usize) -> usize {
        let chars: Vec<char> = buf.chars().collect();
        let mut p = pos.min(chars.len());
        let len = chars.len();
        while p < len && !chars[p].is_whitespace() {
            p += 1;
        }
        while p < len && chars[p].is_whitespace() {
            p += 1;
        }
        p
    }

    pub fn backspace(&mut self, buf: &mut String, ctrl: bool) -> bool {
        if self.delete_selection(buf) {
            return true;
        }
        self.clamp(buf);
        if self.pos == 0 {
            return false;
        }
        let target = if ctrl {
            Self::prev_word_pos(buf, self.pos)
        } else {
            self.pos - 1
        };
        let sb = Self::byte_idx(buf, target);
        let eb = Self::byte_idx(buf, self.pos);
        buf.replace_range(sb..eb, "");
        self.pos = target;
        self.anchor = None;
        true
    }

    pub fn delete(&mut self, buf: &mut String, ctrl: bool) -> bool {
        if self.delete_selection(buf) {
            return true;
        }
        self.clamp(buf);
        let len = buf.chars().count();
        if self.pos >= len {
            return false;
        }
        let target = if ctrl {
            Self::next_word_pos(buf, self.pos)
        } else {
            self.pos + 1
        };
        let sb = Self::byte_idx(buf, self.pos);
        let eb = Self::byte_idx(buf, target);
        buf.replace_range(sb..eb, "");
        self.anchor = None;
        true
    }

    pub fn move_left(&mut self, buf: &str, shift: bool, ctrl: bool) {
        self.clamp(buf);
        if !shift {
            if let Some((s, _)) = self.selection_range(buf) {
                self.pos = s;
                self.anchor = None;
                return;
            }
        } else if self.anchor.is_none() {
            self.anchor = Some(self.pos);
        }
        self.pos = if ctrl {
            Self::prev_word_pos(buf, self.pos)
        } else {
            self.pos.saturating_sub(1)
        };
        if !shift || self.anchor == Some(self.pos) {
            self.anchor = None;
        }
    }

    pub fn move_right(&mut self, buf: &str, shift: bool, ctrl: bool) {
        self.clamp(buf);
        let len = buf.chars().count();
        if !shift {
            if let Some((_, e)) = self.selection_range(buf) {
                self.pos = e;
                self.anchor = None;
                return;
            }
        } else if self.anchor.is_none() {
            self.anchor = Some(self.pos);
        }
        self.pos = if ctrl {
            Self::next_word_pos(buf, self.pos)
        } else {
            (self.pos + 1).min(len)
        };
        if !shift || self.anchor == Some(self.pos) {
            self.anchor = None;
        }
    }

    pub fn move_home(&mut self, buf: &str, shift: bool) {
        self.clamp(buf);
        if shift && self.anchor.is_none() {
            self.anchor = Some(self.pos);
        }
        self.pos = 0;
        if !shift || self.anchor == Some(0) {
            self.anchor = None;
        }
    }

    pub fn move_end(&mut self, buf: &str, shift: bool) {
        self.clamp(buf);
        let len = buf.chars().count();
        if shift && self.anchor.is_none() {
            self.anchor = Some(self.pos);
        }
        self.pos = len;
        if !shift || self.anchor == Some(len) {
            self.anchor = None;
        }
    }

    pub fn select_all(&mut self, buf: &str) {
        let len = buf.chars().count();
        self.anchor = if len > 0 { Some(0) } else { None };
        self.pos = len;
    }

    pub fn set_from_click_x(&mut self, d2d: &D2DContext, buf: &str, font: FontKind, rel_x: f32) {
        let len = buf.chars().count();
        if len == 0 || rel_x <= 0.0 {
            self.pos = 0;
            self.anchor = None;
            return;
        }
        let mut best_idx = len;
        let mut best_dist = f32::MAX;
        for idx in 0..=len {
            let b = Self::byte_idx(buf, idx);
            let w = d2d.measure_text_width(&buf[..b], font);
            let d = (w - rel_x).abs();
            if d < best_dist {
                best_dist = d;
                best_idx = idx;
            }
        }
        self.pos = best_idx;
        self.anchor = None;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum RepeatMode {
    All,
    One,
    Off,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RightTab {
    Library,
    Groups,
    Flow,
    Lyrics,
    Settings,
    Online,
}

impl RightTab {
    fn index(self) -> f32 {
        match self {
            Self::Library => 0.0,
            Self::Groups => 1.0,
            Self::Flow => 2.0,
            Self::Lyrics => 3.0,
            Self::Settings => 4.0,
            Self::Online => 4.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsRoom {
    Pill,
    Dot,
    Playback,
    Customization,
}

impl SettingsRoom {
    fn index(self) -> f32 {
        match self {
            Self::Pill => 0.0,
            Self::Dot => 1.0,
            Self::Playback => 2.0,
            Self::Customization => 3.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlowMood {
    Mix,
    Favorites,
    Forgotten,
    Discovery,
}

impl FlowMood {
    fn index(self) -> f32 {
        match self {
            Self::Mix => 0.0,
            Self::Favorites => 1.0,
            Self::Forgotten => 2.0,
            Self::Discovery => 3.0,
        }
    }

    fn label(self, is_en: bool) -> &'static str {
        match self {
            Self::Mix => if is_en { "Mix" } else { "Микс" },
            Self::Favorites => if is_en { "Favorites" } else { "Любимые" },
            Self::Forgotten => if is_en { "Forgotten" } else { "Забытые" },
            Self::Discovery => if is_en { "Discovery" } else { "Открытия" },
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum AppLanguage {
    Ru,
    En,
}

impl Default for AppLanguage {
    fn default() -> Self {
        Self::Ru
    }
}

impl AppLanguage {
    pub(crate) fn is_en(self) -> bool {
        matches!(self, Self::En)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct TrackGroup {
    id: u64,
    name: String,
    avatar_path: Option<String>,
    tracks: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AppState {
    library_dir: String,
    last_track: Option<String>,
    volume: f32,
    shuffle: bool,
    repeat: RepeatMode,
    groups: Vec<TrackGroup>,
    next_group_id: u64,
    play_counts: HashMap<String, u32>,
    skip_counts: HashMap<String, u32>,
    liked_tracks: HashSet<String>,
    pill_x: Option<f32>,
    pill_y: Option<f32>,
    pill_vertical: bool,
    pill_dot_mode: bool,
    pill_dot_size: f32,
    pill_dot_double_tap_pause: bool,
    seek_step_secs: f32,
    translucency_enabled: bool,
    translucency_pct: f32,
    pill_dot_pulse_level: f32,
    pill_dot_pulse_style: DotPulseStyle,
    pulse_sharp_enabled: bool,
    pulse_sharpness: f32,
    pill_compact_big_lyrics: bool,
    #[serde(default)]
    pill_compact_eq_mode: bool,
    #[serde(default)]
    pill_eq_cover_color: bool,
    pill_title_intro_secs: f32,
    pill_light_fill: f32,
    pill_light_fill_mode: LightFillMode,
    pill_smooth_subtitles: bool,
    pill_subtitle_dir: u8,
    pill_compact_w: f32,
    pill_compact_h: f32,
    #[serde(default = "default_dot_ring_color")]
    pill_dot_ring_color: [u8; 3],
    crossfade_secs: f32,
    pub language: AppLanguage,
    pub onboarding_done: bool,
    pub bg_color: [u8; 3],
    pub bg_image_path: Option<String>,
    pub bg_image_dim: f32,
    pub app_name: String,
    pub app_avatar_path: Option<String>,
    pub eq_bass_color: bool,
    pub bg_color_intensity: f32,
    pub bg_blur: f32,
    pub bg_tint_surfaces: bool,
    pub bg_fill_main: f32,
    pub bg_fill_pill_compact: f32,
    pub bg_fill_pill_expanded: f32,
    pub bg_fill_vpill_compact: f32,
    pub bg_fill_vpill_expanded: f32,
    pub eq_color_mode: EqColorMode,
    pub eq_bass_intensity: f32,
    pub eq_custom_colors: Vec<[u8; 3]>,
    #[serde(default)]
    pub asr_engine: sync::AsrEngine,
    #[serde(default)]
    pub vocal_filter: sync::VocalFilterMode,
    #[serde(default)]
    pub asr_fast_mode: bool,
}

fn default_dot_ring_color() -> [u8; 3] {
    [14, 14, 18]
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            library_dir: std::env::var("USERPROFILE").map(|p| format!("{p}\\Music")).unwrap_or_default(),
            last_track: None,
            volume: 0.78,
            shuffle: false,
            repeat: RepeatMode::All,
            groups: Vec::new(),
            next_group_id: 1,
            play_counts: HashMap::new(),
            skip_counts: HashMap::new(),
            liked_tracks: HashSet::new(),
            pill_x: None,
            pill_y: None,
            pill_vertical: false,
            pill_dot_mode: false,
            pill_dot_size: 20.0,
            pill_dot_double_tap_pause: true,
            seek_step_secs: 5.0,
            translucency_enabled: false,
            translucency_pct: 25.0,
            pill_dot_pulse_level: 0.65,
            pill_dot_pulse_style: DotPulseStyle::Glow,
            pulse_sharp_enabled: false,
            pulse_sharpness: 0.65,
            pill_compact_big_lyrics: true,
            pill_compact_eq_mode: false,
            pill_eq_cover_color: false,
            pill_title_intro_secs: 3.0,
            pill_light_fill: 0.35,
            pill_light_fill_mode: LightFillMode::Left,
            pill_smooth_subtitles: true,
            pill_subtitle_dir: 0,
            pill_compact_w: 382.0,
            pill_compact_h: 52.0,
            pill_dot_ring_color: default_dot_ring_color(),
            crossfade_secs: 0.0,
            language: AppLanguage::Ru,
            onboarding_done: false,
            bg_color: [9, 9, 11],
            bg_image_path: None,
            bg_image_dim: 0.52,
            app_name: "DERZAN SOUND".to_string(),
            app_avatar_path: None,
            eq_bass_color: false,
            bg_color_intensity: 1.0,
            bg_blur: 0.0,
            bg_tint_surfaces: false,
            bg_fill_main: 1.0,
            bg_fill_pill_compact: 0.85,
            bg_fill_pill_expanded: 0.90,
            bg_fill_vpill_compact: 0.85,
            bg_fill_vpill_expanded: 0.90,
            eq_color_mode: EqColorMode::Monochrome,
            eq_bass_intensity: 0.80,
            eq_custom_colors: default_eq_custom_colors(),
            asr_engine: sync::AsrEngine::TinyAsr,
            vocal_filter: sync::VocalFilterMode::Auto,
            asr_fast_mode: false,
        }
    }
}

fn state_file_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("DerzanSound").join("state.json")
}

fn parse_state_json(raw: &str) -> Option<AppState> {
    let mut st = serde_json::from_str::<AppState>(raw).ok()?;
    if !raw.contains("\"eq_color_mode\"") && st.eq_bass_color {
        st.eq_color_mode = EqColorMode::Cover;
    }
    if st.eq_custom_colors.len() != BANDS {
        st.eq_custom_colors = default_eq_custom_colors();
    }
    Some(st)
}

fn load_state() -> AppState {
    let p = state_file_path();
    if let Ok(raw) = fs::read_to_string(&p) {
        if let Some(st) = parse_state_json(&raw) {
            return st;
        }
    }
    let bak = p.with_extension("json.bak");
    if let Ok(raw) = fs::read_to_string(&bak) {
        if let Some(st) = parse_state_json(&raw) {
            return st;
        }
    }
    AppState::default()
}

fn save_state(st: &AppState) {
    let p = state_file_path();
    if let Some(parent) = p.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(json) = serde_json::to_string_pretty(st) else {
        return;
    };
    let tmp = p.with_extension("json.tmp");
    let bak = p.with_extension("json.bak");
    let wrote = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = fs::File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if wrote.is_err() {
        let _ = fs::remove_file(&tmp);
        return;
    }
    if p.exists() {
        let _ = fs::copy(&p, &bak);
    }
    if fs::rename(&tmp, &p).is_err() {
        let _ = fs::remove_file(&p);
        if fs::rename(&tmp, &p).is_err() {
            let _ = fs::write(&p, json.as_bytes());
            let _ = fs::remove_file(&tmp);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OnlineFilter {
    All,
    Catalog,
    SoundCloud,
    YouTube,
    Lyrics,
}

impl OnlineFilter {
    fn index(self) -> f32 {
        match self {
            OnlineFilter::All => 0.0,
            OnlineFilter::Catalog => 1.0,
            OnlineFilter::SoundCloud => 2.0,
            OnlineFilter::YouTube => 3.0,
            OnlineFilter::Lyrics => 4.0,
        }
    }
}

#[derive(Clone)]
pub(crate) enum HitAction {
    SearchBox,
    ClearSearch,
    PickFolder,
    Rescan,
    TabLibrary,
    TabGroups,
    TabFlow,
    TabLyrics,
    TabSettings,
    SetSettingsRoom(SettingsRoom),
    SetPillDotMode(bool),
    SetPillVertical(bool),
    SetPillDotSize(f32),
    SetPillDotDoubleTap(bool),
    SetSeekStep(f32),
    SetCrossfadeSecs(f32),
    SetTranslucencyEnabled(bool),
    SetTranslucencyPct(f32),
    SetDotPulseLevel(f32),
    SetDotPulseStyle(DotPulseStyle),
    SetPulseSharpEnabled(bool),
    SetPillCompactBigLyrics(bool),
    SetPillCompactEqMode(bool),
    SetPillEqCoverColor(bool),
    SetPillTitleIntroSecs(f32),
    SetPillLightFill(f32),
    SetPillLightFillMode(LightFillMode),
    SetPillSmoothSubtitles(bool),
    SetPillSubtitleDir(u8),
    SetPillCompactW(f32),
    SetPillCompactH(f32),
    SetPillDotRingColor([u8; 3]),
    PickCustomDotRingColor,
    ReplayPreviewIntro,
    TogglePreviewExpand,
    LaunchFloatingPill,
    OpenCreateGroup,
    GroupPickAvatar,
    GroupConfirmCreate,
    GroupCancelCreate,
    SelectGroup(u64),
    GroupBack,
    PlayGroup(u64),
    ChangeGroupAvatar(u64),
    DeleteGroup(u64),
    ToggleGroupPickMode,
    ToggleTrackInSelectedGroup(usize),
    RemoveTrackFromGroup(u64, String),
    TrackGroupMenu(usize),
    ToggleLikeCurrent,
    FlowToggleActive,
    FlowRebuild,
    FlowSetMood(FlowMood),
    FlowCycleSource,
    FlowPlayQueueTrack(usize),
    Prev,
    PlayPause,
    Next,
    SeekBackHold,
    SeekFwdHold,
    ToggleShuffle,
    CycleRepeat,
    ToggleMute,
    PlayIndex(usize),
    SeekTo(f32),
    OpenOnlineSearch,
    OnlineSearchBox,
    OnlineDoSearch,
    OnlineClearSearch,
    OnlineTogglePlay(String),
    OnlineStopPreview,
    OnlineDownload(String),
    OnlineSelectLrc(usize),
    OnlineClearSelectedLrc,
    OnlineAttachLrcCurrent(usize),
    OnlineSetFilter(OnlineFilter),
    OnlineQuickQuery(String),
    FindLyricsForCurrent,
    RetryAutoLyrics,
    DeleteCurrentLyrics,
    LyricsShift(f32),
    LyricsAlignNow,
    LyricsToggleTapSync,
    LyricsTapMarkNow,
    LyricsTapUndo,
    LyricsTapSave,
    LyricsAutoSync,
    LyricsAddLine,
    LyricsEditLine(usize),
    LyricsSaveEdit,
    LyricsCancelEdit,
    LyricsDeleteLine(usize),
    LyricsSetStudioMode(bool),
    StudioToggleLoop,
    StudioToggleAutoFollow,
    StudioToggleSnap,
    StudioSetEditMode(studio::StudioEditMode),
    StudioUndo,
    StudioZoom(f32),
    StudioAddLineAtPlayhead,
    StudioNudgeSelected(f32),
    StudioSnapSelectedToPlayhead,
    StudioDeleteSelected,
    StudioDistributeUnsynced,
    StudioAdjustHold(f32),
    StudioResetHold,
    OnlineModeSearch,
    OnlineModeImport,
    ImportUrlBox,
    ImportPasteUrl,
    ImportClearUrl,
    ImportFetchList,
    ImportDownloadAll,
    ImportStopAll,
    ImportDownloadOne(usize),
    DeleteTrack(usize),
    ConfirmDeleteTrack,
    CancelDeleteTrack,
    DeleteModalNoop,
    OnboardingSetLang(AppLanguage),
    OnboardingNext,
    OnboardingBack,
    OnboardingFinish,
    OnboardingImport(online::ImportPlatform),
    OnboardingOnlineSearch,
    OnboardingPickFolder,
    SetAppLanguage(AppLanguage),
    ReplayOnboarding,
    SetBgColor([u8; 3]),
    PickCustomBgColor,
    PickBgImage,
    ClearBgImage,
    AppNameBox,
    ResetAppName,
    PickAppAvatar,
    ClearAppAvatar,
    GroupNameBox,
    LyricEditBox,
    SetBgTintSurfaces(bool),
    SetEqColorMode(EqColorMode),
    SetEqBrushColor([u8; 3]),
    PickCustomEqBrushColor,
    ResetEqCustomColors,
    OpenFeedbackModal,
    CloseFeedbackModal,
    FeedbackSetKind(u8),
    FeedbackFocusTitle,
    FeedbackFocusBody,
    FeedbackAttachPhoto,
    FeedbackRemovePhoto(usize),
    FeedbackToggleSysInfo,
    FeedbackSubmit,
    FeedbackOpenPhotoFolder,
    FeedbackModalNoop,
    CheckForUpdates,
    InstallUpdate,
    SetAsrEngine(sync::AsrEngine),
    SetVocalFilter(sync::VocalFilterMode),
    SetAsrFastMode(bool),
}

enum FeedbackThumb {
    Pending,
    Loaded(ID2D1Bitmap),
    Failed,
}

struct DeletingTrackAnim {
    path: PathBuf,
    progress: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PreviewSlider {
    Seek,
    Volume,
}

pub(crate) struct HoverSlot {
    id: u64,
    weight: f32,
    seen: bool,
}

struct CoverMsg {
    path: PathBuf,
    decoded: Option<(u32, u32, Vec<u8>)>,
}

struct ThumbMsg {
    path: PathBuf,
    decoded: Option<(u32, u32, Vec<u8>)>,
}

struct LyricsMsg {
    path: PathBuf,
    data: Option<LyricsData>,
}

pub(crate) struct UiState {
    hwnd: HWND,
    d2d: Option<D2DContext>,
    audio: AudioEngine,
    pub(crate) state: AppState,
    pub(crate) tracks: Vec<TrackMeta>,
    filtered_indices: Vec<usize>,
    pub(crate) total_bytes: u64,

    current_idx: Option<usize>,
    cover_idx: Option<usize>,
    cover_bmp: Option<ID2D1Bitmap>,
    prev_cover_bmp: Option<ID2D1Bitmap>,
    aura_circle_bmp: Option<ID2D1Bitmap>,
    aura_rect_bmp: Option<ID2D1Bitmap>,
    cover_fade: f32,
    track_text_anim: f32,
    cover_tx: Sender<(usize, PathBuf)>,
    cover_rx: Receiver<CoverMsg>,

    thumb_cache: HashMap<PathBuf, Option<ID2D1Bitmap>>,
    thumb_pending: HashSet<PathBuf>,
    thumb_tx: Sender<PathBuf>,
    thumb_rx: Receiver<ThumbMsg>,

    lyrics_idx: Option<usize>,
    lyrics_loading: bool,
    lyrics_data: Option<LyricsData>,
    lyrics_tx: Sender<(usize, PathBuf, String, String, f32)>,
    lyrics_rx: Receiver<LyricsMsg>,

    right_tab: RightTab,
    tab_anim: f32, // 0.0=Library, 1.0=Groups, 2.0=Flow, 3.0=Lyrics
    tab_fade: f32,
    tab_slide_dir: f32,
    active_lyric_idx: Option<usize>,
    lyric_bounce_t: f32,
    lyric_active_anim: f32,
    lyric_active_vis: f32,
    lyric_scroll_cur: f32,
    lyric_scroll_target: f32,
    lyric_manual_until: Option<Instant>,

    // Группы песен
    creating_group: bool,
    new_group_name: String,
    new_group_avatar: Option<PathBuf>,
    new_group_avatar_bmp: Option<ID2D1Bitmap>,
    pending_group_track: Option<String>,
    selected_group_id: Option<u64>,
    group_drop_t: f32,
    group_closing: bool,
    group_pick_mode: bool,
    active_play_group: Option<u64>,
    group_avatars: HashMap<u64, Option<ID2D1Bitmap>>,
    context_track_idx: Option<usize>,

    // Аналог «Моей волны» — ПОТОК
    flow_active: bool,
    flow_mood: FlowMood,
    flow_mood_anim: f32,
    flow_source_group: Option<u64>,
    flow_queue: Vec<usize>,
    flow_history: VecDeque<usize>,
    flow_pulse: f32,

    search_query: String,
    search_focused: bool,
    search_cur: TextCursor,
    search_text_rect: RectF,
    scroll_cur: f32,
    scroll_target: f32,
    max_scroll: f32,

    spectrum_smooth: [f32; BANDS],
    spectrum_peaks: [f32; BANDS],
    eq_bass_energy: f32,
    ram_mb: f32,
    pub(crate) last_dt: f32,
    last_tick: Instant,
    anim_running: bool,
    trimmed_idle: bool,
    muted_prev_vol: f32,

    display_seek_frac: f32,
    display_vol: f32,
    seek_hover_anim: f32,
    vol_hover_anim: f32,

    dragging_seek: bool,
    drag_seek_frac: f32,
    pending_seek: Option<(f32, Instant)>,
    last_seek_drag_send: Instant,
    last_drag_repaint: Instant,
    dragging_vol: bool,
    dragging_scroll: bool,
    drag_scroll_offset: f32,

    seek_rect: RectF,
    vol_rect: RectF,
    list_rect: RectF,
    scroll_viewport_rect: RectF,
    scrollbar_thumb_rect: RectF,

    rng_seed: u64,
    pub(crate) hover_slots: Vec<HoverSlot>,
    pub(crate) hit_zones: Vec<(u64, RectF, HitAction)>,

    pill: Option<PillWindow>,
    morph: Option<MorphOverlay>,
    morph_pending_dir: Option<MorphDir>,
    last_main_rect: Option<RectF>,
    last_main_top_inset: f32,
    last_main_snapshot: Option<(u32, u32, Vec<u8>)>,
    last_cover_bgra: Option<(u32, u32, Vec<u8>)>,
    cover_edge_rgb: [u8; 3],
    cover_ring_rgb: [[u8; 3]; BANDS],
    cover_eq_colors: [[u8; 3]; BANDS],
    tray_added: bool,
    tray_icon: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    main_hidden: bool,
    force_quit: bool,
    modal_dialog_open: bool,
    ui_destroyed_flag: Arc<AtomicBool>,

    // Настройки мини-плеера и песочница 1:1
    settings_room: SettingsRoom,
    settings_room_anim: f32,
    settings_room_fade: f32,
    settings_room_dir: f32,
    settings_sliders_anim: [f32; 20],
    app_name_focused: bool,
    app_name_buf: String,
    app_name_cur: TextCursor,
    app_name_text_rect: RectF,
    group_name_cur: TextCursor,
    group_name_text_rect: RectF,
    lyric_edit_cur: TextCursor,
    lyric_edit_text_rect: RectF,
    online_cur: TextCursor,
    online_text_rect: RectF,
    import_cur: TextCursor,
    import_text_rect: RectF,
    feedback_open: bool,
    feedback_modal_t: f32,
    feedback_kind: u8,
    feedback_title: String,
    feedback_title_cur: TextCursor,
    feedback_title_rect: RectF,
    feedback_body: String,
    feedback_body_cur: TextCursor,
    feedback_body_rect: RectF,
    feedback_focus: u8,
    feedback_photos: Vec<PathBuf>,
    feedback_thumbs: Vec<FeedbackThumb>,
    feedback_include_sysinfo: bool,
    feedback_status: Option<String>,
    update_tx: Sender<updater::UpdateEvent>,
    update_rx: Receiver<updater::UpdateEvent>,
    update_checking: bool,
    update_downloading: bool,
    update_progress: f32,
    update_downloaded_bytes: u64,
    update_total_bytes: u64,
    update_available: Option<updater::UpdateInfo>,
    update_up_to_date: bool,
    update_error: Option<String>,
    caret_blink_t: f32,
    last_text_click: Option<(HitAction, Instant)>,
    bg_dim_slider_rect: RectF,
    dragging_bg_dim: bool,
    bg_intensity_slider_rect: RectF,
    dragging_bg_intensity: bool,
    bg_blur_slider_rect: RectF,
    dragging_bg_blur: bool,
    bg_fill_main_slider_rect: RectF,
    dragging_bg_fill_main: bool,
    bg_fill_pill_c_slider_rect: RectF,
    dragging_bg_fill_pill_c: bool,
    bg_fill_pill_e_slider_rect: RectF,
    dragging_bg_fill_pill_e: bool,
    bg_fill_vpill_c_slider_rect: RectF,
    dragging_bg_fill_vpill_c: bool,
    bg_fill_vpill_e_slider_rect: RectF,
    dragging_bg_fill_vpill_e: bool,
    eq_intensity_slider_rect: RectF,
    dragging_eq_intensity: bool,
    eq_brush_color: [u8; 3],
    eq_brush_painting: bool,
    eq_preview_rect: RectF,
    eq_auto_hue: f32,
    custom_bg_bmp: Option<ID2D1Bitmap>,
    custom_bg_raw: Option<(u32, u32, Vec<u8>)>,
    custom_bg_blur_px: u32,
    custom_bg_loaded_path: Option<String>,
    custom_avatar_bmp: Option<ID2D1Bitmap>,
    custom_avatar_loaded_path: Option<String>,
    custom_avatar_failed_path: Option<String>,
    studio_mode_anim: f32,
    studio_mode_fade: f32,
    dragging_dot_size: bool,
    dot_size_slider_rect: RectF,
    dragging_seek_step: bool,
    seek_step_slider_rect: RectF,
    dragging_crossfade: bool,
    crossfade_slider_rect: RectF,
    crossfade_triggered: bool,
    dragging_translucency: bool,
    translucency_slider_rect: RectF,
    dragging_dot_pulse: bool,
    dot_pulse_slider_rect: RectF,
    dragging_pulse_sharp: bool,
    pulse_sharp_slider_rect: RectF,
    dragging_title_intro: bool,
    title_intro_slider_rect: RectF,
    dragging_light_fill: bool,
    light_fill_slider_rect: RectF,
    dragging_compact_w: bool,
    compact_w_slider_rect: RectF,
    dragging_compact_h: bool,
    compact_h_slider_rect: RectF,
    preview_title_intro_elapsed: f32,
    preview_lyric_swap_t: f32,
    preview_last_title: String,
    preview_prev_subtitle: String,
    preview_cur_subtitle: String,
    preview_sub_slide_t: f32,
    preview_demo_timer: f32,
    preview_demo_idx: usize,
    high_fps_needed: bool,
    timer_period_active: bool,
    dot_pulse_phase: f32,
    book_open: bool,
    book_offset: isize,
    book_scroll_pos: f32,
    book_scroll_target: f32,
    preview_book_open: bool,
    preview_book_t: f32,
    preview_book_card_rects: [Option<RectF>; 5],
    preview_book_hover_map: HashMap<usize, f32>,
    book_bgra_cache: HashMap<PathBuf, (u32, u32, Vec<u8>)>,
    book_synced_by_idx: HashMap<usize, PathBuf>,
    hold_seek_dir: i8,
    hold_seek_start: Option<Instant>,
    hold_seek_fast: bool,
    hold_seek_pos: f32,
    preview_expanded: bool,
    preview_expand_t: f32,
    preview_orient_t: f32,
    preview_dragging_slider: Option<PreviewSlider>,
    preview_drag_seek_frac: f32,
    preview_pending_dot_expand: Option<Instant>,
    preview_dot_tap_flash: f32,
    preview_seek_rect: RectF,
    preview_vol_rect: RectF,
    preview_seek_vertical: bool,
    preview_body_rect: RectF,
    preview_hit_zones: Vec<(RectF, PillAction)>,

    // Онлайн-поиск и предпрослушка по сервисам
    online_tx: Sender<online::OnlineEvent>,
    online_rx: Receiver<online::OnlineEvent>,
    online_query: String,
    online_search_focused: bool,
    online_search_box_rect: RectF,
    online_search_id: u64,
    online_latest_search_id: Arc<AtomicU64>,
    online_preview_req_id: Arc<AtomicU64>,
    online_results: [Vec<online::OnlineTrack>; 3],
    online_loading: [bool; 3],
    online_errors: [Option<String>; 3],
    online_covers: HashMap<String, Option<ID2D1Bitmap>>,
    preview_audio: AudioEngine,
    online_playing_uid: Option<String>,
    online_preview_paused: bool,
    online_preview_starting_until: Option<Instant>,
    online_preview_error: Option<String>,
    online_preview_track_cache: Option<online::OnlineTrack>,
    online_preview_spec: [f32; 12],
    online_preview_vol: f32,
    online_filter: OnlineFilter,
    online_filter_anim: f32,
    online_list_scroll: f32,
    online_list_scroll_target: f32,
    online_list_max_scroll: f32,
    online_list_rect: RectF,
    online_seek_bars: Vec<(String, RectF)>,
    online_vol_bars: Vec<(String, RectF)>,
    online_dragging_seek: Option<(String, RectF)>,
    online_dragging_vol: Option<RectF>,
    online_lyrics: Vec<lyrics::LyricsCandidate>,
    online_lyrics_loading: bool,
    online_lyrics_err: Option<String>,
    selected_online_lrc: Option<usize>,
    online_lrc_status: Option<String>,

    // Импорт плейлистов (Spotify / SoundCloud / Яндекс Музыка)
    online_import_mode: bool,
    import_url: String,
    import_url_focused: bool,
    import_loading: bool,
    import_error: Option<String>,
    import_playlist: Option<online::ImportPlaylist>,
    import_downloading: bool,
    import_list_id: u64,
    import_batch_id: u64,
    import_cancel: Arc<AtomicBool>,
    import_scroll: f32,
    import_max_scroll: f32,
    import_list_rect: RectF,

    // Синхронизация субтитров 1 к 1
    sync_tx: Sender<SyncEvent>,
    sync_rx: Receiver<SyncEvent>,
    sync_busy: bool,
    sync_status: String,
    tap_sync_active: bool,
    tap_sync_idx: usize,
    tap_sync_times: Vec<Option<f32>>,
    studio: studio::StudioState,

    // Модалка и «капля» удаления трека
    delete_confirm_path: Option<PathBuf>,
    delete_modal_t: f32,
    deleting_anim: Option<DeletingTrackAnim>,

    // Редактирование и добавление строк титров
    editing_lyric_idx: Option<usize>,
    editing_lyric_buf: String,
    editing_lyric_is_new: bool,

    pub(crate) onboarding: onboarding::OnboardingState,
}

impl UiState {
    fn finish_onboarding(&mut self) {
        self.onboarding.open = false;
        self.state.onboarding_done = true;
        save_state(&self.state);
    }

    fn handle_onboarding_action(&mut self, hwnd: HWND, act: HitAction) -> bool {
        match act {
            HitAction::OnboardingSetLang(lang) => {
                self.state.language = lang;
                set_en_global(lang.is_en());
                unsafe { update_tray_tooltip(hwnd, lang.is_en()) };
                let snap = self.build_pill_snapshot();
                if let Some(pill) = &self.pill {
                    unsafe { pill.sync(snap, 0.016) };
                }
                save_state(&self.state);
                true
            }
            HitAction::OnboardingNext => {
                self.onboarding.step = 1;
                true
            }
            HitAction::OnboardingBack => {
                self.onboarding.step = 0;
                true
            }
            HitAction::OnboardingFinish => {
                self.finish_onboarding();
                true
            }
            HitAction::OnboardingImport(_platform) => {
                self.finish_onboarding();
                self.switch_right_tab(RightTab::Online);
                self.online_import_mode = true;
                self.online_search_focused = false;
                self.import_url_focused = true;
                self.import_error = None;
                true
            }
            HitAction::OnboardingOnlineSearch => {
                self.finish_onboarding();
                self.switch_right_tab(RightTab::Online);
                self.online_import_mode = false;
                self.online_search_focused = true;
                self.import_url_focused = false;
                true
            }
            HitAction::OnboardingPickFolder => {
                if let Some(dir) = unsafe { pick_folder_dialog(hwnd) } {
                    self.reload_library(&dir);
                    self.finish_onboarding();
                }
                true
            }
            _ => false,
        }
    }

    fn refilter(&mut self) {
        let q = self.search_query.trim().to_lowercase();
        self.filtered_indices.clear();
        for (i, t) in self.tracks.iter().enumerate() {
            if q.is_empty()
                || t.title.to_lowercase().contains(&q)
                || t.artist.to_lowercase().contains(&q)
                || t.file_name.to_lowercase().contains(&q)
            {
                self.filtered_indices.push(i);
            }
        }
        self.scroll_target = 0.0;
        self.scroll_cur = 0.0;
    }

    fn reload_library(&mut self, dir: &Path) {
        self.audio.stop();
        self.tracks = metadata::scan_directory(dir);
        self.total_bytes = self.tracks.iter().map(|t| t.file_size).sum();
        self.state.library_dir = dir.to_string_lossy().into_owned();
        self.thumb_cache.clear();
        self.thumb_pending.clear();
        self.book_bgra_cache.clear();
        self.book_synced_by_idx.clear();
        self.flow_queue.clear();
        self.flow_history.clear();
        self.context_track_idx = None;
        self.delete_confirm_path = None;
        self.deleting_anim = None;
        self.tap_sync_active = false;
        self.tap_sync_idx = 0;
        self.tap_sync_times.clear();
        self.studio.reset_for_track();
        self.editing_lyric_idx = None;
        self.editing_lyric_buf.clear();
        self.editing_lyric_is_new = false;
        self.lyric_edit_cur = TextCursor::default();
        self.pending_seek = None;
        self.crossfade_triggered = false;
        self.last_cover_bgra = None;
        self.refilter();

        let restored_idx = self
            .state
            .last_track
            .as_ref()
            .and_then(|name| self.tracks.iter().position(|t| &t.file_name == name));
        self.current_idx = restored_idx.or_else(|| if self.tracks.is_empty() { None } else { Some(0) });
        if let Some(idx) = self.current_idx {
            self.cover_idx = None;
            self.lyrics_idx = None;
            self.request_cover(idx);
            self.request_lyrics(idx);
        } else {
            self.cover_bmp = None;
            self.prev_cover_bmp = None;
            self.aura_circle_bmp = None;
            self.aura_rect_bmp = None;
            self.cover_idx = None;
            self.lyrics_data = None;
            self.lyrics_idx = None;
            if let Some(pill) = &self.pill {
                unsafe { pill.set_cover_bgra(0, 0, None); }
            }
        }
        self.refill_flow_queue();
        save_state(&self.state);
    }

    fn request_thumb(&mut self, path: &PathBuf) {
        if self.thumb_cache.contains_key(path) || self.thumb_pending.contains(path) {
            return;
        }
        if self.thumb_cache.len() > 120 {
            self.thumb_cache.clear();
        }
        self.thumb_pending.insert(path.clone());
        let _ = self.thumb_tx.send(path.clone());
    }

    fn group_track_indices(&self, group_id: u64) -> Vec<usize> {
        let Some(g) = self.state.groups.iter().find(|g| g.id == group_id) else {
            return Vec::new();
        };
        g.tracks
            .iter()
            .filter_map(|fname| self.tracks.iter().position(|t| &t.file_name == fname))
            .collect()
    }

    fn create_group_with(&mut self, name: String, avatar: Option<PathBuf>, first_track: Option<String>) -> u64 {
        let id = self.state.next_group_id.max(1);
        self.state.next_group_id = id + 1;
        let clean_name = if name.trim().is_empty() {
            if self.state.language.is_en() {
                format!("Group {}", self.state.groups.len() + 1)
            } else {
                format!("Группа {}", self.state.groups.len() + 1)
            }
        } else {
            name.trim().to_string()
        };
        let avatar_str = avatar.as_ref().map(|p| p.to_string_lossy().into_owned());
        let mut tracks = Vec::new();
        if let Some(ft) = first_track {
            tracks.push(ft);
        }
        self.state.groups.push(TrackGroup {
            id,
            name: clean_name,
            avatar_path: avatar_str,
            tracks,
        });
        self.group_avatars.remove(&id);
        save_state(&self.state);
        id
    }

    fn toggle_track_in_group(&mut self, group_id: u64, file_name: &str) {
        if let Some(g) = self.state.groups.iter_mut().find(|g| g.id == group_id) {
            if let Some(pos) = g.tracks.iter().position(|n| n == file_name) {
                g.tracks.remove(pos);
            } else {
                g.tracks.push(file_name.to_string());
            }
        }
        save_state(&self.state);
    }

    fn set_group_avatar(&mut self, group_id: u64, path: PathBuf) {
        if let Some(g) = self.state.groups.iter_mut().find(|g| g.id == group_id) {
            g.avatar_path = Some(path.to_string_lossy().into_owned());
        }
        self.group_avatars.remove(&group_id);
        save_state(&self.state);
    }

    fn delete_group(&mut self, group_id: u64) {
        self.state.groups.retain(|g| g.id != group_id);
        self.group_avatars.remove(&group_id);
        if self.selected_group_id == Some(group_id) {
            self.selected_group_id = None;
            self.group_closing = false;
            self.group_drop_t = 1.0;
            self.group_pick_mode = false;
        }
        if self.active_play_group == Some(group_id) {
            self.active_play_group = None;
        }
        if self.flow_source_group == Some(group_id) {
            self.flow_source_group = None;
            self.flow_queue.clear();
            self.refill_flow_queue();
        }
        save_state(&self.state);
    }

    fn flow_pool_indices(&self) -> Vec<usize> {
        if let Some(gid) = self.flow_source_group {
            let gt = self.group_track_indices(gid);
            if !gt.is_empty() {
                return gt;
            }
        }
        (0..self.tracks.len()).collect()
    }

    fn refill_flow_queue(&mut self) {
        let pool = self.flow_pool_indices();
        if pool.is_empty() {
            self.flow_queue.clear();
            return;
        }
        self.flow_queue.retain(|idx| pool.contains(idx));
        let target_len = 12.min(pool.len().max(1));

        // Предрасчёт аффинитета по исполнителям на основе лайков, прослушиваний и скипов
        let mut artist_stats: HashMap<&str, (f32, f32, f32, usize)> = HashMap::new();
        for &idx in &pool {
            let t = &self.tracks[idx];
            let entry = artist_stats.entry(t.artist.as_str()).or_insert((0.0, 0.0, 0.0, 0));
            if self.state.liked_tracks.contains(&t.file_name) {
                entry.0 += 1.0;
            }
            entry.1 += self.state.play_counts.get(&t.file_name).copied().unwrap_or(0) as f32;
            entry.2 += self.state.skip_counts.get(&t.file_name).copied().unwrap_or(0) as f32;
            entry.3 += 1;
        }
        let distinct_artists = artist_stats.len();
        let mut artist_affinity: HashMap<&str, f32> = HashMap::with_capacity(distinct_artists);
        for (art, (likes, plays, skips, cnt)) in artist_stats {
            let n = cnt.max(1) as f32;
            let aff = ((likes / n) * 2.0 + (plays / n).min(8.0) * 0.25 - (skips / n).min(5.0) * 0.45)
                .clamp(-0.6, 2.2);
            artist_affinity.insert(art, aff);
        }

        while self.flow_queue.len() < target_len {
            let slot_num = self.flow_queue.len();
            let mut recent_artists: Vec<&str> = Vec::with_capacity(3);
            for &i in self.flow_queue.iter().rev() {
                if recent_artists.len() >= 3 {
                    break;
                }
                if let Some(t) = self.tracks.get(i) {
                    recent_artists.push(t.artist.as_str());
                }
            }
            if recent_artists.len() < 3 {
                if let Some(ci) = self.current_idx {
                    if let Some(t) = self.tracks.get(ci) {
                        recent_artists.push(t.artist.as_str());
                    }
                }
            }
            for &hi in self.flow_history.iter().rev() {
                if recent_artists.len() >= 3 {
                    break;
                }
                if let Some(t) = self.tracks.get(hi) {
                    recent_artists.push(t.artist.as_str());
                }
            }

            let hist_len = self.flow_history.len();
            let mut candidates: Vec<(usize, f32)> = Vec::with_capacity(pool.len());
            let mut total_w = 0.0f32;

            for &idx in &pool {
                let t = &self.tracks[idx];
                let in_queue = self.flow_queue.contains(&idx);
                let is_cur = self.current_idx == Some(idx);
                if (in_queue || is_cur) && pool.len() > self.flow_queue.len() + 1 {
                    continue;
                }
                let plays = self.state.play_counts.get(&t.file_name).copied().unwrap_or(0);
                let skips = self.state.skip_counts.get(&t.file_name).copied().unwrap_or(0);
                let liked = if self.state.liked_tracks.contains(&t.file_name) { 1.0 } else { 0.0 };
                let art_aff = artist_affinity.get(t.artist.as_str()).copied().unwrap_or(0.0);

                let mut w = match self.flow_mood {
                    FlowMood::Mix => {
                        let base = 1.0
                            + liked * 2.4
                            + art_aff * 0.65
                            + (plays.min(6) as f32) * 0.30
                            - (skips.min(4) as f32) * 0.35;
                        // Волновой ритм: каждый 3-й слот подмешивает свежие треки с хорошим аффинитетом
                        if slot_num % 3 == 2 && plays <= 2 && art_aff >= 0.0 {
                            base + 1.15
                        } else {
                            base
                        }
                    }
                    FlowMood::Favorites => {
                        0.22 + liked * 4.8 + art_aff * 0.90 + (plays.min(8) as f32) * 1.10 - (skips.min(4) as f32) * 0.45
                    }
                    FlowMood::Forgotten => {
                        3.2 / (1.0 + plays as f32 * 1.4) + liked * 0.9 + art_aff.max(0.0) * 0.55 - (skips.min(3) as f32) * 0.25
                    }
                    FlowMood::Discovery => {
                        let base = if plays == 0 {
                            4.6
                        } else {
                            1.0 / (plays as f32 + 1.0)
                        };
                        base + art_aff.max(0.0) * 0.40 - (skips.min(3) as f32) * 0.40
                    }
                };

                // Плавное затухание штрафа по истории прослушивания (от 0.02 недавним до 0.35 старым)
                if let Some(pos_hist) = self.flow_history.iter().position(|&h| h == idx) {
                    let age = hist_len.saturating_sub(1).saturating_sub(pos_hist) as f32;
                    let norm_age = (age / 31.0).clamp(0.0, 1.0);
                    w *= 0.02 + norm_age * 0.33;
                }

                // Анти-повтор последних 3 исполнителей
                if distinct_artists > 4 {
                    if recent_artists.get(0) == Some(&t.artist.as_str()) {
                        w *= 0.10;
                    } else if recent_artists.get(1) == Some(&t.artist.as_str()) {
                        w *= 0.35;
                    } else if recent_artists.get(2) == Some(&t.artist.as_str()) {
                        w *= 0.65;
                    }
                }

                let w_pow = w.max(0.04).powf(1.35);
                total_w += w_pow;
                candidates.push((idx, w_pow));
            }

            if candidates.is_empty() {
                break;
            }
            self.rng_seed = self
                .rng_seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let r_unit = ((self.rng_seed >> 32) as u32) as f32 / (u32::MAX as f32);
            let mut pick_val = r_unit * total_w;
            let mut chosen = candidates[0].0;
            for (idx, w) in candidates {
                pick_val -= w;
                if pick_val <= 0.0 {
                    chosen = idx;
                    break;
                }
            }
            self.flow_queue.push(chosen);
        }
    }

    fn record_track_outcome(&mut self, manual: bool) {
        let Some(cur) = self.current_idx else { return };
        let Some(t) = self.tracks.get(cur) else { return };
        let fname = t.file_name.clone();
        let pos = self.audio.shared.position_secs();
        let dur = self.audio.shared.duration_secs();

        if manual && pos > 1.5 && pos < 15.0 {
            let c = self.state.skip_counts.entry(fname).or_insert(0);
            *c = c.saturating_add(1);
            if self.flow_active {
                self.flow_queue.truncate(2);
                self.refill_flow_queue();
            }
        } else if !manual || (dur > 1.0 && pos / dur > 0.55) {
            let c = self.state.play_counts.entry(fname).or_insert(0);
            *c = c.saturating_add(1);
        }
    }

    fn request_cover(&mut self, idx: usize) {
        if self.cover_idx == Some(idx) {
            return;
        }
        self.cover_idx = Some(idx);
        if self.cover_bmp.is_some() {
            self.prev_cover_bmp = self.cover_bmp.take();
            self.cover_fade = 0.0;
        }
        if let Some(t) = self.tracks.get(idx) {
            let _ = self.cover_tx.send((idx, t.path.clone()));
        } else if let Some(pill) = &self.pill {
            unsafe { pill.set_cover_bgra(0, 0, None); }
        }
    }

    fn request_lyrics(&mut self, idx: usize) {
        if self.lyrics_idx == Some(idx) {
            return;
        }
        self.lyrics_idx = Some(idx);
        self.lyrics_loading = true;
        self.lyrics_data = None;
        self.active_lyric_idx = None;
        self.lyric_bounce_t = 1.0;
        self.lyric_active_anim = -1.0;
        self.lyric_active_vis = 0.0;
        self.lyric_scroll_cur = 0.0;
        self.lyric_scroll_target = 0.0;
        self.lyric_manual_until = None;
        if let Some(t) = self.tracks.get(idx) {
            let _ = self.lyrics_tx.send((
                idx,
                t.path.clone(),
                t.artist.clone(),
                t.title.clone(),
                t.duration_secs,
            ));
        }
    }

    fn play_track(&mut self, idx: usize) {
        let cf = if self.state.crossfade_secs >= 0.5
            && self.audio.shared.is_playing.load(Ordering::Relaxed)
            && self.current_idx != Some(idx)
        {
            self.state.crossfade_secs.min(2.0)
        } else {
            0.0
        };
        self.play_track_inner(idx, cf);
    }

    fn play_track_inner(&mut self, idx: usize, crossfade_secs: f32) {
        let Some(t) = self.tracks.get(idx).cloned() else {
            return;
        };
        if self.online_playing_uid.is_some()
            || self.preview_audio.shared.is_playing.load(Ordering::Relaxed)
        {
            self.stop_online_preview();
        }
        self.current_idx = Some(idx);
        self.crossfade_triggered = false;
        self.pending_seek = None;
        self.book_offset = 1;
        self.book_scroll_pos = 1.0;
        self.book_scroll_target = 1.0;
        self.track_text_anim = 0.0;
        self.trimmed_idle = false;
        self.tap_sync_active = false;
        self.tap_sync_idx = 0;
        self.tap_sync_times.clear();
        self.studio.reset_for_track();
        self.editing_lyric_idx = None;
        self.editing_lyric_buf.clear();
        self.editing_lyric_is_new = false;
        self.lyric_edit_cur = TextCursor::default();
        if !self.sync_busy {
            self.sync_status.clear();
        }
        self.state.last_track = Some(t.file_name.clone());
        save_state(&self.state);
        self.request_cover(idx);
        self.request_lyrics(idx);
        self.sync_book_covers();
        if crossfade_secs >= 0.25 {
            self.audio.crossfade_to(t.path, t.duration_secs, crossfade_secs);
        } else {
            self.audio.play(t.path, t.duration_secs);
        }
        self.ensure_visible(idx);
        self.ensure_anim_timer(true);
    }

    fn book_neighbor_slots(&self) -> Vec<(usize, String)> {
        if self.tracks.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(5);
        let offset = (self.book_scroll_pos.floor() as isize).max(1) as usize;

        if self.flow_active && !self.flow_queue.is_empty() {
            let start = offset.saturating_sub(1);
            for k in 0..5 {
                if let Some(&idx) = self.flow_queue.get(start + k) {
                    if let Some(t) = self.tracks.get(idx) {
                        out.push((idx, t.title.clone()));
                    }
                }
            }
            if !out.is_empty() {
                return out;
            }
        }

        let list = self.active_playlist_indices();
        if list.len() <= 1 {
            return out;
        }
        let cur_pos = self
            .current_idx
            .and_then(|c| list.iter().position(|&i| i == c))
            .unwrap_or(0);
        let take_cnt = 5.min(list.len() - 1);
        for k in 0..take_cnt {
            let p = (cur_pos + offset + k) % list.len();
            let idx = list[p];
            if Some(idx) != self.current_idx {
                if let Some(t) = self.tracks.get(idx) {
                    out.push((idx, t.title.clone()));
                }
            }
        }
        out
    }

    fn sync_book_covers(&mut self) {
        let slots = self.book_neighbor_slots();
        if self.book_synced_by_idx.len() > 24 {
            let keep: Vec<usize> = slots.iter().map(|(i, _)| *i).collect();
            self.book_synced_by_idx.retain(|k, _| keep.contains(k));
        }
        for (idx, _) in slots {
            let Some(p) = self.tracks.get(idx).map(|t| t.path.clone()) else {
                continue;
            };
            if self.book_synced_by_idx.get(&idx) != Some(&p) {
                self.book_synced_by_idx.insert(idx, p.clone());
                if let Some((w, h, bgra)) = self.book_bgra_cache.get(&p) {
                    if let Some(pill) = &self.pill {
                        unsafe {
                            pill.set_book_cover_by_idx(idx, Some((*w, *h, bgra.clone())));
                        }
                    }
                } else {
                    if let Some(pill) = &self.pill {
                        unsafe {
                            pill.set_book_cover_by_idx(idx, None);
                        }
                    }
                    if !self.thumb_pending.contains(&p) {
                        self.thumb_pending.insert(p.clone());
                        let _ = self.thumb_tx.send(p);
                    }
                }
            }
        }
    }

    fn ensure_visible(&mut self, track_idx: usize) {
        if self.right_tab != RightTab::Library {
            return;
        }
        let Some(pos) = self.filtered_indices.iter().position(|&i| i == track_idx) else {
            return;
        };
        let view_h = self.list_rect.height();
        if view_h <= 10.0 {
            return;
        }
        let item_y = pos as f32 * (ROW_H + ROW_GAP);
        if item_y < self.scroll_target {
            self.scroll_target = item_y;
        } else if item_y + ROW_H > self.scroll_target + view_h {
            self.scroll_target = (item_y + ROW_H - view_h).max(0.0);
        }
    }

    fn active_playlist_indices(&self) -> Vec<usize> {
        if let Some(gid) = self.active_play_group {
            let gt = self.group_track_indices(gid);
            if !gt.is_empty() {
                return gt;
            }
        }
        if self.filtered_indices.len() > 1 {
            self.filtered_indices.clone()
        } else if !self.tracks.is_empty() {
            (0..self.tracks.len()).collect()
        } else {
            Vec::new()
        }
    }

    fn next_track(&mut self, manual: bool) {
        self.next_track_with_fade(manual, None);
    }

    fn next_track_with_fade(&mut self, manual: bool, override_fade: Option<f32>) {
        if self.tracks.is_empty() {
            return;
        }
        self.record_track_outcome(manual);

        if self.flow_active {
            if let Some(cur) = self.current_idx {
                self.flow_history.push_back(cur);
                while self.flow_history.len() > 32 {
                    self.flow_history.pop_front();
                }
            }
            if self.flow_queue.is_empty() {
                self.refill_flow_queue();
            }
            if !self.flow_queue.is_empty() {
                let next_idx = self.flow_queue.remove(0);
                self.refill_flow_queue();
                if let Some(f) = override_fade {
                    self.play_track_inner(next_idx, f);
                } else {
                    self.play_track(next_idx);
                }
                return;
            }
        }

        let list = self.active_playlist_indices();
        if list.is_empty() {
            return;
        }
        let next_idx = if self.state.shuffle && list.len() > 1 {
            self.rng_seed = self
                .rng_seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let mut pick_pos = ((self.rng_seed >> 32) as usize) % list.len();
            if Some(list[pick_pos]) == self.current_idx {
                pick_pos = (pick_pos + 1) % list.len();
            }
            list[pick_pos]
        } else {
            let cur_pos = self
                .current_idx
                .and_then(|c| list.iter().position(|&i| i == c));
            match cur_pos {
                Some(p) if p + 1 < list.len() => list[p + 1],
                Some(_) => {
                    if !manual && self.state.repeat == RepeatMode::Off {
                        self.audio.stop();
                        return;
                    }
                    list[0]
                }
                None => list[0],
            }
        };
        if let Some(f) = override_fade {
            self.play_track_inner(next_idx, f);
        } else {
            self.play_track(next_idx);
        }
    }

    fn prev_track(&mut self) {
        if self.tracks.is_empty() {
            return;
        }
        if self.audio.shared.position_secs() > 3.5 {
            self.pending_seek = Some((0.0, Instant::now()));
            self.crossfade_triggered = false;
            self.audio.seek(0.0);
            return;
        }
        if self.flow_active {
            if let Some(prev) = self.flow_history.pop_back() {
                self.play_track(prev);
                return;
            }
        }
        let list = self.active_playlist_indices();
        if list.is_empty() {
            return;
        }
        let cur_pos = self
            .current_idx
            .and_then(|c| list.iter().position(|&i| i == c));
        let prev_idx = match cur_pos {
            Some(0) | None => *list.last().unwrap_or(&0),
            Some(p) => list[p - 1],
        };
        self.play_track(prev_idx);
    }

    fn toggle_play_pause(&mut self) {
        let is_playing = self.audio.shared.is_playing.load(Ordering::Relaxed);
        let dur = self.audio.shared.duration_secs();
        if dur <= 0.01 {
            if let Some(idx) = self.current_idx {
                self.play_track(idx);
            } else if !self.tracks.is_empty() {
                self.play_track(0);
            }
        } else {
            self.trimmed_idle = false;
            self.audio.set_paused(is_playing);
            self.ensure_anim_timer(true);
        }
    }

    fn switch_right_tab(&mut self, tab: RightTab) {
        if self.right_tab != tab {
            self.tab_slide_dir = if tab.index() >= self.right_tab.index() { 1.0 } else { -1.0 };
            self.right_tab = tab;
            self.tab_fade = 0.0;
            self.search_focused = false;
            self.app_name_focused = false;
            self.creating_group = false;
            self.cancel_edit_lyric_line();
            self.online_search_focused = tab == RightTab::Online && !self.online_import_mode;
            self.import_url_focused = tab == RightTab::Online && self.online_import_mode;
            self.scroll_cur = 0.0;
            self.scroll_target = 0.0;
            if tab == RightTab::Flow && self.flow_queue.is_empty() {
                self.refill_flow_queue();
            }
            self.ensure_anim_timer(true);
        }
    }

    fn start_online_search(&mut self) {
        let q = self.online_query.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.online_search_id = self.online_search_id.wrapping_add(1);
        self.online_latest_search_id
            .store(self.online_search_id, Ordering::Relaxed);
        self.online_loading = [true, true, true];
        self.online_errors = [None, None, None];
        self.online_results = [Vec::new(), Vec::new(), Vec::new()];
        self.online_lyrics.clear();
        self.online_lyrics_loading = true;
        self.online_lyrics_err = None;
        self.selected_online_lrc = None;
        self.online_lrc_status = None;
        self.online_list_scroll = 0.0;
        self.online_list_scroll_target = 0.0;
        self.online_list_max_scroll = 0.0;
        online::spawn_search_all(
            q,
            self.online_search_id,
            self.online_latest_search_id.clone(),
            self.online_tx.clone(),
            self.hwnd as usize,
            WM_APP_ONLINE,
        );
        self.ensure_anim_timer(true);
    }

    fn open_lyrics_search_for_track(&mut self, idx: usize) {
        let Some(t) = self.tracks.get(idx) else { return };
        let q = lyrics::clean_query(&t.artist, &t.title);
        self.online_query = if q.trim().is_empty() { t.title.clone() } else { q };
        self.switch_right_tab(RightTab::Online);
        self.online_search_focused = false;
        self.start_online_search();
    }

    fn delete_current_lyrics(&mut self) {
        let Some(idx) = self.current_idx else { return };
        let Some(t) = self.tracks.get(idx) else { return };
        lyrics::delete_lyrics_lrc(&t.path);
        self.lyrics_data = None;
        self.lyrics_loading = false;
        self.active_lyric_idx = None;
        self.lyric_active_anim = -1.0;
        self.lyric_active_vis = 0.0;
        self.tap_sync_active = false;
        self.tap_sync_idx = 0;
        self.tap_sync_times.clear();
        self.studio.reset_for_track();
        self.editing_lyric_idx = None;
        self.editing_lyric_buf.clear();
        self.editing_lyric_is_new = false;
        if !self.sync_busy {
            self.sync_status.clear();
        }
        self.lyric_scroll_cur = 0.0;
        self.lyric_scroll_target = 0.0;
        self.ensure_anim_timer(true);
    }

    fn shift_current_lyrics(&mut self, delta: f32) {
        let Some(cur_idx) = self.current_idx else { return };
        let Some(track_path) = self.tracks.get(cur_idx).map(|t| t.path.clone()) else { return };
        let Some(ref mut ldata) = self.lyrics_data else { return };
        let is_en = self.state.language.is_en();
        if !ldata.synced {
            self.sync_status = if is_en {
                "No timings — click Auto or Space".to_string()
            } else {
                "Нет таймингов — нажми Авто или Пробел".to_string()
            };
            return;
        }
        lyrics::shift_lyrics(ldata, delta);
        let raw = lyrics::serialize_lrc(ldata);
        match lyrics::save_lyrics_lrc(&track_path, &raw) {
            Ok(()) => {
                self.sync_status = if is_en {
                    format!("Shift {:+.1}s ✓", delta)
                } else {
                    format!("Сдвиг {:+.1}с ✓", delta)
                };
            }
            Err(e) => {
                self.sync_status = e;
            }
        }
        self.ensure_anim_timer(true);
    }

    fn align_current_lyrics_now(&mut self) {
        let Some(cur_idx) = self.current_idx else { return };
        let Some(track_path) = self.tracks.get(cur_idx).map(|t| t.path.clone()) else { return };
        let pos = self.audio.shared.position_secs();
        let line_idx = self.active_lyric_idx.unwrap_or(0);
        let Some(ref mut ldata) = self.lyrics_data else { return };
        let is_en = self.state.language.is_en();
        if !lyrics::align_lyrics_to_line(ldata, line_idx, pos) {
            self.sync_status = if is_en {
                "Add timings first (Auto or Space)".to_string()
            } else {
                "Сначала нужна разметка (Авто или Пробел)".to_string()
            };
            return;
        }
        let raw = lyrics::serialize_lrc(ldata);
        match lyrics::save_lyrics_lrc(&track_path, &raw) {
            Ok(()) => {
                self.sync_status = if is_en {
                    "Snapped to current second ✓".to_string()
                } else {
                    "Привязано к текущей секунде ✓".to_string()
                };
            }
            Err(e) => {
                self.sync_status = e;
            }
        }
        self.ensure_anim_timer(true);
    }

    fn toggle_tap_sync(&mut self) {
        self.cancel_edit_lyric_line();
        if self.tap_sync_active {
            self.tap_sync_active = false;
            return;
        }
        let Some(ref ldata) = self.lyrics_data else { return };
        if ldata.lines.is_empty() || ldata.instrumental {
            return;
        }
        self.tap_sync_active = true;
        self.tap_sync_idx = 0;
        self.tap_sync_times = ldata.lines.iter().map(|l| l.time_secs).collect();
        self.lyric_manual_until = None;
        self.sync_status = if self.state.language.is_en() {
            "Press SPACE at the start of each line".to_string()
        } else {
            "Жми ПРОБЕЛ в начале каждой строки".to_string()
        };
        self.ensure_anim_timer(true);
    }

    fn tap_sync_mark_now(&mut self) {
        if !self.tap_sync_active {
            return;
        }
        let pos = self.audio.shared.position_secs().max(0.0);
        if self.tap_sync_idx < self.tap_sync_times.len() {
            self.tap_sync_times[self.tap_sync_idx] = Some(pos);
            if self.tap_sync_idx + 1 < self.tap_sync_times.len() {
                self.tap_sync_idx += 1;
                self.lyric_bounce_t = 0.0;
                self.lyric_manual_until = None;
            } else {
                self.finish_tap_sync();
            }
        }
        self.ensure_anim_timer(true);
    }

    fn tap_sync_undo(&mut self) {
        if !self.tap_sync_active {
            return;
        }
        if self.tap_sync_idx > 0 {
            self.tap_sync_idx -= 1;
            self.tap_sync_times[self.tap_sync_idx] = None;
            self.lyric_manual_until = None;
        }
        self.ensure_anim_timer(true);
    }

    fn finish_tap_sync(&mut self) {
        self.tap_sync_active = false;
        let Some(cur_idx) = self.current_idx else { return };
        let Some(track_path) = self.tracks.get(cur_idx).map(|t| t.path.clone()) else { return };
        let Some(ref mut ldata) = self.lyrics_data else { return };
        let mut has_any = false;
        for (line, t_opt) in ldata.lines.iter_mut().zip(self.tap_sync_times.iter()) {
            if t_opt.is_some() {
                has_any = true;
            }
            line.time_secs = *t_opt;
            line.end_secs = None;
        }
        if has_any {
            ldata.synced = true;
            ldata.instrumental = false;
            let raw = lyrics::serialize_lrc(ldata);
            match lyrics::save_lyrics_lrc(&track_path, &raw) {
                Ok(()) => {
                    self.sync_status = if self.state.language.is_en() {
                        "Tapped timings saved 1:1 ✓".to_string()
                    } else {
                        "Отбитые тайминги сохранены 1 к 1 ✓".to_string()
                    };
                }
                Err(e) => {
                    self.sync_status = e;
                }
            }
        }
        self.ensure_anim_timer(true);
    }

    fn start_auto_sync_current(&mut self) {
        if self.sync_busy {
            return;
        }
        let Some(idx) = self.current_idx else { return };
        let Some(t) = self.tracks.get(idx).cloned() else { return };
        self.tap_sync_active = false;
        self.cancel_edit_lyric_line();
        self.sync_busy = true;
        self.sync_status = if self.state.language.is_en() {
            "Starting sync…".to_string()
        } else {
            "Запуск синхронизации…".to_string()
        };
        sync::spawn_auto_sync(
            idx,
            t.path,
            self.lyrics_data.clone(),
            sync::SyncConfig {
                engine: self.state.asr_engine,
                vocal_filter: self.state.vocal_filter,
                fast_mode: self.state.asr_fast_mode,
            },
            self.sync_tx.clone(),
            self.hwnd as usize,
            WM_APP_SYNC,
        );
        self.ensure_anim_timer(true);
    }

    fn add_lyric_line(&mut self) {
        let Some(cur_idx) = self.current_idx else { return };
        if self.tracks.get(cur_idx).is_none() {
            return;
        }
        self.tap_sync_active = false;
        self.search_focused = false;
        self.cancel_edit_lyric_line();

        let pos = self.audio.shared.position_secs().max(0.0);
        let data = self.lyrics_data.get_or_insert_with(|| LyricsData {
            synced: true,
            instrumental: false,
            hold_secs: None,
            lines: Vec::new(),
        });
        data.instrumental = false;
        let new_line = lyrics::LyricLine {
            time_secs: if data.synced || data.lines.is_empty() {
                Some(pos)
            } else {
                None
            },
            end_secs: None,
            text: String::new(),
        };
        if new_line.time_secs.is_some() {
            data.synced = true;
        }
        let insert_idx = if let Some(t_new) = new_line.time_secs {
            data.lines
                .iter()
                .position(|l| l.time_secs.map(|t| t > t_new).unwrap_or(false))
                .unwrap_or(data.lines.len())
        } else {
            data.lines.len()
        };
        data.lines.insert(insert_idx, new_line);

        self.editing_lyric_idx = Some(insert_idx);
        self.editing_lyric_buf.clear();
        self.lyric_edit_cur = TextCursor::default();
        self.editing_lyric_is_new = true;
        let view_h = self.lyrics_view_height();
        let max_ls = self.max_lyric_scroll();
        self.lyric_scroll_target = (insert_idx as f32 * LYRIC_ROW_H - view_h * 0.40).clamp(-12.0, max_ls);
        self.lyric_manual_until = Some(Instant::now() + std::time::Duration::from_secs(30));
        self.ensure_anim_timer(true);
    }

    fn begin_edit_lyric_line(&mut self, idx: usize) {
        self.cancel_edit_lyric_line();
        let Some(ref ldata) = self.lyrics_data else { return };
        let Some(line) = ldata.lines.get(idx) else { return };
        self.tap_sync_active = false;
        self.search_focused = false;
        self.editing_lyric_idx = Some(idx);
        self.editing_lyric_buf = line.text.clone();
        self.lyric_edit_cur = TextCursor {
            pos: self.editing_lyric_buf.chars().count(),
            anchor: None,
            scroll_x: 0.0,
        };
        self.editing_lyric_is_new = false;
        self.lyric_manual_until = Some(Instant::now() + std::time::Duration::from_secs(30));
        self.ensure_anim_timer(true);
    }

    fn save_edit_lyric_line(&mut self) {
        let Some(edit_i) = self.editing_lyric_idx.take() else { return };
        self.editing_lyric_is_new = false;
        let text = self.editing_lyric_buf.trim().to_string();
        self.editing_lyric_buf.clear();
        self.lyric_edit_cur = TextCursor::default();
        self.lyric_manual_until = None;

        let Some(cur_idx) = self.current_idx else { return };
        let Some(track_path) = self.tracks.get(cur_idx).map(|t| t.path.clone()) else { return };
        let Some(ref mut ldata) = self.lyrics_data else { return };

        if edit_i < ldata.lines.len() {
            if text.is_empty() {
                ldata.lines.remove(edit_i);
            } else {
                ldata.lines[edit_i].text = text;
            }
        }
        if ldata.lines.is_empty() {
            lyrics::delete_lyrics_lrc(&track_path);
            self.lyrics_data = None;
            self.sync_status = if self.state.language.is_en() {
                "Empty lyrics removed".to_string()
            } else {
                "Пустые титры удалены".to_string()
            };
        } else {
            let raw = lyrics::serialize_lrc(ldata);
            match lyrics::save_lyrics_lrc(&track_path, &raw) {
                Ok(()) => {
                    self.sync_status = if self.state.language.is_en() {
                        "Line saved to PC ✓".to_string()
                    } else {
                        "Строка сохранена на ПК ✓".to_string()
                    };
                }
                Err(e) => self.sync_status = e,
            }
        }
        self.ensure_anim_timer(true);
    }

    fn cancel_edit_lyric_line(&mut self) {
        let Some(edit_i) = self.editing_lyric_idx.take() else { return };
        let is_new = self.editing_lyric_is_new;
        self.editing_lyric_is_new = false;
        self.editing_lyric_buf.clear();
        self.lyric_manual_until = None;
        if is_new {
            if let Some(ref mut ldata) = self.lyrics_data {
                if edit_i < ldata.lines.len() {
                    ldata.lines.remove(edit_i);
                }
                if ldata.lines.is_empty() {
                    self.lyrics_data = None;
                }
            }
        }
        self.ensure_anim_timer(true);
    }

    fn delete_lyric_line(&mut self, idx: usize) {
        self.tap_sync_active = false;
        self.tap_sync_idx = 0;
        self.tap_sync_times.clear();
        if self.editing_lyric_idx == Some(idx) {
            self.editing_lyric_idx = None;
            self.editing_lyric_buf.clear();
            self.editing_lyric_is_new = false;
            self.lyric_edit_cur = TextCursor::default();
        }
        let Some(cur_idx) = self.current_idx else { return };
        let Some(track_path) = self.tracks.get(cur_idx).map(|t| t.path.clone()) else { return };
        let Some(ref mut ldata) = self.lyrics_data else { return };
        if idx >= ldata.lines.len() {
            return;
        }
        ldata.lines.remove(idx);
        if let Some(ei) = self.editing_lyric_idx {
            if ei > idx {
                self.editing_lyric_idx = Some(ei - 1);
            }
        }
        if ldata.lines.is_empty() {
            lyrics::delete_lyrics_lrc(&track_path);
            self.lyrics_data = None;
            self.sync_status = if self.state.language.is_en() {
                "Lyrics deleted".to_string()
            } else {
                "Титры удалены".to_string()
            };
        } else {
            let raw = lyrics::serialize_lrc(ldata);
            match lyrics::save_lyrics_lrc(&track_path, &raw) {
                Ok(()) => {
                    self.sync_status = if self.state.language.is_en() {
                        "Line deleted ✓".to_string()
                    } else {
                        "Строка удалена ✓".to_string()
                    };
                }
                Err(e) => self.sync_status = e,
            }
        }
        self.ensure_anim_timer(true);
    }

    fn persist_studio_lyrics(&mut self, track_idx_opt: Option<usize>) -> Option<usize> {
        let cur_idx = self.current_idx?;
        let track_path = self.tracks.get(cur_idx).map(|t| t.path.clone())?;
        let Some(ref mut ldata) = self.lyrics_data else { return None };

        let mut final_idx = track_idx_opt;
        if ldata.synced && !ldata.lines.is_empty() {
            let mut tagged: Vec<(usize, lyrics::LyricLine)> =
                ldata.lines.drain(..).enumerate().collect();
            tagged.sort_by(|(_, a), (_, b)| {
                a.time_secs
                    .unwrap_or(f32::MAX)
                    .partial_cmp(&b.time_secs.unwrap_or(f32::MAX))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            if let Some(orig) = track_idx_opt {
                final_idx = tagged.iter().position(|(oi, _)| *oi == orig);
            }
            ldata.lines = tagged.into_iter().map(|(_, l)| l).collect();
        }

        if ldata.lines.is_empty() {
            lyrics::delete_lyrics_lrc(&track_path);
            self.lyrics_data = None;
            self.sync_status = if self.state.language.is_en() {
                "Lyrics deleted".to_string()
            } else {
                "Титры удалены".to_string()
            };
        } else {
            let raw = lyrics::serialize_lrc(ldata);
            match lyrics::save_lyrics_lrc(&track_path, &raw) {
                Ok(()) => {
                    self.studio.saved_flash = 1.8;
                    self.sync_status = if self.state.language.is_en() {
                        "Saved to PC ✓".to_string()
                    } else {
                        "Сохранено на ПК ✓".to_string()
                    };
                }
                Err(e) => self.sync_status = e,
            }
        }
        self.ensure_anim_timer(true);
        final_idx
    }

    fn studio_undo(&mut self) {
        let Some(prev_lines) = self.studio.pop_undo() else { return };
        if let Some(ref mut ldata) = self.lyrics_data {
            ldata.lines = prev_lines;
            ldata.synced = ldata.lines.iter().any(|l| l.time_secs.is_some());
        } else {
            self.lyrics_data = Some(LyricsData {
                synced: prev_lines.iter().any(|l| l.time_secs.is_some()),
                instrumental: false,
                hold_secs: None,
                lines: prev_lines,
            });
        }
        self.studio.selected_idx = self.persist_studio_lyrics(self.studio.selected_idx);
        self.sync_status = if self.state.language.is_en() {
            "Action undone ↶".to_string()
        } else {
            "Действие отменено ↶".to_string()
        };
    }

    fn studio_add_line_at_playhead(&mut self) {
        let Some(cur_idx) = self.current_idx else { return };
        if self.tracks.get(cur_idx).is_none() {
            return;
        }
        self.tap_sync_active = false;
        self.search_focused = false;
        self.cancel_edit_lyric_line();

        let pos = self.audio.shared.position_secs().max(0.0);
        if let Some(ref ld) = self.lyrics_data {
            self.studio.push_undo(&ld.lines);
        }
        let data = self.lyrics_data.get_or_insert_with(|| LyricsData {
            synced: true,
            instrumental: false,
            hold_secs: None,
            lines: Vec::new(),
        });
        data.instrumental = false;
        data.synced = true;
        let insert_idx = data
            .lines
            .iter()
            .position(|l| l.time_secs.map(|t| t > pos).unwrap_or(false))
            .unwrap_or(data.lines.len());
        data.lines.insert(
            insert_idx,
            lyrics::LyricLine {
                time_secs: Some(pos),
                end_secs: None,
                text: String::new(),
            },
        );
        self.studio.selected_idx = Some(insert_idx);
        self.editing_lyric_idx = Some(insert_idx);
        self.editing_lyric_buf.clear();
        self.lyric_edit_cur = TextCursor::default();
        self.editing_lyric_is_new = true;
        self.ensure_anim_timer(true);
    }

    fn studio_apply_delta_to_selection(&mut self, delta: f32) {
        let Some(sel) = self.studio.selected_idx else { return };
        let mode = self.studio.edit_mode;
        let Some(ref mut ldata) = self.lyrics_data else { return };
        if sel >= ldata.lines.len() {
            return;
        }
        let Some(orig_t0) = ldata.lines[sel].time_secs else { return };
        let snapshot = ldata.lines.clone();
        self.studio.push_undo(&snapshot);

        match mode {
            studio::StudioEditMode::Single => {
                let new_t = (orig_t0 + delta).max(0.0);
                let act = new_t - orig_t0;
                ldata.lines[sel].time_secs = Some(new_t);
                if let Some(e) = ldata.lines[sel].end_secs.as_mut() {
                    *e = (*e + act).max(new_t + 0.2);
                }
            }
            studio::StudioEditMode::Ripple => {
                for l in &mut ldata.lines {
                    if let Some(t) = l.time_secs.as_mut() {
                        if *t >= orig_t0 - 0.01 {
                            let new_t = (*t + delta).max(0.0);
                            let act = new_t - *t;
                            *t = new_t;
                            if let Some(e) = l.end_secs.as_mut() {
                                *e = (*e + act).max(new_t + 0.2);
                            }
                        }
                    }
                }
            }
            studio::StudioEditMode::All => {
                for l in &mut ldata.lines {
                    if let Some(t) = l.time_secs.as_mut() {
                        let new_t = (*t + delta).max(0.0);
                        let act = new_t - *t;
                        *t = new_t;
                        if let Some(e) = l.end_secs.as_mut() {
                            *e = (*e + act).max(new_t + 0.2);
                        }
                    }
                }
            }
        }
        self.studio.selected_idx = self.persist_studio_lyrics(Some(sel));
    }

    fn studio_nudge_selected(&mut self, delta: f32) {
        self.studio_apply_delta_to_selection(delta);
    }

    fn studio_snap_selected_to_playhead(&mut self) {
        let Some(sel) = self.studio.selected_idx else { return };
        let pos = self.audio.shared.position_secs().max(0.0);
        let orig_t = self
            .lyrics_data
            .as_ref()
            .and_then(|ld| ld.lines.get(sel))
            .and_then(|l| l.time_secs);
        if let Some(t0) = orig_t {
            self.studio_apply_delta_to_selection(pos - t0);
        }
    }

    fn studio_delete_selected(&mut self) {
        let Some(sel) = self.studio.selected_idx else { return };
        let Some(ref ld) = self.lyrics_data else { return };
        if sel >= ld.lines.len() {
            return;
        }
        self.studio.push_undo(&ld.lines);
        self.delete_lyric_line(sel);
        let new_len = self.lyrics_data.as_ref().map(|d| d.lines.len()).unwrap_or(0);
        self.studio.selected_idx = if new_len == 0 {
            None
        } else {
            Some(sel.min(new_len - 1))
        };
    }

    fn studio_distribute_unsynced(&mut self) {
        let dur = self.audio.shared.duration_secs().max(15.0);
        let Some(ref mut ldata) = self.lyrics_data else { return };
        if ldata.lines.is_empty() {
            return;
        }
        self.studio.push_undo(&ldata.lines);
        let n = ldata.lines.len();
        let start = (dur * 0.04).clamp(1.0, 5.0);
        let end = (dur - 4.0).max(start + 6.0);
        let step = if n > 1 { (end - start) / n as f32 } else { 3.0 };
        for (i, l) in ldata.lines.iter_mut().enumerate() {
            l.time_secs = Some(start + i as f32 * step);
            l.end_secs = None;
        }
        ldata.synced = true;
        self.studio.selected_idx = Some(0);
        self.persist_studio_lyrics(Some(0));
    }

    fn studio_adjust_hold(&mut self, delta: f32) {
        let Some(ref mut ldata) = self.lyrics_data else { return };
        let cur = ldata.hold_secs.unwrap_or(3.0);
        let next = (cur + delta).clamp(0.5, 20.0);
        ldata.hold_secs = Some((next * 2.0).round() * 0.5);
        self.persist_studio_lyrics(self.studio.selected_idx);
    }

    fn studio_reset_hold(&mut self) {
        let Some(ref mut ldata) = self.lyrics_data else { return };
        if ldata.hold_secs.is_some() {
            ldata.hold_secs = None;
            self.persist_studio_lyrics(self.studio.selected_idx);
        }
    }

    fn studio_mouse_down(&mut self, hwnd: HWND, mx: f32, my: f32) -> bool {
        if self.right_tab != RightTab::Lyrics || !self.studio.active || self.current_idx.is_none() {
            return false;
        }
        let dur = self.audio.shared.duration_secs().max(1.0);
        // 1. Правый край блока (изменить момент исчезновения конкретной строки)
        let rhandles = self.studio.layout.block_right_handles.clone();
        for (idx, r) in rhandles.into_iter().rev() {
            if r.contains(mx, my) {
                if let Some(ref ld) = self.lyrics_data {
                    if idx < ld.lines.len() {
                        self.studio.selected_idx = Some(idx);
                        self.studio.drag = Some(studio::StudioDragKind::ResizeBlockEnd {
                            idx,
                            start_mouse_x: mx,
                            orig_lines: ld.lines.clone(),
                            moved: false,
                        });
                        unsafe { SetCapture(hwnd); }
                        return true;
                    }
                }
            }
        }
        // 2. Блок титров (выбор, двойной клик -> редактирование, перетаскивание)
        let brects = self.studio.layout.block_rects.clone();
        for (idx, r) in brects.into_iter().rev() {
            if r.contains(mx, my) {
                let now = Instant::now();
                let is_dbl = self
                    .studio
                    .last_block_click
                    .map(|(pi, pt)| pi == idx && now.duration_since(pt).as_millis() < 360)
                    .unwrap_or(false);
                self.studio.selected_idx = Some(idx);
                if is_dbl {
                    self.studio.last_block_click = None;
                    self.begin_edit_lyric_line(idx);
                    return true;
                }
                self.studio.last_block_click = Some((idx, now));
                if let Some(ref ld) = self.lyrics_data {
                    if idx < ld.lines.len() {
                        self.studio.drag = Some(studio::StudioDragKind::MoveBlock {
                            idx,
                            start_mouse_x: mx,
                            orig_lines: ld.lines.clone(),
                            moved: false,
                        });
                        unsafe { SetCapture(hwnd); }
                        return true;
                    }
                }
            }
        }
        // 3. Линейка / звуковая волна / пустое место на дорожке титров -> скраббинг иглы
        let ruler_r = self.studio.layout.ruler_r;
        let sub_r = self.studio.layout.sub_track_r;
        let wave_r = self.studio.layout.wave_track_r;
        if ruler_r.contains(mx, my) || wave_r.contains(mx, my) || sub_r.contains(mx, my) {
            let track_left = ruler_r.left;
            let t = self.studio.x_to_time(mx, track_left).clamp(0.0, dur);
            self.audio.set_scrubbing(true);
            self.pending_seek = Some((t, Instant::now()));
            self.display_seek_frac = (t / dur).clamp(0.0, 1.0);
            self.audio.seek(t);
            self.studio.drag = Some(studio::StudioDragKind::ScrubPlayhead);
            unsafe { SetCapture(hwnd); }
            return true;
        }
        // 4. Миникарта внизу
        let mm_r = self.studio.layout.minimap_r;
        if mm_r.width() > 10.0 && mm_r.contains(mx, my) {
            let thumb_r = self.studio.layout.minimap_thumb_r;
            let grab_off = if thumb_r.contains(mx, my) {
                mx - thumb_r.left
            } else {
                thumb_r.width() * 0.5
            };
            let mw = mm_r.width().max(1.0);
            let max_scroll = (dur - self.studio.visible_secs()).max(0.0);
            let frac = ((mx - grab_off - mm_r.left) / (mw - thumb_r.width()).max(1.0)).clamp(0.0, 1.0);
            self.studio.scroll_secs = frac * max_scroll;
            self.studio.drag = Some(studio::StudioDragKind::ScrollMinimap { grab_offset_x: grab_off });
            unsafe { SetCapture(hwnd); }
            return true;
        }
        false
    }

    fn studio_mouse_move(&mut self, mx: f32) -> bool {
        let Some(drag) = self.studio.drag.clone() else {
            return false;
        };
        let dur = self.audio.shared.duration_secs().max(1.0);
        let track_left = self.studio.layout.ruler_r.left;
        match drag {
            studio::StudioDragKind::ScrubPlayhead => {
                let t = self.studio.x_to_time(mx, track_left).clamp(0.0, dur);
                self.display_seek_frac = (t / dur).clamp(0.0, 1.0);
                if self.last_seek_drag_send.elapsed().as_millis() >= 20 {
                    self.last_seek_drag_send = Instant::now();
                    self.pending_seek = Some((t, Instant::now()));
                    self.audio.seek(t);
                }
            }
            studio::StudioDragKind::MoveBlock {
                idx,
                start_mouse_x,
                orig_lines,
                moved,
            } => {
                let now_moved = moved || (mx - start_mouse_x).abs() > 2.5;
                if now_moved != moved {
                    if let Some(studio::StudioDragKind::MoveBlock { moved: ref mut m, .. }) =
                        self.studio.drag
                    {
                        *m = now_moved;
                    }
                }
                if !now_moved {
                    return true;
                }
                let raw_dt = (mx - start_mouse_x) / self.studio.px_per_sec.max(1.0);
                let orig_t0 = orig_lines.get(idx).and_then(|l| l.time_secs).unwrap_or(0.0);
                let (_, peaks, _) = self.audio.shared.snapshot_waveform();
                let pos_now = self.audio.shared.position_secs();
                let (snapped_t0, guide) =
                    self.studio
                        .find_snap_time((orig_t0 + raw_dt).max(0.0), pos_now, &peaks, dur);
                self.studio.snap_guide_secs = guide;
                let actual_dt = snapped_t0 - orig_t0;
                let shift_held =
                    unsafe { (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0 };
                let eff_mode = if shift_held {
                    studio::StudioEditMode::Ripple
                } else {
                    self.studio.edit_mode
                };
                if let Some(ref mut ldata) = self.lyrics_data {
                    for (k, orig) in orig_lines.iter().enumerate() {
                        let Some(dest) = ldata.lines.get_mut(k) else { continue };
                        let Some(ot) = orig.time_secs else { continue };
                        let apply = match eff_mode {
                            studio::StudioEditMode::Single => k == idx,
                            studio::StudioEditMode::Ripple => ot >= orig_t0 - 0.01,
                            studio::StudioEditMode::All => true,
                        };
                        if apply {
                            let new_t = (ot + actual_dt).max(0.0);
                            let act = new_t - ot;
                            dest.time_secs = Some(new_t);
                            dest.end_secs = orig.end_secs.map(|e| (e + act).max(new_t + 0.2));
                        } else {
                            dest.time_secs = orig.time_secs;
                            dest.end_secs = orig.end_secs;
                        }
                    }
                }
            }
            studio::StudioDragKind::ResizeBlockEnd {
                idx,
                start_mouse_x,
                orig_lines,
                moved,
            } => {
                let now_moved = moved || (mx - start_mouse_x).abs() > 2.5;
                if now_moved != moved {
                    if let Some(studio::StudioDragKind::ResizeBlockEnd { moved: ref mut m, .. }) =
                        self.studio.drag
                    {
                        *m = now_moved;
                    }
                }
                if !now_moved {
                    return true;
                }
                let raw_end = self.studio.x_to_time(mx, track_left);
                let (_, peaks, _) = self.audio.shared.snapshot_waveform();
                let pos_now = self.audio.shared.position_secs();
                let (snapped_end, guide) =
                    self.studio.find_snap_time(raw_end, pos_now, &peaks, dur);
                self.studio.snap_guide_secs = guide;
                let t_start = orig_lines.get(idx).and_then(|l| l.time_secs).unwrap_or(0.0);
                let next_start = orig_lines
                    .iter()
                    .enumerate()
                    .filter(|&(k, _)| k != idx)
                    .filter_map(|(_, l)| l.time_secs)
                    .filter(|&t| t > t_start + 0.05)
                    .fold(f32::INFINITY, f32::min);
                let next_start = if next_start.is_finite() { next_start } else { dur };
                let max_end = next_start.max(t_start + 0.35);
                let clamped = snapped_end.clamp(t_start + 0.25, max_end);
                if let Some(ref mut ldata) = self.lyrics_data {
                    if let Some(dest) = ldata.lines.get_mut(idx) {
                        dest.end_secs = Some(clamped);
                    }
                }
            }
            studio::StudioDragKind::ScrollMinimap { grab_offset_x } => {
                let mm_r = self.studio.layout.minimap_r;
                let thumb_w = self.studio.layout.minimap_thumb_r.width();
                let mw = mm_r.width().max(1.0);
                let max_scroll = (dur - self.studio.visible_secs()).max(0.0);
                let frac =
                    ((mx - grab_offset_x - mm_r.left) / (mw - thumb_w).max(1.0)).clamp(0.0, 1.0);
                self.studio.scroll_secs = frac * max_scroll;
            }
        }
        true
    }

    fn studio_finish_drag(&mut self, from_capture_lost: bool) -> bool {
        let Some(drag) = self.studio.drag.take() else {
            return false;
        };
        self.studio.snap_guide_secs = None;
        match drag {
            studio::StudioDragKind::ScrubPlayhead => {
                if !from_capture_lost {
                    let dur = self.audio.shared.duration_secs().max(1.0);
                    let target = self.display_seek_frac * dur;
                    self.pending_seek = Some((target, Instant::now()));
                    self.audio.seek(target);
                }
                self.audio.set_scrubbing(false);
            }
            studio::StudioDragKind::MoveBlock {
                idx,
                orig_lines,
                moved,
                ..
            } => {
                if moved {
                    self.studio.push_undo(&orig_lines);
                    self.studio.selected_idx = self.persist_studio_lyrics(Some(idx));
                }
            }
            studio::StudioDragKind::ResizeBlockEnd {
                idx,
                orig_lines,
                moved,
                ..
            } => {
                if moved {
                    self.studio.push_undo(&orig_lines);
                    self.studio.selected_idx = self.persist_studio_lyrics(Some(idx));
                }
            }
            studio::StudioDragKind::ScrollMinimap { .. } => {}
        }
        true
    }
    fn start_fetch_import_playlist(&mut self) {
        let url = self.import_url.trim().to_string();
        if url.is_empty() || self.import_loading {
            return;
        }
        if self.import_downloading {
            self.import_cancel.store(true, Ordering::Relaxed);
            self.import_cancel = Arc::new(AtomicBool::new(false));
            self.import_batch_id = self.import_batch_id.wrapping_add(1);
            self.import_downloading = false;
        }
        self.import_list_id = self.import_list_id.wrapping_add(1);
        self.import_loading = true;
        self.import_error = None;
        self.import_playlist = None;
        self.import_scroll = 0.0;
        self.import_max_scroll = 0.0;
        let lib_dir = PathBuf::from(&self.state.library_dir);
        online::spawn_fetch_import_playlist(
            self.import_list_id,
            url,
            lib_dir,
            self.online_tx.clone(),
            self.hwnd as usize,
            WM_APP_ONLINE,
        );
        self.ensure_anim_timer(true);
    }

    fn start_import_download_all(&mut self) {
        if self.import_downloading {
            return;
        }
        let Some(ref pl) = self.import_playlist else { return };
        let list = pl.tracks.clone();
        if !list.iter().any(|t| {
            matches!(
                t.status,
                online::ImportItemStatus::Pending | online::ImportItemStatus::Failed
            )
        }) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.import_cancel = cancel.clone();
        self.import_batch_id = self.import_batch_id.wrapping_add(1);
        self.import_downloading = true;
        let lib_dir = PathBuf::from(&self.state.library_dir);
        online::spawn_import_download(
            self.import_batch_id,
            list,
            lib_dir,
            cancel,
            self.online_tx.clone(),
            self.hwnd as usize,
            WM_APP_ONLINE,
        );
        self.ensure_anim_timer(true);
    }

    fn start_import_download_one(&mut self, idx: usize) {
        if self.import_downloading {
            return;
        }
        let Some(ref pl) = self.import_playlist else { return };
        let Some(tr) = pl.tracks.iter().find(|t| t.idx == idx).cloned() else { return };
        if matches!(
            tr.status,
            online::ImportItemStatus::Downloading
                | online::ImportItemStatus::Done
                | online::ImportItemStatus::AlreadyExists
        ) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.import_cancel = cancel.clone();
        self.import_batch_id = self.import_batch_id.wrapping_add(1);
        self.import_downloading = true;
        let lib_dir = PathBuf::from(&self.state.library_dir);
        online::spawn_import_download(
            self.import_batch_id,
            vec![tr],
            lib_dir,
            cancel,
            self.online_tx.clone(),
            self.hwnd as usize,
            WM_APP_ONLINE,
        );
        self.ensure_anim_timer(true);
    }

    fn rescan_library_keep_current(&mut self) {
        let cur_path = self
            .current_idx
            .and_then(|i| self.tracks.get(i))
            .map(|t| t.path.clone());
        let dir = PathBuf::from(&self.state.library_dir);
        self.tracks = metadata::scan_directory(&dir);
        self.total_bytes = self.tracks.iter().map(|t| t.file_size).sum();
        self.refilter();
        let new_idx = cur_path
            .as_ref()
            .and_then(|p| self.tracks.iter().position(|t| &t.path == p));
        let same_track = new_idx.is_some();
        self.current_idx = new_idx.or_else(|| if self.tracks.is_empty() { None } else { Some(0) });
        if same_track {
            self.cover_idx = self.current_idx;
            self.lyrics_idx = self.current_idx;
            if let Some(idx) = self.current_idx {
                if self.cover_bmp.is_none() {
                    self.cover_idx = None;
                    self.request_cover(idx);
                }
            }
        } else if let Some(idx) = self.current_idx {
            self.cover_idx = None;
            self.lyrics_idx = None;
            self.request_cover(idx);
            self.request_lyrics(idx);
        } else {
            self.cover_idx = None;
            self.lyrics_idx = None;
            self.cover_bmp = None;
            self.prev_cover_bmp = None;
            self.aura_circle_bmp = None;
            self.aura_rect_bmp = None;
            self.lyrics_data = None;
        }
        self.context_track_idx = None;
        self.book_synced_by_idx.clear();
        self.flow_queue.clear();
        self.flow_history.clear();
        self.refill_flow_queue();
        self.sync_book_covers();
        save_state(&self.state);
    }

    fn retry_auto_lyrics_for_current(&mut self) {
        let Some(idx) = self.current_idx else { return };
        let Some(t) = self.tracks.get(idx) else { return };
        lyrics::reset_lyrics_lrc(&t.path);
        self.lyrics_idx = None;
        self.request_lyrics(idx);
        self.ensure_anim_timer(true);
    }

    fn attach_online_lrc_to_current(&mut self, lrc_idx: usize) {
        let Some(cand) = self.online_lyrics.get(lrc_idx).cloned() else { return };
        let Some(cur_idx) = self.current_idx else {
            self.online_lrc_status = Some(if self.state.language.is_en() {
                "Select a song in your library first".to_string()
            } else {
                "Сначала выберите песню в медиатеке".to_string()
            });
            return;
        };
        let Some(track) = self.tracks.get(cur_idx) else { return };
        match lyrics::save_lyrics_lrc(&track.path, &cand.raw_lrc) {
            Ok(()) => {
                self.lyrics_data = Some(lyrics::parse_lrc(&cand.raw_lrc));
                self.lyrics_idx = Some(cur_idx);
                self.lyrics_loading = false;
                self.active_lyric_idx = None;
                self.lyric_active_anim = -1.0;
                self.lyric_active_vis = 0.0;
                self.lyric_scroll_cur = 0.0;
                self.lyric_scroll_target = 0.0;
                self.online_lrc_status = Some(if self.state.language.is_en() {
                    format!("✓ Saved for \"{}\"", track.title)
                } else {
                    format!("✓ Сохранено для «{}»", track.title)
                });
                self.ensure_anim_timer(true);
            }
            Err(e) => {
                self.online_lrc_status = Some(e);
            }
        }
    }

    unsafe fn delete_track(&mut self, _hwnd: HWND, idx: usize) {
        if self.deleting_anim.is_some() {
            return;
        }
        let Some(path) = self.tracks.get(idx).map(|t| t.path.clone()) else {
            return;
        };
        self.delete_confirm_path = Some(path);
        self.delete_modal_t = 0.0;
        self.search_focused = false;
        self.ensure_anim_timer(true);
    }

    fn start_deleting_track_anim(&mut self, path: PathBuf) {
        self.delete_confirm_path = None;
        if !self.tracks.iter().any(|t| t.path == path) {
            return;
        }
        self.deleting_anim = Some(DeletingTrackAnim {
            path,
            progress: 0.0,
        });
        self.ensure_anim_timer(true);
    }

    fn finalize_delete_track(&mut self, path: &Path) {
        let Some(idx) = self.tracks.iter().position(|t| t.path == path) else {
            return;
        };
        let t = self.tracks[idx].clone();

        let was_cur = self.current_idx == Some(idx);
        let cur_path = if !was_cur {
            self.current_idx
                .and_then(|c| self.tracks.get(c))
                .map(|tr| tr.path.clone())
        } else {
            None
        };
        if was_cur {
            self.audio.stop();
        }

        // Сначала реально удаляем аудиофайл с диска; если файл заблокирован и не удалился — ничего не ломаем
        if t.path.exists() {
            if fs::remove_file(&t.path).is_err() && t.path.exists() {
                // Повторная попытка через 40мс после освобождения хендла аудио-потоком
                thread::sleep(std::time::Duration::from_millis(40));
                if fs::remove_file(&t.path).is_err() && t.path.exists() {
                    self.ensure_anim_timer(true);
                    return;
                }
            }
        }

        if was_cur {
            self.current_idx = None;
            self.cover_bmp = None;
            self.prev_cover_bmp = None;
            self.aura_circle_bmp = None;
            self.aura_rect_bmp = None;
            self.cover_idx = None;
            self.last_cover_bgra = None;
            self.lyrics_data = None;
            self.lyrics_idx = None;
            self.active_lyric_idx = None;
            self.lyric_active_anim = -1.0;
            self.lyric_active_vis = 0.0;
            self.tap_sync_active = false;
            self.tap_sync_idx = 0;
            self.tap_sync_times.clear();
            self.studio.reset_for_track();
            self.editing_lyric_idx = None;
            self.editing_lyric_buf.clear();
            self.editing_lyric_is_new = false;
            self.lyric_edit_cur = TextCursor::default();
            if let Some(pill) = &self.pill {
                unsafe {
                    pill.set_cover_bgra(0, 0, None);
                }
            }
        }

        lyrics::reset_lyrics_lrc(&t.path);
        self.thumb_cache.remove(&t.path);
        self.thumb_pending.remove(&t.path);
        self.book_bgra_cache.remove(&t.path);
        self.book_synced_by_idx.clear();
        self.context_track_idx = None;
        for g in &mut self.state.groups {
            g.tracks.retain(|n| n != &t.file_name);
        }
        self.state.liked_tracks.retain(|n| n != &t.file_name);
        self.state.play_counts.remove(&t.file_name);
        self.state.skip_counts.remove(&t.file_name);

        self.tracks.remove(idx);
        self.total_bytes = self.tracks.iter().map(|tr| tr.file_size).sum();
        self.refilter();

        let new_cur = cur_path
            .as_ref()
            .and_then(|cp| self.tracks.iter().position(|tr| &tr.path == cp));
        if let Some(ci) = new_cur {
            self.current_idx = Some(ci);
            self.cover_idx = Some(ci);
            self.lyrics_idx = Some(ci);
            if self.state.last_track.as_deref() == Some(t.file_name.as_str()) {
                self.state.last_track = Some(self.tracks[ci].file_name.clone());
            }
        } else if was_cur && !self.tracks.is_empty() {
            let next_pos = idx.min(self.tracks.len() - 1);
            self.current_idx = Some(next_pos);
            self.state.last_track = Some(self.tracks[next_pos].file_name.clone());
            self.request_cover(next_pos);
            self.request_lyrics(next_pos);
        } else {
            self.current_idx = None;
            self.cover_idx = None;
            self.lyrics_idx = None;
            if self.state.last_track.as_deref() == Some(t.file_name.as_str()) {
                self.state.last_track = None;
            }
        }

        self.flow_queue.clear();
        self.flow_history.clear();
        self.refill_flow_queue();
        self.sync_book_covers();
        save_state(&self.state);
        self.ensure_anim_timer(true);
    }

    fn find_online_track_mut(&mut self, uid: &str) -> Option<&mut online::OnlineTrack> {
        for col in self.online_results.iter_mut() {
            if let Some(t) = col.iter_mut().find(|x| x.uid == uid) {
                return Some(t);
            }
        }
        None
    }

    fn find_online_track_cloned(&self, uid: &str) -> Option<online::OnlineTrack> {
        for col in self.online_results.iter() {
            if let Some(t) = col.iter().find(|x| x.uid == uid) {
                return Some(t.clone());
            }
        }
        if let Some(ref cached) = self.online_preview_track_cache {
            if cached.uid == uid {
                return Some(cached.clone());
            }
        }
        None
    }

    fn stop_online_preview(&mut self) {
        self.online_preview_req_id.fetch_add(1, Ordering::Relaxed);
        for col in self.online_results.iter_mut() {
            for t in col.iter_mut() {
                t.preview_loading = false;
            }
        }
        self.preview_audio.set_scrubbing(false);
        self.preview_audio.stop();
        self.online_playing_uid = None;
        self.online_preview_paused = false;
        self.online_preview_starting_until = None;
        self.online_preview_error = None;
        self.online_preview_track_cache = None;
        self.online_preview_spec = [0.0; 12];
        self.ensure_anim_timer(true);
    }

    fn start_preview_audio_file(&mut self, uid: String, path: PathBuf, track_dur_hint: f32) {
        self.audio.set_paused(true);
        if let Ok(mut g) = self.preview_audio.shared.last_error.lock() {
            *g = None;
        }
        self.online_playing_uid = Some(uid);
        self.online_preview_paused = false;
        self.online_preview_error = None;
        self.online_preview_starting_until = Some(Instant::now() + std::time::Duration::from_millis(850));
        self.preview_audio.set_volume(self.online_preview_vol);
        // Превью всегда ~30–35 сек: не передаём полную длительность песни (например 230с),
        // чтобы PCM-кеш включился гарантированно и полоска перемотки соответствовала файлу превью.
        let hint = if track_dur_hint.is_finite() && track_dur_hint > 0.5 {
            track_dur_hint.min(35.0)
        } else {
            30.0
        };
        self.preview_audio.play(path, hint);
        self.ensure_anim_timer(true);
    }

    fn toggle_online_preview(&mut self, uid: &str) {
        if self.online_playing_uid.as_deref() == Some(uid) {
            let playing = self.preview_audio.shared.is_playing.load(Ordering::Relaxed);
            if playing {
                self.preview_audio.set_paused(true);
                self.online_preview_paused = true;
                self.online_preview_starting_until = None;
                self.ensure_anim_timer(true);
                return;
            }
            if self.online_preview_paused {
                self.audio.set_paused(true);
                self.preview_audio.set_paused(false);
                self.online_preview_paused = false;
                self.online_preview_starting_until = Some(Instant::now() + std::time::Duration::from_millis(500));
                self.ensure_anim_timer(true);
                return;
            }
            let still_starting = self
                .online_preview_starting_until
                .map(|t| Instant::now() < t)
                .unwrap_or(false);
            if still_starting {
                return;
            }
            // Воспроизведение уже завершилось или упало — перезапускаем с начала ниже
            self.online_playing_uid = None;
        }

        let Some(track) = self.find_online_track_cloned(uid) else {
            return;
        };

        // Снимаем флаг загрузки со старых треков, т.к. новый запрос их отменит
        for col in self.online_results.iter_mut() {
            for t in col.iter_mut() {
                if t.uid != uid {
                    t.preview_loading = false;
                }
            }
        }
        self.online_preview_error = None;
        self.online_preview_track_cache = Some(track.clone());

        if let Some(ref local) = track.local_preview {
            if local.is_file() {
                self.online_preview_req_id.fetch_add(1, Ordering::Relaxed);
                self.start_preview_audio_file(track.uid.clone(), local.clone(), track.duration_secs);
                return;
            }
        }
        if track.preview_loading {
            return;
        }
        if let Some(t) = self.find_online_track_mut(uid) {
            t.preview_loading = true;
            t.error = None;
        }
        if let Some(ref mut c) = self.online_preview_track_cache {
            if c.uid == uid {
                c.preview_loading = true;
                c.error = None;
            }
        }
        let req_id = self
            .online_preview_req_id
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        online::spawn_prepare_preview(
            track,
            req_id,
            self.online_preview_req_id.clone(),
            self.online_tx.clone(),
            self.hwnd as usize,
            WM_APP_ONLINE,
        );
        self.ensure_anim_timer(true);
    }

    fn download_online_track(&mut self, uid: &str) {
        let Some(track) = self.find_online_track_cloned(uid) else {
            return;
        };
        if track.downloading || track.downloaded {
            return;
        }
        if let Some(t) = self.find_online_track_mut(uid) {
            t.downloading = true;
            t.error = None;
        }
        if let Some(ref mut c) = self.online_preview_track_cache {
            if c.uid == uid {
                c.downloading = true;
                c.error = None;
            }
        }
        let attached_lrc = self
            .selected_online_lrc
            .and_then(|i| self.online_lyrics.get(i))
            .map(|c| c.raw_lrc.clone());
        let lib_dir = PathBuf::from(&self.state.library_dir);
        online::spawn_download_track(
            track,
            lib_dir,
            attached_lrc,
            self.online_tx.clone(),
            self.hwnd as usize,
            WM_APP_ONLINE,
        );
        self.ensure_anim_timer(true);
    }

    fn handle_online_events(&mut self) {
        let mut need_rescan = false;
        while let Ok(ev) = self.online_rx.try_recv() {
            match ev {
                online::OnlineEvent::SearchResults {
                    search_id,
                    source,
                    tracks,
                } => {
                    if search_id != self.online_search_id {
                        continue;
                    }
                    let idx = match source {
                        online::OnlineSource::Mp3Catalog => 0,
                        online::OnlineSource::YouTube => 1,
                        online::OnlineSource::SoundCloud => 2,
                    };
                    self.online_loading[idx] = false;
                    match tracks {
                        Ok(list) => {
                            self.online_results[idx] = list;
                            self.online_errors[idx] = None;
                        }
                        Err(e) => {
                            self.online_results[idx].clear();
                            self.online_errors[idx] = Some(e);
                        }
                    }
                }
                online::OnlineEvent::CoverLoaded { search_id, uid, bgra } => {
                    if search_id != self.online_search_id {
                        continue;
                    }
                    let has_target = self
                        .d2d
                        .as_ref()
                        .and_then(|d| d.target.as_ref())
                        .is_some();
                    if bgra.is_some() && !has_target {
                        continue;
                    }
                    let bmp = bgra.and_then(|(w, h, data)| {
                        self.d2d.as_ref().and_then(|d| d.create_bitmap_bgra(w, h, &data))
                    });
                    if self.online_covers.len() > 80 {
                        self.online_covers.clear();
                    }
                    self.online_covers.insert(uid, bmp);
                }
                online::OnlineEvent::PreviewReady {
                    req_id,
                    uid,
                    path,
                    auto_play,
                } => {
                    let is_latest = req_id == self.online_preview_req_id.load(Ordering::Relaxed);
                    let dur_hint = self
                        .find_online_track_cloned(&uid)
                        .map(|t| t.duration_secs)
                        .unwrap_or(30.0);
                    match path {
                        Ok(p) => {
                            if let Some(t) = self.find_online_track_mut(&uid) {
                                t.preview_loading = false;
                                t.local_preview = Some(p.clone());
                                t.error = None;
                            }
                            if let Some(ref mut c) = self.online_preview_track_cache {
                                if c.uid == uid {
                                    c.preview_loading = false;
                                    c.local_preview = Some(p.clone());
                                    c.error = None;
                                }
                            }
                            if auto_play && is_latest {
                                self.start_preview_audio_file(uid, p, dur_hint);
                            }
                        }
                        Err(e) => {
                            if let Some(t) = self.find_online_track_mut(&uid) {
                                t.preview_loading = false;
                                t.error = Some(e.clone());
                            }
                            if let Some(ref mut c) = self.online_preview_track_cache {
                                if c.uid == uid {
                                    c.preview_loading = false;
                                    c.error = Some(e.clone());
                                }
                            }
                            if is_latest {
                                self.online_playing_uid = None;
                                self.online_preview_paused = false;
                                self.online_preview_starting_until = None;
                                self.online_preview_error = Some(e);
                            }
                        }
                    }
                }
                online::OnlineEvent::Downloaded { uid, result } => match result {
                    Ok(_) => {
                        if let Some(t) = self.find_online_track_mut(&uid) {
                            t.downloading = false;
                            t.downloaded = true;
                            t.error = None;
                        }
                        if let Some(ref mut c) = self.online_preview_track_cache {
                            if c.uid == uid {
                                c.downloading = false;
                                c.downloaded = true;
                                c.error = None;
                            }
                        }
                        need_rescan = true;
                    }
                    Err(e) => {
                        if let Some(t) = self.find_online_track_mut(&uid) {
                            t.downloading = false;
                            t.error = Some(e.clone());
                        }
                        if let Some(ref mut c) = self.online_preview_track_cache {
                            if c.uid == uid {
                                c.downloading = false;
                                c.error = Some(e);
                            }
                        }
                    }
                },
                online::OnlineEvent::LyricsResults { search_id, items } => {
                    if search_id != self.online_search_id {
                        continue;
                    }
                    self.online_lyrics_loading = false;
                    match items {
                        Ok(list) => {
                            self.online_lyrics = list;
                            self.online_lyrics_err = None;
                        }
                        Err(e) => {
                            self.online_lyrics.clear();
                            self.online_lyrics_err = Some(e);
                        }
                    }
                }
                online::OnlineEvent::ImportListReady { import_id, result } => {
                    if import_id != self.import_list_id {
                        continue;
                    }
                    self.import_loading = false;
                    self.import_scroll = 0.0;
                    match result {
                        Ok(pl) => {
                            self.import_playlist = Some(pl);
                            self.import_error = None;
                        }
                        Err(e) => {
                            self.import_playlist = None;
                            self.import_error = Some(e);
                        }
                    }
                }
                online::OnlineEvent::ImportTrackUpdate {
                    batch_id,
                    idx,
                    status,
                    error,
                    saved_path,
                } => {
                    if batch_id != self.import_batch_id {
                        continue;
                    }
                    if let Some(ref mut pl) = self.import_playlist {
                        if let Some(tr) = pl.tracks.iter_mut().find(|t| t.idx == idx) {
                            tr.status = status;
                            tr.error = error;
                        }
                    }
                    if saved_path.is_some() {
                        need_rescan = true;
                    }
                }
                online::OnlineEvent::ImportBatchFinished { batch_id } => {
                    if batch_id == self.import_batch_id {
                        self.import_downloading = false;
                    }
                }
            }
        }
        if need_rescan {
            self.rescan_library_keep_current();
        }
        self.ensure_anim_timer(true);
    }

    fn ensure_anim_timer(&mut self, active: bool) {
        if active && !self.anim_running {
            self.last_tick = Instant::now();
            self.anim_running = true;
            self.trimmed_idle = false;
        } else if !active && self.anim_running {
            self.anim_running = false;
            self.high_fps_needed = false;
            if self.timer_period_active {
                unsafe { timeEndPeriod(1); }
                self.timer_period_active = false;
            }
        }
    }

    fn lyrics_view_height(&self) -> f32 {
        (self.list_rect.height() - 74.0).max(140.0)
    }

    fn max_lyric_scroll(&self) -> f32 {
        let count = self.lyrics_data.as_ref().map(|d| d.lines.len()).unwrap_or(0);
        if count == 0 {
            return 0.0;
        }
        let view_h = self.lyrics_view_height();
        let bottom_pad = (view_h * 0.60).max(140.0);
        (count as f32 * LYRIC_ROW_H + 24.0 + bottom_pad - view_h).max(0.0)
    }

    fn step_animations(&mut self) {
        if self.preview_audio.shared.track_ended.swap(false, Ordering::Relaxed) {
            self.online_playing_uid = None;
            self.online_preview_paused = false;
            self.online_preview_starting_until = None;
        }
        let preview_err = self
            .preview_audio
            .shared
            .last_error
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if let Some(err) = preview_err {
            if let Some(uid) = self.online_playing_uid.take() {
                if let Some(t) = self.find_online_track_mut(&uid) {
                    t.preview_loading = false;
                    t.error = Some(err.clone());
                }
                if let Some(ref mut c) = self.online_preview_track_cache {
                    if c.uid == uid {
                        c.preview_loading = false;
                        c.error = Some(err.clone());
                    }
                }
            }
            self.online_preview_paused = false;
            self.online_preview_starting_until = None;
            self.online_preview_error = Some(err);
        }
        if self.preview_audio.shared.is_playing.load(Ordering::Relaxed) {
            self.online_preview_starting_until = None;
        } else if let Some(until) = self.online_preview_starting_until {
            if Instant::now() >= until {
                self.online_preview_starting_until = None;
            }
        }
        if self.audio.shared.track_ended.swap(false, Ordering::Relaxed) {
            if self.state.repeat == RepeatMode::One {
                self.record_track_outcome(false);
                if let Some(idx) = self.current_idx {
                    self.play_track(idx);
                }
            } else {
                self.next_track(false);
            }
        }

        let now = Instant::now();
        let dt = (now - self.last_tick).as_secs_f32().clamp(0.002, 0.05);
        self.last_tick = now;
        self.last_dt = dt;

        // 1. Плавный скролл библиотеки / групп / потока
        let s_diff = self.scroll_target - self.scroll_cur;
        let scroll_moving = s_diff.abs() > 0.2;
        if scroll_moving {
            self.scroll_cur += s_diff * (1.0 - (-14.0 * dt).exp());
        } else {
            self.scroll_cur = self.scroll_target;
        }

        // 2. Переход вкладок Медиатека | Группы | Поток | Титры | Настройки
        let tab_target = self.right_tab.index();
        let tab_diff = tab_target - self.tab_anim;
        let mut tab_moving = tab_diff.abs() > 0.001;
        if tab_moving {
            self.tab_anim += tab_diff * (1.0 - (-10.5 * dt).exp());
        } else {
            self.tab_anim = tab_target;
        }
        if self.tab_fade < 0.999 {
            self.tab_fade = (self.tab_fade + dt * 3.8).min(1.0);
            tab_moving = true;
        } else {
            self.tab_fade = 1.0;
        }

        // 2b. Жидкое появление и закрытие треков в группе
        let mut group_drop_moving = false;
        if self.group_closing {
            if self.group_drop_t > 0.0 {
                self.group_drop_t = (self.group_drop_t - dt * 3.1).max(0.0);
                group_drop_moving = true;
            }
            if self.group_drop_t <= 0.0 {
                self.group_closing = false;
                self.selected_group_id = None;
                self.group_pick_mode = false;
                self.group_drop_t = 1.0;
                self.scroll_cur = 0.0;
                self.scroll_target = 0.0;
            }
        } else if self.group_drop_t < 1.0 {
            self.group_drop_t = (self.group_drop_t + dt * 2.2).min(1.0);
            group_drop_moving = true;
        }

        // 2c. Анимация модалки и капли удаления трека
        let mut delete_modal_moving = false;
        if self.delete_confirm_path.is_some() && self.delete_modal_t < 1.0 {
            self.delete_modal_t = (self.delete_modal_t + dt * 7.2).min(1.0);
            delete_modal_moving = true;
        }
        if self.feedback_open && self.feedback_modal_t < 1.0 {
            self.feedback_modal_t = (self.feedback_modal_t + dt * 7.2).min(1.0);
            delete_modal_moving = true;
        } else if !self.feedback_open && self.feedback_modal_t > 0.0 {
            self.feedback_modal_t = 0.0;
        }
        if let Some(ref mut anim) = self.deleting_anim {
            anim.progress += dt / 0.42;
            if anim.progress >= 1.0 {
                if let Some(done_anim) = self.deleting_anim.take() {
                    self.finalize_delete_track(&done_anim.path);
                }
            }
        }

        // 3. Кроссфейд обложки и появление названия трека
        let mut cover_moving = false;
        if self.cover_fade < 1.0 {
            self.cover_fade = (self.cover_fade + dt * 3.8).min(1.0);
            cover_moving = true;
            if self.cover_fade >= 1.0 {
                self.prev_cover_bmp = None;
            }
        }
        if self.track_text_anim < 1.0 {
            self.track_text_anim = (self.track_text_anim + dt * 4.2).min(1.0);
            cover_moving = true;
        }

        // 3b. Зажатая кнопка быстрой перемотки и двойной тап в песочнице
        if self.hold_seek_dir != 0 {
            let dur_s = self.audio.shared.duration_secs();
            if dur_s > 0.1 {
                let held = self
                    .hold_seek_start
                    .map(|t| t.elapsed().as_secs_f32())
                    .unwrap_or(0.0);
                if held >= 0.25 {
                    if !self.hold_seek_fast {
                        self.hold_seek_fast = true;
                        self.audio.set_scrubbing(true);
                    }
                    let base = (self.state.seek_step_secs.clamp(1.0, 60.0) * 2.5).max(12.0);
                    let accel = 1.0 + ((held - 0.25) * 0.75).min(1.5);
                    self.hold_seek_pos = (self.hold_seek_pos
                        + self.hold_seek_dir as f32 * base * accel * dt)
                        .clamp(0.0, dur_s);
                    self.display_seek_frac = (self.hold_seek_pos / dur_s).clamp(0.0, 1.0);
                }
            }
        }
        if let Some(t0) = self.preview_pending_dot_expand {
            if t0.elapsed().as_millis() >= 230 {
                self.preview_pending_dot_expand = None;
                self.preview_expanded = true;
            }
        }
        if self.preview_dot_tap_flash > 0.005 {
            self.preview_dot_tap_flash = (self.preview_dot_tap_flash - dt * 3.2).max(0.0);
        } else {
            self.preview_dot_tap_flash = 0.0;
        }

        // 4. Активная строка титров + пружинный прыжок и плавный скролл
        let dur = self.audio.shared.duration_secs();
        let pos = if self.hold_seek_fast {
            self.hold_seek_pos
        } else if self.dragging_seek {
            self.drag_seek_frac * dur
        } else if self.preview_dragging_slider == Some(PreviewSlider::Seek) {
            self.preview_drag_seek_frac * dur
        } else {
            self.audio.shared.position_secs()
        };
        if self.tap_sync_active {
            if self.active_lyric_idx != Some(self.tap_sync_idx) {
                self.active_lyric_idx = Some(self.tap_sync_idx);
                self.lyric_bounce_t = 0.0;
            }
        } else if let Some(ldata) = &self.lyrics_data {
            let next_active = lyrics::find_active_line(ldata, pos, dur);
            if next_active != self.active_lyric_idx {
                self.active_lyric_idx = next_active;
                self.lyric_bounce_t = 0.0;
            }
        }
        let mut bounce_moving = false;
        if self.lyric_bounce_t < 1.0 {
            self.lyric_bounce_t = (self.lyric_bounce_t + dt * 2.2).min(1.0);
            bounce_moving = true;
        }
        let cur_lyric_target = if self.tap_sync_active {
            Some(self.tap_sync_idx)
        } else {
            self.active_lyric_idx
        };
        let mut lyric_anim_moving = false;
        let vis_target = if cur_lyric_target.is_some() { 1.0 } else { 0.0 };
        let vis_diff = vis_target - self.lyric_active_vis;
        if vis_diff.abs() > 0.004 {
            self.lyric_active_vis += vis_diff * (1.0 - (-12.0 * dt).exp());
            lyric_anim_moving = true;
        } else {
            self.lyric_active_vis = vis_target;
        }
        if let Some(ti) = cur_lyric_target {
            if self.lyric_active_anim < -0.5 {
                self.lyric_active_anim = ti as f32;
            } else {
                let l_diff = ti as f32 - self.lyric_active_anim;
                if l_diff.abs() > 0.002 {
                    let k = if l_diff.abs() > 8.0 { 18.0 } else { 11.0 };
                    self.lyric_active_anim += l_diff * (1.0 - (-k * dt).exp());
                    lyric_anim_moving = true;
                } else {
                    self.lyric_active_anim = ti as f32;
                }
            }
        }
        let max_ls = self.max_lyric_scroll();
        let manual_hold = self.lyric_manual_until.map(|t| now < t).unwrap_or(false);
        if !manual_hold {
            if let Some(ai) = self.active_lyric_idx {
                let view_h = self.lyrics_view_height();
                let center_target = (ai as f32 * LYRIC_ROW_H - view_h * 0.40).clamp(-12.0, max_ls);
                self.lyric_scroll_target = center_target;
            }
        }
        self.lyric_scroll_target = self.lyric_scroll_target.clamp(-20.0, max_ls);
        let ls_diff = self.lyric_scroll_target - self.lyric_scroll_cur;
        let lyric_scroll_moving = ls_diff.abs() > 0.2;
        if lyric_scroll_moving {
            let k = if manual_hold { 14.0 } else { 7.5 };
            self.lyric_scroll_cur += ls_diff * (1.0 - (-k * dt).exp());
        } else {
            self.lyric_scroll_cur = self.lyric_scroll_target;
        }
        self.lyric_scroll_cur = self.lyric_scroll_cur.clamp(-20.0, max_ls);

        // 5. Плавный скраббер и громкость
        if let Some((_, t0)) = self.pending_seek {
            if t0.elapsed().as_millis() > 350 {
                self.pending_seek = None;
            }
        }
        let seek_target = if self.hold_seek_fast && dur > 0.1 {
            (self.hold_seek_pos / dur).clamp(0.0, 1.0)
        } else if self.dragging_seek {
            self.drag_seek_frac
        } else if self.preview_dragging_slider == Some(PreviewSlider::Seek) {
            self.preview_drag_seek_frac
        } else if let Some((ps, _)) = self.pending_seek {
            if dur > 0.1 {
                (ps / dur).clamp(0.0, 1.0)
            } else {
                0.0
            }
        } else if dur > 0.1 {
            (pos / dur).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let seek_diff = seek_target - self.display_seek_frac;
        let seek_moving = seek_diff.abs() > 0.001;
        let seek_fast = seek_diff.abs() > 0.008 || self.pending_seek.is_some();
        if seek_moving {
            self.display_seek_frac += seek_diff * (1.0 - (-22.0 * dt).exp());
        } else {
            self.display_seek_frac = seek_target;
        }

        let vol_diff = self.state.volume - self.display_vol;
        let vol_moving = !self.dragging_vol && vol_diff.abs() > 0.002;
        if self.dragging_vol {
            self.display_vol = self.state.volume;
        } else if vol_moving {
            self.display_vol += vol_diff * (1.0 - (-24.0 * dt).exp());
        } else {
            self.display_vol = self.state.volume;
        }

        let mx = MOUSE_X.load(Ordering::Relaxed) as f32;
        let my = MOUSE_Y.load(Ordering::Relaxed) as f32;
        let seek_hov = self.dragging_seek
            || RectF::new(
                self.seek_rect.left - 4.0,
                self.seek_rect.top - 10.0,
                self.seek_rect.right + 4.0,
                self.seek_rect.bottom + 10.0,
            )
            .contains(mx, my);
        let vol_hov = self.dragging_vol
            || RectF::new(
                self.vol_rect.left - 4.0,
                self.vol_rect.top - 10.0,
                self.vol_rect.right + 4.0,
                self.vol_rect.bottom + 10.0,
            )
            .contains(mx, my);
        let seek_ht = if seek_hov { 1.0 } else { 0.0 };
        let vol_ht = if vol_hov { 1.0 } else { 0.0 };
        let seek_hov_moving = (seek_ht - self.seek_hover_anim).abs() > 0.008;
        let vol_hov_moving = (vol_ht - self.vol_hover_anim).abs() > 0.008;
        self.seek_hover_anim += (seek_ht - self.seek_hover_anim) * (1.0 - (-18.0 * dt).exp());
        self.vol_hover_anim += (vol_ht - self.vol_hover_anim) * (1.0 - (-18.0 * dt).exp());

        // Дыхание пульсара Потока
        let flow_visible = self.right_tab == RightTab::Flow && !self.main_hidden;
        if flow_visible || self.flow_active {
            self.flow_pulse = (self.flow_pulse + dt * 2.2) % (std::f32::consts::TAU);
        }

        // Мини-студия титров: вспышка сохранения, авто-следование за иглой и зацикливание блока
        if self.studio.saved_flash > 0.0 {
            self.studio.saved_flash = (self.studio.saved_flash - dt).max(0.0);
        }
        let studio_vis = self.right_tab == RightTab::Lyrics && self.studio.active && !self.main_hidden;
        let studio_playing = self.audio.shared.is_playing.load(Ordering::Relaxed);
        if studio_vis && studio_playing && self.studio.drag.is_none() {
            if self.studio.loop_selected {
                if let (Some(sel), Some(ref ldata)) = (self.studio.selected_idx, &self.lyrics_data) {
                    if let Some((b_start, b_end)) =
                        studio::block_time_range(&ldata.lines, sel, dur, ldata.hold_secs)
                    {
                        if pos >= b_end - 0.03 || pos < b_start - 0.15 {
                            self.pending_seek = Some((b_start, Instant::now()));
                            self.audio.seek(b_start);
                        }
                    }
                }
            }
            if self.studio.auto_follow {
                let vis = self.studio.visible_secs();
                if pos > self.studio.scroll_secs + vis * 0.80
                    || pos < self.studio.scroll_secs + vis * 0.08
                {
                    let target = (pos - vis * 0.28).max(0.0);
                    self.studio.scroll_secs += (target - self.studio.scroll_secs) * (1.0 - (-8.5 * dt).exp());
                    self.studio.clamp_scroll(dur);
                }
            }
        }

        // 6. Спектр с пространственным и временным сглаживанием
        let mut raw = [0.0f32; BANDS];
        let playing = self.audio.shared.is_playing.load(Ordering::Relaxed);
        let main_visible = !self.main_hidden && unsafe { IsIconic(self.hwnd) == 0 };
        let pill_visible = self.pill.as_ref().map(|p| unsafe { p.is_visible() }).unwrap_or(false);
        self.audio
            .shared
            .spectrum_enabled
            .store(playing && (main_visible || pill_visible), Ordering::Relaxed);
        if playing && (main_visible || pill_visible) {
            self.audio.shared.read_spectrum(&mut raw);
        }
        if playing
            && self.state.crossfade_secs >= 0.5
            && self.state.repeat != RepeatMode::One
            && !self.crossfade_triggered
            && !self.dragging_seek
            && self.hold_seek_dir == 0
            && self.preview_dragging_slider.is_none()
            && self.studio.drag.is_none()
            && !(self.studio.active && self.studio.loop_selected)
        {
            let can_advance = if self.flow_active || self.state.shuffle || self.state.repeat == RepeatMode::All {
                self.tracks.len() > 1
            } else {
                let list = self.active_playlist_indices();
                self.current_idx
                    .and_then(|c| list.iter().position(|&i| i == c))
                    .map(|p| p + 1 < list.len())
                    .unwrap_or(false)
            };
            let cf = self.state.crossfade_secs.clamp(0.5, 10.0);
            if can_advance && dur > cf + 3.0 && pos > 1.0 && (dur - pos) <= cf {
                self.crossfade_triggered = true;
                self.next_track_with_fade(false, Some(cf));
            }
        }
        let mut smoothed_spatial = [0.0f32; BANDS];
        for i in 0..BANDS {
            let prev = if i > 0 { raw[i - 1] } else { raw[i] };
            let next = if i + 1 < BANDS { raw[i + 1] } else { raw[i] };
            smoothed_spatial[i] = prev * 0.08 + raw[i] * 0.84 + next * 0.08;
        }
        let mut spec_alive = false;
        let atk = 1.0 - (-65.0 * dt).exp();
        let dec = if playing {
            (-12.5 * dt).exp()
        } else {
            (-3.5 * dt).exp()
        };
        let peak_fall = if playing { 0.65 * dt } else { 0.28 * dt };
        for i in 0..BANDS {
            let target = smoothed_spatial[i];
            if target > self.spectrum_smooth[i] {
                self.spectrum_smooth[i] += (target - self.spectrum_smooth[i]) * atk;
            } else {
                self.spectrum_smooth[i] *= dec;
            }
            if self.spectrum_smooth[i] < 0.004 {
                self.spectrum_smooth[i] = 0.0;
            } else {
                spec_alive = true;
            }
            if self.spectrum_smooth[i] >= self.spectrum_peaks[i] {
                self.spectrum_peaks[i] = self.spectrum_smooth[i];
            } else {
                self.spectrum_peaks[i] = (self.spectrum_peaks[i] - peak_fall).max(0.0);
                if self.spectrum_peaks[i] >= 0.004 {
                    spec_alive = true;
                }
            }
        }
        let bass_target = if playing {
            let avg = (self.spectrum_smooth[0]
                + self.spectrum_smooth[1]
                + self.spectrum_smooth[2]
                + self.spectrum_smooth[3])
                * 0.25;
            let pk = self.spectrum_smooth[0]
                .max(self.spectrum_smooth[1] * 0.95)
                .max(self.spectrum_smooth[2] * 0.72);
            (avg * 0.52 + pk * 0.48).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let bass_rate = if bass_target > self.eq_bass_energy { 20.0 } else { 6.5 };
        self.eq_bass_energy += (bass_target - self.eq_bass_energy) * (1.0 - (-bass_rate * dt).exp());
        if self.eq_bass_energy < 0.003 && bass_target == 0.0 {
            self.eq_bass_energy = 0.0;
        }

        let prev_floor = self.book_scroll_pos.floor() as isize;
        let b_scroll_diff = self.book_scroll_target - self.book_scroll_pos;
        let mut book_scroll_moving = false;
        if b_scroll_diff.abs() > 0.001 {
            let bs_alpha = 1.0 - (-7.5 * dt).exp();
            self.book_scroll_pos += b_scroll_diff * bs_alpha;
            book_scroll_moving = true;
        } else {
            self.book_scroll_pos = self.book_scroll_target;
        }
        let new_floor = self.book_scroll_pos.floor() as isize;
        if new_floor != prev_floor {
            self.book_offset = new_floor.max(1);
            self.sync_book_covers();
        }

        let hover_moving = self
            .hover_slots
            .iter()
            .any(|s| s.weight > 0.01 && s.weight < 0.99);

        let pill_moving = if pill_visible {
            let snap = self.build_pill_snapshot();
            if let Some(pill) = &self.pill {
                unsafe { pill.sync(snap, dt) }
            } else {
                false
            }
        } else {
            false
        };

        // Анимация живой песочницы в настройках
        self.dot_pulse_phase = (self.dot_pulse_phase + dt * 2.4) % std::f32::consts::TAU;
        if !self.preview_expanded && self.preview_book_open {
            self.preview_book_open = false;
        }
        let p_exp_target = if self.preview_expanded { 1.0 } else { 0.0 };
        let p_exp_alpha = 1.0 - (-16.0 * dt).exp();
        let mut preview_moving = false;
        if (p_exp_target - self.preview_expand_t).abs() > 0.002 {
            self.preview_expand_t += (p_exp_target - self.preview_expand_t) * p_exp_alpha;
            preview_moving = true;
        } else {
            self.preview_expand_t = p_exp_target;
        }
        let p_book_target = if self.preview_book_open && self.preview_expanded { 1.0 } else { 0.0 };
        let p_book_alpha = 1.0 - (-10.0 * dt).exp();
        if (p_book_target - self.preview_book_t).abs() > 0.002 {
            self.preview_book_t += (p_book_target - self.preview_book_t) * p_book_alpha;
            preview_moving = true;
        } else {
            self.preview_book_t = p_book_target;
        }
        let cur_title_ref = self
            .current_idx
            .and_then(|i| self.tracks.get(i))
            .map(|t| t.title.as_str())
            .unwrap_or("Derzan Sound");
        if self.preview_last_title != cur_title_ref {
            self.preview_last_title = cur_title_ref.to_string();
            self.preview_title_intro_elapsed = 0.0;
            self.preview_lyric_swap_t = 0.0;
            preview_moving = true;
        }
        let settings_tab_vis = self.right_tab == RightTab::Settings && !self.main_hidden;
        let preview_dot_forced = self.settings_room == SettingsRoom::Dot;
        let preview_compact_active = !preview_dot_forced && !self.state.pill_vertical && !self.preview_expanded;
        if settings_tab_vis && preview_compact_active && (self.state.pill_compact_big_lyrics || self.state.pill_compact_eq_mode) {
            self.preview_title_intro_elapsed = (self.preview_title_intro_elapsed + dt).min(60.0);
            let intro_dur = self.state.pill_title_intro_secs.clamp(1.0, 6.0);
            let want_lyr = self.preview_title_intro_elapsed >= intro_dur;
            let target = if want_lyr { 1.0 } else { 0.0 };
            if (target - self.preview_lyric_swap_t).abs() > 0.002 {
                self.preview_lyric_swap_t += (target - self.preview_lyric_swap_t) * (1.0 - (-5.5 * dt).exp());
                preview_moving = true;
            } else {
                self.preview_lyric_swap_t = target;
            }
            if !want_lyr {
                preview_moving = true;
            }
        } else if self.preview_lyric_swap_t > 0.002 {
            self.preview_lyric_swap_t = (self.preview_lyric_swap_t - dt * 6.0).max(0.0);
            preview_moving = true;
        } else {
            self.preview_lyric_swap_t = 0.0;
        }
        if settings_tab_vis && self.settings_room == SettingsRoom::Pill {
            self.preview_demo_timer += dt;
            if self.preview_demo_timer >= 2.8 {
                self.preview_demo_timer = 0.0;
                self.preview_demo_idx = (self.preview_demo_idx + 1) % 4;
            }
            let live_sub = match (&self.lyrics_data, self.active_lyric_idx) {
                (Some(ld), Some(ai)) if ld.synced => ld
                    .lines
                    .get(ai)
                    .map(|l| l.text.as_str())
                    .unwrap_or(""),
                _ => "",
            };
            let demo_lines = if self.state.language.is_en() {
                [
                    "Large synced lyrics appear here…",
                    "Smooth line transitions without jumps",
                    "Text adapts to the pill width",
                    "Pick any side for cover glow",
                ]
            } else {
                [
                    "Здесь крупно появятся субтитры трека…",
                    "Плавный переход строк без рывков",
                    "Текст подстраивается под ширину капли",
                    "Выбирай любую сторону подсветки обложки",
                ]
            };
            let shown_sub = if !live_sub.is_empty() {
                live_sub
            } else {
                demo_lines[self.preview_demo_idx % demo_lines.len()]
            };
            if shown_sub != self.preview_cur_subtitle {
                self.preview_prev_subtitle =
                    std::mem::replace(&mut self.preview_cur_subtitle, shown_sub.to_string());
                self.preview_sub_slide_t = if self.state.pill_smooth_subtitles { 0.0 } else { 1.0 };
                preview_moving = true;
            }
            if self.preview_sub_slide_t < 0.999 {
                if self.state.pill_smooth_subtitles {
                    self.preview_sub_slide_t = (self.preview_sub_slide_t + dt * 4.8).min(1.0);
                    preview_moving = true;
                } else {
                    self.preview_sub_slide_t = 1.0;
                }
            }
        }
        let mut p_hov_idx: Option<usize> = None;
        let p_slots = self.book_neighbor_slots();
        if self.preview_book_t > 0.15 {
            for k in 0..5 {
                if let Some(r) = self.preview_book_card_rects[k] {
                    if r.contains(mx, my) {
                        p_hov_idx = p_slots.get(k).map(|(i, _)| *i);
                        break;
                    }
                }
            }
        }
        for (idx, _) in &p_slots {
            self.preview_book_hover_map.entry(*idx).or_insert(0.0);
        }
        let pbh_alpha = 1.0 - (-14.0 * dt).exp();
        let mut p_drop = Vec::new();
        for (&idx, val) in self.preview_book_hover_map.iter_mut() {
            let tgt = if p_hov_idx == Some(idx) { 1.0 } else { 0.0 };
            if (tgt - *val).abs() > 0.004 {
                *val += (tgt - *val) * pbh_alpha;
                preview_moving = true;
            } else {
                *val = tgt;
                if tgt == 0.0 && !p_slots.iter().any(|(i, _)| *i == idx) {
                    p_drop.push(idx);
                }
            }
        }
        for k in p_drop {
            self.preview_book_hover_map.remove(&k);
        }
        let p_orient_target = if self.state.pill_vertical { 1.0 } else { 0.0 };
        let p_orient_diff = p_orient_target - self.preview_orient_t;
        if p_orient_diff.abs() > 0.001 {
            let step = (dt * 3.8).min(p_orient_diff.abs());
            self.preview_orient_t += p_orient_diff.signum() * step;
            preview_moving = true;
        } else {
            self.preview_orient_t = p_orient_target;
        }
        let settings_pulse_preview = self.right_tab == RightTab::Settings
            && !self.main_hidden
            && self.state.pill_dot_pulse_level > 0.01;
        let eq_preview_vis = main_visible
            && self.right_tab == RightTab::Settings
            && self.settings_room == SettingsRoom::Customization;
        if self.state.eq_color_mode == EqColorMode::Auto && ((main_visible && (playing || spec_alive)) || eq_preview_vis) {
            self.eq_auto_hue = (self.eq_auto_hue + dt * 42.0) % 360.0;
        }
        let any_text_focused = self.search_focused
            || self.online_search_focused
            || self.import_url_focused
            || self.app_name_focused
            || self.creating_group
            || (self.feedback_open && self.feedback_focus != 0)
            || (self.editing_lyric_idx.is_some() && self.right_tab == RightTab::Lyrics);
        if any_text_focused {
            self.caret_blink_t = (self.caret_blink_t + dt) % 1.06;
        } else {
            self.caret_blink_t = 0.0;
        }
        let any_settings_drag = self.dragging_dot_size
            || self.dragging_seek_step
            || self.dragging_crossfade
            || self.dragging_translucency
            || self.dragging_dot_pulse
            || self.dragging_pulse_sharp
            || self.dragging_title_intro
            || self.dragging_light_fill
            || self.dragging_compact_w
            || self.dragging_compact_h
            || self.dragging_bg_dim
            || self.dragging_bg_intensity
            || self.dragging_bg_blur
            || self.dragging_bg_fill_main
            || self.dragging_bg_fill_pill_c
            || self.dragging_bg_fill_pill_e
            || self.dragging_bg_fill_vpill_c
            || self.dragging_bg_fill_vpill_e
            || self.dragging_eq_intensity
            || self.eq_brush_painting;

        // Плавные переходы комнат настроек, слайдеров, режима Студии и чипов Потока
        let mut settings_anim_moving = false;
        let sr_target = self.settings_room.index();
        let sr_diff = sr_target - self.settings_room_anim;
        if sr_diff.abs() > 0.001 {
            self.settings_room_anim += sr_diff * (1.0 - (-10.0 * dt).exp());
            settings_anim_moving = true;
        } else {
            self.settings_room_anim = sr_target;
        }
        if self.settings_room_fade < 0.999 {
            self.settings_room_fade = (self.settings_room_fade + dt * 3.4).min(1.0);
            settings_anim_moving = true;
        } else {
            self.settings_room_fade = 1.0;
        }
        let slider_targets = [
            (self.state.pill_dot_size.clamp(12.0, 56.0) - 12.0) / 44.0,
            (self.state.seek_step_secs.round().clamp(1.0, 60.0) - 1.0) / 59.0,
            self.state.crossfade_secs.clamp(0.0, 10.0) / 10.0,
            self.state.translucency_pct.round().clamp(0.0, 100.0) / 100.0,
            self.state.pill_dot_pulse_level.clamp(0.0, 1.0),
            self.state.pulse_sharpness.clamp(0.0, 1.0),
            (self.state.pill_title_intro_secs.clamp(1.0, 6.0) - 1.0) / 5.0,
            self.state.pill_light_fill.clamp(0.0, 1.0),
            (self.state.pill_compact_w.clamp(240.0, 500.0) - 240.0) / 260.0,
            (self.state.pill_compact_h.clamp(42.0, 80.0) - 42.0) / 38.0,
            self.state.bg_image_dim.clamp(0.0, 1.0),
            self.state.bg_color_intensity.clamp(0.0, 1.0),
            self.state.bg_blur.clamp(0.0, 1.0),
            self.state.bg_fill_main.clamp(0.0, 1.0),
            self.state.bg_fill_pill_compact.clamp(0.0, 1.0),
            self.state.bg_fill_pill_expanded.clamp(0.0, 1.0),
            self.state.bg_fill_vpill_compact.clamp(0.0, 1.0),
            self.state.bg_fill_vpill_expanded.clamp(0.0, 1.0),
            self.state.eq_bass_intensity.clamp(0.0, 1.0),
            0.0,
        ];
        let slider_drags = [
            self.dragging_dot_size,
            self.dragging_seek_step,
            self.dragging_crossfade,
            self.dragging_translucency,
            self.dragging_dot_pulse,
            self.dragging_pulse_sharp,
            self.dragging_title_intro,
            self.dragging_light_fill,
            self.dragging_compact_w,
            self.dragging_compact_h,
            self.dragging_bg_dim,
            self.dragging_bg_intensity,
            self.dragging_bg_blur,
            self.dragging_bg_fill_main,
            self.dragging_bg_fill_pill_c,
            self.dragging_bg_fill_pill_e,
            self.dragging_bg_fill_vpill_c,
            self.dragging_bg_fill_vpill_e,
            self.dragging_eq_intensity,
            false,
        ];
        let sl_alpha = 1.0 - (-18.0 * dt).exp();
        for k in 0..20 {
            let tgt = slider_targets[k];
            if slider_drags[k] {
                self.settings_sliders_anim[k] = tgt;
            } else {
                let d = tgt - self.settings_sliders_anim[k];
                if d.abs() > 0.002 {
                    self.settings_sliders_anim[k] += d * sl_alpha;
                    settings_anim_moving = true;
                } else {
                    self.settings_sliders_anim[k] = tgt;
                }
            }
        }

        let mut studio_mode_moving = false;
        let sm_target = if self.studio.active { 1.0 } else { 0.0 };
        let sm_diff = sm_target - self.studio_mode_anim;
        if sm_diff.abs() > 0.003 {
            self.studio_mode_anim += sm_diff * (1.0 - (-15.0 * dt).exp());
            studio_mode_moving = true;
        } else {
            self.studio_mode_anim = sm_target;
        }
        if self.studio_mode_fade < 0.999 {
            self.studio_mode_fade = (self.studio_mode_fade + dt * 5.5).min(1.0);
            studio_mode_moving = true;
        } else {
            self.studio_mode_fade = 1.0;
        }

        let mut flow_mood_moving = false;
        let fm_target = self.flow_mood.index();
        let fm_diff = fm_target - self.flow_mood_anim;
        if fm_diff.abs() > 0.003 {
            self.flow_mood_anim += fm_diff * (1.0 - (-15.0 * dt).exp());
            flow_mood_moving = true;
        } else {
            self.flow_mood_anim = fm_target;
        }

        self.onboarding.step_animations(dt, self.state.language.is_en());
        let onboarding_anim = self.onboarding.is_animating();

        let mut morph_moving = false;
        if let Some(morph) = &self.morph {
            if unsafe { morph.is_active() } {
                let (done, reveal_now) = unsafe { morph.step(dt) };
                morph_moving = !done;
                if reveal_now {
                    match self.morph_pending_dir.take() {
                        Some(MorphDir::PillToMain) => {
                            self.main_hidden = false;
                            unsafe {
                                force_window_to_front(self.hwnd);
                                InvalidateRect(self.hwnd, ptr::null(), 0);
                                UpdateWindow(self.hwnd);
                            }
                        }
                        Some(MorphDir::MainToPill) => {
                            if let Some(pill) = &self.pill {
                                let snap2 = self.build_pill_snapshot();
                                unsafe {
                                    pill.sync(snap2, 0.016);
                                    pill.show_immediate();
                                }
                            }
                            self.book_synced_by_idx.clear();
                            self.sync_book_covers();
                        }
                        None => {}
                    }
                }
            }
        }

        if main_visible {
            unsafe { InvalidateRect(self.hwnd, ptr::null(), 0); }
        }
        self.high_fps_needed = scroll_moving
            || tab_moving
            || group_drop_moving
            || cover_moving
            || bounce_moving
            || lyric_anim_moving
            || lyric_scroll_moving
            || seek_fast
            || vol_moving
            || seek_hov_moving
            || vol_hov_moving
            || hover_moving
            || pill_moving
            || preview_moving
            || book_scroll_moving
            || morph_moving
            || settings_anim_moving
            || studio_mode_moving
            || flow_mood_moving
            || onboarding_anim
            || self.deleting_anim.is_some()
            || delete_modal_moving
            || self.dragging_vol
            || self.dragging_seek
            || self.dragging_scroll
            || any_settings_drag
            || self.hold_seek_dir != 0
            || self.preview_dragging_slider.is_some()
            || self.studio.drag.is_some()
            || self.studio.saved_flash > 0.01
            || (main_visible && (playing || spec_alive))
            || (pill_visible && (playing || spec_alive))
            || (eq_preview_vis && self.state.eq_color_mode != EqColorMode::Monochrome);

        let preview_audio_playing = self.preview_audio.shared.is_playing.load(Ordering::Relaxed);
        let preview_starting = self
            .online_preview_starting_until
            .map(|t| Instant::now() < t)
            .unwrap_or(false);
        let online_any_loading = self.right_tab == RightTab::Online
            && (self.online_loading.iter().any(|&b| b)
                || self.online_lyrics_loading
                || self.online_preview_track_cache.as_ref().is_some_and(|t| t.preview_loading)
                || self.online_results.iter().any(|col| col.iter().any(|t| t.preview_loading || t.downloading)));

        // Плавный скролл и переключение фильтров в Онлайн-поиске
        let online_s_diff = self.online_list_scroll_target - self.online_list_scroll;
        let online_scroll_moving = online_s_diff.abs() > 0.25;
        if online_scroll_moving {
            self.online_list_scroll += online_s_diff * (1.0 - (-15.0 * dt).exp());
        } else {
            self.online_list_scroll = self.online_list_scroll_target;
        }
        let online_f_diff = self.online_filter.index() - self.online_filter_anim;
        let online_filter_moving = online_f_diff.abs() > 0.002;
        if online_filter_moving {
            self.online_filter_anim += online_f_diff * (1.0 - (-14.0 * dt).exp());
        } else {
            self.online_filter_anim = self.online_filter.index();
        }

        // Мини-эквалайзер для предпрослушки в поиске
        let mut preview_spec_alive = false;
        if preview_audio_playing {
            let mut raw = [0.0f32; crate::audio::BANDS];
            self.preview_audio.shared.read_spectrum(&mut raw);
            let atk = 1.0 - (-28.0 * dt).exp();
            let rel = 1.0 - (-11.0 * dt).exp();
            for i in 0..12 {
                let target = ((raw[i * 2] + raw[i * 2 + 1]) * 0.5).clamp(0.0, 1.0);
                let cur = self.online_preview_spec[i];
                let next = if target > cur {
                    cur + (target - cur) * atk
                } else {
                    cur + (target - cur) * rel
                };
                self.online_preview_spec[i] = next;
                if next > 0.01 {
                    preview_spec_alive = true;
                }
            }
        } else {
            let rel = 1.0 - (-12.0 * dt).exp();
            for v in self.online_preview_spec.iter_mut() {
                *v *= 1.0 - rel;
                if *v > 0.006 {
                    preview_spec_alive = true;
                } else {
                    *v = 0.0;
                }
            }
        }

        self.high_fps_needed = self.high_fps_needed
            || online_scroll_moving
            || online_filter_moving
            || (main_visible && (preview_audio_playing || preview_starting || preview_spec_alive));

        let want_hi_res = self.anim_running && self.high_fps_needed;
        if want_hi_res && !self.timer_period_active {
            unsafe { timeBeginPeriod(1); }
            self.timer_period_active = true;
        } else if !want_hi_res && self.timer_period_active {
            unsafe { timeEndPeriod(1); }
            self.timer_period_active = false;
        }

        if !playing
            && !preview_audio_playing
            && !preview_starting
            && !preview_spec_alive
            && !online_scroll_moving
            && !online_filter_moving
            && !online_any_loading
            && !scroll_moving
            && !tab_moving
            && !group_drop_moving
            && !cover_moving
            && !bounce_moving
            && !lyric_anim_moving
            && !lyric_scroll_moving
            && !seek_moving
            && !vol_moving
            && !seek_hov_moving
            && !vol_hov_moving
            && !self.dragging_vol
            && !self.dragging_seek
            && !self.dragging_scroll
            && !flow_visible
            && !spec_alive
            && !hover_moving
            && !pill_moving
            && !preview_moving
            && !book_scroll_moving
            && !settings_pulse_preview
            && !settings_anim_moving
            && !studio_mode_moving
            && !flow_mood_moving
            && !onboarding_anim
            && !any_settings_drag
            && !any_text_focused
            && !(eq_preview_vis && self.state.eq_color_mode != EqColorMode::Monochrome)
            && self.hold_seek_dir == 0
            && self.preview_pending_dot_expand.is_none()
            && self.preview_dot_tap_flash <= 0.005
            && self.preview_dragging_slider.is_none()
            && !morph_moving
            && self.deleting_anim.is_none()
            && !delete_modal_moving
            && self.studio.drag.is_none()
            && self.studio.saved_flash <= 0.01
        {
            self.ensure_anim_timer(false);
        }
    }

    fn begin_seek_hold(&mut self, dir: i8) -> bool {
        let dur = self.audio.shared.duration_secs();
        if dur <= 0.1 {
            return false;
        }
        self.hold_seek_dir = dir.signum();
        self.hold_seek_start = Some(Instant::now());
        self.hold_seek_fast = false;
        self.hold_seek_pos = self.audio.shared.position_secs().clamp(0.0, dur);
        self.ensure_anim_timer(true);
        true
    }

    fn end_seek_hold(&mut self) {
        let dir = self.hold_seek_dir;
        if dir == 0 {
            return;
        }
        let was_fast = self.hold_seek_fast;
        self.hold_seek_dir = 0;
        self.hold_seek_start = None;
        self.hold_seek_fast = false;
        self.audio.set_scrubbing(false);

        let dur = self.audio.shared.duration_secs();
        if dur <= 0.1 {
            return;
        }
        let target = if was_fast {
            self.hold_seek_pos.clamp(0.0, dur)
        } else {
            let cur = self.audio.shared.position_secs();
            let step = self.state.seek_step_secs.clamp(1.0, 60.0);
            (cur + dir as f32 * step).clamp(0.0, dur)
        };
        self.lyric_manual_until = None;
        self.pending_seek = Some((target, Instant::now()));
        self.audio.seek(target);
        self.display_seek_frac = (target / dur).clamp(0.0, 1.0);
        self.ensure_anim_timer(true);
    }

    pub(crate) fn display_app_name(&self) -> &str {
        let trimmed = self.state.app_name.trim();
        if trimmed.is_empty() {
            "DERZAN SOUND"
        } else {
            trimmed
        }
    }

    fn sync_window_title(&self) {
        if self.hwnd.is_null() {
            return;
        }
        let w = wide(self.display_app_name());
        unsafe {
            SetWindowTextW(self.hwnd, w.as_ptr());
        }
    }

    fn invalidate_d2d_bitmaps(&mut self) {
        self.cover_bmp = None;
        self.prev_cover_bmp = None;
        self.aura_circle_bmp = None;
        self.aura_rect_bmp = None;
        self.new_group_avatar_bmp = None;
        self.custom_bg_bmp = None;
        self.custom_bg_blur_px = u32::MAX;
        self.custom_avatar_bmp = None;
        self.custom_avatar_loaded_path = None;
        self.custom_avatar_failed_path = None;
        self.thumb_cache.clear();
        self.thumb_pending.clear();
        self.group_avatars.clear();
        self.online_covers.clear();
        for th in &mut self.feedback_thumbs {
            if matches!(th, FeedbackThumb::Loaded(_)) {
                *th = FeedbackThumb::Pending;
            }
        }
        if let Some(d2d) = &mut self.d2d {
            d2d.clear_bitmap_brush_cache();
        }
    }

    fn ensure_custom_bitmaps(&mut self, d2d: &D2DContext) {
        let desired_blur_px = (self.state.bg_blur.clamp(0.0, 1.0) * 28.0).round() as u32;
        if self.custom_bg_loaded_path != self.state.bg_image_path {
            self.custom_bg_bmp = None;
            self.custom_bg_raw = None;
            self.custom_bg_loaded_path = self.state.bg_image_path.clone();
            self.custom_bg_blur_px = u32::MAX;
            if let Some(ref p_str) = self.state.bg_image_path {
                self.custom_bg_raw = metadata::decode_image_file_bgra_max(Path::new(p_str), 1400);
            }
        }
        if self.custom_bg_raw.is_some()
            && (self.custom_bg_bmp.is_none() || self.custom_bg_blur_px != desired_blur_px)
        {
            if let Some((bw, bh, ref raw)) = self.custom_bg_raw {
                let blurred;
                let bytes: &[u8] = if desired_blur_px > 0 {
                    blurred = metadata::blur_bgra(bw, bh, raw, desired_blur_px);
                    &blurred
                } else {
                    raw
                };
                self.custom_bg_bmp = d2d.create_bitmap_bgra(bw, bh, bytes);
                self.custom_bg_blur_px = desired_blur_px;
            }
        }
        let avatar_changed = self.custom_avatar_loaded_path != self.state.app_avatar_path;
        let avatar_failed = self.state.app_avatar_path.is_some()
            && self.custom_avatar_failed_path == self.state.app_avatar_path;
        if avatar_changed
            || (self.state.app_avatar_path.is_some() && self.custom_avatar_bmp.is_none() && !avatar_failed)
        {
            self.custom_avatar_bmp = None;
            self.custom_avatar_loaded_path = self.state.app_avatar_path.clone();
            self.custom_avatar_failed_path = None;
            if let Some(ref p_str) = self.state.app_avatar_path {
                if let Some((w, h, bgra)) =
                    metadata::decode_image_file_rounded_bgra(Path::new(p_str), 96, 18.0)
                {
                    self.custom_avatar_bmp = d2d.create_bitmap_bgra(w, h, &bgra);
                    if self.custom_avatar_bmp.is_none() {
                        self.custom_avatar_failed_path = Some(p_str.clone());
                    }
                } else {
                    self.custom_avatar_failed_path = Some(p_str.clone());
                }
            }
        }
    }

    fn effective_bg_rgb(&self, fill_strength: f32) -> [u8; 3] {
        let [cr, cg, cb] = self.state.bg_color;
        let inten = (self.state.bg_color_intensity.clamp(0.0, 1.0) * fill_strength.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        let dim = self.state.bg_image_dim.clamp(0.0, 1.0);
        let dark_mul = if self.state.bg_image_path.is_some() {
            1.0
        } else {
            1.0 - dim * 0.78
        };
        let tr = (cr as f32 * dark_mul).clamp(0.0, 255.0);
        let tg = (cg as f32 * dark_mul).clamp(0.0, 255.0);
        let tb = (cb as f32 * dark_mul).clamp(0.0, 255.0);
        [
            (9.0 + (tr - 9.0) * inten).round().clamp(0.0, 255.0) as u8,
            (9.0 + (tg - 9.0) * inten).round().clamp(0.0, 255.0) as u8,
            (11.0 + (tb - 11.0) * inten).round().clamp(0.0, 255.0) as u8,
        ]
    }

    fn surface_tint_params(&self) -> (D2D1_COLOR_F, f32) {
        if !self.state.bg_tint_surfaces {
            return (rgba(9, 9, 11, 1.0), 0.0);
        }
        let [br, bg, bb] = self.effective_bg_rgb(self.state.bg_fill_main);
        let mix = (0.44 * self.state.bg_color_intensity.clamp(0.0, 1.0) * self.state.bg_fill_main.clamp(0.0, 1.0)).clamp(0.0, 0.55);
        (rgb(br, bg, bb), mix)
    }

    fn tint_surface(&self, base: D2D1_COLOR_F) -> D2D1_COLOR_F {
        let (tc, mix) = self.surface_tint_params();
        if mix <= 0.005 {
            return base;
        }
        let mut out = lerp_color(base, tc, mix);
        out.a = base.a;
        out
    }

    fn tint_card_grad(&self, top: D2D1_COLOR_F, bot: D2D1_COLOR_F) -> (D2D1_COLOR_F, D2D1_COLOR_F) {
        (self.tint_surface(top), self.tint_surface(bot))
    }

    fn apply_window_translucency(&self) {
        if self.hwnd.is_null() {
            return;
        }
        unsafe {
            let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE_IDX);
            if (ex & WS_EX_LAYERED_FLAG) != 0 {
                SetLayeredWindowAttributes(self.hwnd, 0, 255, LWA_ALPHA_FLAG);
                SetWindowLongW(self.hwnd, GWL_EXSTYLE_IDX, ex & !WS_EX_LAYERED_FLAG);
            }
        }
    }

    fn sync_pill_config(&self) {
        if let Some(pill) = &self.pill {
            let sharp = if self.state.pulse_sharp_enabled {
                self.state.pulse_sharpness.clamp(0.0, 1.0)
            } else {
                0.0
            };
            unsafe {
                pill.set_config(
                    self.state.pill_dot_mode,
                    self.state.pill_dot_size,
                    self.state.pill_vertical,
                    self.state.pill_dot_double_tap_pause,
                    self.state.seek_step_secs,
                    self.state.translucency_enabled,
                    self.state.translucency_pct,
                    self.state.pill_dot_pulse_level,
                    self.state.pill_dot_pulse_style,
                    sharp,
                );
                pill.set_compact_settings(
                    self.state.pill_compact_w,
                    self.state.pill_compact_h,
                    self.state.pill_compact_big_lyrics,
                    self.state.pill_compact_eq_mode,
                    self.state.pill_title_intro_secs,
                    self.state.pill_light_fill,
                    self.state.pill_light_fill_mode,
                    self.state.pill_smooth_subtitles,
                    self.state.pill_subtitle_dir,
                    false,
                );
            }
        }
    }

    fn apply_preview_slider(&mut self, kind: PreviewSlider, mx: f32, my: f32) {
        match kind {
            PreviewSlider::Seek => {
                let dur = self.audio.shared.duration_secs();
                if dur > 0.1 {
                    let frac = if self.preview_seek_vertical {
                        let h = self.preview_seek_rect.height().max(1.0);
                        ((self.preview_seek_rect.bottom - my) / h).clamp(0.0, 1.0)
                    } else {
                        let w = self.preview_seek_rect.width().max(1.0);
                        ((mx - self.preview_seek_rect.left) / w).clamp(0.0, 1.0)
                    };
                    self.preview_drag_seek_frac = frac;
                    self.display_seek_frac = frac;
                }
            }
            PreviewSlider::Volume => {
                let w = self.preview_vol_rect.width().max(1.0);
                let v = ((mx - self.preview_vol_rect.left) / w).clamp(0.0, 1.0);
                self.state.volume = v;
                self.display_vol = v;
                self.audio.set_volume(v);
            }
        }
    }

    fn update_ram(&mut self) {
        unsafe {
            let mut pmc: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            if GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) != 0 {
                self.ram_mb = pmc.WorkingSetSize as f32 / (1024.0 * 1024.0);
            }
        }
    }

    fn trim_working_set(&mut self) {
        unsafe {
            let _ = EmptyWorkingSet(GetCurrentProcess());
        }
        self.trimmed_idle = true;
        self.update_ram();
    }

    fn build_pill_snapshot(&self) -> PillSnapshot {
        let is_en = self.state.language.is_en();
        let (title, artist) = self
            .current_idx
            .and_then(|i| self.tracks.get(i))
            .map(|t| (t.title.clone(), display_artist(&t.artist, is_en).to_string()))
            .unwrap_or_else(|| ("Derzan Sound".to_string(), "".to_string()));
        let subtitle = match (&self.lyrics_data, self.active_lyric_idx) {
            (Some(ld), Some(ai)) if ld.synced => ld
                .lines
                .get(ai)
                .map(|l| l.text.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let bars = [
            self.spectrum_smooth[1],
            self.spectrum_smooth[5],
            self.spectrum_smooth[10],
            self.spectrum_smooth[15],
            self.spectrum_smooth[20],
        ];
        let dur_secs = self.audio.shared.duration_secs();
        let pos_secs = if self.hold_seek_fast {
            self.hold_seek_pos
        } else if self.dragging_seek {
            self.drag_seek_frac * dur_secs
        } else if self.preview_dragging_slider == Some(PreviewSlider::Seek) {
            self.preview_drag_seek_frac * dur_secs
        } else if let Some((ps, _)) = self.pending_seek {
            ps
        } else {
            self.audio.shared.position_secs()
        };
        let scroll_frac = (self.book_scroll_pos - self.book_scroll_pos.floor()).clamp(0.0, 1.0);
        PillSnapshot {
            title,
            subtitle,
            artist,
            is_playing: self.audio.shared.is_playing.load(Ordering::Relaxed),
            pos_secs,
            dur_secs,
            volume: self.state.volume,
            bars,
            spectrum: self.spectrum_smooth,
            peaks: self.spectrum_peaks,
            edge_rgb: self.cover_edge_rgb,
            ring_rgb: self.cover_ring_rgb,
            book_tracks: self.book_neighbor_slots(),
            book_scroll_frac: scroll_frac,
            book_scroll_pos: self.book_scroll_pos,
            bg_color: self.state.bg_color,
            bg_color_intensity: self.state.bg_color_intensity,
            bg_dim: self.state.bg_image_dim,
            bg_blur: self.state.bg_blur,
            bg_image_path: self.state.bg_image_path.clone(),
            bg_fill_pill_compact: self.state.bg_fill_pill_compact,
            bg_fill_pill_expanded: self.state.bg_fill_pill_expanded,
            bg_fill_vpill_compact: self.state.bg_fill_vpill_compact,
            bg_fill_vpill_expanded: self.state.bg_fill_vpill_expanded,
            dot_ring_color: self.state.pill_dot_ring_color,
            eq_cover_color: self.state.pill_eq_cover_color,
            eq_colors: self.cover_eq_colors,
            is_en,
        }
    }

    fn visible_main_rect(&self) -> RectF {
        unsafe {
            let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            if DwmGetWindowAttribute(
                self.hwnd,
                9, // DWMWA_EXTENDED_FRAME_BOUNDS
                &mut rc as *mut _ as *mut _,
                std::mem::size_of::<RECT>() as u32,
            ) == 0
                && rc.right > rc.left + 100
                && rc.bottom > rc.top + 100
            {
                return rect_to_screen(rc);
            }
            if GetWindowRect(self.hwnd, &mut rc) != 0
                && rc.right > rc.left + 100
                && rc.bottom > rc.top + 100
            {
                return rect_to_screen(rc);
            }
        }
        self.last_main_rect.unwrap_or_else(|| unsafe {
            let sx = GetSystemMetrics(SM_CXSCREEN) as f32;
            let sy = GetSystemMetrics(SM_CYSCREEN) as f32;
            let x = ((sx - 1080.0) * 0.5).max(20.0);
            let y = ((sy - 700.0) * 0.5).max(20.0);
            RectF::new(x, y, x + 1080.0, y + 700.0)
        })
    }

    fn capture_main_snapshot(&self, main_r: RectF) -> Option<(u32, u32, Vec<u8>)> {
        let w = main_r.width().round() as i32;
        let h = main_r.height().round() as i32;
        if w < 64 || h < 64 {
            return None;
        }
        unsafe {
            let screen_dc = GetDC(ptr::null_mut());
            if screen_dc.is_null() {
                return None;
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                ReleaseDC(ptr::null_mut(), screen_dc);
                return None;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed(); 1],
            };
            let mut bits: *mut std::ffi::c_void = ptr::null_mut();
            let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
            if dib.is_null() || bits.is_null() {
                if !dib.is_null() {
                    DeleteObject(dib as _);
                }
                DeleteDC(mem_dc);
                ReleaseDC(ptr::null_mut(), screen_dc);
                return None;
            }
            let old = SelectObject(mem_dc, dib as _);
            let ok = BitBlt(
                mem_dc,
                0,
                0,
                w,
                h,
                screen_dc,
                main_r.left.round() as i32,
                main_r.top.round() as i32,
                SRCCOPY,
            );
            let res = if ok != 0 {
                let len = (w as usize) * (h as usize) * 4;
                let slice = std::slice::from_raw_parts(bits as *const u8, len);
                let mut vec = slice.to_vec();
                for px in vec.chunks_exact_mut(4) {
                    px[3] = 255;
                }
                Some((w as u32, h as u32, vec))
            } else {
                None
            };
            SelectObject(mem_dc, old);
            DeleteObject(dib as _);
            DeleteDC(mem_dc);
            ReleaseDC(ptr::null_mut(), screen_dc);
            res
        }
    }

    fn hide_to_pill(&mut self) {
        save_state(&self.state);
        let iconic = unsafe { IsIconic(self.hwnd) != 0 };
        if !iconic {
            unsafe {
                UpdateWindow(self.hwnd);
            }
        }
        let main_r = if iconic {
            self.last_main_rect.unwrap_or_else(|| self.visible_main_rect())
        } else {
            let r = self.visible_main_rect();
            self.last_main_rect = Some(r);
            r
        };
        let mut pt0 = POINT { x: 0, y: 0 };
        let top_inset = if !iconic {
            unsafe {
                if ClientToScreen(self.hwnd, &mut pt0) != 0 {
                    (pt0.y as f32 - main_r.top).clamp(24.0, 48.0)
                } else {
                    self.last_main_top_inset
                }
            }
        } else {
            self.last_main_top_inset
        };
        self.last_main_top_inset = top_inset;
        if !iconic {
            if let Some(snap) = self.capture_main_snapshot(main_r) {
                self.last_main_snapshot = Some(snap);
            }
        }
        if let Some(morph) = &self.morph {
            unsafe { morph.cancel(); }
        }
        self.morph_pending_dir = None;
        self.main_hidden = true;
        self.thumb_cache.clear();
        self.thumb_pending.clear();
        self.book_synced_by_idx.clear();
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
            let (title, artist) = self
                .current_idx
                .and_then(|i| self.tracks.get(i))
                .map(|t| (t.title.clone(), display_artist(&t.artist, self.state.language.is_en()).to_string()))
                .unwrap_or_else(|| ("Derzan Sound".to_string(), "".to_string()));
            let (end_rect, end_radius) = if let Some(pill) = &self.pill {
                pill.collapsed_screen_rect()
            } else {
                let sx = GetSystemMetrics(SM_CXSCREEN) as f32;
                let p_left = (sx - 382.0) * 0.5;
                (RectF::new(p_left, 10.0, p_left + 382.0, 62.0), 26.0)
            };
            if let Some(morph) = &self.morph {
                let cov = self.last_cover_bgra.as_ref().map(|(w, h, b)| (*w, *h, b.as_slice()));
                let msnap = self.last_main_snapshot.as_ref().map(|(w, h, b)| (*w, *h, b.as_slice()));
                self.morph_pending_dir = Some(MorphDir::MainToPill);
                morph.start(
                    MorphParams {
                        dir: MorphDir::MainToPill,
                        start_rect: main_r,
                        end_rect,
                        start_radius: 10.0,
                        end_radius,
                        main_top_inset: top_inset,
                        title,
                        artist,
                    },
                    cov,
                    msnap,
                );
            } else if let Some(pill) = &self.pill {
                let snap = self.build_pill_snapshot();
                pill.sync(snap, 0.016);
                pill.show();
                self.book_synced_by_idx.clear();
                self.sync_book_covers();
            }
        }
        self.ensure_anim_timer(true);
        self.trim_working_set();
    }

    fn restore_from_tray(&mut self) {
        unsafe {
            if self.morph_pending_dir == Some(MorphDir::MainToPill) {
                if let Some(morph) = &self.morph {
                    morph.cancel();
                }
                self.morph_pending_dir = None;
            }
            let pill_was_vis = self.pill.as_ref().map(|p| p.is_visible()).unwrap_or(false);
            if pill_was_vis {
                if let (Some(pill), Some(morph)) = (&self.pill, &self.morph) {
                    let (start_rect, start_radius) = pill.current_screen_rect();
                    pill.hide();
                    self.book_synced_by_idx.clear();
                    let end_rect = self.last_main_rect.unwrap_or_else(|| self.visible_main_rect());
                    let (title, artist) = self
                        .current_idx
                        .and_then(|i| self.tracks.get(i))
                        .map(|t| (t.title.clone(), display_artist(&t.artist, self.state.language.is_en()).to_string()))
                        .unwrap_or_else(|| ("Derzan Sound".to_string(), "".to_string()));
                    let cov = self.last_cover_bgra.as_ref().map(|(w, h, b)| (*w, *h, b.as_slice()));
                    let msnap = self.last_main_snapshot.as_ref().map(|(w, h, b)| (*w, *h, b.as_slice()));
                    self.morph_pending_dir = Some(MorphDir::PillToMain);
                    morph.start(
                        MorphParams {
                            dir: MorphDir::PillToMain,
                            start_rect,
                            end_rect,
                            start_radius,
                            end_radius: 10.0,
                            main_top_inset: self.last_main_top_inset,
                            title,
                            artist,
                        },
                        cov,
                        msnap,
                    );
                    self.ensure_anim_timer(true);
                    return;
                }
            }
            if let Some(pill) = &self.pill {
                pill.hide();
                self.book_synced_by_idx.clear();
            }
            self.main_hidden = false;
            force_window_to_front(self.hwnd);
        }
        self.ensure_anim_timer(true);
        unsafe { InvalidateRect(self.hwnd, ptr::null(), 0); }
    }

    fn hover_weight(&mut self, id: u64, hovered: bool) -> f32 {
        let alpha = 1.0 - (-16.0 * self.last_dt.max(0.008)).exp();
        if let Some(slot) = self.hover_slots.iter_mut().find(|s| s.id == id) {
            slot.seen = true;
            let target = if hovered { 1.0 } else { 0.0 };
            slot.weight += (target - slot.weight) * alpha;
            if (slot.weight - target).abs() < 0.006 {
                slot.weight = target;
            }
            slot.weight
        } else {
            let w = if hovered { 0.3 } else { 0.0 };
            self.hover_slots.push(HoverSlot {
                id,
                weight: w,
                seen: true,
            });
            w
        }
    }
}

pub fn run() {
    unsafe {
        run_window();
    }
}

unsafe fn run_window() {
    let instance: HINSTANCE = GetModuleHandleW(ptr::null());
    let class_name = wide(CLASS_NAME);
    let title = wide(WINDOW_TITLE);

    let embedded_icon = LoadImageW(
        instance,
        1usize as *const u16,
        IMAGE_ICON,
        0,
        0,
        LR_DEFAULTSIZE | LR_SHARED,
    );
    let icon = if !embedded_icon.is_null() {
        embedded_icon
    } else {
        LoadImageW(
            ptr::null_mut(),
            32512usize as *const u16,
            IMAGE_ICON,
            0,
            0,
            LR_DEFAULTSIZE | LR_SHARED,
        )
    };

    let cursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(window_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: icon,
        hCursor: cursor,
        hbrBackground: ptr::null_mut(),
        lpszMenuName: ptr::null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: icon,
    };
    RegisterClassExW(&wc);

    let state = load_state();
    let initial_vol = state.volume;
    let init_preview_orient = if state.pill_vertical { 1.0 } else { 0.0 };
    let init_settings_room = if state.pill_dot_mode { SettingsRoom::Dot } else { SettingsRoom::Pill };
    let init_settings_sliders = [
        (state.pill_dot_size.clamp(12.0, 56.0) - 12.0) / 44.0,
        (state.seek_step_secs.round().clamp(1.0, 60.0) - 1.0) / 59.0,
        state.crossfade_secs.clamp(0.0, 10.0) / 10.0,
        state.translucency_pct.round().clamp(0.0, 100.0) / 100.0,
        state.pill_dot_pulse_level.clamp(0.0, 1.0),
        state.pulse_sharpness.clamp(0.0, 1.0),
        (state.pill_title_intro_secs.clamp(1.0, 6.0) - 1.0) / 5.0,
        state.pill_light_fill.clamp(0.0, 1.0),
        (state.pill_compact_w.clamp(240.0, 500.0) - 240.0) / 260.0,
        (state.pill_compact_h.clamp(42.0, 80.0) - 42.0) / 38.0,
        state.bg_image_dim.clamp(0.0, 1.0),
        state.bg_color_intensity.clamp(0.0, 1.0),
        state.bg_blur.clamp(0.0, 1.0),
        state.bg_fill_main.clamp(0.0, 1.0),
        state.bg_fill_pill_compact.clamp(0.0, 1.0),
        state.bg_fill_pill_expanded.clamp(0.0, 1.0),
        state.bg_fill_vpill_compact.clamp(0.0, 1.0),
        state.bg_fill_vpill_expanded.clamp(0.0, 1.0),
        state.eq_bass_intensity.clamp(0.0, 1.0),
        0.0,
    ];
    let init_app_name_buf = if state.app_name.trim().is_empty() {
        "DERZAN SOUND".to_string()
    } else {
        state.app_name.clone()
    };
    let init_settings_room_anim = init_settings_room.index();
    let audio = AudioEngine::spawn(initial_vol);
    let tracks = metadata::scan_directory(Path::new(&state.library_dir));
    let total_bytes: u64 = tracks.iter().map(|t| t.file_size).sum();

    let (cover_req_tx, cover_req_rx) = mpsc::channel::<(usize, PathBuf)>();
    let (cover_res_tx, cover_res_rx) = mpsc::channel::<CoverMsg>();

    let (thumb_req_tx, thumb_req_rx) = mpsc::channel::<PathBuf>();
    let (thumb_res_tx, thumb_res_rx) = mpsc::channel::<ThumbMsg>();

    let (lyrics_req_tx, lyrics_req_rx) = mpsc::channel::<(usize, PathBuf, String, String, f32)>();
    let (lyrics_res_tx, lyrics_res_rx) = mpsc::channel::<LyricsMsg>();
    let (online_tx, online_rx) = mpsc::channel::<online::OnlineEvent>();
    let (sync_tx, sync_rx) = mpsc::channel::<SyncEvent>();
    let (update_tx, update_rx) = mpsc::channel::<updater::UpdateEvent>();
    let preview_audio = AudioEngine::spawn(0.75);

    let initial_idx = state
        .last_track
        .as_ref()
        .and_then(|name| tracks.iter().position(|t| &t.file_name == name))
        .or_else(|| if tracks.is_empty() { None } else { Some(0) });
    set_en_global(state.language.is_en());
    let init_onboarding = onboarding::OnboardingState::new(state.onboarding_done, state.language);

    let ui_destroyed_flag = Arc::new(AtomicBool::new(false));
    let rng_seed = {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        (nanos ^ ((std::process::id() as u64) << 32) ^ 0x9E37_79B9_7F4A_7C15) | 1
    };

    let mut ui = Box::new(UiState {
        hwnd: ptr::null_mut(),
        d2d: D2DContext::new().ok(),
        audio,
        state,
        tracks,
        filtered_indices: Vec::new(),
        total_bytes,
        current_idx: initial_idx,
        cover_idx: None,
        cover_bmp: None,
        prev_cover_bmp: None,
        aura_circle_bmp: None,
        aura_rect_bmp: None,
        cover_fade: 1.0,
        track_text_anim: 1.0,
        cover_tx: cover_req_tx,
        cover_rx: cover_res_rx,
        thumb_cache: HashMap::new(),
        thumb_pending: HashSet::new(),
        thumb_tx: thumb_req_tx,
        thumb_rx: thumb_res_rx,
        lyrics_idx: None,
        lyrics_loading: false,
        lyrics_data: None,
        lyrics_tx: lyrics_req_tx,
        lyrics_rx: lyrics_res_rx,
        right_tab: RightTab::Library,
        tab_anim: 0.0,
        tab_fade: 1.0,
        tab_slide_dir: 1.0,
        active_lyric_idx: None,
        lyric_bounce_t: 1.0,
        lyric_active_anim: -1.0,
        lyric_active_vis: 0.0,
        lyric_scroll_cur: 0.0,
        lyric_scroll_target: 0.0,
        lyric_manual_until: None,
        creating_group: false,
        new_group_name: String::new(),
        new_group_avatar: None,
        new_group_avatar_bmp: None,
        pending_group_track: None,
        selected_group_id: None,
        group_drop_t: 1.0,
        group_closing: false,
        group_pick_mode: false,
        active_play_group: None,
        group_avatars: HashMap::new(),
        context_track_idx: None,
        flow_active: false,
        flow_mood: FlowMood::Mix,
        flow_mood_anim: 0.0,
        flow_source_group: None,
        flow_queue: Vec::new(),
        flow_history: VecDeque::new(),
        flow_pulse: 0.0,
        search_query: String::new(),
        search_focused: false,
        search_cur: TextCursor::default(),
        search_text_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        scroll_cur: 0.0,
        scroll_target: 0.0,
        max_scroll: 0.0,
        spectrum_smooth: [0.0; BANDS],
        spectrum_peaks: [0.0; BANDS],
        eq_bass_energy: 0.0,
        ram_mb: 0.0,
        last_dt: 0.016,
        last_tick: Instant::now(),
        anim_running: false,
        trimmed_idle: false,
        muted_prev_vol: initial_vol.max(0.25),
        display_seek_frac: 0.0,
        display_vol: initial_vol,
        seek_hover_anim: 0.0,
        vol_hover_anim: 0.0,
        dragging_seek: false,
        drag_seek_frac: 0.0,
        pending_seek: None,
        last_seek_drag_send: Instant::now() - std::time::Duration::from_secs(1),
        last_drag_repaint: Instant::now(),
        dragging_vol: false,
        dragging_scroll: false,
        drag_scroll_offset: 0.0,
        seek_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        vol_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        list_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        scroll_viewport_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        scrollbar_thumb_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        rng_seed,
        hover_slots: Vec::with_capacity(64),
        hit_zones: Vec::with_capacity(64),
        pill: None,
        morph: None,
        morph_pending_dir: None,
        last_main_rect: None,
        last_main_top_inset: 32.0,
        last_main_snapshot: None,
        last_cover_bgra: None,
        cover_edge_rgb: [230, 232, 245],
        cover_ring_rgb: [[230, 232, 245]; BANDS],
        cover_eq_colors: [[215, 220, 232]; BANDS],
        tray_added: false,
        tray_icon: icon,
        main_hidden: false,
        force_quit: false,
        modal_dialog_open: false,
        ui_destroyed_flag: ui_destroyed_flag.clone(),
        settings_room: init_settings_room,
        settings_room_anim: init_settings_room_anim,
        settings_room_fade: 1.0,
        settings_room_dir: 1.0,
        settings_sliders_anim: init_settings_sliders,
        app_name_focused: false,
        app_name_buf: init_app_name_buf,
        app_name_cur: TextCursor::default(),
        app_name_text_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        group_name_cur: TextCursor::default(),
        group_name_text_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        lyric_edit_cur: TextCursor::default(),
        lyric_edit_text_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        online_cur: TextCursor::default(),
        online_text_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        import_cur: TextCursor::default(),
        import_text_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        feedback_open: false,
        feedback_modal_t: 0.0,
        feedback_kind: 0,
        feedback_title: String::new(),
        feedback_title_cur: TextCursor::default(),
        feedback_title_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        feedback_body: String::new(),
        feedback_body_cur: TextCursor::default(),
        feedback_body_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        feedback_focus: 1,
        feedback_photos: Vec::new(),
        feedback_thumbs: Vec::new(),
        feedback_include_sysinfo: true,
        feedback_status: None,
        update_tx,
        update_rx,
        update_checking: false,
        update_downloading: false,
        update_progress: 0.0,
        update_downloaded_bytes: 0,
        update_total_bytes: 0,
        update_available: None,
        update_up_to_date: false,
        update_error: None,
        caret_blink_t: 0.0,
        last_text_click: None,
        bg_dim_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_bg_dim: false,
        bg_intensity_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_bg_intensity: false,
        bg_blur_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_bg_blur: false,
        bg_fill_main_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_bg_fill_main: false,
        bg_fill_pill_c_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_bg_fill_pill_c: false,
        bg_fill_pill_e_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_bg_fill_pill_e: false,
        bg_fill_vpill_c_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_bg_fill_vpill_c: false,
        bg_fill_vpill_e_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_bg_fill_vpill_e: false,
        eq_intensity_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_eq_intensity: false,
        eq_brush_color: [255, 72, 138],
        eq_brush_painting: false,
        eq_preview_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        eq_auto_hue: 0.0,
        custom_bg_bmp: None,
        custom_bg_raw: None,
        custom_bg_blur_px: u32::MAX,
        custom_bg_loaded_path: None,
        custom_avatar_bmp: None,
        custom_avatar_loaded_path: None,
        custom_avatar_failed_path: None,
        studio_mode_anim: 0.0,
        studio_mode_fade: 1.0,
        dragging_dot_size: false,
        dot_size_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_seek_step: false,
        seek_step_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_crossfade: false,
        crossfade_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        crossfade_triggered: false,
        dragging_translucency: false,
        translucency_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_dot_pulse: false,
        dot_pulse_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_pulse_sharp: false,
        pulse_sharp_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_title_intro: false,
        title_intro_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_light_fill: false,
        light_fill_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_compact_w: false,
        compact_w_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        dragging_compact_h: false,
        compact_h_slider_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        preview_title_intro_elapsed: 0.0,
        preview_lyric_swap_t: 0.0,
        preview_last_title: String::new(),
        preview_prev_subtitle: String::new(),
        preview_cur_subtitle: String::new(),
        preview_sub_slide_t: 1.0,
        preview_demo_timer: 0.0,
        preview_demo_idx: 0,
        high_fps_needed: false,
        timer_period_active: false,
        dot_pulse_phase: 0.0,
        book_open: false,
        book_offset: 1,
        book_scroll_pos: 1.0,
        book_scroll_target: 1.0,
        preview_book_open: false,
        preview_book_t: 0.0,
        preview_book_card_rects: [None, None, None, None, None],
        preview_book_hover_map: HashMap::new(),
        book_bgra_cache: HashMap::new(),
        book_synced_by_idx: HashMap::new(),
        hold_seek_dir: 0,
        hold_seek_start: None,
        hold_seek_fast: false,
        hold_seek_pos: 0.0,
        preview_expanded: false,
        preview_expand_t: 0.0,
        preview_orient_t: init_preview_orient,
        preview_dragging_slider: None,
        preview_drag_seek_frac: 0.0,
        preview_pending_dot_expand: None,
        preview_dot_tap_flash: 0.0,
        preview_seek_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        preview_vol_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        preview_seek_vertical: false,
        preview_body_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        preview_hit_zones: Vec::with_capacity(16),
        online_tx,
        online_rx,
        online_query: String::new(),
        online_search_focused: false,
        online_search_box_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        online_search_id: 0,
        online_latest_search_id: Arc::new(AtomicU64::new(0)),
        online_preview_req_id: Arc::new(AtomicU64::new(0)),
        online_results: [Vec::new(), Vec::new(), Vec::new()],
        online_loading: [false, false, false],
        online_errors: [None, None, None],
        online_covers: HashMap::new(),
        preview_audio,
        online_playing_uid: None,
        online_preview_paused: false,
        online_preview_starting_until: None,
        online_preview_error: None,
        online_preview_track_cache: None,
        online_preview_spec: [0.0; 12],
        online_preview_vol: 0.75,
        online_filter: OnlineFilter::All,
        online_filter_anim: 0.0,
        online_list_scroll: 0.0,
        online_list_scroll_target: 0.0,
        online_list_max_scroll: 0.0,
        online_list_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        online_seek_bars: Vec::new(),
        online_vol_bars: Vec::new(),
        online_dragging_seek: None,
        online_dragging_vol: None,
        online_lyrics: Vec::new(),
        online_lyrics_loading: false,
        online_lyrics_err: None,
        selected_online_lrc: None,
        online_lrc_status: None,
        online_import_mode: false,
        import_url: String::new(),
        import_url_focused: false,
        import_loading: false,
        import_error: None,
        import_playlist: None,
        import_downloading: false,
        import_list_id: 0,
        import_batch_id: 0,
        import_cancel: Arc::new(AtomicBool::new(false)),
        import_scroll: 0.0,
        import_max_scroll: 0.0,
        import_list_rect: RectF::new(0.0, 0.0, 0.0, 0.0),
        sync_tx,
        sync_rx,
        sync_busy: false,
        sync_status: String::new(),
        tap_sync_active: false,
        tap_sync_idx: 0,
        tap_sync_times: Vec::new(),
        studio: studio::StudioState::new(),
        delete_confirm_path: None,
        delete_modal_t: 0.0,
        deleting_anim: None,
        editing_lyric_idx: None,
        editing_lyric_buf: String::new(),
        editing_lyric_is_new: false,
        onboarding: init_onboarding,
    });
    ui.refilter();
    ui.refill_flow_queue();
    ui.update_ram();

    let win_w = 1080;
    let win_h = 700;
    let sx = GetSystemMetrics(SM_CXSCREEN);
    let sy = GetSystemMetrics(SM_CYSCREEN);
    let px = ((sx - win_w) / 2).max(40);
    let py = ((sy - win_h) / 2).max(40);

    let ui_ptr = Box::into_raw(ui);
    let hwnd = CreateWindowExW(
        0,
        class_name.as_ptr(),
        title.as_ptr(),
        WS_OVERLAPPEDWINDOW | WS_VISIBLE,
        px,
        py,
        win_w,
        win_h,
        ptr::null_mut(),
        ptr::null_mut(),
        instance,
        ui_ptr as *const _,
    );

    if hwnd.is_null() {
        if !ui_destroyed_flag.load(Ordering::Acquire) {
            drop(Box::from_raw(ui_ptr));
        }
        return;
    }

    // Поток декодирования обложки
    let hwnd_cov = hwnd as usize;
    thread::Builder::new()
        .name("derzan-cover".into())
        .spawn(move || {
            while let Ok((_idx, mut path)) = cover_req_rx.recv() {
                while let Ok((_n_idx, n_path)) = cover_req_rx.try_recv() {
                    path = n_path;
                }
                let decoded = metadata::extract_apic_cover(&path)
                    .and_then(|bytes| metadata::decode_cover_bgra(&bytes, 240));
                if cover_res_tx.send(CoverMsg { path, decoded }).is_ok()
                    && IsWindow(hwnd_cov as HWND) != 0
                {
                    PostMessageW(hwnd_cov as HWND, WM_APP_COVER, 0, 0);
                }
            }
        })
        .ok();

    // Поток миниатюр треков (48x48 пред-скруглённые BGRA)
    let hwnd_th = hwnd as usize;
    thread::Builder::new()
        .name("derzan-thumbs".into())
        .spawn(move || {
            while let Ok(path) = thumb_req_rx.recv() {
                let decoded = metadata::extract_apic_cover(&path)
                    .and_then(|bytes| metadata::decode_cover_rounded_bgra(&bytes, 48, 8.0));
                if thumb_res_tx.send(ThumbMsg { path, decoded }).is_ok()
                    && IsWindow(hwnd_th as HWND) != 0
                {
                    PostMessageW(hwnd_th as HWND, WM_APP_THUMB, 0, 0);
                }
            }
        })
        .ok();

    // Поток загрузки синхронизированных титров
    let hwnd_lyr = hwnd as usize;
    thread::Builder::new()
        .name("derzan-lyrics".into())
        .spawn(move || {
            while let Ok((_idx, mut path, mut artist, mut title, mut dur)) = lyrics_req_rx.recv() {
                while let Ok((_ni, np, na, nt, nd)) = lyrics_req_rx.try_recv() {
                    path = np;
                    artist = na;
                    title = nt;
                    dur = nd;
                }
                let data = lyrics::load_lyrics(&path, &artist, &title, dur);
                if lyrics_res_tx.send(LyricsMsg { path, data }).is_ok()
                    && IsWindow(hwnd_lyr as HWND) != 0
                {
                    PostMessageW(hwnd_lyr as HWND, WM_APP_LYRICS, 0, 0);
                }
            }
        })
        .ok();

    let ui_ref = &mut *ui_ptr;
    ui_ref.pill = PillWindow::create(
        hwnd,
        ui_ref.state.pill_x,
        ui_ref.state.pill_y,
        ui_ref.state.pill_vertical,
        ui_ref.state.pill_dot_mode,
        ui_ref.state.pill_dot_size,
        ui_ref.state.pill_dot_double_tap_pause,
        ui_ref.state.seek_step_secs,
        ui_ref.state.translucency_enabled,
        ui_ref.state.translucency_pct,
        ui_ref.state.pill_dot_pulse_level,
        ui_ref.state.pill_dot_pulse_style,
        if ui_ref.state.pulse_sharp_enabled {
            ui_ref.state.pulse_sharpness
        } else {
            0.0
        },
        ui_ref.state.pill_compact_w,
        ui_ref.state.pill_compact_h,
        ui_ref.state.pill_compact_big_lyrics,
        ui_ref.state.pill_compact_eq_mode,
        ui_ref.state.pill_title_intro_secs,
        ui_ref.state.pill_light_fill,
        ui_ref.state.pill_light_fill_mode,
        ui_ref.state.pill_smooth_subtitles,
        ui_ref.state.pill_subtitle_dir,
    );
    ui_ref.morph = MorphOverlay::create();
    add_tray_icon(hwnd, ui_ref.tray_icon, ui_ref.state.language.is_en());
    ui_ref.tray_added = true;

    if let Some(idx) = ui_ref.current_idx {
        ui_ref.request_cover(idx);
        ui_ref.request_lyrics(idx);
    }
    ui_ref.sync_book_covers();

    let dark: i32 = 1;
    let _ = DwmSetWindowAttribute(hwnd, 20, &dark as *const _ as *const _, 4);
    let caption_col: u32 = 0x000B_0909;
    let _ = DwmSetWindowAttribute(hwnd, 35, &caption_col as *const _ as *const _, 4);
    let border_col: u32 = 0x0028_2424;
    let _ = DwmSetWindowAttribute(hwnd, 34, &border_col as *const _ as *const _, 4);

    SetTimer(hwnd, RAM_TIMER_ID, 2000, None);
    ui_ref.sync_window_title();
    ui_ref.apply_window_translucency();
    updater::spawn_check_update(
        ui_ref.update_tx.clone(),
        hwnd as usize,
        WM_APP_UPDATE,
        ui_ref.state.language.is_en(),
    );
    ShowWindow(hwnd, SW_SHOWNORMAL);
    if ui_ref.onboarding.open {
        ui_ref.ensure_anim_timer(true);
    }
    ui_ref.trim_working_set();

    let mut msg: MSG = std::mem::zeroed();
    'main_loop: loop {
        let alive = GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0;
        if !alive {
            break;
        }
        let anim = (*ui_ptr).anim_running;
        if !anim {
            let r = GetMessageW(&mut msg, ptr::null_mut(), 0, 0);
            if r <= 0 {
                break;
            }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        } else {
            while PeekMessageW(&mut msg, ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == 0x0012 {
                    // WM_QUIT
                    break 'main_loop;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                break;
            }
            let ui = &mut *ui_ptr;
            let main_visible = !ui.main_hidden && IsIconic(hwnd) == 0;
            let pill_visible = ui.pill.as_ref().map(|p| p.is_visible()).unwrap_or(false);
            let step_ms = if ui.high_fps_needed {
                14.0
            } else if !main_visible && !pill_visible {
                250.0
            } else if !main_visible && pill_visible {
                50.0
            } else if ui.right_tab == RightTab::Lyrics && ui.studio.active {
                33.0
            } else {
                42.0
            };
            let elapsed_ms = ui.last_tick.elapsed().as_secs_f32() * 1000.0;
            if elapsed_ms >= step_ms {
                ui.step_animations();
                if main_visible {
                    UpdateWindow(hwnd);
                }
            } else {
                let wait_ms = (step_ms - elapsed_ms).ceil().clamp(1.0, 250.0) as u32;
                MsgWaitForMultipleObjects(0, ptr::null(), 0, wait_ms, QS_ALLINPUT_FLAG);
            }
        }
    }
    if GetWindowLongPtrW(hwnd, GWLP_USERDATA) != 0 && (*ui_ptr).timer_period_active {
        timeEndPeriod(1);
        (*ui_ptr).timer_period_active = false;
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        let ui_ptr = cs.lpCreateParams as *mut UiState;
        (*ui_ptr).hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, ui_ptr as isize);
        return 1;
    }

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut UiState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let ui = &mut *ptr;

    match msg {
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam as *mut MINMAXINFO);
            mmi.ptMinTrackSize.x = 860;
            mmi.ptMinTrackSize.y = 560;
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            let w = (lparam & 0xFFFF) as u32;
            let h = ((lparam >> 16) & 0xFFFF) as u32;
            let mut need_invalidate = false;
            if let Some(d2d) = &mut ui.d2d {
                if !d2d.resize(w, h) {
                    need_invalidate = true;
                }
            }
            if need_invalidate {
                ui.invalidate_d2d_bitmaps();
            }
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_SETCURSOR => {
            let ht = (lparam & 0xFFFF) as u32;
            if ht == 1 {
                let id = if OVER_TEXT_INPUT.load(Ordering::Relaxed) {
                    IDC_IBEAM
                } else if OVER_CLICKABLE.load(Ordering::Relaxed) {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                SetCursor(LoadCursorW(ptr::null_mut(), id));
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_MOUSEMOVE => {
            let mx = (lparam & 0xFFFF) as i16 as i32;
            let my = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            MOUSE_X.store(mx, Ordering::Relaxed);
            MOUSE_Y.store(my, Ordering::Relaxed);

            if let Some((ref uid, r)) = ui.online_dragging_seek.clone() {
                let frac = ((mx as f32 - r.left) / r.width().max(1.0)).clamp(0.0, 1.0);
                if ui.online_playing_uid.as_deref() == Some(uid.as_str()) {
                    let dur = ui.preview_audio.shared.duration_secs().max(1.0);
                    ui.preview_audio.seek(frac * dur);
                }
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if let Some(r) = ui.online_dragging_vol {
                let v = ((mx as f32 - r.left) / r.width().max(1.0)).clamp(0.0, 1.0);
                ui.online_preview_vol = v;
                ui.preview_audio.set_volume(v);
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_dot_size {
                let w = ui.dot_size_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.dot_size_slider_rect.left) / w).clamp(0.0, 1.0);
                let sz = (12.0 + frac * 44.0).round().clamp(12.0, 56.0);
                ui.state.pill_dot_size = sz;
                ui.sync_pill_config();
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_seek_step {
                let w = ui.seek_step_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.seek_step_slider_rect.left) / w).clamp(0.0, 1.0);
                let step = (1.0 + frac * 59.0).round().clamp(1.0, 60.0);
                ui.state.seek_step_secs = step;
                ui.sync_pill_config();
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_crossfade {
                let w = ui.crossfade_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.crossfade_slider_rect.left) / w).clamp(0.0, 1.0);
                let secs = ((frac * 10.0) * 2.0).round() * 0.5;
                ui.state.crossfade_secs = secs.clamp(0.0, 10.0);
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_translucency {
                let w = ui.translucency_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.translucency_slider_rect.left) / w).clamp(0.0, 1.0);
                let pct = (frac * 100.0).round().clamp(0.0, 100.0);
                ui.state.translucency_enabled = true;
                ui.state.translucency_pct = pct;
                ui.apply_window_translucency();
                ui.sync_pill_config();
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_dot_pulse {
                let w = ui.dot_pulse_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.dot_pulse_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.pill_dot_pulse_level = frac;
                ui.sync_pill_config();
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_pulse_sharp {
                let w = ui.pulse_sharp_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.pulse_sharp_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.pulse_sharp_enabled = true;
                ui.state.pulse_sharpness = frac;
                ui.sync_pill_config();
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_title_intro {
                let w = ui.title_intro_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.title_intro_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.pill_title_intro_secs = (1.0 + frac * 5.0).clamp(1.0, 6.0);
                ui.sync_pill_config();
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_light_fill {
                let w = ui.light_fill_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.light_fill_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.pill_light_fill = frac;
                ui.sync_pill_config();
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_compact_w {
                let w = ui.compact_w_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.compact_w_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.pill_compact_w = (240.0 + frac * 260.0).round().clamp(240.0, 500.0);
                ui.sync_pill_config();
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_compact_h {
                let w = ui.compact_h_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.compact_h_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.pill_compact_h = (42.0 + frac * 38.0).round().clamp(42.0, 80.0);
                ui.sync_pill_config();
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_bg_dim {
                let w = ui.bg_dim_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.bg_dim_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.bg_image_dim = frac;
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_bg_intensity {
                let w = ui.bg_intensity_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.bg_intensity_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.bg_color_intensity = frac;
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_bg_blur {
                let w = ui.bg_blur_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.bg_blur_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.bg_blur = frac;
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_bg_fill_main {
                let w = ui.bg_fill_main_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.bg_fill_main_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.bg_fill_main = frac;
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_bg_fill_pill_c {
                let w = ui.bg_fill_pill_c_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.bg_fill_pill_c_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.bg_fill_pill_compact = frac;
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_bg_fill_pill_e {
                let w = ui.bg_fill_pill_e_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.bg_fill_pill_e_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.bg_fill_pill_expanded = frac;
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_bg_fill_vpill_c {
                let w = ui.bg_fill_vpill_c_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.bg_fill_vpill_c_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.bg_fill_vpill_compact = frac;
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_bg_fill_vpill_e {
                let w = ui.bg_fill_vpill_e_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.bg_fill_vpill_e_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.bg_fill_vpill_expanded = frac;
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_eq_intensity {
                let w = ui.eq_intensity_slider_rect.width().max(1.0);
                let frac = ((mx as f32 - ui.eq_intensity_slider_rect.left) / w).clamp(0.0, 1.0);
                ui.state.eq_bass_intensity = frac;
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.eq_brush_painting && ui.eq_preview_rect.width() > 20.0 {
                let pad_x = 10.0;
                let avail_w = (ui.eq_preview_rect.width() - pad_x * 2.0).max(1.0);
                let rel = ((mx as f32 - (ui.eq_preview_rect.left + pad_x)) / avail_w).clamp(0.0, 0.9999);
                let band = (rel * BANDS as f32) as usize;
                if band < BANDS && ui.state.eq_custom_colors.len() == BANDS {
                    ui.state.eq_custom_colors[band] = ui.eq_brush_color;
                }
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if let Some(ps) = ui.preview_dragging_slider {
                ui.apply_preview_slider(ps, mx as f32, my as f32);
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_seek {
                let w = ui.seek_rect.width().max(1.0);
                ui.drag_seek_frac = ((mx as f32 - ui.seek_rect.left) / w).clamp(0.0, 1.0);
                ui.display_seek_frac = ui.drag_seek_frac;
                let dur = ui.audio.shared.duration_secs();
                if dur > 0.1 && ui.last_seek_drag_send.elapsed().as_millis() >= 25 {
                    ui.last_seek_drag_send = Instant::now();
                    let target = ui.drag_seek_frac * dur;
                    ui.pending_seek = Some((target, Instant::now()));
                    ui.audio.seek(target);
                }
                ui.ensure_anim_timer(true);
                if ui.last_drag_repaint.elapsed().as_millis() >= 15 {
                    ui.last_drag_repaint = Instant::now();
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                return 0;
            }
            if ui.studio_mouse_move(mx as f32) {
                ui.ensure_anim_timer(true);
                if ui.last_drag_repaint.elapsed().as_millis() >= 15 {
                    ui.last_drag_repaint = Instant::now();
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
                return 0;
            }
            if ui.dragging_vol {
                let w = ui.vol_rect.width().max(1.0);
                let v = ((mx as f32 - ui.vol_rect.left) / w).clamp(0.0, 1.0);
                ui.state.volume = v;
                ui.display_vol = v;
                ui.audio.set_volume(v);
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if ui.dragging_scroll && ui.max_scroll > 0.0 {
                let vp = if ui.scroll_viewport_rect.height() > 10.0 {
                    ui.scroll_viewport_rect
                } else {
                    ui.list_rect
                };
                let track_h = vp.height().max(1.0);
                let thumb_h = ui.scrollbar_thumb_rect.height();
                let movable = (track_h - thumb_h).max(1.0);
                let frac = ((my as f32 - ui.drag_scroll_offset - vp.top) / movable)
                    .clamp(0.0, 1.0);
                ui.scroll_target = frac * ui.max_scroll;
                ui.scroll_cur = ui.scroll_target;
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if !ui.anim_running {
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_LBUTTONDOWN => {
            let mx = (lparam & 0xFFFF) as i16 as f32;
            let my = ((lparam >> 16) & 0xFFFF) as i16 as f32;

            if ui.onboarding.open {
                let mut hit: Option<HitAction> = None;
                for (_, r, act) in ui.hit_zones.iter().rev() {
                    if r.contains(mx, my) {
                        hit = Some(act.clone());
                        break;
                    }
                }
                if let Some(action) = hit {
                    let _ = ui.handle_onboarding_action(hwnd, action);
                }
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.delete_confirm_path.is_some() {
                let mut hit: Option<HitAction> = None;
                for (_, r, act) in ui.hit_zones.iter().rev() {
                    if r.contains(mx, my) {
                        hit = Some(act.clone());
                        break;
                    }
                }
                match hit {
                    Some(HitAction::ConfirmDeleteTrack) => {
                        if let Some(p) = ui.delete_confirm_path.take() {
                            ui.start_deleting_track_anim(p);
                        }
                    }
                    Some(HitAction::DeleteModalNoop) => {}
                    _ => {
                        ui.delete_confirm_path = None;
                    }
                }
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.feedback_open {
                let mut hit: Option<HitAction> = None;
                for (_, r, act) in ui.hit_zones.iter().rev() {
                    if r.contains(mx, my) {
                        hit = Some(act.clone());
                        break;
                    }
                }
                let is_dbl_text = if let Some(ref act) = hit {
                    let same = ui.last_text_click.as_ref().is_some_and(|(prev, t)| {
                        std::mem::discriminant(prev) == std::mem::discriminant(act)
                            && t.elapsed().as_millis() <= 400
                    });
                    ui.last_text_click = Some((act.clone(), Instant::now()));
                    same
                } else {
                    ui.last_text_click = None;
                    false
                };
                if let Some(act) = hit {
                    ui.handle_feedback_action(hwnd, act, mx, my, is_dbl_text);
                } else {
                    ui.feedback_open = false;
                }
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if matches!(
                ui.right_tab,
                RightTab::Library | RightTab::Groups | RightTab::Flow | RightTab::Settings
            ) && ui.max_scroll > 0.0
                && ui.scrollbar_thumb_rect.contains(mx, my)
            {
                ui.dragging_scroll = true;
                ui.drag_scroll_offset = my - ui.scrollbar_thumb_rect.top;
                SetCapture(hwnd);
                return 0;
            }

            if ui.right_tab == RightTab::Settings && ui.list_rect.contains(mx, my) {
                let dot_slider_hit = RectF::new(
                    ui.dot_size_slider_rect.left - 4.0,
                    ui.dot_size_slider_rect.top - 10.0,
                    ui.dot_size_slider_rect.right + 4.0,
                    ui.dot_size_slider_rect.bottom + 10.0,
                );
                if ui.dot_size_slider_rect.width() > 10.0 && dot_slider_hit.contains(mx, my) {
                    ui.dragging_dot_size = true;
                    let w = ui.dot_size_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.dot_size_slider_rect.left) / w).clamp(0.0, 1.0);
                    let sz = (12.0 + frac * 44.0).round().clamp(12.0, 56.0);
                    ui.state.pill_dot_size = sz;
                    ui.sync_pill_config();
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let cf_slider_hit = RectF::new(
                    ui.crossfade_slider_rect.left - 4.0,
                    ui.crossfade_slider_rect.top - 10.0,
                    ui.crossfade_slider_rect.right + 4.0,
                    ui.crossfade_slider_rect.bottom + 10.0,
                );
                if ui.crossfade_slider_rect.width() > 10.0 && cf_slider_hit.contains(mx, my) {
                    ui.dragging_crossfade = true;
                    let w = ui.crossfade_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.crossfade_slider_rect.left) / w).clamp(0.0, 1.0);
                    let secs = ((frac * 10.0) * 2.0).round() * 0.5;
                    ui.state.crossfade_secs = secs.clamp(0.0, 10.0);
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let step_slider_hit = RectF::new(
                    ui.seek_step_slider_rect.left - 4.0,
                    ui.seek_step_slider_rect.top - 10.0,
                    ui.seek_step_slider_rect.right + 4.0,
                    ui.seek_step_slider_rect.bottom + 10.0,
                );
                if ui.seek_step_slider_rect.width() > 10.0 && step_slider_hit.contains(mx, my) {
                    ui.dragging_seek_step = true;
                    let w = ui.seek_step_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.seek_step_slider_rect.left) / w).clamp(0.0, 1.0);
                    let step = (1.0 + frac * 59.0).round().clamp(1.0, 60.0);
                    ui.state.seek_step_secs = step;
                    ui.sync_pill_config();
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let trans_slider_hit = RectF::new(
                    ui.translucency_slider_rect.left - 4.0,
                    ui.translucency_slider_rect.top - 10.0,
                    ui.translucency_slider_rect.right + 4.0,
                    ui.translucency_slider_rect.bottom + 10.0,
                );
                if ui.translucency_slider_rect.width() > 10.0 && trans_slider_hit.contains(mx, my) {
                    ui.dragging_translucency = true;
                    let w = ui.translucency_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.translucency_slider_rect.left) / w).clamp(0.0, 1.0);
                    let pct = (frac * 100.0).round().clamp(0.0, 100.0);
                    ui.state.translucency_enabled = true;
                    ui.state.translucency_pct = pct;
                    ui.apply_window_translucency();
                    ui.sync_pill_config();
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let pulse_slider_hit = RectF::new(
                    ui.dot_pulse_slider_rect.left - 4.0,
                    ui.dot_pulse_slider_rect.top - 10.0,
                    ui.dot_pulse_slider_rect.right + 4.0,
                    ui.dot_pulse_slider_rect.bottom + 10.0,
                );
                if ui.dot_pulse_slider_rect.width() > 10.0 && pulse_slider_hit.contains(mx, my) {
                    ui.dragging_dot_pulse = true;
                    let w = ui.dot_pulse_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.dot_pulse_slider_rect.left) / w).clamp(0.0, 1.0);
                    ui.state.pill_dot_pulse_level = frac;
                    ui.sync_pill_config();
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let sharp_slider_hit = RectF::new(
                    ui.pulse_sharp_slider_rect.left - 4.0,
                    ui.pulse_sharp_slider_rect.top - 10.0,
                    ui.pulse_sharp_slider_rect.right + 4.0,
                    ui.pulse_sharp_slider_rect.bottom + 10.0,
                );
                if ui.pulse_sharp_slider_rect.width() > 10.0 && sharp_slider_hit.contains(mx, my) {
                    ui.dragging_pulse_sharp = true;
                    let w = ui.pulse_sharp_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.pulse_sharp_slider_rect.left) / w).clamp(0.0, 1.0);
                    ui.state.pulse_sharp_enabled = true;
                    ui.state.pulse_sharpness = frac;
                    ui.sync_pill_config();
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let intro_slider_hit = RectF::new(
                    ui.title_intro_slider_rect.left - 4.0,
                    ui.title_intro_slider_rect.top - 10.0,
                    ui.title_intro_slider_rect.right + 4.0,
                    ui.title_intro_slider_rect.bottom + 10.0,
                );
                if ui.title_intro_slider_rect.width() > 10.0 && intro_slider_hit.contains(mx, my) {
                    ui.dragging_title_intro = true;
                    let w = ui.title_intro_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.title_intro_slider_rect.left) / w).clamp(0.0, 1.0);
                    ui.state.pill_title_intro_secs = (1.0 + frac * 5.0).clamp(1.0, 6.0);
                    ui.sync_pill_config();
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let lf_slider_hit = RectF::new(
                    ui.light_fill_slider_rect.left - 4.0,
                    ui.light_fill_slider_rect.top - 10.0,
                    ui.light_fill_slider_rect.right + 4.0,
                    ui.light_fill_slider_rect.bottom + 10.0,
                );
                if ui.light_fill_slider_rect.width() > 10.0 && lf_slider_hit.contains(mx, my) {
                    ui.dragging_light_fill = true;
                    let w = ui.light_fill_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.light_fill_slider_rect.left) / w).clamp(0.0, 1.0);
                    ui.state.pill_light_fill = frac;
                    ui.sync_pill_config();
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let cw_slider_hit = RectF::new(
                    ui.compact_w_slider_rect.left - 4.0,
                    ui.compact_w_slider_rect.top - 10.0,
                    ui.compact_w_slider_rect.right + 4.0,
                    ui.compact_w_slider_rect.bottom + 10.0,
                );
                if ui.compact_w_slider_rect.width() > 10.0 && cw_slider_hit.contains(mx, my) {
                    ui.dragging_compact_w = true;
                    let w = ui.compact_w_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.compact_w_slider_rect.left) / w).clamp(0.0, 1.0);
                    ui.state.pill_compact_w = (240.0 + frac * 260.0).round().clamp(240.0, 500.0);
                    ui.sync_pill_config();
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let ch_slider_hit = RectF::new(
                    ui.compact_h_slider_rect.left - 4.0,
                    ui.compact_h_slider_rect.top - 10.0,
                    ui.compact_h_slider_rect.right + 4.0,
                    ui.compact_h_slider_rect.bottom + 10.0,
                );
                if ui.compact_h_slider_rect.width() > 10.0 && ch_slider_hit.contains(mx, my) {
                    ui.dragging_compact_h = true;
                    let w = ui.compact_h_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.compact_h_slider_rect.left) / w).clamp(0.0, 1.0);
                    ui.state.pill_compact_h = (42.0 + frac * 38.0).round().clamp(42.0, 80.0);
                    ui.sync_pill_config();
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let bgd_slider_hit = RectF::new(
                    ui.bg_dim_slider_rect.left - 4.0,
                    ui.bg_dim_slider_rect.top - 10.0,
                    ui.bg_dim_slider_rect.right + 4.0,
                    ui.bg_dim_slider_rect.bottom + 10.0,
                );
                if ui.bg_dim_slider_rect.width() > 10.0 && bgd_slider_hit.contains(mx, my) {
                    ui.dragging_bg_dim = true;
                    let w = ui.bg_dim_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.bg_dim_slider_rect.left) / w).clamp(0.0, 1.0);
                    ui.state.bg_image_dim = frac;
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let bgi_slider_hit = RectF::new(
                    ui.bg_intensity_slider_rect.left - 4.0,
                    ui.bg_intensity_slider_rect.top - 10.0,
                    ui.bg_intensity_slider_rect.right + 4.0,
                    ui.bg_intensity_slider_rect.bottom + 10.0,
                );
                if ui.bg_intensity_slider_rect.width() > 10.0 && bgi_slider_hit.contains(mx, my) {
                    ui.dragging_bg_intensity = true;
                    let w = ui.bg_intensity_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.bg_intensity_slider_rect.left) / w).clamp(0.0, 1.0);
                    ui.state.bg_color_intensity = frac;
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let bgb_slider_hit = RectF::new(
                    ui.bg_blur_slider_rect.left - 4.0,
                    ui.bg_blur_slider_rect.top - 10.0,
                    ui.bg_blur_slider_rect.right + 4.0,
                    ui.bg_blur_slider_rect.bottom + 10.0,
                );
                if ui.bg_blur_slider_rect.width() > 10.0 && bgb_slider_hit.contains(mx, my) {
                    ui.dragging_bg_blur = true;
                    let w = ui.bg_blur_slider_rect.width().max(1.0);
                    let frac = ((mx - ui.bg_blur_slider_rect.left) / w).clamp(0.0, 1.0);
                    ui.state.bg_blur = frac;
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let bgm_hit = RectF::new(ui.bg_fill_main_slider_rect.left - 4.0, ui.bg_fill_main_slider_rect.top - 10.0, ui.bg_fill_main_slider_rect.right + 4.0, ui.bg_fill_main_slider_rect.bottom + 10.0);
                if ui.bg_fill_main_slider_rect.width() > 10.0 && bgm_hit.contains(mx, my) {
                    ui.dragging_bg_fill_main = true;
                    let w = ui.bg_fill_main_slider_rect.width().max(1.0);
                    ui.state.bg_fill_main = ((mx - ui.bg_fill_main_slider_rect.left) / w).clamp(0.0, 1.0);
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let bgpc_hit = RectF::new(ui.bg_fill_pill_c_slider_rect.left - 4.0, ui.bg_fill_pill_c_slider_rect.top - 10.0, ui.bg_fill_pill_c_slider_rect.right + 4.0, ui.bg_fill_pill_c_slider_rect.bottom + 10.0);
                if ui.bg_fill_pill_c_slider_rect.width() > 10.0 && bgpc_hit.contains(mx, my) {
                    ui.dragging_bg_fill_pill_c = true;
                    let w = ui.bg_fill_pill_c_slider_rect.width().max(1.0);
                    ui.state.bg_fill_pill_compact = ((mx - ui.bg_fill_pill_c_slider_rect.left) / w).clamp(0.0, 1.0);
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let bgpe_hit = RectF::new(ui.bg_fill_pill_e_slider_rect.left - 4.0, ui.bg_fill_pill_e_slider_rect.top - 10.0, ui.bg_fill_pill_e_slider_rect.right + 4.0, ui.bg_fill_pill_e_slider_rect.bottom + 10.0);
                if ui.bg_fill_pill_e_slider_rect.width() > 10.0 && bgpe_hit.contains(mx, my) {
                    ui.dragging_bg_fill_pill_e = true;
                    let w = ui.bg_fill_pill_e_slider_rect.width().max(1.0);
                    ui.state.bg_fill_pill_expanded = ((mx - ui.bg_fill_pill_e_slider_rect.left) / w).clamp(0.0, 1.0);
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let bgvc_hit = RectF::new(ui.bg_fill_vpill_c_slider_rect.left - 4.0, ui.bg_fill_vpill_c_slider_rect.top - 10.0, ui.bg_fill_vpill_c_slider_rect.right + 4.0, ui.bg_fill_vpill_c_slider_rect.bottom + 10.0);
                if ui.bg_fill_vpill_c_slider_rect.width() > 10.0 && bgvc_hit.contains(mx, my) {
                    ui.dragging_bg_fill_vpill_c = true;
                    let w = ui.bg_fill_vpill_c_slider_rect.width().max(1.0);
                    ui.state.bg_fill_vpill_compact = ((mx - ui.bg_fill_vpill_c_slider_rect.left) / w).clamp(0.0, 1.0);
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let bgve_hit = RectF::new(ui.bg_fill_vpill_e_slider_rect.left - 4.0, ui.bg_fill_vpill_e_slider_rect.top - 10.0, ui.bg_fill_vpill_e_slider_rect.right + 4.0, ui.bg_fill_vpill_e_slider_rect.bottom + 10.0);
                if ui.bg_fill_vpill_e_slider_rect.width() > 10.0 && bgve_hit.contains(mx, my) {
                    ui.dragging_bg_fill_vpill_e = true;
                    let w = ui.bg_fill_vpill_e_slider_rect.width().max(1.0);
                    ui.state.bg_fill_vpill_expanded = ((mx - ui.bg_fill_vpill_e_slider_rect.left) / w).clamp(0.0, 1.0);
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                let eqi_hit = RectF::new(ui.eq_intensity_slider_rect.left - 4.0, ui.eq_intensity_slider_rect.top - 10.0, ui.eq_intensity_slider_rect.right + 4.0, ui.eq_intensity_slider_rect.bottom + 10.0);
                if ui.eq_intensity_slider_rect.width() > 10.0 && eqi_hit.contains(mx, my) {
                    ui.dragging_eq_intensity = true;
                    let w = ui.eq_intensity_slider_rect.width().max(1.0);
                    ui.state.eq_bass_intensity = ((mx - ui.eq_intensity_slider_rect.left) / w).clamp(0.0, 1.0);
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                if ui.settings_room == SettingsRoom::Customization
                    && ui.state.eq_color_mode == EqColorMode::CustomBrush
                    && ui.eq_preview_rect.width() > 20.0
                    && ui.eq_preview_rect.contains(mx, my)
                {
                    ui.eq_brush_painting = true;
                    let pad_x = 10.0;
                    let avail_w = (ui.eq_preview_rect.width() - pad_x * 2.0).max(1.0);
                    let rel = ((mx - (ui.eq_preview_rect.left + pad_x)) / avail_w).clamp(0.0, 0.9999);
                    let band = (rel * BANDS as f32) as usize;
                    if band < BANDS && ui.state.eq_custom_colors.len() == BANDS {
                        ui.state.eq_custom_colors[band] = ui.eq_brush_color;
                    }
                    SetCapture(hwnd);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }

                if matches!(ui.settings_room, SettingsRoom::Pill | SettingsRoom::Dot) {
                    let mut preview_btn_hit = false;
                    let zones = ui.preview_hit_zones.clone();
                    for (r, act) in zones.into_iter().rev() {
                        if r.contains(mx, my) {
                            preview_btn_hit = true;
                            match act {
                                PillAction::PlayPause => ui.toggle_play_pause(),
                                PillAction::Prev => ui.prev_track(),
                                PillAction::Next => ui.next_track(true),
                                PillAction::ToggleBook => {
                                    ui.preview_book_open = !ui.preview_book_open;
                                    if ui.preview_book_open {
                                        ui.book_offset = 1;
                                        ui.book_scroll_pos = 1.0;
                                        ui.book_scroll_target = 1.0;
                                        ui.sync_book_covers();
                                    }
                                }
                                PillAction::BookPlay(idx) => {
                                    ui.play_track(idx);
                                }
                                PillAction::BookScroll(dir) => {
                                    let d = if dir < 0 { -1 } else { 1 };
                                    ui.book_scroll_target = (ui.book_scroll_target + d as f32).clamp(1.0, 5000.0);
                                    ui.sync_book_covers();
                                }
                                PillAction::SeekBack => {
                                    if ui.begin_seek_hold(-1) {
                                        SetCapture(hwnd);
                                    }
                                }
                                PillAction::SeekFwd => {
                                    if ui.begin_seek_hold(1) {
                                        SetCapture(hwnd);
                                    }
                                }
                                PillAction::Rotate => {
                                    ui.state.pill_vertical = !ui.state.pill_vertical;
                                    ui.sync_pill_config();
                                    save_state(&ui.state);
                                }
                                PillAction::Restore | PillAction::Hide => {
                                    ui.preview_expanded = false;
                                }
                                PillAction::Seek => {
                                    ui.audio.set_scrubbing(true);
                                    ui.preview_dragging_slider = Some(PreviewSlider::Seek);
                                    SetCapture(hwnd);
                                    ui.apply_preview_slider(PreviewSlider::Seek, mx, my);
                                }
                                PillAction::Volume => {
                                    ui.preview_dragging_slider = Some(PreviewSlider::Volume);
                                    SetCapture(hwnd);
                                    ui.apply_preview_slider(PreviewSlider::Volume, mx, my);
                                }
                            }
                            break;
                        }
                    }
                    if preview_btn_hit {
                        ui.ensure_anim_timer(true);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }

                    let prev_dot_active = ui.settings_room == SettingsRoom::Dot;
                    let pad = if prev_dot_active && !ui.preview_expanded { 6.0 } else { 0.0 };
                    let p_hit = RectF::new(
                        ui.preview_body_rect.left - pad,
                        ui.preview_body_rect.top - pad,
                        ui.preview_body_rect.right + pad,
                        ui.preview_body_rect.bottom + pad,
                    );
                    if ui.preview_body_rect.width() > 4.0 && p_hit.contains(mx, my) {
                        if prev_dot_active
                            && !ui.preview_expanded
                            && ui.state.pill_dot_double_tap_pause
                        {
                            if ui.preview_pending_dot_expand.take().is_some() {
                                ui.toggle_play_pause();
                                ui.preview_dot_tap_flash = 1.0;
                            } else {
                                ui.preview_pending_dot_expand = Some(Instant::now());
                            }
                        } else {
                            ui.preview_pending_dot_expand = None;
                            ui.preview_expanded = !ui.preview_expanded;
                        }
                        ui.ensure_anim_timer(true);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                }
            }

            let seek_hit = RectF::new(
                ui.seek_rect.left - 4.0,
                ui.seek_rect.top - 10.0,
                ui.seek_rect.right + 4.0,
                ui.seek_rect.bottom + 10.0,
            );
            if seek_hit.contains(mx, my) && ui.audio.shared.duration_secs() > 0.1 {
                ui.audio.set_scrubbing(true);
                ui.dragging_seek = true;
                let w = ui.seek_rect.width().max(1.0);
                ui.drag_seek_frac = ((mx - ui.seek_rect.left) / w).clamp(0.0, 1.0);
                ui.display_seek_frac = ui.drag_seek_frac;
                let dur = ui.audio.shared.duration_secs();
                let target = ui.drag_seek_frac * dur;
                ui.pending_seek = Some((target, Instant::now()));
                ui.last_seek_drag_send = Instant::now();
                ui.audio.seek(target);
                SetCapture(hwnd);
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            let vol_hit = RectF::new(
                ui.vol_rect.left - 4.0,
                ui.vol_rect.top - 10.0,
                ui.vol_rect.right + 4.0,
                ui.vol_rect.bottom + 10.0,
            );
            if vol_hit.contains(mx, my) {
                ui.dragging_vol = true;
                let w = ui.vol_rect.width().max(1.0);
                let v = ((mx - ui.vol_rect.left) / w).clamp(0.0, 1.0);
                ui.state.volume = v;
                ui.display_vol = v;
                ui.audio.set_volume(v);
                SetCapture(hwnd);
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.right_tab == RightTab::Online {
                for (uid, r) in ui.online_vol_bars.iter() {
                    let hit_r = RectF::new(r.left - 4.0, r.top - 7.0, r.right + 4.0, r.bottom + 7.0);
                    if hit_r.contains(mx, my) {
                        let v = ((mx - r.left) / r.width().max(1.0)).clamp(0.0, 1.0);
                        ui.online_preview_vol = v;
                        ui.preview_audio.set_volume(v);
                        ui.online_dragging_vol = Some(*r);
                        let _ = uid;
                        SetCapture(hwnd);
                        ui.ensure_anim_timer(true);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                }
                for (uid, r) in ui.online_seek_bars.clone().iter() {
                    let hit_r = RectF::new(r.left - 3.0, r.top - 8.0, r.right + 3.0, r.bottom + 8.0);
                    if hit_r.contains(mx, my) {
                        if ui.online_playing_uid.as_deref() == Some(uid.as_str()) {
                            let frac = ((mx - r.left) / r.width().max(1.0)).clamp(0.0, 1.0);
                            let dur = ui.preview_audio.shared.duration_secs().max(1.0);
                            ui.preview_audio.set_scrubbing(true);
                            ui.preview_audio.seek(frac * dur);
                            ui.online_dragging_seek = Some((uid.clone(), *r));
                            SetCapture(hwnd);
                        } else {
                            ui.toggle_online_preview(uid);
                        }
                        ui.ensure_anim_timer(true);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                }
            }

            let mut hit: Option<HitAction> = None;
            for (_, r, act) in ui.hit_zones.iter().rev() {
                if r.contains(mx, my) {
                    hit = Some(act.clone());
                    break;
                }
            }

            ui.search_focused = matches!(hit, Some(HitAction::SearchBox));
            ui.app_name_focused = matches!(hit, Some(HitAction::AppNameBox));
            ui.online_search_focused = (matches!(hit, Some(HitAction::OnlineSearchBox))
                || matches!(hit, Some(HitAction::OpenOnlineSearch))
                || matches!(hit, Some(HitAction::OnlineModeSearch)))
                && !ui.online_import_mode;
            ui.import_url_focused = matches!(hit, Some(HitAction::ImportUrlBox))
                || matches!(hit, Some(HitAction::OnlineModeImport))
                || matches!(hit, Some(HitAction::ImportPasteUrl));
            if ui.editing_lyric_idx.is_some()
                && !matches!(
                    hit,
                    Some(
                        HitAction::LyricEditBox
                            | HitAction::LyricsSaveEdit
                            | HitAction::LyricsCancelEdit
                    )
                )
            {
                ui.cancel_edit_lyric_line();
            }
            if ui.creating_group
                && !matches!(
                    hit,
                    Some(
                        HitAction::GroupNameBox
                            | HitAction::GroupPickAvatar
                            | HitAction::GroupConfirmCreate
                            | HitAction::GroupCancelCreate
                    )
                )
            {
                ui.creating_group = false;
            }

            let is_dbl_text = if let Some(ref act) = hit {
                let same = ui.last_text_click.as_ref().is_some_and(|(prev, t)| {
                    std::mem::discriminant(prev) == std::mem::discriminant(act)
                        && t.elapsed().as_millis() <= 400
                });
                ui.last_text_click = Some((act.clone(), Instant::now()));
                same
            } else {
                ui.last_text_click = None;
                false
            };

            if let Some(action) = hit {
                match action {
                    HitAction::SearchBox => {
                        ui.caret_blink_t = 0.0;
                        if is_dbl_text {
                            ui.search_cur.select_all(&ui.search_query);
                        } else if let Some(ref d2d) = ui.d2d {
                            let rel_x = mx - ui.search_text_rect.left + ui.search_cur.scroll_x;
                            ui.search_cur.set_from_click_x(d2d, &ui.search_query, FontKind::Regular, rel_x);
                        }
                    }
                    HitAction::ClearSearch => {
                        ui.search_query.clear();
                        ui.search_cur = TextCursor::default();
                        ui.refilter();
                    }
                    HitAction::PickFolder => {
                        ui.modal_dialog_open = true;
                        let picked = pick_folder_dialog(hwnd);
                        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                            return 0;
                        }
                        ui.modal_dialog_open = false;
                        if let Some(dir) = picked {
                            ui.reload_library(&dir);
                        }
                    }
                    HitAction::Rescan => {
                        let d = PathBuf::from(&ui.state.library_dir);
                        ui.reload_library(&d);
                    }
                    HitAction::TabLibrary => ui.switch_right_tab(RightTab::Library),
                    HitAction::TabGroups => ui.switch_right_tab(RightTab::Groups),
                    HitAction::TabFlow => ui.switch_right_tab(RightTab::Flow),
                    HitAction::TabLyrics => ui.switch_right_tab(RightTab::Lyrics),
                    HitAction::TabSettings => ui.switch_right_tab(RightTab::Settings),
                    HitAction::SetSettingsRoom(room) => {
                        if ui.settings_room != room {
                            ui.settings_room_dir = if room.index() >= ui.settings_room.index() { 1.0 } else { -1.0 };
                            ui.settings_room = room;
                            ui.settings_room_fade = 0.0;
                            ui.app_name_focused = false;
                            ui.scroll_target = 0.0;
                            if ui.scroll_cur > 140.0 {
                                ui.scroll_cur = 140.0;
                            }
                            ui.preview_expanded = false;
                            ui.preview_book_open = false;
                            ui.preview_pending_dot_expand = None;
                            if room == SettingsRoom::Pill {
                                ui.preview_title_intro_elapsed = 0.0;
                                ui.preview_lyric_swap_t = 0.0;
                            }
                            ui.ensure_anim_timer(true);
                        }
                    }
                    HitAction::SetPillDotMode(v) => {
                        ui.state.pill_dot_mode = v;
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillVertical(v) => {
                        ui.state.pill_vertical = v;
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillDotSize(sz) => {
                        ui.state.pill_dot_size = sz.clamp(12.0, 56.0);
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillDotDoubleTap(v) => {
                        ui.state.pill_dot_double_tap_pause = v;
                        if !v {
                            ui.preview_pending_dot_expand = None;
                        }
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetSeekStep(step) => {
                        ui.state.seek_step_secs = step.clamp(1.0, 60.0);
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetCrossfadeSecs(secs) => {
                        ui.state.crossfade_secs = secs.clamp(0.0, 10.0);
                        save_state(&ui.state);
                    }
                    HitAction::SetTranslucencyEnabled(v) => {
                        ui.state.translucency_enabled = v;
                        ui.apply_window_translucency();
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetTranslucencyPct(pct) => {
                        ui.state.translucency_enabled = true;
                        ui.state.translucency_pct = pct.clamp(0.0, 100.0);
                        ui.apply_window_translucency();
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetDotPulseLevel(lvl) => {
                        ui.state.pill_dot_pulse_level = lvl.clamp(0.0, 1.0);
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetDotPulseStyle(style) => {
                        ui.state.pill_dot_pulse_style = style;
                        if ui.state.pill_dot_pulse_level < 0.05 {
                            ui.state.pill_dot_pulse_level = 0.65;
                        }
                        ui.sync_pill_config();
                        save_state(&ui.state);
                        ui.ensure_anim_timer(true);
                    }
                    HitAction::SetPulseSharpEnabled(en) => {
                        ui.state.pulse_sharp_enabled = en;
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillCompactBigLyrics(v) => {
                        ui.state.pill_compact_big_lyrics = v;
                        ui.state.pill_compact_eq_mode = false;
                        ui.preview_title_intro_elapsed = 0.0;
                        ui.preview_lyric_swap_t = 0.0;
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillCompactEqMode(v) => {
                        ui.state.pill_compact_eq_mode = v;
                        if v {
                            ui.state.pill_compact_big_lyrics = false;
                        }
                        ui.preview_title_intro_elapsed = 0.0;
                        ui.preview_lyric_swap_t = 0.0;
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillEqCoverColor(v) => {
                        ui.state.pill_eq_cover_color = v;
                        save_state(&ui.state);
                        ui.ensure_anim_timer(true);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    HitAction::SetPillTitleIntroSecs(secs) => {
                        if !ui.state.pill_compact_big_lyrics && !ui.state.pill_compact_eq_mode {
                            ui.state.pill_compact_big_lyrics = true;
                        }
                        ui.state.pill_title_intro_secs = secs.clamp(1.0, 6.0);
                        ui.preview_title_intro_elapsed = 0.0;
                        ui.preview_lyric_swap_t = 0.0;
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillLightFill(lf) => {
                        ui.state.pill_light_fill = lf.clamp(0.0, 1.0);
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillLightFillMode(mode) => {
                        ui.state.pill_light_fill_mode = mode;
                        if ui.state.pill_light_fill < 0.05 {
                            ui.state.pill_light_fill = 0.45;
                        }
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillSmoothSubtitles(v) => {
                        ui.state.pill_smooth_subtitles = v;
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillSubtitleDir(dir) => {
                        ui.state.pill_smooth_subtitles = true;
                        ui.state.pill_subtitle_dir = dir.min(1);
                        ui.preview_sub_slide_t = 0.0;
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillCompactW(w_val) => {
                        ui.state.pill_compact_w = w_val.clamp(240.0, 500.0);
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillCompactH(h_val) => {
                        ui.state.pill_compact_h = h_val.clamp(42.0, 80.0);
                        ui.sync_pill_config();
                        save_state(&ui.state);
                    }
                    HitAction::SetPillDotRingColor(col) => {
                        ui.state.pill_dot_ring_color = col;
                        save_state(&ui.state);
                    }
                    HitAction::PickCustomDotRingColor => {
                        ui.modal_dialog_open = true;
                        let picked = pick_color_dialog(hwnd, ui.state.pill_dot_ring_color);
                        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                            return 0;
                        }
                        ui.modal_dialog_open = false;
                        if let Some(col) = picked {
                            ui.state.pill_dot_ring_color = col;
                            save_state(&ui.state);
                        }
                    }
                    HitAction::ReplayPreviewIntro => {
                        ui.state.pill_vertical = false;
                        ui.preview_expanded = false;
                        if !ui.state.pill_compact_big_lyrics && !ui.state.pill_compact_eq_mode {
                            ui.state.pill_compact_big_lyrics = true;
                        }
                        ui.preview_title_intro_elapsed = 0.0;
                        ui.preview_lyric_swap_t = 0.0;
                        ui.sync_pill_config();
                        if let Some(pill) = &ui.pill {
                            unsafe {
                                pill.set_compact_settings(
                                    ui.state.pill_compact_w,
                                    ui.state.pill_compact_h,
                                    ui.state.pill_compact_big_lyrics,
                                    ui.state.pill_compact_eq_mode,
                                    ui.state.pill_title_intro_secs,
                                    ui.state.pill_light_fill,
                                    ui.state.pill_light_fill_mode,
                                    ui.state.pill_smooth_subtitles,
                                    ui.state.pill_subtitle_dir,
                                    true,
                                );
                            }
                        }
                        save_state(&ui.state);
                    }
                    HitAction::TogglePreviewExpand => {
                        ui.preview_expanded = !ui.preview_expanded;
                    }
                    HitAction::LaunchFloatingPill => {
                        ui.hide_to_pill();
                    }
                    HitAction::OpenCreateGroup => {
                        ui.switch_right_tab(RightTab::Groups);
                        ui.selected_group_id = None;
                        ui.group_closing = false;
                        ui.group_drop_t = 1.0;
                        ui.group_pick_mode = false;
                        ui.creating_group = true;
                        ui.new_group_name.clear();
                        ui.group_name_cur = TextCursor::default();
                        ui.new_group_avatar = None;
                        ui.new_group_avatar_bmp = None;
                        ui.pending_group_track = None;
                    }
                    HitAction::GroupPickAvatar => {
                        ui.modal_dialog_open = true;
                        let picked = pick_image_dialog(hwnd);
                        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                            return 0;
                        }
                        ui.modal_dialog_open = false;
                        if let Some(path) = picked {
                            ui.new_group_avatar_bmp = metadata::decode_image_file_rounded_bgra(&path, 96, 12.0)
                                .and_then(|(w, h, b)| ui.d2d.as_ref().and_then(|d| d.create_bitmap_bgra(w, h, &b)));
                            ui.new_group_avatar = Some(path);
                        }
                    }
                    HitAction::GroupConfirmCreate => {
                        let name = ui.new_group_name.clone();
                        let av = ui.new_group_avatar.take();
                        let ft = ui.pending_group_track.take();
                        ui.new_group_avatar_bmp = None;
                        ui.creating_group = false;
                        ui.new_group_name.clear();
                        let gid = ui.create_group_with(name, av, ft);
                        ui.selected_group_id = Some(gid);
                        ui.group_closing = false;
                        ui.group_drop_t = 0.0;
                        ui.group_pick_mode = false;
                        ui.scroll_cur = 0.0;
                        ui.scroll_target = 0.0;
                        ui.ensure_anim_timer(true);
                    }
                    HitAction::GroupCancelCreate => {
                        ui.creating_group = false;
                        ui.new_group_name.clear();
                        ui.new_group_avatar = None;
                        ui.new_group_avatar_bmp = None;
                        ui.pending_group_track = None;
                    }
                    HitAction::SelectGroup(gid) => {
                        ui.selected_group_id = Some(gid);
                        ui.group_closing = false;
                        ui.group_drop_t = 0.0;
                        ui.group_pick_mode = false;
                        ui.creating_group = false;
                        ui.scroll_cur = 0.0;
                        ui.scroll_target = 0.0;
                        ui.ensure_anim_timer(true);
                    }
                    HitAction::GroupBack => {
                        if ui.selected_group_id.is_some() && !ui.group_closing {
                            ui.group_pick_mode = false;
                            ui.group_closing = true;
                            if ui.group_drop_t >= 1.0 {
                                ui.group_drop_t = 0.999;
                            }
                            ui.ensure_anim_timer(true);
                        }
                    }
                    HitAction::PlayGroup(gid) => {
                        let idxs = ui.group_track_indices(gid);
                        if let Some(&first) = idxs.first() {
                            ui.flow_active = false;
                            ui.active_play_group = Some(gid);
                            ui.play_track(first);
                        }
                    }
                    HitAction::ChangeGroupAvatar(gid) => {
                        ui.modal_dialog_open = true;
                        let picked = pick_image_dialog(hwnd);
                        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                            return 0;
                        }
                        ui.modal_dialog_open = false;
                        if let Some(path) = picked {
                            ui.set_group_avatar(gid, path);
                        }
                    }
                    HitAction::DeleteGroup(gid) => {
                        ui.delete_group(gid);
                    }
                    HitAction::ToggleGroupPickMode => {
                        ui.group_pick_mode = !ui.group_pick_mode;
                        ui.scroll_cur = 0.0;
                        ui.scroll_target = 0.0;
                    }
                    HitAction::ToggleTrackInSelectedGroup(t_idx) => {
                        if let (Some(gid), Some(fname)) = (
                            ui.selected_group_id,
                            ui.tracks.get(t_idx).map(|t| t.file_name.clone()),
                        ) {
                            ui.toggle_track_in_group(gid, &fname);
                        }
                    }
                    HitAction::RemoveTrackFromGroup(gid, fname) => {
                        ui.toggle_track_in_group(gid, &fname);
                    }
                    HitAction::TrackGroupMenu(t_idx) => {
                        ui.modal_dialog_open = true;
                        show_track_group_menu(hwnd, ui, t_idx);
                        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                            return 0;
                        }
                        ui.modal_dialog_open = false;
                    }
                    HitAction::ToggleLikeCurrent => {
                        if let Some(t) = ui.current_idx.and_then(|i| ui.tracks.get(i)) {
                            let fname = t.file_name.clone();
                            if ui.state.liked_tracks.contains(&fname) {
                                ui.state.liked_tracks.remove(&fname);
                            } else {
                                ui.state.liked_tracks.insert(fname);
                            }
                            save_state(&ui.state);
                            if ui.right_tab == RightTab::Flow {
                                ui.flow_queue.clear();
                                ui.refill_flow_queue();
                            }
                        }
                    }
                    HitAction::FlowToggleActive => {
                        if ui.flow_active {
                            ui.flow_active = false;
                            ui.audio.set_paused(true);
                        } else {
                            ui.flow_active = true;
                            ui.active_play_group = None;
                            ui.refill_flow_queue();
                            if !ui.flow_queue.is_empty() {
                                let next_idx = ui.flow_queue.remove(0);
                                ui.refill_flow_queue();
                                ui.play_track(next_idx);
                            }
                        }
                    }
                    HitAction::FlowRebuild => {
                        ui.flow_queue.clear();
                        ui.refill_flow_queue();
                    }
                    HitAction::FlowSetMood(mood) => {
                        if ui.flow_mood != mood {
                            ui.flow_mood = mood;
                            ui.flow_queue.clear();
                            ui.refill_flow_queue();
                            ui.ensure_anim_timer(true);
                        }
                    }
                    HitAction::FlowCycleSource => {
                        let next_src = match ui.flow_source_group {
                            None => ui.state.groups.first().map(|g| g.id),
                            Some(cur) => {
                                let pos = ui.state.groups.iter().position(|g| g.id == cur);
                                match pos {
                                    Some(p) if p + 1 < ui.state.groups.len() => {
                                        Some(ui.state.groups[p + 1].id)
                                    }
                                    _ => None,
                                }
                            }
                        };
                        ui.flow_source_group = next_src;
                        ui.flow_queue.clear();
                        ui.refill_flow_queue();
                    }
                    HitAction::FlowPlayQueueTrack(t_idx) => {
                        ui.flow_active = true;
                        ui.active_play_group = None;
                        ui.flow_queue.retain(|&i| i != t_idx);
                        ui.refill_flow_queue();
                        ui.play_track(t_idx);
                    }
                    HitAction::Prev => ui.prev_track(),
                    HitAction::PlayPause => ui.toggle_play_pause(),
                    HitAction::Next => ui.next_track(true),
                    HitAction::SeekBackHold => {
                        if ui.begin_seek_hold(-1) {
                            SetCapture(hwnd);
                        }
                    }
                    HitAction::SeekFwdHold => {
                        if ui.begin_seek_hold(1) {
                            SetCapture(hwnd);
                        }
                    }
                    HitAction::ToggleShuffle => {
                        ui.state.shuffle = !ui.state.shuffle;
                        save_state(&ui.state);
                    }
                    HitAction::CycleRepeat => {
                        ui.state.repeat = match ui.state.repeat {
                            RepeatMode::All => RepeatMode::One,
                            RepeatMode::One => RepeatMode::Off,
                            RepeatMode::Off => RepeatMode::All,
                        };
                        save_state(&ui.state);
                    }
                    HitAction::ToggleMute => {
                        if ui.state.volume > 0.005 {
                            ui.muted_prev_vol = ui.state.volume;
                            ui.state.volume = 0.0;
                        } else {
                            ui.state.volume = ui.muted_prev_vol.max(0.25);
                        }
                        ui.audio.set_volume(ui.state.volume);
                        save_state(&ui.state);
                    }
                    HitAction::PlayIndex(idx) => {
                        if ui.right_tab == RightTab::Groups {
                            ui.active_play_group = ui.selected_group_id;
                        } else {
                            ui.active_play_group = None;
                        }
                        ui.flow_active = false;
                        ui.play_track(idx);
                    }
                    HitAction::SeekTo(secs) => {
                        let dur = ui.audio.shared.duration_secs();
                        let target = if dur > 0.1 { secs.clamp(0.0, dur) } else { secs.max(0.0) };
                        ui.lyric_manual_until = None;
                        ui.pending_seek = Some((target, Instant::now()));
                        ui.crossfade_triggered = false;
                        if dur > 0.1 {
                            ui.display_seek_frac = (target / dur).clamp(0.0, 1.0);
                        }
                        ui.audio.seek(target);
                        ui.ensure_anim_timer(true);
                    }
                    HitAction::OpenOnlineSearch => {
                        ui.switch_right_tab(RightTab::Online);
                        ui.online_search_focused = !ui.online_import_mode;
                        ui.import_url_focused = ui.online_import_mode;
                    }
                    HitAction::OnlineSearchBox => {
                        ui.caret_blink_t = 0.0;
                        if is_dbl_text {
                            ui.online_cur.select_all(&ui.online_query);
                        } else if let Some(ref d2d) = ui.d2d {
                            let rel_x = mx - ui.online_text_rect.left + ui.online_cur.scroll_x;
                            ui.online_cur.set_from_click_x(d2d, &ui.online_query, FontKind::Regular, rel_x);
                        }
                    }
                    HitAction::OnlineDoSearch => {
                        ui.start_online_search();
                    }
                    HitAction::OnlineClearSearch => {
                        ui.online_query.clear();
                        ui.online_cur = TextCursor::default();
                    }
                    HitAction::OnlineTogglePlay(uid) => {
                        ui.toggle_online_preview(&uid);
                    }
                    HitAction::OnlineStopPreview => {
                        ui.stop_online_preview();
                    }
                    HitAction::OnlineDownload(uid) => {
                        ui.download_online_track(&uid);
                    }
                    HitAction::OnlineSelectLrc(lrc_idx) => {
                        if ui.selected_online_lrc == Some(lrc_idx) {
                            ui.selected_online_lrc = None;
                        } else if lrc_idx < ui.online_lyrics.len() {
                            ui.selected_online_lrc = Some(lrc_idx);
                        }
                    }
                    HitAction::OnlineClearSelectedLrc => {
                        ui.selected_online_lrc = None;
                    }
                    HitAction::OnlineAttachLrcCurrent(lrc_idx) => {
                        ui.attach_online_lrc_to_current(lrc_idx);
                    }
                    HitAction::OnlineSetFilter(flt) => {
                        if ui.online_filter != flt {
                            ui.online_filter = flt;
                            ui.online_list_scroll = 0.0;
                            ui.online_list_scroll_target = 0.0;
                            ui.ensure_anim_timer(true);
                        }
                    }
                    HitAction::OnlineQuickQuery(q) => {
                        ui.online_query = q;
                        ui.online_cur = TextCursor {
                            pos: ui.online_query.chars().count(),
                            anchor: None,
                            scroll_x: 0.0,
                        };
                        ui.online_search_focused = false;
                        ui.start_online_search();
                    }
                    HitAction::FindLyricsForCurrent => {
                        if let Some(cur) = ui.current_idx {
                            ui.open_lyrics_search_for_track(cur);
                        }
                    }
                    HitAction::RetryAutoLyrics => {
                        ui.retry_auto_lyrics_for_current();
                    }
                    HitAction::DeleteCurrentLyrics => {
                        ui.delete_current_lyrics();
                    }
                    HitAction::LyricsShift(delta) => {
                        ui.shift_current_lyrics(delta);
                    }
                    HitAction::LyricsAlignNow => {
                        ui.align_current_lyrics_now();
                    }
                    HitAction::LyricsToggleTapSync => {
                        ui.toggle_tap_sync();
                    }
                    HitAction::LyricsTapMarkNow => {
                        ui.tap_sync_mark_now();
                    }
                    HitAction::LyricsTapUndo => {
                        ui.tap_sync_undo();
                    }
                    HitAction::LyricsTapSave => {
                        ui.finish_tap_sync();
                    }
                    HitAction::LyricsAutoSync => {
                        ui.start_auto_sync_current();
                    }
                    HitAction::LyricsAddLine => {
                        ui.add_lyric_line();
                    }
                    HitAction::LyricsEditLine(i) => {
                        ui.begin_edit_lyric_line(i);
                    }
                    HitAction::LyricsSaveEdit => {
                        ui.save_edit_lyric_line();
                    }
                    HitAction::LyricsCancelEdit => {
                        ui.cancel_edit_lyric_line();
                    }
                    HitAction::LyricsDeleteLine(i) => {
                        ui.delete_lyric_line(i);
                    }
                    HitAction::LyricsSetStudioMode(on) => {
                        if ui.studio.active != on {
                            ui.studio.active = on;
                            ui.studio_mode_fade = 0.0;
                            ui.ensure_anim_timer(true);
                        }
                        ui.tap_sync_active = false;
                        if on && ui.studio.selected_idx.is_none() {
                            ui.studio.selected_idx = ui.active_lyric_idx;
                        }
                    }
                    HitAction::StudioToggleLoop => {
                        ui.studio.loop_selected = !ui.studio.loop_selected;
                    }
                    HitAction::StudioToggleAutoFollow => {
                        ui.studio.auto_follow = !ui.studio.auto_follow;
                    }
                    HitAction::StudioToggleSnap => {
                        ui.studio.snap_enabled = !ui.studio.snap_enabled;
                    }
                    HitAction::StudioSetEditMode(m) => {
                        ui.studio.edit_mode = m;
                    }
                    HitAction::StudioUndo => {
                        ui.studio_undo();
                    }
                    HitAction::StudioZoom(factor) => {
                        let dur = ui.audio.shared.duration_secs().max(1.0);
                        let anchor = ui.audio.shared.position_secs();
                        let ax = ui.studio.time_to_x(anchor, ui.studio.layout.ruler_r.left);
                        ui.studio.zoom_at(factor, ax, dur);
                    }
                    HitAction::StudioAddLineAtPlayhead => {
                        ui.studio_add_line_at_playhead();
                    }
                    HitAction::StudioNudgeSelected(delta) => {
                        ui.studio_nudge_selected(delta);
                    }
                    HitAction::StudioSnapSelectedToPlayhead => {
                        ui.studio_snap_selected_to_playhead();
                    }
                    HitAction::StudioDeleteSelected => {
                        ui.studio_delete_selected();
                    }
                    HitAction::StudioDistributeUnsynced => {
                        ui.studio_distribute_unsynced();
                    }
                    HitAction::StudioAdjustHold(delta) => {
                        ui.studio_adjust_hold(delta);
                    }
                    HitAction::StudioResetHold => {
                        ui.studio_reset_hold();
                    }
                    HitAction::OnlineModeSearch => {
                        ui.online_import_mode = false;
                        ui.online_search_focused = true;
                        ui.import_url_focused = false;
                    }
                    HitAction::OnlineModeImport => {
                        ui.online_import_mode = true;
                        ui.online_search_focused = false;
                        ui.import_url_focused = true;
                    }
                    HitAction::ImportUrlBox => {
                        ui.caret_blink_t = 0.0;
                        if is_dbl_text {
                            ui.import_cur.select_all(&ui.import_url);
                        } else if let Some(ref d2d) = ui.d2d {
                            let rel_x = mx - ui.import_text_rect.left + ui.import_cur.scroll_x;
                            ui.import_cur.set_from_click_x(d2d, &ui.import_url, FontKind::Small, rel_x);
                        }
                    }
                    HitAction::ImportPasteUrl => {
                        if let Some(txt) = read_clipboard_text() {
                            ui.import_url = txt.chars().take(320).collect();
                            ui.import_cur = TextCursor { pos: ui.import_url.chars().count(), anchor: None, scroll_x: 0.0 };
                        }
                        ui.import_url_focused = true;
                    }
                    HitAction::ImportClearUrl => {
                        ui.import_url.clear();
                        ui.import_cur = TextCursor::default();
                        ui.import_url_focused = true;
                    }
                    HitAction::ImportFetchList => {
                        ui.start_fetch_import_playlist();
                    }
                    HitAction::ImportDownloadAll => {
                        ui.start_import_download_all();
                    }
                    HitAction::ImportStopAll => {
                        ui.import_cancel.store(true, Ordering::Relaxed);
                        ui.import_cancel = Arc::new(AtomicBool::new(false));
                        ui.import_batch_id = ui.import_batch_id.wrapping_add(1);
                        ui.import_downloading = false;
                    }
                    HitAction::ImportDownloadOne(idx) => {
                        ui.start_import_download_one(idx);
                    }
                    HitAction::DeleteTrack(idx) => {
                        ui.delete_track(hwnd, idx);
                    }
                    HitAction::ConfirmDeleteTrack => {
                        if let Some(p) = ui.delete_confirm_path.take() {
                            ui.start_deleting_track_anim(p);
                        }
                    }
                    HitAction::CancelDeleteTrack => {
                        ui.delete_confirm_path = None;
                    }
                    HitAction::DeleteModalNoop => {}
                    HitAction::SetAppLanguage(lang) => {
                        ui.state.language = lang;
                        set_en_global(lang.is_en());
                        update_tray_tooltip(hwnd, lang.is_en());
                        let snap = ui.build_pill_snapshot();
                        if let Some(pill) = &ui.pill {
                            pill.sync(snap, 0.016);
                        }
                        save_state(&ui.state);
                    }
                    HitAction::SetAsrEngine(eng) => {
                        ui.state.asr_engine = eng;
                        save_state(&ui.state);
                    }
                    HitAction::SetVocalFilter(vf) => {
                        ui.state.vocal_filter = vf;
                        save_state(&ui.state);
                    }
                    HitAction::SetAsrFastMode(fast) => {
                        ui.state.asr_fast_mode = fast;
                        save_state(&ui.state);
                    }
                    HitAction::ReplayOnboarding => {
                        ui.onboarding.open = true;
                        ui.onboarding.step = 0;
                        ui.onboarding.step_anim = 0.0;
                    }
                    HitAction::SetBgColor(col) => {
                        ui.state.bg_color = col;
                        save_state(&ui.state);
                    }
                    HitAction::PickCustomBgColor => {
                        ui.modal_dialog_open = true;
                        let picked = pick_color_dialog(hwnd, ui.state.bg_color);
                        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                            return 0;
                        }
                        ui.modal_dialog_open = false;
                        if let Some(col) = picked {
                            ui.state.bg_color = col;
                            save_state(&ui.state);
                        }
                    }
                    HitAction::PickBgImage => {
                        let title = if ui.state.language.is_en() {
                            "Choose background image"
                        } else {
                            "Выберите фото для заднего фона"
                        };
                        ui.modal_dialog_open = true;
                        let picked = pick_image_dialog_titled(hwnd, title);
                        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                            return 0;
                        }
                        ui.modal_dialog_open = false;
                        if let Some(path) = picked {
                            ui.state.bg_image_path = Some(path.to_string_lossy().to_string());
                            ui.custom_bg_bmp = None;
                            ui.custom_bg_loaded_path = None;
                            save_state(&ui.state);
                        }
                    }
                    HitAction::ClearBgImage => {
                        ui.state.bg_image_path = None;
                        ui.custom_bg_bmp = None;
                        ui.custom_bg_raw = None;
                        ui.custom_bg_loaded_path = None;
                        save_state(&ui.state);
                    }
                    HitAction::AppNameBox => {
                        ui.app_name_focused = true;
                        ui.caret_blink_t = 0.0;
                        if is_dbl_text {
                            ui.app_name_cur.select_all(&ui.app_name_buf);
                        } else if let Some(ref d2d) = ui.d2d {
                            let rel_x = mx - ui.app_name_text_rect.left + ui.app_name_cur.scroll_x;
                            ui.app_name_cur.set_from_click_x(d2d, &ui.app_name_buf, FontKind::Regular, rel_x);
                        }
                    }
                    HitAction::GroupNameBox => {
                        ui.caret_blink_t = 0.0;
                        if is_dbl_text {
                            ui.group_name_cur.select_all(&ui.new_group_name);
                        } else if let Some(ref d2d) = ui.d2d {
                            let rel_x = mx - ui.group_name_text_rect.left + ui.group_name_cur.scroll_x;
                            ui.group_name_cur.set_from_click_x(d2d, &ui.new_group_name, FontKind::Regular, rel_x);
                        }
                    }
                    HitAction::LyricEditBox => {
                        ui.caret_blink_t = 0.0;
                        if is_dbl_text {
                            ui.lyric_edit_cur.select_all(&ui.editing_lyric_buf);
                        } else if let Some(ref d2d) = ui.d2d {
                            let rel_x = mx - ui.lyric_edit_text_rect.left + ui.lyric_edit_cur.scroll_x;
                            ui.lyric_edit_cur.set_from_click_x(d2d, &ui.editing_lyric_buf, FontKind::SemiBold, rel_x);
                        }
                    }
                    HitAction::ResetAppName => {
                        ui.state.app_name = "DERZAN SOUND".to_string();
                        ui.app_name_buf = ui.state.app_name.clone();
                        ui.app_name_focused = false;
                        ui.app_name_cur = TextCursor { pos: ui.app_name_buf.chars().count(), anchor: None, scroll_x: 0.0 };
                        ui.sync_window_title();
                        save_state(&ui.state);
                    }
                    HitAction::PickAppAvatar => {
                        let title = if ui.state.language.is_en() {
                            "Choose app avatar"
                        } else {
                            "Выберите аватарку приложения"
                        };
                        ui.modal_dialog_open = true;
                        let picked = pick_image_dialog_titled(hwnd, title);
                        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                            return 0;
                        }
                        ui.modal_dialog_open = false;
                        if let Some(path) = picked {
                            ui.state.app_avatar_path = Some(path.to_string_lossy().to_string());
                            ui.custom_avatar_bmp = None;
                            ui.custom_avatar_loaded_path = None;
                            ui.custom_avatar_failed_path = None;
                            save_state(&ui.state);
                        }
                    }
                    HitAction::ClearAppAvatar => {
                        ui.state.app_avatar_path = None;
                        ui.custom_avatar_bmp = None;
                        ui.custom_avatar_loaded_path = None;
                        ui.custom_avatar_failed_path = None;
                        save_state(&ui.state);
                    }
                    HitAction::SetBgTintSurfaces(v) => {
                        ui.state.bg_tint_surfaces = v;
                        save_state(&ui.state);
                    }
                    HitAction::SetEqColorMode(mode) => {
                        ui.state.eq_color_mode = mode;
                        ui.state.eq_bass_color = mode != EqColorMode::Monochrome;
                        save_state(&ui.state);
                    }
                    HitAction::SetEqBrushColor(col) => {
                        ui.eq_brush_color = col;
                    }
                    HitAction::PickCustomEqBrushColor => {
                        ui.modal_dialog_open = true;
                        let picked = pick_color_dialog(hwnd, ui.eq_brush_color);
                        if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                            return 0;
                        }
                        ui.modal_dialog_open = false;
                        if let Some(col) = picked {
                            ui.eq_brush_color = col;
                        }
                    }
                    HitAction::ResetEqCustomColors => {
                        ui.state.eq_custom_colors = default_eq_custom_colors();
                        save_state(&ui.state);
                    }
                    act @ (HitAction::OpenFeedbackModal
                    | HitAction::CloseFeedbackModal
                    | HitAction::FeedbackSetKind(_)
                    | HitAction::FeedbackFocusTitle
                    | HitAction::FeedbackFocusBody
                    | HitAction::FeedbackAttachPhoto
                    | HitAction::FeedbackRemovePhoto(_)
                    | HitAction::FeedbackToggleSysInfo
                    | HitAction::FeedbackSubmit
                    | HitAction::FeedbackOpenPhotoFolder
                    | HitAction::FeedbackModalNoop) => {
                        ui.handle_feedback_action(hwnd, act, mx, my, is_dbl_text);
                    }
                    act @ (HitAction::OnboardingSetLang(_)
                    | HitAction::OnboardingNext
                    | HitAction::OnboardingBack
                    | HitAction::OnboardingFinish
                    | HitAction::OnboardingImport(_)
                    | HitAction::OnboardingOnlineSearch
                    | HitAction::OnboardingPickFolder) => {
                        let _ = ui.handle_onboarding_action(hwnd, act);
                    }
                    HitAction::CheckForUpdates => {
                        if !ui.update_checking && !ui.update_downloading {
                            updater::spawn_check_update(
                                ui.update_tx.clone(),
                                ui.hwnd as usize,
                                WM_APP_UPDATE,
                                ui.state.language.is_en(),
                            );
                        }
                    }
                    HitAction::InstallUpdate => {
                        if !ui.update_downloading {
                            if let Some(info) = ui.update_available.clone() {
                                save_state(&ui.state);
                                ui.update_downloading = true;
                                ui.update_progress = 0.0;
                                ui.update_downloaded_bytes = 0;
                                ui.update_total_bytes = info.asset_size;
                                ui.update_error = None;
                                updater::spawn_download_and_apply(
                                    info,
                                    ui.update_tx.clone(),
                                    ui.hwnd as usize,
                                    WM_APP_UPDATE,
                                    ui.state.language.is_en(),
                                );
                            }
                        }
                    }
                }
            } else if ui.studio_mouse_down(hwnd, mx, my) {
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            ui.ensure_anim_timer(true);
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_RBUTTONUP => {
            let mx = (lparam & 0xFFFF) as i16 as f32;
            let my = ((lparam >> 16) & 0xFFFF) as i16 as f32;
            if ui.right_tab == RightTab::Library && ui.list_rect.contains(mx, my) {
                for (_, r, act) in ui.hit_zones.iter().rev() {
                    if r.contains(mx, my) {
                        if let HitAction::PlayIndex(idx) = act {
                            let target_idx = *idx;
                            ui.modal_dialog_open = true;
                            show_track_group_menu(hwnd, ui, target_idx);
                            if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                                return 0;
                            }
                            ui.modal_dialog_open = false;
                            break;
                        }
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            // Сбрасываем ВСЕ флаги и завершаем действия ДО ReleaseCapture(),
            // чтобы синхронный WM_CAPTURECHANGED не столкнулся с активным &mut UiState.
            let mut need_release = false;
            let mut need_save = false;
            let mut need_repaint = false;

            if ui.hold_seek_dir != 0 {
                ui.end_seek_hold();
                need_release = true;
                need_repaint = true;
            }
            if ui.online_dragging_seek.take().is_some() || ui.online_dragging_vol.take().is_some() {
                ui.preview_audio.set_scrubbing(false);
                need_release = true;
                need_repaint = true;
            }
            let drag_flags: [&mut bool; 19] = [
                &mut ui.dragging_dot_size,
                &mut ui.dragging_seek_step,
                &mut ui.dragging_crossfade,
                &mut ui.dragging_translucency,
                &mut ui.dragging_dot_pulse,
                &mut ui.dragging_pulse_sharp,
                &mut ui.dragging_title_intro,
                &mut ui.dragging_light_fill,
                &mut ui.dragging_compact_w,
                &mut ui.dragging_compact_h,
                &mut ui.dragging_bg_dim,
                &mut ui.dragging_bg_intensity,
                &mut ui.dragging_bg_blur,
                &mut ui.dragging_bg_fill_main,
                &mut ui.dragging_bg_fill_pill_c,
                &mut ui.dragging_bg_fill_pill_e,
                &mut ui.dragging_bg_fill_vpill_c,
                &mut ui.dragging_bg_fill_vpill_e,
                &mut ui.dragging_eq_intensity,
            ];
            for f in drag_flags {
                if *f {
                    *f = false;
                    need_release = true;
                    need_save = true;
                    need_repaint = true;
                }
            }
            if ui.eq_brush_painting {
                ui.eq_brush_painting = false;
                need_release = true;
                need_save = true;
                need_repaint = true;
            }
            if let Some(ps) = ui.preview_dragging_slider.take() {
                need_release = true;
                need_repaint = true;
                match ps {
                    PreviewSlider::Volume => {
                        need_save = true;
                    }
                    PreviewSlider::Seek => {
                        let dur = ui.audio.shared.duration_secs();
                        if dur > 0.1 {
                            let target = ui.preview_drag_seek_frac * dur;
                            ui.pending_seek = Some((target, Instant::now()));
                            ui.display_seek_frac = ui.preview_drag_seek_frac;
                            ui.audio.seek(target);
                        }
                        ui.audio.set_scrubbing(false);
                    }
                }
            }
            if ui.dragging_seek {
                ui.dragging_seek = false;
                need_release = true;
                need_repaint = true;
                let dur = ui.audio.shared.duration_secs();
                if dur > 0.1 {
                    let target = ui.drag_seek_frac * dur;
                    ui.pending_seek = Some((target, Instant::now()));
                    ui.display_seek_frac = ui.drag_seek_frac;
                    ui.audio.seek(target);
                }
                ui.audio.set_scrubbing(false);
            }
            if ui.dragging_vol {
                ui.dragging_vol = false;
                need_release = true;
                need_save = true;
                need_repaint = true;
            }
            if ui.studio_finish_drag(false) {
                need_release = true;
                need_repaint = true;
            }
            if ui.dragging_scroll {
                ui.dragging_scroll = false;
                need_release = true;
            }
            if need_save {
                save_state(&ui.state);
            }
            if need_release {
                ReleaseCapture();
            }
            if need_repaint {
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_CAPTURECHANGED => {
            if ui.hold_seek_dir != 0 {
                ui.end_seek_hold();
            }
            ui.studio_finish_drag(true);
            ui.online_dragging_seek = None;
            ui.online_dragging_vol = None;
            ui.preview_audio.set_scrubbing(false);
            let mut need_save = false;
            let drag_flags: [&mut bool; 19] = [
                &mut ui.dragging_dot_size,
                &mut ui.dragging_seek_step,
                &mut ui.dragging_crossfade,
                &mut ui.dragging_translucency,
                &mut ui.dragging_dot_pulse,
                &mut ui.dragging_pulse_sharp,
                &mut ui.dragging_title_intro,
                &mut ui.dragging_light_fill,
                &mut ui.dragging_compact_w,
                &mut ui.dragging_compact_h,
                &mut ui.dragging_bg_dim,
                &mut ui.dragging_bg_intensity,
                &mut ui.dragging_bg_blur,
                &mut ui.dragging_bg_fill_main,
                &mut ui.dragging_bg_fill_pill_c,
                &mut ui.dragging_bg_fill_pill_e,
                &mut ui.dragging_bg_fill_vpill_c,
                &mut ui.dragging_bg_fill_vpill_e,
                &mut ui.dragging_eq_intensity,
            ];
            for f in drag_flags {
                if *f {
                    *f = false;
                    need_save = true;
                }
            }
            if ui.eq_brush_painting {
                ui.eq_brush_painting = false;
                need_save = true;
            }
            if let Some(ps) = ui.preview_dragging_slider.take() {
                match ps {
                    PreviewSlider::Seek => ui.audio.set_scrubbing(false),
                    PreviewSlider::Volume => need_save = true,
                }
            }
            if ui.dragging_seek {
                ui.dragging_seek = false;
                ui.audio.set_scrubbing(false);
            }
            if ui.dragging_vol {
                ui.dragging_vol = false;
                need_save = true;
            }
            if need_save {
                save_state(&ui.state);
            }
            ui.dragging_scroll = false;
            0
        }
        WM_MOUSEWHEEL => {
            if ui.onboarding.open || ui.feedback_open || ui.delete_confirm_path.is_some() {
                return 0;
            }
            let delta = ((wparam >> 16) as i16) as f32 / 120.0;
            if delta == 0.0 {
                return 0;
            }
            let mx = MOUSE_X.load(Ordering::Relaxed) as f32;
            let my = MOUSE_Y.load(Ordering::Relaxed) as f32;
            let vol_wheel_zone = RectF::new(
                ui.vol_rect.left - 48.0,
                ui.vol_rect.top - 16.0,
                ui.vol_rect.right + 48.0,
                ui.vol_rect.bottom + 16.0,
            );
            if vol_wheel_zone.contains(mx, my) {
                ui.state.volume = (ui.state.volume + delta * 0.05).clamp(0.0, 1.0);
                ui.audio.set_volume(ui.state.volume);
                save_state(&ui.state);
                ui.ensure_anim_timer(true);
                return 0;
            }
            if ui.right_tab == RightTab::Settings
                && matches!(ui.settings_room, SettingsRoom::Pill | SettingsRoom::Dot)
                && ui.preview_book_open
                && ui.preview_expanded
                && ui.list_rect.contains(mx, my)
                && ui.preview_body_rect.width() > 4.0
            {
                let book_zone = RectF::new(
                    ui.preview_body_rect.left - 180.0,
                    ui.preview_body_rect.top - 40.0,
                    ui.preview_body_rect.right + 180.0,
                    ui.preview_body_rect.bottom + 180.0,
                );
                if book_zone.contains(mx, my) {
                    let d = if delta > 0.0 { -1 } else { 1 };
                    ui.book_scroll_target = (ui.book_scroll_target + d as f32).clamp(1.0, 5000.0);
                    ui.sync_book_covers();
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
            }
            if ui.right_tab == RightTab::Online {
                if ui.online_import_mode {
                    if ui.import_list_rect.contains(mx, my) {
                        ui.import_scroll = (ui.import_scroll - delta * 76.0)
                            .clamp(0.0, ui.import_max_scroll);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                } else if ui.online_list_rect.contains(mx, my) {
                    ui.online_list_scroll_target = (ui.online_list_scroll_target - delta * 92.0)
                        .clamp(0.0, ui.online_list_max_scroll);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                return 0;
            }
            if ui.right_tab == RightTab::Lyrics {
                if !ui.list_rect.contains(mx, my) {
                    return 0;
                }
                if ui.studio.active {
                    let dur = ui.audio.shared.duration_secs().max(1.0);
                    let ctrl = (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
                    if ctrl {
                        let factor = if delta > 0.0 { 1.2 } else { 1.0 / 1.2 };
                        ui.studio.zoom_at(factor, mx, dur);
                    } else {
                        let vis = ui.studio.visible_secs();
                        let step = (vis * 0.16).max(0.8);
                        ui.studio.scroll_secs = (ui.studio.scroll_secs - delta * step).max(0.0);
                        ui.studio.clamp_scroll(dur);
                    }
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                let max_ls = ui.max_lyric_scroll();
                ui.lyric_scroll_target = (ui.lyric_scroll_target - delta * 76.0).clamp(-20.0, max_ls);
                ui.lyric_manual_until = Some(Instant::now() + std::time::Duration::from_secs(3));
            } else if ui.list_rect.contains(mx, my) {
                ui.scroll_target = (ui.scroll_target - delta * 96.0).clamp(0.0, ui.max_scroll);
            } else {
                return 0;
            }
            if !ui.anim_running {
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
            0
        }
        WM_KEYDOWN => {
            let vk = wparam as u16;
            let ctrl = (GetKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0;
            let shift = (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;

            if ui.onboarding.open {
                match vk {
                    x if x == VK_ESCAPE => {
                        ui.finish_onboarding();
                    }
                    x if x == VK_RETURN => {
                        if ui.onboarding.step == 0 {
                            ui.onboarding.step = 1;
                        } else {
                            ui.finish_onboarding();
                        }
                    }
                    _ => {}
                }
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.delete_confirm_path.is_some() {
                match vk {
                    x if x == VK_ESCAPE => {
                        ui.delete_confirm_path = None;
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    x if x == VK_RETURN => {
                        if let Some(p) = ui.delete_confirm_path.take() {
                            ui.start_deleting_track_anim(p);
                        }
                        ui.ensure_anim_timer(true);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    _ => {}
                }
                return 0;
            }

            if ui.feedback_open {
                if vk == VK_ESCAPE {
                    ui.feedback_open = false;
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                if vk == VK_TAB {
                    ui.feedback_focus = if ui.feedback_focus == 1 { 2 } else { 1 };
                    ui.caret_blink_t = 0.0;
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                if ui.feedback_focus == 1 {
                    if apply_text_edit_keydown(
                        &mut ui.feedback_title_cur,
                        &mut ui.feedback_title,
                        vk,
                        ctrl,
                        shift,
                        120,
                    )
                    .is_some()
                    {
                        ui.caret_blink_t = 0.0;
                        ui.ensure_anim_timer(true);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    if vk == VK_RETURN {
                        ui.feedback_focus = 2;
                        ui.caret_blink_t = 0.0;
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                    return 0;
                }
                if ui.feedback_focus == 2 {
                    if apply_text_edit_keydown(
                        &mut ui.feedback_body_cur,
                        &mut ui.feedback_body,
                        vk,
                        ctrl,
                        shift,
                        600,
                    )
                    .is_some()
                    {
                        ui.caret_blink_t = 0.0;
                        ui.ensure_anim_timer(true);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    return 0;
                }
                return 0;
            }

            if ctrl && vk == b'F' as u16 {
                ui.creating_group = false;
                ui.switch_right_tab(RightTab::Library);
                ui.search_focused = true;
                ui.search_cur.select_all(&ui.search_query);
                ui.caret_blink_t = 0.0;
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.editing_lyric_idx.is_some() && ui.right_tab == RightTab::Lyrics {
                if apply_text_edit_keydown(&mut ui.lyric_edit_cur, &mut ui.editing_lyric_buf, vk, ctrl, shift, 220).is_some() {
                    ui.caret_blink_t = 0.0;
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                match vk {
                    x if x == VK_ESCAPE => ui.cancel_edit_lyric_line(),
                    x if x == VK_RETURN => ui.save_edit_lyric_line(),
                    _ => {}
                }
                ui.ensure_anim_timer(true);
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.creating_group && ui.right_tab == RightTab::Groups {
                if apply_text_edit_keydown(&mut ui.group_name_cur, &mut ui.new_group_name, vk, ctrl, shift, 40).is_some() {
                    ui.caret_blink_t = 0.0;
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                match vk {
                    x if x == VK_ESCAPE => {
                        ui.creating_group = false;
                        ui.new_group_name.clear();
                        ui.group_name_cur = TextCursor::default();
                        ui.new_group_avatar = None;
                        ui.new_group_avatar_bmp = None;
                        ui.pending_group_track = None;
                    }
                    x if x == VK_RETURN => {
                        let name = ui.new_group_name.clone();
                        let av = ui.new_group_avatar.take();
                        let ft = ui.pending_group_track.take();
                        ui.new_group_avatar_bmp = None;
                        ui.creating_group = false;
                        ui.new_group_name.clear();
                        ui.group_name_cur = TextCursor::default();
                        let gid = ui.create_group_with(name, av, ft);
                        ui.selected_group_id = Some(gid);
                    }
                    _ => {}
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.online_search_focused {
                if apply_text_edit_keydown(&mut ui.online_cur, &mut ui.online_query, vk, ctrl, shift, 320).is_some() {
                    ui.caret_blink_t = 0.0;
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                match vk {
                    x if x == VK_ESCAPE => {
                        if !ui.online_query.is_empty() {
                            ui.online_query.clear();
                            ui.online_cur = TextCursor::default();
                        } else {
                            ui.online_search_focused = false;
                        }
                    }
                    x if x == VK_RETURN => ui.start_online_search(),
                    _ => {}
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.import_url_focused {
                if apply_text_edit_keydown(&mut ui.import_cur, &mut ui.import_url, vk, ctrl, shift, 320).is_some() {
                    ui.caret_blink_t = 0.0;
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                match vk {
                    x if x == VK_ESCAPE => {
                        if !ui.import_url.is_empty() {
                            ui.import_url.clear();
                            ui.import_cur = TextCursor::default();
                        } else {
                            ui.import_url_focused = false;
                        }
                    }
                    x if x == VK_RETURN => ui.start_fetch_import_playlist(),
                    _ => {}
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.app_name_focused {
                if let Some(changed) = apply_text_edit_keydown(&mut ui.app_name_cur, &mut ui.app_name_buf, vk, ctrl, shift, 28) {
                    ui.caret_blink_t = 0.0;
                    if changed {
                        ui.state.app_name = if ui.app_name_buf.trim().is_empty() {
                            "DERZAN SOUND".to_string()
                        } else {
                            ui.app_name_buf.clone()
                        };
                        ui.sync_window_title();
                        save_state(&ui.state);
                    }
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                match vk {
                    x if x == VK_ESCAPE || x == VK_RETURN => {
                        ui.app_name_focused = false;
                        if ui.app_name_buf.trim().is_empty() {
                            ui.app_name_buf = "DERZAN SOUND".to_string();
                        }
                        ui.state.app_name = ui.app_name_buf.clone();
                        ui.sync_window_title();
                        save_state(&ui.state);
                    }
                    _ => {}
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.search_focused {
                if let Some(changed) = apply_text_edit_keydown(&mut ui.search_cur, &mut ui.search_query, vk, ctrl, shift, 64) {
                    ui.caret_blink_t = 0.0;
                    if changed {
                        ui.refilter();
                    }
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                match vk {
                    x if x == VK_ESCAPE => {
                        if !ui.search_query.is_empty() {
                            ui.search_query.clear();
                            ui.search_cur = TextCursor::default();
                            ui.refilter();
                        } else {
                            ui.search_focused = false;
                        }
                    }
                    x if x == VK_RETURN => {
                        if let Some(&first) = ui.filtered_indices.first() {
                            ui.play_track(first);
                        }
                    }
                    _ => {}
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }

            if ui.right_tab == RightTab::Lyrics && ui.studio.active && ui.editing_lyric_idx.is_none() {
                let shift = (GetKeyState(VK_SHIFT as i32) as u16 & 0x8000) != 0;
                if ctrl && vk == b'Z' as u16 {
                    ui.studio_undo();
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                if vk == VK_DELETE {
                    ui.studio_delete_selected();
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
                if vk == VK_F2 {
                    if let Some(sel) = ui.studio.selected_idx {
                        ui.begin_edit_lyric_line(sel);
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                }
                if shift && (vk == VK_LEFT || vk == VK_RIGHT) {
                    let d = if vk == VK_RIGHT { 0.05 } else { -0.05 };
                    ui.studio_nudge_selected(d);
                    ui.ensure_anim_timer(true);
                    InvalidateRect(hwnd, ptr::null(), 0);
                    return 0;
                }
            }

            if ui.tap_sync_active && ui.right_tab == RightTab::Lyrics {
                match vk {
                    x if x == VK_SPACE => {
                        ui.tap_sync_mark_now();
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    x if x == VK_BACK => {
                        ui.tap_sync_undo();
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    x if x == VK_ESCAPE => {
                        ui.tap_sync_active = false;
                        InvalidateRect(hwnd, ptr::null(), 0);
                        return 0;
                    }
                    _ => {}
                }
            }

            match vk {
                x if x == VK_SPACE => ui.toggle_play_pause(),
                x if x == VK_LEFT => {
                    if ctrl {
                        ui.prev_track();
                    } else {
                        let p = ui.audio.shared.position_secs();
                        let step = ui.state.seek_step_secs.clamp(1.0, 60.0);
                        ui.audio.seek((p - step).max(0.0));
                    }
                }
                x if x == VK_RIGHT => {
                    if ctrl {
                        ui.next_track(true);
                    } else {
                        let p = ui.audio.shared.position_secs();
                        let d = ui.audio.shared.duration_secs();
                        let step = ui.state.seek_step_secs.clamp(1.0, 60.0);
                        ui.audio.seek((p + step).min(d.max(0.0)));
                    }
                }
                x if x == VK_UP => {
                    ui.state.volume = (ui.state.volume + 0.05).clamp(0.0, 1.0);
                    ui.audio.set_volume(ui.state.volume);
                    save_state(&ui.state);
                }
                x if x == VK_DOWN => {
                    ui.state.volume = (ui.state.volume - 0.05).clamp(0.0, 1.0);
                    ui.audio.set_volume(ui.state.volume);
                    save_state(&ui.state);
                }
                x if !ctrl && x == b'M' as u16 => {
                    if ui.state.volume > 0.005 {
                        ui.muted_prev_vol = ui.state.volume;
                        ui.state.volume = 0.0;
                    } else {
                        ui.state.volume = ui.muted_prev_vol.max(0.25);
                    }
                    ui.audio.set_volume(ui.state.volume);
                    save_state(&ui.state);
                }
                x if !ctrl && x == b'S' as u16 => {
                    ui.state.shuffle = !ui.state.shuffle;
                    save_state(&ui.state);
                }
                x if !ctrl && x == b'R' as u16 => {
                    ui.state.repeat = match ui.state.repeat {
                        RepeatMode::All => RepeatMode::One,
                        RepeatMode::One => RepeatMode::Off,
                        RepeatMode::Off => RepeatMode::All,
                    };
                    save_state(&ui.state);
                }
                x if !ctrl && x == b'L' as u16 => {
                    let next = if ui.right_tab == RightTab::Lyrics {
                        RightTab::Library
                    } else {
                        RightTab::Lyrics
                    };
                    ui.switch_right_tab(next);
                }
                x if x == VK_ESCAPE && !ui.search_query.is_empty() => {
                    ui.search_query.clear();
                    ui.refilter();
                }
                _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
            }
            ui.ensure_anim_timer(true);
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_CHAR => {
            if ui.onboarding.open || ui.delete_confirm_path.is_some() {
                return 0;
            }
            if ui.feedback_open {
                if let Some(ch) = char::from_u32(wparam as u32) {
                    if !ch.is_control() {
                        if ui.feedback_focus == 1 {
                            ui.feedback_title_cur.insert_char(&mut ui.feedback_title, ch, 120);
                            ui.caret_blink_t = 0.0;
                            InvalidateRect(hwnd, ptr::null(), 0);
                        } else if ui.feedback_focus == 2 {
                            ui.feedback_body_cur.insert_char(&mut ui.feedback_body, ch, 600);
                            ui.caret_blink_t = 0.0;
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
                return 0;
            }
            if ui.editing_lyric_idx.is_some() && ui.right_tab == RightTab::Lyrics {
                if let Some(ch) = char::from_u32(wparam as u32) {
                    if !ch.is_control() {
                        ui.lyric_edit_cur.insert_char(&mut ui.editing_lyric_buf, ch, 220);
                        ui.caret_blink_t = 0.0;
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                return 0;
            }
            if ui.creating_group && ui.right_tab == RightTab::Groups {
                if let Some(ch) = char::from_u32(wparam as u32) {
                    if !ch.is_control() {
                        ui.group_name_cur.insert_char(&mut ui.new_group_name, ch, 40);
                        ui.caret_blink_t = 0.0;
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                return 0;
            }
            if ui.online_search_focused {
                if let Some(ch) = char::from_u32(wparam as u32) {
                    if !ch.is_control() {
                        ui.online_cur.insert_char(&mut ui.online_query, ch, 320);
                        ui.caret_blink_t = 0.0;
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                return 0;
            }
            if ui.import_url_focused {
                if let Some(ch) = char::from_u32(wparam as u32) {
                    if !ch.is_control() {
                        ui.import_cur.insert_char(&mut ui.import_url, ch, 320);
                        ui.caret_blink_t = 0.0;
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                return 0;
            }
            if ui.search_focused {
                if let Some(ch) = char::from_u32(wparam as u32) {
                    if !ch.is_control() {
                        ui.search_cur.insert_char(&mut ui.search_query, ch, 64);
                        ui.caret_blink_t = 0.0;
                        ui.refilter();
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                return 0;
            }
            if ui.app_name_focused {
                if let Some(ch) = char::from_u32(wparam as u32) {
                    if !ch.is_control() {
                        ui.app_name_cur.insert_char(&mut ui.app_name_buf, ch, 28);
                        ui.caret_blink_t = 0.0;
                        ui.state.app_name = if ui.app_name_buf.trim().is_empty() {
                            "DERZAN SOUND".to_string()
                        } else {
                            ui.app_name_buf.clone()
                        };
                        ui.sync_window_title();
                        save_state(&ui.state);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_APP_ONLINE => {
            ui.handle_online_events();
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_APP_SYNC => {
            while let Ok(ev) = ui.sync_rx.try_recv() {
                match ev {
                    SyncEvent::Progress { track_idx, status } => {
                        if Some(track_idx) == ui.current_idx {
                            ui.sync_status = status;
                        }
                    }
                    SyncEvent::Done {
                        track_idx: _,
                        track_path,
                        result,
                    } => {
                        ui.sync_busy = false;
                        let is_cur = ui
                            .current_idx
                            .and_then(|i| ui.tracks.get(i))
                            .map(|t| t.path == track_path)
                            .unwrap_or(false);
                        match result {
                            Ok(data) => {
                                let editing_this = is_cur && ui.editing_lyric_idx.is_some();
                                let save_res = if !editing_this {
                                    let raw = lyrics::serialize_lrc(&data);
                                    lyrics::save_lyrics_lrc(&track_path, &raw)
                                } else {
                                    Ok(())
                                };
                                if is_cur && !editing_this {
                                    ui.lyrics_data = Some(data);
                                    ui.lyrics_loading = false;
                                    ui.active_lyric_idx = None;
                                    ui.lyric_bounce_t = 0.0;
                                    ui.sync_status = match save_res {
                                        Ok(()) => {
                                            if ui.state.language.is_en() {
                                                "Synced 1:1 ✓".to_string()
                                            } else {
                                                "Синхронизировано 1 к 1 ✓".to_string()
                                            }
                                        }
                                        Err(e) => e,
                                    };
                                }
                            }
                            Err(e) => {
                                if is_cur {
                                    ui.sync_status = e;
                                }
                            }
                        }
                    }
                }
            }
            ui.ensure_anim_timer(true);
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_APP_UPDATE => {
            while let Ok(ev) = ui.update_rx.try_recv() {
                match ev {
                    updater::UpdateEvent::Checking => {
                        ui.update_checking = true;
                        ui.update_error = None;
                        ui.update_up_to_date = false;
                    }
                    updater::UpdateEvent::UpToDate { .. } => {
                        ui.update_checking = false;
                        ui.update_up_to_date = true;
                        ui.update_available = None;
                        ui.update_error = None;
                    }
                    updater::UpdateEvent::Available(info) => {
                        ui.update_checking = false;
                        ui.update_up_to_date = false;
                        ui.update_available = Some(info);
                        ui.update_error = None;
                    }
                    updater::UpdateEvent::DownloadProgress { downloaded, total } => {
                        ui.update_downloading = true;
                        ui.update_downloaded_bytes = downloaded;
                        ui.update_total_bytes = total;
                        ui.update_progress = if total > 0 {
                            (downloaded as f32 / total as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                    }
                    updater::UpdateEvent::ReadyToRestart => {
                        save_state(&ui.state);
                        ui.force_quit = true;
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                        return 0;
                    }
                    updater::UpdateEvent::Error(msg) => {
                        ui.update_checking = false;
                        ui.update_downloading = false;
                        ui.update_error = Some(msg);
                    }
                }
            }
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_APP_THUMB => {
            let mut processed = 0usize;
            while processed < 8 {
                let Ok(msg) = ui.thumb_rx.try_recv() else {
                    break;
                };
                ui.thumb_pending.remove(&msg.path);
                let has_target = ui
                    .d2d
                    .as_ref()
                    .and_then(|d| d.target.as_ref())
                    .is_some();
                let mut bmp = None;
                let mut skip_cache = false;
                if let Some((w, h, bgra)) = msg.decoded {
                    if has_target {
                        bmp = ui.d2d.as_ref().and_then(|d| d.create_bitmap_bgra(w, h, &bgra));
                    } else {
                        skip_cache = true;
                    }
                    let matched_ids: Vec<usize> = ui
                        .book_synced_by_idx
                        .iter()
                        .filter_map(|(&idx, p)| if p == &msg.path { Some(idx) } else { None })
                        .collect();
                    if !matched_ids.is_empty() || ui.book_bgra_cache.len() < 32 {
                        if ui.book_bgra_cache.len() >= 32 {
                            let active_paths: Vec<PathBuf> = ui.book_synced_by_idx.values().cloned().collect();
                            ui.book_bgra_cache.retain(|p, _| active_paths.contains(p));
                            if ui.book_bgra_cache.len() >= 32 {
                                ui.book_bgra_cache.clear();
                            }
                        }
                        ui.book_bgra_cache.insert(msg.path.clone(), (w, h, bgra.clone()));
                        if !matched_ids.is_empty() {
                            if let Some(pill) = &ui.pill {
                                for idx in matched_ids {
                                    unsafe {
                                        pill.set_book_cover_by_idx(idx, Some((w, h, bgra.clone())));
                                    }
                                }
                            }
                        }
                    }
                }
                if !skip_cache {
                    ui.thumb_cache.insert(msg.path, bmp);
                }
                processed += 1;
            }
            if processed == 8 {
                PostMessageW(hwnd, WM_APP_THUMB, 0, 0);
            }
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_APP_COVER => {
            while let Ok(msg) = ui.cover_rx.try_recv() {
                let is_cur = ui
                    .current_idx
                    .and_then(|i| ui.tracks.get(i))
                    .map(|t| t.path == msg.path)
                    .unwrap_or(false);
                if is_cur {
                    if ui.cover_bmp.is_some() && ui.prev_cover_bmp.is_none() {
                        ui.prev_cover_bmp = ui.cover_bmp.take();
                    }
                    if let Some((w, h, bgra)) = msg.decoded {
                        ui.cover_edge_rgb = metadata::extract_border_color_bgra(w, h, &bgra);
                        ui.cover_ring_rgb = metadata::extract_ring_colors_bgra(w, h, &bgra);
                        let pal = metadata::extract_cover_eq_palette_bgra(w, h, &bgra, BANDS);
                        for (dst, src) in ui.cover_eq_colors.iter_mut().zip(pal.into_iter()) {
                            *dst = src;
                        }
                        if let Some(pill) = &ui.pill {
                            pill.set_cover_bgra(w, h, Some(&bgra));
                        }
                        ui.cover_bmp = ui.d2d.as_ref().and_then(|d| d.create_bitmap_bgra(w, h, &bgra));
                        ui.aura_circle_bmp = metadata::build_directional_aura_bgra(w, h, &bgra, true)
                            .and_then(|(aw, ah, ab)| ui.d2d.as_ref().and_then(|d| d.create_bitmap_bgra(aw, ah, &ab)));
                        ui.aura_rect_bmp = metadata::build_directional_aura_bgra(w, h, &bgra, false)
                            .and_then(|(aw, ah, ab)| ui.d2d.as_ref().and_then(|d| d.create_bitmap_bgra(aw, ah, &ab)));
                        ui.last_cover_bgra = Some((w, h, bgra));
                    } else {
                        ui.cover_edge_rgb = [230, 232, 245];
                        ui.cover_ring_rgb = [[230, 232, 245]; BANDS];
                        ui.cover_eq_colors = [[215, 220, 232]; BANDS];
                        if let Some(pill) = &ui.pill {
                            pill.set_cover_bgra(0, 0, None);
                        }
                        ui.cover_bmp = None;
                        ui.aura_circle_bmp = None;
                        ui.aura_rect_bmp = None;
                        ui.last_cover_bgra = None;
                    }
                    ui.cover_fade = 0.0;
                    ui.ensure_anim_timer(true);
                }
            }
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_APP_LYRICS => {
            while let Ok(msg) = ui.lyrics_rx.try_recv() {
                let is_cur = ui
                    .current_idx
                    .and_then(|i| ui.tracks.get(i))
                    .map(|t| t.path == msg.path)
                    .unwrap_or(false);
                if is_cur {
                    ui.lyrics_loading = false;
                    ui.lyrics_data = msg.data;
                    ui.active_lyric_idx = None;
                    ui.lyric_bounce_t = 0.0;
                    ui.ensure_anim_timer(true);
                }
            }
            InvalidateRect(hwnd, ptr::null(), 0);
            0
        }
        WM_APP_TRAY => {
            let ev = (lparam & 0xFFFF) as u32;
            if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                if ui.main_hidden {
                    ui.restore_from_tray();
                } else {
                    ui.hide_to_pill();
                }
            } else if ev == WM_RBUTTONUP {
                ui.modal_dialog_open = true;
                show_tray_menu(hwnd, ui);
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) == 0 {
                    return 0;
                }
                ui.modal_dialog_open = false;
            }
            0
        }
        WM_COMMAND => {
            let cmd = (wparam & 0xFFFF) as usize;
            match cmd {
                TRAY_CMD_OPEN => ui.restore_from_tray(),
                TRAY_CMD_PLAY_PAUSE => ui.toggle_play_pause(),
                TRAY_CMD_NEXT => ui.next_track(true),
                TRAY_CMD_TOGGLE_PILL => {
                    let vis = ui.pill.as_ref().map(|p| p.is_visible()).unwrap_or(false);
                    if vis {
                        if let Some(pill) = &ui.pill {
                            pill.hide();
                        }
                        ui.book_synced_by_idx.clear();
                    } else {
                        let snap = ui.build_pill_snapshot();
                        if let Some(pill) = &ui.pill {
                            pill.sync(snap, 0.016);
                            pill.show();
                        }
                        ui.book_synced_by_idx.clear();
                        ui.sync_book_covers();
                        ui.ensure_anim_timer(true);
                    }
                }
                TRAY_CMD_EXIT => {
                    ui.force_quit = true;
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                c if c >= GROUP_MENU_BASE && c < GROUP_MENU_BASE + 500 => {
                    let gpos = c - GROUP_MENU_BASE;
                    if let (Some(t_idx), Some(gid)) = (
                        ui.context_track_idx.take(),
                        ui.state.groups.get(gpos).map(|g| g.id),
                    ) {
                        if let Some(fname) = ui.tracks.get(t_idx).map(|t| t.file_name.clone()) {
                            ui.toggle_track_in_group(gid, &fname);
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
                GROUP_MENU_NEW => {
                    if let Some(t_idx) = ui.context_track_idx.take() {
                        if let Some(fname) = ui.tracks.get(t_idx).map(|t| t.file_name.clone()) {
                            ui.switch_right_tab(RightTab::Groups);
                            ui.selected_group_id = None;
                            ui.group_closing = false;
                            ui.group_drop_t = 1.0;
                            ui.group_pick_mode = false;
                            ui.creating_group = true;
                            ui.new_group_name = if ui.state.language.is_en() {
                                format!("Group {}", ui.state.groups.len() + 1)
                            } else {
                                format!("Группа {}", ui.state.groups.len() + 1)
                            };
                            ui.group_name_cur = TextCursor {
                                pos: ui.new_group_name.chars().count(),
                                anchor: None,
                                scroll_x: 0.0,
                            };
                            ui.new_group_avatar = None;
                            ui.new_group_avatar_bmp = None;
                            ui.pending_group_track = Some(fname);
                            InvalidateRect(hwnd, ptr::null(), 0);
                        }
                    }
                }
                TRACK_MENU_LYRICS => {
                    if let Some(t_idx) = ui.context_track_idx.take() {
                        ui.open_lyrics_search_for_track(t_idx);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                TRACK_MENU_DELETE => {
                    if let Some(t_idx) = ui.context_track_idx.take() {
                        ui.delete_track(hwnd, t_idx);
                        InvalidateRect(hwnd, ptr::null(), 0);
                    }
                }
                _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
            }
            0
        }
        WM_APP_PILL_CMD => {
            match wparam as usize {
                PILL_CMD_RESTORE => ui.restore_from_tray(),
                PILL_CMD_HIDE => {
                    ui.audio.stop();
                    if let Some(pill) = &ui.pill {
                        pill.hide();
                    }
                    ui.force_quit = true;
                    PostMessageW(hwnd, WM_CLOSE, 0, 0);
                }
                PILL_CMD_PLAY_PAUSE => ui.toggle_play_pause(),
                PILL_CMD_PREV => ui.prev_track(),
                PILL_CMD_NEXT => ui.next_track(true),
                PILL_CMD_SEEK_PERMILLE => {
                    let dur = ui.audio.shared.duration_secs();
                    if dur > 0.1 {
                        let frac = (lparam as f32 / 1000.0).clamp(0.0, 1.0);
                        let target = frac * dur;
                        ui.pending_seek = Some((target, Instant::now()));
                        ui.display_seek_frac = frac;
                        ui.audio.seek(target);
                    }
                }
                PILL_CMD_WAKE => {}
                PILL_CMD_LAYOUT_CHANGED => {
                    if let Some(pill) = &ui.pill {
                        let (ax, ay, vert) = pill.layout_state();
                        ui.state.pill_x = Some(ax);
                        ui.state.pill_y = Some(ay);
                        ui.state.pill_vertical = vert;
                        save_state(&ui.state);
                    }
                }
                PILL_CMD_VOLUME_PERMILLE => {
                    let v = (lparam as f32 / 1000.0).clamp(0.0, 1.0);
                    ui.state.volume = v;
                    ui.display_vol = v;
                    ui.audio.set_volume(v);
                    save_state(&ui.state);
                }
                PILL_CMD_SEEK_HOLD_START => {
                    ui.begin_seek_hold(if lparam < 0 { -1 } else { 1 });
                }
                PILL_CMD_SEEK_HOLD_END => {
                    ui.end_seek_hold();
                }
                PILL_CMD_SCRUB_STATE => {
                    ui.audio.set_scrubbing(lparam != 0);
                }
                PILL_CMD_PLAY_TRACK_IDX => {
                    ui.play_track(lparam as usize);
                }
                PILL_CMD_BOOK_TOGGLE => {
                    ui.book_open = lparam != 0;
                    if ui.book_open {
                        ui.book_offset = 1;
                        ui.book_scroll_pos = 1.0;
                        ui.book_scroll_target = 1.0;
                        ui.sync_book_covers();
                    }
                }
                PILL_CMD_BOOK_SCROLL => {
                    let d = if lparam < 0 { -1 } else { 1 };
                    ui.book_scroll_target = (ui.book_scroll_target + d as f32).clamp(1.0, 5000.0);
                    ui.sync_book_covers();
                }
                _ => {}
            }
            ui.ensure_anim_timer(true);
            0
        }
        WM_TIMER => {
            if wparam == RAM_TIMER_ID {
                ui.update_ram();
                if !ui.audio.shared.is_playing.load(Ordering::Relaxed)
                    && !ui.anim_running
                    && !ui.trimmed_idle
                {
                    ui.trim_working_set();
                }
                InvalidateRect(hwnd, ptr::null(), 0);
                return 0;
            }
            if wparam == ANIM_TIMER_ID {
                ui.step_animations();
            }
            0
        }
        WM_PAINT => {
            let mut ps = std::mem::zeroed();
            BeginPaint(hwnd, &mut ps);
            paint_ui(ui);
            EndPaint(hwnd, &mut ps);
            0
        }
        WM_CLOSE => {
            if ui.modal_dialog_open {
                return 0;
            }
            if !ui.force_quit {
                ui.hide_to_pill();
                return 0;
            }
            save_state(&ui.state);
            if ui.tray_added {
                remove_tray_icon(hwnd);
                ui.tray_added = false;
            }
            if let Some(pill) = ui.pill.take() {
                pill.destroy();
            }
            if let Some(morph) = ui.morph.take() {
                morph.destroy();
            }
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            KillTimer(hwnd, ANIM_TIMER_ID);
            KillTimer(hwnd, RAM_TIMER_ID);
            if ui.timer_period_active {
                timeEndPeriod(1);
                ui.timer_period_active = false;
            }
            ui.audio.stop();
            ui.preview_audio.stop();
            ui.ui_destroyed_flag.store(true, Ordering::Release);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn draw_editable_text(
    d2d: &D2DContext,
    text: &str,
    placeholder: &str,
    rect: RectF,
    font: FontKind,
    focused: bool,
    cur: &mut TextCursor,
    caret_blink_t: f32,
    text_col: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    ph_col: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
) {
    if text.is_empty() {
        cur.scroll_x = 0.0;
        d2d.draw_text(placeholder, rect, font, ph_col, HAlign::Left);
        if focused && caret_blink_t < 0.58 {
            let cy = (rect.top + rect.bottom) * 0.5;
            d2d.fill_round_rect(
                RectF::new(rect.left, cy - 8.5, rect.left + 1.6, cy + 8.5),
                0.8,
                text_col,
            );
        }
        return;
    }

    let len = text.chars().count();
    let pos_c = cur.pos.min(len);
    let byte_at = |ci: usize| {
        text.char_indices()
            .nth(ci)
            .map(|(b, _)| b)
            .unwrap_or(text.len())
    };
    let caret_px = d2d.measure_text_width(&text[..byte_at(pos_c)], font);
    let avail_w = rect.width().max(12.0);
    let scroll_x = if focused && caret_px > avail_w - 6.0 {
        caret_px - (avail_w - 6.0)
    } else {
        0.0
    };
    cur.scroll_x = scroll_x;

    d2d.push_clip(rect);
    if focused {
        if let Some((s, e)) = cur.selection_range(text) {
            let x0 = rect.left + d2d.measure_text_width(&text[..byte_at(s)], font) - scroll_x;
            let x1 = rect.left + d2d.measure_text_width(&text[..byte_at(e)], font) - scroll_x;
            let cy = (rect.top + rect.bottom) * 0.5;
            d2d.fill_round_rect(
                RectF::new(x0, cy - 9.5, x1.max(x0 + 3.0), cy + 9.5),
                3.0,
                rgba(110, 168, 255, 0.36),
            );
        }
    }
    let text_draw_r = RectF::new(
        rect.left - scroll_x,
        rect.top,
        (rect.left - scroll_x + 4096.0).max(rect.right),
        rect.bottom,
    );
    d2d.draw_text(text, text_draw_r, font, text_col, HAlign::Left);

    if focused && (caret_blink_t < 0.58 || cur.anchor.is_some()) {
        let cx = rect.left + caret_px - scroll_x;
        let cy = (rect.top + rect.bottom) * 0.5;
        d2d.fill_round_rect(
            RectF::new(cx - 0.8, cy - 8.5, cx + 0.8, cy + 8.5),
            0.8,
            text_col,
        );
    }
    d2d.pop_clip();
}

fn paint_eq_bars_shared(
    d2d: &D2DContext,
    eq_rect: RectF,
    spectrum: &[f32; BANDS],
    peaks: &[f32; BANDS],
    bass_energy: f32,
    mode: EqColorMode,
    bass_intensity: f32,
    cover_eq_colors: &[[u8; 3]; BANDS],
    custom_colors: &[[u8; 3]],
    auto_hue: f32,
    alpha: f32,
) {
    d2d.fill_round_rect(eq_rect, 8.0, rgba(0, 0, 0, 0.28 * alpha));
    d2d.draw_round_rect(eq_rect, 8.0, rgba(255, 255, 255, 0.06 * alpha), 1.0);

    let gap = 4.0;
    let pad_x = 10.0;
    let avail_w = (eq_rect.width() - pad_x * 2.0).max(1.0);
    let bar_w = ((avail_w - gap * (BANDS as f32 - 1.0)) / BANDS as f32).max(2.0);
    let max_h = (eq_rect.height() - 14.0).max(8.0);
    let base_y = eq_rect.bottom - 7.0;
    let bass_e = bass_energy.clamp(0.0, 1.0);
    let bi = bass_intensity.clamp(0.0, 1.0);
    let bass_drive = (bass_e * 1.65).clamp(0.0, 1.0);
    let rest_mix = 1.0 - bi * 0.86;

    if mode != EqColorMode::Monochrome && (bass_e > 0.02 || bi < 0.3) {
        let glow_col = match mode {
            EqColorMode::Monochrome => rgb(255, 255, 255),
            EqColorMode::Auto => {
                let [r, g, b] = hsl_to_rgb(auto_hue, 0.92, 0.58);
                rgb(r, g, b)
            }
            EqColorMode::Cover => {
                let mut sr = 0u32;
                let mut sg = 0u32;
                let mut sb = 0u32;
                for c in cover_eq_colors.iter() {
                    sr += c[0] as u32;
                    sg += c[1] as u32;
                    sb += c[2] as u32;
                }
                let n = cover_eq_colors.len().max(1) as u32;
                rgb((sr / n) as u8, (sg / n) as u8, (sb / n) as u8)
            }
            EqColorMode::CustomBrush => {
                let mut sr = 0u32;
                let mut sg = 0u32;
                let mut sb = 0u32;
                let cnt = custom_colors.len().min(6).max(1);
                for c in custom_colors.iter().take(cnt) {
                    sr += c[0] as u32;
                    sg += c[1] as u32;
                    sb += c[2] as u32;
                }
                rgb((sr / cnt as u32) as u8, (sg / cnt as u32) as u8, (sb / cnt as u32) as u8)
            }
        };
        let glow_a = (0.04 + 0.26 * (rest_mix * 0.4 + (1.0 - rest_mix * 0.4) * bass_e))
            .clamp(0.0, 0.32)
            * alpha;
        d2d.push_clip(eq_rect);
        d2d.fill_radial_glow(
            (eq_rect.left + eq_rect.right) * 0.5,
            eq_rect.bottom,
            eq_rect.width() * 0.62,
            eq_rect.height() * 1.05,
            with_alpha_helper(glow_col, glow_a),
        );
        d2d.pop_clip();
    }

    for i in 0..BANDS {
        let bx = eq_rect.left + pad_x + i as f32 * (bar_w + gap);
        let val = spectrum[i].clamp(0.0, 1.0);
        let bh = (val * max_h).max(2.5);
        let base_col = lerp_color(rgba(160, 160, 175, 0.55 * alpha), rgba(250, 250, 255, alpha), val);

        let (bar_col, peak_col) = match mode {
            EqColorMode::Monochrome => (base_col, rgba(255, 255, 255, 0.65 * alpha)),
            _ => {
                let t_band = i as f32 / (BANDS.saturating_sub(1).max(1)) as f32;
                let vivid_col = match mode {
                    EqColorMode::Auto => {
                        let [r, g, b] = hsl_to_rgb(auto_hue + t_band * 240.0, 0.90, 0.60);
                        rgb(r, g, b)
                    }
                    EqColorMode::Cover => {
                        let [r, g, b] = cover_eq_colors[i];
                        rgb(r, g, b)
                    }
                    EqColorMode::CustomBrush => {
                        let c = custom_colors.get(i).copied().unwrap_or([255, 72, 138]);
                        rgb(c[0], c[1], c[2])
                    }
                    EqColorMode::Monochrome => rgb(250, 250, 255),
                };
                let color_mix = (rest_mix + (1.0 - rest_mix) * bass_drive * (0.45 + 0.55 * val)).clamp(0.0, 1.0);
                let bc = lerp_color(
                    base_col,
                    with_alpha_helper(vivid_col, (0.64 + 0.36 * val).clamp(0.0, 1.0) * alpha),
                    color_mix,
                );
                let pc = lerp_color(
                    rgba(255, 255, 255, 0.65 * alpha),
                    with_alpha_helper(vivid_col, 0.94 * alpha),
                    (rest_mix * 0.6 + (1.0 - rest_mix * 0.6) * bass_drive).clamp(0.0, 1.0),
                );
                (bc, pc)
            }
        };

        d2d.fill_round_rect(RectF::new(bx, base_y - bh, bx + bar_w, base_y), 1.5, bar_col);

        let pk = peaks[i];
        if pk > 0.04 {
            let py = base_y - (pk * max_h).max(3.0) - 2.0;
            d2d.fill_rect(RectF::new(bx, py, bx + bar_w, py + 1.5), peak_col);
        }
    }
}

unsafe fn paint_ui(ui: &mut UiState) {
    if IsIconic(ui.hwnd) != 0 {
        return;
    }
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    GetClientRect(ui.hwnd, &mut rc);
    if rc.right - rc.left < 20 || rc.bottom - rc.top < 20 {
        return;
    }
    let w = (rc.right - rc.left) as f32;
    let h = (rc.bottom - rc.top) as f32;

    if ui.d2d.is_none() {
        ui.d2d = D2DContext::new().ok();
    }
    let Some(mut d2d) = ui.d2d.take() else { return };
    if d2d.ensure_target(windows::Win32::Foundation::HWND(ui.hwnd), w as u32, h as u32).is_err() {
        ui.d2d = Some(d2d);
        return;
    }

    let mut pt = POINT { x: -1, y: -1 };
    if GetCursorPos(&mut pt) != 0 && ScreenToClient(ui.hwnd, &mut pt) != 0 {
        MOUSE_X.store(pt.x, Ordering::Relaxed);
        MOUSE_Y.store(pt.y, Ordering::Relaxed);
    }
    let real_mx = MOUSE_X.load(Ordering::Relaxed) as f32;
    let real_my = MOUSE_Y.load(Ordering::Relaxed) as f32;
    let modal_open = ui.onboarding.open || ui.feedback_open || ui.delete_confirm_path.is_some();
    let (mx, my) = if modal_open {
        (-10000.0, -10000.0)
    } else {
        (real_mx, real_my)
    };

    // Восстанавливаем обложку и ауру из сырых BGRA после пересоздания D2D target
    if ui.cover_bmp.is_none() {
        if let Some((cw, ch, ref bgra)) = ui.last_cover_bgra {
            ui.cover_bmp = d2d.create_bitmap_bgra(cw, ch, bgra);
            ui.aura_circle_bmp = metadata::build_directional_aura_bgra(cw, ch, bgra, true)
                .and_then(|(aw, ah, ab)| d2d.create_bitmap_bgra(aw, ah, &ab));
            ui.aura_rect_bmp = metadata::build_directional_aura_bgra(cw, ch, bgra, false)
                .and_then(|(aw, ah, ab)| d2d.create_bitmap_bgra(aw, ah, &ab));
        }
    }

    ui.hit_zones.clear();
    for s in ui.hover_slots.iter_mut() {
        s.seen = false;
    }

    d2d.begin_draw();

    // Кастомный фон окна (цвет + фото + интенсивность + затемнение + размытие + режим заполнения)
    ui.ensure_custom_bitmaps(&d2d);
    let main_fill = ui.state.bg_fill_main.clamp(0.0, 1.0);
    let [eff_r, eff_g, eff_b] = ui.effective_bg_rgb(main_fill);
    let eff_bg_col = rgb(eff_r, eff_g, eff_b);
    let has_custom_bg_col = ui.state.bg_color != [9, 9, 11] && ui.state.bg_color_intensity > 0.01 && main_fill > 0.01;
    if has_custom_bg_col {
        d2d.fill_rect(RectF::new(-2.0, -2.0, w + 2.0, h + 2.0), eff_bg_col);
        if ui.state.bg_blur > 0.02 && ui.custom_bg_bmp.is_none() {
            let [cr, cg, cb] = ui.state.bg_color;
            let glow_a = (0.28 * ui.state.bg_blur * ui.state.bg_color_intensity * main_fill).clamp(0.0, 0.34);
            d2d.fill_radial_glow(w * 0.28, h * 0.26, w * 0.62, h * 0.58, rgba(cr, cg, cb, glow_a));
            d2d.fill_radial_glow(w * 0.78, h * 0.74, w * 0.55, h * 0.55, rgba(cr, cg, cb, glow_a * 0.75));
        }
    }
    if let Some(bg_bmp) = &ui.custom_bg_bmp {
        if main_fill > 0.005 {
            d2d.draw_bitmap_cover(bg_bmp, RectF::new(0.0, 0.0, w, h), main_fill);
            let dim = ui.state.bg_image_dim.clamp(0.0, 1.0);
            if dim > 0.005 {
                d2d.fill_rect(RectF::new(0.0, 0.0, w, h), rgba(eff_r, eff_g, eff_b, (dim * 0.92).min(0.95)));
            }
        }
    }
    let has_bg_photo = ui.custom_bg_bmp.is_some() && main_fill > 0.02;
    let header_bg = if has_bg_photo {
        rgba(eff_r, eff_g, eff_b, 0.72)
    } else if has_custom_bg_col {
        lerp_color(COLOR_BG_HEADER, eff_bg_col, 0.52)
    } else {
        COLOR_BG_HEADER
    };
    let (base_p_top, base_p_bot) = if has_bg_photo {
        (rgba(18, 18, 24, 0.76), rgba(10, 10, 14, 0.84))
    } else if has_custom_bg_col {
        (lerp_color(COLOR_CARD_TOP, eff_bg_col, 0.24), lerp_color(COLOR_CARD_BOT, eff_bg_col, 0.24))
    } else {
        (COLOR_CARD_TOP, COLOR_CARD_BOT)
    };
    let (panel_top, panel_bot) = ui.tint_card_grad(base_p_top, base_p_bot);

    // 1. Topbar
    let top_rect = RectF::new(0.0, 0.0, w, TOPBAR_H);
    d2d.fill_rect(top_rect, header_bg);
    d2d.draw_line((0.0, TOPBAR_H), (w, TOPBAR_H), COLOR_BORDER, 1.0);

    let badge_rect = RectF::new(16.0, 12.0, 50.0, 46.0);
    if let Some(av_bmp) = &ui.custom_avatar_bmp {
        d2d.draw_bitmap_rounded(av_bmp, badge_rect, 9.0, 1.0);
        d2d.draw_round_rect(badge_rect, 9.0, COLOR_BORDER_LIGHT, 1.0);
    } else {
        d2d.draw_card(badge_rect, 9.0, rgb(24, 24, 30), rgb(12, 12, 15), COLOR_BORDER_LIGHT, COLOR_HIGHLIGHT);
        let bars_h = [8.0f32, 14.0, 20.0, 13.0, 7.0];
        for (bi, bh) in bars_h.iter().enumerate() {
            let bx = 22.0 + bi as f32 * 4.5;
            let by = 29.0 - bh / 2.0;
            d2d.fill_round_rect(RectF::new(bx, by, bx + 2.6, by + bh), 1.3, COLOR_TEXT);
        }
    }

    let is_en = ui.state.language.is_en();
    let app_title = ui.display_app_name().to_string();
    d2d.draw_text(&app_title, RectF::new(62.0, 10.0, 230.0, 31.0), FontKind::Heading, COLOR_TEXT, HAlign::Left);
    let lib_summary = format!(
        "{} {} • {}",
        ui.tracks.len(),
        if is_en { "tracks" } else { "треков" },
        metadata::format_mb(ui.total_bytes)
    );
    d2d.draw_text(&lib_summary, RectF::new(62.0, 30.0, 240.0, 48.0), FontKind::Small, COLOR_MUTED, HAlign::Left);

    let btn_rescan = RectF::new(w - 50.0, 14.0, w - 16.0, 44.0);
    let btn_folder = RectF::new(w - 134.0, 14.0, w - 58.0, 44.0);
    let ram_rect = RectF::new(w - 230.0, 16.0, w - 142.0, 42.0);
    let search_w = (w - 660.0).clamp(140.0, 270.0);
    let search_rect = RectF::new(ram_rect.left - 12.0 - search_w, 14.0, ram_rect.left - 12.0, 44.0);
    let btn_online = RectF::new(search_rect.left - 144.0, 14.0, search_rect.left - 10.0, 44.0);

    let on_hov = ui.hover_weight(9, btn_online.contains(mx, my));
    let on_style = if ui.right_tab == RightTab::Online {
        ButtonStyle::Accent
    } else {
        ButtonStyle::SoftActive
    };
    d2d.draw_button(
        btn_online,
        9.0,
        on_hov,
        on_style,
        "",
        FontKind::Small,
    );
    let on_fg = if ui.right_tab == RightTab::Online { rgb(9, 9, 12) } else { COLOR_TEXT };
    d2d.draw_icon_download(btn_online.left + 18.0, (btn_online.top + btn_online.bottom) * 0.5, 6.2, on_fg);
    d2d.draw_text(
        if is_en { "Find track" } else { "Найти трек" },
        RectF::new(btn_online.left + 26.0, btn_online.top, btn_online.right - 8.0, btn_online.bottom),
        FontKind::Small,
        on_fg,
        HAlign::Center,
    );
    ui.hit_zones.push((9, btn_online, HitAction::OpenOnlineSearch));

    let s_hov = ui.hover_weight(10, search_rect.contains(mx, my));
    let s_border = if ui.search_focused {
        COLOR_TEXT
    } else {
        lerp_color(COLOR_BORDER, COLOR_BORDER_LIGHT, s_hov)
    };
    d2d.fill_round_grad(search_rect, 9.0, rgb(20, 20, 25), rgb(14, 14, 18));
    d2d.draw_round_rect(search_rect, 9.0, s_border, 1.0);
    draw_search_icon(&d2d, search_rect.left + 15.0, search_rect.top + 14.0, COLOR_MUTED);
    let search_text_rect = RectF::new(search_rect.left + 30.0, search_rect.top, search_rect.right - 26.0, search_rect.bottom);
    ui.search_text_rect = search_text_rect;
    let search_ph = if ui.search_focused {
        if is_en { "Type title or artist…" } else { "Введите название или артиста…" }
    } else if is_en {
        "Search (Ctrl+F)…"
    } else {
        "Поиск (Ctrl+F)…"
    };
    draw_editable_text(
        &d2d,
        &ui.search_query,
        search_ph,
        search_text_rect,
        FontKind::Regular,
        ui.search_focused,
        &mut ui.search_cur,
        ui.caret_blink_t,
        COLOR_TEXT,
        COLOR_FAINT,
    );
    ui.hit_zones.push((10, search_rect, HitAction::SearchBox));
    if !ui.search_query.is_empty() {
        let clr_rect = RectF::new(search_rect.right - 24.0, search_rect.top + 4.0, search_rect.right - 4.0, search_rect.bottom - 4.0);
        d2d.draw_icon_close((clr_rect.left + clr_rect.right) * 0.5, (clr_rect.top + clr_rect.bottom) * 0.5, 5.5, COLOR_MUTED);
        ui.hit_zones.push((11, clr_rect, HitAction::ClearSearch));
    }

    d2d.fill_round_rect(ram_rect, 7.0, rgba(255, 255, 255, 0.06));
    d2d.draw_round_rect(ram_rect, 7.0, COLOR_BORDER, 1.0);
    let ram_label = format!("RAM {:.1} MB", ui.ram_mb);
    d2d.draw_text(&ram_label, ram_rect, FontKind::Mono, COLOR_SECONDARY, HAlign::Center);

    let f_hov = ui.hover_weight(12, btn_folder.contains(mx, my));
    d2d.draw_button(btn_folder, 8.0, f_hov, ButtonStyle::Default, if is_en { "Folder" } else { "Папка" }, FontKind::Small);
    ui.hit_zones.push((12, btn_folder, HitAction::PickFolder));

    let r_hov = ui.hover_weight(13, btn_rescan.contains(mx, my));
    d2d.draw_button(btn_rescan, 8.0, r_hov, ButtonStyle::Default, "", FontKind::Bold);
    d2d.draw_icon_refresh((btn_rescan.left + btn_rescan.right) * 0.5, (btn_rescan.top + btn_rescan.bottom) * 0.5, 6.8, COLOR_TEXT);
    ui.hit_zones.push((13, btn_rescan, HitAction::Rescan));

    // 2. Левая панель Now Playing
    let pad = 16.0;
    let np_rect = RectF::new(pad, TOPBAR_H + pad, pad + LEFT_PANEL_W, h - pad);
    d2d.draw_card(np_rect, 14.0, panel_top, panel_bot, COLOR_BORDER, COLOR_HIGHLIGHT);

    let np_inner_l = np_rect.left + 20.0;
    let np_inner_r = np_rect.right - 20.0;
    let cov_size = (np_rect.height() - 300.0).clamp(150.0, 232.0);
    let cov_l = np_rect.left + (np_rect.width() - cov_size) / 2.0;
    let cov_t = np_rect.top + 20.0;
    let cov_rect = RectF::new(cov_l, cov_t, cov_l + cov_size, cov_t + cov_size);

    let main_playing = ui.audio.shared.is_playing.load(Ordering::Relaxed);
    let main_pulse_lvl = ui.state.pill_dot_pulse_level.clamp(0.0, 1.0);
    if main_pulse_lvl > 0.01 {
        if let Some(aura) = &ui.aura_rect_bmp {
            let sharp = if ui.state.pulse_sharp_enabled {
                ui.state.pulse_sharpness.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let bass_avg = if main_playing {
                ((ui.spectrum_smooth[0] + ui.spectrum_smooth[1] + ui.spectrum_smooth[2] + ui.spectrum_smooth[3]) * 0.25).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let bass_peak = if main_playing {
                ui.spectrum_smooth[0]
                    .max(ui.spectrum_smooth[1] * 0.95)
                    .max(ui.spectrum_smooth[2] * 0.70)
                    .clamp(0.0, 1.0)
            } else {
                0.0
            };
            let bass_mix = bass_avg + (bass_peak - bass_avg) * sharp;
            let bass = bass_mix.powf(1.0 + 0.85 * sharp);
            let drive = if main_playing {
                let base_idle = 0.85 * (1.0 - 0.80 * sharp);
                let hit_gain = 1.45 + 1.40 * sharp;
                (base_idle + bass * hit_gain).clamp(0.0, 2.8)
            } else {
                0.45 * (1.0 - 0.55 * sharp)
            };
            let cx = (cov_rect.left + cov_rect.right) * 0.5;
            let cy = (cov_rect.top + cov_rect.bottom) * 0.5;
            let half = cov_size * 0.5;
            let reach = (14.0 + cov_size * 0.20) * main_pulse_lvl * drive;
            let clip_r = RectF::new(np_rect.left + 1.0, np_rect.top + 1.0, np_rect.right - 1.0, np_rect.bottom - 1.0);
            d2d.push_clip(clip_r);
            let h1 = half * 1.65 + reach * 0.75;
            let a1 = ((0.68 - 0.32 * sharp + 0.32 * sharp * bass + 0.28 * main_pulse_lvl) * 1.0).clamp(0.0, 1.0);
            d2d.draw_bitmap_fast(
                aura,
                RectF::new(cx - h1, cy - h1, cx + h1, cy + h1),
                a1,
            );
            let h2 = half * 1.92 + reach * 1.30;
            let a2 = ((0.30 * (1.0 - 0.65 * sharp) + (0.48 + 0.44 * sharp) * bass) * main_pulse_lvl).clamp(0.0, 1.0);
            d2d.draw_bitmap_fast(
                aura,
                RectF::new(cx - h2, cy - h2, cx + h2, cy + h2),
                a2,
            );
            d2d.pop_clip();
        }
    }

    d2d.fill_round_grad(cov_rect, 12.0, rgb(28, 28, 35), rgb(14, 14, 18));
    if let Some(prev) = &ui.prev_cover_bmp {
        if ui.cover_fade < 0.995 {
            d2d.draw_bitmap_rounded(prev, cov_rect, 12.0, 1.0 - ui.cover_fade);
        }
    }
    if let Some(bmp) = &ui.cover_bmp {
        d2d.draw_bitmap_rounded(bmp, cov_rect, 12.0, ui.cover_fade);
    } else if ui.prev_cover_bmp.is_none() || ui.cover_fade > 0.5 {
        let cx = (cov_rect.left + cov_rect.right) / 2.0;
        let cy = (cov_rect.top + cov_rect.bottom) / 2.0;
        let al = if ui.prev_cover_bmp.is_some() { ui.cover_fade } else { 1.0 };
        d2d.draw_circle(cx, cy, cov_size * 0.34, rgba(255, 255, 255, 0.14 * al), 1.5);
        d2d.draw_circle(cx, cy, cov_size * 0.22, rgba(255, 255, 255, 0.08 * al), 1.0);
        d2d.fill_circle(cx, cy, cov_size * 0.06, rgba(250, 250, 250, 0.75 * al));
    }
    d2d.draw_round_rect(cov_rect, 12.0, rgba(255, 255, 255, 0.14), 1.0);

    // Плавный выезд названия и исполнителя + кнопка лайка
    let is_en = ui.state.language.is_en();
    let (cur_title, cur_artist, is_cur_liked) = ui
        .current_idx
        .and_then(|i| ui.tracks.get(i))
        .map(|t| {
            (
                t.title.as_str(),
                display_artist(t.artist.as_str(), is_en),
                ui.state.liked_tracks.contains(&t.file_name),
            )
        })
        .unwrap_or(if is_en {
            ("No track selected", "Add MP3 files to your folder", false)
        } else {
            ("Нет выбранного трека", "Добавьте MP3 в папку", false)
        });

    let t_ease = 1.0 - (1.0 - ui.track_text_anim).powi(3);
    let t_dy = (1.0 - t_ease) * 10.0;
    let like_r = RectF::new(np_inner_r - 28.0, cov_rect.bottom + 15.0 + t_dy, np_inner_r, cov_rect.bottom + 43.0 + t_dy);
    let title_rect = RectF::new(np_inner_l + 28.0, cov_rect.bottom + 14.0 + t_dy, np_inner_r - 30.0, cov_rect.bottom + 40.0 + t_dy);
    let artist_rect = RectF::new(np_inner_l, cov_rect.bottom + 38.0 + t_dy, np_inner_r, cov_rect.bottom + 58.0 + t_dy);
    d2d.draw_text(cur_title, title_rect, FontKind::Title, with_alpha_helper(COLOR_TEXT, t_ease), HAlign::Center);
    d2d.draw_text(cur_artist, artist_rect, FontKind::Regular, with_alpha_helper(COLOR_MUTED, t_ease), HAlign::Center);

    if ui.current_idx.is_some() {
        let h_like = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 28, like_r.contains(mx, my));
        let heart_col = if is_cur_liked {
            lerp_color(rgb(255, 77, 109), rgb(255, 118, 145), h_like)
        } else {
            lerp_color(COLOR_FAINT, COLOR_TEXT, h_like)
        };
        if is_cur_liked || h_like > 0.1 {
            d2d.fill_round_rect(like_r, 8.0, rgba(255, 255, 255, 0.05 + 0.06 * h_like));
        }
        d2d.draw_text(if is_cur_liked { "♥" } else { "♡" }, like_r, FontKind::Bold, heart_col, HAlign::Center);
        ui.hit_zones.push((28, like_r, HitAction::ToggleLikeCurrent));
    }

    // 24-полосный живой эквалайзер
    let eq_top = cov_rect.bottom + 66.0;
    let eq_bot = np_rect.bottom - 168.0;
    if eq_bot - eq_top >= 28.0 {
        let eq_rect = RectF::new(np_inner_l, eq_top, np_inner_r, eq_bot);
        paint_eq_bars_shared(
            &d2d,
            eq_rect,
            &ui.spectrum_smooth,
            &ui.spectrum_peaks,
            ui.eq_bass_energy,
            ui.state.eq_color_mode,
            ui.state.eq_bass_intensity,
            &ui.cover_eq_colors,
            &ui.state.eq_custom_colors,
            ui.eq_auto_hue,
            1.0,
        );
    }

    // Плавный скраббер времени
    let dur = ui.audio.shared.duration_secs();
    let pos = if ui.hold_seek_fast {
        ui.hold_seek_pos
    } else if ui.dragging_seek {
        ui.drag_seek_frac * dur
    } else if ui.preview_dragging_slider == Some(PreviewSlider::Seek) {
        ui.preview_drag_seek_frac * dur
    } else {
        ui.audio.shared.position_secs()
    };
    let frac = if ui.hold_seek_fast && dur > 0.1 {
        (ui.hold_seek_pos / dur).clamp(0.0, 1.0)
    } else if ui.dragging_seek {
        ui.drag_seek_frac
    } else if ui.preview_dragging_slider == Some(PreviewSlider::Seek) {
        ui.preview_drag_seek_frac
    } else {
        ui.display_seek_frac.clamp(0.0, 1.0)
    };

    let seek_y = np_rect.bottom - 142.0;
    let bar_half = 2.5 + ui.seek_hover_anim * 1.2;
    ui.seek_rect = RectF::new(np_inner_l, seek_y + 3.0 - bar_half, np_inner_r, seek_y + 3.0 + bar_half);
    d2d.fill_round_rect(ui.seek_rect, bar_half, rgba(255, 255, 255, 0.12));
    if frac > 0.002 {
        let fill_w = ui.seek_rect.width() * frac;
        let fill_r = RectF::new(ui.seek_rect.left, ui.seek_rect.top, ui.seek_rect.left + fill_w, ui.seek_rect.bottom);
        d2d.fill_round_rect(fill_r, bar_half, COLOR_TEXT);
        let knob_x = ui.seek_rect.left + fill_w;
        let knob_r = 4.8 + ui.seek_hover_anim * 2.2;
        if ui.seek_hover_anim > 0.05 {
            d2d.fill_circle(knob_x, seek_y + 3.0, knob_r + 3.5, rgba(255, 255, 255, 0.16 * ui.seek_hover_anim));
        }
        d2d.fill_circle(knob_x, seek_y + 3.0, knob_r, COLOR_TEXT);
    }

    let time_y = seek_y + 10.0;
    d2d.draw_text(&metadata::format_time(pos), RectF::new(np_inner_l, time_y, np_inner_l + 64.0, time_y + 18.0), FontKind::Mono, COLOR_MUTED, HAlign::Left);
    d2d.draw_text(&metadata::format_time(dur), RectF::new(np_inner_r - 64.0, time_y, np_inner_r, time_y + 18.0), FontKind::Mono, COLOR_MUTED, HAlign::Right);

    // Транспорт
    let ctrl_y = np_rect.bottom - 94.0;
    let cx = (np_inner_l + np_inner_r) / 2.0;
    let playing = ui.audio.shared.is_playing.load(Ordering::Relaxed);
    let seek_step = ui.state.seek_step_secs.round().clamp(1.0, 60.0) as u32;
    let lbl_seek_back = format!("-{seek_step}");
    let lbl_seek_fwd = format!("+{seek_step}");

    let b_play = RectF::new(cx - 22.0, ctrl_y - 22.0, cx + 22.0, ctrl_y + 22.0);
    let b_prev = RectF::new(cx - 60.0, ctrl_y - 16.0, cx - 28.0, ctrl_y + 16.0);
    let b_next = RectF::new(cx + 28.0, ctrl_y - 16.0, cx + 60.0, ctrl_y + 16.0);
    let b_seek_back = RectF::new(cx - 98.0, ctrl_y - 16.0, cx - 66.0, ctrl_y + 16.0);
    let b_seek_fwd = RectF::new(cx + 66.0, ctrl_y - 16.0, cx + 98.0, ctrl_y + 16.0);
    let b_shuf = RectF::new(np_inner_l, ctrl_y - 15.0, np_inner_l + 38.0, ctrl_y + 15.0);
    let b_rep = RectF::new(np_inner_r - 38.0, ctrl_y - 15.0, np_inner_r, ctrl_y + 15.0);

    let h_shuf = ui.hover_weight(20, b_shuf.contains(mx, my));
    d2d.draw_button(b_shuf, 9.0, h_shuf, if ui.state.shuffle { ButtonStyle::SoftActive } else { ButtonStyle::Default }, "", FontKind::Badge);
    d2d.draw_icon_shuffle((b_shuf.left + b_shuf.right) * 0.5, ctrl_y, 7.2, if ui.state.shuffle { COLOR_TEXT } else { COLOR_MUTED });
    ui.hit_zones.push((20, b_shuf, HitAction::ToggleShuffle));

    let h_sb = ui.hover_weight(26, b_seek_back.contains(mx, my));
    d2d.draw_button(b_seek_back, 10.0, h_sb, if ui.hold_seek_dir == -1 { ButtonStyle::SoftActive } else { ButtonStyle::Default }, &lbl_seek_back, FontKind::Badge);
    ui.hit_zones.push((26, b_seek_back, HitAction::SeekBackHold));

    let h_prev = ui.hover_weight(21, b_prev.contains(mx, my));
    d2d.draw_button(b_prev, 16.0, h_prev, ButtonStyle::Default, "", FontKind::Regular);
    d2d.draw_icon_prev((b_prev.left + b_prev.right) * 0.5, ctrl_y, 7.6, COLOR_TEXT);
    ui.hit_zones.push((21, b_prev, HitAction::Prev));

    let h_play = ui.hover_weight(22, b_play.contains(mx, my));
    d2d.draw_button(b_play, 22.0, h_play, ButtonStyle::Accent, "", FontKind::Regular);
    if playing {
        d2d.draw_icon_pause(cx, ctrl_y, 9.2, rgb(9, 9, 12));
    } else {
        d2d.draw_icon_play(cx, ctrl_y, 9.8, rgb(9, 9, 12));
    }
    ui.hit_zones.push((22, b_play, HitAction::PlayPause));

    let h_next = ui.hover_weight(23, b_next.contains(mx, my));
    d2d.draw_button(b_next, 16.0, h_next, ButtonStyle::Default, "", FontKind::Regular);
    d2d.draw_icon_next((b_next.left + b_next.right) * 0.5, ctrl_y, 7.6, COLOR_TEXT);
    ui.hit_zones.push((23, b_next, HitAction::Next));

    let h_sf = ui.hover_weight(27, b_seek_fwd.contains(mx, my));
    d2d.draw_button(b_seek_fwd, 10.0, h_sf, if ui.hold_seek_dir == 1 { ButtonStyle::SoftActive } else { ButtonStyle::Default }, &lbl_seek_fwd, FontKind::Badge);
    ui.hit_zones.push((27, b_seek_fwd, HitAction::SeekFwdHold));

    let h_rep = ui.hover_weight(24, b_rep.contains(mx, my));
    d2d.draw_button(b_rep, 9.0, h_rep, if ui.state.repeat == RepeatMode::Off { ButtonStyle::Default } else { ButtonStyle::SoftActive }, "", FontKind::Badge);
    d2d.draw_icon_repeat(
        (b_rep.left + b_rep.right) * 0.5,
        ctrl_y,
        7.2,
        ui.state.repeat == RepeatMode::One,
        if ui.state.repeat == RepeatMode::Off { COLOR_MUTED } else { COLOR_TEXT },
    );
    ui.hit_zones.push((24, b_rep, HitAction::CycleRepeat));

    // Плавная громкость
    let vol_y = np_rect.bottom - 34.0;
    let mute_rect = RectF::new(np_inner_l, vol_y - 12.0, np_inner_l + 32.0, vol_y + 12.0);
    let h_mute = ui.hover_weight(25, mute_rect.contains(mx, my));
    let vol_pct = format!("{}%", (ui.display_vol * 100.0).round() as u32);
    d2d.draw_button(mute_rect, 7.0, h_mute, ButtonStyle::Default, "", FontKind::Badge);
    d2d.draw_icon_volume((mute_rect.left + mute_rect.right) * 0.5, vol_y, 6.8, ui.state.volume, if ui.state.volume < 0.01 { COLOR_MUTED } else { COLOR_TEXT });
    ui.hit_zones.push((25, mute_rect, HitAction::ToggleMute));

    let v_half = 2.5 + ui.vol_hover_anim * 1.1;
    ui.vol_rect = RectF::new(mute_rect.right + 10.0, vol_y - v_half, np_inner_r - 42.0, vol_y + v_half);
    d2d.fill_round_rect(ui.vol_rect, v_half, rgba(255, 255, 255, 0.12));
    let vf = ui.display_vol.clamp(0.0, 1.0);
    let knob_x = ui.vol_rect.left + ui.vol_rect.width() * vf;
    if vf > 0.003 {
        let vr = RectF::new(ui.vol_rect.left, ui.vol_rect.top, knob_x, ui.vol_rect.bottom);
        d2d.fill_round_rect(vr, v_half, lerp_color(COLOR_SECONDARY, COLOR_TEXT, ui.vol_hover_anim));
    }
    let knob_r = 4.6 + ui.vol_hover_anim * 1.8;
    if ui.vol_hover_anim > 0.05 {
        d2d.fill_circle(knob_x, vol_y, knob_r + 3.5, rgba(255, 255, 255, 0.16 * ui.vol_hover_anim));
    }
    d2d.fill_circle(knob_x, vol_y, knob_r, if vf > 0.005 { COLOR_TEXT } else { COLOR_MUTED });
    d2d.draw_text(&vol_pct, RectF::new(np_inner_r - 38.0, vol_y - 10.0, np_inner_r, vol_y + 10.0), FontKind::Mono, COLOR_MUTED, HAlign::Right);

    // 3. Правая панель: МЕДИАТЕКА | ГРУППЫ | ПОТОК | ТИТРЫ | НАСТРОЙКИ + кнопка "+ Группа"
    let list_outer = RectF::new(np_rect.right + pad, TOPBAR_H + pad, w - pad, h - pad);
    d2d.draw_card(list_outer, 14.0, panel_top, panel_bot, COLOR_BORDER, COLOR_HIGHLIGHT);

    let right_btn_reserve = if ui.right_tab == RightTab::Settings {
        152.0
    } else {
        112.0
    };
    let seg_w = (list_outer.width() - right_btn_reserve).clamp(320.0, 480.0);
    let seg_box = RectF::new(list_outer.left + 12.0, list_outer.top + 10.0, list_outer.left + 12.0 + seg_w, list_outer.top + 38.0);
    d2d.fill_round_rect(seg_box, 8.0, rgba(255, 255, 255, 0.04));
    d2d.draw_round_rect(seg_box, 8.0, rgba(255, 255, 255, 0.08), 1.0);

    let tab_w = (seg_box.width() - 4.0) / 5.0;
    if ui.right_tab != RightTab::Online {
        let glider_x = seg_box.left + 2.0 + ui.tab_anim.clamp(0.0, 4.0) * tab_w;
        let glider_rect = RectF::new(glider_x, seg_box.top + 2.0, glider_x + tab_w, seg_box.bottom - 2.0);
        d2d.fill_round_rect(glider_rect, 6.0, COLOR_TEXT);
    }

    let tab_rects = [
        RectF::new(seg_box.left + 2.0, seg_box.top + 2.0, seg_box.left + 2.0 + tab_w, seg_box.bottom - 2.0),
        RectF::new(seg_box.left + 2.0 + tab_w, seg_box.top + 2.0, seg_box.left + 2.0 + tab_w * 2.0, seg_box.bottom - 2.0),
        RectF::new(seg_box.left + 2.0 + tab_w * 2.0, seg_box.top + 2.0, seg_box.left + 2.0 + tab_w * 3.0, seg_box.bottom - 2.0),
        RectF::new(seg_box.left + 2.0 + tab_w * 3.0, seg_box.top + 2.0, seg_box.left + 2.0 + tab_w * 4.0, seg_box.bottom - 2.0),
        RectF::new(seg_box.left + 2.0 + tab_w * 4.0, seg_box.top + 2.0, seg_box.right - 2.0, seg_box.bottom - 2.0),
    ];
    let tab_labels = if is_en {
        ["LIBRARY", "GROUPS", "FLOW", "LYRICS", "SETTINGS"]
    } else {
        ["МЕДИАТЕКА", "ГРУППЫ", "ПОТОК", "ТИТРЫ", "НАСТРОЙКИ"]
    };
    for (ti, label) in tab_labels.iter().enumerate() {
        let act_w = if ui.right_tab == RightTab::Online {
            0.0
        } else {
            (1.0 - (ui.tab_anim - ti as f32).abs()).clamp(0.0, 1.0)
        };
        let col = lerp_color(COLOR_MUTED, rgb(9, 9, 11), act_w);
        d2d.draw_text(label, tab_rects[ti], FontKind::Badge, col, HAlign::Center);
        if ti == 4 && ui.update_available.is_some() {
            d2d.fill_circle(tab_rects[ti].right - 8.0, tab_rects[ti].top + 6.0, 3.2, rgb(95, 220, 145));
        }
    }

    let btn_new_group = RectF::new(list_outer.right - 98.0, list_outer.top + 10.0, list_outer.right - 12.0, list_outer.top + 38.0);
    let btn_feedback_top = RectF::new(list_outer.right - 134.0, list_outer.top + 10.0, list_outer.right - 12.0, list_outer.top + 38.0);
    let show_new_grp_btn = matches!(ui.right_tab, RightTab::Library | RightTab::Groups);
    let show_feedback_top_btn = ui.right_tab == RightTab::Settings;
    if show_new_grp_btn {
        let hg = ui.hover_weight(35, btn_new_group.contains(mx, my));
        d2d.draw_button(btn_new_group, 8.0, hg, ButtonStyle::SoftActive, if is_en { "+ Group" } else { "+ Группа" }, FontKind::Badge);
    } else if show_feedback_top_btn {
        let hf = ui.hover_weight(849, btn_feedback_top.contains(mx, my));
        d2d.draw_button(
            btn_feedback_top,
            8.0,
            hf,
            ButtonStyle::SoftActive,
            if is_en { "Feedback / Bug" } else { "Обратная связь" },
            FontKind::Badge,
        );
    } else {
        let right_hdr_info = RectF::new(seg_box.right + 8.0, list_outer.top + 10.0, list_outer.right - 14.0, list_outer.top + 38.0);
        let info_txt = if ui.right_tab == RightTab::Online {
            if is_en { "Download music".to_string() } else { "Скачать музыку".to_string() }
        } else if ui.right_tab == RightTab::Lyrics {
            match (&ui.lyrics_data, ui.lyrics_loading) {
                (_, true) => if is_en { "Searching…".to_string() } else { "Ищем титры…".to_string() },
                (Some(d), false) if d.instrumental || d.lines.is_empty() => if is_en { "Instrumental".to_string() } else { "Без слов".to_string() },
                (Some(d), false) if d.synced => format!("LRC • {}", d.lines.len()),
                (Some(d), false) => if is_en { format!("{} lines", d.lines.len()) } else { format!("{} строк", d.lines.len()) },
                (None, false) => if is_en { "No lyrics".to_string() } else { "Без слов".to_string() },
            }
        } else if ui.flow_active {
            if is_en { "Flow active".to_string() } else { "Поток играет".to_string() }
        } else if is_en {
            format!("Pool: {}", ui.flow_pool_indices().len())
        } else {
            format!("Пул: {}", ui.flow_pool_indices().len())
        };
        d2d.draw_text(&info_txt, right_hdr_info, FontKind::Mono, COLOR_FAINT, HAlign::Right);
    }

    d2d.draw_line((list_outer.left + 14.0, list_outer.top + 46.0), (list_outer.right - 14.0, list_outer.top + 46.0), COLOR_BORDER, 1.0);

    ui.list_rect = RectF::new(
        list_outer.left + 12.0,
        list_outer.top + 54.0,
        list_outer.right - 22.0,
        list_outer.bottom - 12.0,
    );

    if ui.right_tab != RightTab::Online {
        ui.online_seek_bars.clear();
        ui.online_vol_bars.clear();
    }
    if ui.right_tab != RightTab::Settings {
        let zero_r = RectF::new(0.0, 0.0, 0.0, 0.0);
        ui.dot_size_slider_rect = zero_r;
        ui.seek_step_slider_rect = zero_r;
        ui.crossfade_slider_rect = zero_r;
        ui.translucency_slider_rect = zero_r;
        ui.dot_pulse_slider_rect = zero_r;
        ui.pulse_sharp_slider_rect = zero_r;
        ui.title_intro_slider_rect = zero_r;
        ui.light_fill_slider_rect = zero_r;
        ui.compact_w_slider_rect = zero_r;
        ui.compact_h_slider_rect = zero_r;
        ui.bg_dim_slider_rect = zero_r;
        ui.bg_intensity_slider_rect = zero_r;
        ui.bg_blur_slider_rect = zero_r;
        ui.bg_fill_main_slider_rect = zero_r;
        ui.bg_fill_pill_c_slider_rect = zero_r;
        ui.bg_fill_pill_e_slider_rect = zero_r;
        ui.bg_fill_vpill_c_slider_rect = zero_r;
        ui.bg_fill_vpill_e_slider_rect = zero_r;
        ui.eq_intensity_slider_rect = zero_r;
        ui.eq_preview_rect = zero_r;
        ui.preview_body_rect = zero_r;
        ui.preview_hit_zones.clear();
    }

    let view_h = ui.list_rect.height().max(1.0);
    ui.scroll_viewport_rect = ui.list_rect;
    d2d.push_clip(ui.list_rect);

    let tab_ease = (1.0 - (1.0 - ui.tab_fade.clamp(0.0, 1.0)).powi(4)).max(0.06);
    match ui.right_tab {
        RightTab::Library => {
            let alpha = ((1.0 - (ui.tab_anim - 0.0).abs()).clamp(0.0, 1.0).max(0.15) * tab_ease).clamp(0.06, 1.0);
            paint_library_panel(&d2d, ui, mx, my, view_h, alpha, playing);
        }
        RightTab::Groups => {
            let alpha = ((1.0 - (ui.tab_anim - 1.0).abs()).clamp(0.0, 1.0).max(0.15) * tab_ease).clamp(0.06, 1.0);
            paint_groups_panel(&d2d, ui, mx, my, view_h, alpha, playing);
        }
        RightTab::Flow => {
            let alpha = ((1.0 - (ui.tab_anim - 2.0).abs()).clamp(0.0, 1.0).max(0.15) * tab_ease).clamp(0.06, 1.0);
            paint_flow_panel(&d2d, ui, mx, my, view_h, alpha, playing);
        }
        RightTab::Lyrics => {
            let alpha = ((1.0 - (ui.tab_anim - 3.0).abs()).clamp(0.0, 1.0).max(0.15) * tab_ease).clamp(0.06, 1.0);
            paint_lyrics_panel(&d2d, ui, mx, my, alpha);
        }
        RightTab::Settings => {
            let alpha = ((1.0 - (ui.tab_anim - 4.0).abs()).clamp(0.0, 1.0).max(0.15) * tab_ease).clamp(0.06, 1.0);
            paint_settings_panel(&d2d, ui, mx, my, view_h, alpha);
        }
        RightTab::Online => {
            paint_online_panel(&d2d, ui, mx, my);
        }
    }

    d2d.pop_clip();

    // Кнопки шапки правой панели поверх списков
    ui.hit_zones.push((30, tab_rects[0], HitAction::TabLibrary));
    ui.hit_zones.push((31, tab_rects[1], HitAction::TabGroups));
    ui.hit_zones.push((32, tab_rects[2], HitAction::TabFlow));
    ui.hit_zones.push((33, tab_rects[3], HitAction::TabLyrics));
    ui.hit_zones.push((34, tab_rects[4], HitAction::TabSettings));
    if show_new_grp_btn {
        ui.hit_zones.push((35, btn_new_group, HitAction::OpenCreateGroup));
    } else if show_feedback_top_btn {
        ui.hit_zones.push((849, btn_feedback_top, HitAction::OpenFeedbackModal));
    }

    // Скроллбар правой панели
    if ui.right_tab != RightTab::Lyrics && ui.right_tab != RightTab::Online && ui.max_scroll > 0.0 {
        let vp = if ui.scroll_viewport_rect.height() > 10.0 {
            ui.scroll_viewport_rect
        } else {
            ui.list_rect
        };
        let vp_h = vp.height().max(1.0);
        let content_h = vp_h + ui.max_scroll;
        let sb_x = list_outer.right - 13.0;
        let track = RectF::new(sb_x, vp.top, sb_x + 5.0, vp.bottom);
        d2d.fill_round_rect(track, 2.5, rgba(255, 255, 255, 0.05));
        let min_thumb = 28.0_f32.min(vp_h);
        let thumb_h = (vp_h * (vp_h / content_h)).clamp(min_thumb, vp_h);
        let frac_sb = (ui.scroll_cur / ui.max_scroll).clamp(0.0, 1.0);
        let thumb_y = vp.top + frac_sb * (vp_h - thumb_h);
        ui.scrollbar_thumb_rect = RectF::new(sb_x, thumb_y, sb_x + 5.0, thumb_y + thumb_h);
        let sb_col = if ui.dragging_scroll || ui.scrollbar_thumb_rect.contains(mx, my) {
            rgba(255, 255, 255, 0.45)
        } else {
            rgba(255, 255, 255, 0.22)
        };
        d2d.fill_round_rect(ui.scrollbar_thumb_rect, 2.5, sb_col);
    } else {
        ui.scrollbar_thumb_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    }

    if let Some(del_path) = ui.delete_confirm_path.clone() {
        paint_delete_confirm_modal(&d2d, ui, w, h, real_mx, real_my, &del_path);
    }

    if ui.feedback_open {
        paint_feedback_modal(&d2d, ui, w, h, real_mx, real_my);
    }

    if ui.onboarding.is_animating() {
        onboarding::paint_onboarding(&d2d, ui, w, h, real_mx, real_my);
    }

    ui.hover_slots.retain(|s| s.seen || s.weight > 0.01);
    let slider_hit_hover = |sr: RectF| {
        sr.width() > 10.0
            && RectF::new(sr.left - 4.0, sr.top - 10.0, sr.right + 4.0, sr.bottom + 10.0).contains(real_mx, real_my)
    };
    let over_settings_controls = !ui.onboarding.open
        && ui.delete_confirm_path.is_none()
        && !ui.feedback_open
        && ui.right_tab == RightTab::Settings
        && ui.list_rect.contains(real_mx, real_my)
        && (slider_hit_hover(ui.dot_size_slider_rect)
            || slider_hit_hover(ui.seek_step_slider_rect)
            || slider_hit_hover(ui.crossfade_slider_rect)
            || slider_hit_hover(ui.translucency_slider_rect)
            || slider_hit_hover(ui.dot_pulse_slider_rect)
            || slider_hit_hover(ui.pulse_sharp_slider_rect)
            || slider_hit_hover(ui.title_intro_slider_rect)
            || slider_hit_hover(ui.light_fill_slider_rect)
            || slider_hit_hover(ui.compact_w_slider_rect)
            || slider_hit_hover(ui.compact_h_slider_rect)
            || slider_hit_hover(ui.bg_dim_slider_rect)
            || slider_hit_hover(ui.bg_intensity_slider_rect)
            || slider_hit_hover(ui.bg_blur_slider_rect)
            || slider_hit_hover(ui.bg_fill_main_slider_rect)
            || slider_hit_hover(ui.bg_fill_pill_c_slider_rect)
            || slider_hit_hover(ui.bg_fill_pill_e_slider_rect)
            || slider_hit_hover(ui.bg_fill_vpill_c_slider_rect)
            || slider_hit_hover(ui.bg_fill_vpill_e_slider_rect)
            || slider_hit_hover(ui.eq_intensity_slider_rect)
            || (ui.settings_room == SettingsRoom::Customization
                && ui.state.eq_color_mode == EqColorMode::CustomBrush
                && ui.eq_preview_rect.width() > 20.0
                && ui.eq_preview_rect.contains(real_mx, real_my))
            || (matches!(ui.settings_room, SettingsRoom::Pill | SettingsRoom::Dot)
                && (ui.preview_hit_zones.iter().any(|(r, _)| r.contains(real_mx, real_my))
                    || (ui.preview_body_rect.width() > 4.0 && {
                        let pad = if ui.settings_room == SettingsRoom::Dot && !ui.preview_expanded { 6.0 } else { 0.0 };
                        RectF::new(
                            ui.preview_body_rect.left - pad,
                            ui.preview_body_rect.top - pad,
                            ui.preview_body_rect.right + pad,
                            ui.preview_body_rect.bottom + pad,
                        )
                        .contains(real_mx, real_my)
                    }))));
    let is_text_zone = |act: &HitAction| {
        matches!(
            act,
            HitAction::SearchBox
                | HitAction::OnlineSearchBox
                | HitAction::ImportUrlBox
                | HitAction::AppNameBox
                | HitAction::GroupNameBox
                | HitAction::LyricEditBox
                | HitAction::FeedbackFocusTitle
                | HitAction::FeedbackFocusBody
        )
    };
    let top_hit = ui
        .hit_zones
        .iter()
        .rev()
        .find(|(_, r, _)| r.contains(real_mx, real_my));
    let over_text = !ui.onboarding.open
        && ui.delete_confirm_path.is_none()
        && top_hit.map(|(_, _, act)| is_text_zone(act)).unwrap_or(false);
    OVER_TEXT_INPUT.store(over_text, Ordering::Relaxed);
    let over_any = if ui.onboarding.open {
        top_hit.is_some()
    } else if ui.delete_confirm_path.is_some() {
        matches!(
            top_hit,
            Some((id, _, HitAction::ConfirmDeleteTrack | HitAction::CancelDeleteTrack)) if *id != 990
        )
    } else if ui.feedback_open {
        matches!(
            top_hit,
            Some((id, _, act)) if *id != 9400 && !matches!(act, HitAction::FeedbackModalNoop)
        )
    } else {
        let seek_pad = RectF::new(
            ui.seek_rect.left - 4.0,
            ui.seek_rect.top - 10.0,
            ui.seek_rect.right + 4.0,
            ui.seek_rect.bottom + 10.0,
        );
        let vol_pad = RectF::new(
            ui.vol_rect.left - 4.0,
            ui.vol_rect.top - 10.0,
            ui.vol_rect.right + 4.0,
            ui.vol_rect.bottom + 10.0,
        );
        let over_online_bars = ui.right_tab == RightTab::Online
            && (ui.online_seek_bars.iter().any(|(_, r)| {
                RectF::new(r.left - 3.0, r.top - 7.0, r.right + 3.0, r.bottom + 7.0)
                    .contains(real_mx, real_my)
            }) || ui.online_vol_bars.iter().any(|(_, r)| {
                RectF::new(r.left - 4.0, r.top - 7.0, r.right + 4.0, r.bottom + 7.0)
                    .contains(real_mx, real_my)
            }));
        top_hit.is_some()
            || over_settings_controls
            || over_online_bars
            || (ui.right_tab != RightTab::Lyrics
                && ui.right_tab != RightTab::Online
                && ui.max_scroll > 0.0
                && ui.scrollbar_thumb_rect.contains(real_mx, real_my))
            || (ui.seek_rect.width() > 4.0 && seek_pad.contains(real_mx, real_my))
            || (ui.vol_rect.width() > 4.0 && vol_pad.contains(real_mx, real_my))
    };
    OVER_CLICKABLE.store(over_any, Ordering::Relaxed);

    let end_ok = d2d.end_draw();
    ui.d2d = Some(d2d);
    if !end_ok {
        ui.invalidate_d2d_bitmaps();
        InvalidateRect(ui.hwnd, ptr::null(), 0);
    }
}

pub(crate) fn hover_weight_slots(slots: &mut Vec<HoverSlot>, last_dt: f32, id: u64, hovered: bool) -> f32 {
    let alpha = 1.0 - (-16.0 * last_dt.max(0.008)).exp();
    if let Some(slot) = slots.iter_mut().find(|s| s.id == id) {
        slot.seen = true;
        let target = if hovered { 1.0 } else { 0.0 };
        slot.weight += (target - slot.weight) * alpha;
        if (slot.weight - target).abs() < 0.006 {
            slot.weight = target;
        }
        slot.weight
    } else {
        let w = if hovered { 0.3 } else { 0.0 };
        slots.push(HoverSlot {
            id,
            weight: w,
            seen: true,
        });
        w
    }
}

fn procedural_tint(seed_str: &str) -> (u8, u8, u8) {
    const PALETTE: [(u8, u8, u8); 8] = [
        (46, 54, 96),   // индиго
        (88, 38, 52),   // бордо
        (34, 74, 58),   // изумруд
        (92, 64, 34),   // янтарь
        (48, 66, 86),   // сталь
        (74, 44, 84),   // слива
        (36, 76, 82),   // бирюза
        (54, 54, 62),   // графит
    ];
    let mut h: u64 = 5381;
    for b in seed_str.bytes() {
        h = h.wrapping_mul(33).wrapping_add(b as u64);
    }
    PALETTE[(h as usize) % PALETTE.len()]
}

fn first_monogram(title: &str) -> String {
    title
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .collect::<String>()
        .to_uppercase()
}

fn draw_track_avatar(
    d2d: &D2DContext,
    thumb_cache: &HashMap<PathBuf, Option<ID2D1Bitmap>>,
    track: &TrackMeta,
    rect: RectF,
    radius: f32,
    alpha: f32,
    is_active: bool,
    playing: bool,
    spectrum: &[f32; BANDS],
) {
    if let Some(Some(bmp)) = thumb_cache.get(&track.path) {
        d2d.draw_bitmap_fast(bmp, rect, alpha);
    } else {
        let (r, g, b) = procedural_tint(&track.artist);
        d2d.fill_round_rect(rect, radius, rgba(r, g, b, 0.92 * alpha));
        d2d.draw_round_rect(rect, radius, rgba(255, 255, 255, 0.14 * alpha), 1.0);
        let mono = first_monogram(&track.title);
        let label = if mono.is_empty() { "♪" } else { mono.as_str() };
        d2d.draw_text(label, rect, FontKind::SemiBold, rgba(245, 245, 250, 0.86 * alpha), HAlign::Center);
    }

    if is_active {
        d2d.fill_round_rect(rect, radius, rgba(0, 0, 0, 0.48 * alpha));
        d2d.draw_round_rect(rect, radius, rgba(255, 255, 255, 0.42 * alpha), 1.0);
        let b0 = if playing { 5.0 + spectrum[2] * 13.0 } else { 7.0 };
        let b1 = if playing { 5.0 + spectrum[9] * 15.0 } else { 12.0 };
        let b2 = if playing { 5.0 + spectrum[16] * 13.0 } else { 9.0 };
        let cx = (rect.left + rect.right) * 0.5;
        let cy = (rect.top + rect.bottom) * 0.5;
        let c_bar = with_alpha_helper(COLOR_TEXT, alpha);
        d2d.fill_round_rect(RectF::new(cx - 6.0, cy - b0 / 2.0, cx - 3.5, cy + b0 / 2.0), 1.2, c_bar);
        d2d.fill_round_rect(RectF::new(cx - 1.2, cy - b1 / 2.0, cx + 1.3, cy + b1 / 2.0), 1.2, c_bar);
        d2d.fill_round_rect(RectF::new(cx + 3.5, cy - b2 / 2.0, cx + 6.0, cy + b2 / 2.0), 1.2, c_bar);
    }
}

fn draw_group_avatar(
    d2d: &D2DContext,
    group: &TrackGroup,
    group_avatars: &mut HashMap<u64, Option<ID2D1Bitmap>>,
    thumb_cache: &HashMap<PathBuf, Option<ID2D1Bitmap>>,
    tracks: &[TrackMeta],
    pending_thumbs: &mut Vec<PathBuf>,
    rect: RectF,
    radius: f32,
    alpha: f32,
) {
    if !group_avatars.contains_key(&group.id) {
        let bmp = group
            .avatar_path
            .as_ref()
            .and_then(|p| metadata::decode_image_file_rounded_bgra(Path::new(p), 96, 14.0))
            .and_then(|(w, h, bgra)| d2d.create_bitmap_bgra(w, h, &bgra));
        group_avatars.insert(group.id, bmp);
    }

    if let Some(Some(bmp)) = group_avatars.get(&group.id) {
        d2d.draw_bitmap_fast(bmp, rect, alpha);
        d2d.draw_round_rect(rect, radius, rgba(255, 255, 255, 0.16 * alpha), 1.0);
        return;
    }

    if let Some(first_name) = group.tracks.first() {
        if let Some(t) = tracks.iter().find(|tr| &tr.file_name == first_name) {
            if let Some(Some(bmp)) = thumb_cache.get(&t.path) {
                d2d.draw_bitmap_fast(bmp, rect, alpha);
                d2d.draw_round_rect(rect, radius, rgba(255, 255, 255, 0.16 * alpha), 1.0);
                return;
            } else if !thumb_cache.contains_key(&t.path) {
                pending_thumbs.push(t.path.clone());
            }
        }
    }

    let (r, g, b) = procedural_tint(&group.name);
    d2d.fill_round_rect(rect, radius, rgba(r, g, b, 0.94 * alpha));
    d2d.draw_round_rect(rect, radius, rgba(255, 255, 255, 0.18 * alpha), 1.0);
    let mono = first_monogram(&group.name);
    let label = if mono.is_empty() {
        if is_en_global() { "G" } else { "Г" }
    } else {
        mono.as_str()
    };
    d2d.draw_text(label, rect, FontKind::Heading, rgba(250, 250, 255, 0.92 * alpha), HAlign::Center);
}

fn paint_track_row(
    d2d: &D2DContext,
    track: &TrackMeta,
    track_idx: usize,
    row: RectF,
    mx: f32,
    my: f32,
    list_rect: RectF,
    is_active: bool,
    playing: bool,
    alpha: f32,
    hover_slots: &mut Vec<HoverSlot>,
    last_dt: f32,
    thumb_cache: &HashMap<PathBuf, Option<ID2D1Bitmap>>,
    spectrum: &[f32; BANDS],
    hit_zones: &mut Vec<(u64, RectF, HitAction)>,
    row_id_base: u64,
    plus_btn_id_base: Option<u64>,
    plus_label: &str,
    plus_action: Option<HitAction>,
    row_action: HitAction,
    checked_mark: Option<bool>,
    delete_action: Option<HitAction>,
    surface_tint: (windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F, f32),
) {
    let hovered = list_rect.contains(mx, my) && row.contains(mx, my);
    let hw = hover_weight_slots(hover_slots, last_dt, row_id_base + track_idx as u64, hovered);
    let pop_y = hw * 4.5;
    let pop_x = hw * 2.0;
    let row = RectF::new(row.left - pop_x, row.top - pop_y, row.right + pop_x, row.bottom - pop_y);
    if hw > 0.05 {
        d2d.fill_round_rect(
            RectF::new(row.left + 2.0, row.top + 4.0, row.right - 2.0, row.bottom + 7.0),
            12.0,
            rgba(0, 0, 0, 0.42 * hw * alpha),
        );
    }

    let (raw_top, raw_bot, border) = if is_active {
        (COLOR_CARD_ACTIVE_TOP, COLOR_CARD_ACTIVE_BOT, rgba(255, 255, 255, 0.34 * alpha))
    } else {
        (
            lerp_color(rgb(18, 18, 22), COLOR_CARD_HOVER_TOP, hw),
            lerp_color(rgb(14, 14, 17), COLOR_CARD_HOVER_BOT, hw),
            lerp_color(rgba(255, 255, 255, 0.05 * alpha), with_alpha_helper(COLOR_BORDER_LIGHT, alpha), hw),
        )
    };
    let (top, bot) = if surface_tint.1 > 0.005 {
        (lerp_color(raw_top, surface_tint.0, surface_tint.1), lerp_color(raw_bot, surface_tint.0, surface_tint.1))
    } else {
        (raw_top, raw_bot)
    };
    let top_a = with_alpha_helper(top, alpha);
    let bot_a = with_alpha_helper(bot, alpha);
    let hl = with_alpha_helper(if is_active { COLOR_HIGHLIGHT_HOVER } else { rgba(255, 255, 255, 0.04 * hw) }, alpha);
    if is_active && alpha >= 0.99 {
        d2d.draw_card(row, 10.0, top_a, bot_a, border, hl);
    } else {
        let fill = lerp_color(top_a, bot_a, 0.5);
        d2d.draw_card_solid(row, 10.0, fill, border, hl);
    }

    let av_rect = RectF::new(row.left + 10.0, row.top + 8.0, row.left + 50.0, row.top + 48.0);
    draw_track_avatar(d2d, thumb_cache, track, av_rect, 8.0, alpha, is_active, playing, spectrum);

    let right_reserve = if plus_action.is_some() || checked_mark.is_some() {
        if delete_action.is_some() { 174.0 } else { 142.0 }
    } else {
        108.0
    };
    let text_r = row.right - right_reserve;
    d2d.draw_text(
        &track.title,
        RectF::new(row.left + 62.0, row.top + 8.0, text_r, row.top + 30.0),
        if is_active { FontKind::Bold } else { FontKind::SemiBold },
        with_alpha_helper(COLOR_TEXT, alpha),
        HAlign::Left,
    );
    d2d.draw_text(
        display_artist(&track.artist, is_en_global()),
        RectF::new(row.left + 62.0, row.top + 28.0, text_r, row.top + 48.0),
        FontKind::Small,
        with_alpha_helper(if is_active { COLOR_SECONDARY } else { COLOR_MUTED }, alpha),
        HAlign::Left,
    );

    let meta_r = if plus_action.is_some() || checked_mark.is_some() {
        if delete_action.is_some() { row.right - 78.0 } else { row.right - 46.0 }
    } else {
        row.right - 14.0
    };
    let meta_rect = RectF::new(meta_r - 78.0, row.top + 8.0, meta_r, row.top + 30.0);
    let dur_s = if track.duration_secs > 0.5 { metadata::format_time(track.duration_secs) } else { "--:--".to_string() };
    d2d.draw_text(&dur_s, meta_rect, FontKind::Mono, with_alpha_helper(COLOR_SECONDARY, alpha), HAlign::Right);
    d2d.draw_text(&metadata::format_mb(track.file_size), RectF::new(meta_r - 78.0, row.top + 28.0, meta_r, row.top + 48.0), FontKind::Small, with_alpha_helper(COLOR_FAINT, alpha), HAlign::Right);

    if let Some(clipped) = row.intersect(list_rect) {
        hit_zones.push((row_id_base + track_idx as u64, clipped, row_action));
    }

    if let Some(checked) = checked_mark {
        let chk_r = RectF::new(row.right - 36.0, row.top + 14.0, row.right - 10.0, row.top + 42.0);
        let col = if checked { rgba(255, 255, 255, 0.22 * alpha) } else { rgba(255, 255, 255, 0.06 * alpha) };
        d2d.fill_round_rect(chk_r, 7.0, col);
        d2d.draw_round_rect(chk_r, 7.0, rgba(255, 255, 255, if checked { 0.55 } else { 0.14 } * alpha), 1.0);
        if checked {
            d2d.draw_text("✓", chk_r, FontKind::Bold, rgba(250, 250, 250, alpha), HAlign::Center);
        }
    } else if let (Some(pid_base), Some(pact)) = (plus_btn_id_base, plus_action) {
        let btn_r = RectF::new(row.right - 36.0, row.top + 14.0, row.right - 10.0, row.top + 42.0);
        let hbtn = hover_weight_slots(hover_slots, last_dt, pid_base + track_idx as u64, list_rect.contains(mx, my) && btn_r.contains(mx, my));
        d2d.fill_round_rect(btn_r, 7.0, rgba(255, 255, 255, (0.06 + 0.10 * hbtn) * alpha));
        d2d.draw_round_rect(btn_r, 7.0, rgba(255, 255, 255, (0.12 + 0.28 * hbtn) * alpha), 1.0);
        d2d.draw_text(plus_label, btn_r, FontKind::Bold, with_alpha_helper(COLOR_TEXT, alpha), HAlign::Center);
        if let Some(clipped_btn) = btn_r.intersect(list_rect) {
            hit_zones.push((pid_base + track_idx as u64, clipped_btn, pact));
        }
    }

    if let Some(del_act) = delete_action {
        let del_r = RectF::new(row.right - 68.0, row.top + 14.0, row.right - 42.0, row.top + 42.0);
        let hdel = hover_weight_slots(hover_slots, last_dt, 60000 + track_idx as u64, list_rect.contains(mx, my) && del_r.contains(mx, my));
        if hw > 0.05 || hdel > 0.05 {
            d2d.fill_round_rect(del_r, 7.0, rgba(210, 65, 75, (0.14 + 0.24 * hdel) * alpha));
            d2d.draw_round_rect(del_r, 7.0, rgba(235, 95, 105, (0.28 + 0.42 * hdel) * alpha), 1.0);
            d2d.draw_text("🗑", del_r, FontKind::Small, rgba(255, 215, 215, (0.85 + 0.15 * hdel) * alpha), HAlign::Center);
            if let Some(clipped_del) = del_r.intersect(list_rect) {
                hit_zones.push((60000 + track_idx as u64, clipped_del, del_act));
            }
        }
    }
}

fn paint_library_panel(
    d2d: &D2DContext,
    ui: &mut UiState,
    mx: f32,
    my: f32,
    view_h: f32,
    alpha: f32,
    playing: bool,
) {
    let count = ui.filtered_indices.len();
    let del_info = ui.deleting_anim.as_ref().map(|a| (a.path.clone(), a.progress.clamp(0.0, 1.0)));
    let del_pos = del_info.as_ref().and_then(|(dp, _)| {
        ui.filtered_indices
            .iter()
            .position(|&ti| ui.tracks.get(ti).map(|t| &t.path == dp).unwrap_or(false))
    });
    let del_collapse = del_info
        .as_ref()
        .map(|(_, p)| {
            let v = ((*p - 0.52) / 0.48).clamp(0.0, 1.0);
            let e = v * v * (3.0 - 2.0 * v);
            e * (ROW_H + ROW_GAP)
        })
        .unwrap_or(0.0);
    let content_h = (count as f32 * (ROW_H + ROW_GAP) - ROW_GAP - if del_pos.is_some() { del_collapse } else { 0.0 }).max(0.0);
    ui.max_scroll = (content_h - view_h).max(0.0);
    ui.scroll_target = ui.scroll_target.clamp(0.0, ui.max_scroll);
    ui.scroll_cur = ui.scroll_cur.clamp(0.0, ui.max_scroll);

    if count == 0 {
        let msg = if ui.state.language.is_en() { "No tracks found" } else { "Треки не найдены" };
        d2d.draw_text(msg, ui.list_rect, FontKind::Regular, with_alpha_helper(COLOR_MUTED, alpha), HAlign::Center);
        return;
    }

    let first_vis = ((ui.scroll_cur / (ROW_H + ROW_GAP)).floor() as isize).max(0) as usize;
    let last_vis = (((ui.scroll_cur + view_h + del_collapse) / (ROW_H + ROW_GAP)).ceil() as usize + 1).min(count);

    let pre_start = first_vis.saturating_sub(3);
    let pre_end = (last_vis + 4).min(count);
    for pos in pre_start..pre_end {
        let t_idx = ui.filtered_indices[pos];
        if let Some(t) = ui.tracks.get(t_idx) {
            let p = t.path.clone();
            ui.request_thumb(&p);
        }
    }

    let mut hovered_pos: Option<usize> = None;
    for pass in 0..2 {
        for pos in first_vis..last_vis {
            let track_idx = ui.filtered_indices[pos];
            let shift_y = if let Some(dp_idx) = del_pos {
                if pos > dp_idx { -del_collapse } else { 0.0 }
            } else {
                0.0
            };
            let y = ui.list_rect.top + pos as f32 * (ROW_H + ROW_GAP) + shift_y - ui.scroll_cur;
            let row = RectF::new(ui.list_rect.left, y, ui.list_rect.right, y + ROW_H);

            if Some(pos) == del_pos {
                if pass == 0 {
                    let p = del_info.as_ref().map(|(_, pr)| *pr).unwrap_or(1.0);
                    let u = (p / 0.64).clamp(0.0, 1.0);
                    if u < 0.995 {
                        let u_ease = u * u * (3.0 - 2.0 * u);
                        let u_cub = u * u * u;
                        let cx = (row.left + row.right) * 0.5;
                        let cy = (row.top + row.bottom) * 0.5;
                        let w_scale = (1.0 - u_ease * 0.94).max(0.02);
                        let h_squeeze = 1.0 + 0.08 * (u * std::f32::consts::PI).sin();
                        let h_scale = (h_squeeze * (1.0 - u_cub * 0.90)).max(0.04);
                        let cur_w = row.width() * w_scale;
                        let cur_h = ROW_H * h_scale;
                        let cur_rad = 10.0 + ((cur_w.min(cur_h) * 0.5) - 10.0).max(0.0) * (u * 1.4).min(1.0);
                        let drop_r = RectF::new(cx - cur_w * 0.5, cy - cur_h * 0.5, cx + cur_w * 0.5, cy + cur_h * 0.5);
                        let drop_a = (1.0 - u.powf(1.65)).clamp(0.0, 1.0) * alpha;
                        let text_a = (1.0 - u / 0.34).clamp(0.0, 1.0) * alpha;

                        if text_a > 0.02 {
                            let s_tint = ui.surface_tint_params();
                            let t = &ui.tracks[track_idx];
                            paint_track_row(
                                d2d,
                                t,
                                track_idx,
                                drop_r,
                                -1000.0,
                                -1000.0,
                                ui.list_rect,
                                false,
                                false,
                                text_a,
                                &mut ui.hover_slots,
                                ui.last_dt,
                                &ui.thumb_cache,
                                &ui.spectrum_smooth,
                                &mut Vec::new(),
                                1000,
                                None,
                                "",
                                None,
                                HitAction::PlayIndex(track_idx),
                                None,
                                None,
                                s_tint,
                            );
                        }
                        d2d.draw_card_solid(
                            drop_r,
                            cur_rad,
                            rgba(32, 22, 28, 0.88 * drop_a),
                            rgba(240, 110, 125, (0.35 + 0.45 * u) * drop_a),
                            rgba(255, 220, 225, 0.40 * drop_a),
                        );
                        // Глянцевый блик сжимающейся капли
                        let gloss_r = (cur_w.min(cur_h) * 0.24).max(1.5);
                        d2d.fill_circle(
                            cx - gloss_r * 0.28,
                            cy - gloss_r * 0.28,
                            gloss_r,
                            rgba(255, 235, 240, (0.20 + 0.55 * u) * drop_a),
                        );
                    }
                }
                continue;
            }

            let is_hov = ui.list_rect.contains(mx, my) && row.contains(mx, my);
            if pass == 0 && is_hov {
                hovered_pos = Some(pos);
                continue;
            }
            if pass == 1 && hovered_pos != Some(pos) {
                continue;
            }
            let is_active = ui.current_idx == Some(track_idx);
            let s_tint = ui.surface_tint_params();
            let t = &ui.tracks[track_idx];
            paint_track_row(
                d2d,
                t,
                track_idx,
                row,
                mx,
                my,
                ui.list_rect,
                is_active,
                playing,
                alpha,
                &mut ui.hover_slots,
                ui.last_dt,
                &ui.thumb_cache,
                &ui.spectrum_smooth,
                &mut ui.hit_zones,
                1000,
                Some(20000),
                "+",
                Some(HitAction::TrackGroupMenu(track_idx)),
                HitAction::PlayIndex(track_idx),
                None,
                Some(HitAction::DeleteTrack(track_idx)),
                s_tint,
            );
        }
    }
}

fn paint_delete_confirm_modal(
    d2d: &D2DContext,
    ui: &mut UiState,
    w: f32,
    h: f32,
    mx: f32,
    my: f32,
    path: &Path,
) {
    let Some(track) = ui.tracks.iter().find(|t| t.path == path).cloned() else {
        ui.delete_confirm_path = None;
        return;
    };
    let t = ui.delete_modal_t.clamp(0.0, 1.0);
    let e = 1.0 - (1.0 - t).powi(3);
    let scale = 0.93 + 0.07 * e;

    d2d.fill_rect(RectF::new(0.0, 0.0, w, h), rgba(5, 5, 9, 0.72 * e));

    let mw = 432.0 * scale;
    let mh = 196.0 * scale;
    let cx = w * 0.5;
    let cy = h * 0.5;
    let modal = RectF::new(cx - mw * 0.5, cy - mh * 0.5, cx + mw * 0.5, cy + mh * 0.5);

    d2d.fill_round_rect(
        RectF::new(modal.left + 4.0, modal.top + 10.0, modal.right - 4.0, modal.bottom + 14.0),
        18.0,
        rgba(0, 0, 0, 0.56 * e),
    );
    d2d.draw_card(
        modal,
        16.0,
        rgba(24, 24, 30, 0.98 * e),
        rgba(14, 14, 19, 0.99 * e),
        rgba(255, 255, 255, 0.16 * e),
        rgba(235, 82, 98, 0.55 * e),
    );

    let av_r = RectF::new(modal.left + 20.0, modal.top + 22.0, modal.left + 72.0, modal.top + 74.0);
    if let Some(Some(bmp)) = ui.thumb_cache.get(&track.path) {
        d2d.draw_bitmap_rounded(bmp, av_r, 11.0, e);
        d2d.draw_round_rect(av_r, 11.0, rgba(255, 255, 255, 0.22 * e), 1.0);
    } else {
        d2d.fill_round_rect(av_r, 11.0, rgba(215, 58, 72, 0.18 * e));
        d2d.draw_round_rect(av_r, 11.0, rgba(235, 88, 102, 0.45 * e), 1.0);
        d2d.draw_text("🗑", av_r, FontKind::Title, rgba(255, 195, 200, e), HAlign::Center);
    }

    let is_en = ui.state.language.is_en();
    let text_l = av_r.right + 16.0;
    let text_r = modal.right - 20.0;
    d2d.draw_text(
        if is_en { "Delete track from your PC?" } else { "Удалить песню с компьютера?" },
        RectF::new(text_l, modal.top + 20.0, text_r, modal.top + 44.0),
        FontKind::Heading,
        rgba(252, 252, 255, e),
        HAlign::Left,
    );
    d2d.draw_text(
        &track.title,
        RectF::new(text_l, modal.top + 46.0, text_r, modal.top + 68.0),
        FontKind::SemiBold,
        rgba(225, 225, 235, 0.92 * e),
        HAlign::Left,
    );
    d2d.draw_text(
        if is_en {
            "The audio file and linked lyrics (.lrc) will be permanently deleted."
        } else {
            "Аудиофайл и привязанные субтитры (.lrc) будут удалены безвозвратно."
        },
        RectF::new(modal.left + 20.0, modal.top + 88.0, modal.right - 20.0, modal.top + 132.0),
        FontKind::SmallWrap,
        rgba(168, 168, 182, 0.90 * e),
        HAlign::Left,
    );

    let b_del = RectF::new(modal.right - 134.0, modal.bottom - 52.0, modal.right - 20.0, modal.bottom - 18.0);
    let b_cancel = RectF::new(b_del.left - 110.0, modal.bottom - 52.0, b_del.left - 10.0, modal.bottom - 18.0);
    let hc = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 991, b_cancel.contains(mx, my));
    let hd = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 992, b_del.contains(mx, my));

    d2d.draw_button_alpha(b_cancel, 10.0, hc, ButtonStyle::Default, if is_en { "Cancel" } else { "Отмена" }, FontKind::SemiBold, e);

    let del_top = lerp_color(rgba(218, 52, 68, e), rgba(242, 68, 86, e), hd);
    let del_bot = lerp_color(rgba(168, 30, 44, e), rgba(196, 40, 56, e), hd);
    let del_border = lerp_color(rgba(255, 165, 175, 0.40 * e), rgba(255, 235, 238, 0.85 * e), hd);
    d2d.fill_round_grad(b_del, 10.0, del_top, del_bot);
    d2d.draw_round_rect(b_del, 10.0, del_border, 1.0);
    d2d.draw_text(if is_en { "Delete" } else { "Удалить" }, b_del, FontKind::SemiBold, rgba(255, 250, 252, e), HAlign::Center);

    ui.hit_zones.clear();
    ui.hit_zones.push((990, RectF::new(0.0, 0.0, w, h), HitAction::CancelDeleteTrack));
    ui.hit_zones.push((993, modal, HitAction::DeleteModalNoop));
    ui.hit_zones.push((991, b_cancel, HitAction::CancelDeleteTrack));
    ui.hit_zones.push((992, b_del, HitAction::ConfirmDeleteTrack));
}

fn paint_groups_panel(
    d2d: &D2DContext,
    ui: &mut UiState,
    mx: f32,
    my: f32,
    view_h: f32,
    alpha: f32,
    playing: bool,
) {
    let is_en = ui.state.language.is_en();
    let mut pending_thumbs: Vec<PathBuf> = Vec::new();
    let list_r = ui.list_rect;

    if let Some(gid) = ui.selected_group_id {
        let Some(g_pos) = ui.state.groups.iter().position(|g| g.id == gid) else {
            ui.selected_group_id = None;
            return;
        };
        let hdr_h = 72.0;
        let group_clone = ui.state.groups[g_pos].clone();
        let hdr_r = RectF::new(list_r.left, list_r.top, list_r.right, list_r.top + hdr_h);
        let hdr_mid = hdr_r.top + 36.0;
        let hdr_fill = ui.tint_surface(rgba(24, 24, 30, 0.95 * alpha));
        d2d.draw_card_solid(hdr_r, 11.0, hdr_fill, rgba(255, 255, 255, 0.12 * alpha), rgba(255, 255, 255, 0.06 * alpha));

        let av_r = RectF::new(hdr_r.left + 10.0, hdr_r.top + 9.0, hdr_r.left + 64.0, hdr_r.top + 63.0);
        draw_group_avatar(d2d, &group_clone, &mut ui.group_avatars, &ui.thumb_cache, &ui.tracks, &mut pending_thumbs, av_r, 11.0, alpha);
        ui.hit_zones.push((601, av_r, HitAction::ChangeGroupAvatar(gid)));

        d2d.draw_text(&group_clone.name, RectF::new(av_r.right + 14.0, hdr_r.top + 12.0, hdr_r.right - 260.0, hdr_r.top + 36.0), FontKind::Bold, COLOR_TEXT, HAlign::Left);
        let sub_s = if is_en {
            format!("{} tracks • click avatar to change photo", group_clone.tracks.len())
        } else {
            format!("{} треков • клик по аве меняет фото", group_clone.tracks.len())
        };
        d2d.draw_text(&sub_s, RectF::new(av_r.right + 14.0, hdr_r.top + 36.0, hdr_r.right - 260.0, hdr_r.top + 56.0), FontKind::Small, COLOR_MUTED, HAlign::Left);

        let b_play = RectF::new(hdr_r.right - 252.0, hdr_mid - 15.0, hdr_r.right - 180.0, hdr_mid + 15.0);
        let hp = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 602, b_play.contains(mx, my));
        d2d.draw_button(b_play, 15.0, hp, ButtonStyle::Accent, "", FontKind::Badge);
        d2d.draw_icon_play(b_play.left + 15.0, hdr_mid, 5.2, rgb(9, 9, 12));
        d2d.draw_text(if is_en { "Play" } else { "Играть" }, RectF::new(b_play.left + 21.0, b_play.top, b_play.right - 6.0, b_play.bottom), FontKind::Badge, rgb(9, 9, 12), HAlign::Center);
        ui.hit_zones.push((602, b_play, HitAction::PlayGroup(gid)));

        let b_pick = RectF::new(hdr_r.right - 172.0, hdr_mid - 15.0, hdr_r.right - 100.0, hdr_mid + 15.0);
        let hpk = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 603, b_pick.contains(mx, my));
        let pick_lbl = if ui.group_pick_mode {
            if is_en { "Done" } else { "Готово" }
        } else if is_en {
            "+ Tracks"
        } else {
            "+ Треки"
        };
        d2d.draw_button(b_pick, 15.0, hpk, if ui.group_pick_mode { ButtonStyle::SoftActive } else { ButtonStyle::Default }, pick_lbl, FontKind::Badge);
        ui.hit_zones.push((603, b_pick, HitAction::ToggleGroupPickMode));

        let b_photo = RectF::new(hdr_r.right - 92.0, hdr_mid - 15.0, hdr_r.right - 46.0, hdr_mid + 15.0);
        let hph = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 604, b_photo.contains(mx, my));
        d2d.draw_button(b_photo, 15.0, hph, ButtonStyle::Default, if is_en { "Photo" } else { "Фото" }, FontKind::Badge);
        ui.hit_zones.push((604, b_photo, HitAction::ChangeGroupAvatar(gid)));

        let b_back = RectF::new(hdr_r.right - 38.0, hdr_mid - 15.0, hdr_r.right - 8.0, hdr_mid + 15.0);
        let hb = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 600, b_back.contains(mx, my));
        d2d.draw_button(b_back, 15.0, hb, ButtonStyle::Default, "←", FontKind::Bold);
        ui.hit_zones.push((600, b_back, HitAction::GroupBack));

        let body_top = hdr_r.bottom + 10.0;
        let body_h = (list_r.bottom - body_top).max(1.0);
        let body_clip = RectF::new(list_r.left, body_top, list_r.right, list_r.bottom);
        ui.scroll_viewport_rect = body_clip;
        d2d.push_clip(body_clip);

        if ui.group_pick_mode {
            let count = ui.tracks.len();
            let content_h = (count as f32 * (ROW_H + ROW_GAP) - ROW_GAP).max(0.0);
            ui.max_scroll = (content_h - body_h).max(0.0);
            ui.scroll_target = ui.scroll_target.clamp(0.0, ui.max_scroll);
            ui.scroll_cur = ui.scroll_cur.clamp(0.0, ui.max_scroll);

            let first_vis = ((ui.scroll_cur / (ROW_H + ROW_GAP)).floor() as isize).max(0) as usize;
            let last_vis = (((ui.scroll_cur + body_h) / (ROW_H + ROW_GAP)).ceil() as usize + 1).min(count);
            for pos in first_vis..last_vis {
                let t = &ui.tracks[pos];
                if !ui.thumb_cache.contains_key(&t.path) {
                    pending_thumbs.push(t.path.clone());
                }
                let y = body_top + pos as f32 * (ROW_H + ROW_GAP) - ui.scroll_cur;
                let row = RectF::new(list_r.left, y, list_r.right, y + ROW_H);
                let in_grp = group_clone.tracks.iter().any(|n| n == &t.file_name);
                let s_tint = ui.surface_tint_params();
                paint_track_row(
                    d2d,
                    t,
                    pos,
                    row,
                    mx,
                    my,
                    body_clip,
                    false,
                    false,
                    alpha,
                    &mut ui.hover_slots,
                    ui.last_dt,
                    &ui.thumb_cache,
                    &ui.spectrum_smooth,
                    &mut ui.hit_zones,
                    30000,
                    None,
                    "",
                    None,
                    HitAction::ToggleTrackInSelectedGroup(pos),
                    Some(in_grp),
                    None,
                    s_tint,
                );
            }
        } else {
            let gt_indices = ui.group_track_indices(gid);
            let count = gt_indices.len();
            let content_h = (count as f32 * (ROW_H + ROW_GAP) - ROW_GAP).max(0.0);
            ui.max_scroll = (content_h - body_h).max(0.0);
            ui.scroll_target = ui.scroll_target.clamp(0.0, ui.max_scroll);
            ui.scroll_cur = ui.scroll_cur.clamp(0.0, ui.max_scroll);

            if count == 0 {
                let empty_a = alpha * ui.group_drop_t.clamp(0.0, 1.0);
                let msg = if is_en {
                    "No tracks in this group yet. Click \"+ Tracks\" above."
                } else {
                    "В этой группе пока нет песен. Нажмите «+ Треки» сверху."
                };
                d2d.draw_text(msg, body_clip, FontKind::Regular, with_alpha_helper(COLOR_MUTED, empty_a), HAlign::Center);
            } else {
                let drop_t = ui.group_drop_t;
                let reveal_e = 1.0 - (1.0 - drop_t).powi(3);
                let active_clip = if drop_t < 1.0 {
                    let rc = RectF::new(list_r.left, body_top, list_r.right, body_top + body_h * reveal_e);
                    d2d.push_clip(rc);
                    if drop_t < 0.35 {
                        let gl_a = (1.0 - drop_t / 0.35) * 0.24 * alpha;
                        d2d.fill_round_rect(
                            RectF::new(list_r.left + 20.0, body_top, list_r.right - 20.0, body_top + 4.0),
                            2.0,
                            rgba(225, 236, 255, gl_a),
                        );
                    }
                    rc
                } else {
                    body_clip
                };

                let first_vis = ((ui.scroll_cur / (ROW_H + ROW_GAP)).floor() as isize).max(0) as usize;
                let last_vis = (((ui.scroll_cur + body_h) / (ROW_H + ROW_GAP)).ceil() as usize + 1).min(count);
                for pos in first_vis..last_vis {
                    let t_idx = gt_indices[pos];
                    let t = &ui.tracks[t_idx];
                    if !ui.thumb_cache.contains_key(&t.path) {
                        pending_thumbs.push(t.path.clone());
                    }
                    let target_y = body_top + pos as f32 * (ROW_H + ROW_GAP) - ui.scroll_cur;

                    let (cur_y, row_alpha) = if drop_t < 1.0 {
                        let delay = (pos as f32 * 0.045).min(0.25);
                        let u = ((drop_t - delay) / 0.45).clamp(0.0, 1.0);
                        let ease = 1.0 - (1.0 - u).powi(3);
                        (target_y - 10.0 * (1.0 - ease), alpha * ease)
                    } else {
                        (target_y, alpha)
                    };

                    let row = RectF::new(list_r.left, cur_y, list_r.right, cur_y + ROW_H);
                    let is_active = ui.current_idx == Some(t_idx);
                    let s_tint = ui.surface_tint_params();
                    paint_track_row(
                        d2d,
                        t,
                        t_idx,
                        row,
                        mx,
                        my,
                        active_clip,
                        is_active,
                        playing,
                        row_alpha,
                        &mut ui.hover_slots,
                        ui.last_dt,
                        &ui.thumb_cache,
                        &ui.spectrum_smooth,
                        &mut ui.hit_zones,
                        40000,
                        Some(50000),
                        "−",
                        Some(HitAction::RemoveTrackFromGroup(gid, t.file_name.clone())),
                        HitAction::PlayIndex(t_idx),
                        None,
                        None,
                        s_tint,
                    );
                }
                if drop_t < 1.0 {
                    d2d.pop_clip();
                }
            }
        }
        d2d.pop_clip();
    } else {
        // Список групп (+ карточка создания при creating_group == true)
        let create_h = if ui.creating_group { 104.0 } else { 0.0 };
        if ui.creating_group {
            let box_r = RectF::new(list_r.left, list_r.top, list_r.right, list_r.top + 94.0);
            let box_fill = ui.tint_surface(rgba(28, 28, 36, 0.96 * alpha));
            d2d.draw_card_solid(box_r, 12.0, box_fill, rgba(255, 255, 255, 0.24 * alpha), rgba(255, 255, 255, 0.08 * alpha));

            let av_r = RectF::new(box_r.left + 12.0, box_r.top + 15.0, box_r.left + 76.0, box_r.top + 79.0);
            if let Some(bmp) = &ui.new_group_avatar_bmp {
                d2d.draw_bitmap_fast(bmp, av_r, alpha);
            } else {
                d2d.fill_round_rect(av_r, 12.0, rgba(255, 255, 255, 0.08 * alpha));
                d2d.draw_text(if is_en { "Photo" } else { "Фото" }, av_r, FontKind::Badge, COLOR_SECONDARY, HAlign::Center);
            }
            d2d.draw_round_rect(av_r, 12.0, rgba(255, 255, 255, 0.22 * alpha), 1.0);
            ui.hit_zones.push((610, av_r, HitAction::GroupPickAvatar));

            d2d.draw_text(if is_en { "New group (Enter to create)" } else { "Новая группа (Enter — создать)" }, RectF::new(av_r.right + 14.0, box_r.top + 10.0, box_r.right - 14.0, box_r.top + 28.0), FontKind::Small, COLOR_MUTED, HAlign::Left);
            let inp_r = RectF::new(av_r.right + 14.0, box_r.top + 32.0, box_r.right - 224.0, box_r.top + 66.0);
            d2d.fill_round_rect(inp_r, 8.0, rgb(14, 14, 18));
            d2d.draw_round_rect(inp_r, 8.0, COLOR_TEXT, 1.0);
            let grp_text_r = RectF::new(inp_r.left + 10.0, inp_r.top, inp_r.right - 10.0, inp_r.bottom);
            ui.group_name_text_rect = grp_text_r;
            draw_editable_text(
                d2d,
                &ui.new_group_name,
                if is_en { "Enter name…" } else { "Введите название…" },
                grp_text_r,
                FontKind::Regular,
                true,
                &mut ui.group_name_cur,
                ui.caret_blink_t,
                COLOR_TEXT,
                COLOR_FAINT,
            );
            ui.hit_zones.push((614, inp_r, HitAction::GroupNameBox));

            let b_ph = RectF::new(box_r.right - 216.0, box_r.top + 32.0, box_r.right - 160.0, box_r.top + 66.0);
            let h1 = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 611, b_ph.contains(mx, my));
            d2d.draw_button(b_ph, 8.0, h1, ButtonStyle::Default, if is_en { "Photo" } else { "Фото" }, FontKind::Badge);
            ui.hit_zones.push((611, b_ph, HitAction::GroupPickAvatar));

            let b_ok = RectF::new(box_r.right - 152.0, box_r.top + 32.0, box_r.right - 74.0, box_r.top + 66.0);
            let h2 = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 612, b_ok.contains(mx, my));
            d2d.draw_button(b_ok, 8.0, h2, ButtonStyle::Accent, if is_en { "Create" } else { "Создать" }, FontKind::Badge);
            ui.hit_zones.push((612, b_ok, HitAction::GroupConfirmCreate));

            let b_can = RectF::new(box_r.right - 66.0, box_r.top + 32.0, box_r.right - 12.0, box_r.top + 66.0);
            let h3 = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 613, b_can.contains(mx, my));
            d2d.draw_button(b_can, 8.0, h3, ButtonStyle::Default, "", FontKind::Badge);
            d2d.draw_icon_close((b_can.left + b_can.right) * 0.5, (b_can.top + b_can.bottom) * 0.5, 5.8, COLOR_TEXT);
            ui.hit_zones.push((613, b_can, HitAction::GroupCancelCreate));
        }

        let groups_count = ui.state.groups.len();
        let g_row_h = 72.0;
        let g_gap = 8.0;
        let groups_clip = RectF::new(list_r.left, list_r.top + create_h, list_r.right, list_r.bottom);
        let groups_view_h = groups_clip.height().max(1.0);
        let _ = view_h;
        ui.scroll_viewport_rect = groups_clip;
        let content_h = (groups_count as f32 * (g_row_h + g_gap) - g_gap).max(0.0);
        ui.max_scroll = (content_h - groups_view_h).max(0.0);
        ui.scroll_target = ui.scroll_target.clamp(0.0, ui.max_scroll);
        ui.scroll_cur = ui.scroll_cur.clamp(0.0, ui.max_scroll);

        if groups_count == 0 && !ui.creating_group {
            let msg = if is_en {
                "No groups yet. Click \"+ Group\" above or \"+\" on any track."
            } else {
                "Групп пока нет. Нажмите «+ Группа» вверху или «+» на любом треке."
            };
            d2d.draw_text(msg, list_r, FontKind::Regular, COLOR_MUTED, HAlign::Center);
        } else {
            d2d.push_clip(groups_clip);
            let groups_snapshot = ui.state.groups.clone();
            for (gi, grp) in groups_snapshot.iter().enumerate() {
                let y = groups_clip.top + gi as f32 * (g_row_h + g_gap) - ui.scroll_cur;
                if y + g_row_h < groups_clip.top || y > groups_clip.bottom {
                    continue;
                }
                let row = RectF::new(list_r.left, y, list_r.right, y + g_row_h);
                let is_playing_grp = ui.active_play_group == Some(grp.id);
                let hov = groups_clip.contains(mx, my) && row.contains(mx, my);
                let hw = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 6200 + grp.id, hov);
                let fill = if is_playing_grp {
                    ui.tint_surface(rgba(34, 34, 42, 0.95 * alpha))
                } else {
                    ui.tint_surface(lerp_color(rgb(18, 18, 22), COLOR_CARD_HOVER_TOP, hw))
                };
                let brd = if is_playing_grp { rgba(255, 255, 255, 0.34 * alpha) } else { lerp_color(rgba(255, 255, 255, 0.07 * alpha), COLOR_BORDER_LIGHT, hw) };
                d2d.draw_card_solid(row, 11.0, with_alpha_helper(fill, alpha), brd, rgba(255, 255, 255, 0.05 * alpha));

                let av_r = RectF::new(row.left + 10.0, row.top + 9.0, row.left + 64.0, row.top + 63.0);
                draw_group_avatar(d2d, grp, &mut ui.group_avatars, &ui.thumb_cache, &ui.tracks, &mut pending_thumbs, av_r, 11.0, alpha);

                d2d.draw_text(&grp.name, RectF::new(av_r.right + 14.0, row.top + 12.0, row.right - 160.0, row.top + 36.0), FontKind::Bold, COLOR_TEXT, HAlign::Left);
                let info = if is_en {
                    format!("{} tracks", grp.tracks.len())
                } else {
                    format!("{} треков", grp.tracks.len())
                };
                d2d.draw_text(&info, RectF::new(av_r.right + 14.0, row.top + 36.0, row.right - 160.0, row.top + 56.0), FontKind::Small, COLOR_MUTED, HAlign::Left);

                if let Some(clipped) = row.intersect(groups_clip) {
                    ui.hit_zones.push((6200 + grp.id, clipped, HitAction::SelectGroup(grp.id)));
                }

                let b_play = RectF::new(row.right - 144.0, row.top + 20.0, row.right - 110.0, row.top + 52.0);
                let hp = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 6400 + grp.id, groups_clip.contains(mx, my) && b_play.contains(mx, my));
                d2d.draw_button(b_play, 8.0, hp, ButtonStyle::Accent, "", FontKind::Badge);
                d2d.draw_icon_play((b_play.left + b_play.right) * 0.5, (b_play.top + b_play.bottom) * 0.5, 6.2, rgb(9, 9, 12));
                if let Some(cb) = b_play.intersect(groups_clip) {
                    ui.hit_zones.push((6400 + grp.id, cb, HitAction::PlayGroup(grp.id)));
                }

                let b_ph = RectF::new(row.right - 102.0, row.top + 20.0, row.right - 48.0, row.top + 52.0);
                let hph = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 6600 + grp.id, groups_clip.contains(mx, my) && b_ph.contains(mx, my));
                d2d.draw_button(b_ph, 8.0, hph, ButtonStyle::Default, if is_en { "Photo" } else { "Фото" }, FontKind::Badge);
                if let Some(cb) = b_ph.intersect(groups_clip) {
                    ui.hit_zones.push((6600 + grp.id, cb, HitAction::ChangeGroupAvatar(grp.id)));
                }

                let b_del = RectF::new(row.right - 40.0, row.top + 20.0, row.right - 10.0, row.top + 52.0);
                let hd = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 6800 + grp.id, groups_clip.contains(mx, my) && b_del.contains(mx, my));
                d2d.draw_button(b_del, 8.0, hd, ButtonStyle::Default, "", FontKind::Badge);
                d2d.draw_icon_close((b_del.left + b_del.right) * 0.5, (b_del.top + b_del.bottom) * 0.5, 5.5, COLOR_TEXT);
                if let Some(cb) = b_del.intersect(groups_clip) {
                    ui.hit_zones.push((6800 + grp.id, cb, HitAction::DeleteGroup(grp.id)));
                }
            }
            d2d.pop_clip();
        }
    }

    for p in pending_thumbs {
        ui.request_thumb(&p);
    }
}

fn paint_flow_panel(
    d2d: &D2DContext,
    ui: &mut UiState,
    mx: f32,
    my: f32,
    view_h: f32,
    alpha: f32,
    playing: bool,
) {
    let list_r = ui.list_rect;
    let hero_h = 196.0;
    let hero_r = RectF::new(list_r.left, list_r.top, list_r.right, list_r.top + hero_h);
    let (h_top, h_bot) = ui.tint_card_grad(rgba(26, 26, 33, 0.96 * alpha), rgba(15, 15, 20, 0.96 * alpha));
    d2d.draw_card(hero_r, 14.0, h_top, h_bot, rgba(255, 255, 255, if ui.flow_active { 0.28 } else { 0.12 } * alpha), COLOR_HIGHLIGHT);

    // Пульсирующая сфера Потока (реагирует на бас и flow_pulse)
    let bass = ((ui.spectrum_smooth[0] + ui.spectrum_smooth[1] + ui.spectrum_smooth[2] + ui.spectrum_smooth[3]) * 0.25).clamp(0.0, 1.0);
    let breath = ui.flow_pulse.sin() * 0.5 + 0.5;
    let orb_cx = hero_r.left + 64.0;
    let orb_cy = hero_r.top + 74.0;
    let base_r = 24.0 + breath * 3.5 + bass * 8.0;
    d2d.fill_circle(orb_cx, orb_cy, base_r + 18.0, rgba(220, 230, 255, (0.04 + bass * 0.06) * alpha));
    d2d.draw_circle(orb_cx, orb_cy, base_r + 11.0, rgba(235, 242, 255, (0.14 + bass * 0.16) * alpha), 1.2);
    d2d.draw_circle(orb_cx, orb_cy, base_r + 4.0, rgba(250, 252, 255, (0.28 + bass * 0.24) * alpha), 1.5);
    d2d.fill_circle(orb_cx, orb_cy, base_r * 0.72, rgba(250, 250, 255, (if ui.flow_active { 0.92 } else { 0.68 }) * alpha));

    let is_en = ui.state.language.is_en();
    let pool_len = ui.flow_pool_indices().len();
    d2d.draw_text(if is_en { "FLOW" } else { "ПОТОК" }, RectF::new(orb_cx + 56.0, hero_r.top + 18.0, hero_r.right - 20.0, hero_r.top + 46.0), FontKind::Title, COLOR_TEXT, HAlign::Left);
    let src_name = ui
        .flow_source_group
        .and_then(|gid| ui.state.groups.iter().find(|g| g.id == gid).map(|g| g.name.as_str()))
        .unwrap_or(if is_en { "All library" } else { "Вся медиатека" });
    let sub = if is_en {
        format!("Smart endless mix for your taste • {} tracks ({})", pool_len, src_name)
    } else {
        format!("Умный бесконечный микс под твой вкус • {} треков ({})", pool_len, src_name)
    };
    d2d.draw_text(&sub, RectF::new(orb_cx + 56.0, hero_r.top + 44.0, hero_r.right - 16.0, hero_r.top + 64.0), FontKind::Small, COLOR_MUTED, HAlign::Left);

    let b_go = RectF::new(orb_cx + 56.0, hero_r.top + 76.0, orb_cx + 236.0, hero_r.top + 112.0);
    let h_go = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 700, b_go.contains(mx, my));
    if ui.flow_active {
        // Включённый Поток: тёмно-светящаяся пилюля с мягким внешним свечением и пульсирующей точкой
        let glow_r = RectF::new(b_go.left - 2.0, b_go.top - 2.0, b_go.right + 2.0, b_go.bottom + 2.0);
        d2d.fill_round_rect(glow_r, 20.0, rgba(230, 240, 255, (0.08 + bass * 0.08 + h_go * 0.06) * alpha));
        d2d.fill_round_grad(
            b_go,
            18.0,
            rgba(46, 50, 64, (0.95 + h_go * 0.05) * alpha),
            rgba(30, 32, 42, (0.96 + h_go * 0.04) * alpha),
        );
        d2d.draw_round_rect(b_go, 18.0, rgba(242, 246, 255, (0.62 + h_go * 0.28) * alpha), 1.25);
        d2d.fill_circle(b_go.left + 20.0, (b_go.top + b_go.bottom) * 0.5, 4.0 + breath * 1.4, rgba(130, 235, 175, alpha));
        let label = if h_go > 0.35 {
            if is_en { "■  Stop Flow" } else { "■  Остановить Поток" }
        } else if is_en {
            "Flow active"
        } else {
            "Поток включён"
        };
        d2d.draw_text(label, RectF::new(b_go.left + 24.0, b_go.top, b_go.right - 10.0, b_go.bottom), FontKind::SemiBold, with_alpha_helper(COLOR_TEXT, alpha), HAlign::Center);
    } else {
        // Выключенный Поток: яркая контрастная пилюля
        let c_top = rgba(245, 247, 252, (0.96 - h_go * 0.08) * alpha);
        let c_bot = rgba(218, 224, 236, (0.95 - h_go * 0.06) * alpha);
        d2d.fill_round_grad(b_go, 18.0, c_top, c_bot);
        d2d.draw_round_rect(b_go, 18.0, rgba(255, 255, 255, (0.85 + h_go * 0.15) * alpha), 1.0);
        d2d.draw_icon_play(b_go.left + 20.0, (b_go.top + b_go.bottom) * 0.5, 5.8, rgba(14, 15, 20, alpha));
        d2d.draw_text(if is_en { "Start Flow" } else { "Запустить Поток" }, RectF::new(b_go.left + 26.0, b_go.top, b_go.right - 8.0, b_go.bottom), FontKind::SemiBold, rgba(14, 15, 20, alpha), HAlign::Center);
    }
    ui.hit_zones.push((700, b_go, HitAction::FlowToggleActive));

    let b_reb = RectF::new(b_go.right + 10.0, hero_r.top + 76.0, b_go.right + 128.0, hero_r.top + 112.0);
    let h_reb = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 701, b_reb.contains(mx, my));
    d2d.fill_round_rect(b_reb, 18.0, rgba(255, 255, 255, (0.05 + h_reb * 0.07) * alpha));
    d2d.draw_round_rect(b_reb, 18.0, rgba(255, 255, 255, (0.14 + h_reb * 0.18) * alpha), 1.0);
    d2d.draw_icon_refresh(b_reb.left + 20.0, (b_reb.top + b_reb.bottom) * 0.5, 5.5, with_alpha_helper(COLOR_TEXT, (0.86 + h_reb * 0.14) * alpha));
    d2d.draw_text(if is_en { "Refresh" } else { "Обновить" }, RectF::new(b_reb.left + 24.0, b_reb.top, b_reb.right - 6.0, b_reb.bottom), FontKind::Badge, with_alpha_helper(COLOR_TEXT, (0.86 + h_reb * 0.14) * alpha), HAlign::Center);
    ui.hit_zones.push((701, b_reb, HitAction::FlowRebuild));

    // Настроения (пилюли с плавным перетеканием) + источник
    let moods = [
        (FlowMood::Mix, 68.0f32),
        (FlowMood::Favorites, 88.0f32),
        (FlowMood::Forgotten, 86.0f32),
        (FlowMood::Discovery, 92.0f32),
    ];
    let mut cx_chip = hero_r.left + 14.0;
    let chip_y = hero_r.top + 146.0;
    let mut chip_rects = [RectF::new(0.0, 0.0, 0.0, 0.0); 4];
    let mut chip_hovers = [0.0f32; 4];
    let fm = ui.flow_mood_anim.clamp(0.0, 3.0);
    for (mi, (_mood, w)) in moods.iter().enumerate() {
        let mr = RectF::new(cx_chip, chip_y, cx_chip + *w, chip_y + 30.0);
        chip_rects[mi] = mr;
        chip_hovers[mi] = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 710 + mi as u64, mr.contains(mx, my));
        let act_w = (1.0 - (fm - mi as f32).abs()).clamp(0.0, 1.0);
        let bg_mul = 1.0 - act_w * 0.7;
        let hm = chip_hovers[mi];
        d2d.fill_round_rect(mr, 15.0, rgba(255, 255, 255, (0.04 + hm * 0.07) * bg_mul * alpha));
        d2d.draw_round_rect(mr, 15.0, rgba(255, 255, 255, (0.11 + hm * 0.16) * bg_mul * alpha), 1.0);
        cx_chip += *w + 8.0;
    }
    let i0 = (fm.floor() as usize).min(3);
    let i1 = (i0 + 1).min(3);
    let f = fm - i0 as f32;
    let g_l = chip_rects[i0].left + (chip_rects[i1].left - chip_rects[i0].left) * f;
    let g_r = chip_rects[i0].right + (chip_rects[i1].right - chip_rects[i0].right) * f;
    let h_act = chip_hovers[i0] * (1.0 - f) + chip_hovers[i1] * f;
    d2d.fill_round_rect(
        RectF::new(g_l, chip_y, g_r, chip_y + 30.0),
        15.0,
        rgba(240, 244, 252, (0.92 + h_act * 0.08) * alpha),
    );
    for (mi, (mood, _w)) in moods.iter().enumerate() {
        let mr = chip_rects[mi];
        let hm = chip_hovers[mi];
        let act_w = (1.0 - (fm - mi as f32).abs()).clamp(0.0, 1.0);
        let col = with_alpha_helper(
            lerp_color(COLOR_SECONDARY, rgb(16, 17, 22), act_w),
            ((0.85 + hm * 0.15) * (1.0 - act_w) + act_w) * alpha,
        );
        d2d.draw_text(mood.label(is_en), mr, FontKind::Badge, col, HAlign::Center);
        ui.hit_zones.push((710 + mi as u64, mr, HitAction::FlowSetMood(*mood)));
    }

    let b_src = RectF::new(cx_chip + 4.0, chip_y, hero_r.right - 14.0, chip_y + 30.0);
    if b_src.width() >= 90.0 {
        let hs = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 720, b_src.contains(mx, my));
        let src_btn_lbl = if is_en {
            format!("◈ Source: {}", src_name)
        } else {
            format!("◈ Источник: {}", src_name)
        };
        d2d.fill_round_rect(b_src, 15.0, rgba(255, 255, 255, (0.04 + hs * 0.07) * alpha));
        d2d.draw_round_rect(b_src, 15.0, rgba(255, 255, 255, (0.12 + hs * 0.16) * alpha), 1.0);
        d2d.draw_text(&src_btn_lbl, RectF::new(b_src.left + 10.0, b_src.top, b_src.right - 10.0, b_src.bottom), FontKind::Badge, with_alpha_helper(COLOR_SECONDARY, (0.90 + hs * 0.10) * alpha), HAlign::Center);
        ui.hit_zones.push((720, b_src, HitAction::FlowCycleSource));
    }

    let q_hdr_y = hero_r.bottom + 10.0;
    d2d.draw_text(if is_en { "UP NEXT IN FLOW" } else { "ДАЛЕЕ В ПОТОКЕ" }, RectF::new(list_r.left + 4.0, q_hdr_y, list_r.right, q_hdr_y + 20.0), FontKind::Badge, COLOR_FAINT, HAlign::Left);

    let body_top = q_hdr_y + 24.0;
    let body_h = (list_r.bottom - body_top).max(1.0);
    let body_clip = RectF::new(list_r.left, body_top, list_r.right, list_r.bottom);
    ui.scroll_viewport_rect = body_clip;
    d2d.push_clip(body_clip);

    let q_len = ui.flow_queue.len();
    let content_h = (q_len as f32 * (ROW_H + ROW_GAP) - ROW_GAP).max(0.0);
    ui.max_scroll = (content_h - body_h).max(0.0);
    ui.scroll_target = ui.scroll_target.clamp(0.0, ui.max_scroll);
    ui.scroll_cur = ui.scroll_cur.clamp(0.0, ui.max_scroll);

    if q_len == 0 {
        let msg = if is_en {
            "Add tracks to your folder to start Flow"
        } else {
            "Добавьте треки в папку для запуска Потока"
        };
        d2d.draw_text(msg, body_clip, FontKind::Regular, COLOR_MUTED, HAlign::Center);
    } else {
        let q_copy = ui.flow_queue.clone();
        for &idx in &q_copy {
            if let Some(t) = ui.tracks.get(idx) {
                let p = t.path.clone();
                ui.request_thumb(&p);
            }
        }
        for pass in 0..2 {
            for (pos, &t_idx) in q_copy.iter().enumerate() {
                let Some(t) = ui.tracks.get(t_idx) else { continue };
                let y = body_top + pos as f32 * (ROW_H + ROW_GAP) - ui.scroll_cur;
                if y + ROW_H < body_top || y > list_r.bottom {
                    continue;
                }
                let row = RectF::new(list_r.left, y, list_r.right, y + ROW_H);
                let is_hov = body_clip.contains(mx, my) && row.contains(mx, my);
                if (pass == 0 && is_hov) || (pass == 1 && !is_hov) {
                    continue;
                }
                let is_active = ui.current_idx == Some(t_idx);
                let s_tint = ui.surface_tint_params();
                paint_track_row(
                    d2d,
                    t,
                    t_idx,
                    row,
                    mx,
                    my,
                    body_clip,
                    is_active,
                    playing,
                    alpha,
                    &mut ui.hover_slots,
                    ui.last_dt,
                    &ui.thumb_cache,
                    &ui.spectrum_smooth,
                    &mut ui.hit_zones,
                    70000,
                    Some(80000),
                    "+",
                    Some(HitAction::TrackGroupMenu(t_idx)),
                    HitAction::FlowPlayQueueTrack(t_idx),
                    None,
                    None,
                    s_tint,
                );
            }
        }
    }

    let _ = view_h;
    d2d.pop_clip();
}

pub fn paint_lyrics_mode_switch_raw(
    d2d: &D2DContext,
    hover_slots: &mut Vec<HoverSlot>,
    hit_zones: &mut Vec<(u64, RectF, HitAction)>,
    last_dt: f32,
    studio_mode_anim: f32,
    x: f32,
    y_top: f32,
    y_bot: f32,
    w: f32,
    mx: f32,
    my: f32,
    a: f32,
) -> f32 {
    let sw_r = RectF::new(x, y_top, x + w, y_bot);
    d2d.fill_round_rect(sw_r, 8.0, rgba(20, 20, 26, 0.90 * a));
    d2d.draw_round_rect(sw_r, 8.0, with_alpha_helper(COLOR_BORDER, a), 1.0);
    let half_gap = 2.0;
    let btn_w = (sw_r.width() - 4.0 - half_gap) * 0.5;
    let sw_list = RectF::new(sw_r.left + 2.0, sw_r.top + 2.0, sw_r.left + 2.0 + btn_w, sw_r.bottom - 2.0);
    let sw_stud = RectF::new(sw_list.right + half_gap, sw_r.top + 2.0, sw_r.right - 2.0, sw_r.bottom - 2.0);
    let h_l = hover_weight_slots(hover_slots, last_dt, 9001, sw_list.contains(mx, my));
    let h_s = hover_weight_slots(hover_slots, last_dt, 9002, sw_stud.contains(mx, my));

    let t = studio_mode_anim.clamp(0.0, 1.0);
    let act_l = (1.0 - t).clamp(0.0, 1.0);
    let act_s = t;
    if h_l > 0.01 && act_l < 0.95 {
        d2d.fill_round_rect(sw_list, 6.0, rgba(255, 255, 255, 0.08 * h_l * (1.0 - act_l) * a));
    }
    if h_s > 0.01 && act_s < 0.95 {
        d2d.fill_round_rect(sw_stud, 6.0, rgba(255, 255, 255, 0.08 * h_s * (1.0 - act_s) * a));
    }
    let glider_x = sw_r.left + 2.0 + t * (btn_w + half_gap);
    let glider_r = RectF::new(glider_x, sw_r.top + 2.0, glider_x + btn_w, sw_r.bottom - 2.0);
    d2d.fill_round_rect(glider_r, 6.0, rgba(244, 246, 252, 0.96 * a));

    let col_l = with_alpha_helper(lerp_color(COLOR_MUTED, rgb(9, 9, 11), act_l), a);
    let col_s = with_alpha_helper(lerp_color(COLOR_MUTED, rgb(9, 9, 11), act_s), a);
    let is_en = is_en_global();
    d2d.draw_text(if is_en { "List" } else { "Список" }, sw_list, FontKind::Badge, col_l, HAlign::Center);
    d2d.draw_text(if is_en { "Studio" } else { "Студия" }, sw_stud, FontKind::Badge, col_s, HAlign::Center);
    hit_zones.push((9001, sw_list, HitAction::LyricsSetStudioMode(false)));
    hit_zones.push((9002, sw_stud, HitAction::LyricsSetStudioMode(true)));
    sw_r.right
}

fn paint_lyrics_mode_switch(
    d2d: &D2DContext,
    ui: &mut UiState,
    x: f32,
    y_top: f32,
    y_bot: f32,
    mx: f32,
    my: f32,
    a: f32,
) -> f32 {
    paint_lyrics_mode_switch_raw(
        d2d,
        &mut ui.hover_slots,
        &mut ui.hit_zones,
        ui.last_dt,
        ui.studio_mode_anim,
        x,
        y_top,
        y_bot,
        144.0,
        mx,
        my,
        a,
    )
}

fn paint_lyrics_panel(
    d2d: &D2DContext,
    ui: &mut UiState,
    mx: f32,
    my: f32,
    lyr_alpha: f32,
) {
    let is_en = ui.state.language.is_en();
    let lbox = ui.list_rect;
    let sm_t = ui.studio_mode_fade.clamp(0.0, 1.0);
    let sm_ease = 1.0 - (1.0 - sm_t).powi(3);
    let panel_alpha = lyr_alpha * sm_ease;
    if ui.lyrics_loading {
        d2d.draw_text(if is_en { "Searching lyrics…" } else { "Ищем титры…" }, lbox, FontKind::Regular, with_alpha_helper(COLOR_MUTED, lyr_alpha), HAlign::Center);
    } else if ui.studio.active && ui.current_idx.is_some() {
        let dur = ui.audio.shared.duration_secs();
        let pos = if ui.hold_seek_fast {
            ui.hold_seek_pos
        } else if ui.dragging_seek {
            ui.drag_seek_frac * dur
        } else if let Some((ps, _)) = ui.pending_seek {
            ps
        } else {
            ui.audio.shared.position_secs()
        };
        let playing = ui.audio.shared.is_playing.load(Ordering::Relaxed);
        let (_, wf_peaks, wf_finished) = ui.audio.shared.snapshot_waveform();
        let params = studio::StudioRenderParams {
            lbox,
            mx,
            my,
            lyr_alpha,
            studio_mode_anim: ui.studio_mode_anim,
            studio_mode_alpha: sm_ease,
            last_dt: ui.last_dt,
            is_en,
            playing,
            pos_secs: pos,
            dur_secs: dur,
            cover_edge_rgb: ui.cover_edge_rgb,
            lyrics_data: ui.lyrics_data.as_ref(),
            active_lyric_idx: ui.active_lyric_idx,
            editing_lyric_idx: ui.editing_lyric_idx,
            editing_lyric_buf: &ui.editing_lyric_buf,
            sync_busy: ui.sync_busy,
            sync_status: &ui.sync_status,
            wf_peaks: &wf_peaks,
            wf_finished,
        };
        studio::paint_studio(
            d2d,
            &mut ui.studio,
            &mut ui.hover_slots,
            &mut ui.hit_zones,
            &params,
        );
    } else if let Some(ldata) = ui.lyrics_data.clone() {
        if ldata.instrumental || ldata.lines.is_empty() {
            if ui.current_idx.is_some() {
                paint_lyrics_mode_switch(d2d, ui, lbox.left + 8.0, lbox.top + 6.0, lbox.top + 32.0, mx, my, lyr_alpha);
            }
            let cy = (lbox.top + lbox.bottom) * 0.5;
            let msg_r = RectF::new(lbox.left, cy - 42.0, lbox.right, cy - 14.0);
            d2d.draw_text(if is_en { "No lyrics in this song" } else { "В этой песне нет слов" }, msg_r, FontKind::Regular, with_alpha_helper(COLOR_TEXT, panel_alpha), HAlign::Center);
            let sub_r = RectF::new(lbox.left, cy - 14.0, lbox.right, cy + 8.0);
            let sub_txt = if ui.sync_busy || !ui.sync_status.is_empty() {
                ui.sync_status.as_str()
            } else if is_en {
                "Instrumental track (saved on PC)"
            } else {
                "Инструментальный трек (сохранено на ПК)"
            };
            d2d.draw_text(sub_txt, sub_r, FontKind::Small, with_alpha_helper(COLOR_MUTED, panel_alpha), HAlign::Center);
            if ui.current_idx.is_some() {
                let cx = (lbox.left + lbox.right) * 0.5;
                let total_w = (lbox.width() - 24.0).clamp(340.0, 532.0);
                let gap_b = 8.0;
                let bw = ((total_w - gap_b * 3.0) / 4.0).max(78.0);
                let sx = cx - (bw * 4.0 + gap_b * 3.0) * 0.5;
                let b_find = RectF::new(sx, cy + 16.0, sx + bw, cy + 48.0);
                let b_retry = RectF::new(b_find.right + gap_b, cy + 16.0, b_find.right + gap_b + bw, cy + 48.0);
                let b_auto = RectF::new(b_retry.right + gap_b, cy + 16.0, b_retry.right + gap_b + bw, cy + 48.0);
                let b_add = RectF::new(b_auto.right + gap_b, cy + 16.0, b_auto.right + gap_b + bw, cy + 48.0);
                let hf = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 790, b_find.contains(mx, my));
                let hr = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 793, b_retry.contains(mx, my));
                let ha = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 807, b_auto.contains(mx, my));
                let had = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 808, b_add.contains(mx, my));
                d2d.draw_button_alpha(b_find, 14.0, hf, ButtonStyle::Default, if is_en { "Pick manually" } else { "Подобрать вручную" }, FontKind::Badge, panel_alpha);
                d2d.draw_button_alpha(b_retry, 14.0, hr, ButtonStyle::SoftActive, if is_en { "Search again" } else { "Искать снова" }, FontKind::Badge, panel_alpha);
                let auto_lbl = if ui.sync_busy {
                    if is_en { "Syncing…" } else { "Синхр…" }
                } else if is_en {
                    "Auto-detect"
                } else {
                    "Распознать (Авто)"
                };
                d2d.draw_button_alpha(b_auto, 14.0, ha, ButtonStyle::Accent, auto_lbl, FontKind::Badge, panel_alpha);
                d2d.draw_button_alpha(b_add, 14.0, had, ButtonStyle::SoftActive, if is_en { "+ Line" } else { "+ Строка" }, FontKind::Badge, panel_alpha);
                ui.hit_zones.push((790, b_find, HitAction::FindLyricsForCurrent));
                ui.hit_zones.push((793, b_retry, HitAction::RetryAutoLyrics));
                ui.hit_zones.push((807, b_auto, HitAction::LyricsAutoSync));
                ui.hit_zones.push((808, b_add, HitAction::LyricsAddLine));
            }
        } else {
            // Верхняя двухрядная панель управления и синхронизации 1 к 1
            let bar_r = RectF::new(lbox.left + 8.0, lbox.top + 4.0, lbox.right - 8.0, lbox.top + 34.0);
            let sw_end = paint_lyrics_mode_switch(d2d, ui, bar_r.left, bar_r.top + 2.0, bar_r.bottom - 2.0, mx, my, lyr_alpha);
            let b_del = RectF::new(bar_r.right - 84.0, bar_r.top + 2.0, bar_r.right, bar_r.bottom - 2.0);
            let b_find = RectF::new(b_del.left - 96.0, bar_r.top + 2.0, b_del.left - 6.0, bar_r.bottom - 2.0);
            let b_add = RectF::new(b_find.left - 98.0, bar_r.top + 2.0, b_find.left - 6.0, bar_r.bottom - 2.0);
            let had = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 808, b_add.contains(mx, my));
            let hf = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 791, b_find.contains(mx, my));
            let hd = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 792, b_del.contains(mx, my));
            let status_txt = if ui.sync_busy || !ui.sync_status.is_empty() {
                ui.sync_status.as_str()
            } else if is_en {
                "Saved on PC (.lrc)"
            } else {
                "Сохранено на ПК (.lrc)"
            };
            if b_add.left - sw_end > 90.0 {
                d2d.draw_text(
                    status_txt,
                    RectF::new(sw_end + 10.0, bar_r.top, b_add.left - 8.0, bar_r.bottom),
                    FontKind::Small,
                    with_alpha_helper(if ui.sync_busy { COLOR_TEXT } else { COLOR_MUTED }, panel_alpha),
                    HAlign::Left,
                );
            }
            d2d.draw_button_alpha(b_add, 8.0, had, ButtonStyle::SoftActive, if is_en { "+ Line" } else { "+ Строка" }, FontKind::Badge, panel_alpha);
            d2d.draw_button_alpha(b_find, 8.0, hf, ButtonStyle::Default, if is_en { "Replace" } else { "Заменить" }, FontKind::Badge, panel_alpha);
            d2d.draw_button_alpha(b_del, 8.0, hd, ButtonStyle::Default, if is_en { "Delete" } else { "Удалить" }, FontKind::Badge, panel_alpha);
            ui.hit_zones.push((808, b_add, HitAction::LyricsAddLine));
            ui.hit_zones.push((791, b_find, HitAction::FindLyricsForCurrent));
            ui.hit_zones.push((792, b_del, HitAction::DeleteCurrentLyrics));

            let sync_r = RectF::new(lbox.left + 8.0, lbox.top + 38.0, lbox.right - 8.0, lbox.top + 68.0);
            if ui.tap_sync_active {
                let tight_tap = sync_r.width() < 520.0;
                let w_cancel = if tight_tap { 64.0 } else { 74.0 };
                let w_save = if tight_tap { 78.0 } else { 96.0 };
                let w_undo = if tight_tap { 60.0 } else { 74.0 };
                let w_mark = if tight_tap { 116.0 } else { 144.0 };
                let b_cancel = RectF::new(sync_r.right - w_cancel, sync_r.top + 2.0, sync_r.right, sync_r.bottom - 2.0);
                let b_save = RectF::new(b_cancel.left - 5.0 - w_save, sync_r.top + 2.0, b_cancel.left - 5.0, sync_r.bottom - 2.0);
                let b_undo = RectF::new(b_save.left - 5.0 - w_undo, sync_r.top + 2.0, b_save.left - 5.0, sync_r.bottom - 2.0);
                let b_mark = RectF::new(b_undo.left - 5.0 - w_mark, sync_r.top + 2.0, b_undo.left - 5.0, sync_r.bottom - 2.0);
                let cnt_txt = if is_en {
                    format!("Line {} / {}", ui.tap_sync_idx + 1, ldata.lines.len())
                } else {
                    format!("Строка {} / {}", ui.tap_sync_idx + 1, ldata.lines.len())
                };
                if b_mark.left > sync_r.left + 44.0 {
                    d2d.draw_text(
                        &cnt_txt,
                        RectF::new(sync_r.left, sync_r.top, b_mark.left - 6.0, sync_r.bottom),
                        FontKind::Mono,
                        with_alpha_helper(COLOR_TEXT, panel_alpha),
                        HAlign::Left,
                    );
                }

                let hm = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 810, b_mark.contains(mx, my));
                let hu = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 811, b_undo.contains(mx, my));
                let hs = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 812, b_save.contains(mx, my));
                let hc = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 813, b_cancel.contains(mx, my));

                d2d.draw_button_alpha(b_mark, 8.0, hm, ButtonStyle::Accent, if is_en { "Now (Space)" } else { "Сейчас (Пробел)" }, FontKind::Badge, panel_alpha);
                d2d.draw_button_alpha(b_undo, 8.0, hu, ButtonStyle::Default, if is_en { "Undo" } else { "Назад" }, FontKind::Badge, panel_alpha);
                d2d.draw_button_alpha(b_save, 8.0, hs, ButtonStyle::SoftActive, if is_en { "Save" } else { "Сохранить" }, FontKind::Badge, panel_alpha);
                d2d.draw_button_alpha(b_cancel, 8.0, hc, ButtonStyle::Default, if is_en { "Cancel" } else { "Отмена" }, FontKind::Badge, panel_alpha);

                ui.hit_zones.push((810, b_mark, HitAction::LyricsTapMarkNow));
                ui.hit_zones.push((811, b_undo, HitAction::LyricsTapUndo));
                ui.hit_zones.push((812, b_save, HitAction::LyricsTapSave));
                ui.hit_zones.push((813, b_cancel, HitAction::LyricsToggleTapSync));
            } else {
                let tight_sync = sync_r.width() < 540.0;
                let sh_w = if tight_sync { 40.0 } else { 46.0 };
                let sh_step = sh_w + 3.0;
                let mut x = sync_r.left;
                let shifts = if is_en {
                    [
                        (801u64, "-0.5s", -0.5f32),
                        (802u64, "-0.1s", -0.1f32),
                        (803u64, "+0.1s", 0.1f32),
                        (804u64, "+0.5s", 0.5f32),
                    ]
                } else {
                    [
                        (801u64, "-0.5с", -0.5f32),
                        (802u64, "-0.1с", -0.1f32),
                        (803u64, "+0.1с", 0.1f32),
                        (804u64, "+0.5с", 0.5f32),
                    ]
                };
                for (id, lbl, dlt) in shifts {
                    let br = RectF::new(x, sync_r.top + 2.0, x + sh_w, sync_r.bottom - 2.0);
                    let h = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, id, br.contains(mx, my));
                    d2d.draw_button_alpha(br, 7.0, h, ButtonStyle::Default, lbl, FontKind::Badge, panel_alpha);
                    ui.hit_zones.push((id, br, HitAction::LyricsShift(dlt)));
                    x += sh_step;
                }
                let now_w = if tight_sync { 86.0 } else { 102.0 };
                let b_now = RectF::new(x + 2.0, sync_r.top + 2.0, x + 2.0 + now_w, sync_r.bottom - 2.0);
                let h_now = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 805, b_now.contains(mx, my));
                d2d.draw_button_alpha(b_now, 8.0, h_now, ButtonStyle::Default, if is_en { "Line is now" } else { "Строка сейчас" }, FontKind::Badge, panel_alpha);
                ui.hit_zones.push((805, b_now, HitAction::LyricsAlignNow));

                let auto_w = if tight_sync { 84.0 } else { 102.0 };
                let b_auto_l = (sync_r.right - auto_w).max(b_now.right + 6.0);
                let b_auto = RectF::new(b_auto_l, sync_r.top + 2.0, sync_r.right.max(b_auto_l + 60.0), sync_r.bottom - 2.0);
                let b_tap = RectF::new(b_now.right + 5.0, sync_r.top + 2.0, b_auto.left - 5.0, sync_r.bottom - 2.0);
                if b_tap.width() >= 64.0 {
                    let h_tap = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 806, b_tap.contains(mx, my));
                    let tap_lbl = if b_tap.width() < 105.0 {
                        if is_en { "Tap" } else { "Пробел" }
                    } else if is_en {
                        "Tap w/ Space"
                    } else {
                        "Отбить пробелом"
                    };
                    d2d.draw_button_alpha(b_tap, 8.0, h_tap, ButtonStyle::Default, tap_lbl, FontKind::Badge, panel_alpha);
                    ui.hit_zones.push((806, b_tap, HitAction::LyricsToggleTapSync));
                }
                if b_auto.right <= sync_r.right + 1.0 && b_auto.width() >= 56.0 {
                    let h_auto = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 807, b_auto.contains(mx, my));
                    let auto_lbl = if ui.sync_busy {
                        if is_en { "Syncing…" } else { "Синхр…" }
                    } else if is_en {
                        "Auto-sync"
                    } else {
                        "Авто-синхр"
                    };
                    d2d.draw_button_alpha(b_auto, 8.0, h_auto, ButtonStyle::SoftActive, auto_lbl, FontKind::Badge, panel_alpha);
                    ui.hit_zones.push((807, b_auto, HitAction::LyricsAutoSync));
                }
            }

            let lines_box = RectF::new(lbox.left, lbox.top + 74.0, lbox.right, lbox.bottom);
            d2d.push_clip(lines_box);

            let cur_anim = ui.lyric_active_anim;
            let vis_a = ui.lyric_active_vis;
            if ui.editing_lyric_idx.is_none() && vis_a > 0.01 && cur_anim >= -0.5 {
                let gy = lines_box.top + 12.0 + cur_anim * LYRIC_ROW_H - ui.lyric_scroll_cur;
                let g_row = RectF::new(lines_box.left + 8.0, gy, lines_box.right - 8.0, gy + LYRIC_ROW_H - 6.0);
                if g_row.bottom >= lines_box.top - 20.0 && g_row.top <= lines_box.bottom + 20.0 {
                    let card_a = vis_a * panel_alpha;
                    let g_fill = ui.tint_surface(rgba(30, 30, 38, 0.94 * card_a));
                    d2d.draw_card_solid(
                        g_row,
                        12.0,
                        g_fill,
                        rgba(255, 255, 255, 0.34 * card_a),
                        rgba(255, 255, 255, 0.12 * card_a),
                    );
                    d2d.fill_round_rect(
                        RectF::new(g_row.left + 8.0, g_row.top + 12.0, g_row.left + 11.5, g_row.bottom - 12.0),
                        1.8,
                        rgba(250, 250, 250, 0.95 * card_a),
                    );
                }
            }

            for (i, line) in ldata.lines.iter().enumerate() {
                let y = lines_box.top + 12.0 + i as f32 * LYRIC_ROW_H - ui.lyric_scroll_cur;
                if y + LYRIC_ROW_H < lines_box.top - 20.0 || y > lines_box.bottom + 20.0 {
                    continue;
                }
                let dist = if vis_a > 0.01 && cur_anim >= -0.5 {
                    (cur_anim - i as f32).abs()
                } else {
                    4.0
                };
                let focus = (1.0 - dist).clamp(0.0, 1.0) * vis_a;
                let is_editing = ui.editing_lyric_idx == Some(i) && !ui.tap_sync_active;
                let dy = if is_editing { 0.0 } else { -1.5 * focus };
                let row_r = RectF::new(lines_box.left + 8.0, y + dy, lines_box.right - 8.0, y + LYRIC_ROW_H - 6.0 + dy);
                let hov = lines_box.contains(mx, my) && row_r.contains(mx, my);
                let hov_w = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 5000 + i as u64, hov);
                let text_right_pad = if ui.tap_sync_active || is_editing { 78.0 } else if hov { 72.0 } else { 20.0 };

                if is_editing {
                    let e_fill = ui.tint_surface(rgba(34, 36, 46, 0.98 * panel_alpha));
                    d2d.draw_card_solid(
                        row_r,
                        12.0,
                        e_fill,
                        rgba(255, 255, 255, 0.55 * panel_alpha),
                        rgba(255, 255, 255, 0.16 * panel_alpha),
                    );
                    let tm_lbl = line
                        .time_secs
                        .map(lyrics::format_lrc_timestamp)
                        .unwrap_or_else(|| "—".to_string());
                    d2d.draw_text(
                        &tm_lbl,
                        RectF::new(row_r.left + 10.0, row_r.top, row_r.left + 72.0, row_r.bottom),
                        FontKind::Mono,
                        rgba(180, 210, 240, 0.85 * panel_alpha),
                        HAlign::Left,
                    );
                    let b_cancel = RectF::new(row_r.right - 34.0, row_r.top + 13.0, row_r.right - 8.0, row_r.bottom - 13.0);
                    let b_save = RectF::new(b_cancel.left - 32.0, row_r.top + 13.0, b_cancel.left - 6.0, row_r.bottom - 13.0);
                    let input_r = RectF::new(row_r.left + 74.0, row_r.top + 8.0, b_save.left - 8.0, row_r.bottom - 8.0);
                    d2d.fill_round_rect(input_r, 8.0, rgba(12, 12, 16, 0.90 * panel_alpha));
                    d2d.draw_round_rect(input_r, 8.0, rgba(255, 255, 255, 0.28 * panel_alpha), 1.0);
                    let lyr_text_r = RectF::new(input_r.left + 10.0, input_r.top, input_r.right - 8.0, input_r.bottom);
                    ui.lyric_edit_text_rect = lyr_text_r;
                    draw_editable_text(
                        d2d,
                        &ui.editing_lyric_buf,
                        if is_en { "Enter lyric line…" } else { "Введите текст строки…" },
                        lyr_text_r,
                        FontKind::SemiBold,
                        true,
                        &mut ui.lyric_edit_cur,
                        ui.caret_blink_t,
                        rgba(255, 255, 255, panel_alpha),
                        rgba(160, 160, 175, 0.7 * panel_alpha),
                    );
                    if let Some(c) = input_r.intersect(lines_box) {
                        ui.hit_zones.push((8400 + i as u64, c, HitAction::LyricEditBox));
                    }
                    let hs = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8200 + i as u64, b_save.contains(mx, my));
                    let hc = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8300 + i as u64, b_cancel.contains(mx, my));
                    d2d.draw_button_alpha(b_save, 7.0, hs, ButtonStyle::Accent, "✓", FontKind::Badge, panel_alpha);
                    d2d.draw_button_alpha(b_cancel, 7.0, hc, ButtonStyle::Default, "", FontKind::Badge, panel_alpha);
                    d2d.draw_icon_close((b_cancel.left + b_cancel.right) * 0.5, (b_cancel.top + b_cancel.bottom) * 0.5, 4.8, rgba(240, 240, 248, panel_alpha));
                    if let Some(c) = b_save.intersect(lines_box) {
                        ui.hit_zones.push((8200 + i as u64, c, HitAction::LyricsSaveEdit));
                    }
                    if let Some(c) = b_cancel.intersect(lines_box) {
                        ui.hit_zones.push((8300 + i as u64, c, HitAction::LyricsCancelEdit));
                    }
                } else {
                    if hov_w > 0.01 && focus < 0.95 {
                        d2d.fill_round_rect(row_r, 10.0, rgba(255, 255, 255, 0.05 * hov_w * (1.0 - focus) * panel_alpha));
                    }
                    let fade_dist = (1.0 - dist * 0.10).clamp(0.42, 1.0);
                    let text_alpha = (fade_dist * (0.58 + 0.42 * focus) + hov_w * 0.25 * (1.0 - focus)).clamp(0.0, 1.0) * panel_alpha;
                    let text_rgb = lerp_color(rgb(218, 218, 228), rgb(255, 255, 255), focus);
                    let text_col = with_alpha_helper(text_rgb, text_alpha);
                    let pad_l = 16.0 + 4.0 * focus;
                    let font = if focus > 0.52 { FontKind::LyricActive } else { FontKind::LyricDim };
                    d2d.draw_text(
                        &line.text,
                        RectF::new(row_r.left + pad_l, row_r.top, row_r.right - text_right_pad, row_r.bottom),
                        font,
                        text_col,
                        HAlign::Center,
                    );
                }

                if ui.tap_sync_active {
                    let tm_lbl = match ui.tap_sync_times.get(i).copied().flatten() {
                        Some(t) => lyrics::format_lrc_timestamp(t),
                        None => "—".to_string(),
                    };
                    d2d.draw_text(
                        &tm_lbl,
                        RectF::new(row_r.right - 74.0, row_r.top, row_r.right - 10.0, row_r.bottom),
                        FontKind::Mono,
                        rgba(200, 220, 240, (0.65 + 0.30 * focus) * panel_alpha),
                        HAlign::Right,
                    );
                } else if !is_editing {
                    if let Some(t_sec) = line.time_secs {
                        if let Some(clipped) = row_r.intersect(lines_box) {
                            ui.hit_zones.push((5000 + i as u64, clipped, HitAction::SeekTo(t_sec)));
                        }
                    }
                    if hov {
                        let b_rm = RectF::new(row_r.right - 34.0, row_r.top + 13.0, row_r.right - 8.0, row_r.bottom - 13.0);
                        let b_ed = RectF::new(b_rm.left - 32.0, row_r.top + 13.0, b_rm.left - 6.0, row_r.bottom - 13.0);
                        let he = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8600 + i as u64, b_ed.contains(mx, my));
                        let hr = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9600 + i as u64, b_rm.contains(mx, my));
                        d2d.draw_button_alpha(b_ed, 7.0, he, ButtonStyle::Default, "✎", FontKind::Badge, panel_alpha);
                        d2d.draw_button_alpha(b_rm, 7.0, hr, ButtonStyle::Default, "×", FontKind::Badge, panel_alpha);
                        if let Some(ce) = b_ed.intersect(lines_box) {
                            ui.hit_zones.push((8600 + i as u64, ce, HitAction::LyricsEditLine(i)));
                        }
                        if let Some(cr) = b_rm.intersect(lines_box) {
                            ui.hit_zones.push((9600 + i as u64, cr, HitAction::LyricsDeleteLine(i)));
                        }
                    }
                }
            }
            d2d.pop_clip();
        }
    } else {
        let cy = (lbox.top + lbox.bottom) * 0.5;
        let msg_r = RectF::new(lbox.left, cy - 36.0, lbox.right, cy - 4.0);
        let empty_msg = if ui.sync_busy || !ui.sync_status.is_empty() {
            ui.sync_status.as_str()
        } else if is_en {
            "No lyrics in this song or subtitles not found"
        } else {
            "В этой песне нет слов или титры не найдены"
        };
        d2d.draw_text(empty_msg, msg_r, FontKind::Regular, with_alpha_helper(if ui.sync_busy { COLOR_TEXT } else { COLOR_MUTED }, panel_alpha), HAlign::Center);
        if ui.current_idx.is_some() {
            paint_lyrics_mode_switch(d2d, ui, lbox.left + 8.0, lbox.top + 6.0, lbox.top + 32.0, mx, my, lyr_alpha);
            let cx = (lbox.left + lbox.right) * 0.5;
            let total_w = (lbox.width() - 24.0).clamp(340.0, 532.0);
            let gap_b = 8.0;
            let bw = ((total_w - gap_b * 3.0) / 4.0).max(78.0);
            let sx = cx - (bw * 4.0 + gap_b * 3.0) * 0.5;
            let b_find = RectF::new(sx, cy + 8.0, sx + bw, cy + 40.0);
            let b_retry = RectF::new(b_find.right + gap_b, cy + 8.0, b_find.right + gap_b + bw, cy + 40.0);
            let b_auto = RectF::new(b_retry.right + gap_b, cy + 8.0, b_retry.right + gap_b + bw, cy + 40.0);
            let b_add = RectF::new(b_auto.right + gap_b, cy + 8.0, b_auto.right + gap_b + bw, cy + 40.0);
            let hf = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 790, b_find.contains(mx, my));
            let hr = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 793, b_retry.contains(mx, my));
            let ha = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 807, b_auto.contains(mx, my));
            let had = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 808, b_add.contains(mx, my));
            d2d.draw_button_alpha(b_find, 14.0, hf, ButtonStyle::Default, if is_en { "Pick manually" } else { "Подобрать вручную" }, FontKind::Badge, panel_alpha);
            d2d.draw_button_alpha(b_retry, 14.0, hr, ButtonStyle::SoftActive, if is_en { "Search again" } else { "Искать снова" }, FontKind::Badge, panel_alpha);
            let auto_lbl = if ui.sync_busy {
                if is_en { "Syncing…" } else { "Синхр…" }
            } else if is_en {
                "Auto-detect"
            } else {
                "Распознать (Авто)"
            };
            d2d.draw_button_alpha(b_auto, 14.0, ha, ButtonStyle::Accent, auto_lbl, FontKind::Badge, panel_alpha);
            d2d.draw_button_alpha(b_add, 14.0, had, ButtonStyle::SoftActive, if is_en { "+ Line" } else { "+ Строка" }, FontKind::Badge, panel_alpha);
            ui.hit_zones.push((790, b_find, HitAction::FindLyricsForCurrent));
            ui.hit_zones.push((793, b_retry, HitAction::RetryAutoLyrics));
            ui.hit_zones.push((807, b_auto, HitAction::LyricsAutoSync));
            ui.hit_zones.push((808, b_add, HitAction::LyricsAddLine));
        }
    }
}

fn dot_size_desc(sz: f32, is_en: bool) -> &'static str {
    if sz < 18.0 {
        if is_en { "Tiny" } else { "Горошина" }
    } else if sz < 26.0 {
        if is_en { "Small" } else { "Малая" }
    } else if sz < 38.0 {
        if is_en { "Medium" } else { "Средняя" }
    } else {
        if is_en { "Large" } else { "Крупная" }
    }
}

fn paint_settings_slider(
    d2d: &D2DContext,
    rect_out: &mut RectF,
    label: &str,
    label_r: RectF,
    sl_l: f32,
    sl_r: f32,
    cy: f32,
    frac: f32,
    fill_col: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F,
    active_text: bool,
    dragging: bool,
    hover_slots: &mut Vec<HoverSlot>,
    last_dt: f32,
    hover_id: u64,
    mx: f32,
    my: f32,
    alpha: f32,
) {
    d2d.draw_text(
        label,
        label_r,
        FontKind::SemiBold,
        with_alpha_helper(COLOR_TEXT, if active_text { 0.92 } else { 0.48 } * alpha),
        HAlign::Left,
    );
    let r = RectF::new(sl_l, cy - 3.0, sl_r, cy + 3.0);
    *rect_out = r;
    d2d.fill_round_rect(r, 3.0, rgba(255, 255, 255, 0.12 * alpha));
    let f = frac.clamp(0.0, 1.0);
    let kx = sl_l + (sl_r - sl_l) * f;
    if f > 0.005 {
        d2d.fill_round_rect(RectF::new(sl_l, cy - 3.0, kx, cy + 3.0), 3.0, fill_col);
    }
    let hov = dragging || RectF::new(sl_l - 4.0, cy - 10.0, sl_r + 4.0, cy + 10.0).contains(mx, my);
    let hov_w = hover_weight_slots(hover_slots, last_dt, hover_id, hov);
    d2d.fill_circle(
        kx,
        cy,
        5.2 + 1.5 * hov_w,
        rgba(255, 255, 255, if active_text { 1.0 } else { 0.55 } * alpha),
    );
}

fn paint_translucency_block(
    d2d: &D2DContext,
    ui: &mut UiState,
    card: RectF,
    top_y: f32,
    list_r: RectF,
    mx: f32,
    my: f32,
    alpha: f32,
) {
    let is_en = ui.state.language.is_en();
    d2d.draw_text(
        if is_en { "Transparency" } else { "Полупрозрачность" },
        RectF::new(card.left + 16.0, top_y, card.left + 210.0, top_y + 28.0),
        FontKind::SemiBold,
        with_alpha_helper(COLOR_TEXT, 0.92 * alpha),
        HAlign::Left,
    );
    let b_off = RectF::new(card.right - 196.0, top_y, card.right - 108.0, top_y + 28.0);
    let b_on = RectF::new(card.right - 100.0, top_y, card.right - 14.0, top_y + 28.0);
    let h_off = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 840, b_off.contains(mx, my));
    let h_on = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 841, b_on.contains(mx, my));
    d2d.draw_button_alpha(
        b_off,
        8.0,
        h_off,
        if !ui.state.translucency_enabled { ButtonStyle::Accent } else { ButtonStyle::Default },
        if is_en { "Off" } else { "Выкл" },
        FontKind::Badge,
        alpha,
    );
    d2d.draw_button_alpha(
        b_on,
        8.0,
        h_on,
        if ui.state.translucency_enabled { ButtonStyle::Accent } else { ButtonStyle::Default },
        if is_en { "On" } else { "Вкл" },
        FontKind::Badge,
        alpha,
    );
    if let Some(cb) = b_off.intersect(list_r) {
        ui.hit_zones.push((840, cb, HitAction::SetTranslucencyEnabled(false)));
    }
    if let Some(cb) = b_on.intersect(list_r) {
        ui.hit_zones.push((841, cb, HitAction::SetTranslucencyEnabled(true)));
    }

    let tr_y = top_y + 36.0;
    let tr_pct = ui.state.translucency_pct.round().clamp(0.0, 100.0);
    let tr_lbl = if is_en {
        format!("Level • {}%", tr_pct as i32)
    } else {
        format!("Уровень • {}%", tr_pct as i32)
    };
    let mut sl_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    paint_settings_slider(
        d2d,
        &mut sl_rect,
        &tr_lbl,
        RectF::new(card.left + 16.0, tr_y, card.left + 210.0, tr_y + 24.0),
        card.left + 216.0,
        card.right - 16.0,
        tr_y + 12.0,
        ui.settings_sliders_anim[3],
        rgba(250, 250, 255, if ui.state.translucency_enabled { 0.92 } else { 0.42 } * alpha),
        ui.state.translucency_enabled,
        ui.dragging_translucency,
        &mut ui.hover_slots,
        ui.last_dt,
        913,
        mx,
        my,
        alpha,
    );
    ui.translucency_slider_rect = sl_rect;

    let tr_presets: [(f32, &str); 5] = [(0.0, "0%"), (25.0, "25%"), (50.0, "50%"), (75.0, "75%"), (100.0, "100%")];
    let tp_y = tr_y + 28.0;
    let tp_gap = 8.0;
    let tp_w = ((card.width() - 32.0 - tp_gap * 4.0) / 5.0).max(52.0);
    for (ti, (tval, tlabel)) in tr_presets.iter().enumerate() {
        let tx = card.left + 16.0 + ti as f32 * (tp_w + tp_gap);
        let tr = RectF::new(tx, tp_y, tx + tp_w, tp_y + 24.0);
        let active = ui.state.translucency_enabled && (tr_pct - *tval).abs() < 2.0;
        let ht = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 842 + ti as u64, tr.contains(mx, my));
        d2d.draw_button_alpha(tr, 12.0, ht, if active { ButtonStyle::Accent } else { ButtonStyle::Default }, tlabel, FontKind::Badge, alpha);
        if let Some(cb) = tr.intersect(list_r) {
            ui.hit_zones.push((842 + ti as u64, cb, HitAction::SetTranslucencyPct(*tval)));
        }
    }
}

fn paint_settings_preview_card(
    d2d: &D2DContext,
    ui: &mut UiState,
    top_y: f32,
    list_r: RectF,
    force_dot_mode: bool,
    mx: f32,
    my: f32,
    alpha: f32,
) -> RectF {
    let card_h = 496.0;
    let c2 = RectF::new(list_r.left, top_y, list_r.right, top_y + card_h);
    let (c2_top, c2_bot) = ui.tint_card_grad(rgba(20, 20, 26, 0.96 * alpha), rgba(12, 12, 16, 0.96 * alpha));
    d2d.draw_card(
        c2,
        14.0,
        c2_top,
        c2_bot,
        rgba(255, 255, 255, 0.12 * alpha),
        with_alpha_helper(COLOR_HIGHLIGHT, alpha),
    );
    let is_en = ui.state.language.is_en();
    let title_lbl = if force_dot_mode {
        if is_en { "Dot preview • 1:1 actual size" } else { "Предпросмотр точки • 1:1 реальный размер" }
    } else if is_en {
        "Pill preview • 1:1 actual size"
    } else {
        "Предпросмотр пилюли • 1:1 реальный размер"
    };
    d2d.draw_text(
        title_lbl,
        RectF::new(c2.left + 16.0, c2.top + 11.0, c2.right - 140.0, c2.top + 37.0),
        FontKind::Bold,
        with_alpha_helper(COLOR_TEXT, alpha),
        HAlign::Left,
    );

    let b_exp = RectF::new(c2.right - 124.0, c2.top + 10.0, c2.right - 14.0, c2.top + 38.0);
    let he = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 820, b_exp.contains(mx, my));
    let exp_lbl = if ui.preview_expanded {
        if is_en { "Collapse" } else { "Свернуть" }
    } else if is_en {
        "Expand"
    } else {
        "Раскрыть"
    };
    d2d.draw_button_alpha(
        b_exp,
        8.0,
        he,
        ButtonStyle::Default,
        exp_lbl,
        FontKind::Badge,
        alpha,
    );
    if let Some(cb) = b_exp.intersect(list_r) {
        ui.hit_zones.push((820, cb, HitAction::TogglePreviewExpand));
    }

    let stage = RectF::new(c2.left + 12.0, c2.top + 46.0, c2.right - 12.0, c2.top + 468.0);
    d2d.fill_round_rect(stage, 12.0, rgba(9, 9, 12, 0.95 * alpha));
    d2d.draw_round_rect(stage, 12.0, rgba(255, 255, 255, 0.08 * alpha), 1.0);

    d2d.push_clip(stage);
    let mut gx = stage.left + 32.0;
    while gx < stage.right - 10.0 {
        let mut gy = stage.top + 32.0;
        while gy < stage.bottom - 10.0 {
            d2d.fill_circle(gx, gy, 1.0, rgba(255, 255, 255, 0.06 * alpha));
            gy += 32.0;
        }
        gx += 32.0;
    }

    let mut snap = ui.build_pill_snapshot();
    if !force_dot_mode && !ui.preview_expanded && !ui.preview_cur_subtitle.is_empty() {
        snap.subtitle = ui.preview_cur_subtitle.clone();
    }
    let book_covs: [Option<&ID2D1Bitmap>; 5] = [
        snap.book_tracks.get(0).and_then(|(idx, _)| ui.tracks.get(*idx)).and_then(|t| ui.thumb_cache.get(&t.path)).and_then(|o| o.as_ref()),
        snap.book_tracks.get(1).and_then(|(idx, _)| ui.tracks.get(*idx)).and_then(|t| ui.thumb_cache.get(&t.path)).and_then(|o| o.as_ref()),
        snap.book_tracks.get(2).and_then(|(idx, _)| ui.tracks.get(*idx)).and_then(|t| ui.thumb_cache.get(&t.path)).and_then(|o| o.as_ref()),
        snap.book_tracks.get(3).and_then(|(idx, _)| ui.tracks.get(*idx)).and_then(|t| ui.thumb_cache.get(&t.path)).and_then(|o| o.as_ref()),
        snap.book_tracks.get(4).and_then(|(idx, _)| ui.tracks.get(*idx)).and_then(|t| ui.thumb_cache.get(&t.path)).and_then(|o| o.as_ref()),
    ];
    let stage_cx = (stage.left + stage.right) * 0.5;
    let stage_cy = (stage.top + stage.bottom) * 0.5;
    let pad_h = if force_dot_mode && !ui.preview_expanded { 6.0 } else { 0.0 };
    let prev_hov = stage.contains(mx, my)
        && RectF::new(
            ui.preview_body_rect.left - pad_h,
            ui.preview_body_rect.top - pad_h,
            ui.preview_body_rect.right + pad_h,
            ui.preview_body_rect.bottom + pad_h,
        )
        .contains(mx, my);
    let preview_op_mul = if ui.state.translucency_enabled {
        (1.0 - ui.state.translucency_pct.clamp(0.0, 100.0) / 100.0).clamp(0.05, 1.0)
    } else {
        1.0
    };
    let dot_sz = ui.state.pill_dot_size.clamp(12.0, 56.0);

    let out = render_pill_card(
        d2d,
        &PillRenderInput {
            snap: &snap,
            cover_bmp: ui.cover_bmp.as_ref(),
            aura_circle_bmp: ui.aura_circle_bmp.as_ref(),
            aura_rect_bmp: ui.aura_rect_bmp.as_ref(),
            center_x: stage_cx,
            center_y: stage_cy,
            slide_t: 1.0,
            expand_t: ui.preview_expand_t,
            orient_t: ui.preview_orient_t,
            dot_mode: force_dot_mode,
            dot_size: dot_sz,
            compact_w: ui.state.pill_compact_w,
            compact_h: ui.state.pill_compact_h,
            compact_big_lyrics: ui.state.pill_compact_big_lyrics,
            compact_eq_mode: ui.state.pill_compact_eq_mode,
            lyric_swap_t: ui.preview_lyric_swap_t,
            light_fill: ui.state.pill_light_fill,
            light_fill_mode: ui.state.pill_light_fill_mode,
            smooth_subtitles: ui.state.pill_smooth_subtitles,
            subtitle_dir: ui.state.pill_subtitle_dir,
            prev_subtitle: &ui.preview_prev_subtitle,
            subtitle_slide_t: ui.preview_sub_slide_t,
            seek_step_secs: ui.state.seek_step_secs,
            dot_tap_flash: ui.preview_dot_tap_flash,
            dot_pulse_level: ui.state.pill_dot_pulse_level,
            dot_pulse_style: ui.state.pill_dot_pulse_style,
            pulse_sharpness: if ui.state.pulse_sharp_enabled {
                ui.state.pulse_sharpness.clamp(0.0, 1.0)
            } else {
                0.0
            },
            pulse_phase: ui.dot_pulse_phase,
            opacity_mul: preview_op_mul,
            is_preview: true,
            custom_bg_bmp: ui.custom_bg_bmp.as_ref(),
            book_t: ui.preview_book_t,
            book_covers: book_covs,
            book_side_left: false,
            book_hover: [
                snap.book_tracks.get(0).and_then(|(i, _)| ui.preview_book_hover_map.get(i).copied()).unwrap_or(0.0),
                snap.book_tracks.get(1).and_then(|(i, _)| ui.preview_book_hover_map.get(i).copied()).unwrap_or(0.0),
                snap.book_tracks.get(2).and_then(|(i, _)| ui.preview_book_hover_map.get(i).copied()).unwrap_or(0.0),
                snap.book_tracks.get(3).and_then(|(i, _)| ui.preview_book_hover_map.get(i).copied()).unwrap_or(0.0),
                snap.book_tracks.get(4).and_then(|(i, _)| ui.preview_book_hover_map.get(i).copied()).unwrap_or(0.0),
            ],
            book_scroll_frac: snap.book_scroll_frac,
            mx,
            my,
            hovered: prev_hov,
        },
    );
    ui.preview_body_rect = out.body;
    ui.preview_seek_rect = out.seek_rect;
    ui.preview_vol_rect = out.vol_rect;
    ui.preview_seek_vertical = out.seek_vertical;
    ui.preview_hit_zones = out.hit_zones;
    ui.preview_book_card_rects = out.book_card_rects;

    let (cur_pw, cur_ph, _) = pill_dimensions(
        ui.preview_expand_t,
        ui.preview_orient_t,
        force_dot_mode,
        dot_sz,
        ui.state.pill_compact_w,
        ui.state.pill_compact_h,
    );
    let dim_txt = format!("{} × {} px", cur_pw.round() as i32, cur_ph.round() as i32);
    d2d.draw_text(
        &dim_txt,
        RectF::new(stage.left + 12.0, stage.bottom - 24.0, stage.left + 160.0, stage.bottom - 6.0),
        FontKind::Mono,
        rgba(170, 170, 184, 0.8 * alpha),
        HAlign::Left,
    );
    d2d.pop_clip();

    d2d.draw_text(
        if is_en {
            "Click — expand/collapse • Click cover — track book • Scroll — browse"
        } else {
            "Клик — раскрыть/свернуть • Клик по обложке — книжка треков • Колёсико — листать"
        },
        RectF::new(c2.left + 14.0, c2.top + 471.0, c2.right - 14.0, c2.bottom - 4.0),
        FontKind::Small,
        with_alpha_helper(COLOR_MUTED, 0.85 * alpha),
        HAlign::Center,
    );
    c2
}

fn paint_settings_panel(
    d2d: &D2DContext,
    ui: &mut UiState,
    mx: f32,
    my: f32,
    view_h: f32,
    alpha: f32,
) {
    let list_r = ui.list_rect;
    let zero_r = RectF::new(0.0, 0.0, 0.0, 0.0);
    ui.dot_size_slider_rect = zero_r;
    ui.seek_step_slider_rect = zero_r;
    ui.crossfade_slider_rect = zero_r;
    ui.translucency_slider_rect = zero_r;
    ui.dot_pulse_slider_rect = zero_r;
    ui.pulse_sharp_slider_rect = zero_r;
    ui.title_intro_slider_rect = zero_r;
    ui.light_fill_slider_rect = zero_r;
    ui.compact_w_slider_rect = zero_r;
    ui.compact_h_slider_rect = zero_r;
    ui.bg_dim_slider_rect = zero_r;
    ui.bg_intensity_slider_rect = zero_r;
    ui.bg_blur_slider_rect = zero_r;
    ui.bg_fill_main_slider_rect = zero_r;
    ui.bg_fill_pill_c_slider_rect = zero_r;
    ui.bg_fill_pill_e_slider_rect = zero_r;
    ui.bg_fill_vpill_c_slider_rect = zero_r;
    ui.bg_fill_vpill_e_slider_rect = zero_r;
    ui.eq_intensity_slider_rect = zero_r;
    ui.eq_preview_rect = zero_r;
    ui.preview_body_rect = zero_r;
    ui.preview_seek_rect = zero_r;
    ui.preview_vol_rect = zero_r;
    ui.preview_hit_zones.clear();
    ui.preview_book_card_rects = [None; 5];

    let is_en = ui.state.language.is_en();
    let rooms_h = 44.0;
    let gap = 12.0;
    let eq_card_h = if ui.state.eq_color_mode == EqColorMode::CustomBrush { 318.0 } else { 270.0 };
    let content_h = match ui.settings_room {
        SettingsRoom::Pill => rooms_h + gap + 612.0 + gap + 496.0,
        SettingsRoom::Dot => rooms_h + gap + 546.0 + gap + 496.0,
        SettingsRoom::Playback => rooms_h + gap + 162.0 + gap + 148.0 + gap + 184.0 + gap + 106.0 + gap + 104.0 + gap + 122.0,
        SettingsRoom::Customization => rooms_h + gap + 330.0 + gap + 286.0 + gap + 174.0 + gap + eq_card_h,
    };

    ui.max_scroll = (content_h - view_h).max(0.0);
    ui.scroll_target = ui.scroll_target.clamp(0.0, ui.max_scroll);
    ui.scroll_cur = ui.scroll_cur.clamp(0.0, ui.max_scroll);

    let y0 = list_r.top - ui.scroll_cur;

    // Навигация по 4 комнатам настроек
    let bar_r = RectF::new(list_r.left, y0, list_r.right, y0 + rooms_h);
    let (bar_top, bar_bot) = ui.tint_card_grad(rgba(22, 22, 28, 0.96 * alpha), rgba(14, 14, 18, 0.96 * alpha));
    d2d.draw_card(
        bar_r,
        12.0,
        bar_top,
        bar_bot,
        rgba(255, 255, 255, 0.12 * alpha),
        with_alpha_helper(COLOR_HIGHLIGHT, alpha),
    );
    let rooms = if is_en {
        [
            (SettingsRoom::Pill, "Standard Pill", !ui.state.pill_dot_mode, 795u64),
            (SettingsRoom::Dot, "Dot Mode", ui.state.pill_dot_mode, 796u64),
            (SettingsRoom::Playback, "Audio & General", false, 797u64),
            (SettingsRoom::Customization, "Customization", false, 798u64),
        ]
    } else {
        [
            (SettingsRoom::Pill, "Обычная пилюля", !ui.state.pill_dot_mode, 795u64),
            (SettingsRoom::Dot, "Режим точки", ui.state.pill_dot_mode, 796u64),
            (SettingsRoom::Playback, "Звук и общее", false, 797u64),
            (SettingsRoom::Customization, "Кастомизация", false, 798u64),
        ]
    };
    let r_gap = 6.0;
    let r_w = ((bar_r.width() - 16.0 - r_gap * 3.0) / 4.0).max(80.0);
    let room_anim = ui.settings_room_anim.clamp(0.0, 3.0);
    let mut room_rects = [RectF::new(0.0, 0.0, 0.0, 0.0); 4];
    let mut room_hovers = [0.0f32; 4];
    for (ri, &(_room, _label, _is_live_active, hit_id)) in rooms.iter().enumerate() {
        let rx = bar_r.left + 8.0 + ri as f32 * (r_w + r_gap);
        let rr = RectF::new(rx, bar_r.top + 6.0, rx + r_w, bar_r.bottom - 6.0);
        room_rects[ri] = rr;
        let hr = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, hit_id, rr.contains(mx, my));
        room_hovers[ri] = hr;
        let act_w = (1.0 - (room_anim - ri as f32).abs()).clamp(0.0, 1.0);
        if hr > 0.01 && act_w < 0.95 {
            d2d.fill_round_rect(rr, 9.0, rgba(255, 255, 255, 0.07 * hr * (1.0 - act_w) * alpha));
        }
    }
    let glider_x = bar_r.left + 8.0 + room_anim * (r_w + r_gap);
    let glider_r = RectF::new(glider_x, bar_r.top + 6.0, glider_x + r_w, bar_r.bottom - 6.0);
    d2d.fill_round_rect(glider_r, 9.0, rgba(244, 246, 252, 0.96 * alpha));
    for (ri, &(room, label, is_live_active, hit_id)) in rooms.iter().enumerate() {
        let rr = room_rects[ri];
        let act_w = (1.0 - (room_anim - ri as f32).abs()).clamp(0.0, 1.0);
        let full_lbl = if is_live_active {
            format!("●  {label}")
        } else {
            label.to_string()
        };
        let col = with_alpha_helper(lerp_color(COLOR_MUTED, rgb(9, 9, 11), act_w), alpha);
        d2d.draw_text(&full_lbl, rr, FontKind::SemiBold, col, HAlign::Center);
        if let Some(cb) = rr.intersect(list_r) {
            ui.hit_zones.push((hit_id, cb, HitAction::SetSettingsRoom(room)));
        }
    }

    let [er, eg, eb] = ui.cover_edge_rgb;
    let rt = ui.settings_room_fade.clamp(0.0, 1.0);
    let r_ease = 1.0 - (1.0 - rt).powi(4);
    let room_alpha = alpha * r_ease;
    let slide_x = ui.settings_room_dir * (1.0 - r_ease) * 24.0;
    let slide_y = (1.0 - r_ease) * 8.0;
    let sl_anim = ui.settings_sliders_anim;

    match ui.settings_room {
        SettingsRoom::Pill => {
            let cp_top = bar_r.bottom + gap + slide_y;
            let cp = RectF::new(list_r.left + slide_x, cp_top, list_r.right + slide_x, cp_top + 612.0);
            let (ct, cb) = ui.tint_card_grad(rgba(24, 24, 30, 0.96 * room_alpha), rgba(14, 14, 18, 0.96 * room_alpha));
            d2d.draw_card(
                cp,
                14.0,
                ct,
                cb,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(
                if is_en { "Pill Room (Drop) • Look & Lyrics" } else { "Комната пилюли (капля) • Вид и титры" },
                RectF::new(cp.left + 16.0, cp.top + 11.0, cp.right - 340.0, cp.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );

            let b_use_pill = RectF::new(cp.right - 332.0, cp.top + 10.0, cp.right - 196.0, cp.top + 38.0);
            let h_up = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 801, b_use_pill.contains(mx, my));
            let pill_state_lbl = if !ui.state.pill_dot_mode {
                if is_en { "✓ Active on screen" } else { "✓ Активна на экране" }
            } else if is_en {
                "Enable Pill"
            } else {
                "Включить пилюлю"
            };
            d2d.draw_button_alpha(
                b_use_pill,
                8.0,
                h_up,
                if !ui.state.pill_dot_mode { ButtonStyle::Accent } else { ButtonStyle::Default },
                pill_state_lbl,
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_use_pill.intersect(list_r) {
                ui.hit_zones.push((801, cb, HitAction::SetPillDotMode(false)));
            }

            let b_launch = RectF::new(cp.right - 188.0, cp.top + 10.0, cp.right - 14.0, cp.top + 38.0);
            let hl = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 800, b_launch.contains(mx, my));
            d2d.draw_button_alpha(b_launch, 8.0, hl, ButtonStyle::SoftActive, if is_en { "Test on screen ↗" } else { "Проверить на экране ↗" }, FontKind::Badge, room_alpha);
            if let Some(cb) = b_launch.intersect(list_r) {
                ui.hit_zones.push((800, cb, HitAction::LaunchFloatingPill));
            }
            d2d.draw_line((cp.left + 14.0, cp.top + 46.0), (cp.right - 14.0, cp.top + 46.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            // 1. Дизайн при раскрытии
            let r1_y = cp.top + 56.0;
            d2d.draw_text(if is_en { "Click layout" } else { "Дизайн при клике" }, RectF::new(cp.left + 16.0, r1_y, cp.left + 210.0, r1_y + 30.0), FontKind::SemiBold, with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha), HAlign::Left);
            let b_hor = RectF::new(cp.right - 284.0, r1_y, cp.right - 148.0, r1_y + 30.0);
            let b_ver = RectF::new(cp.right - 140.0, r1_y, cp.right - 14.0, r1_y + 30.0);
            let hh = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 803, b_hor.contains(mx, my));
            let hv = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 804, b_ver.contains(mx, my));
            d2d.draw_button_alpha(b_hor, 8.0, hh, if !ui.state.pill_vertical { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Horizontal" } else { "Горизонтальный" }, FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(b_ver, 8.0, hv, if ui.state.pill_vertical { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Vertical" } else { "Вертикальный" }, FontKind::Badge, room_alpha);
            if let Some(cb) = b_hor.intersect(list_r) { ui.hit_zones.push((803, cb, HitAction::SetPillVertical(false))); }
            if let Some(cb) = b_ver.intersect(list_r) { ui.hit_zones.push((804, cb, HitAction::SetPillVertical(true))); }

            // 2. Текст + Повтор интро
            let r2_y = cp.top + 96.0;
            let tight_r2 = cp.width() < 540.0;
            let w_rep = if tight_r2 { 64.0 } else { 74.0 };
            let w_eq = if tight_r2 { 78.0 } else { 98.0 };
            let w_bl_on = if tight_r2 { 92.0 } else { 116.0 };
            let w_bl_off = if tight_r2 { 68.0 } else { 78.0 };
            let b_rep = RectF::new(cp.right - 14.0 - w_rep, r2_y, cp.right - 14.0, r2_y + 30.0);
            let b_eq = RectF::new(b_rep.left - 5.0 - w_eq, r2_y, b_rep.left - 5.0, r2_y + 30.0);
            let b_bl_on = RectF::new(b_eq.left - 5.0 - w_bl_on, r2_y, b_eq.left - 5.0, r2_y + 30.0);
            let b_bl_off = RectF::new(b_bl_on.left - 5.0 - w_bl_off, r2_y, b_bl_on.left - 5.0, r2_y + 30.0);
            d2d.draw_text(
                if is_en { "Pill text" } else { "Текст в пилюле" },
                RectF::new(cp.left + 16.0, r2_y, (b_bl_off.left - 8.0).max(cp.left + 84.0), r2_y + 30.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                HAlign::Left,
            );
            let intro_active = ui.state.pill_compact_big_lyrics || ui.state.pill_compact_eq_mode;
            let hboff = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 861, b_bl_off.contains(mx, my));
            let hbon = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 862, b_bl_on.contains(mx, my));
            let heq = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 863, b_eq.contains(mx, my));
            let hrep = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 860, b_rep.contains(mx, my));
            d2d.draw_button_alpha(b_bl_off, 8.0, hboff, if !intro_active { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Standard" } else { "Обычный" }, FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(b_bl_on, 8.0, hbon, if ui.state.pill_compact_big_lyrics && !ui.state.pill_compact_eq_mode { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Title → Lyrics" } else { "Назв. → Титры" }, FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(b_eq, 8.0, heq, if ui.state.pill_compact_eq_mode { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Title → EQ" } else { "Назв. → EQ" }, FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(b_rep, 8.0, hrep, ButtonStyle::SoftActive, if is_en { "↻ Intro" } else { "↻ Интро" }, FontKind::Badge, room_alpha);
            if let Some(cb) = b_bl_off.intersect(list_r) { ui.hit_zones.push((861, cb, HitAction::SetPillCompactBigLyrics(false))); }
            if let Some(cb) = b_bl_on.intersect(list_r) { ui.hit_zones.push((862, cb, HitAction::SetPillCompactBigLyrics(true))); }
            if let Some(cb) = b_eq.intersect(list_r) { ui.hit_zones.push((863, cb, HitAction::SetPillCompactEqMode(true))); }
            if let Some(cb) = b_rep.intersect(list_r) { ui.hit_zones.push((860, cb, HitAction::ReplayPreviewIntro)); }

            // 2b. Цвет эквалайзера в пилюле
            let r2b_y = cp.top + 134.0;
            let b_eqc_cov = RectF::new(cp.right - 132.0, r2b_y, cp.right - 14.0, r2b_y + 28.0);
            let b_eqc_mono = RectF::new(cp.right - 252.0, r2b_y, cp.right - 138.0, r2b_y + 28.0);
            d2d.draw_text(
                if is_en { "Pill equalizer color" } else { "Цвет эквалайзера в пилюле" },
                RectF::new(cp.left + 16.0, r2b_y, (b_eqc_mono.left - 8.0).max(cp.left + 140.0), r2b_y + 28.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                HAlign::Left,
            );
            let hecm = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 868, b_eqc_mono.contains(mx, my));
            let hecc = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 869, b_eqc_cov.contains(mx, my));
            d2d.draw_button_alpha(
                b_eqc_mono,
                8.0,
                hecm,
                if !ui.state.pill_eq_cover_color { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Monochrome" } else { "Монохром" },
                FontKind::Badge,
                room_alpha,
            );
            d2d.draw_button_alpha(
                b_eqc_cov,
                8.0,
                hecc,
                if ui.state.pill_eq_cover_color { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Cover Match" } else { "Под обложку" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_eqc_mono.intersect(list_r) { ui.hit_zones.push((868, cb, HitAction::SetPillEqCoverColor(false))); }
            if let Some(cb) = b_eqc_cov.intersect(list_r) { ui.hit_zones.push((869, cb, HitAction::SetPillEqCoverColor(true))); }

            // 3. Показ названия (слайдер + пресеты)
            let r3_y = cp.top + 174.0;
            let intro_s = ui.state.pill_title_intro_secs.clamp(1.0, 6.0);
            let intro_lbl = if is_en {
                format!("Title duration • {:.1} s", intro_s)
            } else {
                format!("Показ названия • {:.1} с", intro_s)
            };
            let mut isl_rect = zero_r;
            paint_settings_slider(
                d2d,
                &mut isl_rect,
                &intro_lbl,
                RectF::new(cp.left + 16.0, r3_y, cp.left + 210.0, r3_y + 24.0),
                cp.left + 216.0,
                cp.right - 16.0,
                r3_y + 12.0,
                sl_anim[6],
                rgba(250, 250, 255, if intro_active { 0.92 } else { 0.42 } * room_alpha),
                intro_active,
                ui.dragging_title_intro,
                &mut ui.hover_slots,
                ui.last_dt,
                916,
                mx,
                my,
                room_alpha,
            );
            ui.title_intro_slider_rect = isl_rect;
            let ip_y = cp.top + 202.0;
            let ip_gap = 8.0;
            let ip_w = ((cp.width() - 32.0 - ip_gap * 3.0) / 4.0).max(66.0);
            let intro_presets = if is_en {
                [(2.0f32, "2 s"), (3.0, "3 s"), (4.0, "4 s"), (5.0, "5 s")]
            } else {
                [(2.0f32, "2 с"), (3.0, "3 с"), (4.0, "4 с"), (5.0, "5 с")]
            };
            for (ii, (ival, ilabel)) in intro_presets.iter().enumerate() {
                let ix = cp.left + 16.0 + ii as f32 * (ip_w + ip_gap);
                let ir = RectF::new(ix, ip_y, ix + ip_w, ip_y + 24.0);
                let active = intro_active && (intro_s - *ival).abs() < 0.25;
                let hi = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 864 + ii as u64, ir.contains(mx, my));
                d2d.draw_button_alpha(ir, 12.0, hi, if active { ButtonStyle::Accent } else { ButtonStyle::Default }, ilabel, FontKind::Badge, room_alpha);
                if let Some(cb) = ir.intersect(list_r) { ui.hit_zones.push((864 + ii as u64, cb, HitAction::SetPillTitleIntroSecs(*ival))); }
            }

            // 4. Плавные субтитры (плавная смена титров)
            let r4_y = cp.top + 238.0;
            d2d.draw_text(if is_en { "Smooth Subtitles (line slide)" } else { "Плавные субтитры (сдвиг строк)" }, RectF::new(cp.left + 16.0, r4_y, (cp.right - 304.0).max(cp.left + 160.0), r4_y + 28.0), FontKind::SemiBold, with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha), HAlign::Left);
            let bs_off = RectF::new(cp.right - 296.0, r4_y, cp.right - 206.0, r4_y + 28.0);
            let bs_up = RectF::new(cp.right - 198.0, r4_y, cp.right - 108.0, r4_y + 28.0);
            let bs_dn = RectF::new(cp.right - 100.0, r4_y, cp.right - 14.0, r4_y + 28.0);
            let hso = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 890, bs_off.contains(mx, my));
            let hsu = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 891, bs_up.contains(mx, my));
            let hsd = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 892, bs_dn.contains(mx, my));
            d2d.draw_button_alpha(bs_off, 8.0, hso, if !ui.state.pill_smooth_subtitles { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Off" } else { "Выкл" }, FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(bs_up, 8.0, hsu, if ui.state.pill_smooth_subtitles && ui.state.pill_subtitle_dir == 0 { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Up ↑" } else { "Вверх ↑" }, FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(bs_dn, 8.0, hsd, if ui.state.pill_smooth_subtitles && ui.state.pill_subtitle_dir == 1 { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Down ↓" } else { "Вниз ↓" }, FontKind::Badge, room_alpha);
            if let Some(cb) = bs_off.intersect(list_r) { ui.hit_zones.push((890, cb, HitAction::SetPillSmoothSubtitles(false))); }
            if let Some(cb) = bs_up.intersect(list_r) { ui.hit_zones.push((891, cb, HitAction::SetPillSubtitleDir(0))); }
            if let Some(cb) = bs_dn.intersect(list_r) { ui.hit_zones.push((892, cb, HitAction::SetPillSubtitleDir(1))); }

            // 5. Заполнение светом обложки
            let r5_y = cp.top + 278.0;
            let lf_val = ui.state.pill_light_fill.clamp(0.0, 1.0);
            let lf_lbl = if is_en {
                format!("Light fill • {}%", (lf_val * 100.0).round() as i32)
            } else {
                format!("Заполнение светом • {}%", (lf_val * 100.0).round() as i32)
            };
            let mut lsl_rect = zero_r;
            paint_settings_slider(
                d2d,
                &mut lsl_rect,
                &lf_lbl,
                RectF::new(cp.left + 16.0, r5_y, cp.left + 210.0, r5_y + 24.0),
                cp.left + 216.0,
                cp.right - 16.0,
                r5_y + 12.0,
                sl_anim[7],
                rgba(er, eg, eb, 0.95 * room_alpha),
                true,
                ui.dragging_light_fill,
                &mut ui.hover_slots,
                ui.last_dt,
                917,
                mx,
                my,
                room_alpha,
            );
            ui.light_fill_slider_rect = lsl_rect;
            let lp_y = cp.top + 306.0;
            let light_presets = if is_en {
                [(0.0f32, "Edge only"), (0.35, "35%"), (0.65, "65%"), (1.0, "100% light")]
            } else {
                [(0.0f32, "Только край"), (0.35, "35%"), (0.65, "65%"), (1.0, "100% свет")]
            };
            for (li, (lval, llabel)) in light_presets.iter().enumerate() {
                let lx = cp.left + 16.0 + li as f32 * (ip_w + ip_gap);
                let lr = RectF::new(lx, lp_y, lx + ip_w, lp_y + 24.0);
                let active = (lf_val - *lval).abs() < 0.05;
                let hlp = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 870 + li as u64, lr.contains(mx, my));
                d2d.draw_button_alpha(lr, 12.0, hlp, if active { ButtonStyle::Accent } else { ButtonStyle::Default }, llabel, FontKind::Badge, room_alpha);
                if let Some(cb) = lr.intersect(list_r) { ui.hit_zones.push((870 + li as u64, cb, HitAction::SetPillLightFill(*lval))); }
            }

            // 6. Вариант положения света (6 кнопок в один ряд)
            let r6_y = cp.top + 342.0;
            let lm_gap = 6.0;
            let lm_w = ((cp.width() - 32.0 - lm_gap * 5.0) / 6.0).max(60.0);
            let light_modes: [(LightFillMode, &str, u64); 6] = if is_en {
                [
                    (LightFillMode::Left, "Left", 893),
                    (LightFillMode::Right, "Right", 894),
                    (LightFillMode::Sides, "Sides", 895),
                    (LightFillMode::Top, "Top", 896),
                    (LightFillMode::Bottom, "Bottom", 897),
                    (LightFillMode::TopBottom, "Top+Bot", 898),
                ]
            } else {
                [
                    (LightFillMode::Left, "Слева", 893),
                    (LightFillMode::Right, "Справа", 894),
                    (LightFillMode::Sides, "По бокам", 895),
                    (LightFillMode::Top, "Сверху", 896),
                    (LightFillMode::Bottom, "Снизу", 897),
                    (LightFillMode::TopBottom, "Верх+Низ", 898),
                ]
            };
            for (mi, &(m_val, m_lbl, hit_id)) in light_modes.iter().enumerate() {
                let lmx = cp.left + 16.0 + mi as f32 * (lm_w + lm_gap);
                let lmr = RectF::new(lmx, r6_y, lmx + lm_w, r6_y + 28.0);
                let hm = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, hit_id, lmr.contains(mx, my));
                let active = ui.state.pill_light_fill_mode == m_val;
                d2d.draw_button_alpha(lmr, 8.0, hm, if active { ButtonStyle::Accent } else { ButtonStyle::Default }, m_lbl, FontKind::Badge, room_alpha);
                if let Some(cb) = lmr.intersect(list_r) { ui.hit_zones.push((hit_id, cb, HitAction::SetPillLightFillMode(m_val))); }
            }

            // 7. Длина пилюли (240..500 px)
            let r7_y = cp.top + 382.0;
            let cw_val = ui.state.pill_compact_w.clamp(240.0, 500.0);
            let cw_lbl = if is_en {
                format!("Pill width • {} px", cw_val.round() as i32)
            } else {
                format!("Длина пилюли • {} px", cw_val.round() as i32)
            };
            let mut cwsl_rect = zero_r;
            paint_settings_slider(
                d2d,
                &mut cwsl_rect,
                &cw_lbl,
                RectF::new(cp.left + 16.0, r7_y, cp.left + 210.0, r7_y + 24.0),
                cp.left + 216.0,
                cp.right - 16.0,
                r7_y + 12.0,
                sl_anim[8],
                rgba(250, 250, 255, 0.92 * room_alpha),
                true,
                ui.dragging_compact_w,
                &mut ui.hover_slots,
                ui.last_dt,
                918,
                mx,
                my,
                room_alpha,
            );
            ui.compact_w_slider_rect = cwsl_rect;
            let cwp_y = cp.top + 410.0;
            let w_presets = if is_en {
                [(280.0f32, "Comp. 280"), (382.0, "Std. 382"), (440.0, "Wide 440"), (500.0, "Max 500")]
            } else {
                [(280.0f32, "Комп. 280"), (382.0, "Станд. 382"), (440.0, "Шир. 440"), (500.0, "Макс. 500")]
            };
            for (wi, (wval, wlabel)) in w_presets.iter().enumerate() {
                let wx = cp.left + 16.0 + wi as f32 * (ip_w + ip_gap);
                let wr = RectF::new(wx, cwp_y, wx + ip_w, cwp_y + 24.0);
                let active = (cw_val - *wval).abs() < 6.0;
                let hwp = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 876 + wi as u64, wr.contains(mx, my));
                d2d.draw_button_alpha(wr, 12.0, hwp, if active { ButtonStyle::Accent } else { ButtonStyle::Default }, wlabel, FontKind::Badge, room_alpha);
                if let Some(cb) = wr.intersect(list_r) { ui.hit_zones.push((876 + wi as u64, cb, HitAction::SetPillCompactW(*wval))); }
            }

            // 8. Высота пилюли (42..80 px)
            let r8_y = cp.top + 446.0;
            let ch_val = ui.state.pill_compact_h.clamp(42.0, 80.0);
            let ch_lbl = if is_en {
                format!("Pill height • {} px", ch_val.round() as i32)
            } else {
                format!("Высота пилюли • {} px", ch_val.round() as i32)
            };
            let mut chsl_rect = zero_r;
            paint_settings_slider(
                d2d,
                &mut chsl_rect,
                &ch_lbl,
                RectF::new(cp.left + 16.0, r8_y, cp.left + 210.0, r8_y + 24.0),
                cp.left + 216.0,
                cp.right - 16.0,
                r8_y + 12.0,
                sl_anim[9],
                rgba(250, 250, 255, 0.92 * room_alpha),
                true,
                ui.dragging_compact_h,
                &mut ui.hover_slots,
                ui.last_dt,
                919,
                mx,
                my,
                room_alpha,
            );
            ui.compact_h_slider_rect = chsl_rect;
            let chp_y = cp.top + 474.0;
            let h_presets = if is_en {
                [(44.0f32, "Slim 44"), (52.0, "Std. 52"), (64.0, "Med. 64"), (76.0, "Tall 76")]
            } else {
                [(44.0f32, "Узкая 44"), (52.0, "Станд. 52"), (64.0, "Сред. 64"), (76.0, "Крупн. 76")]
            };
            for (hi_idx, (hval, hlabel)) in h_presets.iter().enumerate() {
                let hx = cp.left + 16.0 + hi_idx as f32 * (ip_w + ip_gap);
                let hrb = RectF::new(hx, chp_y, hx + ip_w, chp_y + 24.0);
                let active = (ch_val - *hval).abs() < 2.5;
                let hhp = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 882 + hi_idx as u64, hrb.contains(mx, my));
                d2d.draw_button_alpha(hrb, 12.0, hhp, if active { ButtonStyle::Accent } else { ButtonStyle::Default }, hlabel, FontKind::Badge, room_alpha);
                if let Some(cb) = hrb.intersect(list_r) { ui.hit_zones.push((882 + hi_idx as u64, cb, HitAction::SetPillCompactH(*hval))); }
            }

            // 9. Полупрозрачность
            paint_translucency_block(d2d, ui, cp, cp.top + 512.0, list_r, mx, my, room_alpha);

            // Живой предпросмотр Пилюли
            paint_settings_preview_card(d2d, ui, cp.bottom + gap, list_r, false, mx, my, room_alpha);
        }

        SettingsRoom::Dot => {
            let cd_top = bar_r.bottom + gap + slide_y;
            let cd = RectF::new(list_r.left + slide_x, cd_top, list_r.right + slide_x, cd_top + 546.0);
            let (ct, cb) = ui.tint_card_grad(rgba(24, 24, 30, 0.96 * room_alpha), rgba(14, 14, 18, 0.96 * room_alpha));
            d2d.draw_card(
                cd,
                14.0,
                ct,
                cb,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(
                if is_en { "Dot Room • Size & Pulse" } else { "Комната точки • Размер и импульс" },
                RectF::new(cd.left + 16.0, cd.top + 11.0, cd.right - 340.0, cd.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );

            let b_use_dot = RectF::new(cd.right - 332.0, cd.top + 10.0, cd.right - 196.0, cd.top + 38.0);
            let hud = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 802, b_use_dot.contains(mx, my));
            let dot_state_lbl = if ui.state.pill_dot_mode {
                if is_en { "✓ Active on screen" } else { "✓ Активна на экране" }
            } else if is_en {
                "Enable Dot"
            } else {
                "Включить точку"
            };
            d2d.draw_button_alpha(
                b_use_dot,
                8.0,
                hud,
                if ui.state.pill_dot_mode { ButtonStyle::Accent } else { ButtonStyle::Default },
                dot_state_lbl,
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_use_dot.intersect(list_r) {
                ui.hit_zones.push((802, cb, HitAction::SetPillDotMode(true)));
            }

            let b_launch = RectF::new(cd.right - 188.0, cd.top + 10.0, cd.right - 14.0, cd.top + 38.0);
            let hl = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 800, b_launch.contains(mx, my));
            d2d.draw_button_alpha(b_launch, 8.0, hl, ButtonStyle::SoftActive, if is_en { "Test on screen ↗" } else { "Проверить на экране ↗" }, FontKind::Badge, room_alpha);
            if let Some(cb) = b_launch.intersect(list_r) {
                ui.hit_zones.push((800, cb, HitAction::LaunchFloatingPill));
            }
            d2d.draw_line((cd.left + 14.0, cd.top + 46.0), (cd.right - 14.0, cd.top + 46.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            // 1. Дизайн при раскрытии
            let r1_y = cd.top + 56.0;
            d2d.draw_text(if is_en { "Click layout" } else { "Дизайн при клике" }, RectF::new(cd.left + 16.0, r1_y, cd.left + 210.0, r1_y + 30.0), FontKind::SemiBold, with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha), HAlign::Left);
            let b_hor = RectF::new(cd.right - 284.0, r1_y, cd.right - 148.0, r1_y + 30.0);
            let b_ver = RectF::new(cd.right - 140.0, r1_y, cd.right - 14.0, r1_y + 30.0);
            let hh = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 803, b_hor.contains(mx, my));
            let hv = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 804, b_ver.contains(mx, my));
            d2d.draw_button_alpha(b_hor, 8.0, hh, if !ui.state.pill_vertical { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Horizontal" } else { "Горизонтальный" }, FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(b_ver, 8.0, hv, if ui.state.pill_vertical { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Vertical" } else { "Вертикальный" }, FontKind::Badge, room_alpha);
            if let Some(cb) = b_hor.intersect(list_r) { ui.hit_zones.push((803, cb, HitAction::SetPillVertical(false))); }
            if let Some(cb) = b_ver.intersect(list_r) { ui.hit_zones.push((804, cb, HitAction::SetPillVertical(true))); }

            // 2. Размер точки
            let r2_y = cd.top + 96.0;
            let dot_sz = ui.state.pill_dot_size.clamp(12.0, 56.0);
            let size_lbl = if is_en {
                format!("Dot size • {} px ({})", dot_sz.round() as i32, dot_size_desc(dot_sz, is_en))
            } else {
                format!("Размер точки • {} px ({})", dot_sz.round() as i32, dot_size_desc(dot_sz, is_en))
            };
            let mut dsl_rect = zero_r;
            paint_settings_slider(
                d2d,
                &mut dsl_rect,
                &size_lbl,
                RectF::new(cd.left + 16.0, r2_y, cd.left + 250.0, r2_y + 24.0),
                cd.left + 256.0,
                cd.right - 16.0,
                r2_y + 12.0,
                sl_anim[0],
                rgba(250, 250, 255, 0.92 * room_alpha),
                true,
                ui.dragging_dot_size,
                &mut ui.hover_slots,
                ui.last_dt,
                910,
                mx,
                my,
                room_alpha,
            );
            ui.dot_size_slider_rect = dsl_rect;
            let p_y = cd.top + 126.0;
            let p_gap = 8.0;
            let p_w = ((cd.width() - 32.0 - p_gap * 3.0) / 4.0).max(66.0);
            let dot_presets = if is_en {
                [(14.0f32, "Tiny 14"), (20.0, "Small 20"), (32.0, "Med. 32"), (46.0, "Large 46")]
            } else {
                [(14.0f32, "Горошина 14"), (20.0, "Малая 20"), (32.0, "Средняя 32"), (46.0, "Крупная 46")]
            };
            for (pi, (psz, plabel)) in dot_presets.iter().enumerate() {
                let px = cd.left + 16.0 + pi as f32 * (p_w + p_gap);
                let pr = RectF::new(px, p_y, px + p_w, p_y + 26.0);
                let active = (dot_sz - *psz).abs() < 1.5;
                let hp = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 810 + pi as u64, pr.contains(mx, my));
                d2d.draw_button_alpha(pr, 13.0, hp, if active { ButtonStyle::Accent } else { ButtonStyle::Default }, plabel, FontKind::Badge, room_alpha);
                if let Some(cb) = pr.intersect(list_r) { ui.hit_zones.push((810 + pi as u64, cb, HitAction::SetPillDotSize(*psz))); }
            }

            // 3. Двойной тап по точке -> Пауза
            let r3_y = cd.top + 164.0;
            d2d.draw_text(if is_en { "Double-tap dot → Pause" } else { "Двойной тап по точке → Пауза" }, RectF::new(cd.left + 16.0, r3_y, cd.left + 290.0, r3_y + 28.0), FontKind::SemiBold, with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha), HAlign::Left);
            let b_dt_off = RectF::new(cd.right - 196.0, r3_y, cd.right - 108.0, r3_y + 28.0);
            let b_dt_on = RectF::new(cd.right - 100.0, r3_y, cd.right - 14.0, r3_y + 28.0);
            let hdoff = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 805, b_dt_off.contains(mx, my));
            let hdon = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 806, b_dt_on.contains(mx, my));
            d2d.draw_button_alpha(b_dt_off, 8.0, hdoff, if !ui.state.pill_dot_double_tap_pause { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Off" } else { "Выкл" }, FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(b_dt_on, 8.0, hdon, if ui.state.pill_dot_double_tap_pause { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "On" } else { "Вкл" }, FontKind::Badge, room_alpha);
            if let Some(cb) = b_dt_off.intersect(list_r) { ui.hit_zones.push((805, cb, HitAction::SetPillDotDoubleTap(false))); }
            if let Some(cb) = b_dt_on.intersect(list_r) { ui.hit_zones.push((806, cb, HitAction::SetPillDotDoubleTap(true))); }

            // 4. Уровень импульса + цвет обложки
            let r4_y = cd.top + 204.0;
            d2d.fill_circle(cd.left + 23.0, r4_y + 12.0, 6.5, rgba(er, eg, eb, room_alpha));
            d2d.draw_circle(cd.left + 23.0, r4_y + 12.0, 6.5, rgba(255, 255, 255, 0.35 * room_alpha), 1.0);
            let pulse_pct = (ui.state.pill_dot_pulse_level * 100.0).round().clamp(0.0, 100.0);
            let pulse_lbl = if is_en {
                format!("Cover pulse • {}%", pulse_pct as i32)
            } else {
                format!("Импульс обложки • {}%", pulse_pct as i32)
            };
            let mut psl_rect = zero_r;
            paint_settings_slider(
                d2d,
                &mut psl_rect,
                &pulse_lbl,
                RectF::new(cd.left + 36.0, r4_y, cd.left + 232.0, r4_y + 24.0),
                cd.left + 236.0,
                cd.right - 16.0,
                r4_y + 12.0,
                sl_anim[4],
                rgba(er, eg, eb, 0.95 * room_alpha),
                true,
                ui.dragging_dot_pulse,
                &mut ui.hover_slots,
                ui.last_dt,
                914,
                mx,
                my,
                room_alpha,
            );
            ui.dot_pulse_slider_rect = psl_rect;
            let pp_y = cd.top + 234.0;
            let pulse_presets = if is_en {
                [(0.0f32, "Off"), (0.35, "35%"), (0.65, "65%"), (1.0, "100%")]
            } else {
                [(0.0f32, "Выкл"), (0.35, "35%"), (0.65, "65%"), (1.0, "100%")]
            };
            for (pi, (pval, plabel)) in pulse_presets.iter().enumerate() {
                let px = cd.left + 16.0 + pi as f32 * (p_w + p_gap);
                let pr = RectF::new(px, pp_y, px + p_w, pp_y + 26.0);
                let active = (ui.state.pill_dot_pulse_level - *pval).abs() < 0.04;
                let hp = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 850 + pi as u64, pr.contains(mx, my));
                d2d.draw_button_alpha(pr, 13.0, hp, if active { ButtonStyle::Accent } else { ButtonStyle::Default }, plabel, FontKind::Badge, room_alpha);
                if let Some(cb) = pr.intersect(list_r) { ui.hit_zones.push((850 + pi as u64, cb, HitAction::SetDotPulseLevel(*pval))); }
            }

            // 5. Вид импульса точки
            let r5_y = cd.top + 272.0;
            d2d.draw_text(if is_en { "Dot pulse style" } else { "Вид импульса точки" }, RectF::new(cd.left + 16.0, r5_y, cd.left + 250.0, r5_y + 28.0), FontKind::SemiBold, with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha), HAlign::Left);
            let st_w = 92.0;
            let st_gap = 8.0;
            let st_x2 = cd.right - 14.0 - st_w;
            let st_x1 = st_x2 - st_gap - st_w;
            let st_x0 = st_x1 - st_gap - st_w;
            let style_opts = if is_en {
                [
                    (st_x0, DotPulseStyle::Glow, "Glow", 857u64),
                    (st_x1, DotPulseStyle::Bars, "Equalizer", 858u64),
                    (st_x2, DotPulseStyle::Both, "Both", 859u64),
                ]
            } else {
                [
                    (st_x0, DotPulseStyle::Glow, "Свечение", 857u64),
                    (st_x1, DotPulseStyle::Bars, "Эквалайзер", 858u64),
                    (st_x2, DotPulseStyle::Both, "Оба", 859u64),
                ]
            };
            for &(sx, s_val, s_lbl, hit_id) in &style_opts {
                let sr = RectF::new(sx, r5_y, sx + st_w, r5_y + 28.0);
                let h_st = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, hit_id, sr.contains(mx, my));
                d2d.draw_button_alpha(sr, 8.0, h_st, if ui.state.pill_dot_pulse_style == s_val { ButtonStyle::Accent } else { ButtonStyle::Default }, s_lbl, FontKind::Badge, room_alpha);
                if let Some(cb) = sr.intersect(list_r) { ui.hit_zones.push((hit_id, cb, HitAction::SetDotPulseStyle(s_val))); }
            }

            // 6. Резкий импульс под бит + Жёсткость
            let r6_y = cd.top + 312.0;
            d2d.draw_text(if is_en { "Sharp beat pulse" } else { "Резкий импульс под бит" }, RectF::new(cd.left + 16.0, r6_y, cd.left + 290.0, r6_y + 28.0), FontKind::SemiBold, with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha), HAlign::Left);
            let b_sh_off = RectF::new(cd.right - 196.0, r6_y, cd.right - 108.0, r6_y + 28.0);
            let b_sh_on = RectF::new(cd.right - 100.0, r6_y, cd.right - 14.0, r6_y + 28.0);
            let hshoff = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 855, b_sh_off.contains(mx, my));
            let hshon = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 856, b_sh_on.contains(mx, my));
            d2d.draw_button_alpha(b_sh_off, 8.0, hshoff, if !ui.state.pulse_sharp_enabled { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Soft" } else { "Мягкий" }, FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(b_sh_on, 8.0, hshon, if ui.state.pulse_sharp_enabled { ButtonStyle::Accent } else { ButtonStyle::Default }, if is_en { "Sharp" } else { "Резкий" }, FontKind::Badge, room_alpha);
            if let Some(cb) = b_sh_off.intersect(list_r) { ui.hit_zones.push((855, cb, HitAction::SetPulseSharpEnabled(false))); }
            if let Some(cb) = b_sh_on.intersect(list_r) { ui.hit_zones.push((856, cb, HitAction::SetPulseSharpEnabled(true))); }

            let r7_y = cd.top + 350.0;
            let sharp_pct = (ui.state.pulse_sharpness * 100.0).round().clamp(0.0, 100.0);
            let sharp_lbl = if is_en {
                format!("Pulse sharpness • {}%", sharp_pct as i32)
            } else {
                format!("Жёсткость реакции • {}%", sharp_pct as i32)
            };
            let mut shsl_rect = zero_r;
            paint_settings_slider(
                d2d,
                &mut shsl_rect,
                &sharp_lbl,
                RectF::new(cd.left + 16.0, r7_y, cd.left + 232.0, r7_y + 24.0),
                cd.left + 236.0,
                cd.right - 16.0,
                r7_y + 12.0,
                sl_anim[5],
                rgba(er, eg, eb, if ui.state.pulse_sharp_enabled { 0.95 } else { 0.40 } * room_alpha),
                ui.state.pulse_sharp_enabled,
                ui.dragging_pulse_sharp,
                &mut ui.hover_slots,
                ui.last_dt,
                915,
                mx,
                my,
                room_alpha,
            );
            ui.pulse_sharp_slider_rect = shsl_rect;

            // 7. Цвет контура прогресса вокруг точки
            let r8_y = cd.top + 394.0;
            let b_pick_ring = RectF::new(cd.right - 92.0, r8_y, cd.right - 16.0, r8_y + 28.0);
            let ring_swatches: [[u8; 3]; 7] = [
                [14, 14, 18],
                [248, 248, 252],
                [238, 78, 98],
                [156, 108, 255],
                [76, 162, 255],
                [74, 222, 128],
                [250, 198, 68],
            ];
            let rsw_sz = 22.0;
            let rsw_avail = (b_pick_ring.left - 10.0 - (cd.left + 176.0)).max(168.0);
            let rsw_gap = ((rsw_avail - rsw_sz * 7.0) / 6.0).clamp(3.0, 8.0);
            let rsw_total = rsw_sz * 7.0 + rsw_gap * 6.0;
            let rsw_start = (b_pick_ring.left - 10.0 - rsw_total).max(cd.left + 166.0);
            d2d.draw_text(
                if is_en { "Progress ring color" } else { "Цвет контура прогресса" },
                RectF::new(cd.left + 16.0, r8_y, (rsw_start - 8.0).max(cd.left + 120.0), r8_y + 28.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                HAlign::Left,
            );
            for (rsi, &rcol) in ring_swatches.iter().enumerate() {
                let rsx = rsw_start + rsi as f32 * (rsw_sz + rsw_gap);
                let rsr = RectF::new(rsx, r8_y + 3.0, rsx + rsw_sz, r8_y + 3.0 + rsw_sz);
                let rcx = (rsr.left + rsr.right) * 0.5;
                let rcy = (rsr.top + rsr.bottom) * 0.5;
                let active = ui.state.pill_dot_ring_color == rcol;
                let h_rsw = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8950 + rsi as u64, rsr.contains(mx, my));
                let r_rad = 9.5 + 1.5 * h_rsw;
                d2d.fill_circle(rcx, rcy, r_rad, rgba(rcol[0], rcol[1], rcol[2], room_alpha));
                if active {
                    d2d.draw_circle(rcx, rcy, r_rad + 2.2, rgba(255, 255, 255, 0.95 * room_alpha), 2.0);
                } else {
                    d2d.draw_circle(rcx, rcy, r_rad, rgba(255, 255, 255, (0.25 + 0.35 * h_rsw) * room_alpha), 1.1);
                }
                if let Some(cb) = rsr.intersect(list_r) {
                    ui.hit_zones.push((8950 + rsi as u64, cb, HitAction::SetPillDotRingColor(rcol)));
                }
            }
            let h_pr = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8957, b_pick_ring.contains(mx, my));
            d2d.draw_button_alpha(
                b_pick_ring,
                8.0,
                h_pr,
                ButtonStyle::Default,
                if is_en { "Custom…" } else { "Свой…" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_pick_ring.intersect(list_r) {
                ui.hit_zones.push((8957, cb, HitAction::PickCustomDotRingColor));
            }

            // 8. Полупрозрачность
            paint_translucency_block(d2d, ui, cd, cd.top + 444.0, list_r, mx, my, room_alpha);

            // Живой предпросмотр Точки
            paint_settings_preview_card(d2d, ui, cd.bottom + gap, list_r, true, mx, my, room_alpha);
        }

        SettingsRoom::Playback => {
            // Карточка 1: Плавный переход (Crossfade)
            let ccf_top = bar_r.bottom + gap + slide_y;
            let ccf = RectF::new(list_r.left + slide_x, ccf_top, list_r.right + slide_x, ccf_top + 162.0);
            let (ct, cb) = ui.tint_card_grad(rgba(24, 24, 30, 0.96 * room_alpha), rgba(14, 14, 18, 0.96 * room_alpha));
            d2d.draw_card(
                ccf,
                14.0,
                ct,
                cb,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(
                if is_en { "Smooth track transition (Crossfade)" } else { "Плавный переход между треками (Crossfade)" },
                RectF::new(ccf.left + 16.0, ccf.top + 11.0, ccf.right - 170.0, ccf.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );
            d2d.draw_text(
                if is_en { "Like Spotify" } else { "Как в Spotify" },
                RectF::new(ccf.right - 160.0, ccf.top + 13.0, ccf.right - 16.0, ccf.top + 35.0),
                FontKind::Small,
                with_alpha_helper(COLOR_MUTED, 0.85 * room_alpha),
                HAlign::Right,
            );
            d2d.draw_line((ccf.left + 14.0, ccf.top + 44.0), (ccf.right - 14.0, ccf.top + 44.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            let cf_val = ui.state.crossfade_secs.clamp(0.0, 10.0);
            let cf_lbl = if cf_val < 0.4 {
                if is_en { "Crossfade • Off".to_string() } else { "Длительность перехода • Выкл".to_string() }
            } else if is_en {
                format!("Crossfade • {:.1} sec", cf_val)
            } else {
                format!("Длительность перехода • {:.1} сек", cf_val)
            };
            let mut cf_rect = zero_r;
            paint_settings_slider(
                d2d,
                &mut cf_rect,
                &cf_lbl,
                RectF::new(ccf.left + 16.0, ccf.top + 58.0, ccf.left + 260.0, ccf.top + 82.0),
                ccf.left + 266.0,
                ccf.right - 16.0,
                ccf.top + 70.0,
                sl_anim[2],
                rgba(250, 250, 255, if cf_val >= 0.4 { 0.92 } else { 0.45 } * room_alpha),
                cf_val >= 0.4,
                ui.dragging_crossfade,
                &mut ui.hover_slots,
                ui.last_dt,
                912,
                mx,
                my,
                room_alpha,
            );
            ui.crossfade_slider_rect = cf_rect;

            let cfp_y = ccf.top + 104.0;
            let cf_gap = 8.0;
            let cf_w = ((ccf.width() - 32.0 - cf_gap * 4.0) / 5.0).max(56.0);
            let cf_presets = if is_en {
                [(0.0f32, "Off"), (2.0, "2 sec"), (4.0, "4 sec"), (6.0, "6 sec"), (8.0, "8 sec")]
            } else {
                [(0.0f32, "Выкл"), (2.0, "2 сек"), (4.0, "4 сек"), (6.0, "6 сек"), (8.0, "8 сек")]
            };
            for (ci, (cval, clabel)) in cf_presets.iter().enumerate() {
                let cx = ccf.left + 16.0 + ci as f32 * (cf_w + cf_gap);
                let cr = RectF::new(cx, cfp_y, cx + cf_w, cfp_y + 28.0);
                let active = (cf_val - *cval).abs() < 0.35;
                let hc = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 822 + ci as u64, cr.contains(mx, my));
                d2d.draw_button_alpha(cr, 14.0, hc, if active { ButtonStyle::Accent } else { ButtonStyle::Default }, clabel, FontKind::Badge, room_alpha);
                if let Some(cb) = cr.intersect(list_r) {
                    ui.hit_zones.push((822 + ci as u64, cb, HitAction::SetCrossfadeSecs(*cval)));
                }
            }

            // Карточка 2: Шаг перемотки трека
            let cs_top = ccf.bottom + gap;
            let cs = RectF::new(list_r.left + slide_x, cs_top, list_r.right + slide_x, cs_top + 148.0);
            let (ct, cb) = ui.tint_card_grad(rgba(24, 24, 30, 0.96 * room_alpha), rgba(14, 14, 18, 0.96 * room_alpha));
            d2d.draw_card(
                cs,
                14.0,
                ct,
                cb,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(if is_en { "Track seek" } else { "Перемотка трека" }, RectF::new(cs.left + 16.0, cs.top + 11.0, cs.left + 210.0, cs.top + 37.0), FontKind::Bold, with_alpha_helper(COLOR_TEXT, room_alpha), HAlign::Left);
            d2d.draw_text(if is_en { "Click — step • Hold — fast" } else { "Клик — шаг • Зажатие — быстро" }, RectF::new(cs.left + 215.0, cs.top + 13.0, cs.right - 16.0, cs.top + 35.0), FontKind::Small, with_alpha_helper(COLOR_MUTED, 0.85 * room_alpha), HAlign::Right);
            d2d.draw_line((cs.left + 14.0, cs.top + 44.0), (cs.right - 14.0, cs.top + 44.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            let step_val = ui.state.seek_step_secs.round().clamp(1.0, 60.0);
            let step_lbl = if is_en {
                format!("Seek step (-/+) • {} sec", step_val as i32)
            } else {
                format!("Шаг кнопок (-/+) • {} сек", step_val as i32)
            };
            let mut s_rect = zero_r;
            paint_settings_slider(
                d2d,
                &mut s_rect,
                &step_lbl,
                RectF::new(cs.left + 16.0, cs.top + 56.0, cs.left + 250.0, cs.top + 80.0),
                cs.left + 258.0,
                cs.right - 16.0,
                cs.top + 68.0,
                sl_anim[1],
                rgba(250, 250, 255, 0.92 * room_alpha),
                true,
                ui.dragging_seek_step,
                &mut ui.hover_slots,
                ui.last_dt,
                911,
                mx,
                my,
                room_alpha,
            );
            ui.seek_step_slider_rect = s_rect;

            let sp_y = cs.top + 100.0;
            let seek_presets = if is_en {
                [(3.0f32, "3 sec"), (5.0, "5 sec"), (10.0, "10 sec"), (15.0, "15 sec"), (30.0, "30 sec")]
            } else {
                [(3.0f32, "3 сек"), (5.0, "5 сек"), (10.0, "10 сек"), (15.0, "15 сек"), (30.0, "30 сек")]
            };
            for (si, (sval, slabel)) in seek_presets.iter().enumerate() {
                let sx = cs.left + 16.0 + si as f32 * (cf_w + cf_gap);
                let sr = RectF::new(sx, sp_y, sx + cf_w, sp_y + 28.0);
                let active = (step_val - *sval).abs() < 0.5;
                let hs = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 830 + si as u64, sr.contains(mx, my));
                d2d.draw_button_alpha(sr, 14.0, hs, if active { ButtonStyle::Accent } else { ButtonStyle::Default }, slabel, FontKind::Badge, room_alpha);
                if let Some(cb) = sr.intersect(list_r) {
                    ui.hit_zones.push((830 + si as u64, cb, HitAction::SetSeekStep(*sval)));
                }
            }

            // Карточка 2.5: ИИ-распознавание текста (Telegram TinyASR + изоляция вокала)
            let casr_top = cs.bottom + gap;
            let casr = RectF::new(list_r.left + slide_x, casr_top, list_r.right + slide_x, casr_top + 184.0);
            let (ct, cb) = ui.tint_card_grad(rgba(24, 24, 30, 0.96 * room_alpha), rgba(14, 14, 18, 0.96 * room_alpha));
            d2d.draw_card(
                casr,
                14.0,
                ct,
                cb,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(
                if is_en { "AI Lyrics Recognition" } else { "ИИ-распознавание текста песен" },
                RectF::new(casr.left + 16.0, casr.top + 11.0, casr.right - 220.0, casr.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );
            d2d.draw_text(
                if is_en { "32 MB • 5–8 sec on CPU" } else { "32 МБ • 5–8 сек на CPU" },
                RectF::new(casr.right - 216.0, casr.top + 13.0, casr.right - 16.0, casr.top + 35.0),
                FontKind::Small,
                with_alpha_helper(COLOR_MUTED, 0.85 * room_alpha),
                HAlign::Right,
            );
            d2d.draw_line((casr.left + 14.0, casr.top + 44.0), (casr.right - 14.0, casr.top + 44.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            // Строка 1: Модель (Telegram TinyASR vs Whisper Small)
            let ar1_y = casr.top + 54.0;
            d2d.draw_text(
                if is_en { "AI Model" } else { "Модель ИИ" },
                RectF::new(casr.left + 16.0, ar1_y, casr.left + 180.0, ar1_y + 28.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                HAlign::Left,
            );
            let eng_w2 = 152.0;
            let eng_w1 = 196.0;
            let b_eng_w = RectF::new(casr.right - 16.0 - eng_w2, ar1_y, casr.right - 16.0, ar1_y + 28.0);
            let b_eng_t = RectF::new(b_eng_w.left - 8.0 - eng_w1, ar1_y, b_eng_w.left - 8.0, ar1_y + 28.0);
            let h_et = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8960, b_eng_t.contains(mx, my));
            let h_ew = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8961, b_eng_w.contains(mx, my));
            d2d.draw_button_alpha(
                b_eng_t,
                8.0,
                h_et,
                if ui.state.asr_engine == sync::AsrEngine::TinyAsr { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Telegram TinyASR (32 MB)" } else { "Telegram TinyASR (32 МБ)" },
                FontKind::Badge,
                room_alpha,
            );
            d2d.draw_button_alpha(
                b_eng_w,
                8.0,
                h_ew,
                if ui.state.asr_engine == sync::AsrEngine::Whisper { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Whisper (190 MB)" } else { "Whisper (190 МБ)" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_eng_t.intersect(list_r) {
                ui.hit_zones.push((8960, cb, HitAction::SetAsrEngine(sync::AsrEngine::TinyAsr)));
            }
            if let Some(cb) = b_eng_w.intersect(list_r) {
                ui.hit_zones.push((8961, cb, HitAction::SetAsrEngine(sync::AsrEngine::Whisper)));
            }

            // Строка 2: Очистка вокала от басов и бита
            let ar2_y = casr.top + 94.0;
            d2d.draw_text(
                if is_en { "Vocal & bass filter" } else { "Отделение от басов" },
                RectF::new(casr.left + 16.0, ar2_y, casr.left + 186.0, ar2_y + 28.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                HAlign::Left,
            );
            let vf_w3 = 78.0;
            let vf_w2 = 114.0;
            let vf_w1 = 148.0;
            let b_vf_off = RectF::new(casr.right - 16.0 - vf_w3, ar2_y, casr.right - 16.0, ar2_y + 28.0);
            let b_vf_fast = RectF::new(b_vf_off.left - 6.0 - vf_w2, ar2_y, b_vf_off.left - 6.0, ar2_y + 28.0);
            let b_vf_auto = RectF::new(b_vf_fast.left - 6.0 - vf_w1, ar2_y, b_vf_fast.left - 6.0, ar2_y + 28.0);
            let h_va = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8962, b_vf_auto.contains(mx, my));
            let h_vf = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8963, b_vf_fast.contains(mx, my));
            let h_vo = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8964, b_vf_off.contains(mx, my));
            d2d.draw_button_alpha(
                b_vf_auto,
                8.0,
                h_va,
                if ui.state.vocal_filter == sync::VocalFilterMode::Auto { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Vocal + Bass Cut" } else { "Вокал + срез баса" },
                FontKind::Badge,
                room_alpha,
            );
            d2d.draw_button_alpha(
                b_vf_fast,
                8.0,
                h_vf,
                if ui.state.vocal_filter == sync::VocalFilterMode::Fast { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Fast Bass Cut" } else { "Быстрый бас" },
                FontKind::Badge,
                room_alpha,
            );
            d2d.draw_button_alpha(
                b_vf_off,
                8.0,
                h_vo,
                if ui.state.vocal_filter == sync::VocalFilterMode::Off { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Off" } else { "Выкл" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_vf_auto.intersect(list_r) {
                ui.hit_zones.push((8962, cb, HitAction::SetVocalFilter(sync::VocalFilterMode::Auto)));
            }
            if let Some(cb) = b_vf_fast.intersect(list_r) {
                ui.hit_zones.push((8963, cb, HitAction::SetVocalFilter(sync::VocalFilterMode::Fast)));
            }
            if let Some(cb) = b_vf_off.intersect(list_r) {
                ui.hit_zones.push((8964, cb, HitAction::SetVocalFilter(sync::VocalFilterMode::Off)));
            }

            // Строка 3: Нагрузка на ПК (Обычный vs Слабый ПК / Турбо)
            let ar3_y = casr.top + 134.0;
            d2d.draw_text(
                if is_en { "Performance mode" } else { "Режим для слабых ПК" },
                RectF::new(casr.left + 16.0, ar3_y, casr.left + 196.0, ar3_y + 28.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                HAlign::Left,
            );
            let pm_w2 = 172.0;
            let pm_w1 = 152.0;
            let b_pm_fast = RectF::new(casr.right - 16.0 - pm_w2, ar3_y, casr.right - 16.0, ar3_y + 28.0);
            let b_pm_bal = RectF::new(b_pm_fast.left - 8.0 - pm_w1, ar3_y, b_pm_fast.left - 8.0, ar3_y + 28.0);
            let h_pb = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8965, b_pm_bal.contains(mx, my));
            let h_pf = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 8966, b_pm_fast.contains(mx, my));
            d2d.draw_button_alpha(
                b_pm_bal,
                8.0,
                h_pb,
                if !ui.state.asr_fast_mode { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Balanced (Best)" } else { "Баланс (Точнее)" },
                FontKind::Badge,
                room_alpha,
            );
            d2d.draw_button_alpha(
                b_pm_fast,
                8.0,
                h_pf,
                if ui.state.asr_fast_mode { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Turbo / Low-End PC" } else { "Турбо / Слабый ПК" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_pm_bal.intersect(list_r) {
                ui.hit_zones.push((8965, cb, HitAction::SetAsrFastMode(false)));
            }
            if let Some(cb) = b_pm_fast.intersect(list_r) {
                ui.hit_zones.push((8966, cb, HitAction::SetAsrFastMode(true)));
            }

            // Карточка 3: Язык интерфейса и экран приветствия
            let cl_top = casr.bottom + gap;
            let cl = RectF::new(list_r.left + slide_x, cl_top, list_r.right + slide_x, cl_top + 106.0);
            let (ct, cb) = ui.tint_card_grad(rgba(24, 24, 30, 0.96 * room_alpha), rgba(14, 14, 18, 0.96 * room_alpha));
            d2d.draw_card(
                cl,
                14.0,
                ct,
                cb,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(
                if is_en { "Language & Welcome" } else { "Язык и приветствие" },
                RectF::new(cl.left + 16.0, cl.top + 11.0, cl.left + 260.0, cl.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );
            d2d.draw_line((cl.left + 14.0, cl.top + 44.0), (cl.right - 14.0, cl.top + 44.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            let ly = cl.top + 56.0;
            let wel_w = (cl.width() - 32.0 - 208.0).clamp(150.0, 208.0);
            let lang_w = ((cl.width() - 32.0 - wel_w - 20.0) * 0.5).clamp(84.0, 120.0);
            let b_ru = RectF::new(cl.left + 16.0, ly, cl.left + 16.0 + lang_w, ly + 32.0);
            let b_en = RectF::new(b_ru.right + 8.0, ly, b_ru.right + 8.0 + lang_w, ly + 32.0);
            let b_wel = RectF::new(cl.right - 16.0 - wel_w, ly, cl.right - 16.0, ly + 32.0);
            let h_ru = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 836, b_ru.contains(mx, my));
            let h_en = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 837, b_en.contains(mx, my));
            let h_wel = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 838, b_wel.contains(mx, my));
            d2d.draw_button_alpha(b_ru, 9.0, h_ru, if !is_en { ButtonStyle::Accent } else { ButtonStyle::Default }, "Русский", FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(b_en, 9.0, h_en, if is_en { ButtonStyle::Accent } else { ButtonStyle::Default }, "English", FontKind::Badge, room_alpha);
            d2d.draw_button_alpha(
                b_wel,
                9.0,
                h_wel,
                ButtonStyle::SoftActive,
                if is_en { "Show Welcome  ↗" } else { "Открыть приветствие  ↗" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_ru.intersect(list_r) {
                ui.hit_zones.push((836, cb, HitAction::SetAppLanguage(AppLanguage::Ru)));
            }
            if let Some(cb) = b_en.intersect(list_r) {
                ui.hit_zones.push((837, cb, HitAction::SetAppLanguage(AppLanguage::En)));
            }
            if let Some(cb) = b_wel.intersect(list_r) {
                ui.hit_zones.push((838, cb, HitAction::ReplayOnboarding));
            }

            // Карточка 4: Обратная связь и баг-репорты
            let cfb_top = cl.bottom + gap;
            let cfb = RectF::new(list_r.left + slide_x, cfb_top, list_r.right + slide_x, cfb_top + 104.0);
            d2d.draw_card(
                cfb,
                14.0,
                ct,
                cb,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(
                if is_en { "Feedback & Bug Reports" } else { "Обратная связь и помощь" },
                RectF::new(cfb.left + 16.0, cfb.top + 11.0, cfb.left + 320.0, cfb.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );
            d2d.draw_text(
                if is_en {
                    "Report a bug, suggest a feature, and attach screenshots"
                } else {
                    "Сообщить об ошибке, предложить идею и прикрепить фото"
                },
                RectF::new(cfb.left + 16.0, cfb.top + 52.0, cfb.right - 236.0, cfb.top + 92.0),
                FontKind::SmallWrap,
                with_alpha_helper(COLOR_MUTED, 0.90 * room_alpha),
                HAlign::Left,
            );
            let b_fb = RectF::new(cfb.right - 224.0, cfb.top + 56.0, cfb.right - 16.0, cfb.top + 88.0);
            let h_fb = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 839, b_fb.contains(mx, my));
            d2d.draw_button_alpha(
                b_fb,
                9.0,
                h_fb,
                ButtonStyle::Accent,
                if is_en { "Report Issue / Idea" } else { "Написать разработчику" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_fb.intersect(list_r) {
                ui.hit_zones.push((839, cb, HitAction::OpenFeedbackModal));
            }

            // Карточка 5: Автообновление без переустановки
            let cup_top = cfb.bottom + gap;
            let cup = RectF::new(list_r.left + slide_x, cup_top, list_r.right + slide_x, cup_top + 122.0);
            d2d.draw_card(
                cup,
                14.0,
                ct,
                cb,
                rgba(255, 255, 255, 0.12 * room_alpha),
                if ui.update_available.is_some() {
                    rgba(95, 220, 145, 0.55 * room_alpha)
                } else {
                    with_alpha_helper(COLOR_HIGHLIGHT, room_alpha)
                },
            );
            d2d.draw_text(
                if is_en { "App Updates" } else { "Обновление приложения" },
                RectF::new(cup.left + 16.0, cup.top + 11.0, cup.left + 290.0, cup.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );
            let cur_ver_lbl = format!("v{}", updater::CURRENT_VERSION);
            d2d.draw_text(
                &cur_ver_lbl,
                RectF::new(cup.right - 140.0, cup.top + 13.0, cup.right - 16.0, cup.top + 35.0),
                FontKind::Mono,
                with_alpha_helper(COLOR_MUTED, 0.85 * room_alpha),
                HAlign::Right,
            );
            d2d.draw_line((cup.left + 14.0, cup.top + 44.0), (cup.right - 14.0, cup.top + 44.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            let up_status_txt = if ui.update_downloading {
                let dl_mb = ui.update_downloaded_bytes as f32 / (1024.0 * 1024.0);
                let tot_mb = ui.update_total_bytes as f32 / (1024.0 * 1024.0);
                let pct = (ui.update_progress * 100.0).round() as u32;
                if ui.update_total_bytes > 0 {
                    if is_en {
                        format!("Downloading update: {pct}% ({dl_mb:.1} / {tot_mb:.1} MB) • Library & lyrics are safe")
                    } else {
                        format!("Скачиваю обновление: {pct}% ({dl_mb:.1} / {tot_mb:.1} МБ) • Песни и титры не пропадут")
                    }
                } else if is_en {
                    format!("Downloading update: {dl_mb:.1} MB • Library & lyrics are safe")
                } else {
                    format!("Скачиваю обновление: {dl_mb:.1} МБ • Песни и титры не пропадут")
                }
            } else if let Some(ref err) = ui.update_error {
                err.clone()
            } else if let Some(ref info) = ui.update_available {
                if is_en {
                    format!("Version v{} is ready! One click — songs, groups, and .lrc lyrics stay untouched", info.version)
                } else {
                    format!("Доступна версия v{}! Обновит за секунду — все песни, группы и титры сохранятся", info.version)
                }
            } else if ui.update_up_to_date {
                if is_en {
                    "You have the latest version • Songs & .lrc lyrics are preserved on update".to_string()
                } else {
                    "Установлена последняя версия • Песни и субтитры сохраняются при обновлении".to_string()
                }
            } else if ui.update_checking {
                if is_en { "Checking GitHub Releases…" } else { "Проверяю новые версии на GitHub…" }.to_string()
            } else if is_en {
                "Update in place without reinstalling — keeps all tracks, settings & .lrc subtitles".to_string()
            } else {
                "Обновление прямо из программы без переустановки — песни, настройки и титры сохраняются".to_string()
            };

            let up_status_col = if ui.update_error.is_some() {
                rgba(255, 130, 140, 0.95 * room_alpha)
            } else if ui.update_available.is_some() || ui.update_downloading {
                rgba(130, 235, 170, 0.95 * room_alpha)
            } else {
                with_alpha_helper(COLOR_MUTED, 0.90 * room_alpha)
            };

            let text_bottom = if ui.update_downloading { cup.top + 88.0 } else { cup.top + 112.0 };
            d2d.draw_text(
                &up_status_txt,
                RectF::new(cup.left + 16.0, cup.top + 52.0, cup.right - 236.0, text_bottom),
                FontKind::SmallWrap,
                up_status_col,
                HAlign::Left,
            );
            if ui.update_downloading {
                let pb = RectF::new(cup.left + 16.0, cup.top + 94.0, cup.right - 236.0, cup.top + 101.0);
                d2d.fill_round_rect(pb, 3.5, rgba(255, 255, 255, 0.12 * room_alpha));
                let pw = (pb.width() * ui.update_progress.clamp(0.03, 1.0)).max(6.0);
                d2d.fill_round_rect(
                    RectF::new(pb.left, pb.top, pb.left + pw, pb.bottom),
                    3.5,
                    rgba(110, 232, 160, 0.95 * room_alpha),
                );
            }

            let b_up = RectF::new(cup.right - 224.0, cup.top + 58.0, cup.right - 16.0, cup.top + 90.0);
            if ui.update_downloading {
                d2d.draw_button_alpha(
                    b_up,
                    9.0,
                    0.0,
                    ButtonStyle::Default,
                    if is_en { "Updating…" } else { "Обновление…" },
                    FontKind::Badge,
                    room_alpha,
                );
            } else if let Some(ref info) = ui.update_available {
                let h_up = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 841, b_up.contains(mx, my));
                let lbl = if is_en {
                    format!("Update to v{}", info.version)
                } else {
                    format!("Обновить до v{}", info.version)
                };
                d2d.draw_button_alpha(b_up, 9.0, h_up, ButtonStyle::Accent, &lbl, FontKind::Badge, room_alpha);
                if let Some(cb) = b_up.intersect(list_r) {
                    ui.hit_zones.push((841, cb, HitAction::InstallUpdate));
                }
            } else {
                let h_chk = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 840, b_up.contains(mx, my));
                let lbl = if ui.update_checking {
                    if is_en { "Checking…" } else { "Проверяю…" }
                } else if is_en {
                    "Check for updates"
                } else {
                    "Проверить обновления"
                };
                d2d.draw_button_alpha(b_up, 9.0, h_chk, ButtonStyle::SoftActive, lbl, FontKind::Badge, room_alpha);
                if let Some(cb) = b_up.intersect(list_r) {
                    ui.hit_zones.push((840, cb, HitAction::CheckForUpdates));
                }
            }
        }

        SettingsRoom::Customization => {
            let (st_top, st_bot) = ui.tint_card_grad(rgba(24, 24, 30, 0.96 * room_alpha), rgba(14, 14, 18, 0.96 * room_alpha));

            // Карточка 1: Фон приложения (цвет, фото, интенсивность, затемнение, размытие)
            let c1_top = bar_r.bottom + gap + slide_y;
            let c1 = RectF::new(list_r.left + slide_x, c1_top, list_r.right + slide_x, c1_top + 330.0);
            d2d.draw_card(
                c1,
                14.0,
                st_top,
                st_bot,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(
                if is_en { "App Background" } else { "Фон приложения" },
                RectF::new(c1.left + 16.0, c1.top + 11.0, c1.left + 280.0, c1.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );
            d2d.draw_text(
                if is_en { "Color, Photo, Dim & Blur" } else { "Цвет, обои, затемнение и размытие" },
                RectF::new(c1.right - 260.0, c1.top + 13.0, c1.right - 16.0, c1.top + 35.0),
                FontKind::Small,
                with_alpha_helper(COLOR_MUTED, 0.85 * room_alpha),
                HAlign::Right,
            );
            d2d.draw_line((c1.left + 14.0, c1.top + 44.0), (c1.right - 14.0, c1.top + 44.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            // Ряд 1: цветные кружки-пресеты + "Свой цвет..."
            let sw_y = c1.top + 56.0;
            let b_pick_col = RectF::new(c1.right - 116.0, sw_y + 1.0, c1.right - 16.0, sw_y + 31.0);
            let swatches: [[u8; 3]; 9] = [
                [9, 9, 11],
                [14, 28, 62],
                [38, 22, 74],
                [14, 48, 38],
                [66, 18, 36],
                [56, 36, 22],
                [38, 42, 54],
                [64, 20, 82],
                [14, 52, 68],
            ];
            let sw_avail = (b_pick_col.left - 10.0 - (c1.left + 114.0)).max(210.0);
            let sw_sz = if sw_avail < 270.0 { 22.0 } else { 25.0 };
            let sw_gap = ((sw_avail - sw_sz * 9.0) / 8.0).clamp(3.0, 8.0);
            let sw_total = sw_sz * 9.0 + sw_gap * 8.0;
            let sw_start_x = (b_pick_col.left - 10.0 - sw_total).max(c1.left + 108.0);
            d2d.draw_text(
                if is_en { "Backdrop color" } else { "Цвет фона" },
                RectF::new(c1.left + 16.0, sw_y, (sw_start_x - 8.0).max(c1.left + 88.0), sw_y + 32.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                HAlign::Left,
            );
            for (si, &scol) in swatches.iter().enumerate() {
                let sx = sw_start_x + si as f32 * (sw_sz + sw_gap);
                let sr = RectF::new(sx, sw_y + (32.0 - sw_sz) * 0.5, sx + sw_sz, sw_y + (32.0 + sw_sz) * 0.5);
                let cx = (sr.left + sr.right) * 0.5;
                let cy = (sr.top + sr.bottom) * 0.5;
                let active = ui.state.bg_color == scol;
                let h_sw = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 930 + si as u64, sr.contains(mx, my));
                let r_rad = (sw_sz * 0.46) + 1.4 * h_sw;
                d2d.fill_circle(cx, cy, r_rad, rgba(scol[0], scol[1], scol[2], room_alpha));
                if active {
                    d2d.draw_circle(cx, cy, r_rad + 2.3, rgba(255, 255, 255, 0.95 * room_alpha), 2.0);
                } else {
                    d2d.draw_circle(cx, cy, r_rad, rgba(255, 255, 255, (0.20 + 0.40 * h_sw) * room_alpha), 1.2);
                }
                if let Some(cb) = sr.intersect(list_r) {
                    ui.hit_zones.push((930 + si as u64, cb, HitAction::SetBgColor(scol)));
                }
            }
            let h_pc = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 939, b_pick_col.contains(mx, my));
            d2d.draw_button_alpha(
                b_pick_col,
                8.0,
                h_pc,
                ButtonStyle::Default,
                if is_en { "Custom…" } else { "Свой цвет…" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_pick_col.intersect(list_r) {
                ui.hit_zones.push((939, cb, HitAction::PickCustomBgColor));
            }

            // Ряд 2: Фото на задний фон
            let ph_y = c1.top + 102.0;
            d2d.draw_text(
                if is_en { "Background photo" } else { "Фото на фоне" },
                RectF::new(c1.left + 16.0, ph_y, c1.left + 170.0, ph_y + 32.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                HAlign::Left,
            );
            let bg_photo_name = ui
                .state
                .bg_image_path
                .as_deref()
                .and_then(|p| Path::new(p).file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| if is_en { "Not selected".to_string() } else { "Не выбрано".to_string() });
            let has_bg_path = ui.state.bg_image_path.is_some();
            let btns_left = if has_bg_path { c1.right - 246.0 } else { c1.right - 164.0 };
            d2d.draw_text(
                &bg_photo_name,
                RectF::new(c1.left + 174.0, ph_y, btns_left - 12.0, ph_y + 32.0),
                FontKind::Small,
                with_alpha_helper(if has_bg_path { COLOR_TEXT } else { COLOR_MUTED }, 0.88 * room_alpha),
                HAlign::Left,
            );
            let b_pick_bg = RectF::new(
                if has_bg_path { c1.right - 242.0 } else { c1.right - 160.0 },
                ph_y,
                if has_bg_path { c1.right - 104.0 } else { c1.right - 16.0 },
                ph_y + 32.0,
            );
            let h_pbg = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 940, b_pick_bg.contains(mx, my));
            d2d.draw_button_alpha(
                b_pick_bg,
                8.0,
                h_pbg,
                ButtonStyle::SoftActive,
                if is_en { "Choose photo…" } else { "Выбрать фото…" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_pick_bg.intersect(list_r) {
                ui.hit_zones.push((940, cb, HitAction::PickBgImage));
            }
            if has_bg_path {
                let b_clr_bg = RectF::new(c1.right - 96.0, ph_y, c1.right - 16.0, ph_y + 32.0);
                let h_cbg = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 941, b_clr_bg.contains(mx, my));
                d2d.draw_button_alpha(
                    b_clr_bg,
                    8.0,
                    h_cbg,
                    ButtonStyle::Default,
                    if is_en { "Remove" } else { "Убрать" },
                    FontKind::Badge,
                    room_alpha,
                );
                if let Some(cb) = b_clr_bg.intersect(list_r) {
                    ui.hit_zones.push((941, cb, HitAction::ClearBgImage));
                }
            }

            // Ряд 3: Слайдер 1 — Интенсивность цвета (0–100%)
            let int_y = c1.top + 154.0;
            let int_pct = (ui.state.bg_color_intensity.clamp(0.0, 1.0) * 100.0).round() as i32;
            let int_lbl = if is_en {
                format!("Color intensity • {}%", int_pct)
            } else {
                format!("Интенсивность цвета • {}%", int_pct)
            };
            let mut int_r = zero_r;
            paint_settings_slider(
                d2d,
                &mut int_r,
                &int_lbl,
                RectF::new(c1.left + 16.0, int_y, c1.left + 250.0, int_y + 24.0),
                c1.left + 258.0,
                c1.right - 16.0,
                int_y + 12.0,
                sl_anim[11],
                rgba(250, 250, 255, 0.92 * room_alpha),
                true,
                ui.dragging_bg_intensity,
                &mut ui.hover_slots,
                ui.last_dt,
                950,
                mx,
                my,
                room_alpha,
            );
            ui.bg_intensity_slider_rect = int_r;

            // Ряд 4: Слайдер 2 — Затемнение фона (0–100%)
            let dim_y = c1.top + 204.0;
            let dim_pct = (ui.state.bg_image_dim.clamp(0.0, 1.0) * 100.0).round() as i32;
            let dim_lbl = if is_en {
                format!("Darkening • {}%", dim_pct)
            } else {
                format!("Затемнение фона • {}%", dim_pct)
            };
            let mut dim_r = zero_r;
            paint_settings_slider(
                d2d,
                &mut dim_r,
                &dim_lbl,
                RectF::new(c1.left + 16.0, dim_y, c1.left + 250.0, dim_y + 24.0),
                c1.left + 258.0,
                c1.right - 16.0,
                dim_y + 12.0,
                sl_anim[10],
                rgba(250, 250, 255, 0.92 * room_alpha),
                true,
                ui.dragging_bg_dim,
                &mut ui.hover_slots,
                ui.last_dt,
                942,
                mx,
                my,
                room_alpha,
            );
            ui.bg_dim_slider_rect = dim_r;

            // Ряд 5: Слайдер 3 — Размытие фона (0–100%)
            let blur_y = c1.top + 254.0;
            let blur_pct = (ui.state.bg_blur.clamp(0.0, 1.0) * 100.0).round() as i32;
            let blur_lbl = if is_en {
                format!("Background blur • {}%", blur_pct)
            } else {
                format!("Размытие фона • {}%", blur_pct)
            };
            let mut blur_r = zero_r;
            paint_settings_slider(
                d2d,
                &mut blur_r,
                &blur_lbl,
                RectF::new(c1.left + 16.0, blur_y, c1.left + 250.0, blur_y + 24.0),
                c1.left + 258.0,
                c1.right - 16.0,
                blur_y + 12.0,
                sl_anim[12],
                rgba(250, 250, 255, 0.92 * room_alpha),
                true,
                ui.dragging_bg_blur,
                &mut ui.hover_slots,
                ui.last_dt,
                951,
                mx,
                my,
                room_alpha,
            );
            ui.bg_blur_slider_rect = blur_r;

            d2d.draw_text(
                if is_en {
                    "Intensity, dim & blur affect main window and floating pill modes"
                } else {
                    "Интенсивность, затемнение и размытие влияют на окно и все режимы пилюли"
                },
                RectF::new(c1.left + 16.0, c1.top + 294.0, c1.right - 16.0, c1.top + 320.0),
                FontKind::Small,
                with_alpha_helper(COLOR_MUTED, 0.78 * room_alpha),
                HAlign::Left,
            );

            // Карточка 2: Заполнение фона по режимам + окрашивание панелей (субтитры, группы, настройки, медиатека)
            let cm_top = c1.bottom + gap;
            let cm = RectF::new(list_r.left + slide_x, cm_top, list_r.right + slide_x, cm_top + 286.0);
            d2d.draw_card(
                cm,
                14.0,
                st_top,
                st_bot,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(
                if is_en { "Fill Strength & Panels" } else { "Заполнение фона и вкладки" },
                RectF::new(cm.left + 16.0, cm.top + 11.0, cm.right - 220.0, cm.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );
            // Переключатель "Окрашивать вкладки и панели"
            let b_tint_off = RectF::new(cm.right - 196.0, cm.top + 8.0, cm.right - 108.0, cm.top + 36.0);
            let b_tint_on = RectF::new(cm.right - 100.0, cm.top + 8.0, cm.right - 14.0, cm.top + 36.0);
            let h_to = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 952, b_tint_off.contains(mx, my));
            let h_tn = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 953, b_tint_on.contains(mx, my));
            d2d.draw_button_alpha(
                b_tint_off,
                8.0,
                h_to,
                if !ui.state.bg_tint_surfaces { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Panels Off" } else { "Только фон" },
                FontKind::Badge,
                room_alpha,
            );
            d2d.draw_button_alpha(
                b_tint_on,
                8.0,
                h_tn,
                if ui.state.bg_tint_surfaces { ButtonStyle::Accent } else { ButtonStyle::Default },
                if is_en { "Tint Panels" } else { "Все вкладки" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_tint_off.intersect(list_r) {
                ui.hit_zones.push((952, cb, HitAction::SetBgTintSurfaces(false)));
            }
            if let Some(cb) = b_tint_on.intersect(list_r) {
                ui.hit_zones.push((953, cb, HitAction::SetBgTintSurfaces(true)));
            }
            d2d.draw_line((cm.left + 14.0, cm.top + 44.0), (cm.right - 14.0, cm.top + 44.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            let mode_sliders: [(&str, f32, usize, bool, u64); 5] = [
                (
                    if is_en { "Main window" } else { "Основное окно" },
                    ui.state.bg_fill_main,
                    13,
                    ui.dragging_bg_fill_main,
                    954,
                ),
                (
                    if is_en { "Pill (closed)" } else { "Пилюля (закрытая)" },
                    ui.state.bg_fill_pill_compact,
                    14,
                    ui.dragging_bg_fill_pill_c,
                    955,
                ),
                (
                    if is_en { "Pill (open)" } else { "Пилюля (открытая)" },
                    ui.state.bg_fill_pill_expanded,
                    15,
                    ui.dragging_bg_fill_pill_e,
                    956,
                ),
                (
                    if is_en { "Vertical pill (closed)" } else { "Верт. пилюля (закр.)" },
                    ui.state.bg_fill_vpill_compact,
                    16,
                    ui.dragging_bg_fill_vpill_c,
                    957,
                ),
                (
                    if is_en { "Vertical pill (open)" } else { "Верт. пилюля (откр.)" },
                    ui.state.bg_fill_vpill_expanded,
                    17,
                    ui.dragging_bg_fill_vpill_e,
                    958,
                ),
            ];
            let mut mode_rects = [zero_r; 5];
            for (mi, &(m_name, val, anim_idx, is_drag, hid)) in mode_sliders.iter().enumerate() {
                let sy = cm.top + 56.0 + mi as f32 * 44.0;
                let lbl = format!("{m_name} • {}%", (val.clamp(0.0, 1.0) * 100.0).round() as i32);
                paint_settings_slider(
                    d2d,
                    &mut mode_rects[mi],
                    &lbl,
                    RectF::new(cm.left + 16.0, sy, cm.left + 250.0, sy + 24.0),
                    cm.left + 258.0,
                    cm.right - 16.0,
                    sy + 12.0,
                    sl_anim[anim_idx],
                    rgba(250, 250, 255, 0.92 * room_alpha),
                    true,
                    is_drag,
                    &mut ui.hover_slots,
                    ui.last_dt,
                    hid,
                    mx,
                    my,
                    room_alpha,
                );
            }
            ui.bg_fill_main_slider_rect = mode_rects[0];
            ui.bg_fill_pill_c_slider_rect = mode_rects[1];
            ui.bg_fill_pill_e_slider_rect = mode_rects[2];
            ui.bg_fill_vpill_c_slider_rect = mode_rects[3];
            ui.bg_fill_vpill_e_slider_rect = mode_rects[4];

            // Карточка 3: Брендинг: название и аватарка приложения
            let c2_top = cm.bottom + gap;
            let c2 = RectF::new(list_r.left + slide_x, c2_top, list_r.right + slide_x, c2_top + 174.0);
            d2d.draw_card(
                c2,
                14.0,
                st_top,
                st_bot,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(
                if is_en { "Branding: Name & Avatar" } else { "Брендинг: название и аватарка" },
                RectF::new(c2.left + 16.0, c2.top + 11.0, c2.right - 16.0, c2.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );
            d2d.draw_line((c2.left + 14.0, c2.top + 44.0), (c2.right - 14.0, c2.top + 44.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            let nm_y = c2.top + 58.0;
            d2d.draw_text(
                if is_en { "App name" } else { "Название" },
                RectF::new(c2.left + 16.0, nm_y, c2.left + 140.0, nm_y + 34.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                HAlign::Left,
            );
            let nm_box = RectF::new(c2.left + 148.0, nm_y, c2.right - 116.0, nm_y + 34.0);
            let h_nm = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 943, nm_box.contains(mx, my));
            d2d.fill_round_rect(nm_box, 8.0, rgba(14, 15, 20, 0.94 * room_alpha));
            let nm_brd = if ui.app_name_focused {
                rgba(250, 250, 255, 0.92 * room_alpha)
            } else {
                rgba(255, 255, 255, (0.14 + 0.22 * h_nm) * room_alpha)
            };
            d2d.draw_round_rect(nm_box, 8.0, nm_brd, if ui.app_name_focused { 1.4 } else { 1.0 });
            let nm_text_r = RectF::new(nm_box.left + 12.0, nm_box.top, nm_box.right - 10.0, nm_box.bottom);
            ui.app_name_text_rect = nm_text_r;
            draw_editable_text(
                d2d,
                &ui.app_name_buf,
                "DERZAN SOUND",
                nm_text_r,
                FontKind::Regular,
                ui.app_name_focused,
                &mut ui.app_name_cur,
                ui.caret_blink_t,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                with_alpha_helper(COLOR_MUTED, 0.7 * room_alpha),
            );
            if let Some(cb) = nm_box.intersect(list_r) {
                ui.hit_zones.push((943, cb, HitAction::AppNameBox));
            }
            let b_nm_rst = RectF::new(c2.right - 106.0, nm_y, c2.right - 16.0, nm_y + 34.0);
            let h_nr = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 944, b_nm_rst.contains(mx, my));
            d2d.draw_button_alpha(
                b_nm_rst,
                8.0,
                h_nr,
                ButtonStyle::Default,
                if is_en { "Reset" } else { "Сбросить" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_nm_rst.intersect(list_r) {
                ui.hit_zones.push((944, cb, HitAction::ResetAppName));
            }

            let av_y = c2.top + 110.0;
            d2d.draw_text(
                if is_en { "App avatar" } else { "Аватарка" },
                RectF::new(c2.left + 16.0, av_y + 4.0, c2.left + 140.0, av_y + 36.0),
                FontKind::SemiBold,
                with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                HAlign::Left,
            );
            let av_prev = RectF::new(c2.left + 148.0, av_y, c2.left + 188.0, av_y + 40.0);
            if let Some(av_bmp) = &ui.custom_avatar_bmp {
                d2d.draw_bitmap_rounded(av_bmp, av_prev, 10.0, room_alpha);
                d2d.draw_round_rect(av_prev, 10.0, rgba(255, 255, 255, 0.25 * room_alpha), 1.0);
            } else {
                d2d.draw_card(
                    av_prev,
                    10.0,
                    rgba(26, 26, 33, room_alpha),
                    rgba(14, 14, 18, room_alpha),
                    rgba(255, 255, 255, 0.16 * room_alpha),
                    with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
                );
                for (bi, bh) in [8.0f32, 14.0, 20.0, 13.0, 7.0].iter().enumerate() {
                    let bx = av_prev.left + 8.0 + bi as f32 * 5.0;
                    let by = av_prev.top + 20.0 - bh / 2.0;
                    d2d.fill_round_rect(RectF::new(bx, by, bx + 2.8, by + bh), 1.4, rgba(250, 250, 255, 0.9 * room_alpha));
                }
            }
            let has_av = ui.state.app_avatar_path.is_some();
            let b_pick_av = RectF::new(
                if has_av { c2.right - 270.0 } else { c2.right - 178.0 },
                av_y + 4.0,
                if has_av { c2.right - 114.0 } else { c2.right - 16.0 },
                av_y + 36.0,
            );
            let h_pav = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 945, b_pick_av.contains(mx, my));
            d2d.draw_button_alpha(
                b_pick_av,
                8.0,
                h_pav,
                ButtonStyle::SoftActive,
                if is_en { "Choose avatar…" } else { "Выбрать аватарку…" },
                FontKind::Badge,
                room_alpha,
            );
            if let Some(cb) = b_pick_av.intersect(list_r) {
                ui.hit_zones.push((945, cb, HitAction::PickAppAvatar));
            }
            if has_av {
                let b_clr_av = RectF::new(c2.right - 106.0, av_y + 4.0, c2.right - 16.0, av_y + 36.0);
                let h_cav = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 946, b_clr_av.contains(mx, my));
                d2d.draw_button_alpha(
                    b_clr_av,
                    8.0,
                    h_cav,
                    ButtonStyle::Default,
                    if is_en { "Reset" } else { "Сбросить" },
                    FontKind::Badge,
                    room_alpha,
                );
                if let Some(cb) = b_clr_av.intersect(list_r) {
                    ui.hit_zones.push((946, cb, HitAction::ClearAppAvatar));
                }
            }

            // Карточка 4: Эквалайзер в приложении (Монохром / Авто / Под обложку / Кисточка + живой предпросмотр)
            let c3_top = c2.bottom + gap;
            let c3 = RectF::new(list_r.left + slide_x, c3_top, list_r.right + slide_x, c3_top + eq_card_h);
            d2d.draw_card(
                c3,
                14.0,
                st_top,
                st_bot,
                rgba(255, 255, 255, 0.12 * room_alpha),
                with_alpha_helper(COLOR_HIGHLIGHT, room_alpha),
            );
            d2d.draw_text(
                if is_en { "Equalizer Studio" } else { "Эквалайзер в приложении" },
                RectF::new(c3.left + 16.0, c3.top + 11.0, c3.right - 16.0, c3.top + 37.0),
                FontKind::Bold,
                with_alpha_helper(COLOR_TEXT, room_alpha),
                HAlign::Left,
            );
            d2d.draw_line((c3.left + 14.0, c3.top + 44.0), (c3.right - 14.0, c3.top + 44.0), rgba(255, 255, 255, 0.08 * room_alpha), 1.0);

            // 4 кнопки режимов эквалайзера
            let em_y = c3.top + 56.0;
            let em_gap = 8.0;
            let em_w = ((c3.width() - 32.0 - em_gap * 3.0) / 4.0).max(70.0);
            let eq_modes: [(EqColorMode, &str, u64); 4] = [
                (EqColorMode::Monochrome, if is_en { "Monochrome" } else { "Монохром" }, 960),
                (EqColorMode::Auto, if is_en { "Auto Color" } else { "Авто-цвет" }, 961),
                (EqColorMode::Cover, if is_en { "Cover Match" } else { "Под обложку" }, 962),
                (EqColorMode::CustomBrush, if is_en { "Brush Paint" } else { "Кисточка" }, 963),
            ];
            for (ei, &(mode_v, lbl, hid)) in eq_modes.iter().enumerate() {
                let bx = c3.left + 16.0 + ei as f32 * (em_w + em_gap);
                let br = RectF::new(bx, em_y, bx + em_w, em_y + 30.0);
                let he = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, hid, br.contains(mx, my));
                d2d.draw_button_alpha(
                    br,
                    8.0,
                    he,
                    if ui.state.eq_color_mode == mode_v { ButtonStyle::Accent } else { ButtonStyle::Default },
                    lbl,
                    FontKind::Badge,
                    room_alpha,
                );
                if let Some(cb) = br.intersect(list_r) {
                    ui.hit_zones.push((hid, cb, HitAction::SetEqColorMode(mode_v)));
                }
            }

            // Живой интерактивный предпросмотр эквалайзера (можно рисовать кистью прямо по полосам!)
            let prev_r = RectF::new(c3.left + 16.0, em_y + 42.0, c3.right - 16.0, em_y + 132.0);
            ui.eq_preview_rect = prev_r;
            let is_playing_now = ui.audio.shared.is_playing.load(Ordering::Relaxed);
            let (prev_spec, prev_peaks, prev_bass) = if is_playing_now {
                (ui.spectrum_smooth, ui.spectrum_peaks, ui.eq_bass_energy)
            } else {
                let ph = ui.dot_pulse_phase;
                let mut sp = [0.0f32; BANDS];
                let mut pk = [0.0f32; BANDS];
                let beat = (0.5 + 0.5 * (ph * 2.2).sin()).powf(2.4);
                for i in 0..BANDS {
                    let f = i as f32 / BANDS as f32;
                    let bass_boost = (1.0 - f * 1.4).max(0.0) * beat * 0.72;
                    let wave = (0.28 + 0.25 * (ph * 1.6 + f * 7.0).sin().abs()).clamp(0.08, 0.92);
                    sp[i] = (wave + bass_boost).clamp(0.08, 0.96);
                    pk[i] = (sp[i] + 0.08).clamp(0.12, 1.0);
                }
                (sp, pk, (0.18 + beat * 0.80).clamp(0.0, 1.0))
            };
            paint_eq_bars_shared(
                d2d,
                prev_r,
                &prev_spec,
                &prev_peaks,
                prev_bass,
                ui.state.eq_color_mode,
                ui.state.eq_bass_intensity,
                &ui.cover_eq_colors,
                &ui.state.eq_custom_colors,
                ui.eq_auto_hue,
                room_alpha,
            );
            let prev_hint = if ui.state.eq_color_mode == EqColorMode::CustomBrush {
                if is_en { "Click or drag on bars to paint with brush" } else { "Кликните или проведите мышкой по полосам, чтобы раскрасить" }
            } else if is_en {
                "Live bass-intensity preview"
            } else {
                "Живой предпросмотр интенсивности от басов"
            };
            d2d.draw_text(
                prev_hint,
                RectF::new(prev_r.left + 8.0, prev_r.top + 4.0, prev_r.right - 8.0, prev_r.top + 20.0),
                FontKind::Small,
                rgba(220, 224, 240, 0.72 * room_alpha),
                HAlign::Left,
            );

            // Палитра кисточки (только в режиме CustomBrush)
            let mut next_y = prev_r.bottom + 14.0;
            if ui.state.eq_color_mode == EqColorMode::CustomBrush {
                let tight_br = c3.width() < 560.0;
                let w_rst_b = if tight_br { 58.0 } else { 78.0 };
                let w_pick_b = if tight_br { 76.0 } else { 106.0 };
                let b_rst_br = RectF::new(c3.right - 16.0 - w_rst_b, next_y + 1.0, c3.right - 16.0, next_y + 27.0);
                let b_pick_br = RectF::new(b_rst_br.left - 6.0 - w_pick_b, next_y + 1.0, b_rst_br.left - 6.0, next_y + 27.0);
                let brush_swatches: [[u8; 3]; 9] = [
                    [255, 68, 136],
                    [255, 118, 60],
                    [255, 206, 68],
                    [72, 232, 138],
                    [56, 214, 255],
                    [92, 136, 255],
                    [172, 92, 255],
                    [255, 92, 228],
                    [250, 250, 255],
                ];
                let lbl_end = c3.left + if tight_br { 86.0 } else { 112.0 };
                let br_avail = (b_pick_br.left - 8.0 - lbl_end).max(168.0);
                let bsz = if br_avail < 215.0 { 18.0 } else { 22.0 };
                let bgap = ((br_avail - bsz * 9.0) / 8.0).clamp(2.5, 7.0);
                let br_total = bsz * 9.0 + bgap * 8.0;
                let br_start_x = (b_pick_br.left - 8.0 - br_total).max(lbl_end);
                d2d.draw_text(
                    if is_en { "Brush color" } else { "Цвет кисти" },
                    RectF::new(c3.left + 16.0, next_y, (br_start_x - 6.0).max(c3.left + 72.0), next_y + 28.0),
                    FontKind::SemiBold,
                    with_alpha_helper(COLOR_TEXT, 0.92 * room_alpha),
                    HAlign::Left,
                );
                for (bi, &bcol) in brush_swatches.iter().enumerate() {
                    let bx = br_start_x + bi as f32 * (bsz + bgap);
                    let br = RectF::new(bx, next_y + (28.0 - bsz) * 0.5, bx + bsz, next_y + (28.0 + bsz) * 0.5);
                    let cx = (br.left + br.right) * 0.5;
                    let cy = (br.top + br.bottom) * 0.5;
                    let active = ui.eq_brush_color == bcol;
                    let hb = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 970 + bi as u64, br.contains(mx, my));
                    let rr = (bsz * 0.45) + 1.4 * hb;
                    d2d.fill_circle(cx, cy, rr, rgba(bcol[0], bcol[1], bcol[2], room_alpha));
                    if active {
                        d2d.draw_circle(cx, cy, rr + 2.0, rgba(255, 255, 255, 0.96 * room_alpha), 2.0);
                    } else {
                        d2d.draw_circle(cx, cy, rr, rgba(255, 255, 255, (0.22 + 0.35 * hb) * room_alpha), 1.0);
                    }
                    if let Some(cb) = br.intersect(list_r) {
                        ui.hit_zones.push((970 + bi as u64, cb, HitAction::SetEqBrushColor(bcol)));
                    }
                }
                let hpb = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 980, b_pick_br.contains(mx, my));
                let hrb = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 981, b_rst_br.contains(mx, my));
                d2d.draw_button_alpha(b_pick_br, 7.0, hpb, ButtonStyle::Default, if is_en { "Custom…" } else { "Палитра…" }, FontKind::Badge, room_alpha);
                d2d.draw_button_alpha(b_rst_br, 7.0, hrb, ButtonStyle::Default, if is_en { "Reset" } else { "Сброс" }, FontKind::Badge, room_alpha);
                if let Some(cb) = b_pick_br.intersect(list_r) {
                    ui.hit_zones.push((980, cb, HitAction::PickCustomEqBrushColor));
                }
                if let Some(cb) = b_rst_br.intersect(list_r) {
                    ui.hit_zones.push((981, cb, HitAction::ResetEqCustomColors));
                }
                next_y += 42.0;
            }

            // Слайдер зависимости насыщенности цвета от басов (0–100%)
            let eqi_pct = (ui.state.eq_bass_intensity.clamp(0.0, 1.0) * 100.0).round() as i32;
            let eqi_lbl = if is_en {
                format!("Bass color reaction • {}%", eqi_pct)
            } else {
                format!("Зависимость от басов • {}%", eqi_pct)
            };
            let eq_col_active = ui.state.eq_color_mode != EqColorMode::Monochrome;
            let mut eqi_r = zero_r;
            paint_settings_slider(
                d2d,
                &mut eqi_r,
                &eqi_lbl,
                RectF::new(c3.left + 16.0, next_y, c3.left + 250.0, next_y + 24.0),
                c3.left + 258.0,
                c3.right - 16.0,
                next_y + 12.0,
                sl_anim[18],
                rgba(250, 250, 255, if eq_col_active { 0.92 } else { 0.42 } * room_alpha),
                eq_col_active,
                ui.dragging_eq_intensity,
                &mut ui.hover_slots,
                ui.last_dt,
                982,
                mx,
                my,
                room_alpha,
            );
            ui.eq_intensity_slider_rect = eqi_r;
        }
    }
}

unsafe fn show_track_group_menu(hwnd: HWND, ui: &mut UiState, track_idx: usize) {
    let Some(t) = ui.tracks.get(track_idx) else { return };
    let fname = t.file_name.clone();
    ui.context_track_idx = Some(track_idx);

    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }

    for (gi, g) in ui.state.groups.iter().enumerate().take(450) {
        let in_grp = g.tracks.iter().any(|n| n == &fname);
        let label = if in_grp {
            format!("✓ {}", g.name)
        } else {
            format!("   {}", g.name)
        };
        let w = wide(&label);
        AppendMenuW(menu, MF_STRING, GROUP_MENU_BASE + gi, w.as_ptr());
    }
    if !ui.state.groups.is_empty() {
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    }
    let is_en = ui.state.language.is_en();
    let w_new = wide(if is_en { "+ Create new group with this track" } else { "+ Создать новую группу с этим треком" });
    AppendMenuW(menu, MF_STRING, GROUP_MENU_NEW, w_new.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    let w_lyr = wide(if is_en { "📝 Find lyrics (LRC)" } else { "📝 Подобрать субтитры (LRC)" });
    AppendMenuW(menu, MF_STRING, TRACK_MENU_LYRICS, w_lyr.as_ptr());
    let w_del = wide(if is_en { "🗑 Delete track from PC" } else { "🗑 Удалить песню с ПК" });
    AppendMenuW(menu, MF_STRING, TRACK_MENU_DELETE, w_del.as_ptr());

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, ptr::null());
    DestroyMenu(menu);
}

unsafe fn pick_image_dialog_titled(hwnd: HWND, title_str: &str) -> Option<PathBuf> {
    let mut file_buf = vec![0u16; 520];
    let filter_str = if is_en_global() {
        "Images (*.png;*.jpg;*.jpeg;*.webp;*.bmp)\0*.png;*.jpg;*.jpeg;*.webp;*.bmp\0All files (*.*)\0*.*\0\0"
    } else {
        "Изображения (*.png;*.jpg;*.jpeg;*.webp;*.bmp)\0*.png;*.jpg;*.jpeg;*.webp;*.bmp\0Все файлы (*.*)\0*.*\0\0"
    };
    let filter: Vec<u16> = filter_str.encode_utf16().collect();
    let title = wide(title_str);
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = hwnd;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = 0x0000_1000 | 0x0000_0800 | 0x0000_0008; // OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR

    if GetOpenFileNameW(&mut ofn) != 0 {
        let len = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        Some(PathBuf::from(std::ffi::OsString::from_wide(&file_buf[..len])))
    } else {
        None
    }
}

unsafe fn pick_image_dialog(hwnd: HWND) -> Option<PathBuf> {
    pick_image_dialog_titled(
        hwnd,
        if is_en_global() { "Choose group avatar" } else { "Выберите аватарку для группы" },
    )
}

unsafe fn pick_color_dialog(hwnd: HWND, initial: [u8; 3]) -> Option<[u8; 3]> {
    static mut CUSTOM_COLORS: [u32; 16] = [
        0x000B_0909, 0x0020_100A, 0x0022_0D12, 0x0014_1809,
        0x0012_0B1E, 0x000E_121A, 0x0020_1A18, 0x002A_0C1C,
        0x0022_1809, 0x0016_161A, 0x0028_282E, 0x0038_3842,
        0x0040_4040, 0x0060_6060, 0x0090_9090, 0x00FF_FFFF,
    ];
    let init_colorref =
        (initial[0] as u32) | ((initial[1] as u32) << 8) | ((initial[2] as u32) << 16);
    let mut cc: CHOOSECOLORW = std::mem::zeroed();
    cc.lStructSize = std::mem::size_of::<CHOOSECOLORW>() as u32;
    cc.hwndOwner = hwnd;
    cc.rgbResult = init_colorref;
    cc.lpCustColors = core::ptr::addr_of_mut!(CUSTOM_COLORS) as *mut u32;
    cc.Flags = 0x0000_0003; // CC_RGBINIT | CC_FULLOPEN
    if ChooseColorW(&mut cc) != 0 {
        let r = (cc.rgbResult & 0xFF) as u8;
        let g = ((cc.rgbResult >> 8) & 0xFF) as u8;
        let b = ((cc.rgbResult >> 16) & 0xFF) as u8;
        Some([r, g, b])
    } else {
        None
    }
}

fn draw_search_icon(d2d: &D2DContext, cx: f32, cy: f32, col: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F) {
    d2d.draw_circle(cx - 1.5, cy - 1.5, 4.5, col, 1.4);
    d2d.draw_line((cx + 1.8, cy + 1.8), (cx + 5.5, cy + 5.5), col, 1.4);
}

unsafe fn pick_folder_dialog(hwnd: HWND) -> Option<PathBuf> {
    let title = wide(if is_en_global() { "Choose music folder" } else { "Выберите папку с музыкой" });
    let mut bi: BROWSEINFOW = std::mem::zeroed();
    bi.hwndOwner = hwnd;
    bi.lpszTitle = title.as_ptr();
    bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    let pidl = SHBrowseForFolderW(&mut bi);
    if pidl.is_null() {
        return None;
    }
    let mut buf = [0u16; 520];
    let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr());
    CoTaskMemFree(pidl as *mut _);
    if ok == 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(std::ffi::OsString::from_wide(&buf[..len])))
}

unsafe fn force_window_to_front(hwnd: HWND) {
    let fg = GetForegroundWindow();
    let fg_tid = if !fg.is_null() {
        GetWindowThreadProcessId(fg, ptr::null_mut())
    } else {
        0
    };
    let cur_tid = GetCurrentThreadId();
    let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(fg_tid, cur_tid, 1) != 0;
    ShowWindow(hwnd, SW_RESTORE);
    ShowWindow(hwnd, SW_SHOW);
    SetWindowPos(
        hwnd,
        HWND_TOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
    );
    SetWindowPos(
        hwnd,
        HWND_NOTOPMOST,
        0,
        0,
        0,
        0,
        SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
    );
    SetForegroundWindow(hwnd);
    BringWindowToTop(hwnd);
    if attached {
        AttachThreadInput(fg_tid, cur_tid, 0);
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

unsafe fn add_tray_icon(hwnd: HWND, hicon: windows_sys::Win32::UI::WindowsAndMessaging::HICON, is_en: bool) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_APP_TRAY;
    nid.hIcon = hicon;
    let tip = wide(if is_en {
        "Derzan Sound — playing in background"
    } else {
        "Derzan Sound — музыка играет в фоне"
    });
    let copy_len = tip.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn update_tray_tooltip(hwnd: HWND, is_en: bool) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_TIP;
    let tip = wide(if is_en {
        "Derzan Sound — playing in background"
    } else {
        "Derzan Sound — музыка играет в фоне"
    });
    let copy_len = tip.len().min(nid.szTip.len());
    nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn show_tray_menu(hwnd: HWND, ui: &UiState) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let playing = ui.audio.shared.is_playing.load(Ordering::Relaxed);
    let pill_vis = ui.pill.as_ref().map(|p| p.is_visible()).unwrap_or(false);
    let is_en = ui.state.language.is_en();

    let s_open = wide(if is_en { "Open Derzan Sound" } else { "Открыть Derzan Sound" });
    let s_play = wide(if playing {
        if is_en { "Pause" } else { "Пауза" }
    } else if is_en {
        "Resume"
    } else {
        "Продолжить"
    });
    let s_next = wide(if is_en { "Next track" } else { "Следующий трек" });
    let s_pill = wide(if pill_vis {
        if is_en { "Hide pill" } else { "Скрыть пилюлю" }
    } else if is_en {
        "Show pill"
    } else {
        "Показать пилюлю"
    });
    let s_exit = wide(if is_en { "Exit (stop music)" } else { "Выход (остановить музыку)" });

    AppendMenuW(menu, MF_STRING, TRAY_CMD_OPEN, s_open.as_ptr());
    AppendMenuW(menu, MF_STRING, TRAY_CMD_PLAY_PAUSE, s_play.as_ptr());
    AppendMenuW(menu, MF_STRING, TRAY_CMD_NEXT, s_next.as_ptr());
    AppendMenuW(menu, MF_STRING, TRAY_CMD_TOGGLE_PILL, s_pill.as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    AppendMenuW(menu, MF_STRING, TRAY_CMD_EXIT, s_exit.as_ptr());

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, ptr::null());
    DestroyMenu(menu);
}


fn online_source_style(src: online::OnlineSource, is_en: bool) -> (&'static str, D2D1_COLOR_F, D2D1_COLOR_F) {
    match src {
        online::OnlineSource::Mp3Catalog => (
            if is_en { "DEEZER" } else { "КАТАЛОГ" },
            rgba(162, 134, 255, 0.16),
            rgba(212, 194, 255, 0.96),
        ),
        online::OnlineSource::SoundCloud => (
            "SOUNDCLOUD",
            rgba(255, 134, 72, 0.16),
            rgba(255, 188, 148, 0.96),
        ),
        online::OnlineSource::YouTube => (
            "YOUTUBE",
            rgba(255, 90, 102, 0.16),
            rgba(255, 162, 168, 0.96),
        ),
    }
}

fn collect_filtered_online_tracks(ui: &UiState) -> Vec<online::OnlineTrack> {
    match ui.online_filter {
        OnlineFilter::All => {
            // Умное чередование: Каталог (мгновенное превью) -> SoundCloud (полные треки/ремиксы) -> YouTube
            let order = [0usize, 2, 1];
            let max_len = order.iter().map(|&i| ui.online_results[i].len()).max().unwrap_or(0);
            let mut out = Vec::with_capacity(
                ui.online_results[0].len() + ui.online_results[1].len() + ui.online_results[2].len(),
            );
            for idx in 0..max_len {
                for &src_i in &order {
                    if let Some(tr) = ui.online_results[src_i].get(idx) {
                        out.push(tr.clone());
                    }
                }
            }
            out
        }
        OnlineFilter::Catalog => ui.online_results[0].clone(),
        OnlineFilter::SoundCloud => ui.online_results[2].clone(),
        OnlineFilter::YouTube => ui.online_results[1].clone(),
        OnlineFilter::Lyrics => Vec::new(),
    }
}

fn paint_online_panel(d2d: &D2DContext, ui: &mut UiState, mx: f32, my: f32) {
    let is_en = ui.state.language.is_en();
    let lr = ui.list_rect;
    ui.max_scroll = 0.0;
    ui.online_seek_bars.clear();
    ui.online_vol_bars.clear();
    ui.import_list_rect = RectF::new(0.0, 0.0, 0.0, 0.0);
    ui.online_list_rect = RectF::new(0.0, 0.0, 0.0, 0.0);

    // ── 1. Верхняя капсула режимов: Поиск треков | Импорт плейлиста + статус LRC ──
    let cap_w = (if is_en { 310.0_f32 } else { 326.0_f32 }).min(lr.width());
    let cap_r = RectF::new(lr.left, lr.top, lr.left + cap_w, lr.top + 32.0);
    d2d.fill_round_rect(cap_r, 10.0, rgba(255, 255, 255, 0.04));
    d2d.draw_round_rect(cap_r, 10.0, rgba(255, 255, 255, 0.08), 1.0);

    let half_w = (cap_r.width() - 6.0) * 0.5;
    let b_mode_search = RectF::new(cap_r.left + 3.0, cap_r.top + 3.0, cap_r.left + 3.0 + half_w, cap_r.bottom - 3.0);
    let b_mode_import = RectF::new(b_mode_search.right, cap_r.top + 3.0, cap_r.right - 3.0, cap_r.bottom - 3.0);
    let hs_m = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9090, b_mode_search.contains(mx, my));
    let hi_m = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9091, b_mode_import.contains(mx, my));

    let active_pill = if !ui.online_import_mode { b_mode_search } else { b_mode_import };
    d2d.fill_round_rect(active_pill, 7.5, COLOR_TEXT);

    if ui.online_import_mode && hs_m > 0.02 {
        d2d.fill_round_rect(b_mode_search, 7.5, rgba(255, 255, 255, 0.06 * hs_m));
    }
    if !ui.online_import_mode && hi_m > 0.02 {
        d2d.fill_round_rect(b_mode_import, 7.5, rgba(255, 255, 255, 0.06 * hi_m));
    }

    d2d.draw_text(
        if is_en { "Track Search" } else { "Поиск треков" },
        b_mode_search,
        FontKind::Badge,
        if !ui.online_import_mode { rgb(10, 10, 14) } else { lerp_color(COLOR_MUTED, COLOR_TEXT, hs_m) },
        HAlign::Center,
    );
    d2d.draw_text(
        if is_en { "Import Link" } else { "Импорт по ссылке" },
        b_mode_import,
        FontKind::Badge,
        if ui.online_import_mode { rgb(10, 10, 14) } else { lerp_color(COLOR_MUTED, COLOR_TEXT, hi_m) },
        HAlign::Center,
    );
    ui.hit_zones.push((9090, b_mode_search, HitAction::OnlineModeSearch));
    ui.hit_zones.push((9091, b_mode_import, HitAction::OnlineModeImport));

    // Справа от капсулы: прикреплённый LRC-бейдж или компактная статистика
    if !ui.online_import_mode && lr.right - cap_r.right > 130.0 {
        if let Some(lrc_i) = ui.selected_online_lrc {
            let lrc_label = ui
                .online_lyrics
                .get(lrc_i)
                .map(|c| {
                    let prefix = if is_en { "✓ LRC: " } else { "✓ LRC: " };
                    let short: String = c.track_name.chars().take(20).collect();
                    format!("{prefix}{short}")
                })
                .unwrap_or_else(|| if is_en { "✓ LRC attached" } else { "✓ LRC прикреплён" }.to_string());
            let chip_w = (d2d.measure_text_width(&lrc_label, FontKind::Badge) + 34.0)
                .clamp(120.0, (lr.right - cap_r.right - 12.0).max(120.0));
            let chip_r = RectF::new(lr.right - chip_w, lr.top + 2.0, lr.right, lr.top + 30.0);
            let hc = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9089, chip_r.contains(mx, my));
            d2d.fill_round_rect(chip_r, 8.0, rgba(74, 212, 140, 0.15 + 0.08 * hc));
            d2d.draw_round_rect(chip_r, 8.0, rgba(110, 232, 168, 0.36), 1.0);
            d2d.draw_text(
                &lrc_label,
                RectF::new(chip_r.left + 10.0, chip_r.top, chip_r.right - 24.0, chip_r.bottom),
                FontKind::Badge,
                rgba(164, 245, 200, 0.98),
                HAlign::Left,
            );
            d2d.draw_icon_close(chip_r.right - 13.0, (chip_r.top + chip_r.bottom) * 0.5, 4.2, rgba(164, 245, 200, 0.85));
            ui.hit_zones.push((9089, chip_r, HitAction::OnlineClearSelectedLrc));
        } else {
            let total_tracks = ui.online_results[0].len() + ui.online_results[1].len() + ui.online_results[2].len();
            let any_loading = ui.online_loading.iter().any(|&b| b) || ui.online_lyrics_loading;
            let info_str = if any_loading {
                if is_en { "Searching platforms…".to_string() } else { "Ищем на площадках…".to_string() }
            } else if total_tracks > 0 {
                if is_en {
                    format!("{total_tracks} tracks  •  {} lyrics", ui.online_lyrics.len())
                } else {
                    format!("{total_tracks} треков  •  {} титров", ui.online_lyrics.len())
                }
            } else {
                "Deezer • SoundCloud • YouTube • LRC".to_string()
            };
            d2d.draw_text(
                &info_str,
                RectF::new(cap_r.right + 12.0, lr.top, lr.right, lr.top + 32.0),
                FontKind::Mono,
                COLOR_FAINT,
                HAlign::Right,
            );
        }
    }

    let content_top = lr.top + 42.0;
    if ui.online_import_mode {
        paint_online_import_panel(d2d, ui, lr, content_top, mx, my);
        return;
    }

    // ── 2. Hero-строка поиска (44px, аккуратная глубина и тактильная кнопка) ──
    let search_h = 44.0;
    let btn_go_w = 108.0;
    let btn_go = RectF::new(lr.right - btn_go_w, content_top, lr.right, content_top + search_h);
    let box_r = RectF::new(lr.left, content_top, btn_go.left - 10.0, content_top + search_h);
    ui.online_search_box_rect = box_r;

    let h_box = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9001, box_r.contains(mx, my));
    let (sb_top, sb_bot) = ui.tint_card_grad(rgb(21, 22, 29), rgb(14, 15, 20));
    d2d.fill_round_grad(box_r, 12.0, sb_top, sb_bot);
    let border = if ui.online_search_focused {
        rgba(240, 242, 255, 0.62)
    } else {
        lerp_color(rgba(255, 255, 255, 0.10), rgba(255, 255, 255, 0.24), h_box)
    };
    d2d.draw_round_rect(box_r, 12.0, border, if ui.online_search_focused { 1.35 } else { 1.0 });

    let icon_col = if ui.online_search_focused { COLOR_TEXT } else { COLOR_MUTED };
    draw_search_icon(d2d, box_r.left + 18.0, box_r.top + search_h * 0.5, icon_col);

    let text_r = RectF::new(box_r.left + 38.0, box_r.top, box_r.right - 34.0, box_r.bottom);
    ui.online_text_rect = text_r;
    let ph = if is_en {
        "Track name, artist, or lyrics — press Enter…"
    } else {
        "Название трека, артист или строчка — нажмите Enter…"
    };
    draw_editable_text(
        d2d,
        &ui.online_query,
        ph,
        text_r,
        FontKind::Regular,
        ui.online_search_focused,
        &mut ui.online_cur,
        ui.caret_blink_t,
        COLOR_TEXT,
        COLOR_FAINT,
    );
    ui.hit_zones.push((9001, box_r, HitAction::OnlineSearchBox));
    if !ui.online_query.is_empty() {
        let clr_r = RectF::new(box_r.right - 32.0, box_r.top + 6.0, box_r.right - 6.0, box_r.bottom - 6.0);
        let h_clr = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9002, clr_r.contains(mx, my));
        if h_clr > 0.02 {
            d2d.fill_round_rect(clr_r, 7.0, rgba(255, 255, 255, 0.08 * h_clr));
        }
        d2d.draw_icon_close(
            (clr_r.left + clr_r.right) * 0.5,
            (clr_r.top + clr_r.bottom) * 0.5,
            5.0,
            lerp_color(COLOR_MUTED, COLOR_TEXT, h_clr),
        );
        ui.hit_zones.push((9002, clr_r, HitAction::OnlineClearSearch));
    }

    let any_searching = ui.online_loading.iter().any(|&b| b);
    let h_go = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9003, btn_go.contains(mx, my));
    d2d.draw_button(
        btn_go,
        12.0,
        h_go,
        ButtonStyle::Accent,
        if any_searching {
            if is_en { "Finding…" } else { "Поиск…" }
        } else if is_en {
            "Search"
        } else {
            "Найти"
        },
        FontKind::SemiBold,
    );
    ui.hit_zones.push((9003, btn_go, HitAction::OnlineDoSearch));

    // ── 3. Лента фильтров источников (вместо 4 тесных колонок) ──
    let flt_top = content_top + search_h + 12.0;
    let flt_h = 34.0;
    let total_all = ui.online_results[0].len() + ui.online_results[1].len() + ui.online_results[2].len();
    let flt_defs: [(OnlineFilter, &str, usize, bool); 5] = [
        (OnlineFilter::All, if is_en { "All" } else { "Все" }, total_all, any_searching),
        (OnlineFilter::Catalog, if is_en { "Catalog" } else { "Каталог" }, ui.online_results[0].len(), ui.online_loading[0]),
        (OnlineFilter::SoundCloud, "SoundCloud", ui.online_results[2].len(), ui.online_loading[2]),
        (OnlineFilter::YouTube, "YouTube", ui.online_results[1].len(), ui.online_loading[1]),
        (OnlineFilter::Lyrics, if is_en { "Lyrics" } else { "Субтитры" }, ui.online_lyrics.len(), ui.online_lyrics_loading),
    ];

    let strip_w = lr.width().min(590.0);
    let strip_r = RectF::new(lr.left, flt_top, lr.left + strip_w, flt_top + flt_h);
    d2d.fill_round_rect(strip_r, 10.0, rgba(255, 255, 255, 0.03));
    d2d.draw_round_rect(strip_r, 10.0, rgba(255, 255, 255, 0.06), 1.0);

    let tab_w = (strip_r.width() - 6.0) / 5.0;
    let glide_x = strip_r.left + 3.0 + ui.online_filter_anim.clamp(0.0, 4.0) * tab_w;
    let glide_r = RectF::new(glide_x, strip_r.top + 3.0, glide_x + tab_w, strip_r.bottom - 3.0);
    d2d.fill_round_rect(glide_r, 7.5, rgba(255, 255, 255, 0.13));
    d2d.draw_round_rect(glide_r, 7.5, rgba(255, 255, 255, 0.18), 1.0);

    for (ti, (flt, name, cnt, is_ld)) in flt_defs.iter().enumerate() {
        let tr = RectF::new(
            strip_r.left + 3.0 + ti as f32 * tab_w,
            strip_r.top + 3.0,
            strip_r.left + 3.0 + (ti + 1) as f32 * tab_w,
            strip_r.bottom - 3.0,
        );
        let hf = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9020 + ti as u64, tr.contains(mx, my));
        let act_w = (1.0 - (ui.online_filter_anim - ti as f32).abs()).clamp(0.0, 1.0);
        if act_w < 0.2 && hf > 0.02 {
            d2d.fill_round_rect(tr, 7.5, rgba(255, 255, 255, 0.04 * hf));
        }
        let lbl = if *is_ld {
            format!("{name} …")
        } else if *cnt > 0 {
            format!("{name}  {cnt}")
        } else {
            (*name).to_string()
        };
        let col = lerp_color(lerp_color(COLOR_MUTED, COLOR_TEXT, hf * 0.6), COLOR_TEXT, act_w);
        d2d.draw_text(&lbl, tr, FontKind::Badge, col, HAlign::Center);
        ui.hit_zones.push((9020 + ti as u64, tr, HitAction::OnlineSetFilter(*flt)));
    }

    // ── 4. Определяем, нужна ли нижняя панель предпрослушки (Sticky Preview Dock) ──
    let active_dock_track = ui
        .online_playing_uid
        .as_deref()
        .and_then(|u| ui.find_online_track_cloned(u))
        .or_else(|| ui.online_preview_track_cache.clone());
    let show_dock = active_dock_track.is_some() || ui.online_preview_error.is_some();
    let dock_h = 74.0;
    let dock_gap = 10.0;

    let body_top = flt_top + flt_h + 12.0;
    let body_bottom = if show_dock {
        (lr.bottom - dock_h - dock_gap).max(body_top + 80.0)
    } else {
        lr.bottom
    };
    let body_r = RectF::new(lr.left, body_top, lr.right, body_bottom);
    ui.online_list_rect = body_r;

    let preview_playing = ui.preview_audio.shared.is_playing.load(Ordering::Relaxed);
    let has_selected_lrc = ui.selected_online_lrc.is_some();
    let has_ever_searched = ui.online_search_id > 0;

    // ── 5. Основная область результатов ──
    if ui.online_filter == OnlineFilter::Lyrics {
        paint_online_lyrics_view(d2d, ui, body_r, mx, my, is_en, has_ever_searched);
    } else {
        let tracks_list = collect_filtered_online_tracks(ui);
        if tracks_list.is_empty() {
            ui.online_list_max_scroll = 0.0;
            ui.online_list_scroll = 0.0;
            ui.online_list_scroll_target = 0.0;
            paint_online_empty_or_loading(d2d, ui, body_r, mx, my, is_en, has_ever_searched);
        } else {
            let row_h = 68.0;
            let row_gap = 6.0;
            let total_h = (tracks_list.len() as f32 * (row_h + row_gap) - row_gap).max(0.0);
            let max_s = (total_h - body_r.height()).max(0.0);
            ui.online_list_max_scroll = max_s;
            ui.online_list_scroll_target = ui.online_list_scroll_target.clamp(0.0, max_s);
            ui.online_list_scroll = ui.online_list_scroll.clamp(0.0, max_s);

            let sb_reserve = if max_s > 1.0 { 10.0 } else { 0.0 };
            let list_inner_r = RectF::new(body_r.left, body_r.top, body_r.right - sb_reserve, body_r.bottom);

            d2d.push_clip(body_r);
            for (idx, tr) in tracks_list.iter().enumerate() {
                let ry = body_r.top + idx as f32 * (row_h + row_gap) - ui.online_list_scroll;
                if ry + row_h < body_r.top - 4.0 || ry > body_r.bottom + 4.0 {
                    continue;
                }
                let row = RectF::new(list_inner_r.left, ry, list_inner_r.right, ry + row_h);
                let hovered = body_r.contains(mx, my) && row.contains(mx, my);
                let id_base = 91000 + (idx as u64) * 10;
                let hw = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, id_base, hovered);

                let is_this_cur = ui.online_playing_uid.as_deref() == Some(tr.uid.as_str());
                let is_this_playing = is_this_cur && preview_playing;

                let (ct, cb) = ui.tint_card_grad(
                    if is_this_cur {
                        lerp_color(rgb(27, 28, 38), rgb(32, 34, 46), hw)
                    } else {
                        lerp_color(rgb(19, 20, 26), rgb(25, 26, 34), hw)
                    },
                    if is_this_cur {
                        lerp_color(rgb(17, 18, 25), rgb(21, 22, 30), hw)
                    } else {
                        lerp_color(rgb(13, 14, 19), rgb(17, 18, 24), hw)
                    },
                );
                let border_col = if is_this_cur {
                    rgba(255, 255, 255, 0.34)
                } else {
                    lerp_color(rgba(255, 255, 255, 0.06), rgba(255, 255, 255, 0.16), hw)
                };
                d2d.draw_card(row, 12.0, ct, cb, border_col, rgba(255, 255, 255, 0.04));

                // Клик по самой карточке трека (кроме кнопки Скачать, которая добавляется позже поверх)
                // сразу запускает / ставит на паузу предпрослушку
                if let Some(clip_row) = row.intersect(body_r) {
                    ui.hit_zones.push((id_base, clip_row, HitAction::OnlineTogglePlay(tr.uid.clone())));
                }

                if is_this_cur {
                    let accent_bar = RectF::new(row.left + 1.5, row.top + 14.0, row.left + 4.5, row.bottom - 14.0);
                    d2d.fill_round_rect(accent_bar, 1.5, COLOR_TEXT);
                }

                // Обложка 48x48 слева (клик по обложке тоже запускает превью!)
                let av_sz = 48.0;
                let av_r = RectF::new(row.left + 11.0, row.top + 10.0, row.left + 11.0 + av_sz, row.top + 10.0 + av_sz);
                if let Some(Some(bmp)) = ui.online_covers.get(&tr.uid) {
                    d2d.draw_bitmap_rounded(bmp, av_r, 9.0, 1.0);
                } else {
                    d2d.fill_round_grad(av_r, 9.0, rgb(32, 33, 44), rgb(18, 19, 26));
                    let acx = (av_r.left + av_r.right) * 0.5;
                    let acy = (av_r.top + av_r.bottom) * 0.5;
                    d2d.draw_circle(acx, acy, 9.0, rgba(255, 255, 255, 0.22), 1.4);
                    d2d.fill_circle(acx, acy, 2.6, rgba(255, 255, 255, 0.30));
                }
                d2d.draw_round_rect(av_r, 9.0, rgba(255, 255, 255, 0.14), 1.0);

                // Оверлей Play/Pause на обложке при наведении или активности
                let show_cov_overlay = hw > 0.06 || is_this_cur || tr.preview_loading;
                if show_cov_overlay {
                    let ov_alpha = if is_this_cur || tr.preview_loading { 0.56 } else { 0.52 * hw };
                    d2d.fill_round_rect(av_r, 9.0, rgba(8, 8, 12, ov_alpha));
                    let acx = (av_r.left + av_r.right) * 0.5;
                    let acy = (av_r.top + av_r.bottom) * 0.5;
                    let fg = rgba(255, 255, 255, if is_this_cur || tr.preview_loading { 0.96 } else { 0.92 * hw });
                    if tr.preview_loading {
                        d2d.draw_text("…", av_r, FontKind::SemiBold, fg, HAlign::Center);
                    } else if is_this_playing {
                        d2d.draw_icon_pause(acx, acy, 6.2, fg);
                    } else {
                        d2d.draw_icon_play(acx, acy, 6.6, fg);
                    }
                }
                if let Some(clip_av) = av_r.intersect(body_r) {
                    ui.hit_zones.push((id_base + 3, clip_av, HitAction::OnlineTogglePlay(tr.uid.clone())));
                }

                // Правая группа кнопок: [Длительность + мини-EQ] [▶ Превью] [⬇ Скачать]
                let dl_w = if has_selected_lrc { 126.0 } else { 112.0 };
                let btn_dl = RectF::new(row.right - 10.0 - dl_w, row.top + 17.0, row.right - 10.0, row.top + 51.0);
                let btn_play = RectF::new(btn_dl.left - 8.0 - 34.0, row.top + 17.0, btn_dl.left - 8.0, row.top + 51.0);
                let dur_w = if is_this_playing { 74.0 } else { 52.0 };
                let dur_r = RectF::new(btn_play.left - 10.0 - dur_w, row.top + 16.0, btn_play.left - 10.0, row.top + 52.0);

                // Кнопка Скачать
                let h_dl = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, id_base + 2, btn_dl.contains(mx, my));
                if tr.downloaded {
                    d2d.fill_round_rect(btn_dl, 9.0, rgba(74, 212, 140, 0.14));
                    d2d.draw_round_rect(btn_dl, 9.0, rgba(110, 232, 168, 0.34), 1.0);
                    d2d.draw_text(
                        if is_en { "✓ Saved" } else { "✓ В папке" },
                        btn_dl,
                        FontKind::Badge,
                        rgba(162, 244, 198, 0.96),
                        HAlign::Center,
                    );
                } else {
                    let (dl_lbl, dl_style) = if tr.downloading {
                        (if is_en { "Saving…" } else { "Качаю…" }, ButtonStyle::Default)
                    } else if tr.error.is_some() {
                        (if is_en { "Retry" } else { "Повторить" }, ButtonStyle::Default)
                    } else if has_selected_lrc {
                        (if is_en { "Save + LRC" } else { "Скачать + LRC" }, ButtonStyle::Accent)
                    } else {
                        (if is_en { "Download" } else { "Скачать" }, ButtonStyle::SoftActive)
                    };
                    d2d.draw_button(btn_dl, 9.0, h_dl, dl_style, dl_lbl, FontKind::Badge);
                    if let Some(clip_d) = btn_dl.intersect(body_r) {
                        ui.hit_zones.push((id_base + 2, clip_d, HitAction::OnlineDownload(tr.uid.clone())));
                    }
                }

                // Кнопка предпрослушки ▶ / ❚❚
                let h_p = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, id_base + 1, btn_play.contains(mx, my));
                d2d.draw_button(
                    btn_play,
                    9.0,
                    h_p,
                    if is_this_cur { ButtonStyle::Accent } else { ButtonStyle::Default },
                    if tr.preview_loading { "…" } else { "" },
                    FontKind::Badge,
                );
                if !tr.preview_loading {
                    let pcx = (btn_play.left + btn_play.right) * 0.5;
                    let pcy = (btn_play.top + btn_play.bottom) * 0.5;
                    let pfg = if is_this_cur { rgb(9, 9, 13) } else { COLOR_TEXT };
                    if is_this_playing {
                        d2d.draw_icon_pause(pcx, pcy, 5.4, pfg);
                    } else {
                        d2d.draw_icon_play(pcx, pcy, 5.8, pfg);
                    }
                }
                if let Some(clip_p) = btn_play.intersect(body_r) {
                    ui.hit_zones.push((id_base + 1, clip_p, HitAction::OnlineTogglePlay(tr.uid.clone())));
                }

                // Длительность + живой 3-полосный мини-эквалайзер для играющего трека
                if is_this_playing {
                    let eq_x = dur_r.left;
                    let eq_base_y = row.top + 42.0;
                    for b in 0..3 {
                        let lvl = ui.online_preview_spec[b * 3 + 1].clamp(0.15, 1.0);
                        let bh = (4.0 + lvl * 14.0).min(18.0);
                        let br = RectF::new(eq_x + b as f32 * 5.0, eq_base_y - bh, eq_x + b as f32 * 5.0 + 3.0, eq_base_y);
                        d2d.fill_round_rect(br, 1.5, COLOR_TEXT);
                    }
                }
                let dur_str = if tr.duration_secs > 1.0 {
                    metadata::format_time(tr.duration_secs)
                } else {
                    "--:--".to_string()
                };
                d2d.draw_text(&dur_str, dur_r, FontKind::Mono, if is_this_cur { COLOR_TEXT } else { COLOR_MUTED }, HAlign::Right);

                // Центр строки: Название + (Бейдж источника • Артист / Статус / Ошибка)
                let text_l = av_r.right + 12.0;
                let text_r = (dur_r.left - 10.0).max(text_l + 60.0);

                let main_title = if !tr.title.trim().is_empty() {
                    tr.title.as_str()
                } else {
                    tr.full_title.as_str()
                };
                d2d.draw_text(
                    main_title,
                    RectF::new(text_l, row.top + 11.0, text_r, row.top + 33.0),
                    FontKind::SemiBold,
                    COLOR_TEXT,
                    HAlign::Left,
                );

                // Нижняя мета-строка
                let meta_y = row.top + 36.0;
                let meta_h = 20.0;
                let (src_lbl, src_bg, src_fg) = online_source_style(tr.source, is_en);
                let badge_w = (d2d.measure_text_width(src_lbl, FontKind::Badge) + 14.0).clamp(52.0, 92.0);
                let badge_r = RectF::new(text_l, meta_y + 1.0, (text_l + badge_w).min(text_r), meta_y + meta_h - 1.0);
                d2d.fill_round_rect(badge_r, 5.5, src_bg);
                d2d.draw_text(src_lbl, badge_r, FontKind::Badge, src_fg, HAlign::Center);

                let mut sub_x = badge_r.right + 8.0;

                // Пометка 30с для коротких Go+ превью SoundCloud
                if tr.source == online::OnlineSource::SoundCloud
                    && tr.duration_secs > 1.0
                    && tr.duration_secs <= 31.5
                    && sub_x + 48.0 < text_r
                {
                    let sn_lbl = if is_en { "30s" } else { "30с" };
                    let sn_r = RectF::new(sub_x, meta_y + 1.0, sub_x + 32.0, meta_y + meta_h - 1.0);
                    d2d.fill_round_rect(sn_r, 5.5, rgba(255, 200, 90, 0.14));
                    d2d.draw_text(sn_lbl, sn_r, FontKind::Badge, rgba(246, 214, 134, 0.94), HAlign::Center);
                    sub_x = sn_r.right + 8.0;
                }

                if sub_x + 20.0 < text_r {
                    let sub_rect = RectF::new(sub_x, meta_y, text_r, meta_y + meta_h);
                    if tr.preview_loading {
                        d2d.draw_text(
                            if is_en { "Loading preview…" } else { "Загружаем превью…" },
                            sub_rect,
                            FontKind::Small,
                            rgba(186, 208, 255, 0.92),
                            HAlign::Left,
                        );
                    } else if let Some(ref err) = tr.error {
                        d2d.draw_text(err, sub_rect, FontKind::Small, rgba(255, 148, 146, 0.95), HAlign::Left);
                    } else if !tr.artist.trim().is_empty() {
                        d2d.draw_text(&tr.artist, sub_rect, FontKind::Small, COLOR_MUTED, HAlign::Left);
                    } else {
                        d2d.draw_text(&tr.full_title, sub_rect, FontKind::Small, COLOR_FAINT, HAlign::Left);
                    }
                }
            }
            d2d.pop_clip();

            // Тонкий аккуратный скроллбар справа
            if max_s > 1.0 {
                let track_h = body_r.height();
                let content_h = track_h + max_s;
                let thumb_h = ((track_h / content_h) * track_h).clamp(28.0, track_h);
                let frac = (ui.online_list_scroll / max_s).clamp(0.0, 1.0);
                let thumb_y = body_r.top + frac * (track_h - thumb_h);
                let sb_r = RectF::new(body_r.right - 5.0, thumb_y, body_r.right - 1.0, thumb_y + thumb_h);
                d2d.fill_round_rect(sb_r, 2.0, rgba(255, 255, 255, 0.22));
            }
        }
    }

    // ── 6. Плавающая студийная панель предпрослушки (Sticky Preview Dock) ──
    if show_dock {
        let dock_r = RectF::new(lr.left, body_r.bottom + dock_gap, lr.right, lr.bottom);
        paint_online_preview_dock(d2d, ui, dock_r, active_dock_track.as_ref(), mx, my, is_en);
    }
}

fn paint_online_empty_or_loading(
    d2d: &D2DContext,
    ui: &mut UiState,
    body_r: RectF,
    mx: f32,
    my: f32,
    is_en: bool,
    has_ever_searched: bool,
) {
    let any_loading = match ui.online_filter {
        OnlineFilter::All => ui.online_loading.iter().any(|&b| b),
        OnlineFilter::Catalog => ui.online_loading[0],
        OnlineFilter::SoundCloud => ui.online_loading[2],
        OnlineFilter::YouTube => ui.online_loading[1],
        OnlineFilter::Lyrics => ui.online_lyrics_loading,
    };
    let specific_err = match ui.online_filter {
        OnlineFilter::Catalog => ui.online_errors[0].as_deref(),
        OnlineFilter::SoundCloud => ui.online_errors[2].as_deref(),
        OnlineFilter::YouTube => ui.online_errors[1].as_deref(),
        OnlineFilter::All => {
            if ui.online_errors.iter().all(|e| e.is_some()) {
                ui.online_errors[0].as_deref()
            } else {
                None
            }
        }
        OnlineFilter::Lyrics => ui.online_lyrics_err.as_deref(),
    };

    if any_loading {
        // Скелетоны загрузки (4 мягких горизонтальных карточки)
        let row_h = 68.0;
        let row_gap = 6.0;
        for i in 0..4 {
            let ry = body_r.top + i as f32 * (row_h + row_gap);
            if ry + row_h > body_r.bottom {
                break;
            }
            let row = RectF::new(body_r.left, ry, body_r.right, ry + row_h);
            let alpha = 1.0 - i as f32 * 0.18;
            d2d.fill_round_rect(row, 12.0, rgba(255, 255, 255, 0.03 * alpha));
            d2d.draw_round_rect(row, 12.0, rgba(255, 255, 255, 0.05 * alpha), 1.0);
            d2d.fill_round_rect(RectF::new(row.left + 11.0, row.top + 10.0, row.left + 59.0, row.top + 58.0), 9.0, rgba(255, 255, 255, 0.05 * alpha));
            d2d.fill_round_rect(RectF::new(row.left + 72.0, row.top + 17.0, (row.left + 280.0 - i as f32 * 24.0).min(row.right - 140.0), row.top + 29.0), 5.0, rgba(255, 255, 255, 0.06 * alpha));
            d2d.fill_round_rect(RectF::new(row.left + 72.0, row.top + 38.0, (row.left + 190.0).min(row.right - 140.0), row.top + 48.0), 5.0, rgba(255, 255, 255, 0.035 * alpha));
        }
        return;
    }

    if let Some(err) = specific_err {
        let card_h = 116.0;
        let cy = (body_r.top + body_r.bottom) * 0.5;
        let card = RectF::new(body_r.left + 20.0, cy - card_h * 0.5, body_r.right - 20.0, cy + card_h * 0.5);
        d2d.draw_card_solid(card, 14.0, rgba(34, 18, 22, 0.72), rgba(255, 115, 115, 0.28), rgba(255, 255, 255, 0.03));
        d2d.draw_text(
            if is_en { "Search failed" } else { "Не удалось выполнить поиск" },
            RectF::new(card.left + 16.0, card.top + 22.0, card.right - 16.0, card.top + 46.0),
            FontKind::SemiBold,
            rgba(255, 175, 175, 0.96),
            HAlign::Center,
        );
        d2d.draw_text(
            err,
            RectF::new(card.left + 16.0, card.top + 50.0, card.right - 16.0, card.bottom - 16.0),
            FontKind::SmallWrap,
            COLOR_MUTED,
            HAlign::Center,
        );
        return;
    }

    if has_ever_searched && !ui.online_query.trim().is_empty() {
        d2d.draw_text(
            if is_en { "Nothing found in this source — try another tab or query" } else { "В этом источнике пусто — попробуй другую вкладку или запрос" },
            body_r,
            FontKind::SmallWrap,
            COLOR_FAINT,
            HAlign::Center,
        );
        return;
    }

    // Приветственное состояние поиска (чистое, с быстрыми примерами в 1 клик)
    let cx = (body_r.left + body_r.right) * 0.5;
    let cy = (body_r.top + body_r.bottom) * 0.5 - 12.0;

    let hero_w = body_r.width().min(560.0);
    let hero_h = 250.0_f32.min(body_r.height() - 12.0);
    let hero = RectF::new(cx - hero_w * 0.5, (cy - hero_h * 0.5).max(body_r.top + 6.0), cx + hero_w * 0.5, (cy + hero_h * 0.5).min(body_r.bottom - 6.0));
    let (ht, hb) = ui.tint_card_grad(rgb(18, 19, 26), rgb(12, 13, 18));
    d2d.draw_card(hero, 16.0, ht, hb, rgba(255, 255, 255, 0.08), rgba(255, 255, 255, 0.04));

    // Значок лупы в светящемся круге
    let icon_cy = hero.top + 44.0;
    d2d.fill_radial_glow(cx, icon_cy, 44.0, 44.0, rgba(255, 255, 255, 0.08));
    d2d.fill_circle(cx, icon_cy, 22.0, rgba(255, 255, 255, 0.06));
    d2d.draw_circle(cx, icon_cy, 22.0, rgba(255, 255, 255, 0.14), 1.0);
    draw_search_icon(d2d, cx, icon_cy, COLOR_TEXT);

    d2d.draw_text(
        if is_en { "Find & preview any track" } else { "Найди и послушай любой трек" },
        RectF::new(hero.left + 20.0, icon_cy + 30.0, hero.right - 20.0, icon_cy + 58.0),
        FontKind::Heading,
        COLOR_TEXT,
        HAlign::Center,
    );
    d2d.draw_text(
        if is_en {
            "Instant preview before download, cover art & ID3 tags, plus synced LRC lyrics"
        } else {
            "Слушай превью перед скачиванием, сохраняй с обложкой и тегами, прикрепляй LRC субтитры"
        },
        RectF::new(hero.left + 24.0, icon_cy + 58.0, hero.right - 24.0, icon_cy + 94.0),
        FontKind::SmallWrap,
        COLOR_MUTED,
        HAlign::Center,
    );

    // Кликабельные чипы для быстрого старта
    let chips = [
        "Pixies - Where Is My Mind",
        "Radiohead - Creep",
        "Crystal Castles - Kerosene",
        "Кино - Группа крови",
    ];
    let chip_y = icon_cy + 106.0;
    if chip_y + 30.0 <= hero.bottom - 14.0 {
        let chip_h = 28.0;
        let gap = 8.0;
        let mut widths = [0.0f32; 4];
        let mut row1_w = 0.0f32;
        let mut row1_cnt = 0usize;
        for (i, q) in chips.iter().enumerate() {
            let w = (d2d.measure_text_width(q, FontKind::Badge) + 22.0).clamp(110.0, 220.0);
            widths[i] = w;
            let next_w = if row1_cnt == 0 { w } else { row1_w + gap + w };
            if next_w <= hero.width() - 36.0 && row1_cnt < 2 {
                row1_w = next_w;
                row1_cnt += 1;
            }
        }
        let mut x1 = cx - row1_w * 0.5;
        for i in 0..row1_cnt {
            let r = RectF::new(x1, chip_y, x1 + widths[i], chip_y + chip_h);
            let hq = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9050 + i as u64, r.contains(mx, my));
            d2d.fill_round_rect(r, 8.0, rgba(255, 255, 255, 0.05 + 0.07 * hq));
            d2d.draw_round_rect(r, 8.0, rgba(255, 255, 255, 0.10 + 0.16 * hq), 1.0);
            d2d.draw_text(chips[i], r, FontKind::Badge, lerp_color(COLOR_MUTED, COLOR_TEXT, hq), HAlign::Center);
            ui.hit_zones.push((9050 + i as u64, r, HitAction::OnlineQuickQuery(chips[i].to_string())));
            x1 += widths[i] + gap;
        }
        if chip_y + chip_h * 2.0 + 8.0 <= hero.bottom - 12.0 && row1_cnt < chips.len() {
            let rem = chips.len() - row1_cnt;
            let row2_w: f32 = (row1_cnt..chips.len()).map(|i| widths[i]).sum::<f32>() + gap * (rem.saturating_sub(1) as f32);
            let mut x2 = cx - row2_w * 0.5;
            let y2 = chip_y + chip_h + 8.0;
            for i in row1_cnt..chips.len() {
                let r = RectF::new(x2, y2, x2 + widths[i], y2 + chip_h);
                let hq = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9050 + i as u64, r.contains(mx, my));
                d2d.fill_round_rect(r, 8.0, rgba(255, 255, 255, 0.05 + 0.07 * hq));
                d2d.draw_round_rect(r, 8.0, rgba(255, 255, 255, 0.10 + 0.16 * hq), 1.0);
                d2d.draw_text(chips[i], r, FontKind::Badge, lerp_color(COLOR_MUTED, COLOR_TEXT, hq), HAlign::Center);
                ui.hit_zones.push((9050 + i as u64, r, HitAction::OnlineQuickQuery(chips[i].to_string())));
                x2 += widths[i] + gap;
            }
        }
    }
}

fn paint_online_lyrics_view(
    d2d: &D2DContext,
    ui: &mut UiState,
    body_r: RectF,
    mx: f32,
    my: f32,
    is_en: bool,
    has_ever_searched: bool,
) {
    let status_h = if ui.online_lrc_status.is_some() { 26.0 } else { 0.0 };
    if let Some(ref st_msg) = ui.online_lrc_status {
        let st_r = RectF::new(body_r.left, body_r.top, body_r.right, body_r.top + 22.0);
        d2d.fill_round_rect(st_r, 6.0, rgba(74, 212, 140, 0.12));
        d2d.draw_text(st_msg, RectF::new(st_r.left + 10.0, st_r.top, st_r.right - 10.0, st_r.bottom), FontKind::Badge, rgba(164, 244, 198, 0.96), HAlign::Left);
    }

    let list_r = RectF::new(body_r.left, body_r.top + status_h, body_r.right, body_r.bottom);
    let lrc_cnt = ui.online_lyrics.len();
    if lrc_cnt == 0 {
        ui.online_list_max_scroll = 0.0;
        ui.online_list_scroll = 0.0;
        ui.online_list_scroll_target = 0.0;
        let msg = if ui.online_lyrics_loading {
            if is_en { "Searching synced lyrics…" } else { "Ищем синхронизированные субтитры…" }
        } else if let Some(ref err) = ui.online_lyrics_err {
            err.as_str()
        } else if !has_ever_searched || ui.online_query.trim().is_empty() {
            if is_en { "Enter a song above to search LRC lyrics" } else { "Введите песню выше, чтобы найти варианты LRC субтитров" }
        } else if is_en {
            "No lyrics found for this query"
        } else {
            "Субтитры по этому запросу не найдены"
        };
        d2d.draw_text(msg, list_r, FontKind::SmallWrap, COLOR_FAINT, HAlign::Center);
        return;
    }

    let card_h = 112.0;
    let card_gap = 8.0;
    let total_h = (lrc_cnt as f32 * (card_h + card_gap) - card_gap).max(0.0);
    let max_s = (total_h - list_r.height()).max(0.0);
    ui.online_list_max_scroll = max_s;
    ui.online_list_scroll_target = ui.online_list_scroll_target.clamp(0.0, max_s);
    ui.online_list_scroll = ui.online_list_scroll.clamp(0.0, max_s);

    let sb_reserve = if max_s > 1.0 { 10.0 } else { 0.0 };
    let cur_track_avail = ui.current_idx.is_some();
    let lrc_snap = ui.online_lyrics.clone();

    d2d.push_clip(list_r);
    for (idx, cand) in lrc_snap.iter().enumerate() {
        let cy = list_r.top + idx as f32 * (card_h + card_gap) - ui.online_list_scroll;
        if cy + card_h < list_r.top - 4.0 || cy > list_r.bottom + 4.0 {
            continue;
        }
        let card = RectF::new(list_r.left, cy, list_r.right - sb_reserve, cy + card_h);
        let hovered = list_r.contains(mx, my) && card.contains(mx, my);
        let id_base = 96000 + (idx as u64) * 10;
        let hw = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, id_base, hovered);
        let is_sel = ui.selected_online_lrc == Some(idx);

        let (ct, cb) = ui.tint_card_grad(
            lerp_color(rgb(20, 21, 28), rgb(26, 27, 36), hw),
            lerp_color(rgb(14, 15, 20), rgb(18, 19, 25), hw),
        );
        let border_col = if is_sel {
            rgba(110, 232, 168, 0.52)
        } else {
            lerp_color(rgba(255, 255, 255, 0.07), rgba(255, 255, 255, 0.18), hw)
        };
        d2d.draw_card(card, 12.0, ct, cb, border_col, rgba(255, 255, 255, 0.04));

        // Правая колонка кнопок
        let act_w = 136.0;
        let act_l = card.right - 12.0 - act_w;
        let b_sel = RectF::new(act_l, card.top + 14.0, card.right - 12.0, card.top + 46.0);
        let b_cur = RectF::new(act_l, card.top + 54.0, card.right - 12.0, card.top + 86.0);

        let hs = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, id_base + 1, b_sel.contains(mx, my));
        d2d.draw_button(
            b_sel,
            8.0,
            hs,
            if is_sel { ButtonStyle::Accent } else { ButtonStyle::Default },
            if is_sel {
                if is_en { "✓ For download" } else { "✓ К скачке" }
            } else if is_en {
                "Attach to DL"
            } else {
                "К скачке"
            },
            FontKind::Badge,
        );
        if let Some(clip_s) = b_sel.intersect(list_r) {
            ui.hit_zones.push((id_base + 1, clip_s, HitAction::OnlineSelectLrc(idx)));
        }

        if cur_track_avail {
            let hc = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, id_base + 2, b_cur.contains(mx, my));
            d2d.draw_button(
                b_cur,
                8.0,
                hc,
                ButtonStyle::SoftActive,
                if is_en { "Apply to playing" } else { "К текущей" },
                FontKind::Badge,
            );
            if let Some(clip_c) = b_cur.intersect(list_r) {
                ui.hit_zones.push((id_base + 2, clip_c, HitAction::OnlineAttachLrcCurrent(idx)));
            }
        }

        // Левая часть: Бейдж + Название + Артист + Превью текста
        let info_r = act_l - 14.0;
        let badge_txt = if cand.synced { "SYNCED LRC" } else { "PLAIN TXT" };
        let bw = if cand.synced { 78.0 } else { 68.0 };
        let badge_r = RectF::new(card.left + 12.0, card.top + 12.0, card.left + 12.0 + bw, card.top + 30.0);
        d2d.fill_round_rect(
            badge_r,
            6.0,
            if cand.synced { rgba(74, 212, 140, 0.16) } else { rgba(255, 255, 255, 0.08) },
        );
        d2d.draw_text(
            badge_txt,
            badge_r,
            FontKind::Badge,
            if cand.synced { rgba(154, 240, 194, 0.96) } else { COLOR_MUTED },
            HAlign::Center,
        );

        let dur_s = if cand.duration_secs > 1.0 {
            metadata::format_time(cand.duration_secs)
        } else {
            "--:--".to_string()
        };
        let hdr_line = format!("{} — {}  •  {}", cand.artist_name, cand.track_name, dur_s);
        d2d.draw_text(
            &hdr_line,
            RectF::new(badge_r.right + 10.0, card.top + 10.0, info_r, card.top + 32.0),
            FontKind::SemiBold,
            COLOR_TEXT,
            HAlign::Left,
        );

        let prev_box = RectF::new(card.left + 12.0, card.top + 38.0, info_r, card.bottom - 12.0);
        d2d.fill_round_rect(prev_box, 8.0, rgba(0, 0, 0, 0.22));
        d2d.draw_text(
            &cand.preview,
            RectF::new(prev_box.left + 10.0, prev_box.top + 5.0, prev_box.right - 10.0, prev_box.bottom - 5.0),
            FontKind::SmallWrap,
            rgba(215, 218, 232, 0.84),
            HAlign::Left,
        );
    }
    d2d.pop_clip();

    if max_s > 1.0 {
        let track_h = list_r.height();
        let content_h = track_h + max_s;
        let thumb_h = ((track_h / content_h) * track_h).clamp(28.0, track_h);
        let frac = (ui.online_list_scroll / max_s).clamp(0.0, 1.0);
        let thumb_y = list_r.top + frac * (track_h - thumb_h);
        let sb_r = RectF::new(list_r.right - 5.0, thumb_y, list_r.right - 1.0, thumb_y + thumb_h);
        d2d.fill_round_rect(sb_r, 2.0, rgba(255, 255, 255, 0.22));
    }
}

fn paint_online_preview_dock(
    d2d: &D2DContext,
    ui: &mut UiState,
    dock: RectF,
    track: Option<&online::OnlineTrack>,
    mx: f32,
    my: f32,
    is_en: bool,
) {
    let (dt, db) = ui.tint_card_grad(rgb(24, 25, 34), rgb(14, 15, 21));
    d2d.draw_card(dock, 14.0, dt, db, rgba(255, 255, 255, 0.16), rgba(255, 255, 255, 0.08));

    let preview_playing = ui.preview_audio.shared.is_playing.load(Ordering::Relaxed);
    let preview_pos = ui.preview_audio.shared.position_secs();
    let preview_dur = ui.preview_audio.shared.duration_secs();

    // Кнопка закрытия дока × справа
    let btn_close = RectF::new(dock.right - 34.0, dock.top + 23.0, dock.right - 8.0, dock.top + 49.0);
    let h_cl = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9070, btn_close.contains(mx, my));
    if h_cl > 0.02 {
        d2d.fill_round_rect(btn_close, 7.0, rgba(255, 255, 255, 0.10 * h_cl));
    }
    d2d.draw_icon_close(
        (btn_close.left + btn_close.right) * 0.5,
        (btn_close.top + btn_close.bottom) * 0.5,
        4.8,
        lerp_color(COLOR_MUTED, COLOR_TEXT, h_cl),
    );
    ui.hit_zones.push((9070, btn_close, HitAction::OnlineStopPreview));

    let Some(tr) = track else {
        // Только баннер ошибки превью
        if let Some(ref err) = ui.online_preview_error {
            d2d.draw_text(
                err,
                RectF::new(dock.left + 16.0, dock.top + 10.0, btn_close.left - 12.0, dock.bottom - 10.0),
                FontKind::SmallWrap,
                rgba(255, 152, 150, 0.96),
                HAlign::Left,
            );
        }
        return;
    };

    let is_this_active = ui.online_playing_uid.as_deref() == Some(tr.uid.as_str());
    let is_this_playing = is_this_active && preview_playing;

    // Обложка 48x48
    let av_r = RectF::new(dock.left + 12.0, dock.top + 13.0, dock.left + 60.0, dock.top + 61.0);
    if let Some(Some(bmp)) = ui.online_covers.get(&tr.uid) {
        d2d.draw_bitmap_rounded(bmp, av_r, 9.0, 1.0);
    } else {
        d2d.fill_round_grad(av_r, 9.0, rgb(34, 35, 48), rgb(19, 20, 28));
        d2d.fill_circle((av_r.left + av_r.right) * 0.5, (av_r.top + av_r.bottom) * 0.5, 8.0, rgba(255, 255, 255, 0.20));
    }
    d2d.draw_round_rect(av_r, 9.0, rgba(255, 255, 255, 0.16), 1.0);

    // Круглая кнопка Play/Pause 36x36
    let play_r = RectF::new(av_r.right + 12.0, dock.top + 19.0, av_r.right + 48.0, dock.top + 55.0);
    let h_dp = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9071, play_r.contains(mx, my));
    let pcx = (play_r.left + play_r.right) * 0.5;
    let pcy = (play_r.top + play_r.bottom) * 0.5;
    d2d.fill_circle(pcx, pcy, 18.0 + h_dp * 0.8, COLOR_TEXT);
    if tr.preview_loading {
        d2d.draw_text("…", play_r, FontKind::SemiBold, rgb(10, 10, 14), HAlign::Center);
    } else if is_this_playing {
        d2d.draw_icon_pause(pcx, pcy, 5.8, rgb(10, 10, 14));
    } else {
        d2d.draw_icon_play(pcx, pcy, 6.2, rgb(10, 10, 14));
    }
    ui.hit_zones.push((9071, play_r, HitAction::OnlineTogglePlay(tr.uid.clone())));

    // Справа: [Громкость] [Скачать] [×]
    let dl_w = 98.0;
    let btn_dl = RectF::new(btn_close.left - 8.0 - dl_w, dock.top + 20.0, btn_close.left - 8.0, dock.top + 54.0);
    let h_dl = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9072, btn_dl.contains(mx, my));
    if tr.downloaded {
        d2d.fill_round_rect(btn_dl, 8.0, rgba(74, 212, 140, 0.14));
        d2d.draw_round_rect(btn_dl, 8.0, rgba(110, 232, 168, 0.34), 1.0);
        d2d.draw_text(if is_en { "✓ Saved" } else { "✓ Готово" }, btn_dl, FontKind::Badge, rgba(162, 244, 198, 0.96), HAlign::Center);
    } else {
        let lbl = if tr.downloading {
            if is_en { "Saving…" } else { "Качаю…" }
        } else if is_en {
            "Download"
        } else {
            "Скачать"
        };
        d2d.draw_button(btn_dl, 8.0, h_dl, ButtonStyle::SoftActive, lbl, FontKind::Badge);
        ui.hit_zones.push((9072, btn_dl, HitAction::OnlineDownload(tr.uid.clone())));
    }

    // Громкость превью (иконка + полоска 64px)
    let vol_r = RectF::new(btn_dl.left - 14.0 - 64.0, dock.top + 34.0, btn_dl.left - 14.0, dock.top + 40.0);
    let mut center_right = btn_dl.left - 14.0;
    if vol_r.left > play_r.right + 210.0 {
        d2d.draw_icon_volume(vol_r.left - 14.0, (vol_r.top + vol_r.bottom) * 0.5, 5.2, ui.online_preview_vol, COLOR_MUTED);
        let vol_hov = RectF::new(vol_r.left - 4.0, vol_r.top - 7.0, vol_r.right + 4.0, vol_r.bottom + 7.0).contains(mx, my)
            || ui.online_dragging_vol.is_some();
        d2d.fill_round_rect(vol_r, 3.0, rgba(255, 255, 255, 0.14));
        let vf = ui.online_preview_vol.clamp(0.0, 1.0);
        let vx = vol_r.left + vol_r.width() * vf;
        if vf > 0.01 {
            d2d.fill_round_rect(RectF::new(vol_r.left, vol_r.top, vx, vol_r.bottom), 3.0, COLOR_TEXT);
        }
        d2d.fill_circle(vx, (vol_r.top + vol_r.bottom) * 0.5, if vol_hov { 5.2 } else { 4.2 }, COLOR_TEXT);
        ui.online_vol_bars.push((tr.uid.clone(), vol_r));
        center_right = vol_r.left - 28.0;
    }

    // Центр дока: Название + живой 12-полосный мини-спектр + интерактивный Seekbar
    let cl = play_r.right + 14.0;
    let cr = center_right.max(cl + 90.0);

    // Верхняя строка: бейдж ПРЕВЬЮ + название + справа живой спектр или статус
    let tag_lbl = if is_en { "PREVIEW" } else { "ПРЕВЬЮ" };
    let tag_r = RectF::new(cl, dock.top + 13.0, cl + 56.0, dock.top + 29.0);
    d2d.fill_round_rect(tag_r, 5.0, rgba(255, 255, 255, 0.10));
    d2d.draw_text(tag_lbl, tag_r, FontKind::Badge, COLOR_TEXT, HAlign::Center);

    let spec_w = 56.0;
    let title_right = if cr - tag_r.right > 130.0 { cr - spec_w - 8.0 } else { cr };
    d2d.draw_text(
        &tr.full_title,
        RectF::new(tag_r.right + 8.0, dock.top + 10.0, title_right, dock.top + 32.0),
        FontKind::SemiBold,
        COLOR_TEXT,
        HAlign::Left,
    );

    if title_right < cr {
        let sx0 = cr - spec_w;
        let sy_base = dock.top + 29.0;
        for b in 0..12 {
            let v = ui.online_preview_spec[b].clamp(0.0, 1.0);
            let bh = (2.0 + v * 14.0).min(16.0);
            let br = RectF::new(sx0 + b as f32 * 4.6, sy_base - bh, sx0 + b as f32 * 4.6 + 2.8, sy_base);
            let col = if is_this_playing { rgba(255, 255, 255, 0.32 + 0.65 * v) } else { rgba(255, 255, 255, 0.12) };
            d2d.fill_round_rect(br, 1.4, col);
        }
    }

    // Нижняя строка: статус ошибки/загрузки ИЛИ тайминги + интерактивная полоска перемотки
    if let Some(ref err) = ui.online_preview_error.as_ref().or(tr.error.as_ref()) {
        d2d.draw_text(
            err,
            RectF::new(cl, dock.top + 38.0, cr, dock.bottom - 10.0),
            FontKind::Small,
            rgba(255, 152, 150, 0.96),
            HAlign::Left,
        );
    } else if tr.preview_loading {
        d2d.draw_text(
            if is_en { "Preparing audio preview…" } else { "Подготавливаем аудио-превью…" },
            RectF::new(cl, dock.top + 38.0, cr, dock.bottom - 10.0),
            FontKind::Small,
            rgba(186, 208, 255, 0.92),
            HAlign::Left,
        );
    } else {
        let cur_s = if is_this_active { preview_pos } else { 0.0 };
        let dur_s = if is_this_active && preview_dur > 0.5 {
            preview_dur
        } else if tr.duration_secs > 0.5 {
            tr.duration_secs.min(30.0)
        } else {
            30.0
        };
        let t_cur = metadata::format_time(cur_s);
        let t_tot = metadata::format_time(dur_s);

        let tl_r = RectF::new(cl, dock.top + 38.0, cl + 38.0, dock.bottom - 10.0);
        let tr_r = RectF::new(cr - 38.0, dock.top + 38.0, cr, dock.bottom - 10.0);
        d2d.draw_text(&t_cur, tl_r, FontKind::Mono, COLOR_MUTED, HAlign::Left);
        d2d.draw_text(&t_tot, tr_r, FontKind::Mono, COLOR_MUTED, HAlign::Right);

        let seek_r = RectF::new(tl_r.right + 8.0, dock.top + 48.0, (tr_r.left - 8.0).max(tl_r.right + 28.0), dock.top + 54.0);
        let seek_hov = RectF::new(seek_r.left - 3.0, seek_r.top - 8.0, seek_r.right + 3.0, seek_r.bottom + 8.0).contains(mx, my)
            || ui.online_dragging_seek.is_some();
        d2d.fill_round_rect(seek_r, 3.0, rgba(255, 255, 255, 0.14));
        let frac = if dur_s > 0.5 { (cur_s / dur_s).clamp(0.0, 1.0) } else { 0.0 };
        let sx = seek_r.left + seek_r.width() * frac;
        if frac > 0.004 {
            d2d.fill_round_rect(RectF::new(seek_r.left, seek_r.top, sx, seek_r.bottom), 3.0, COLOR_TEXT);
        }
        d2d.fill_circle(sx, (seek_r.top + seek_r.bottom) * 0.5, if seek_hov { 5.4 } else { 4.2 }, COLOR_TEXT);
        ui.online_seek_bars.push((tr.uid.clone(), seek_r));
    }
}

fn paint_online_import_panel(
    d2d: &D2DContext,
    ui: &mut UiState,
    lr: RectF,
    top: f32,
    mx: f32,
    my: f32,
) {
    let is_en = ui.state.language.is_en();
    let bar_h = 44.0;
    let btn_fetch = RectF::new(lr.right - 110.0, top, lr.right, top + bar_h);
    let btn_paste = RectF::new(btn_fetch.left - 96.0, top, btn_fetch.left - 8.0, top + bar_h);
    let box_r = RectF::new(lr.left, top, btn_paste.left - 10.0, top + bar_h);

    let h_box = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9092, box_r.contains(mx, my));
    let (ib_top, ib_bot) = ui.tint_card_grad(rgb(21, 22, 29), rgb(14, 15, 20));
    d2d.fill_round_grad(box_r, 12.0, ib_top, ib_bot);
    let border = if ui.import_url_focused {
        rgba(240, 242, 255, 0.62)
    } else {
        lerp_color(rgba(255, 255, 255, 0.10), rgba(255, 255, 255, 0.24), h_box)
    };
    d2d.draw_round_rect(box_r, 12.0, border, if ui.import_url_focused { 1.35 } else { 1.0 });

    let text_r = RectF::new(box_r.left + 14.0, box_r.top, box_r.right - 34.0, box_r.bottom);
    ui.import_text_rect = text_r;
    draw_editable_text(
        d2d,
        &ui.import_url,
        if is_en {
            "Paste Apple Music / Spotify / YouTube / SoundCloud / Deezer / Yandex link…"
        } else {
            "Вставьте ссылку Apple Music / Spotify / YouTube / SoundCloud / Deezer / Яндекс…"
        },
        text_r,
        FontKind::Small,
        ui.import_url_focused,
        &mut ui.import_cur,
        ui.caret_blink_t,
        COLOR_TEXT,
        COLOR_FAINT,
    );
    ui.hit_zones.push((9092, box_r, HitAction::ImportUrlBox));
    if !ui.import_url.is_empty() {
        let clr_r = RectF::new(box_r.right - 32.0, box_r.top + 6.0, box_r.right - 6.0, box_r.bottom - 6.0);
        let h_clr = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9095, clr_r.contains(mx, my));
        if h_clr > 0.02 {
            d2d.fill_round_rect(clr_r, 7.0, rgba(255, 255, 255, 0.08 * h_clr));
        }
        d2d.draw_icon_close(
            (clr_r.left + clr_r.right) * 0.5,
            (clr_r.top + clr_r.bottom) * 0.5,
            5.0,
            lerp_color(COLOR_MUTED, COLOR_TEXT, h_clr),
        );
        ui.hit_zones.push((9095, clr_r, HitAction::ImportClearUrl));
    }

    let hp = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9093, btn_paste.contains(mx, my));
    let hf = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9094, btn_fetch.contains(mx, my));
    d2d.draw_button(btn_paste, 12.0, hp, ButtonStyle::Default, if is_en { "Paste" } else { "Вставить" }, FontKind::Badge);
    let fetch_lbl = if ui.import_loading {
        if is_en { "Loading…" } else { "Загрузка…" }
    } else if is_en {
        "Load"
    } else {
        "Загрузить"
    };
    d2d.draw_button(btn_fetch, 12.0, hf, ButtonStyle::Accent, fetch_lbl, FontKind::SemiBold);
    ui.hit_zones.push((9093, btn_paste, HitAction::ImportPasteUrl));
    ui.hit_zones.push((9094, btn_fetch, HitAction::ImportFetchList));

    let hdr_top = top + bar_h + 14.0;
    let body_r = RectF::new(lr.left, hdr_top + 48.0, lr.right, lr.bottom);
    ui.import_list_rect = body_r;

    if ui.import_loading {
        let full_body = RectF::new(lr.left, hdr_top, lr.right, lr.bottom);
        d2d.draw_text(
            if is_en { "Loading playlist tracks…" } else { "Загружаем список треков…" },
            full_body,
            FontKind::Regular,
            COLOR_MUTED,
            HAlign::Center,
        );
        return;
    }

    if let Some(ref err) = ui.import_error {
        let card = RectF::new(lr.left + 16.0, hdr_top + 24.0, lr.right - 16.0, hdr_top + 124.0);
        d2d.draw_card_solid(card, 14.0, rgba(34, 18, 22, 0.72), rgba(255, 115, 115, 0.28), rgba(255, 255, 255, 0.03));
        d2d.draw_text(
            err,
            RectF::new(card.left + 16.0, card.top + 16.0, card.right - 16.0, card.bottom - 16.0),
            FontKind::SmallWrap,
            rgba(255, 155, 155, 0.96),
            HAlign::Center,
        );
        return;
    }

    let Some(pl) = ui.import_playlist.clone() else {
        let area = RectF::new(lr.left, hdr_top, lr.right, lr.bottom);
        let cx = (area.left + area.right) * 0.5;
        let cy = (area.top + area.bottom) * 0.5 - 8.0;
        let hw = area.width().min(580.0);
        let hh = 210.0_f32.min(area.height() - 12.0);
        let hero = RectF::new(cx - hw * 0.5, (cy - hh * 0.5).max(area.top + 4.0), cx + hw * 0.5, (cy + hh * 0.5).min(area.bottom - 4.0));
        let (ht, hb) = ui.tint_card_grad(rgb(18, 19, 26), rgb(12, 13, 18));
        d2d.draw_card(hero, 16.0, ht, hb, rgba(255, 255, 255, 0.08), rgba(255, 255, 255, 0.04));

        d2d.draw_text(
            if is_en { "Import playlists & albums" } else { "Импорт плейлистов и альбомов" },
            RectF::new(hero.left + 20.0, hero.top + 22.0, hero.right - 20.0, hero.top + 50.0),
            FontKind::Heading,
            COLOR_TEXT,
            HAlign::Center,
        );
        d2d.draw_text(
            if is_en {
                "Paste any public playlist, album, or track URL and click Load"
            } else {
                "Вставьте ссылку на публичный плейлист, альбом или трек и нажмите «Загрузить»"
            },
            RectF::new(hero.left + 24.0, hero.top + 52.0, hero.right - 24.0, hero.top + 82.0),
            FontKind::SmallWrap,
            COLOR_MUTED,
            HAlign::Center,
        );

        let plats_row1 = ["Apple Music", "Spotify", "YouTube Music", "SoundCloud", "Deezer"];
        let plats_row2 = [
            "Tidal",
            "Bandcamp",
            if is_en { "Yandex Music" } else { "Яндекс Музыка" },
        ];
        for (row_i, group) in [plats_row1.as_slice(), plats_row2.as_slice()].iter().enumerate() {
            let py = hero.top + 96.0 + row_i as f32 * 34.0;
            if py + 24.0 > hero.bottom - 14.0 {
                break;
            }
            let pws: Vec<f32> = group
                .iter()
                .map(|n| (d2d.measure_text_width(n, FontKind::Badge) + 22.0).max(66.0))
                .collect();
            let total_w: f32 = pws.iter().sum::<f32>() + 8.0 * (group.len().saturating_sub(1) as f32);
            let mut px = cx - total_w * 0.5;
            for (name, pw) in group.iter().zip(pws.iter()) {
                let pr = RectF::new(px, py, px + *pw, py + 25.0);
                d2d.fill_round_rect(pr, 7.5, rgba(255, 255, 255, 0.05));
                d2d.draw_round_rect(pr, 7.5, rgba(255, 255, 255, 0.09), 1.0);
                d2d.draw_text(name, pr, FontKind::Badge, COLOR_MUTED, HAlign::Center);
                px += *pw + 8.0;
            }
        }
        return;
    };

    let done_cnt = pl
        .tracks
        .iter()
        .filter(|t| {
            matches!(
                t.status,
                online::ImportItemStatus::Done | online::ImportItemStatus::AlreadyExists
            )
        })
        .count();
    let total_cnt = pl.tracks.len();

    // Шапка плейлиста с прогресс-баром
    let hdr_r = RectF::new(lr.left, hdr_top, lr.right, hdr_top + 40.0);
    let (ht, hb) = ui.tint_card_grad(rgb(20, 21, 28), rgb(14, 15, 20));
    d2d.draw_card(hdr_r, 11.0, ht, hb, rgba(255, 255, 255, 0.09), rgba(255, 255, 255, 0.04));

    let btn_batch = RectF::new(hdr_r.right - 134.0, hdr_r.top + 6.0, hdr_r.right - 8.0, hdr_r.bottom - 6.0);
    let summary = if is_en {
        format!("{}  •  {}  ({} / {})", pl.platform.label(), pl.name, done_cnt, total_cnt)
    } else {
        format!("{}  •  {}  ({} / {})", pl.platform.label(), pl.name, done_cnt, total_cnt)
    };
    d2d.draw_text(
        &summary,
        RectF::new(hdr_r.left + 12.0, hdr_r.top + 4.0, btn_batch.left - 12.0, hdr_r.bottom - 8.0),
        FontKind::SemiBold,
        COLOR_TEXT,
        HAlign::Left,
    );
    if total_cnt > 0 {
        let p_bar = RectF::new(hdr_r.left + 12.0, hdr_r.bottom - 6.0, btn_batch.left - 12.0, hdr_r.bottom - 3.0);
        d2d.fill_round_rect(p_bar, 1.5, rgba(255, 255, 255, 0.09));
        let frac = (done_cnt as f32 / total_cnt as f32).clamp(0.0, 1.0);
        if frac > 0.005 {
            d2d.fill_round_rect(
                RectF::new(p_bar.left, p_bar.top, p_bar.left + p_bar.width() * frac, p_bar.bottom),
                1.5,
                rgba(110, 232, 168, 0.90),
            );
        }
    }

    if ui.import_downloading {
        let hs = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9097, btn_batch.contains(mx, my));
        d2d.draw_button(btn_batch, 8.0, hs, ButtonStyle::Default, if is_en { "Stop" } else { "Остановить" }, FontKind::Badge);
        ui.hit_zones.push((9097, btn_batch, HitAction::ImportStopAll));
    } else if done_cnt < total_cnt {
        let ha = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9096, btn_batch.contains(mx, my));
        d2d.draw_button(btn_batch, 8.0, ha, ButtonStyle::Accent, if is_en { "Download all" } else { "Скачать все" }, FontKind::Badge);
        ui.hit_zones.push((9096, btn_batch, HitAction::ImportDownloadAll));
    } else {
        d2d.draw_text(
            if is_en { "✓ All saved" } else { "✓ Всё в папке" },
            btn_batch,
            FontKind::Badge,
            rgba(160, 238, 192, 0.95),
            HAlign::Right,
        );
    }

    let row_h = 50.0;
    let row_gap = 6.0;
    let total_h = (total_cnt as f32 * (row_h + row_gap) - row_gap).max(0.0);
    ui.import_max_scroll = (total_h - body_r.height()).max(0.0);
    ui.import_scroll = ui.import_scroll.clamp(0.0, ui.import_max_scroll);

    let sb_reserve = if ui.import_max_scroll > 1.0 { 10.0 } else { 0.0 };

    d2d.push_clip(body_r);
    for (pos, tr) in pl.tracks.iter().enumerate() {
        let ry = body_r.top + pos as f32 * (row_h + row_gap) - ui.import_scroll;
        if ry + row_h < body_r.top || ry > body_r.bottom {
            continue;
        }
        let row = RectF::new(body_r.left, ry, body_r.right - sb_reserve, ry + row_h);
        let hov = body_r.contains(mx, my) && row.contains(mx, my);
        let id_base = 98000 + (tr.idx as u64) * 2;
        let hw = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, id_base, hov);
        let (rt, rb) = ui.tint_card_grad(
            lerp_color(rgb(19, 20, 26), rgb(25, 26, 34), hw),
            lerp_color(rgb(13, 14, 19), rgb(17, 18, 24), hw),
        );
        d2d.draw_card(
            row,
            11.0,
            rt,
            rb,
            lerp_color(rgba(255, 255, 255, 0.06), rgba(255, 255, 255, 0.16), hw),
            rgba(255, 255, 255, 0.04),
        );

        let num_str = format!("{:02}", pos + 1);
        d2d.draw_text(
            &num_str,
            RectF::new(row.left + 12.0, row.top, row.left + 40.0, row.bottom),
            FontKind::Mono,
            COLOR_FAINT,
            HAlign::Left,
        );

        let btn_r = RectF::new(row.right - 116.0, row.top + 9.0, row.right - 10.0, row.bottom - 9.0);
        let dur_r = RectF::new(btn_r.left - 58.0, row.top, btn_r.left - 10.0, row.bottom);
        let dur_s = if tr.duration_secs > 1.0 {
            metadata::format_time(tr.duration_secs)
        } else {
            "--:--".to_string()
        };
        d2d.draw_text(&dur_s, dur_r, FontKind::Mono, COLOR_MUTED, HAlign::Right);

        let text_r = RectF::new(row.left + 44.0, row.top + 5.0, dur_r.left - 10.0, row.bottom - 5.0);
        if let Some(ref err) = tr.error {
            d2d.draw_text(
                &tr.full_title,
                RectF::new(text_r.left, text_r.top, text_r.right, text_r.top + 21.0),
                FontKind::Regular,
                COLOR_TEXT,
                HAlign::Left,
            );
            d2d.draw_text(
                err,
                RectF::new(text_r.left, text_r.top + 21.0, text_r.right, text_r.bottom),
                FontKind::Small,
                rgba(255, 145, 145, 0.92),
                HAlign::Left,
            );
        } else {
            d2d.draw_text(&tr.full_title, text_r, FontKind::Regular, COLOR_TEXT, HAlign::Left);
        }

        match tr.status {
            online::ImportItemStatus::Pending | online::ImportItemStatus::Failed => {
                let hb = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, id_base + 1, btn_r.contains(mx, my));
                let lbl = if tr.status == online::ImportItemStatus::Failed {
                    if is_en { "Retry" } else { "Повтор" }
                } else if is_en {
                    "Download"
                } else {
                    "Скачать"
                };
                d2d.draw_button(btn_r, 8.0, hb, ButtonStyle::SoftActive, lbl, FontKind::Badge);
                if !ui.import_downloading {
                    if let Some(clip_b) = btn_r.intersect(body_r) {
                        ui.hit_zones.push((id_base + 1, clip_b, HitAction::ImportDownloadOne(tr.idx)));
                    }
                }
            }
            online::ImportItemStatus::Downloading => {
                d2d.draw_text(if is_en { "Saving…" } else { "Качаю…" }, btn_r, FontKind::Badge, COLOR_TEXT, HAlign::Center);
            }
            online::ImportItemStatus::Done => {
                d2d.draw_text(if is_en { "✓ Saved" } else { "✓ Скачано" }, btn_r, FontKind::Badge, rgba(160, 238, 192, 0.95), HAlign::Center);
            }
            online::ImportItemStatus::AlreadyExists => {
                d2d.draw_text(if is_en { "✓ On PC" } else { "✓ На ПК" }, btn_r, FontKind::Badge, rgba(160, 224, 184, 0.78), HAlign::Center);
            }
        }
    }
    d2d.pop_clip();

    if ui.import_max_scroll > 1.0 {
        let track_h = body_r.height();
        let content_h = track_h + ui.import_max_scroll;
        let thumb_h = ((track_h / content_h) * track_h).clamp(28.0, track_h);
        let frac = (ui.import_scroll / ui.import_max_scroll).clamp(0.0, 1.0);
        let thumb_y = body_r.top + frac * (track_h - thumb_h);
        let sb_r = RectF::new(body_r.right - 5.0, thumb_y, body_r.right - 1.0, thumb_y + thumb_h);
        d2d.fill_round_rect(sb_r, 2.0, rgba(255, 255, 255, 0.22));
    }
}

unsafe fn apply_text_edit_keydown(
    cur: &mut TextCursor,
    buf: &mut String,
    vk: u16,
    ctrl: bool,
    shift: bool,
    max_chars: usize,
) -> Option<bool> {
    if ctrl {
        match vk {
            x if x == b'A' as u16 => {
                cur.select_all(buf);
                return Some(false);
            }
            x if x == b'C' as u16 => {
                if let Some(sel) = cur.selected_text(buf) {
                    write_clipboard_text(&sel);
                } else if !buf.is_empty() {
                    write_clipboard_text(buf);
                }
                return Some(false);
            }
            x if x == b'X' as u16 => {
                if let Some(sel) = cur.selected_text(buf) {
                    write_clipboard_text(&sel);
                } else if !buf.is_empty() {
                    write_clipboard_text(buf);
                    cur.select_all(buf);
                }
                let changed = cur.delete_selection(buf);
                return Some(changed);
            }
            x if x == b'V' as u16 => {
                if let Some(txt) = read_clipboard_text() {
                    cur.insert_str(buf, &txt, max_chars);
                    return Some(true);
                }
                return Some(false);
            }
            _ => {}
        }
    }
    match vk {
        x if x == VK_LEFT => {
            cur.move_left(buf, shift, ctrl);
            Some(false)
        }
        x if x == VK_RIGHT => {
            cur.move_right(buf, shift, ctrl);
            Some(false)
        }
        x if x == VK_HOME => {
            cur.move_home(buf, shift);
            Some(false)
        }
        x if x == VK_END => {
            cur.move_end(buf, shift);
            Some(false)
        }
        x if x == VK_BACK => {
            let changed = cur.backspace(buf, ctrl);
            Some(changed)
        }
        x if x == VK_DELETE => {
            let changed = cur.delete(buf, ctrl);
            Some(changed)
        }
        _ => None,
    }
}

unsafe fn write_clipboard_text(text: &str) {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    const CF_UNICODETEXT: u32 = 13;

    if OpenClipboard(ptr::null_mut()) == 0 {
        return;
    }
    EmptyClipboard();
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = utf16.len() * std::mem::size_of::<u16>();
    let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
    if !hmem.is_null() {
        let dst = GlobalLock(hmem) as *mut u16;
        if !dst.is_null() {
            ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
            GlobalUnlock(hmem);
            if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                GlobalFree(hmem);
            }
        } else {
            GlobalFree(hmem);
        }
    }
    CloseClipboard();
}

unsafe fn read_clipboard_text() -> Option<String> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, OpenClipboard,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalUnlock};
    const CF_UNICODETEXT: u32 = 13;

    if OpenClipboard(ptr::null_mut()) == 0 {
        return None;
    }
    let handle = GetClipboardData(CF_UNICODETEXT);
    if handle.is_null() {
        CloseClipboard();
        return None;
    }
    let ptr_u16 = GlobalLock(handle as _) as *const u16;
    if ptr_u16.is_null() {
        CloseClipboard();
        return None;
    }
    let mut len = 0usize;
    while *ptr_u16.add(len) != 0 && len < 4096 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr_u16, len);
    let text = String::from_utf16_lossy(slice);
    GlobalUnlock(handle as _);
    CloseClipboard();
    let cleaned = text.replace(['\r', '\n'], "").trim().to_string();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

impl UiState {
    fn handle_feedback_action(&mut self, hwnd: HWND, act: HitAction, mx: f32, _my: f32, is_dbl_text: bool) {
        match act {
            HitAction::OpenFeedbackModal => {
                self.feedback_open = true;
                self.feedback_modal_t = 0.0;
                self.feedback_focus = 1;
                self.feedback_status = None;
                self.search_focused = false;
                self.online_search_focused = false;
                self.import_url_focused = false;
                self.app_name_focused = false;
                self.caret_blink_t = 0.0;
            }
            HitAction::CloseFeedbackModal => {
                self.feedback_open = false;
            }
            HitAction::FeedbackSetKind(k) => {
                self.feedback_kind = k;
                self.feedback_status = None;
            }
            HitAction::FeedbackFocusTitle => {
                self.feedback_focus = 1;
                self.caret_blink_t = 0.0;
                if is_dbl_text {
                    self.feedback_title_cur.select_all(&self.feedback_title);
                } else if let Some(ref d2d) = self.d2d {
                    let rel_x = mx - self.feedback_title_rect.left + self.feedback_title_cur.scroll_x;
                    self.feedback_title_cur.set_from_click_x(d2d, &self.feedback_title, FontKind::Regular, rel_x);
                }
            }
            HitAction::FeedbackFocusBody => {
                self.feedback_focus = 2;
                self.caret_blink_t = 0.0;
                if is_dbl_text {
                    self.feedback_body_cur.select_all(&self.feedback_body);
                } else if let Some(ref d2d) = self.d2d {
                    let rel_x = mx - self.feedback_body_rect.left + self.feedback_body_cur.scroll_x;
                    self.feedback_body_cur.set_from_click_x(d2d, &self.feedback_body, FontKind::Small, rel_x);
                }
            }
            HitAction::FeedbackAttachPhoto => {
                if self.feedback_photos.len() < 4 {
                    let title = if self.state.language.is_en() {
                        "Attach screenshot or photo"
                    } else {
                        "Прикрепить скриншот или фото"
                    };
                    self.modal_dialog_open = true;
                    let picked = unsafe { pick_image_dialog_titled(hwnd, title) };
                    if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } == 0 {
                        return;
                    }
                    self.modal_dialog_open = false;
                    if let Some(path) = picked {
                        let has_target = self
                            .d2d
                            .as_ref()
                            .and_then(|d| d.target.as_ref())
                            .is_some();
                        let thumb = if !has_target {
                            FeedbackThumb::Pending
                        } else {
                            match fs::read(&path)
                                .ok()
                                .and_then(|bytes| metadata::decode_cover_bgra(&bytes, 128))
                                .and_then(|(w, h, bgra)| {
                                    self.d2d.as_ref().and_then(|d| d.create_bitmap_bgra(w, h, &bgra))
                                }) {
                                Some(bmp) => FeedbackThumb::Loaded(bmp),
                                None => FeedbackThumb::Failed,
                            }
                        };
                        self.feedback_photos.push(path);
                        self.feedback_thumbs.push(thumb);
                        self.feedback_status = None;
                    }
                }
            }
            HitAction::FeedbackRemovePhoto(idx) => {
                if idx < self.feedback_photos.len() {
                    self.feedback_photos.remove(idx);
                }
                if idx < self.feedback_thumbs.len() {
                    self.feedback_thumbs.remove(idx);
                }
            }
            HitAction::FeedbackToggleSysInfo => {
                self.feedback_include_sysinfo = !self.feedback_include_sysinfo;
            }
            HitAction::FeedbackSubmit => {
                submit_feedback(self);
            }
            HitAction::FeedbackOpenPhotoFolder => {
                if let Some(first) = self.feedback_photos.first() {
                    unsafe { open_folder_select_file(first) };
                }
            }
            HitAction::FeedbackModalNoop => {}
            _ => {}
        }
    }
}

fn paint_feedback_modal(
    d2d: &D2DContext,
    ui: &mut UiState,
    w: f32,
    h: f32,
    mx: f32,
    my: f32,
) {
    let t = ui.feedback_modal_t.clamp(0.0, 1.0);
    let e = 1.0 - (1.0 - t).powi(3);
    let scale = 0.94 + 0.06 * e;
    let is_en = ui.state.language.is_en();

    // Ensure bitmaps for attached photos exist if D2D context recreated (don't retry failed files)
    for idx in 0..ui.feedback_photos.len() {
        if idx >= ui.feedback_thumbs.len() {
            ui.feedback_thumbs.push(FeedbackThumb::Pending);
        }
        if matches!(ui.feedback_thumbs[idx], FeedbackThumb::Pending) {
            ui.feedback_thumbs[idx] = match fs::read(&ui.feedback_photos[idx])
                .ok()
                .and_then(|bytes| metadata::decode_cover_bgra(&bytes, 128))
                .and_then(|(bw, bh, bgra)| d2d.create_bitmap_bgra(bw, bh, &bgra))
            {
                Some(bmp) => FeedbackThumb::Loaded(bmp),
                None => FeedbackThumb::Failed,
            };
        }
    }

    d2d.fill_rect(RectF::new(0.0, 0.0, w, h), rgba(5, 5, 9, 0.72 * e));

    let mw = 560.0 * scale;
    let mh = 456.0 * scale;
    let cx = w * 0.5;
    let cy = h * 0.5;
    let modal = RectF::new(cx - mw * 0.5, cy - mh * 0.5, cx + mw * 0.5, cy + mh * 0.5);

    d2d.fill_round_rect(
        RectF::new(modal.left + 4.0, modal.top + 10.0, modal.right - 4.0, modal.bottom + 14.0),
        18.0,
        rgba(0, 0, 0, 0.58 * e),
    );
    let top_accent = match ui.feedback_kind {
        0 => rgba(235, 86, 102, 0.45 * e),
        1 => rgba(105, 175, 255, 0.45 * e),
        _ => rgba(255, 255, 255, 0.28 * e),
    };
    d2d.draw_card(
        modal,
        16.0,
        rgba(22, 22, 29, 0.99 * e),
        rgba(13, 13, 18, 0.99 * e),
        rgba(255, 255, 255, 0.16 * e),
        top_accent,
    );

    let pad = 22.0;
    let inner_l = modal.left + pad;
    let inner_r = modal.right - pad;

    d2d.draw_text(
        if is_en { "Feedback & Bug Report" } else { "Обратная связь и помощь" },
        RectF::new(inner_l, modal.top + 16.0, inner_r - 40.0, modal.top + 42.0),
        FontKind::Heading,
        rgba(252, 252, 255, e),
        HAlign::Left,
    );
    d2d.draw_text(
        if is_en {
            "Send a bug report or idea directly to GitHub Issues with screenshots"
        } else {
            "Опишите проблему или идею и прикрепите скриншоты — откроется на GitHub"
        },
        RectF::new(inner_l, modal.top + 42.0, inner_r - 40.0, modal.top + 60.0),
        FontKind::Small,
        rgba(170, 172, 186, 0.88 * e),
        HAlign::Left,
    );

    let b_close = RectF::new(inner_r - 30.0, modal.top + 16.0, inner_r, modal.top + 46.0);
    let h_close = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9402, b_close.contains(mx, my));
    d2d.fill_round_rect(b_close, 8.0, rgba(255, 255, 255, (0.04 + 0.12 * h_close) * e));
    d2d.draw_icon_close((b_close.left + b_close.right) * 0.5, (b_close.top + b_close.bottom) * 0.5, 6.0, rgba(220, 222, 234, e));

    // Category tabs
    let cat_y = modal.top + 70.0;
    let cat_gap = 8.0;
    let cat_w = (inner_r - inner_l - cat_gap * 2.0) / 3.0;
    let cats = if is_en {
        [(0u8, "Bug"), (1, "Idea"), (2, "Other")]
    } else {
        [(0u8, "Баг"), (1, "Идея"), (2, "Другое")]
    };
    let mut cat_hits = Vec::with_capacity(3);
    for (ci, &(k, lbl)) in cats.iter().enumerate() {
        let x = inner_l + ci as f32 * (cat_w + cat_gap);
        let cr = RectF::new(x, cat_y, x + cat_w, cat_y + 30.0);
        let hc = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9403 + ci as u64, cr.contains(mx, my));
        let active = ui.feedback_kind == k;
        d2d.draw_button_alpha(
            cr,
            9.0,
            hc,
            if active { ButtonStyle::Accent } else { ButtonStyle::Default },
            lbl,
            FontKind::Badge,
            e,
        );
        cat_hits.push((9403 + ci as u64, cr, HitAction::FeedbackSetKind(k)));
    }

    // Title box
    let t_lbl_y = cat_y + 40.0;
    d2d.draw_text(
        if is_en { "Short summary" } else { "Короткий заголовок" },
        RectF::new(inner_l, t_lbl_y, inner_r, t_lbl_y + 18.0),
        FontKind::Small,
        rgba(175, 178, 192, 0.88 * e),
        HAlign::Left,
    );
    let title_box = RectF::new(inner_l, t_lbl_y + 20.0, inner_r, t_lbl_y + 56.0);
    let h_title = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9406, title_box.contains(mx, my));
    let t_brd = if ui.feedback_focus == 1 {
        rgba(245, 245, 255, e)
    } else {
        lerp_color(rgba(255, 255, 255, 0.14 * e), rgba(255, 255, 255, 0.34 * e), h_title)
    };
    d2d.fill_round_grad(title_box, 9.0, rgba(18, 18, 24, 0.96 * e), rgba(12, 12, 17, 0.96 * e));
    d2d.draw_round_rect(title_box, 9.0, t_brd, 1.0);
    let title_text_r = RectF::new(title_box.left + 12.0, title_box.top, title_box.right - 12.0, title_box.bottom);
    ui.feedback_title_rect = title_text_r;
    draw_editable_text(
        d2d,
        &ui.feedback_title,
        if is_en { "E.g. Apple Music playlist import failed…" } else { "Например: Не импортируется плейлист или баг в пилюле…" },
        title_text_r,
        FontKind::Regular,
        ui.feedback_focus == 1,
        &mut ui.feedback_title_cur,
        ui.caret_blink_t,
        rgba(248, 248, 252, e),
        rgba(130, 134, 150, 0.78 * e),
    );

    // Description box
    let b_lbl_y = title_box.bottom + 12.0;
    d2d.draw_text(
        if is_en { "Details (what happened or what to improve)" } else { "Подробности (что случилось или что улучшить)" },
        RectF::new(inner_l, b_lbl_y, inner_r, b_lbl_y + 18.0),
        FontKind::Small,
        rgba(175, 178, 192, 0.88 * e),
        HAlign::Left,
    );
    let body_box = RectF::new(inner_l, b_lbl_y + 20.0, inner_r, b_lbl_y + 58.0);
    let h_body = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9407, body_box.contains(mx, my));
    let b_brd = if ui.feedback_focus == 2 {
        rgba(245, 245, 255, e)
    } else {
        lerp_color(rgba(255, 255, 255, 0.14 * e), rgba(255, 255, 255, 0.34 * e), h_body)
    };
    d2d.fill_round_grad(body_box, 9.0, rgba(18, 18, 24, 0.96 * e), rgba(12, 12, 17, 0.96 * e));
    d2d.draw_round_rect(body_box, 9.0, b_brd, 1.0);
    let body_text_r = RectF::new(body_box.left + 12.0, body_box.top, body_box.right - 12.0, body_box.bottom);
    ui.feedback_body_rect = body_text_r;
    draw_editable_text(
        d2d,
        &ui.feedback_body,
        if is_en { "Describe steps to reproduce, link, or expected behavior…" } else { "Опишите шаги, ссылку или что именно пошло не так…" },
        body_text_r,
        FontKind::Small,
        ui.feedback_focus == 2,
        &mut ui.feedback_body_cur,
        ui.caret_blink_t,
        rgba(248, 248, 252, e),
        rgba(130, 134, 150, 0.78 * e),
    );

    // Screenshots / photos section
    let ph_box = RectF::new(inner_l, body_box.bottom + 14.0, inner_r, body_box.bottom + 114.0);
    d2d.fill_round_rect(ph_box, 10.0, rgba(255, 255, 255, 0.03 * e));
    d2d.draw_round_rect(ph_box, 10.0, rgba(255, 255, 255, 0.09 * e), 1.0);
    d2d.draw_text(
        &if is_en {
            format!("Screenshots / Photos ({}/4)", ui.feedback_photos.len())
        } else {
            format!("Скриншоты / Фото ({}/4)", ui.feedback_photos.len())
        },
        RectF::new(ph_box.left + 12.0, ph_box.top + 8.0, ph_box.right - 250.0, ph_box.top + 32.0),
        FontKind::Badge,
        rgba(220, 222, 234, 0.92 * e),
        HAlign::Left,
    );

    let b_attach = RectF::new(ph_box.right - 146.0, ph_box.top + 7.0, ph_box.right - 10.0, ph_box.top + 33.0);
    let can_attach = ui.feedback_photos.len() < 4;
    let h_att = can_attach.then(|| hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9408, b_attach.contains(mx, my))).unwrap_or(0.0);
    if can_attach {
        d2d.draw_button_alpha(
            b_attach,
            8.0,
            h_att,
            ButtonStyle::SoftActive,
            if is_en { "+ Attach photo" } else { "+ Прикрепить фото" },
            FontKind::Badge,
            e,
        );
    }
    let b_folder = RectF::new(b_attach.left - 116.0, ph_box.top + 7.0, b_attach.left - 8.0, ph_box.top + 33.0);
    let show_folder = !ui.feedback_photos.is_empty();
    if show_folder {
        let h_fld = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9409, b_folder.contains(mx, my));
        d2d.draw_button_alpha(
            b_folder,
            8.0,
            h_fld,
            ButtonStyle::Default,
            if is_en { "Open folder" } else { "Папка фото" },
            FontKind::Badge,
            e,
        );
    }

    let mut photo_rm_hits = Vec::new();
    if ui.feedback_photos.is_empty() {
        d2d.draw_text(
            if is_en {
                "Optional: attach screenshots to auto-copy to clipboard for instant Ctrl+V on GitHub"
            } else {
                "По желанию: прикрепите скриншот — при отправке он скопируется для вставки по Ctrl+V"
            },
            RectF::new(ph_box.left + 12.0, ph_box.top + 44.0, ph_box.right - 12.0, ph_box.bottom - 10.0),
            FontKind::SmallWrap,
            rgba(145, 148, 165, 0.85 * e),
            HAlign::Left,
        );
    } else {
        let tw = 66.0;
        let th = 48.0;
        let ty = ph_box.top + 42.0;
        for idx in 0..ui.feedback_photos.len().min(4) {
            let tx = ph_box.left + 12.0 + idx as f32 * (tw + 10.0);
            let tr = RectF::new(tx, ty, tx + tw, ty + th);
            if let Some(FeedbackThumb::Loaded(bmp)) = ui.feedback_thumbs.get(idx) {
                d2d.draw_bitmap_cover_round(bmp, tr, 7.0, e);
            } else {
                d2d.fill_round_rect(tr, 7.0, rgba(35, 36, 46, e));
                d2d.draw_text("IMG", tr, FontKind::Badge, rgba(200, 205, 220, e), HAlign::Center);
            }
            d2d.draw_round_rect(tr, 7.0, rgba(255, 255, 255, 0.22 * e), 1.0);

            let rm = RectF::new(tr.right - 16.0, tr.top + 2.0, tr.right - 2.0, tr.top + 16.0);
            let hr = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9412 + idx as u64, rm.contains(mx, my));
            d2d.fill_round_rect(rm, 7.0, rgba(16, 16, 22, (0.78 + 0.18 * hr) * e));
            d2d.draw_icon_close((rm.left + rm.right) * 0.5, (rm.top + rm.bottom) * 0.5, 3.6, rgba(255, 220, 224, e));
            photo_rm_hits.push((9412 + idx as u64, rm, HitAction::FeedbackRemovePhoto(idx)));
        }
    }

    // Bottom row: sysinfo toggle + Submit button
    let bot_y = ph_box.bottom + 14.0;
    let b_sys = RectF::new(inner_l, bot_y, inner_l + 232.0, bot_y + 34.0);
    let h_sys = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9410, b_sys.contains(mx, my));
    d2d.draw_button_alpha(
        b_sys,
        9.0,
        h_sys,
        if ui.feedback_include_sysinfo { ButtonStyle::SoftActive } else { ButtonStyle::Default },
        if ui.feedback_include_sysinfo {
            if is_en { "✓ App & OS info" } else { "✓ Версия и система" }
        } else if is_en {
            "App & OS info: Off"
        } else {
            "Версия и система: Выкл"
        },
        FontKind::Badge,
        e,
    );

    let b_sub = RectF::new(inner_r - 208.0, bot_y, inner_r, bot_y + 34.0);
    let h_sub = hover_weight_slots(&mut ui.hover_slots, ui.last_dt, 9411, b_sub.contains(mx, my));
    d2d.draw_button_alpha(
        b_sub,
        10.0,
        h_sub,
        ButtonStyle::Accent,
        if is_en { "Send to GitHub  ↗" } else { "Отправить на GitHub  ↗" },
        FontKind::SemiBold,
        e,
    );

    if let Some(ref msg) = ui.feedback_status {
        d2d.draw_text(
            msg,
            RectF::new(inner_l, bot_y + 40.0, inner_r, modal.bottom - 10.0),
            FontKind::SmallWrap,
            rgba(142, 232, 178, 0.95 * e),
            HAlign::Left,
        );
    } else {
        d2d.draw_text(
            if is_en {
                "Tab — switch field • Esc — close"
            } else {
                "Tab — переключить поле • Esc — закрыть"
            },
            RectF::new(inner_l, bot_y + 42.0, inner_r, modal.bottom - 10.0),
            FontKind::Small,
            rgba(130, 134, 150, 0.72 * e),
            HAlign::Left,
        );
    }

    ui.hit_zones.clear();
    ui.hit_zones.push((9400, RectF::new(0.0, 0.0, w, h), HitAction::CloseFeedbackModal));
    ui.hit_zones.push((9401, modal, HitAction::FeedbackModalNoop));
    ui.hit_zones.push((9402, b_close, HitAction::CloseFeedbackModal));
    for h in cat_hits {
        ui.hit_zones.push(h);
    }
    ui.hit_zones.push((9406, title_box, HitAction::FeedbackFocusTitle));
    ui.hit_zones.push((9407, body_box, HitAction::FeedbackFocusBody));
    if can_attach {
        ui.hit_zones.push((9408, b_attach, HitAction::FeedbackAttachPhoto));
    }
    if show_folder {
        ui.hit_zones.push((9409, b_folder, HitAction::FeedbackOpenPhotoFolder));
    }
    for h in photo_rm_hits {
        ui.hit_zones.push(h);
    }
    ui.hit_zones.push((9410, b_sys, HitAction::FeedbackToggleSysInfo));
    ui.hit_zones.push((9411, b_sub, HitAction::FeedbackSubmit));
}

fn urlencode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn submit_feedback(ui: &mut UiState) {
    let is_en = ui.state.language.is_en();
    let label = match ui.feedback_kind {
        0 => "bug",
        1 => "enhancement",
        _ => "question",
    };
    let prefix = match ui.feedback_kind {
        0 => "[Bug] ",
        1 => "[Feature] ",
        _ => "",
    };
    let title_raw = ui.feedback_title.trim();
    let title_full = if title_raw.is_empty() {
        if is_en {
            format!("{prefix}Feedback from Derzan Sound")
        } else {
            format!("{prefix}Отзыв о Derzan Sound")
        }
    } else {
        format!("{prefix}{title_raw}")
    };

    let mut body = String::new();
    let body_raw = ui.feedback_body.trim();
    if !body_raw.is_empty() {
        body.push_str(body_raw);
        body.push_str("\n\n");
    } else {
        body.push_str(if is_en { "<!-- Describe details here -->\n\n" } else { "<!-- Опишите детали здесь -->\n\n" });
    }

    if !ui.feedback_photos.is_empty() {
        body.push_str(if is_en {
            "### Screenshots\n*(Press `Ctrl+V` below to paste the attached screenshot)*\n\n"
        } else {
            "### Скриншоты\n*(Нажмите `Ctrl+V` ниже, чтобы вставить прикреплённый скриншот)*\n\n"
        });
        unsafe { write_clipboard_files_and_dib(&ui.feedback_photos) };
    }

    if ui.feedback_include_sysinfo {
        let lang = if is_en { "EN" } else { "RU" };
        body.push_str(&format!(
            "---\n**Environment:** Derzan Sound v{} · Windows · UI: {}\n",
            env!("CARGO_PKG_VERSION"),
            lang
        ));
    }

    let enc_title = urlencode_component(&title_full);
    let enc_body_full = urlencode_component(&body);
    let prefix_url = format!(
        "https://github.com/dedpartizan/derzan-sound/issues/new?title={enc_title}&labels={label}&body="
    );
    let max_url_len = 1900usize;
    let url = if prefix_url.len() + enc_body_full.len() <= max_url_len {
        format!("{prefix_url}{enc_body_full}")
    } else {
        // Если текст слишком длинный для Windows ShellExecuteW URL — обрезаем аккуратно по символам
        // и копируем полный текст в буфер (если нет прикреплённых фото, чтобы не перетереть фото)
        if ui.feedback_photos.is_empty() {
            unsafe { write_clipboard_text(&body) };
        }
        let budget = max_url_len.saturating_sub(prefix_url.len() + 24);
        let mut trunc_body = String::new();
        for ch in body.chars() {
            let enc = urlencode_component(&ch.to_string());
            if trunc_body.len() + enc.len() > budget {
                break;
            }
            trunc_body.push_str(&enc);
        }
        format!("{prefix_url}{trunc_body}%E2%80%A6")
    };
    unsafe { open_url_in_browser(&url) };

    ui.feedback_status = Some(if !ui.feedback_photos.is_empty() {
        if is_en {
            "Opened GitHub! Photo copied — press Ctrl+V in the GitHub description box (or drag from folder).".to_string()
        } else {
            "Открыто на GitHub! Фото скопировано — нажмите Ctrl+V в окне GitHub (или перетащите из папки).".to_string()
        }
    } else if is_en {
        "Opened GitHub Issues in your browser — click Submit to publish!".to_string()
    } else {
        "Открыто в браузере на GitHub — осталось нажать кнопку отправки!".to_string()
    });
}

unsafe fn open_url_in_browser(url: &str) {
    let op = wide("open");
    let u = wide(url);
    ShellExecuteW(ptr::null_mut(), op.as_ptr(), u.as_ptr(), ptr::null(), ptr::null(), SW_SHOWNORMAL);
}

unsafe fn open_folder_select_file(path: &Path) {
    let op = wide("open");
    let exe = wide("explorer.exe");
    let param = wide(&format!("/select,\"{}\"", path.to_string_lossy()));
    ShellExecuteW(ptr::null_mut(), op.as_ptr(), exe.as_ptr(), param.as_ptr(), ptr::null(), SW_SHOWNORMAL);
}

unsafe fn write_clipboard_files_and_dib(paths: &[PathBuf]) {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    const CF_DIB: u32 = 8;
    const CF_HDROP: u32 = 15;

    #[repr(C)]
    #[allow(non_snake_case)]
    struct DROPFILES {
        pFiles: u32,
        pt: POINT,
        fNC: i32,
        fWide: i32,
    }

    if paths.is_empty() || OpenClipboard(ptr::null_mut()) == 0 {
        return;
    }
    EmptyClipboard();

    // 1. CF_HDROP: list of attached image files
    let mut files_u16: Vec<u16> = Vec::new();
    for p in paths {
        files_u16.extend(p.as_os_str().encode_wide());
        files_u16.push(0);
    }
    files_u16.push(0);
    let hdr_sz = std::mem::size_of::<DROPFILES>();
    let total_drop = hdr_sz + files_u16.len() * std::mem::size_of::<u16>();
    let h_drop = GlobalAlloc(GMEM_MOVEABLE, total_drop);
    if !h_drop.is_null() {
        let p_mem = GlobalLock(h_drop) as *mut u8;
        if !p_mem.is_null() {
            let df = DROPFILES {
                pFiles: hdr_sz as u32,
                pt: POINT { x: 0, y: 0 },
                fNC: 0,
                fWide: 1,
            };
            ptr::write_unaligned(p_mem as *mut DROPFILES, df);
            ptr::copy_nonoverlapping(
                files_u16.as_ptr() as *const u8,
                p_mem.add(hdr_sz),
                files_u16.len() * std::mem::size_of::<u16>(),
            );
            GlobalUnlock(h_drop);
            if SetClipboardData(CF_HDROP, h_drop).is_null() {
                GlobalFree(h_drop);
            }
        } else {
            GlobalFree(h_drop);
        }
    }

    // 2. CF_DIB for first image so Ctrl+V works directly in GitHub / Chrome / Edge
    if let Some(first) = paths.first() {
        if let Ok(mut img) = image::open(first) {
            if img.width() > 2560 || img.height() > 2560 {
                img = img.thumbnail(2560, 2560);
            }
            let rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            if w > 0 && h > 0 && w <= 4096 && h <= 4096 {
                let dib_hdr_sz = std::mem::size_of::<BITMAPINFOHEADER>();
                let px_bytes = (w as usize) * (h as usize) * 4;
                let h_dib = GlobalAlloc(GMEM_MOVEABLE, dib_hdr_sz + px_bytes);
                if !h_dib.is_null() {
                    let p_dib = GlobalLock(h_dib) as *mut u8;
                    if !p_dib.is_null() {
                        let mut bmi: BITMAPINFOHEADER = std::mem::zeroed();
                        bmi.biSize = dib_hdr_sz as u32;
                        bmi.biWidth = w as i32;
                        bmi.biHeight = h as i32; // bottom-up DIB
                        bmi.biPlanes = 1;
                        bmi.biBitCount = 32;
                        bmi.biCompression = BI_RGB;
                        bmi.biSizeImage = px_bytes as u32;
                        ptr::write_unaligned(p_dib as *mut BITMAPINFOHEADER, bmi);

                        let dst = std::slice::from_raw_parts_mut(p_dib.add(dib_hdr_sz), px_bytes);
                        let raw = rgba.as_raw();
                        let row_bytes = (w as usize) * 4;
                        for y in 0..h as usize {
                            let src_row = &raw[(h as usize - 1 - y) * row_bytes..(h as usize - y) * row_bytes];
                            let dst_row = &mut dst[y * row_bytes..(y + 1) * row_bytes];
                            for (dp, sp) in dst_row.chunks_exact_mut(4).zip(src_row.chunks_exact(4)) {
                                dp[0] = sp[2];
                                dp[1] = sp[1];
                                dp[2] = sp[0];
                                dp[3] = sp[3];
                            }
                        }
                        GlobalUnlock(h_dib);
                        if SetClipboardData(CF_DIB, h_dib).is_null() {
                            GlobalFree(h_dib);
                        }
                    } else {
                        GlobalFree(h_dib);
                    }
                }
            }
        }
    }

    CloseClipboard();
}
