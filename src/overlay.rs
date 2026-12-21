use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ClientMessageData, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _,
    EventMask, PropMode, CLIENT_MESSAGE_EVENT,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// Percentage-based sizing relative to the active monitor's usable workarea.
pub const WIDTH_FRACTION: f32 = 0.64;
pub const HEIGHT_FRACTION: f32 = 0.19;
pub const BOTTOM_MARGIN_FRACTION: f32 = 0.03;
pub const FONT_HEIGHT_FRACTION: f32 = 0.028;
pub const MAX_VISIBLE_LINES: usize = 3;
pub const TOP_FADE_ALPHA: f32 = 0.42;
const MAX_LAYOUT_CHARS: usize = 4000;

/// Compute smooth per-line opacity for a rolling 3-line subtitle stack.
/// `slot` is the line's visual index relative to the top visible slot (`0.0`).
/// Active bottom 2 lines stay at 1.0, the 3rd line up softens to `TOP_FADE_ALPHA`,
/// and lines scrolling out past `0.0` or entering at the bottom fade smoothly.
pub fn compute_line_alpha(slot: f32, visible_rows: f32) -> f32 {
    let third_presence = (visible_rows - 2.0).clamp(0.0, 1.0);
    let top_slot_alpha = 1.0 - (1.0 - TOP_FADE_ALPHA) * third_presence;
    if slot < 0.0 {
        top_slot_alpha * (1.0 + slot / 0.7).clamp(0.0, 1.0)
    } else if slot < 1.0 {
        let t = slot * slot * (3.0 - 2.0 * slot);
        top_slot_alpha + (1.0 - top_slot_alpha) * t
    } else if slot <= visible_rows - 1.0 {
        1.0
    } else {
        (visible_rows - slot).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OverlayGeometry {
    pub x: i32,
    pub y: i32,
    pub win_w: i32,
    pub win_h: i32,
    pub font_px: f32,
}

/// Compute bottom-centered overlay geometry and font height as percentages of the usable workarea.
pub fn compute_overlay_geometry(area: ScreenRect) -> OverlayGeometry {
    let w = area.w.max(1);
    let h = area.h.max(1);
    let win_w = (w as f32 * WIDTH_FRACTION).round().max(1.0) as i32;
    let win_h = (h as f32 * HEIGHT_FRACTION).round().max(1.0) as i32;
    let x = area.x + ((w - win_w) / 2).max(0);
    let bottom_margin = (h as f32 * BOTTOM_MARGIN_FRACTION).round() as i32;
    let y = (area.y + h - win_h - bottom_margin).max(area.y);
    let font_px = (h as f32 * FONT_HEIGHT_FRACTION).max(12.0);
    OverlayGeometry {
        x,
        y,
        win_w,
        win_h,
        font_px,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayMode {
    Hidden,
    Listening,
    Finalizing,
    Error,
}

#[derive(Debug, Clone)]
pub struct OverlayState {
    pub visible: bool,
    pub mode: OverlayMode,
    pub text: String,
    pub error: Option<String>,
    pub should_exit: bool,
}

impl Default for OverlayState {
    fn default() -> Self {
        Self {
            visible: false,
            mode: OverlayMode::Hidden,
            text: String::new(),
            error: None,
            should_exit: false,
        }
    }
}

#[derive(Clone)]
pub struct OverlayController {
    state: Arc<Mutex<OverlayState>>,
    ctx: Arc<Mutex<Option<egui::Context>>>,
    overlay_xid: Arc<AtomicU32>,
    shutdown_flag: Arc<AtomicBool>,
}

impl OverlayController {
    pub fn new(shutdown_flag: Arc<AtomicBool>) -> Self {
        Self {
            state: Arc::new(Mutex::new(OverlayState::default())),
            ctx: Arc::new(Mutex::new(None)),
            overlay_xid: Arc::new(AtomicU32::new(0)),
            shutdown_flag,
        }
    }

    pub fn overlay_xid(&self) -> Option<u32> {
        let id = self.overlay_xid.load(Ordering::Relaxed);
        if id == 0 {
            None
        } else {
            Some(id)
        }
    }

    pub fn show_listening(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.visible = true;
            st.mode = OverlayMode::Listening;
            st.text.clear();
            st.error = None;
        }
        self.repaint();
    }

    pub fn set_text(&self, text: String) {
        if let Ok(mut st) = self.state.lock() {
            st.text = text;
        }
        self.repaint();
    }

    pub fn set_finalizing(&self) {
        if let Ok(mut st) = self.state.lock() {
            if st.visible && st.mode == OverlayMode::Listening {
                st.mode = OverlayMode::Finalizing;
            }
        }
        self.repaint();
    }

    pub fn show_error(&self, msg: String) {
        if let Ok(mut st) = self.state.lock() {
            st.visible = true;
            st.mode = OverlayMode::Error;
            st.error = Some(msg);
        }
        self.repaint();
    }

    pub fn hide(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.visible = false;
            st.mode = OverlayMode::Hidden;
            st.text.clear();
            st.error = None;
        }
        self.repaint();
    }

    pub fn request_exit(&self) {
        if let Ok(mut st) = self.state.lock() {
            st.should_exit = true;
        }
        self.repaint();
    }

    fn repaint(&self) {
        if let Ok(guard) = self.ctx.lock() {
            if let Some(ctx) = guard.as_ref() {
                ctx.request_repaint();
            }
        }
    }
}

fn intern_atom(conn: &RustConnection, only_if_exists: bool, name: &[u8]) -> Option<u32> {
    let atom = conn.intern_atom(only_if_exists, name).ok()?.reply().ok()?.atom;
    if atom == 0 {
        None
    } else {
        Some(atom)
    }
}

/// Query the usable workarea (`_NET_WORKAREA` intersected with the active XRandR monitor).
pub fn query_work_area(conn: &RustConnection, screen_num: usize) -> Option<ScreenRect> {
    let screen = conn.setup().roots.get(screen_num)?;
    let root_rect = ScreenRect {
        x: 0,
        y: 0,
        w: screen.width_in_pixels as i32,
        h: screen.height_in_pixels as i32,
    };

    let mut work = root_rect;
    let desktop = intern_atom(conn, true, b"_NET_CURRENT_DESKTOP")
        .and_then(|atom| {
            conn.get_property(false, screen.root, atom, AtomEnum::CARDINAL, 0, 1)
                .ok()?
                .reply()
                .ok()
        })
        .and_then(|reply| reply.value32().and_then(|mut it| it.next()))
        .unwrap_or(0) as usize;

    if let Some(workarea_atom) = intern_atom(conn, true, b"_NET_WORKAREA") {
        if let Ok(cookie) =
            conn.get_property(false, screen.root, workarea_atom, AtomEnum::CARDINAL, 0, 64)
        {
            if let Ok(reply) = cookie.reply() {
                if let Some(iter) = reply.value32() {
                    let vals: Vec<u32> = iter.collect();
                    let base = if vals.len() >= desktop.saturating_mul(4).saturating_add(4) {
                        desktop * 4
                    } else {
                        0
                    };
                    if vals.len() >= base + 4 {
                        let wx = vals[base] as i32;
                        let wy = vals[base + 1] as i32;
                        let ww = vals[base + 2] as i32;
                        let wh = vals[base + 3] as i32;
                        if ww > 0 && wh > 0 {
                            work = ScreenRect {
                                x: wx,
                                y: wy,
                                w: ww,
                                h: wh,
                            };
                        }
                    }
                }
            }
        }
    }

    if let Ok(mon_cookie) = conn.randr_get_monitors(screen.root, true) {
        if let Ok(mon_reply) = mon_cookie.reply() {
            let monitors: Vec<_> = mon_reply
                .monitors
                .into_iter()
                .filter(|m| m.width > 0 && m.height > 0)
                .collect();
            if !monitors.is_empty() {
                let pointer = conn
                    .query_pointer(screen.root)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|p| (p.root_x as i32, p.root_y as i32));

                let chosen = pointer
                    .and_then(|(px, py)| {
                        monitors.iter().find(|m| {
                            let mx = m.x as i32;
                            let my = m.y as i32;
                            let mw = m.width as i32;
                            let mh = m.height as i32;
                            px >= mx && px < mx + mw && py >= my && py < my + mh
                        })
                    })
                    .or_else(|| monitors.iter().find(|m| m.primary))
                    .unwrap_or(&monitors[0]);

                let mon_rect = ScreenRect {
                    x: chosen.x as i32,
                    y: chosen.y as i32,
                    w: chosen.width as i32,
                    h: chosen.height as i32,
                };
                let ix0 = mon_rect.x.max(work.x);
                let iy0 = mon_rect.y.max(work.y);
                let ix1 = (mon_rect.x + mon_rect.w).min(work.x + work.w);
                let iy1 = (mon_rect.y + mon_rect.h).min(work.y + work.h);
                if ix1 > ix0 && iy1 > iy0 {
                    return Some(ScreenRect {
                        x: ix0,
                        y: iy0,
                        w: ix1 - ix0,
                        h: iy1 - iy0,
                    });
                }
                return Some(mon_rect);
            }
        }
    }

    Some(work)
}

/// Read `Xft.dpi` from the X11 root `RESOURCE_MANAGER` property so initial viewport sizing
/// matches Xwayland scaling before the first egui frame runs.
pub fn query_initial_scale(conn: &RustConnection, screen_num: usize) -> f32 {
    let Some(screen) = conn.setup().roots.get(screen_num) else {
        return 1.0;
    };
    let Ok(cookie) = conn.get_property(
        false,
        screen.root,
        AtomEnum::RESOURCE_MANAGER,
        AtomEnum::STRING,
        0,
        65536,
    ) else {
        return 1.0;
    };
    let Ok(reply) = cookie.reply() else {
        return 1.0;
    };
    let text = String::from_utf8_lossy(&reply.value);
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("Xft.dpi:") {
            if let Ok(dpi) = rest.trim().parse::<f32>() {
                if dpi.is_finite() && dpi > 0.0 {
                    return (dpi / 96.0).clamp(0.5, 4.0);
                }
            }
        }
    }
    1.0
}

pub fn configure_non_focusable_hints(conn: &RustConnection, screen_num: usize, xid: u32) {
    // 1. ICCCM WM_HINTS: InputHint (flag bit 0 = 1), input = False (0), 9-u32 layout.
    let wm_hints: [u32; 9] = [1, 0, 0, 0, 0, 0, 0, 0, 0];
    let _ = conn.change_property32(
        PropMode::REPLACE,
        xid,
        AtomEnum::WM_HINTS,
        AtomEnum::WM_HINTS,
        &wm_hints,
    );

    // 2. _NET_WM_WINDOW_TYPE: NOTIFICATION (fallback to UTILITY if missing).
    if let Some(net_wm_window_type) = intern_atom(conn, false, b"_NET_WM_WINDOW_TYPE") {
        let type_atom = intern_atom(conn, true, b"_NET_WM_WINDOW_TYPE_NOTIFICATION")
            .or_else(|| intern_atom(conn, false, b"_NET_WM_WINDOW_TYPE_UTILITY"));
        if let Some(atom) = type_atom {
            let _ = conn.change_property32(
                PropMode::REPLACE,
                xid,
                net_wm_window_type,
                AtomEnum::ATOM,
                &[atom],
            );
        }
    }

    // 3. _NET_WM_STATE: ABOVE, SKIP_TASKBAR, SKIP_PAGER (property + client message).
    if let Some(net_wm_state) = intern_atom(conn, false, b"_NET_WM_STATE") {
        let above = intern_atom(conn, false, b"_NET_WM_STATE_ABOVE");
        let skip_taskbar = intern_atom(conn, false, b"_NET_WM_STATE_SKIP_TASKBAR");
        let skip_pager = intern_atom(conn, false, b"_NET_WM_STATE_SKIP_PAGER");

        let atoms: Vec<u32> = [above, skip_taskbar, skip_pager]
            .into_iter()
            .flatten()
            .collect();
        if !atoms.is_empty() {
            let _ = conn.change_property32(
                PropMode::REPLACE,
                xid,
                net_wm_state,
                AtomEnum::ATOM,
                &atoms,
            );

            if let Some(screen) = conn.setup().roots.get(screen_num) {
                let mut pairs: Vec<(u32, u32)> = Vec::new();
                if let (Some(a), Some(b)) = (above, skip_taskbar) {
                    pairs.push((a, b));
                    if let Some(c) = skip_pager {
                        pairs.push((c, 0));
                    }
                } else {
                    for a in &atoms {
                        pairs.push((*a, 0));
                    }
                }
                for (a1, a2) in pairs {
                    let ev = ClientMessageEvent {
                        response_type: CLIENT_MESSAGE_EVENT,
                        format: 32,
                        sequence: 0,
                        window: xid,
                        type_: net_wm_state,
                        data: ClientMessageData::from([1u32, a1, a2, 1, 0]),
                    };
                    let _ = conn.send_event(
                        false,
                        screen.root,
                        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                        ev,
                    );
                }
            }
        }
    }

    let _ = conn.flush();
}

/// Position the overlay at bottom-center of the usable monitor workarea and return its target geometry.
pub fn position_window_bottom_center(
    conn: &RustConnection,
    screen_num: usize,
    xid: u32,
) -> Option<OverlayGeometry> {
    let area = query_work_area(conn, screen_num)?;
    let geom = compute_overlay_geometry(area);

    let actual_w = conn
        .get_geometry(xid)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|g| g.width as i32)
        .unwrap_or(geom.win_w);

    let target_x = area.x + ((area.w - actual_w) / 2).max(0);
    let target_y = geom.y;

    let _ = conn.configure_window(xid, &ConfigureWindowAux::new().x(target_x).y(target_y));
    let _ = conn.flush();
    Some(geom)
}

fn configure_multilingual_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut loaded_any = false;

    const PRIMARY_FONT: (&str, &str) = (
        "NotoSans-Regular",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    );
    if let Ok(bytes) = std::fs::read(PRIMARY_FONT.1) {
        fonts.font_data.insert(
            PRIMARY_FONT.0.to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, PRIMARY_FONT.0.to_owned());
        loaded_any = true;
    }

    const FALLBACK_FONTS: &[(&str, &str)] = &[
        (
            "NotoSansArabic-Regular",
            "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
        ),
        (
            "DroidSansFallbackFull",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ),
        (
            "NotoSansDevanagari-Regular",
            "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
        ),
        (
            "NotoSansHebrew-Regular",
            "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
        ),
        (
            "NotoSansThai-Regular",
            "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
        ),
        (
            "NotoSansBengali-Regular",
            "/usr/share/fonts/truetype/noto/NotoSansBengali-Regular.ttf",
        ),
        (
            "DejaVuSans",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        ),
    ];

    for (name, path) in FALLBACK_FONTS {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert((*name).to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push((*name).to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push((*name).to_owned());
            loaded_any = true;
        }
    }

    if loaded_any {
        ctx.set_fonts(fonts);
    }
}

pub fn run_overlay(
    controller: OverlayController,
    initially_visible: bool,
    dry_run_duration: Option<Duration>,
) -> anyhow::Result<()> {
    let (initial_geom, initial_scale) = if let Ok((conn, screen_num)) = x11rb::connect(None) {
        let area = query_work_area(&conn, screen_num).unwrap_or(ScreenRect {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        });
        let scale = query_initial_scale(&conn, screen_num);
        (compute_overlay_geometry(area), scale)
    } else {
        (
            compute_overlay_geometry(ScreenRect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            }),
            1.0,
        )
    };

    let viewport = egui::ViewportBuilder::default()
        .with_title("f10-dictation")
        .with_decorations(false)
        .with_transparent(true)
        .with_always_on_top()
        .with_resizable(true)
        .with_taskbar(false)
        .with_active(false)
        .with_mouse_passthrough(true)
        .with_inner_size([
            initial_geom.win_w as f32 / initial_scale,
            initial_geom.win_h as f32 / initial_scale,
        ])
        .with_visible(initially_visible);

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let start_time = Instant::now();
    let res = eframe::run_native(
        "f10-dictation",
        options,
        Box::new(move |cc| {
            if let Ok(mut guard) = controller.ctx.lock() {
                *guard = Some(cc.egui_ctx.clone());
            }
            configure_multilingual_fonts(&cc.egui_ctx);
            let x11_conn = x11rb::connect(None).ok();
            let mut xid_val = 0u32;
            if let Ok(wh) = cc.window_handle() {
                match wh.as_raw() {
                    RawWindowHandle::Xlib(h) => {
                        xid_val = h.window as u32;
                    }
                    RawWindowHandle::Xcb(h) => {
                        xid_val = h.window.get();
                    }
                    _ => {}
                }
            }
            let mut init_geom = initial_geom;
            if xid_val != 0 {
                controller.overlay_xid.store(xid_val, Ordering::Relaxed);
                if let Some((ref conn, screen_num)) = x11_conn {
                    configure_non_focusable_hints(conn, screen_num, xid_val);
                    if let Some(geom) = position_window_bottom_center(conn, screen_num, xid_val) {
                        init_geom = geom;
                    }
                }
            }
            Ok(Box::new(OverlayApp {
                controller,
                last_visible: initially_visible,
                reposition_attempts: if initially_visible { 10 } else { 0 },
                x11_conn,
                dry_run_duration,
                start_time,
                current_geom: init_geom,
                last_requested_logical_size: None,
                anim_initialized: false,
                anim_scroll_row: 0.0,
                anim_visible_rows: 1.0,
                anim_box_w: 0.0,
                last_frame_time: None,
            }))
        }),
    );

    res.map_err(|e| anyhow::anyhow!("overlay UI error: {e}"))
}

fn layout_subtitle_galley(
    ctx: &egui::Context,
    text: &str,
    max_text_w: f32,
    font_size: f32,
    text_color: egui::Color32,
) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(
        text.to_string(),
        egui::FontId::proportional(font_size),
        text_color,
        max_text_w,
    );
    job.halign = egui::Align::Center;
    if let Some(sec) = job.sections.first_mut() {
        sec.format.line_height = Some(font_size * 1.32);
    }
    ctx.fonts(|f| f.layout_job(job))
}

fn wrap_visual_lines(
    ctx: &egui::Context,
    text: &str,
    max_text_w: f32,
    font_size: f32,
    text_color: egui::Color32,
    render_start: usize,
) -> (usize, Vec<(usize, Arc<egui::Galley>)>) {
    let recent = crate::bidi_arabic::trim_to_recent_words(text, MAX_LAYOUT_CHARS);
    let shaped = crate::bidi_arabic::shape_arabic(recent);
    let wrapped = layout_subtitle_galley(ctx, shaped.as_ref(), max_text_w, font_size, text_color);

    let char_byte_offsets: Vec<usize> = shaped
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(shaped.len()))
        .collect();
    let total_chars = char_byte_offsets.len().saturating_sub(1);

    let mut row_ranges: Vec<(usize, usize)> = Vec::with_capacity(wrapped.rows.len());
    let mut char_cursor = 0usize;
    for row in &wrapped.rows {
        let start_char = char_cursor.min(total_chars);
        let end_char = (start_char + row.glyphs.len()).min(total_chars);
        row_ranges.push((char_byte_offsets[start_char], char_byte_offsets[end_char]));
        char_cursor = end_char + usize::from(row.ends_with_newline);
    }

    let total_rows = row_ranges.len().max(1);
    let bidi = unicode_bidi::BidiInfo::new(shaped.as_ref(), None);
    let has_rtl = bidi.has_rtl();
    let start = render_start.min(row_ranges.len());

    let mut rendered_lines = Vec::with_capacity(row_ranges.len().saturating_sub(start));
    for (i, (s, e)) in row_ranges.iter().enumerate().skip(start) {
        let reordered;
        let line_str = if has_rtl {
            reordered = crate::bidi_arabic::reorder_visual_line(&bidi, *s, *e);
            reordered.trim()
        } else {
            shaped[*s..*e].trim()
        };
        let galley = layout_subtitle_galley(ctx, line_str, f32::INFINITY, font_size, text_color);
        rendered_lines.push((i, galley));
    }

    (total_rows, rendered_lines)
}

struct OverlayApp {
    controller: OverlayController,
    last_visible: bool,
    reposition_attempts: u8,
    x11_conn: Option<(RustConnection, usize)>,
    dry_run_duration: Option<Duration>,
    start_time: Instant,
    current_geom: OverlayGeometry,
    last_requested_logical_size: Option<egui::Vec2>,
    anim_initialized: bool,
    anim_scroll_row: f32,
    anim_visible_rows: f32,
    anim_box_w: f32,
    last_frame_time: Option<Instant>,
}

impl eframe::App for OverlayApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 0.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.controller.shutdown_flag.load(Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        if let Some(dur) = self.dry_run_duration {
            if self.start_time.elapsed() >= dur {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        let st = match self.controller.state.lock() {
            Ok(g) => g.clone(),
            Err(_) => return,
        };

        if st.should_exit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        if st.visible != self.last_visible {
            self.last_visible = st.visible;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(st.visible));
            if st.visible {
                self.reposition_attempts = 10;
            } else {
                self.reposition_attempts = 0;
                self.anim_initialized = false;
                self.anim_scroll_row = 0.0;
                self.anim_visible_rows = 1.0;
                self.anim_box_w = 0.0;
                self.last_frame_time = None;
            }
        }

        if st.visible && self.reposition_attempts > 0 {
            self.reposition_attempts -= 1;
            if let Some(xid) = self.controller.overlay_xid() {
                if let Some((ref conn, screen_num)) = self.x11_conn {
                    configure_non_focusable_hints(conn, screen_num, xid);
                    if let Some(geom) = position_window_bottom_center(conn, screen_num, xid) {
                        self.current_geom = geom;
                    }
                    if let Ok(cookie) = conn.get_geometry(xid) {
                        if let Ok(actual) = cookie.reply() {
                            if (actual.width as i32 - self.current_geom.win_w).abs() > 4
                                || (actual.height as i32 - self.current_geom.win_h).abs() > 4
                            {
                                let ppp = ctx.pixels_per_point().max(0.5);
                                let target_logical = egui::vec2(
                                    self.current_geom.win_w as f32 / ppp,
                                    self.current_geom.win_h as f32 / ppp,
                                );
                                let changed = self.last_requested_logical_size.map_or(true, |prev| {
                                    (prev.x - target_logical.x).abs() > 1.0
                                        || (prev.y - target_logical.y).abs() > 1.0
                                });
                                if changed {
                                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                                        target_logical,
                                    ));
                                    self.last_requested_logical_size = Some(target_logical);
                                }
                            }
                        }
                    }
                }
            }
            if self.reposition_attempts > 0 {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }

        if !st.visible {
            return;
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                let ppp = ctx.pixels_per_point().max(0.5);
                let font_size = (self.current_geom.font_px / ppp).max(12.0);
                let line_step = font_size * 1.32;
                let pad_x = font_size * 0.75;
                let pad_y = font_size * 0.48;
                let outer_margin_x = font_size * 0.35;
                let outer_margin_y = font_size * 0.20;
                let corner_radius = (font_size * 0.28).round().clamp(4.0, 24.0) as u8;

                let avail = ui.available_rect_before_wrap();
                let max_text_w =
                    (avail.width() - 2.0 * (pad_x + outer_margin_x)).max(font_size * 4.0);
                let max_fit_rows = (((avail.height() - 2.0 * (pad_y + outer_margin_y)) / line_step)
                    .floor() as usize)
                    .clamp(1, MAX_VISIBLE_LINES);

                let (display_text, text_color) = if let Some(err) = &st.error {
                    (err.as_str(), egui::Color32::from_rgb(255, 175, 175))
                } else if st.text.is_empty() {
                    let placeholder = if st.mode == OverlayMode::Finalizing {
                        "..."
                    } else {
                        "Listening..."
                    };
                    (
                        placeholder,
                        egui::Color32::from_rgba_unmultiplied(255, 255, 255, 185),
                    )
                } else {
                    (st.text.as_str(), egui::Color32::from_rgb(255, 255, 255))
                };

                let render_start = if self.anim_initialized {
                    (self.anim_scroll_row.floor() as isize - 1).max(0) as usize
                } else {
                    0
                };
                let (total_rows, line_galleys) = wrap_visual_lines(
                    ctx,
                    display_text,
                    max_text_w,
                    font_size,
                    text_color,
                    render_start,
                );

                let target_visible_rows = (total_rows.min(max_fit_rows)) as f32;
                let target_scroll_row = (total_rows.saturating_sub(max_fit_rows)) as f32;

                let scroll_ref = if self.anim_initialized {
                    self.anim_scroll_row
                } else {
                    target_scroll_row
                };
                let mut max_visible_w = 0.0f32;
                let mut max_any_w = 0.0f32;
                for (i, galley) in &line_galleys {
                    let w = galley.rect.width();
                    if w > max_any_w {
                        max_any_w = w;
                    }
                    let slot = (*i as f32) - scroll_ref;
                    if slot >= -0.05 && slot <= target_visible_rows + 0.05 && w > max_visible_w {
                        max_visible_w = w;
                    }
                }
                if max_visible_w <= 0.0 {
                    max_visible_w = max_any_w;
                }

                let max_box_w = (avail.width() - 2.0 * outer_margin_x).max(font_size * 4.0);
                let target_box_w = (max_visible_w + 2.0 * pad_x)
                    .min(max_box_w)
                    .max(font_size * 4.0);

                let now = Instant::now();
                let dt = self
                    .last_frame_time
                    .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
                    .unwrap_or(0.016)
                    .clamp(0.001, 0.05);
                self.last_frame_time = Some(now);

                if !self.anim_initialized {
                    self.anim_scroll_row = target_scroll_row;
                    self.anim_visible_rows = target_visible_rows;
                    self.anim_box_w = target_box_w;
                    self.anim_initialized = true;
                } else {
                    let k_v = 1.0 - (-10.5 * dt).exp();
                    self.anim_scroll_row += (target_scroll_row - self.anim_scroll_row) * k_v;
                    self.anim_visible_rows += (target_visible_rows - self.anim_visible_rows) * k_v;

                    let w_rate = if target_box_w > self.anim_box_w {
                        18.0
                    } else {
                        9.0
                    };
                    let k_w = 1.0 - (-w_rate * dt).exp();
                    self.anim_box_w += (target_box_w - self.anim_box_w) * k_w;

                    if (target_scroll_row - self.anim_scroll_row).abs() <= 0.002 {
                        self.anim_scroll_row = target_scroll_row;
                    }
                    if (target_visible_rows - self.anim_visible_rows).abs() <= 0.002 {
                        self.anim_visible_rows = target_visible_rows;
                    }
                    if (target_box_w - self.anim_box_w).abs() <= 0.5 {
                        self.anim_box_w = target_box_w;
                    }
                }

                let render_box_w = self
                    .anim_box_w
                    .max((max_visible_w + 1.4 * pad_x).min(max_box_w));
                let box_h = (self.anim_visible_rows * line_step + 2.0 * pad_y)
                    .min(avail.height() - 2.0 * outer_margin_y);
                let box_bottom = avail.bottom() - outer_margin_y;
                let box_top = (box_bottom - box_h).max(avail.top() + outer_margin_y);
                let bg_rect = egui::Rect::from_min_max(
                    egui::pos2(avail.center().x - render_box_w * 0.5, box_top),
                    egui::pos2(avail.center().x + render_box_w * 0.5, box_bottom),
                );

                ui.painter().rect_filled(
                    bg_rect,
                    egui::CornerRadius::same(corner_radius),
                    egui::Color32::from_rgba_unmultiplied(8, 8, 10, 196),
                );

                let clip_rect = egui::Rect::from_min_max(
                    egui::pos2(bg_rect.left() + pad_x * 0.2, box_top + pad_y * 0.15),
                    egui::pos2(bg_rect.right() - pad_x * 0.2, box_bottom - pad_y * 0.15),
                );
                let clipped_painter = ui.painter().with_clip_rect(clip_rect);

                for (i, galley) in line_galleys {
                    let slot = (i as f32) - self.anim_scroll_row;
                    let alpha = compute_line_alpha(slot, self.anim_visible_rows);
                    if alpha <= 0.01 {
                        continue;
                    }
                    let line_alpha =
                        (text_color.a() as f32 * alpha).round().clamp(0.0, 255.0) as u8;
                    let line_color = egui::Color32::from_rgba_unmultiplied(
                        text_color.r(),
                        text_color.g(),
                        text_color.b(),
                        line_alpha,
                    );
                    let slot_top = box_top + pad_y + slot * line_step;
                    let y_offset = ((line_step - galley.rect.height()) * 0.5).max(0.0);
                    clipped_painter.galley_with_override_text_color(
                        egui::pos2(avail.center().x, slot_top + y_offset),
                        galley,
                        line_color,
                    );
                }

                let animating = (target_scroll_row - self.anim_scroll_row).abs() > 0.002
                    || (target_visible_rows - self.anim_visible_rows).abs() > 0.002
                    || (target_box_w - self.anim_box_w).abs() > 0.5;
                if animating {
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_scales_with_resolution_and_stays_inside_workarea() {
        let areas = [
            ScreenRect {
                x: 0,
                y: 58,
                w: 2880,
                h: 1742,
            },
            ScreenRect {
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
            },
            ScreenRect {
                x: 0,
                y: 0,
                w: 3840,
                h: 2160,
            },
            ScreenRect {
                x: 0,
                y: 0,
                w: 1366,
                h: 768,
            },
        ];

        for area in areas {
            let geom = compute_overlay_geometry(area);
            assert_eq!(geom.win_w, (area.w as f32 * WIDTH_FRACTION).round() as i32);
            assert_eq!(geom.win_h, (area.h as f32 * HEIGHT_FRACTION).round() as i32);
            assert_eq!(geom.x, area.x + (area.w - geom.win_w) / 2);
            assert!(geom.y >= area.y, "overlay must stay below workarea top");
            assert!(
                geom.y + geom.win_h < area.y + area.h,
                "overlay must leave a margin above workarea bottom"
            );
            assert!(
                geom.y > area.y + area.h / 2,
                "overlay must sit in the bottom portion of the workarea"
            );
            assert!(
                (geom.font_px - (area.h as f32 * FONT_HEIGHT_FRACTION).max(12.0)).abs() < 0.01
            );
        }

        let hidpi = compute_overlay_geometry(areas[0]);
        let fhd = compute_overlay_geometry(areas[1]);
        assert!(hidpi.win_w > fhd.win_w);
        assert!(hidpi.win_h > fhd.win_h);
        assert!(hidpi.font_px > fhd.font_px);
    }

    #[test]
    fn line_alpha_fades_third_line_exiting_and_entering_smoothly() {
        assert!((compute_line_alpha(0.0, 1.0) - 1.0).abs() < 1e-5);
        assert!((compute_line_alpha(0.0, 2.0) - 1.0).abs() < 1e-5);
        assert!((compute_line_alpha(1.0, 2.0) - 1.0).abs() < 1e-5);

        // At 3 visible lines, top 3rd line fades to TOP_FADE_ALPHA, bottom 2 stay crisp at 1.0.
        assert!((compute_line_alpha(0.0, 3.0) - TOP_FADE_ALPHA).abs() < 1e-5);
        assert!((compute_line_alpha(1.0, 3.0) - 1.0).abs() < 1e-5);
        assert!((compute_line_alpha(2.0, 3.0) - 1.0).abs() < 1e-5);

        // Exiting line above slot 0 fades out cleanly to 0.0.
        assert!((compute_line_alpha(-0.35, 3.0) - TOP_FADE_ALPHA * 0.5).abs() < 1e-4);
        assert!(compute_line_alpha(-0.7, 3.0).abs() < 1e-5);

        // Newly added line at bottom fades smoothly in.
        assert!((compute_line_alpha(2.5, 3.0) - 0.5).abs() < 1e-5);
    }
}
