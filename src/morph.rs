use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
    HDC, HGDIOBJ,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetSystemMetrics, GetWindowLongPtrW,
    RegisterClassExW, SetWindowLongPtrW, ShowWindow, UpdateLayeredWindow, CREATESTRUCTW,
    GWLP_USERDATA, SM_CXSCREEN, SM_CXVIRTUALSCREEN, SM_CYSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WM_DESTROY,
    WM_ERASEBKGND, WM_NCCREATE, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

use crate::d2d::{
    lerp_color, rgb, rgba, D2DContext, FontKind, HAlign, RectF,
};

const MORPH_CLASS: &str = "DerzanSoundMorphOverlay";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MorphDir {
    PillToMain,
    MainToPill,
}

#[derive(Clone)]
pub struct MorphParams {
    pub dir: MorphDir,
    pub start_rect: RectF,
    pub end_rect: RectF,
    pub start_radius: f32,
    pub end_radius: f32,
    #[allow(dead_code)]
    pub main_top_inset: f32,
    pub title: String,
    pub artist: String,
}

pub struct MorphState {
    pub hwnd: HWND,
    d2d: Option<D2DContext>,
    mem_dc: HDC,
    dib: HBITMAP,
    old_obj: HGDIOBJ,
    buf_w: i32,
    buf_h: i32,
    origin_x: i32,
    origin_y: i32,
    active: bool,
    t: f32,
    fade_out: f32,
    finishing: bool,
    params: Option<MorphParams>,
    cover_bmp: Option<ID2D1Bitmap>,
    pending_cover: Option<(u32, u32, Vec<u8>)>,
    main_bmp: Option<ID2D1Bitmap>,
    pending_main: Option<(u32, u32, Vec<u8>)>,
    destroyed_flag: Arc<AtomicBool>,
}

impl Drop for MorphState {
    fn drop(&mut self) {
        self.cover_bmp = None;
        self.main_bmp = None;
        self.pending_cover = None;
        self.pending_main = None;
        if let Some(d2d) = &mut self.d2d {
            d2d.drop_target();
        }
        self.d2d = None;
        unsafe {
            free_dib(self);
        }
        self.destroyed_flag.store(true, Ordering::Release);
    }
}

pub struct MorphOverlay {
    state_ptr: *mut MorphState,
    destroyed_flag: Arc<AtomicBool>,
}

impl Drop for MorphOverlay {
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

impl MorphOverlay {
    pub unsafe fn create() -> Option<Self> {
        let instance: HINSTANCE = GetModuleHandleW(ptr::null());
        let cls = wide(MORPH_CLASS);
        let title = wide("Derzan Morph");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(morph_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance,
            hIcon: ptr::null_mut(),
            hCursor: ptr::null_mut(),
            hbrBackground: ptr::null_mut(),
            lpszMenuName: ptr::null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: ptr::null_mut(),
        };
        RegisterClassExW(&wc);

        let destroyed_flag = Arc::new(AtomicBool::new(false));
        let st = Box::new(MorphState {
            hwnd: ptr::null_mut(),
            d2d: None,
            mem_dc: ptr::null_mut(),
            dib: ptr::null_mut(),
            old_obj: ptr::null_mut(),
            buf_w: 0,
            buf_h: 0,
            origin_x: 0,
            origin_y: 0,
            active: false,
            t: 0.0,
            fade_out: 1.0,
            finishing: false,
            params: None,
            cover_bmp: None,
            pending_cover: None,
            main_bmp: None,
            pending_main: None,
            destroyed_flag: destroyed_flag.clone(),
        });
        let ptr = Box::into_raw(st);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            100,
            100,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr as *mut _,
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

    pub unsafe fn is_active(&self) -> bool {
        (*self.state_ptr).active
    }

    pub unsafe fn cancel(&self) {
        let hwnd = {
            let st = &mut *self.state_ptr;
            st.active = false;
            st.finishing = false;
            st.params = None;
            st.pending_cover = None;
            st.pending_main = None;
            st.hwnd
        };
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_HIDE);
        }
    }

    pub unsafe fn start(
        &self,
        params: MorphParams,
        cover_bgra: Option<(u32, u32, &[u8])>,
        main_snap: Option<(u32, u32, &[u8])>,
    ) {
        let st = &mut *self.state_ptr;
        let pad = 28.0;
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        let (v_left, v_top, v_right, v_bottom) = if vw > 0 && vh > 0 {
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
        };

        let u_left = (params.start_rect.left.min(params.end_rect.left) - pad).max(v_left);
        let u_top = (params.start_rect.top.min(params.end_rect.top) - pad).max(v_top);
        let u_right = (params.start_rect.right.max(params.end_rect.right) + pad).min(v_right);
        let u_bottom = (params.start_rect.bottom.max(params.end_rect.bottom) + pad).min(v_bottom);

        let origin_x = u_left.floor() as i32;
        let origin_y = u_top.floor() as i32;
        let bw = (u_right.ceil() as i32 - origin_x).max(64);
        let bh = (u_bottom.ceil() as i32 - origin_y).max(64);

        alloc_dib(st, bw, bh);
        st.origin_x = origin_x;
        st.origin_y = origin_y;
        st.params = Some(params);
        st.active = true;
        st.t = 0.0;
        st.fade_out = 1.0;
        st.finishing = false;
        st.cover_bmp = None;
        st.pending_cover = cover_bgra.map(|(w, h, b)| (w, h, b.to_vec()));
        st.main_bmp = None;
        st.pending_main = main_snap.map(|(w, h, b)| (w, h, b.to_vec()));

        let hwnd = st.hwnd;
        render_morph(st);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }

    /// Возвращает `(done, should_reveal_target_now)`.
    pub unsafe fn step(&self, dt: f32) -> (bool, bool) {
        let st = &mut *self.state_ptr;
        if !st.active {
            return (true, false);
        }

        let speed = match st.params.as_ref().map(|p| p.dir) {
            Some(MorphDir::PillToMain) => 3.8, // ~0.26s
            Some(MorphDir::MainToPill) => 4.2, // ~0.24s
            None => 4.0,
        };

        let mut reveal_now = false;
        if !st.finishing {
            st.t = (st.t + dt * speed).min(1.0);
            if st.t >= 1.0 {
                st.finishing = true;
                reveal_now = true;
            }
        } else {
            st.fade_out = (st.fade_out - dt * 40.0).max(0.0);
        }

        render_morph(st);

        if st.finishing && st.fade_out <= 0.01 {
            self.stop_and_free();
            return (true, false);
        }
        (false, reveal_now)
    }

    pub unsafe fn stop_and_free(&self) {
        let hwnd = {
            let st = &mut *self.state_ptr;
            st.active = false;
            st.params = None;
            st.cover_bmp = None;
            st.pending_cover = None;
            st.main_bmp = None;
            st.pending_main = None;
            if let Some(d2d) = &mut st.d2d {
                d2d.drop_target();
            }
            free_dib(st);
            st.hwnd
        };
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_HIDE);
        }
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

unsafe fn alloc_dib(st: &mut MorphState, w: i32, h: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    if st.buf_w == w && st.buf_h == h && !st.dib.is_null() && !st.mem_dc.is_null() {
        return;
    }
    if let Some(d2d) = &mut st.d2d {
        d2d.drop_target();
    }
    st.cover_bmp = None;
    st.main_bmp = None;
    free_dib(st);
    let mem_dc = CreateCompatibleDC(ptr::null_mut());
    if mem_dc.is_null() {
        return;
    }
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    bmi.bmiHeader.biHeight = -h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut core::ffi::c_void = ptr::null_mut();
    let dib = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
    if dib.is_null() {
        DeleteDC(mem_dc);
        return;
    }
    let old_obj = SelectObject(mem_dc, dib as HGDIOBJ);
    st.mem_dc = mem_dc;
    st.dib = dib;
    st.old_obj = old_obj;
    st.buf_w = w;
    st.buf_h = h;
}

unsafe fn free_dib(st: &mut MorphState) {
    if !st.mem_dc.is_null() {
        if !st.old_obj.is_null() {
            SelectObject(st.mem_dc, st.old_obj);
            st.old_obj = ptr::null_mut();
        }
        if !st.dib.is_null() {
            DeleteObject(st.dib as HGDIOBJ);
            st.dib = ptr::null_mut();
        }
        DeleteDC(st.mem_dc);
        st.mem_dc = ptr::null_mut();
    }
    st.buf_w = 0;
    st.buf_h = 0;
}

unsafe extern "system" fn morph_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        let st_ptr = cs.lpCreateParams as *mut MorphState;
        (*st_ptr).hwnd = hwnd;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, st_ptr as isize);
        return 1;
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut MorphState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match msg {
        WM_ERASEBKGND => 1,
        WM_DESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let boxed = Box::from_raw(ptr);
            drop(boxed);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[allow(dead_code)]
#[inline]
fn ease_out_quint(x: f32) -> f32 {
    1.0 - (1.0 - x).powi(5)
}

#[inline]
fn ease_in_out_cubic(x: f32) -> f32 {
    if x < 0.5 {
        4.0 * x * x * x
    } else {
        1.0 - (-2.0 * x + 2.0).powi(3) / 2.0
    }
}

#[inline]
fn lerpf(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

unsafe fn render_morph(st: &mut MorphState) {
    let Some(params) = st.params.as_ref().cloned() else {
        return;
    };
    if st.mem_dc.is_null() || st.buf_w <= 0 || st.buf_h <= 0 {
        return;
    }
    if st.d2d.is_none() {
        st.d2d = D2DContext::new().ok();
    }
    let Some(mut d2d) = st.d2d.take() else { return };
    if d2d.ensure_dc_target().is_err() {
        st.d2d = Some(d2d);
        return;
    }
    if let Some((cw, ch, bytes)) = st.pending_cover.take() {
        st.cover_bmp = d2d.create_bitmap_bgra(cw, ch, &bytes);
    }
    if let Some((mw, mh, mbytes)) = st.pending_main.take() {
        st.main_bmp = d2d.create_bitmap_bgra(mw, mh, &mbytes);
    }

    let dc_handle = std::mem::transmute::<HDC, windows::Win32::Graphics::Gdi::HDC>(st.mem_dc);
    if d2d.bind_dc(dc_handle, st.buf_w, st.buf_h).is_err() {
        st.d2d = Some(d2d);
        return;
    }

    let t = st.t.clamp(0.0, 1.0);
    let op = st.fade_out.clamp(0.0, 1.0);

    let e = ease_in_out_cubic(t);

    let ox = st.origin_x as f32;
    let oy = st.origin_y as f32;

    let left = lerpf(params.start_rect.left, params.end_rect.left, e) - ox;
    let top = lerpf(params.start_rect.top, params.end_rect.top, e) - oy;
    let right = lerpf(params.start_rect.right, params.end_rect.right, e) - ox;
    let bottom = lerpf(params.start_rect.bottom, params.end_rect.bottom, e) - oy;
    let radius = lerpf(params.start_radius, params.end_radius, e);

    let body = RectF::new(left, top, right, bottom);

    d2d.begin_draw_transparent();

    // Мягкий ореол-тень вокруг морф-капли
    let sh_scale = (body.width().min(body.height()) / 48.0).clamp(0.25, 1.0);
    for i in 1..=3 {
        let exp = i as f32 * 4.0 * sh_scale;
        let sa = (0.26 - i as f32 * 0.07) * op;
        d2d.fill_round_rect(
            RectF::new(body.left - exp, body.top - exp * 0.5, body.right + exp, body.bottom + exp * 1.2),
            radius + exp,
            rgba(0, 0, 0, sa),
        );
    }

    // Тёмная подложка морфа
    let bg_col = lerp_color(rgb(8, 8, 11), rgb(9, 9, 11), e);
    d2d.fill_round_rect(body, radius, rgba_from_color(bg_col, 0.98 * op));

    d2d.push_clip(body);

    let main_prog = match params.dir {
        MorphDir::PillToMain => e,
        MorphDir::MainToPill => 1.0 - e,
    };

    // Реальный снимок главного окна (совпадение 1-в-1)
    if let Some(mbmp) = &st.main_bmp {
        let main_a = ((main_prog - 0.12) / 0.88).clamp(0.0, 1.0) * op;
        if main_a > 0.01 {
            d2d.draw_bitmap_rounded(mbmp, body, radius, main_a);
        }
    }

    // Слой пилюли / точки при переходе к пилюле / от пилюли
    if main_prog < 0.45 {
        let pill_a = ((0.45 - main_prog) / 0.45).clamp(0.0, 1.0) * op;
        let bw = body.width();
        let bh = body.height();
        if bw >= 140.0 && bh >= 40.0 {
            let p_cov_size = 34.0f32;
            let p_cov_x = body.left + 12.0;
            let p_cov_y = body.top + (bh.min(52.0) - p_cov_size) * 0.5;
            let p_cov_rect = RectF::new(p_cov_x, p_cov_y, p_cov_x + p_cov_size, p_cov_y + p_cov_size);

            if let Some(bmp) = &st.cover_bmp {
                d2d.draw_bitmap_rounded(bmp, p_cov_rect, 10.0, pill_a);
            } else {
                d2d.fill_round_rect(p_cov_rect, 10.0, rgba(26, 26, 33, pill_a));
            }
            d2d.draw_round_rect(p_cov_rect, 10.0, rgba(255, 255, 255, 0.16 * pill_a), 1.0);

            let tx_l = p_cov_rect.right + 10.0;
            let tx_r = (body.right - 16.0).max(tx_l + 40.0);
            d2d.draw_text(
                &params.title,
                RectF::new(tx_l, p_cov_rect.top + 1.0, tx_r, p_cov_rect.top + 19.0),
                FontKind::Small,
                rgba(244, 244, 246, pill_a),
                HAlign::Left,
            );
            d2d.draw_text(
                &params.artist,
                RectF::new(tx_l, p_cov_rect.top + 17.0, tx_r, p_cov_rect.top + 34.0),
                FontKind::Small,
                rgba(156, 156, 168, pill_a),
                HAlign::Left,
            );
        } else if bw < 140.0 && bh < 80.0 {
            let cx = (body.left + body.right) * 0.5;
            let cy = (body.top + body.bottom) * 0.5;
            let d = bw.min(bh);
            if d >= 26.0 {
                let sz = (d - 5.0).max(8.0);
                let dr = RectF::new(cx - sz * 0.5, cy - sz * 0.5, cx + sz * 0.5, cy + sz * 0.5);
                if let Some(bmp) = &st.cover_bmp {
                    d2d.draw_bitmap_rounded(bmp, dr, sz * 0.5, pill_a);
                } else {
                    d2d.fill_circle(cx, cy, sz * 0.3, rgba(250, 250, 252, 0.8 * pill_a));
                }
            } else {
                d2d.fill_circle(cx, cy, (d * 0.24).max(2.5), rgba(250, 250, 252, 0.88 * pill_a));
            }
        } else if bw >= 48.0 && bh >= 80.0 {
            let cov_sz = (bw - 20.0).clamp(28.0, 44.0);
            let cx = (body.left + body.right) * 0.5;
            let cr = RectF::new(cx - cov_sz * 0.5, body.top + 10.0, cx + cov_sz * 0.5, body.top + 10.0 + cov_sz);
            if let Some(bmp) = &st.cover_bmp {
                d2d.draw_bitmap_rounded(bmp, cr, 11.0, pill_a);
            } else {
                d2d.fill_round_rect(cr, 11.0, rgba(26, 26, 33, pill_a));
            }
        }
    }

    d2d.pop_clip();

    d2d.draw_round_rect(body, radius, rgba(255, 255, 255, 0.14 * op), 1.0);

    let ok = d2d.end_draw();
    st.d2d = Some(d2d);
    if !ok {
        st.cover_bmp = None;
        st.main_bmp = None;
        return;
    }

    let dst_pt = POINT { x: st.origin_x, y: st.origin_y };
    let src_pt = POINT { x: 0, y: 0 };
    let sz = SIZE { cx: st.buf_w, cy: st.buf_h };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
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

#[inline]
fn rgba_from_color(c: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F, a: f32) -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F { r: c.r, g: c.g, b: c.b, a }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn rect_to_screen(r: RECT) -> RectF {
    RectF::new(r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
}
