use std::time::Instant;

use crate::audio::WAVEFORM_HZ;
use crate::d2d::{
    lerp_color, rgba, with_alpha_helper, ButtonStyle, D2DContext, FontKind, HAlign, RectF,
    COLOR_BORDER_LIGHT, COLOR_FAINT, COLOR_MUTED, COLOR_TEXT,
};
use crate::lyrics::{self, LyricLine, LyricsData};
use crate::metadata;
use crate::ui::{hover_weight_slots, HitAction, HoverSlot};

const LEFT_HEADER_W: f32 = 56.0;
const MIN_PX_PER_SEC: f32 = 14.0;
const MAX_PX_PER_SEC: f32 = 260.0;
const UNDO_LIMIT: usize = 30;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StudioEditMode {
    Single,
    Ripple,
    All,
}

#[derive(Clone)]
pub enum StudioDragKind {
    ScrubPlayhead,
    MoveBlock {
        idx: usize,
        start_mouse_x: f32,
        orig_lines: Vec<LyricLine>,
        moved: bool,
    },
    ResizeBlockEnd {
        idx: usize,
        start_mouse_x: f32,
        orig_lines: Vec<LyricLine>,
        moved: bool,
    },
    ScrollMinimap {
        grab_offset_x: f32,
    },
}

#[derive(Default, Clone)]
pub struct StudioLayout {
    pub timeline_r: RectF,
    pub ruler_r: RectF,
    pub sub_track_r: RectF,
    pub wave_track_r: RectF,
    pub minimap_r: RectF,
    pub minimap_thumb_r: RectF,
    pub block_rects: Vec<(usize, RectF)>,
    pub block_right_handles: Vec<(usize, RectF)>,
}

pub struct StudioState {
    pub active: bool,
    pub px_per_sec: f32,
    pub scroll_secs: f32,
    pub auto_follow: bool,
    pub snap_enabled: bool,
    pub loop_selected: bool,
    pub edit_mode: StudioEditMode,
    pub selected_idx: Option<usize>,
    pub snap_guide_secs: Option<f32>,
    pub drag: Option<StudioDragKind>,
    pub undo_stack: Vec<Vec<LyricLine>>,
    pub saved_flash: f32,
    pub last_block_click: Option<(usize, Instant)>,
    pub layout: StudioLayout,
}

impl StudioState {
    pub fn new() -> Self {
        Self {
            active: false,
            px_per_sec: 56.0,
            scroll_secs: 0.0,
            auto_follow: true,
            snap_enabled: true,
            loop_selected: false,
            edit_mode: StudioEditMode::Single,
            selected_idx: None,
            snap_guide_secs: None,
            drag: None,
            undo_stack: Vec::new(),
            saved_flash: 0.0,
            last_block_click: None,
            layout: StudioLayout::default(),
        }
    }

    pub fn reset_for_track(&mut self) {
        self.scroll_secs = 0.0;
        self.selected_idx = None;
        self.snap_guide_secs = None;
        self.drag = None;
        self.undo_stack.clear();
        self.saved_flash = 0.0;
        self.last_block_click = None;
        self.loop_selected = false;
        self.layout.block_rects.clear();
        self.layout.block_right_handles.clear();
    }

    #[inline]
    pub fn time_to_x(&self, t_secs: f32, track_left: f32) -> f32 {
        track_left + (t_secs - self.scroll_secs) * self.px_per_sec
    }

    #[inline]
    pub fn x_to_time(&self, x: f32, track_left: f32) -> f32 {
        self.scroll_secs + (x - track_left) / self.px_per_sec.max(1.0)
    }

    #[inline]
    pub fn visible_secs(&self) -> f32 {
        self.layout.ruler_r.width().max(120.0) / self.px_per_sec.max(1.0)
    }

    pub fn clamp_scroll(&mut self, dur_secs: f32) {
        let vis = self.visible_secs();
        let max_scroll = (dur_secs.max(1.0) - vis).max(0.0);
        self.scroll_secs = self.scroll_secs.clamp(0.0, max_scroll);
    }

    pub fn zoom_at(&mut self, factor: f32, anchor_x: f32, dur_secs: f32) {
        let left = self.layout.ruler_r.left;
        let anchor_x = anchor_x.clamp(left, self.layout.ruler_r.right.max(left + 1.0));
        let anchor_t = self.x_to_time(anchor_x, left).max(0.0);
        self.px_per_sec = (self.px_per_sec * factor).clamp(MIN_PX_PER_SEC, MAX_PX_PER_SEC);
        let new_scroll = anchor_t - (anchor_x - left) / self.px_per_sec;
        self.scroll_secs = new_scroll;
        self.clamp_scroll(dur_secs);
    }

    pub fn push_undo(&mut self, lines: &[LyricLine]) {
        if self.undo_stack.len() >= UNDO_LIMIT {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(lines.to_vec());
    }

    pub fn pop_undo(&mut self) -> Option<Vec<LyricLine>> {
        self.undo_stack.pop()
    }

    /// Примагничивает время начала блока к красной игле или к ближайшему подъёму вокала на волне (в пределах 8 px).
    pub fn find_snap_time(
        &self,
        raw_secs: f32,
        playhead_secs: f32,
        peaks: &[u8],
        dur_secs: f32,
    ) -> (f32, Option<f32>) {
        if !self.snap_enabled {
            return (raw_secs.clamp(0.0, dur_secs.max(1.0)), None);
        }
        let tol_secs = 8.0 / self.px_per_sec.max(1.0);
        let mut best_t = raw_secs;
        let mut best_dist = tol_secs;
        let mut snapped: Option<f32> = None;

        // 1. Магнит к красной игле
        let d_play = (raw_secs - playhead_secs).abs();
        if d_play <= best_dist {
            best_dist = d_play;
            best_t = playhead_secs;
            snapped = Some(playhead_secs);
        }

        // 2. Магнит к резкому началу вокального/битового пика на волне
        if peaks.len() >= 2 {
            let min_k = ((raw_secs - tol_secs).max(0.0) * WAVEFORM_HZ).floor() as usize;
            let max_k = (((raw_secs + tol_secs).max(0.0) * WAVEFORM_HZ).ceil() as usize)
                .min(peaks.len().saturating_sub(1));
            for k in min_k.max(1)..=max_k {
                if peaks[k] >= 42 && peaks[k] > peaks[k - 1].saturating_add(16) {
                    let pt = k as f32 / WAVEFORM_HZ;
                    let d = (raw_secs - pt).abs();
                    if d < best_dist {
                        best_dist = d;
                        best_t = pt;
                        snapped = Some(pt);
                    }
                }
            }
        }

        let max_d = dur_secs.max(1.0);
        (best_t.clamp(0.0, max_d), snapped.map(|t| t.clamp(0.0, max_d)))
    }
}

pub fn block_time_range(
    lines: &[LyricLine],
    idx: usize,
    dur_secs: f32,
    hold_secs: Option<f32>,
) -> Option<(f32, f32)> {
    let line = lines.get(idx)?;
    let start = line.time_secs.filter(|t| t.is_finite())?;
    let next_start = lines
        .iter()
        .enumerate()
        .filter(|&(k, _)| k != idx)
        .filter_map(|(_, l)| l.time_secs.filter(|t| t.is_finite() && *t > start + 0.05))
        .min_by(f32::total_cmp);
    let hard_limit = next_start.unwrap_or_else(|| dur_secs.max(start + 1.2));
    let default_end = next_start.unwrap_or_else(|| (start + 3.4).min(hard_limit));
    let end = if let Some(e) = line.end_secs.filter(|v| v.is_finite()) {
        e.min(hard_limit).max(start + 0.25)
    } else if let Some(h) = hold_secs.filter(|v| v.is_finite()) {
        (start + h).min(hard_limit).max(start + 0.25)
    } else {
        default_end
    };
    Some((start, end.max(start + 0.25)))
}

fn format_ruler_time(secs: f32, is_en: bool) -> String {
    let tenths = (secs.max(0.0) * 10.0).round() as u32;
    let whole = tenths / 10;
    let frac = tenths % 10;
    let m = whole / 60;
    let s = whole % 60;
    if frac != 0 {
        if m == 0 {
            if is_en {
                format!("{s}.{frac}s")
            } else {
                format!("{s}.{frac}с")
            }
        } else {
            format!("{m}:{s:02}.{frac}")
        }
    } else {
        format!("{m}:{s:02}")
    }
}

pub struct StudioRenderParams<'a> {
    pub lbox: RectF,
    pub mx: f32,
    pub my: f32,
    pub lyr_alpha: f32,
    pub studio_mode_anim: f32,
    pub studio_mode_alpha: f32,
    pub last_dt: f32,
    pub is_en: bool,
    pub playing: bool,
    pub pos_secs: f32,
    pub dur_secs: f32,
    pub cover_edge_rgb: [u8; 3],
    pub lyrics_data: Option<&'a LyricsData>,
    pub active_lyric_idx: Option<usize>,
    pub editing_lyric_idx: Option<usize>,
    pub editing_lyric_buf: &'a str,
    pub sync_busy: bool,
    pub sync_status: &'a str,
    pub wf_peaks: &'a [u8],
    pub wf_finished: bool,
}

pub fn paint_studio(
    d2d: &D2DContext,
    studio: &mut StudioState,
    hover_slots: &mut Vec<HoverSlot>,
    hit_zones: &mut Vec<(u64, RectF, HitAction)>,
    p: &StudioRenderParams<'_>,
) {
    let lbox = p.lbox;
    let a = p.lyr_alpha * p.studio_mode_alpha;
    let dur = p.dur_secs.max(1.0);
    studio.layout.block_rects.clear();
    studio.layout.block_right_handles.clear();
    studio.layout.timeline_r = RectF::new(0.0, 0.0, 0.0, 0.0);
    studio.layout.ruler_r = RectF::new(0.0, 0.0, 0.0, 0.0);
    studio.layout.sub_track_r = RectF::new(0.0, 0.0, 0.0, 0.0);
    studio.layout.wave_track_r = RectF::new(0.0, 0.0, 0.0, 0.0);
    studio.layout.minimap_r = RectF::new(0.0, 0.0, 0.0, 0.0);
    studio.layout.minimap_thumb_r = RectF::new(0.0, 0.0, 0.0, 0.0);

    // 1. ВЕРХНЯЯ ПАНЕЛЬ СТУДИИ (34 px)
    let top_bar = RectF::new(lbox.left + 8.0, lbox.top + 4.0, lbox.right - 8.0, lbox.top + 36.0);
    let sw_end = crate::ui::paint_lyrics_mode_switch_raw(
        d2d,
        hover_slots,
        hit_zones,
        p.last_dt,
        p.studio_mode_anim,
        top_bar.left,
        top_bar.top + 2.0,
        top_bar.bottom - 2.0,
        150.0,
        p.mx,
        p.my,
        p.lyr_alpha,
    );

    let mut x = sw_end + 8.0;
    let b_play = RectF::new(x, top_bar.top + 2.0, x + 36.0, top_bar.bottom - 2.0);
    let h_play = hover_weight_slots(hover_slots, p.last_dt, 9003, b_play.contains(p.mx, p.my));
    d2d.draw_button_alpha(
        b_play,
        8.0,
        h_play,
        if p.playing { ButtonStyle::Accent } else { ButtonStyle::SoftActive },
        if p.playing { "⏸" } else { "▶" },
        FontKind::Badge,
        a,
    );
    hit_zones.push((9003, b_play, HitAction::PlayPause));
    x = b_play.right + 6.0;

    let is_en = p.is_en;
    let tight_bar = top_bar.width() < 690.0;
    let w_loop = if tight_bar { 64.0 } else { 76.0 };
    let w_follow = if tight_bar { 72.0 } else { 86.0 };
    let w_snap = if tight_bar { 60.0 } else { 76.0 };
    let b_loop = RectF::new(x, top_bar.top + 2.0, x + w_loop, top_bar.bottom - 2.0);
    let h_loop = hover_weight_slots(hover_slots, p.last_dt, 9004, b_loop.contains(p.mx, p.my));
    d2d.draw_button_alpha(
        b_loop,
        8.0,
        h_loop,
        if studio.loop_selected { ButtonStyle::Accent } else { ButtonStyle::Default },
        if is_en { "⟲ Loop" } else { "⟲ Повтор" },
        FontKind::Badge,
        a,
    );
    hit_zones.push((9004, b_loop, HitAction::StudioToggleLoop));
    x = b_loop.right + 5.0;

    let b_follow = RectF::new(x, top_bar.top + 2.0, x + w_follow, top_bar.bottom - 2.0);
    let h_follow = hover_weight_slots(hover_slots, p.last_dt, 9005, b_follow.contains(p.mx, p.my));
    d2d.draw_button_alpha(
        b_follow,
        8.0,
        h_follow,
        if studio.auto_follow { ButtonStyle::SoftActive } else { ButtonStyle::Default },
        if is_en { "Auto-follow" } else { "Авто-след" },
        FontKind::Badge,
        a,
    );
    hit_zones.push((9005, b_follow, HitAction::StudioToggleAutoFollow));
    x = b_follow.right + 5.0;

    let b_snap = RectF::new(x, top_bar.top + 2.0, x + w_snap, top_bar.bottom - 2.0);
    let h_snap = hover_weight_slots(hover_slots, p.last_dt, 9006, b_snap.contains(p.mx, p.my));
    d2d.draw_button_alpha(
        b_snap,
        8.0,
        h_snap,
        if studio.snap_enabled { ButtonStyle::SoftActive } else { ButtonStyle::Default },
        if is_en { "Snap" } else { "Магнит" },
        FontKind::Badge,
        a,
    );
    hit_zones.push((9006, b_snap, HitAction::StudioToggleSnap));

    // Справа в тулбаре: Масштаб (+ / −), + Строка тут, Отменить (Ctrl+Z)
    let b_zplus = RectF::new(top_bar.right - 28.0, top_bar.top + 2.0, top_bar.right, top_bar.bottom - 2.0);
    let zoom_pct_r = RectF::new(b_zplus.left - 44.0, top_bar.top + 2.0, b_zplus.left - 2.0, top_bar.bottom - 2.0);
    let b_zminus = RectF::new(zoom_pct_r.left - 28.0, top_bar.top + 2.0, zoom_pct_r.left - 2.0, top_bar.bottom - 2.0);
    let hz_p = hover_weight_slots(hover_slots, p.last_dt, 9007, b_zplus.contains(p.mx, p.my));
    let hz_m = hover_weight_slots(hover_slots, p.last_dt, 9008, b_zminus.contains(p.mx, p.my));
    d2d.draw_button_alpha(b_zplus, 7.0, hz_p, ButtonStyle::Default, "+", FontKind::Badge, a);
    d2d.draw_button_alpha(b_zminus, 7.0, hz_m, ButtonStyle::Default, "−", FontKind::Badge, a);
    let zoom_pct = ((studio.px_per_sec / 56.0) * 100.0).round() as i32;
    d2d.draw_text(
        &format!("{zoom_pct}%"),
        zoom_pct_r,
        FontKind::Mono,
        with_alpha_helper(COLOR_MUTED, a),
        HAlign::Center,
    );
    hit_zones.push((9007, b_zplus, HitAction::StudioZoom(1.3)));
    hit_zones.push((9008, b_zminus, HitAction::StudioZoom(1.0 / 1.3)));

    let add_w = if tight_bar { 82.0 } else { 94.0 };
    let b_add = RectF::new(b_zminus.left - add_w - 6.0, top_bar.top + 2.0, b_zminus.left - 6.0, top_bar.bottom - 2.0);
    if b_add.left > b_snap.right + 4.0 {
        let h_add = hover_weight_slots(hover_slots, p.last_dt, 9009, b_add.contains(p.mx, p.my));
        d2d.draw_button_alpha(b_add, 8.0, h_add, ButtonStyle::SoftActive, if is_en { "+ Line here" } else { "+ Строка тут" }, FontKind::Badge, a);
        hit_zones.push((9009, b_add, HitAction::StudioAddLineAtPlayhead));
    }

    if b_add.left - b_snap.right >= 66.0 {
        let b_undo = RectF::new(b_add.left - 64.0, top_bar.top + 2.0, b_add.left - 6.0, top_bar.bottom - 2.0);
        let h_undo = hover_weight_slots(hover_slots, p.last_dt, 9010, b_undo.contains(p.mx, p.my));
        let undo_lbl = if studio.undo_stack.is_empty() {
            "↶".to_string()
        } else {
            format!("↶ {}", studio.undo_stack.len())
        };
        d2d.draw_button_alpha(
            b_undo,
            8.0,
            h_undo,
            if studio.undo_stack.is_empty() { ButtonStyle::Default } else { ButtonStyle::SoftActive },
            &undo_lbl,
            FontKind::Badge,
            a,
        );
        hit_zones.push((9010, b_undo, HitAction::StudioUndo));
    }

    // 2. МОНИТОР ПРЕДПРОСМОТРА (Monitor ~118 px + нижняя полоска действий 32 px)
    let mon_r = RectF::new(lbox.left + 8.0, top_bar.bottom + 8.0, lbox.right - 8.0, top_bar.bottom + 146.0);
    let stage_r = RectF::new(mon_r.left, mon_r.top, mon_r.right, mon_r.bottom - 34.0);
    let act_r = RectF::new(mon_r.left, stage_r.bottom + 2.0, mon_r.right, mon_r.bottom);

    let [er, eg, eb] = p.cover_edge_rgb;
    d2d.draw_card_solid(
        mon_r,
        14.0,
        rgba(14, 14, 18, 0.96 * a),
        rgba(255, 255, 255, 0.14 * a),
        rgba(er, eg, eb, 0.16 * a),
    );
    d2d.fill_round_grad(
        RectF::new(stage_r.left + 1.0, stage_r.top + 1.0, stage_r.right - 1.0, stage_r.bottom),
        13.0,
        rgba(er, eg, eb, 0.18 * a),
        rgba(10, 10, 14, 0.92 * a),
    );

    // Статус слева вверху, таймкод справа вверху
    let tl_badge = RectF::new(stage_r.left + 14.0, stage_r.top + 8.0, stage_r.left + 280.0, stage_r.top + 26.0);
    if studio.saved_flash > 0.01 {
        let fa = (studio.saved_flash.min(1.0)) * a;
        d2d.draw_text(
            if is_en { "✓ Saved on PC (.lrc)" } else { "✓ Сохранено на ПК (.lrc)" },
            tl_badge,
            FontKind::Small,
            rgba(155, 238, 182, fa),
            HAlign::Left,
        );
    } else if p.sync_busy || !p.sync_status.is_empty() {
        d2d.draw_text(
            p.sync_status,
            tl_badge,
            FontKind::Small,
            with_alpha_helper(COLOR_MUTED, a),
            HAlign::Left,
        );
    }

    let time_str = format!(
        "{} / {}",
        lyrics::format_lrc_timestamp(p.pos_secs).trim_matches(|c| c == '[' || c == ']'),
        metadata::format_time(dur)
    );
    d2d.draw_text(
        &time_str,
        RectF::new(stage_r.right - 170.0, stage_r.top + 8.0, stage_r.right - 14.0, stage_r.top + 26.0),
        FontKind::Mono,
        rgba(235, 235, 242, 0.90 * a),
        HAlign::Right,
    );

    // Крупный текст титра на красной игле (единый active_idx для монитора, волны и блоков)
    let active_idx = p.lyrics_data.and_then(|ld| {
        if ld.synced {
            lyrics::find_active_line(ld, p.pos_secs, dur)
        } else {
            p.active_lyric_idx
        }
    });
    let (cur_text, next_text) = if let Some(ld) = p.lyrics_data {
        let cur = active_idx
            .and_then(|i| ld.lines.get(i))
            .map(|l| l.text.as_str())
            .unwrap_or("");
        let nxt = active_idx
            .and_then(|i| ld.lines.get(i + 1))
            .map(|l| l.text.as_str())
            .unwrap_or("");
        (cur, nxt)
    } else {
        ("", "")
    };

    if cur_text.is_empty() {
        d2d.draw_text(
            if is_en { "No lyric line at playhead" } else { "На красной полосе пока нет строки титров" },
            RectF::new(stage_r.left + 20.0, stage_r.top + 28.0, stage_r.right - 20.0, stage_r.bottom - 10.0),
            FontKind::Regular,
            with_alpha_helper(COLOR_FAINT, a),
            HAlign::Center,
        );
    } else {
        d2d.draw_text_fitted(
            cur_text,
            RectF::new(stage_r.left + 22.0, stage_r.top + 26.0, stage_r.right - 22.0, stage_r.top + 68.0),
            13.0,
            21.0,
            true,
            rgba(255, 255, 255, a),
            HAlign::Center,
        );
        if !next_text.is_empty() {
            d2d.draw_text(
                next_text,
                RectF::new(stage_r.left + 32.0, stage_r.top + 70.0, stage_r.right - 32.0, stage_r.bottom - 4.0),
                FontKind::Small,
                rgba(190, 190, 205, 0.56 * a),
                HAlign::Center,
            );
        }
    }

    // Нижняя полоска монитора: редактирование строки ИЛИ режим перетаскивания + быстрые кнопки
    d2d.draw_line(
        (act_r.left + 10.0, act_r.top),
        (act_r.right - 10.0, act_r.top),
        rgba(255, 255, 255, 0.08 * a),
        1.0,
    );

    if p.editing_lyric_idx.is_some() {
        let b_cancel = RectF::new(act_r.right - 40.0, act_r.top + 4.0, act_r.right - 10.0, act_r.bottom - 4.0);
        let b_save = RectF::new(b_cancel.left - 36.0, act_r.top + 4.0, b_cancel.left - 6.0, act_r.bottom - 4.0);
        let inp_r = RectF::new(act_r.left + 10.0, act_r.top + 4.0, b_save.left - 8.0, act_r.bottom - 4.0);
        d2d.fill_round_rect(inp_r, 7.0, rgba(10, 10, 14, 0.94 * a));
        d2d.draw_round_rect(inp_r, 7.0, rgba(255, 255, 255, 0.30 * a), 1.0);
        let disp = if p.editing_lyric_buf.is_empty() {
            if is_en { "Enter lyric line…|".to_string() } else { "Введите текст строки…|".to_string() }
        } else {
            format!("{}|", p.editing_lyric_buf)
        };
        d2d.draw_text(
            &disp,
            RectF::new(inp_r.left + 10.0, inp_r.top, inp_r.right - 8.0, inp_r.bottom),
            FontKind::SemiBold,
            if p.editing_lyric_buf.is_empty() {
                with_alpha_helper(COLOR_MUTED, a)
            } else {
                with_alpha_helper(COLOR_TEXT, a)
            },
            HAlign::Left,
        );
        let hs = hover_weight_slots(hover_slots, p.last_dt, 9020, b_save.contains(p.mx, p.my));
        let hc = hover_weight_slots(hover_slots, p.last_dt, 9021, b_cancel.contains(p.mx, p.my));
        d2d.draw_button_alpha(b_save, 6.0, hs, ButtonStyle::Accent, "✓", FontKind::Badge, a);
        d2d.draw_button_alpha(b_cancel, 6.0, hc, ButtonStyle::Default, "✕", FontKind::Badge, a);
        hit_zones.push((9020, b_save, HitAction::LyricsSaveEdit));
        hit_zones.push((9021, b_cancel, HitAction::LyricsCancelEdit));
    } else {
        // Слева: переключатель режима перетаскивания блоков
        let modes = if is_en {
            [
                (9025u64, StudioEditMode::Single, "1 line", 66.0f32),
                (9026u64, StudioEditMode::Ripple, "Ripple", 78.0f32),
                (9027u64, StudioEditMode::All, "All lines", 74.0f32),
            ]
        } else {
            [
                (9025u64, StudioEditMode::Single, "1 строка", 66.0f32),
                (9026u64, StudioEditMode::Ripple, "С хвостом", 78.0f32),
                (9027u64, StudioEditMode::All, "Все титры", 74.0f32),
            ]
        };
        let mut mx_cur = act_r.left + 10.0;
        for (id, mode, lbl, w) in modes {
            let r = RectF::new(mx_cur, act_r.top + 4.0, mx_cur + w, act_r.bottom - 4.0);
            let h = hover_weight_slots(hover_slots, p.last_dt, id, r.contains(p.mx, p.my));
            d2d.draw_button_alpha(
                r,
                6.0,
                h,
                if studio.edit_mode == mode { ButtonStyle::Accent } else { ButtonStyle::Default },
                lbl,
                FontKind::Badge,
                a,
            );
            hit_zones.push((id, r, HitAction::StudioSetEditMode(mode)));
            mx_cur += w + 5.0;
        }

        // Индивидуальное время исчезновения титров для этой песни
        let hold_val = p.lyrics_data.and_then(|ld| ld.hold_secs);
        let b_hm = RectF::new(mx_cur + 6.0, act_r.top + 4.0, mx_cur + 28.0, act_r.bottom - 4.0);
        let b_hl = RectF::new(b_hm.right + 3.0, act_r.top + 4.0, b_hm.right + 101.0, act_r.bottom - 4.0);
        let b_hp = RectF::new(b_hl.right + 3.0, act_r.top + 4.0, b_hl.right + 25.0, act_r.bottom - 4.0);
        let h_hm = hover_weight_slots(hover_slots, p.last_dt, 9028, b_hm.contains(p.mx, p.my));
        let h_hl = hover_weight_slots(hover_slots, p.last_dt, 9029, b_hl.contains(p.mx, p.my));
        let h_hp = hover_weight_slots(hover_slots, p.last_dt, 9035, b_hp.contains(p.mx, p.my));
        let hold_lbl = match hold_val {
            Some(v) => if is_en { format!("End: {:.1}s", v) } else { format!("Исчезн: {:.1}с", v) },
            None => if is_en { "End: Auto".to_string() } else { "Исчезн: Авто".to_string() },
        };
        d2d.draw_button_alpha(b_hm, 6.0, h_hm, ButtonStyle::Default, "−", FontKind::Badge, a);
        d2d.draw_button_alpha(
            b_hl,
            6.0,
            h_hl,
            if hold_val.is_some() { ButtonStyle::SoftActive } else { ButtonStyle::Default },
            &hold_lbl,
            FontKind::Badge,
            a,
        );
        d2d.draw_button_alpha(b_hp, 6.0, h_hp, ButtonStyle::Default, "+", FontKind::Badge, a);
        hit_zones.push((9028, b_hm, HitAction::StudioAdjustHold(-0.5)));
        hit_zones.push((9029, b_hl, HitAction::StudioResetHold));
        hit_zones.push((9035, b_hp, HitAction::StudioAdjustHold(0.5)));
        mx_cur = b_hp.right + 6.0;

        // Справа: действия над выбранным блоком
        let eff_sel = studio.selected_idx.or(active_idx);
        if let Some(sel) = eff_sel {
            let line_exists = p
                .lyrics_data
                .map(|ld| sel < ld.lines.len())
                .unwrap_or(false);
            if line_exists {
                let b_del = RectF::new(act_r.right - 34.0, act_r.top + 4.0, act_r.right - 10.0, act_r.bottom - 4.0);
                let b_snap_now = RectF::new(b_del.left - 74.0, act_r.top + 4.0, b_del.left - 5.0, act_r.bottom - 4.0);
                let b_p1 = RectF::new(b_snap_now.left - 48.0, act_r.top + 4.0, b_snap_now.left - 5.0, act_r.bottom - 4.0);
                let b_m1 = RectF::new(b_p1.left - 48.0, act_r.top + 4.0, b_p1.left - 4.0, act_r.bottom - 4.0);
                let b_ed = RectF::new(b_m1.left - 34.0, act_r.top + 4.0, b_m1.left - 5.0, act_r.bottom - 4.0);

                if b_ed.left > mx_cur + 6.0 {
                    let he = hover_weight_slots(hover_slots, p.last_dt, 9030, b_ed.contains(p.mx, p.my));
                    let hm1 = hover_weight_slots(hover_slots, p.last_dt, 9031, b_m1.contains(p.mx, p.my));
                    let hp1 = hover_weight_slots(hover_slots, p.last_dt, 9032, b_p1.contains(p.mx, p.my));
                    let hsn = hover_weight_slots(hover_slots, p.last_dt, 9033, b_snap_now.contains(p.mx, p.my));
                    let hdl = hover_weight_slots(hover_slots, p.last_dt, 9034, b_del.contains(p.mx, p.my));
                    d2d.draw_button_alpha(b_ed, 6.0, he, ButtonStyle::Default, "✎", FontKind::Badge, a);
                    d2d.draw_button_alpha(b_m1, 6.0, hm1, ButtonStyle::Default, if is_en { "-0.1s" } else { "-0.1с" }, FontKind::Badge, a);
                    d2d.draw_button_alpha(b_p1, 6.0, hp1, ButtonStyle::Default, if is_en { "+0.1s" } else { "+0.1с" }, FontKind::Badge, a);
                    d2d.draw_button_alpha(b_snap_now, 6.0, hsn, ButtonStyle::SoftActive, if is_en { "⤓ Needle" } else { "⤓ К игле" }, FontKind::Badge, a);
                    d2d.draw_button_alpha(b_del, 6.0, hdl, ButtonStyle::Default, "✕", FontKind::Badge, a);
                    hit_zones.push((9030, b_ed, HitAction::LyricsEditLine(sel)));
                    hit_zones.push((9031, b_m1, HitAction::StudioNudgeSelected(-0.1)));
                    hit_zones.push((9032, b_p1, HitAction::StudioNudgeSelected(0.1)));
                    hit_zones.push((9033, b_snap_now, HitAction::StudioSnapSelectedToPlayhead));
                    hit_zones.push((9034, b_del, HitAction::StudioDeleteSelected));
                }
            }
        }
    }

    // 3. ТАЙМЛАЙН (оставшаяся высота lbox)
    let tl_top = mon_r.bottom + 8.0;
    let hint_h = 20.0;
    let tl_bot = (lbox.bottom - hint_h - 4.0).max(tl_top + 80.0);
    let tl_r = RectF::new(lbox.left + 8.0, tl_top, lbox.right - 8.0, tl_bot);
    studio.layout.timeline_r = tl_r;

    d2d.draw_card_solid(
        tl_r,
        14.0,
        rgba(12, 12, 16, 0.97 * a),
        rgba(255, 255, 255, 0.12 * a),
        rgba(255, 255, 255, 0.05 * a),
    );

    let has_lines = p.lyrics_data.map(|ld| !ld.lines.is_empty()).unwrap_or(false);
    let is_synced = p.lyrics_data.map(|ld| ld.synced).unwrap_or(false);

    if !has_lines {
        let cy = (tl_r.top + tl_r.bottom) * 0.5;
        let cx = (tl_r.left + tl_r.right) * 0.5;
        d2d.draw_text(
            if is_en { "No lyric lines in this track yet" } else { "В этом треке пока нет строк титров" },
            RectF::new(tl_r.left + 20.0, cy - 34.0, tl_r.right - 20.0, cy - 8.0),
            FontKind::Regular,
            with_alpha_helper(COLOR_TEXT, a),
            HAlign::Center,
        );
        let b_auto = RectF::new(cx - 166.0, cy + 4.0, cx - 6.0, cy + 36.0);
        let b_add = RectF::new(cx + 6.0, cy + 4.0, cx + 166.0, cy + 36.0);
        let ha = hover_weight_slots(hover_slots, p.last_dt, 9040, b_auto.contains(p.mx, p.my));
        let had = hover_weight_slots(hover_slots, p.last_dt, 9041, b_add.contains(p.mx, p.my));
        let auto_lbl = if p.sync_busy {
            if is_en { "Detecting…" } else { "Распознаю…" }
        } else if is_en {
            "Auto-detect"
        } else {
            "Распознать (Авто)"
        };
        d2d.draw_button_alpha(
            b_auto,
            10.0,
            ha,
            ButtonStyle::Accent,
            auto_lbl,
            FontKind::Badge,
            a,
        );
        d2d.draw_button_alpha(b_add, 10.0, had, ButtonStyle::SoftActive, if is_en { "+ Line at needle" } else { "+ Строка на игле" }, FontKind::Badge, a);
        hit_zones.push((9040, b_auto, HitAction::LyricsAutoSync));
        hit_zones.push((9041, b_add, HitAction::StudioAddLineAtPlayhead));
        return;
    }

    if !is_synced {
        let cy = (tl_r.top + tl_r.bottom) * 0.5;
        let cx = (tl_r.left + tl_r.right) * 0.5;
        d2d.draw_text(
            if is_en {
                "Lyrics have no timings — distribute on timeline or auto-sync"
            } else {
                "Текст есть, но без таймингов — можно разложить на дорожку или распознать автоматически"
            },
            RectF::new(tl_r.left + 20.0, cy - 36.0, tl_r.right - 20.0, cy - 8.0),
            FontKind::Regular,
            with_alpha_helper(COLOR_TEXT, a),
            HAlign::Center,
        );
        let b_dist = RectF::new(cx - 190.0, cy + 4.0, cx - 6.0, cy + 38.0);
        let b_auto = RectF::new(cx + 6.0, cy + 4.0, cx + 170.0, cy + 38.0);
        let hd = hover_weight_slots(hover_slots, p.last_dt, 9042, b_dist.contains(p.mx, p.my));
        let ha = hover_weight_slots(hover_slots, p.last_dt, 9043, b_auto.contains(p.mx, p.my));
        d2d.draw_button_alpha(b_dist, 10.0, hd, ButtonStyle::Accent, if is_en { "Distribute on timeline" } else { "Разложить на таймлайн" }, FontKind::Badge, a);
        let auto_lbl = if p.sync_busy {
            if is_en { "Syncing…" } else { "Синхр…" }
        } else if is_en {
            "Auto-sync"
        } else {
            "Авто-синхр"
        };
        d2d.draw_button_alpha(
            b_auto,
            10.0,
            ha,
            ButtonStyle::SoftActive,
            auto_lbl,
            FontKind::Badge,
            a,
        );
        hit_zones.push((9042, b_dist, HitAction::StudioDistributeUnsynced));
        hit_zones.push((9043, b_auto, HitAction::LyricsAutoSync));
        return;
    }

    let ld = p.lyrics_data.unwrap();
    let track_left = tl_r.left + LEFT_HEADER_W;
    let track_right = tl_r.right - 6.0;
    let ruler_r = RectF::new(track_left, tl_r.top + 4.0, track_right, tl_r.top + 28.0);
    let minimap_h = 14.0;
    let minimap_r = RectF::new(track_left, tl_r.bottom - minimap_h - 6.0, track_right, tl_r.bottom - 6.0);
    let lanes_top = ruler_r.bottom + 2.0;
    let lanes_bot = (minimap_r.top - 6.0).max(lanes_top + 40.0).min(minimap_r.top - 2.0);
    let sub_h = ((lanes_bot - lanes_top) * 0.42).clamp(24.0, 66.0).min((lanes_bot - lanes_top - 18.0).max(16.0));
    let sub_track_r = RectF::new(track_left, lanes_top, track_right, lanes_top + sub_h);
    let wave_track_r = RectF::new(track_left, sub_track_r.bottom + 4.0, track_right, lanes_bot);

    studio.layout.ruler_r = ruler_r;
    studio.layout.sub_track_r = sub_track_r;
    studio.layout.wave_track_r = wave_track_r;
    studio.layout.minimap_r = minimap_r;
    studio.clamp_scroll(dur);

    // Левая колонка названий дорожек
    let hdr_left = tl_r.left + 4.0;
    let hdr_right = track_left - 4.0;
    d2d.draw_text(
        if is_en { "Lyrics" } else { "Титры" },
        RectF::new(hdr_left, sub_track_r.top, hdr_right, sub_track_r.bottom),
        FontKind::Badge,
        with_alpha_helper(COLOR_MUTED, a),
        HAlign::Center,
    );
    d2d.draw_text(
        if is_en { "Audio" } else { "Звук" },
        RectF::new(hdr_left, wave_track_r.top, hdr_right, wave_track_r.bottom),
        FontKind::Badge,
        with_alpha_helper(COLOR_MUTED, a),
        HAlign::Center,
    );
    d2d.draw_line(
        (track_left - 1.0, ruler_r.top),
        (track_left - 1.0, wave_track_r.bottom),
        rgba(255, 255, 255, 0.08 * a),
        1.0,
    );

    // Фон дорожек
    d2d.fill_round_rect(sub_track_r, 8.0, rgba(18, 19, 25, 0.92 * a));
    d2d.fill_round_rect(wave_track_r, 8.0, rgba(16, 17, 22, 0.96 * a));

    let vis_start = studio.scroll_secs.max(0.0);
    let vis_end = (studio.scroll_secs + studio.visible_secs()).min(dur + 2.0);

    // Адаптивная линейка времени + вертикальная сетка
    d2d.push_clip(RectF::new(ruler_r.left, ruler_r.top, ruler_r.right, wave_track_r.bottom));
    let major_step = if studio.px_per_sec >= 150.0 {
        0.5
    } else if studio.px_per_sec >= 72.0 {
        1.0
    } else if studio.px_per_sec >= 38.0 {
        2.0
    } else if studio.px_per_sec >= 20.0 {
        5.0
    } else {
        10.0
    };
    let minor_div = if major_step >= 5.0 { 5 } else { 2 };
    let minor_step = major_step / minor_div as f32;
    let first_tick = ((vis_start / minor_step).floor() as i32).max(0);
    let last_tick = (vis_end / minor_step).ceil() as i32;

    for tick_i in first_tick..=last_tick {
        let t = tick_i as f32 * minor_step;
        let x = studio.time_to_x(t, track_left);
        let is_major = tick_i % minor_div == 0;
        if is_major {
            d2d.draw_line(
                (x, ruler_r.bottom - 9.0),
                (x, ruler_r.bottom),
                rgba(255, 255, 255, 0.42 * a),
                1.0,
            );
            d2d.draw_line(
                (x, sub_track_r.top),
                (x, wave_track_r.bottom),
                rgba(255, 255, 255, 0.045 * a),
                1.0,
            );
            let lbl = format_ruler_time(t, is_en);
            d2d.draw_text(
                &lbl,
                RectF::new(x + 4.0, ruler_r.top, x + 52.0, ruler_r.bottom - 4.0),
                FontKind::Small,
                rgba(195, 198, 212, 0.72 * a),
                HAlign::Left,
            );
        } else {
            d2d.draw_line(
                (x, ruler_r.bottom - 5.0),
                (x, ruler_r.bottom),
                rgba(255, 255, 255, 0.16 * a),
                1.0,
            );
        }
    }
    d2d.pop_clip();

    // ЗВУКОВАЯ ВОЛНА (зеркальные пики от середины)
    d2d.push_clip(wave_track_r);
    let wave_cy = (wave_track_r.top + wave_track_r.bottom) * 0.5;
    d2d.draw_line(
        (wave_track_r.left, wave_cy),
        (wave_track_r.right, wave_cy),
        rgba(255, 255, 255, 0.10 * a),
        1.0,
    );

    if p.wf_peaks.is_empty() {
        let msg = if p.wf_finished {
            if is_en { "Waveform unavailable for this file" } else { "Волна недоступна для этого файла" }
        } else if is_en {
            "Building waveform…"
        } else {
            "Строим звуковую волну…"
        };
        d2d.draw_text(
            msg,
            wave_track_r,
            FontKind::Small,
            with_alpha_helper(COLOR_FAINT, a),
            HAlign::Center,
        );
    } else {
        let max_half_h = (wave_track_r.height() * 0.44).max(8.0);
        let bar_step = 3.0f32;
        let bar_w = 2.0f32;
        let total_w = wave_track_r.width();
        let cols = (total_w / bar_step).floor() as usize;
        let active_range = active_idx
            .and_then(|ai| block_time_range(&ld.lines, ai, dur, ld.hold_secs));

        for c in 0..=cols {
            let bx = wave_track_r.left + c as f32 * bar_step;
            let t0 = studio.x_to_time(bx, track_left).max(0.0);
            let t1 = studio.x_to_time(bx + bar_step, track_left).max(t0 + 0.02);
            if t0 > dur + 0.5 {
                break;
            }
            let raw_k0 = (t0 * WAVEFORM_HZ).floor() as usize;
            if raw_k0 >= p.wf_peaks.len() {
                break;
            }
            let k0 = raw_k0;
            let k1 = ((t1 * WAVEFORM_HZ).ceil() as usize).min(p.wf_peaks.len().saturating_sub(1));
            let mut pk = 0u8;
            for k in k0..=k1.max(k0) {
                if p.wf_peaks[k] > pk {
                    pk = p.wf_peaks[k];
                }
            }
            let amp = (pk as f32 / 255.0).powf(0.9);
            let half = (amp * max_half_h).max(1.5);
            let in_active_sub = active_range
                .map(|(s, e)| t0 >= s && t0 <= e)
                .unwrap_or(false);
            let is_loud = amp > 0.42;
            let bar_col = if in_active_sub {
                lerp_color(rgba(er.max(95), eg.max(125), eb.max(165), 0.72 * a), rgba(255, 255, 255, 0.94 * a), amp * 0.5)
            } else if is_loud {
                lerp_color(rgba(165, 178, 205, 0.62 * a), rgba(242, 244, 252, 0.90 * a), (amp - 0.4) * 1.4)
            } else {
                rgba(130, 136, 152, (0.28 + amp * 0.48) * a)
            };
            d2d.fill_round_rect(
                RectF::new(bx, wave_cy - half, bx + bar_w, wave_cy + half),
                1.0,
                bar_col,
            );
        }
    }
    d2d.pop_clip();

    // ДОРОЖКА СУБТИТРОВ (блоки клипов)
    d2d.push_clip(sub_track_r);
    let left_cull_margin = (26.0 / studio.px_per_sec.max(1.0)).max(0.5);
    for (i, line) in ld.lines.iter().enumerate() {
        let Some((t_start, t_end)) = block_time_range(&ld.lines, i, dur, ld.hold_secs) else {
            continue;
        };
        if t_end < vis_start - left_cull_margin || t_start > vis_end + 0.5 {
            continue;
        }
        let x0 = studio.time_to_x(t_start, track_left);
        let raw_x1 = studio.time_to_x(t_end, track_left);
        let w = (raw_x1 - x0 - 2.0).max(24.0);
        let br = RectF::new(x0, sub_track_r.top + 5.0, x0 + w, sub_track_r.bottom - 5.0);
        if let Some(vis_br) = br.intersect(sub_track_r) {
            studio.layout.block_rects.push((i, vis_br));
            if br.width() >= 28.0 {
                let rh = RectF::new(br.right - 7.0, br.top, br.right, br.bottom);
                if let Some(vis_rh) = rh.intersect(sub_track_r) {
                    studio.layout.block_right_handles.push((i, vis_rh));
                }
            }
        }

        let is_sel = studio.selected_idx == Some(i);
        let is_cur = active_idx == Some(i);
        let hov = sub_track_r.contains(p.mx, p.my) && br.contains(p.mx, p.my);

        let (top_c, bot_c, border_c) = if is_sel {
            (
                rgba(er.max(66), eg.max(76), eb.max(98), 0.96 * a),
                rgba(38, 42, 56, 0.98 * a),
                rgba(255, 255, 255, 0.92 * a),
            )
        } else if is_cur {
            (
                rgba(52, 56, 70, 0.95 * a),
                rgba(30, 32, 42, 0.96 * a),
                rgba(255, 255, 255, 0.45 * a),
            )
        } else if hov {
            (
                rgba(40, 42, 52, 0.92 * a),
                rgba(26, 27, 34, 0.94 * a),
                with_alpha_helper(COLOR_BORDER_LIGHT, a),
            )
        } else {
            (
                rgba(30, 32, 40, 0.88 * a),
                rgba(21, 22, 28, 0.92 * a),
                rgba(255, 255, 255, 0.16 * a),
            )
        };

        d2d.draw_card(br, 7.0, top_c, bot_c, border_c, rgba(255, 255, 255, 0.08 * a));
        // Левый маркер старта блока ("хватай здесь и тащи к волне")
        d2d.fill_round_rect(
            RectF::new(br.left + 2.0, br.top + 4.0, br.left + 5.5, br.bottom - 4.0),
            1.8,
            if is_sel || is_cur {
                rgba(255, 255, 255, 0.95 * a)
            } else {
                rgba(195, 200, 220, 0.42 * a)
            },
        );
        // Правый маркер окончания ("тяни правый край, чтобы строка исчезла раньше/позже")
        if br.width() >= 28.0 && (is_sel || hov || line.end_secs.is_some()) {
            d2d.fill_round_rect(
                RectF::new(br.right - 5.0, br.top + 6.0, br.right - 2.0, br.bottom - 6.0),
                1.5,
                if line.end_secs.is_some() {
                    rgba(145, 225, 255, 0.92 * a)
                } else {
                    rgba(255, 255, 255, 0.55 * a)
                },
            );
        }

        let inner_l = br.left + 9.0;
        let inner_r = br.right - 6.0;
        if inner_r > inner_l + 12.0 {
            if br.width() >= 96.0 {
                let ts = if is_en { format!("{:.1}s", t_start) } else { format!("{:.1}с", t_start) };
                d2d.draw_text(
                    &ts,
                    RectF::new(inner_l, br.top + 2.0, inner_r, br.top + 16.0),
                    FontKind::Small,
                    rgba(205, 212, 232, 0.72 * a),
                    HAlign::Left,
                );
                d2d.draw_text(
                    &line.text,
                    RectF::new(inner_l, br.top + 15.0, inner_r, br.bottom - 2.0),
                    FontKind::Badge,
                    rgba(252, 252, 255, a),
                    HAlign::Left,
                );
            } else {
                d2d.draw_text(
                    &line.text,
                    RectF::new(inner_l, br.top + 2.0, inner_r, br.bottom - 2.0),
                    FontKind::Badge,
                    rgba(252, 252, 255, a),
                    HAlign::Left,
                );
            }
        }
    }
    d2d.pop_clip();

    // МАГНИТНАЯ ЛИНИЯ + КРАСНАЯ ИГЛА ВОСПРОИЗВЕДЕНИЯ (PLAYHEAD)
    let track_clip = RectF::new(track_left - 6.0, ruler_r.top, track_right + 6.0, wave_track_r.bottom);
    d2d.push_clip(track_clip);

    if let Some(snap_t) = studio.snap_guide_secs {
        let sx = studio.time_to_x(snap_t, track_left);
        if sx >= track_left && sx <= track_right {
            d2d.draw_line(
                (sx, ruler_r.top),
                (sx, wave_track_r.bottom),
                rgba(90, 205, 255, 0.85 * a),
                1.5,
            );
        }
    }

    let px = studio.time_to_x(p.pos_secs, track_left);
    if px >= track_left - 6.0 && px <= track_right + 6.0 {
        let needle_col = rgba(245, 76, 76, 0.96 * a);
        let head_pts = [
            (px - 6.0, ruler_r.top + 2.0),
            (px + 6.0, ruler_r.top + 2.0),
            (px + 6.0, ruler_r.top + 11.0),
            (px, ruler_r.bottom - 2.0),
            (px - 6.0, ruler_r.top + 11.0),
        ];
        d2d.draw_polygon_filled(&head_pts, needle_col);
        d2d.draw_line(
            (px, ruler_r.bottom - 2.0),
            (px, wave_track_r.bottom),
            needle_col,
            1.8,
        );
    }
    d2d.pop_clip();

    // МИНИКАРТА / ГОРИЗОНТАЛЬНЫЙ СКРОЛЛБАР
    d2d.fill_round_rect(minimap_r, 6.0, rgba(20, 21, 27, 0.92 * a));
    d2d.push_clip(minimap_r);
    let mw = minimap_r.width().max(1.0);
    for (i, _) in ld.lines.iter().enumerate() {
        if let Some((ts, te)) = block_time_range(&ld.lines, i, dur, ld.hold_secs) {
            let mx0 = minimap_r.left + (ts / dur).clamp(0.0, 1.0) * mw;
            let mx1 = (minimap_r.left + (te / dur).clamp(0.0, 1.0) * mw).max(mx0 + 2.0);
            d2d.fill_round_rect(
                RectF::new(mx0, minimap_r.top + 4.0, mx1, minimap_r.bottom - 4.0),
                1.5,
                if studio.selected_idx == Some(i) {
                    rgba(255, 255, 255, 0.85 * a)
                } else {
                    rgba(155, 165, 190, 0.35 * a)
                },
            );
        }
    }
    // Красная метка иглы на миникарте
    let m_px = minimap_r.left + (p.pos_secs / dur).clamp(0.0, 1.0) * mw;
    d2d.draw_line(
        (m_px, minimap_r.top + 1.0),
        (m_px, minimap_r.bottom - 1.0),
        rgba(245, 76, 76, 0.90 * a),
        1.5,
    );
    let vis_frac = (studio.visible_secs() / dur).clamp(0.04, 1.0);
    let thumb_w = (mw * vis_frac).clamp(26.0_f32.min(mw), mw);
    let max_scroll = (dur - studio.visible_secs()).max(0.0);
    let scroll_frac = if max_scroll > 0.001 {
        (studio.scroll_secs / max_scroll).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let thumb_x = minimap_r.left + scroll_frac * (mw - thumb_w);
    let thumb_r = RectF::new(thumb_x, minimap_r.top + 1.0, thumb_x + thumb_w, minimap_r.bottom - 1.0);
    studio.layout.minimap_thumb_r = thumb_r;
    d2d.draw_round_rect(thumb_r, 5.0, rgba(255, 255, 255, 0.65 * a), 1.2);
    d2d.pop_clip();

    // ПОДСКАЗКА ВНИЗУ (простыми словами)
    let hint_r = RectF::new(lbox.left + 8.0, tl_r.bottom + 3.0, lbox.right - 8.0, lbox.bottom);
    d2d.draw_text(
        if is_en {
            "Drag block = start  •  Right edge = end  •  Scroll = pan  •  Ctrl+Scroll = zoom  •  Double-click = edit text"
        } else {
            "Тяни блок = старт  •  Правый край блока = когда исчезнет  •  Колесо = прокрутка  •  Ctrl+Колесо = масштаб  •  Двойной клик = текст"
        },
        hint_r,
        FontKind::Small,
        with_alpha_helper(COLOR_FAINT, a),
        HAlign::Center,
    );
}
