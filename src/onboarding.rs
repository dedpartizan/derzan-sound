use crate::d2d::{
    lerp_color, mul_alpha, rgb, rgba, with_alpha_helper, ButtonStyle, D2DContext, FontKind,
    HAlign, RectF, COLOR_TEXT,
};
use crate::online;
use crate::ui::{hover_weight_slots, AppLanguage, HitAction, HoverSlot, UiState};

pub(crate) struct OnboardingState {
    pub open: bool,
    pub step: u8, // 0 = Welcome & Language, 1 = Music Sources
    pub open_anim: f32,
    pub step_anim: f32,
    pub lang_anim: f32, // 0.0 = Ru, 1.0 = En
    pub clock: f32,
    pub ambient_rgb: [f32; 3],
    pub target_ambient_rgb: [f32; 3],
}

impl OnboardingState {
    pub fn new(onboarding_done: bool, lang: AppLanguage) -> Self {
        let is_open = !onboarding_done;
        Self {
            open: is_open,
            step: 0,
            open_anim: if is_open { 0.01 } else { 0.0 },
            step_anim: 0.0,
            lang_anim: if lang.is_en() { 1.0 } else { 0.0 },
            clock: 0.0,
            ambient_rgb: [255.0, 255.0, 255.0],
            target_ambient_rgb: [255.0, 255.0, 255.0],
        }
    }

    pub fn is_animating(&self) -> bool {
        let step_target = if self.step == 0 { 0.0 } else { 1.0 };
        self.open
            || self.open_anim > 0.001
            || (step_target - self.step_anim).abs() > 0.001
    }

    pub fn step_animations(&mut self, dt: f32, is_en: bool) {
        let open_target = if self.open { 1.0 } else { 0.0 };
        let open_speed = if self.open { 6.8 } else { 9.5 };
        let open_alpha = 1.0 - (-open_speed * dt).exp();
        self.open_anim += (open_target - self.open_anim) * open_alpha;
        if (open_target - self.open_anim).abs() < 0.0008 {
            self.open_anim = open_target;
        }

        let step_target = if self.step == 0 { 0.0 } else { 1.0 };
        let step_alpha = 1.0 - (-7.5 * dt).exp();
        self.step_anim += (step_target - self.step_anim) * step_alpha;
        if (step_target - self.step_anim).abs() < 0.0008 {
            self.step_anim = step_target;
        }

        let lang_target = if is_en { 1.0 } else { 0.0 };
        let lang_alpha = 1.0 - (-10.5 * dt).exp();
        self.lang_anim += (lang_target - self.lang_anim) * lang_alpha;
        if (lang_target - self.lang_anim).abs() < 0.0008 {
            self.lang_anim = lang_target;
        }

        let amb_alpha = 1.0 - (-5.5 * dt).exp();
        for c in 0..3 {
            self.ambient_rgb[c] += (self.target_ambient_rgb[c] - self.ambient_rgb[c]) * amb_alpha;
        }

        if self.is_animating() {
            self.clock = (self.clock + dt) % 3600.0;
        }
    }
}

#[inline]
fn smoothstep01(u: f32) -> f32 {
    let x = u.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

pub(crate) fn paint_onboarding(
    d2d: &D2DContext,
    ui: &mut UiState,
    w: f32,
    h: f32,
    mx: f32,
    my: f32,
) {
    let lang = ui.state.language;
    let app_name = ui.display_app_name().to_string();
    let tracks_len = ui.tracks.len();
    let last_dt = ui.last_dt;
    paint_onboarding_inner(
        d2d,
        &mut ui.onboarding,
        lang,
        &app_name,
        tracks_len,
        &mut ui.hover_slots,
        last_dt,
        &mut ui.hit_zones,
        w,
        h,
        mx,
        my,
    );
}

#[allow(clippy::too_many_arguments)]
fn paint_onboarding_inner(
    d2d: &D2DContext,
    ob: &mut OnboardingState,
    lang: AppLanguage,
    app_name: &str,
    tracks_len: usize,
    hover_slots: &mut Vec<HoverSlot>,
    last_dt: f32,
    hit_zones: &mut Vec<(u64, RectF, HitAction)>,
    w: f32,
    h: f32,
    mx: f32,
    my: f32,
) {
    if ob.open {
        hit_zones.clear();
    }

    let t = ob.open_anim.clamp(0.0, 1.0);
    if t <= 0.002 {
        return;
    }
    let e = 1.0 - (1.0 - t).powi(4);
    let clock = ob.clock;
    let is_en = lang.is_en();
    let brand_upper = app_name.to_uppercase();

    // Reset target studio spotlight for this frame; hovered cards in Step 1 override it.
    ob.target_ambient_rgb = [255.0, 255.0, 255.0];
    let [ar, ag, ab] = ob.ambient_rgb;

    // 1. Full-Bleed Obsidian Backdrop + Smooth GPU Radial Studio Lighting
    d2d.fill_rect(
        RectF::new(-2.0, -2.0, w + 2.0, h + 2.0),
        rgba(7, 7, 10, 0.985 * e),
    );
    d2d.fill_radial_glow(
        w * 0.5,
        -h * 0.04,
        w * 0.62,
        h * 0.52,
        rgba(
            ar.clamp(0.0, 255.0) as u8,
            ag.clamp(0.0, 255.0) as u8,
            ab.clamp(0.0, 255.0) as u8,
            0.095 * e,
        ),
    );
    d2d.fill_radial_glow(
        w * 0.5,
        h * 1.12,
        w * 0.60,
        h * 0.42,
        rgba(120, 155, 220, 0.035 * e),
    );

    // Architectural studio inset frame
    let frame_r = RectF::new(16.0, 16.0, w - 16.0, h - 16.0);
    d2d.draw_round_rect(frame_r, 16.0, rgba(255, 255, 255, 0.045 * e), 1.0);

    // 2. Minimal Top Navigation Bar
    let top_y = 32.0;
    let nav_l = 40.0;
    let nav_r = w - 40.0;

    // Left: Living Derzan Sound EQ mark + wordmark
    let eq_x = nav_l;
    let eq_cy = top_y + 13.0;
    let bar_phases = [0.0f32, 1.1, 2.2, 3.4, 4.5];
    for (bi, &ph) in bar_phases.iter().enumerate() {
        let amp = 0.5 + 0.5 * (clock * (3.2 + bi as f32 * 0.4) + ph).sin();
        let bh = 5.0 + amp * 11.0;
        let bx = eq_x + bi as f32 * 4.2;
        d2d.fill_round_rect(
            RectF::new(bx, eq_cy - bh * 0.5, bx + 2.4, eq_cy + bh * 0.5),
            1.2,
            rgba(250, 250, 252, 0.90 * e),
        );
    }
    d2d.draw_text_sized(
        &brand_upper,
        RectF::new(eq_x + 28.0, top_y, eq_x + 240.0, top_y + 26.0),
        12.5,
        true,
        false,
        rgba(232, 232, 238, 0.88 * e),
        HAlign::Left,
    );

    // Center: Clickable Editorial Step Tabs + Gliding Underline
    let step_anim = ob.step_anim.clamp(0.0, 1.0);
    let step_tab_w = 114.0;
    let step_gap = 20.0;
    let steps_total_w = step_tab_w * 2.0 + step_gap;
    let steps_l = w * 0.5 - steps_total_w * 0.5;
    let t0_r = RectF::new(steps_l, top_y - 2.0, steps_l + step_tab_w, top_y + 28.0);
    let t1_r = RectF::new(t0_r.right + step_gap, top_y - 2.0, t0_r.right + step_gap + step_tab_w, top_y + 28.0);

    let ht0 = hover_weight_slots(hover_slots, last_dt, 9505, t0_r.contains(mx, my));
    let ht1 = hover_weight_slots(hover_slots, last_dt, 9506, t1_r.contains(mx, my));
    let a_t0 = (1.0 - step_anim).clamp(0.0, 1.0);
    let a_t1 = step_anim.clamp(0.0, 1.0);
    let col_t0 = lerp_color(rgba(128, 130, 142, 0.72), COLOR_TEXT, (a_t0 + ht0 * 0.35).clamp(0.0, 1.0));
    let col_t1 = lerp_color(rgba(128, 130, 142, 0.72), COLOR_TEXT, (a_t1 + ht1 * 0.35).clamp(0.0, 1.0));

    let lbl_s0 = if is_en { "01  Language" } else { "01  Язык" };
    let lbl_s1 = if is_en { "02  Music" } else { "02  Музыка" };
    d2d.draw_text_sized(lbl_s0, t0_r, 12.0, a_t0 > 0.5, false, mul_alpha(col_t0, e), HAlign::Center);
    d2d.draw_text_sized(lbl_s1, t1_r, 12.0, a_t1 > 0.5, false, mul_alpha(col_t1, e), HAlign::Center);

    let line_x = steps_l + step_anim * (step_tab_w + step_gap);
    d2d.fill_round_rect(
        RectF::new(line_x + 18.0, top_y + 28.0, line_x + step_tab_w - 18.0, top_y + 30.0),
        1.0,
        rgba(250, 250, 252, 0.90 * e),
    );
    if ob.open {
        hit_zones.push((9505, t0_r, HitAction::OnboardingBack));
        hit_zones.push((9506, t1_r, HitAction::OnboardingNext));
    }

    // Right: Minimal Ghost Skip Button
    let skip_r = RectF::new(nav_r - 108.0, top_y - 2.0, nav_r, top_y + 28.0);
    let h_skip = hover_weight_slots(hover_slots, last_dt, 9501, skip_r.contains(mx, my));
    let skip_col = lerp_color(rgba(148, 150, 162, 0.85), COLOR_TEXT, h_skip);
    if h_skip > 0.02 {
        d2d.fill_round_rect(skip_r, 8.0, rgba(255, 255, 255, 0.06 * h_skip * e));
    }
    d2d.draw_text_sized(
        if is_en { "Skip" } else { "Пропустить" },
        skip_r,
        12.5,
        false,
        false,
        mul_alpha(skip_col, e),
        HAlign::Center,
    );
    if ob.open {
        hit_zones.push((9501, skip_r, HitAction::OnboardingFinish));
    }

    // Main canvas clip below header
    let canvas_r = RectF::new(24.0, 74.0, w - 24.0, h - 24.0);
    d2d.push_clip(canvas_r);

    let cy_stage = (canvas_r.top + canvas_r.bottom) * 0.5 + (1.0 - e) * 18.0;

    // =========================================================================
    // STEP 0: MONUMENTAL WELCOME + INVERTED PLATINUM LANGUAGE CARDS
    // =========================================================================
    let a0 = smoothstep01(1.0 - step_anim * 1.45) * e;
    if a0 > 0.008 {
        let sx0 = -smoothstep01(step_anim) * 88.0;
        let cx0 = w * 0.5 + sx0;
        let blk_h = 410.0;
        let y_top = (cy_stage - blk_h * 0.5).max(canvas_r.top + 8.0);

        // Eyebrow
        let eyebrow = if is_en {
            format!("WELCOME TO {}", brand_upper)
        } else {
            format!("ДОБРО ПОЖАЛОВАТЬ В {}", brand_upper)
        };
        d2d.draw_text_sized(
            &eyebrow,
            RectF::new(cx0 - 300.0, y_top, cx0 + 300.0, y_top + 20.0),
            11.0,
            true,
            false,
            rgba(130, 134, 148, 0.88 * a0),
            HAlign::Center,
        );

        // Monumental Hero Line 1
        d2d.draw_text_sized(
            if is_en { "Welcome" } else { "Добро пожаловать" },
            RectF::new(cx0 - 360.0, y_top + 24.0, cx0 + 360.0, y_top + 84.0),
            46.0,
            true,
            false,
            rgba(252, 252, 255, a0),
            HAlign::Center,
        );

        // Crisp Subtitle Line 2
        d2d.draw_text_sized(
            if is_en {
                "Choose your interface language to get started"
            } else {
                "Выберите язык интерфейса, чтобы начать"
            },
            RectF::new(cx0 - 360.0, y_top + 86.0, cx0 + 360.0, y_top + 122.0),
            18.5,
            false,
            false,
            rgba(166, 170, 184, 0.94 * a0),
            HAlign::Center,
        );

        // Two Architectural Language Tiles
        let tile_w = ((w - 110.0) * 0.5).clamp(240.0, 296.0);
        let tile_h = 152.0;
        let tile_gap = 20.0;
        let tiles_top = y_top + 148.0;
        let r_ru = RectF::new(cx0 - tile_gap * 0.5 - tile_w, tiles_top, cx0 - tile_gap * 0.5, tiles_top + tile_h);
        let r_en = RectF::new(cx0 + tile_gap * 0.5, tiles_top, cx0 + tile_gap * 0.5 + tile_w, tiles_top + tile_h);

        let lang_anim = ob.lang_anim.clamp(0.0, 1.0);
        let langs = [
            (
                AppLanguage::Ru,
                r_ru,
                9502u64,
                "RU",
                "Русский",
                "Интерфейс и подсказки на русском",
                1.0 - lang_anim,
            ),
            (
                AppLanguage::En,
                r_en,
                9503u64,
                "EN",
                "English",
                "Clean English UI & controls",
                lang_anim,
            ),
        ];

        for &(lang, base_r, hit_id, code, name, desc, act_w) in &langs {
            let hw = hover_weight_slots(hover_slots, last_dt, hit_id, base_r.contains(mx, my));
            let lift = -3.0 * hw * (1.0 - act_w * 0.6);
            let tr = RectF::new(base_r.left, base_r.top + lift, base_r.right, base_r.bottom + lift);

            // Soft GPU platinum halo behind active tile
            if act_w > 0.04 {
                d2d.fill_radial_glow(
                    (tr.left + tr.right) * 0.5,
                    (tr.top + tr.bottom) * 0.5,
                    tile_w * 0.72,
                    tile_h * 0.85,
                    rgba(255, 255, 255, 0.14 * act_w * a0),
                );
            }

            let bg_inactive = lerp_color(rgb(16, 17, 22), rgb(22, 23, 30), hw);
            let bg = lerp_color(bg_inactive, rgb(244, 244, 247), act_w);
            let border = lerp_color(
                lerp_color(rgba(255, 255, 255, 0.09), rgba(255, 255, 255, 0.28), hw),
                rgba(255, 255, 255, 0.96),
                act_w,
            );
            d2d.fill_round_rect(tr, 18.0, mul_alpha(bg, a0));
            d2d.draw_round_rect(tr, 18.0, mul_alpha(border, a0), 1.0);

            let fg_primary = lerp_color(rgb(246, 246, 250), rgb(9, 9, 11), act_w);
            let fg_secondary = lerp_color(rgb(142, 146, 160), rgb(82, 84, 94), act_w);

            // Bold Swiss Monogram "RU" / "EN"
            d2d.draw_text_sized(
                code,
                RectF::new(tr.left + 24.0, tr.top + 20.0, tr.left + 120.0, tr.top + 62.0),
                34.0,
                true,
                false,
                with_alpha_helper(fg_primary, a0),
                HAlign::Left,
            );

            // Minimal selection indicator dot in top right
            let dot_cx = tr.right - 28.0;
            let dot_cy = tr.top + 32.0;
            let ring_col = lerp_color(rgba(255, 255, 255, 0.20), rgba(9, 9, 11, 0.88), act_w);
            d2d.draw_circle(dot_cx, dot_cy, 8.5, mul_alpha(ring_col, a0), 1.6);
            if act_w > 0.05 {
                d2d.fill_circle(dot_cx, dot_cy, 4.2 * act_w, rgba(9, 9, 11, act_w * a0));
            }

            // Title & short descriptor at bottom left
            d2d.draw_text_sized(
                name,
                RectF::new(tr.left + 24.0, tr.bottom - 62.0, tr.right - 20.0, tr.bottom - 36.0),
                19.0,
                true,
                false,
                with_alpha_helper(fg_primary, a0),
                HAlign::Left,
            );
            d2d.draw_text_sized(
                desc,
                RectF::new(tr.left + 24.0, tr.bottom - 35.0, tr.right - 20.0, tr.bottom - 14.0),
                12.5,
                false,
                false,
                with_alpha_helper(fg_secondary, a0),
                HAlign::Left,
            );

            if ob.open && ob.step == 0 {
                hit_zones.push((hit_id, base_r, HitAction::OnboardingSetLang(lang)));
            }
        }

        // Primary Full-Pill CTA
        let cta_w = 228.0;
        let cta_h = 48.0;
        let cta_top = tiles_top + tile_h + 32.0;
        let cta_r = RectF::new(cx0 - cta_w * 0.5, cta_top, cx0 + cta_w * 0.5, cta_top + cta_h);
        let h_cta = hover_weight_slots(hover_slots, last_dt, 9504, cta_r.contains(mx, my));
        if h_cta > 0.03 {
            d2d.fill_radial_glow(
                cx0,
                cta_top + cta_h * 0.5,
                160.0,
                56.0,
                rgba(255, 255, 255, 0.16 * h_cta * a0),
            );
        }
        let cta_lbl = if is_en { "Continue  →" } else { "Продолжить  →" };
        d2d.draw_button_alpha(cta_r, 24.0, h_cta, ButtonStyle::Accent, cta_lbl, FontKind::SemiBold, a0);
        if ob.open && ob.step == 0 {
            hit_zones.push((9504, cta_r, HitAction::OnboardingNext));
        }

        // Quiet key hint
        d2d.draw_text_sized(
            if is_en { "Enter — continue   ·   Esc — skip" } else { "Enter — далее   ·   Esc — пропустить" },
            RectF::new(cx0 - 200.0, cta_top + cta_h + 10.0, cx0 + 200.0, cta_top + cta_h + 30.0),
            11.0,
            false,
            false,
            rgba(100, 102, 114, 0.85 * a0),
            HAlign::Center,
        );
    }

    // =========================================================================
    // STEP 1: SPACIOUS BENTO GRID FOR MUSIC SOURCES
    // =========================================================================
    let s1_u = ((step_anim - 0.16) / 0.84).clamp(0.0, 1.0);
    let a1 = smoothstep01(s1_u) * e;
    if a1 > 0.008 {
        let sx1 = (1.0 - smoothstep01(step_anim)) * 88.0;
        let grid_w = (w - 96.0).clamp(560.0, 800.0);
        let grid_l = w * 0.5 - grid_w * 0.5 + sx1;
        let grid_r = grid_l + grid_w;
        let avail_h = canvas_r.height().max(340.0);
        let compact_v = avail_h < 438.0;
        let r1_top_off = if compact_v { 78.0 } else { 96.0 };
        let r1_h = if compact_v { 134.0 } else { 152.0 };
        let r2_gap = if compact_v { 10.0 } else { 14.0 };
        let r2_h = if compact_v { 82.0 } else { 92.0 };
        let foot_gap = if compact_v { 16.0 } else { 28.0 };
        let blk_h = r1_top_off + r1_h + r2_gap + r2_h + foot_gap + 44.0;
        let y_top = (cy_stage - blk_h * 0.5).max(canvas_r.top + 4.0);
        let stagger_r1 = (1.0 - a1) * 10.0;
        let stagger_r2 = (1.0 - a1) * 20.0;

        // Header
        d2d.draw_text_sized(
            if is_en { "Bring your music" } else { "Подключите вашу музыку" },
            RectF::new(grid_l, y_top, grid_r, y_top + if compact_v { 40.0 } else { 46.0 }),
            if compact_v { 31.0 } else { 36.0 },
            true,
            false,
            rgba(252, 252, 255, a1),
            HAlign::Center,
        );
        d2d.draw_text_sized(
            if is_en {
                "Import playlists by link, search online, or open a local folder"
            } else {
                "Импортируйте плейлисты по ссылке, найдите треки в сети или выберите папку"
            },
            RectF::new(grid_l + 20.0, y_top + if compact_v { 42.0 } else { 48.0 }, grid_r - 20.0, y_top + if compact_v { 66.0 } else { 74.0 }),
            if compact_v { 13.5 } else { 14.5 },
            false,
            false,
            rgba(154, 158, 172, 0.92 * a1),
            HAlign::Center,
        );

        // Row 1: 4 Service Bento Cards
        let r1_top = y_top + r1_top_off + stagger_r1;
        let g4 = 12.0;
        let w4 = (grid_w - g4 * 3.0) / 4.0;

        let services = [
            (
                online::ImportPlatform::AppleMusic,
                9509u64,
                [250.0f32, 45.0, 72.0],
                "AM",
                "Apple Music",
                if is_en { "Playlists & albums" } else { "Плейлисты и альбомы" },
            ),
            (
                online::ImportPlatform::Spotify,
                9512u64,
                [30.0, 215.0, 96.0],
                "SP",
                "Spotify",
                if is_en { "Playlists & albums" } else { "Плейлисты и альбомы" },
            ),
            (
                online::ImportPlatform::SoundCloud,
                9510u64,
                [255.0, 108.0, 32.0],
                "SC",
                "SoundCloud",
                if is_en { "Likes & playlists" } else { "Лайки и плейлисты" },
            ),
            (
                online::ImportPlatform::YandexMusic,
                9511u64,
                [255.0, 204.0, 0.0],
                if is_en { "YM" } else { "ЯМ" },
                if is_en { "Yandex Music" } else { "Яндекс Музыка" },
                if is_en { "Favorites & playlists" } else { "Любимые и плейлисты" },
            ),
        ];

        for (i, &(plat, hit_id, acc_rgb, code, title, desc)) in services.iter().enumerate() {
            let x = grid_l + i as f32 * (w4 + g4);
            let base_r = RectF::new(x, r1_top, x + w4, r1_top + r1_h);
            let hovered = base_r.contains(mx, my);
            if ob.open && ob.step == 1 && hovered {
                ob.target_ambient_rgb = acc_rgb;
            }
            let hw = hover_weight_slots(hover_slots, last_dt, hit_id, hovered);
            let lift = -3.0 * hw;
            let cr = RectF::new(base_r.left, base_r.top + lift, base_r.right, base_r.bottom + lift);
            let accent = rgb(acc_rgb[0] as u8, acc_rgb[1] as u8, acc_rgb[2] as u8);

            let bg = lerp_color(rgb(16, 17, 22), rgb(22, 24, 31), hw);
            let brd = lerp_color(rgba(255, 255, 255, 0.09), with_alpha_helper(accent, 0.72), hw);
            d2d.fill_round_rect(cr, 16.0, with_alpha_helper(bg, a1));

            // Clipped internal GPU studio glow on hover
            d2d.push_clip(cr);
            d2d.fill_radial_glow(
                cr.left + 38.0,
                cr.top + 32.0,
                w4 * 0.85,
                r1_h * 0.85,
                with_alpha_helper(accent, (0.055 + 0.14 * hw) * a1),
            );
            d2d.pop_clip();
            d2d.draw_round_rect(cr, 16.0, mul_alpha(brd, a1), 1.0);

            // Swiss badge + dot
            let pill_r = RectF::new(cr.left + 20.0, cr.top + 18.0, cr.left + 64.0, cr.top + 42.0);
            d2d.fill_round_rect(pill_r, 7.0, with_alpha_helper(accent, (0.14 + 0.10 * hw) * a1));
            d2d.draw_round_rect(pill_r, 7.0, with_alpha_helper(accent, (0.36 + 0.34 * hw) * a1), 1.0);
            d2d.draw_text_sized(
                code,
                pill_r,
                11.5,
                true,
                false,
                with_alpha_helper(accent, a1),
                HAlign::Center,
            );
            d2d.fill_circle(cr.right - 22.0, cr.top + 30.0, 3.5 + 1.0 * hw, with_alpha_helper(accent, (0.65 + 0.35 * hw) * a1));

            d2d.draw_text_fitted(
                title,
                RectF::new(cr.left + 16.0, cr.top + if compact_v { 48.0 } else { 58.0 }, cr.right - 14.0, cr.top + if compact_v { 74.0 } else { 86.0 }),
                13.0,
                18.5,
                true,
                rgba(250, 250, 253, a1),
                HAlign::Left,
            );
            d2d.draw_text_fitted(
                desc,
                RectF::new(cr.left + 16.0, cr.top + if compact_v { 74.0 } else { 86.0 }, cr.right - 14.0, cr.bottom - 34.0),
                10.5,
                12.5,
                false,
                rgba(156, 160, 174, 0.90 * a1),
                HAlign::Left,
            );
            let link_lbl = if is_en { "Import via link  →" } else { "Импорт по ссылке  →" };
            d2d.draw_text_sized(
                link_lbl,
                RectF::new(cr.left + 16.0, cr.bottom - 32.0, cr.right - 14.0, cr.bottom - 12.0),
                11.5,
                true,
                false,
                mul_alpha(lerp_color(rgb(132, 136, 150), accent, 0.35 + 0.65 * hw), a1),
                HAlign::Left,
            );

            if ob.open && ob.step == 1 {
                hit_zones.push((hit_id, base_r, HitAction::OnboardingImport(plat)));
            }
        }

        // Row 2: 2 Wide Bento Cards
        let r2_top = y_top + r1_top_off + r1_h + r2_gap + stagger_r2;
        let g2 = 14.0;
        let w2 = (grid_w - g2) * 0.5;

        let folder_desc = if tracks_len == 0 {
            if is_en {
                "Choose a folder with MP3 / FLAC / WAV".to_string()
            } else {
                "Выбрать папку с MP3 / FLAC / WAV".to_string()
            }
        } else if is_en {
            if tracks_len == 1 {
                "1 track connected  ·  Change folder".to_string()
            } else {
                format!("{} tracks connected  ·  Change folder", tracks_len)
            }
        } else {
            format!("{} трек. уже в базе  ·  Сменить папку", tracks_len)
        };

        let wide = [
            (
                9513u64,
                [94.0f32, 184.0, 255.0],
                "WEB",
                if is_en { "Search Online" } else { "Найти в интернете" },
                if is_en {
                    "SoundCloud · YouTube · MP3 · LRC Lyrics".to_string()
                } else {
                    "SoundCloud · YouTube · MP3 · Титры".to_string()
                },
                HitAction::OnboardingOnlineSearch,
            ),
            (
                9514u64,
                [235.0, 236.0, 244.0],
                "DIR",
                if is_en { "Folder on PC" } else { "Папка на диске" },
                folder_desc,
                HitAction::OnboardingPickFolder,
            ),
        ];

        for (wi, (hit_id, acc_rgb, code, title, desc, action)) in wide.into_iter().enumerate() {
            let x = grid_l + wi as f32 * (w2 + g2);
            let base_r = RectF::new(x, r2_top, x + w2, r2_top + r2_h);
            let hovered = base_r.contains(mx, my);
            if ob.open && ob.step == 1 && hovered {
                ob.target_ambient_rgb = acc_rgb;
            }
            let hw = hover_weight_slots(hover_slots, last_dt, hit_id, hovered);
            let lift = -2.5 * hw;
            let wr = RectF::new(base_r.left, base_r.top + lift, base_r.right, base_r.bottom + lift);
            let accent = rgb(acc_rgb[0] as u8, acc_rgb[1] as u8, acc_rgb[2] as u8);

            let bg = lerp_color(rgb(16, 17, 22), rgb(22, 24, 31), hw);
            let brd = lerp_color(rgba(255, 255, 255, 0.09), with_alpha_helper(accent, 0.65), hw);
            d2d.fill_round_rect(wr, 16.0, with_alpha_helper(bg, a1));

            d2d.push_clip(wr);
            d2d.fill_radial_glow(
                wr.left + 48.0,
                wr.top + r2_h * 0.5,
                w2 * 0.65,
                r2_h * 1.1,
                with_alpha_helper(accent, (0.04 + 0.11 * hw) * a1),
            );
            d2d.pop_clip();
            d2d.draw_round_rect(wr, 16.0, mul_alpha(brd, a1), 1.0);

            let badge = RectF::new(wr.left + 20.0, wr.top + 25.0, wr.left + 68.0, wr.top + 67.0);
            d2d.fill_round_rect(badge, 10.0, with_alpha_helper(accent, (0.12 + 0.09 * hw) * a1));
            d2d.draw_round_rect(badge, 10.0, with_alpha_helper(accent, (0.28 + 0.28 * hw) * a1), 1.0);
            d2d.draw_text_sized(code, badge, 11.5, true, false, with_alpha_helper(accent, a1), HAlign::Center);

            d2d.draw_text_sized(
                title,
                RectF::new(badge.right + 16.0, wr.top + 21.0, wr.right - 44.0, wr.top + 48.0),
                17.5,
                true,
                false,
                rgba(250, 250, 253, a1),
                HAlign::Left,
            );
            d2d.draw_text_sized(
                &desc,
                RectF::new(badge.right + 16.0, wr.top + 48.0, wr.right - 44.0, wr.bottom - 18.0),
                12.5,
                false,
                false,
                rgba(156, 160, 174, 0.90 * a1),
                HAlign::Left,
            );
            d2d.draw_text_sized(
                "→",
                RectF::new(wr.right - 42.0, wr.top, wr.right - 18.0, wr.bottom),
                18.0,
                true,
                false,
                with_alpha_helper(lerp_color(rgb(120, 124, 138), accent, hw), a1),
                HAlign::Center,
            );

            if ob.open && ob.step == 1 {
                hit_zones.push((hit_id, base_r, action));
            }
        }

        // Bottom Bar
        let foot_top = r2_top + r2_h + foot_gap;
        let back_r = RectF::new(grid_l, foot_top, grid_l + 116.0, foot_top + 42.0);
        let h_back = hover_weight_slots(hover_slots, last_dt, 9515, back_r.contains(mx, my));
        if h_back > 0.02 {
            d2d.fill_round_rect(back_r, 10.0, rgba(255, 255, 255, 0.06 * h_back * a1));
        }
        let back_col = lerp_color(rgba(152, 156, 168, 0.88), COLOR_TEXT, h_back);
        d2d.draw_text_sized(
            if is_en { "←  Back" } else { "←  Назад" },
            back_r,
            13.5,
            false,
            false,
            mul_alpha(back_col, a1),
            HAlign::Left,
        );

        let done_r = RectF::new(grid_r - 208.0, foot_top, grid_r, foot_top + 44.0);
        let h_done = hover_weight_slots(hover_slots, last_dt, 9516, done_r.contains(mx, my));
        if h_done > 0.03 {
            d2d.fill_radial_glow(
                (done_r.left + done_r.right) * 0.5,
                (done_r.top + done_r.bottom) * 0.5,
                140.0,
                48.0,
                rgba(255, 255, 255, 0.14 * h_done * a1),
            );
        }
        let done_lbl = if is_en { "Open Player  →" } else { "Открыть плеер  →" };
        d2d.draw_button_alpha(done_r, 22.0, h_done, ButtonStyle::Accent, done_lbl, FontKind::SemiBold, a1);

        if ob.open && ob.step == 1 {
            hit_zones.push((9515, back_r, HitAction::OnboardingBack));
            hit_zones.push((9516, done_r, HitAction::OnboardingFinish));
        }
    }

    d2d.pop_clip();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };

    #[test]
    fn render_onboarding_previews() {
        let out_dir = std::env::temp_dir().join("derzan-sound-previews");
        let _ = std::fs::create_dir_all(&out_dir);
        let w = 1064i32;
        let h = 661i32;

        let mut d2d = D2DContext::new().expect("d2d init");
        d2d.ensure_dc_target().expect("dc target");

        unsafe {
            let mem_dc = CreateCompatibleDC(ptr::null_mut());
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h;
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut std::ffi::c_void = ptr::null_mut();
            let hbmp = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
            let old = SelectObject(mem_dc, hbmp);

            let dc_handle = std::mem::transmute::<
                windows_sys::Win32::Graphics::Gdi::HDC,
                windows::Win32::Graphics::Gdi::HDC,
            >(mem_dc);
            d2d.bind_dc(dc_handle, w, h).expect("bind dc");

            let save_shot = |d2d: &D2DContext, ob: &mut OnboardingState, hover_slots: &mut Vec<HoverSlot>, mx: f32, my: f32, fname: &str| {
                let mut hits = Vec::new();
                d2d.begin_draw_transparent();
                paint_onboarding_inner(
                    d2d,
                    ob,
                    AppLanguage::Ru,
                    "DERZAN SOUND",
                    51,
                    hover_slots,
                    0.016,
                    &mut hits,
                    w as f32,
                    h as f32,
                    mx,
                    my,
                );
                let _ = d2d.target.as_ref().unwrap().EndDraw(None, None);
                let slice = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
                let mut rgba_buf = vec![0u8; slice.len()];
                for (dst, src) in rgba_buf.chunks_exact_mut(4).zip(slice.chunks_exact(4)) {
                    dst[0] = src[2];
                    dst[1] = src[1];
                    dst[2] = src[0];
                    dst[3] = 255;
                }
                let path = out_dir.join(fname);
                image::save_buffer(&path, &rgba_buf, w as u32, h as u32, image::ColorType::Rgba8).unwrap();
            };

            let mut ob = OnboardingState::new(false, AppLanguage::Ru);
            ob.open_anim = 1.0;
            ob.step = 0;
            ob.step_anim = 0.0;
            ob.clock = 1.4;
            let mut hs = Vec::new();
            save_shot(&d2d, &mut ob, &mut hs, -1.0, -1.0, "onboard_step1.png");

            ob.step = 1;
            ob.step_anim = 1.0;
            ob.ambient_rgb = [255.0, 108.0, 32.0];
            // Simulate hover over SoundCloud card on Step 2
            for _ in 0..8 {
                ob.step_animations(0.016, false);
                let mut dummy_hits = Vec::new();
                d2d.begin_draw_transparent();
                paint_onboarding_inner(&d2d, &mut ob, AppLanguage::Ru, "DERZAN SOUND", 51, &mut hs, 0.05, &mut dummy_hits, w as f32, h as f32, 230.0, 290.0);
                let _ = d2d.target.as_ref().unwrap().EndDraw(None, None);
            }
            save_shot(&d2d, &mut ob, &mut hs, 230.0, 290.0, "onboard_step2.png");

            SelectObject(mem_dc, old);
            DeleteObject(hbmp);
            DeleteDC(mem_dc);
        }
    }
}
