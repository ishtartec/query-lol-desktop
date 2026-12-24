//! The native in-game HUD: a click-through stats panel, and clickable boxes
//! over the enemy summoner spells while TAB is held.
//!
//! Plain layered Win32 windows drawn with Direct2D from one thread: no
//! webview, no injection into the game and no keyboard hook. Windows are
//! redrawn only when what they show changes.

use crate::hud::{self, Handle, HudConfig, Timers, Vec2, View, ROWS};
use crate::models::ConnectionStatus;
use crate::SharedState;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::Emitter;
use windows::core::{w, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, SetCapture, VK_TAB};
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn tab_down() -> bool {
    unsafe { GetAsyncKeyState(VK_TAB.0 as i32) < 0 }
}

// --- Window messages, queued for the loop below ---

enum Input {
    Down(isize, POINT),
    Move(POINT),
    Up,
    Finish,
}

thread_local! {
    static INPUT: RefCell<Vec<Input>> = const { RefCell::new(Vec::new()) };
}

/// Only queues: Win32 calls made by the loop can re-enter this.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let push = |i| INPUT.with(|q| q.borrow_mut().push(i));
    let cursor = || { let mut p = POINT::default(); let _ = GetCursorPos(&mut p); p };
    match msg {
        // Never take focus from the game.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_LBUTTONDOWN => { SetCapture(hwnd); push(Input::Down(hwnd.0 as isize, cursor())); }
        WM_MOUSEMOVE => push(Input::Move(cursor())),
        WM_LBUTTONUP => { let _ = ReleaseCapture(); push(Input::Up); }
        WM_RBUTTONUP => push(Input::Finish),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

// --- Drawing ---

const fn rgb(hex: u32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((hex >> 16) & 255) as f32 / 255.0,
        g: ((hex >> 8) & 255) as f32 / 255.0,
        b: (hex & 255) as f32 / 255.0,
        a,
    }
}
/// Glass: clear enough to follow the game through it. Blurring what is
/// behind would look nicer but hide whoever walks under the panel, so the
/// text carries its own shadow instead of leaning on a dark card.
const GLASS: D2D1_COLOR_F = rgb(0x0A0E13, 0.26);
const SHEEN: D2D1_COLOR_F = rgb(0xFFFFFF, 0.10);
const LINE: D2D1_COLOR_F = rgb(0xFFFFFF, 0.14);
const TEXT: D2D1_COLOR_F = rgb(0xF2EFEA, 1.0);
const MUTED: D2D1_COLOR_F = rgb(0xC3CAD3, 1.0);
const UP: D2D1_COLOR_F = rgb(0x5BE39B, 1.0);
const DOWN: D2D1_COLOR_F = rgb(0xFF8896, 1.0);
const GOLD: D2D1_COLOR_F = rgb(0xE3B75B, 1.0);

#[derive(Clone, Copy, PartialEq)]
enum Align { Left, Center, Right }

struct Gfx {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    wic: IWICImagingFactory,
    target: ID2D1DCRenderTarget,
    formats: HashMap<(u32, bool), IDWriteTextFormat>,
    icons: HashMap<(i64, u32), Option<ID2D1Bitmap>>,
}

impl Gfx {
    unsafe fn new() -> Result<Self> {
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        Ok(Gfx {
            target: Self::target(&d2d)?,
            dwrite: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
            wic: CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?,
            formats: HashMap::new(),
            icons: HashMap::new(),
            d2d,
        })
    }

    unsafe fn target(d2d: &ID2D1Factory) -> Result<ID2D1DCRenderTarget> {
        d2d.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
            // These are small, rarely redrawn surfaces: drawing them on the
            // CPU leaves the GPU and its memory to the game.
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: PIXEL_FORMAT,
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        })
    }

    unsafe fn text(&mut self, s: &str, r: D2D_RECT_F, size: f32, bold: bool, align: Align, color: D2D1_COLOR_F) {
        let key = (size.to_bits(), bold);
        if !self.formats.contains_key(&key) {
            let weight = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_SEMI_BOLD };
            let Ok(f) = self.dwrite.CreateTextFormat(w!("Segoe UI"), None, weight, DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL, size, w!("en-us")) else { return };
            let _ = f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let _ = f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            self.formats.insert(key, f);
        }
        let format = &self.formats[&key];
        let _ = format.SetTextAlignment(match align {
            Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
            Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
            Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
        });
        let text: Vec<u16> = s.encode_utf16().collect();
        let draw = |dx: f32, dy: f32, color: D2D1_COLOR_F| {
            let Ok(brush) = self.target.CreateSolidColorBrush(&color, None) else { return };
            let r = D2D_RECT_F { left: r.left + dx, top: r.top + dy, right: r.right + dx, bottom: r.bottom + dy };
            self.target.DrawText(&text, format, &r, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
        };
        // A soft dark halo keeps it readable over snow, fire or a teamfight.
        for (dx, dy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0), (0.0, 2.0)] {
            draw(dx, dy, rgb(0x05080C, 0.42 * color.a));
        }
        draw(0.0, 0.0, color);
    }

    unsafe fn fill(&self, r: D2D_RECT_F, radius: f32, color: D2D1_COLOR_F) {
        let Ok(brush) = self.target.CreateSolidColorBrush(&color, None) else { return };
        self.target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &brush);
    }

    /// A sheet of clear glass: a light tint, brighter towards the top.
    unsafe fn glass(&self, r: D2D_RECT_F, radius: f32) {
        self.fill(r, radius, GLASS);
        let stops = [
            D2D1_GRADIENT_STOP { position: 0.0, color: SHEEN },
            D2D1_GRADIENT_STOP { position: 1.0, color: rgb(0xFFFFFF, 0.0) },
        ];
        let line = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
            startPoint: windows_numerics::Vector2 { X: r.left, Y: r.top },
            endPoint: windows_numerics::Vector2 { X: r.left + (r.right - r.left) * 0.35, Y: r.top + (r.bottom - r.top) * 0.6 },
        };
        let Ok(stops) = self.target.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
        let Ok(brush) = self.target.CreateLinearGradientBrush(&line, None, &stops) else { return };
        self.target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &brush);
    }

    unsafe fn outline(&self, r: D2D_RECT_F, radius: f32, width: f32, color: D2D1_COLOR_F) {
        let Ok(brush) = self.target.CreateSolidColorBrush(&color, None) else { return };
        let h = width / 2.0;
        let rect = D2D_RECT_F { left: r.left + h, top: r.top + h, right: r.right - h, bottom: r.bottom - h };
        self.target.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect, radiusX: radius, radiusY: radius }, &brush, width, None);
    }

    /// A champion portrait, cut to a circle. Nothing while it downloads.
    unsafe fn icon(&mut self, champion: i64, png: Option<&Vec<u8>>, x: f32, y: f32, size: u32) {
        let key = (champion, size);
        if !self.icons.contains_key(&key) {
            let Some(png) = png else { return };
            let bitmap = self.decode(png, size).map_err(|e| log::warn!("Champion {champion} icon: {e}")).ok();
            self.icons.insert(key, bitmap);
        }
        if let Some(Some(bitmap)) = self.icons.get(&key) {
            let r = D2D_RECT_F { left: x, top: y, right: x + size as f32, bottom: y + size as f32 };
            self.target.DrawBitmap(bitmap, Some(&r), 1.0, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
        }
    }

    unsafe fn decode(&self, png: &[u8], size: u32) -> Result<ID2D1Bitmap> {
        let stream = self.wic.CreateStream()?;
        stream.InitializeFromMemory(png)?;
        let frame = self.wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)?.GetFrame(0)?;
        let scaler = self.wic.CreateBitmapScaler()?;
        scaler.Initialize(&frame, size, size, WICBitmapInterpolationModeFant)?;
        let converter = self.wic.CreateFormatConverter()?;
        converter.Initialize(&scaler, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let mut px = vec![0u8; (size * size * 4) as usize];
        converter.CopyPixels(std::ptr::null(), size * 4, &mut px)?;
        let c = size as f32 / 2.0;
        for (i, p) in px.chunks_exact_mut(4).enumerate() {
            let (x, y) = ((i as u32 % size) as f32 + 0.5 - c, (i as u32 / size) as f32 + 0.5 - c);
            let cover = (c - (x * x + y * y).sqrt() + 0.5).clamp(0.0, 1.0);
            for v in p { *v = (*v as f32 * cover) as u8; }
        }
        self.target.CreateBitmap(D2D_SIZE_U { width: size, height: size }, Some(px.as_ptr() as _), size * 4,
            &D2D1_BITMAP_PROPERTIES { pixelFormat: PIXEL_FORMAT, dpiX: 96.0, dpiY: 96.0 })
    }

    /// Draws one frame and hands it to the window at `at`.
    unsafe fn present(&mut self, hwnd: HWND, at: RECT, draw: impl FnOnce(&mut Gfx)) -> Result<()> {
        let (width, height) = (at.right - at.left, at.bottom - at.top);
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let result = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).and_then(|dib| {
            let old = SelectObject(dc, dib.into());
            let drawn = self.draw_into(dc, width, height, draw).and_then(|()| UpdateLayeredWindow(
                hwnd, Some(screen), Some(&POINT { x: at.left, y: at.top }), Some(&SIZE { cx: width, cy: height }),
                Some(dc), Some(&POINT::default()), COLORREF(0),
                Some(&BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, BlendFlags: 0 }),
                ULW_ALPHA,
            ));
            SelectObject(dc, old);
            let _ = DeleteObject(dib.into());
            drawn
        });
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        result
    }

    unsafe fn draw_into(&mut self, dc: HDC, width: i32, height: i32, draw: impl FnOnce(&mut Gfx)) -> Result<()> {
        self.target.BindDC(dc, &RECT { left: 0, top: 0, right: width, bottom: height })?;
        self.target.BeginDraw();
        self.target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        self.target.Clear(Some(&rgb(0, 0.0)));
        draw(self);
        let ended = self.target.EndDraw(None, None);
        if ended.is_err() {
            self.target = Self::target(&self.d2d)?;
            self.icons.clear(); // they belonged to the old target
        }
        ended
    }
}

const PIXEL_FORMAT: D2D1_PIXEL_FORMAT = D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };

fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

// --- Champion portraits ---

type Icons = Arc<Mutex<HashMap<i64, Vec<u8>>>>;

fn download_icon(icons: &Icons, champion: i64) {
    let icons = icons.clone();
    tauri::async_runtime::spawn(async move {
        let url = format!("https://raw.communitydragon.org/latest/plugins/rcp-be-lol-game-data/global/default/v1/champion-icons/{champion}.png");
        for _ in 0..3 {
            if let Ok(resp) = reqwest::get(&url).await.and_then(|r| r.error_for_status()) {
                if let Ok(png) = resp.bytes().await {
                    icons.lock().unwrap().insert(champion, png.to_vec());
                    return;
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

// --- Panel ---

const PANEL_W: f32 = 236.0;
const HEAD_H: f32 = 98.0;
const LANE_H: f32 = 27.0;

fn panel_height(lanes: usize) -> f32 {
    if lanes == 0 { HEAD_H } else { HEAD_H + 26.0 + LANE_H * lanes as f32 + 8.0 }
}

/// `k` scales the 1080p design to the game's height.
unsafe fn draw_panel(g: &mut Gfx, v: &View, icons: &Icons, k: f32, editing: bool) {
    let r = |x: f32, y: f32, w: f32, h: f32| rect(x * k, y * k, w * k, h * k);
    let card = r(0.0, 0.0, PANEL_W, panel_height(v.lanes.len()));
    g.glass(card, 16.0 * k);

    let title = if editing { "ARRASTE PARA MOVER".to_string() }
        else if v.bench.is_some() { format!("VOCÊ / MÉDIA {}", hud::tier_name(&v.tier)) }
        else { "VOCÊ".to_string() };
    g.text(&title, r(12.0, 7.0, PANEL_W - 24.0, 18.0), 10.5 * k, true, Align::Left, MUTED);

    let rows = [
        ("CSM", hud::decimal(v.cs_min), v.bench.map(|b| (v.cs_min >= b.cs_min, hud::decimal(b.cs_min)))),
        ("GPM", format!("~{:.0}", v.gold_min), v.bench.map(|b| (v.gold_min >= b.gold_min, format!("{:.0}", b.gold_min)))),
        ("KDA", hud::decimal(v.kda), v.bench.map(|b| (v.kda >= b.kda, hud::decimal(b.kda)))),
    ];
    for (i, (label, value, bench)) in rows.iter().enumerate() {
        let y = 27.0 + 21.0 * i as f32;
        g.text(label, r(12.0, y, 60.0, 20.0), 13.0 * k, true, Align::Left, MUTED);
        let color = match bench { Some((true, _)) => UP, Some((false, _)) => DOWN, None => TEXT };
        g.text(value, r(80.0, y, 78.0, 20.0), 14.0 * k, true, Align::Right, color);
        if let Some((_, average)) = bench {
            g.text(&format!("/ {average}"), r(164.0, y, PANEL_W - 176.0, 20.0), 13.0 * k, false, Align::Left, TEXT);
        }
    }
    if v.lanes.is_empty() { return; }

    g.fill(r(12.0, HEAD_H - 1.0, PANEL_W - 24.0, 1.0), 0.0, LINE);
    let total: f64 = v.lanes.iter().map(|l| l.ally_gold - l.enemy_gold).sum();
    g.text("OURO EM ITENS", r(12.0, HEAD_H + 4.0, 120.0, 18.0), 10.5 * k, true, Align::Left, MUTED);
    g.text(&signed(total), r(120.0, HEAD_H + 4.0, PANEL_W - 132.0, 18.0), 11.5 * k, true, Align::Right, tone(total));

    let icon = (21.0 * k).round() as u32;
    for (i, lane) in v.lanes.iter().enumerate() {
        let y = HEAD_H + 26.0 + LANE_H * i as f32;
        // Your lane stands out by being the bright one, not by a box.
        let soft = |c: D2D1_COLOR_F| if lane.mine { c } else { D2D1_COLOR_F { a: 0.72, ..c } };
        let icons = icons.lock().unwrap();
        g.icon(lane.ally, icons.get(&lane.ally), 12.0 * k, (y + 3.0) * k, icon);
        g.icon(lane.enemy, icons.get(&lane.enemy), (PANEL_W - 33.0) * k, (y + 3.0) * k, icon);
        drop(icons);
        let diff = lane.ally_gold - lane.enemy_gold;
        g.text(&hud::thousands(lane.ally_gold), r(39.0, y, 48.0, LANE_H), 12.0 * k, lane.mine, Align::Left, soft(TEXT));
        g.text(&signed(diff), r(84.0, y, PANEL_W - 168.0, LANE_H), if lane.mine { 14.0 } else { 12.5 } * k, true, Align::Center, soft(tone(diff)));
        g.text(&hud::thousands(lane.enemy_gold), r(PANEL_W - 87.0, y, 48.0, LANE_H), 12.0 * k, lane.mine, Align::Right, soft(TEXT));
    }
}

fn signed(v: f64) -> String {
    if v > 0.0 { format!("+{}", hud::thousands(v)) } else { hud::thousands(v) }
}

fn tone(diff: f64) -> D2D1_COLOR_F {
    if diff > 0.0 { UP } else if diff < 0.0 { DOWN } else { MUTED }
}

// --- Placement ---

/// The game's window, or the main screen while there is no game.
unsafe fn game_rect(game: Option<HWND>) -> RECT {
    let mut r = RECT::default();
    if let Some(game) = game {
        let mut origin = POINT::default();
        if GetClientRect(game, &mut r).is_ok() && ClientToScreen(game, &mut origin).as_bool() && r.bottom > 200 {
            return RECT { left: origin.x, top: origin.y, right: origin.x + r.right, bottom: origin.y + r.bottom };
        }
    }
    RECT { left: 0, top: 0, right: GetSystemMetrics(SM_CXSCREEN), bottom: GetSystemMetrics(SM_CYSCREEN) }
}

fn to_screen(game: &RECT, p: Vec2) -> (f64, f64) {
    let h = (game.bottom - game.top) as f64;
    ((game.left + game.right) as f64 / 2.0 + p.x * h, (game.top + game.bottom) as f64 / 2.0 + p.y * h)
}

/// The window that holds every spell box, and the boxes inside it.
fn grid_layout(game: &RECT, cfg: &HudConfig, editing: bool) -> (RECT, Vec<(usize, usize, D2D_RECT_F)>) {
    let size = (cfg.grid.size * (game.bottom - game.top) as f64).max(8.0);
    let cells: Vec<_> = (0..ROWS).flat_map(|row| (0..2).map(move |slot| (row, slot)))
        .map(|(row, slot)| { let (x, y) = to_screen(game, cfg.grid.cell(row, slot)); (row, slot, x, y) })
        .collect();
    let min = |f: fn(&(usize, usize, f64, f64)) -> f64| cells.iter().map(f).fold(f64::MAX, f64::min);
    let max = |f: fn(&(usize, usize, f64, f64)) -> f64| cells.iter().map(f).fold(f64::MIN, f64::max);
    let (left, top) = (min(|c| c.2).floor(), min(|c| c.3).floor());
    let (mut right, mut bottom) = (max(|c| c.2) + size, max(|c| c.3) + size);
    if editing {
        right = right.max(left + HINT_W as f64);
        bottom += HINT_H as f64 + 8.0;
    }
    let boxes = cells.iter()
        .map(|&(row, slot, x, y)| (row, slot, rect((x - left) as f32, (y - top) as f32, size as f32, size as f32)))
        .collect();
    (RECT { left: left as i32, top: top as i32, right: right.ceil() as i32 + 1, bottom: bottom.ceil() as i32 + 1 }, boxes)
}

const HINT_W: f32 = 330.0;
const HINT_H: f32 = 74.0;

unsafe fn draw_hint(g: &mut Gfx, height: f32) {
    let top = height - HINT_H - 1.0;
    let card = rect(0.0, top, HINT_W, HINT_H);
    g.fill(card, 14.0, rgb(0x0A0E13, 0.45));
    g.glass(card, 14.0);
    for (i, line) in ["Segure TAB e arraste as caixas até as spells inimigas",
        "1 move tudo  ·  2 segunda spell  ·  3 linhas  ·  4 tamanho",
        "Clique com o botão direito numa caixa para salvar"].iter().enumerate() {
        g.text(line, rect(10.0, top + 7.0 + 20.0 * i as f32, HINT_W - 20.0, 20.0), 12.0, false, Align::Left, if i == 2 { GOLD } else { TEXT });
    }
}

// --- The loop ---

struct Surface { hwnd: HWND, shown: bool, drawn: String }

impl Surface {
    unsafe fn new(click_through: bool) -> Result<Surface> {
        let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW
            | if click_through { WS_EX_TRANSPARENT } else { WINDOW_EX_STYLE(0) };
        let module = GetModuleHandleW(None)?;
        let hwnd = CreateWindowExW(ex, CLASS, w!("QueryLoL HUD"), WS_POPUP, 0, 0, 1, 1, None, None, Some(module.into()), None)?;
        Ok(Surface { hwnd, shown: false, drawn: String::new() })
    }

    unsafe fn hide(&mut self) {
        if self.shown { let _ = ShowWindow(self.hwnd, SW_HIDE); self.shown = false; }
    }

    /// Redraws only when `content` differs from what is already on screen.
    unsafe fn show(&mut self, gfx: &mut Gfx, at: RECT, content: String, draw: impl FnOnce(&mut Gfx)) {
        let content = format!("{},{},{},{}|{content}", at.left, at.top, at.right, at.bottom);
        if content != self.drawn {
            match gfx.present(self.hwnd, at, draw) {
                Ok(()) => self.drawn = content,
                Err(e) => log::warn!("HUD draw failed: {e}"),
            }
        }
        if !self.shown {
            // Topmost again: the game window is topmost too in full screen.
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            self.shown = true;
        }
    }
}

const CLASS: windows::core::PCWSTR = w!("QueryLoLHud");

enum Drag { Panel, Grid(Handle) }

pub fn spawn(state: SharedState, app: tauri::AppHandle) {
    std::thread::spawn(move || {
        if let Err(e) = unsafe { run(state, app) } { log::error!("In-game HUD stopped: {e}"); }
    });
}

unsafe fn run(state: SharedState, app: tauri::AppHandle) -> Result<()> {
    CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: GetModuleHandleW(None)?.into(),
        hCursor: LoadCursorW(None, IDC_HAND)?,
        lpszClassName: CLASS,
        ..Default::default()
    });
    let mut gfx = Gfx::new()?;
    let mut panel = Surface::new(true)?;
    let mut spells = Surface::new(false)?;

    let icons: Icons = Default::default();
    let mut requested: HashSet<i64> = HashSet::new();
    let mut timers = Timers::default();
    let mut view: Option<View> = None;
    let mut cfg = HudConfig::default();
    let (mut editing, mut in_game) = (false, false);
    let mut read_at: Option<Instant> = None;
    let mut drag: Option<(Drag, POINT)> = None;

    loop {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // The rest of the app may hold the state while it waits for the
        // game to answer; skipping a beat is fine, blocking is not.
        if read_at.is_none_or(|t| t.elapsed() >= Duration::from_millis(250)) {
            if let Ok(s) = state.try_lock() {
                read_at = Some(Instant::now());
                in_game = s.status == ConnectionStatus::InGame;
                if !editing || !s.hud_editing { cfg = s.hud.clone(); }
                if editing != s.hud_editing {
                    editing = s.hud_editing;
                    drag = None;
                    let style = GetWindowLongPtrW(panel.hwnd, GWL_EXSTYLE);
                    let through = WS_EX_TRANSPARENT.0 as isize;
                    SetWindowLongPtrW(panel.hwnd, GWL_EXSTYLE, if editing { style & !through } else { style | through });
                }
                view = hud::view(&s);
            }
            match &view {
                Some(v) => {
                    timers.sync(v.now());
                    for id in v.lanes.iter().flat_map(|l| [l.ally, l.enemy]).filter(|id| *id > 0) {
                        if requested.insert(id) { download_icon(&icons, id); }
                    }
                }
                None if !in_game => timers.clear(),
                None => {}
            }
        }

        let game = FindWindowW(w!("RiotWindowClass"), None).ok();
        let area = game_rect(game);
        let height = (area.bottom - area.top) as f64;
        let playing = in_game && game.is_some_and(|g| g == GetForegroundWindow());

        // --- Clicks and drags ---
        for input in INPUT.with(|q| std::mem::take(&mut *q.borrow_mut())) {
            match input {
                Input::Down(hwnd, at) if hwnd == spells.hwnd.0 as isize => {
                    let (window, boxes) = grid_layout(&area, &cfg, editing);
                    let (x, y) = ((at.x - window.left) as f32, (at.y - window.top) as f32);
                    let hit = boxes.iter().find(|(_, _, r)| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
                    let Some(&(row, slot, _)) = hit else { continue };
                    if editing {
                        drag = Handle::at(row, slot).map(|h| (Drag::Grid(h), at));
                    } else if let Some((v, e)) = view.as_ref().and_then(|v| Some((v, v.enemies.get(row)?))) {
                        timers.toggle(&e.name, e.spells[slot], v.now());
                    }
                }
                Input::Down(_, at) if editing => drag = Some((Drag::Panel, at)),
                Input::Move(at) => if let Some((what, from)) = &mut drag {
                    let d = Vec2 { x: (at.x - from.x) as f64 / height, y: (at.y - from.y) as f64 / height };
                    *from = at;
                    match what {
                        Drag::Panel => { cfg.panel_pos.x += d.x; cfg.panel_pos.y += d.y; }
                        Drag::Grid(handle) => cfg.grid = cfg.grid.drag(*handle, d),
                    }
                },
                Input::Up => drag = None,
                Input::Finish if editing => {
                    let mut s = state.blocking_lock();
                    cfg.placed = true;
                    // The on/off switches may have changed in the menu meanwhile.
                    s.hud = HudConfig { panel: s.hud.panel, spells: s.hud.spells, ..cfg.clone() };
                    s.hud_editing = false;
                    crate::save_config(&app, &s);
                    let _ = app.emit("app-state-changed", s.clone());
                    read_at = None;
                }
                _ => {}
            }
        }

        // --- Panel ---
        let sample = if editing && view.is_none() { Some(sample_view()) } else { None };
        match view.as_ref().or(sample.as_ref()) {
            Some(v) if editing || (playing && cfg.panel) => {
                let k = (height / 1080.0) as f32;
                let (x, y) = to_screen(&area, cfg.panel_pos);
                let at = RECT {
                    left: x as i32, top: y as i32,
                    right: x as i32 + (PANEL_W * k).ceil() as i32,
                    bottom: y as i32 + (panel_height(v.lanes.len()) * k).ceil() as i32,
                };
                let loaded = { let i = icons.lock().unwrap(); v.lanes.iter().filter(|l| i.contains_key(&l.ally)).count()
                    + v.lanes.iter().filter(|l| i.contains_key(&l.enemy)).count() };
                let content = format!("{editing} {loaded} {} {:.1} {:.0} {:.1} {:?} {:?}", v.tier, v.cs_min, v.gold_min, v.kda, v.bench, v.lanes);
                panel.show(&mut gfx, at, content, |g| draw_panel(g, v, &icons, k, editing));
            }
            _ => panel.hide(),
        }

        // --- Spell boxes ---
        if editing || (playing && cfg.spells && cfg.placed && view.is_some() && tab_down()) {
            let (at, boxes) = grid_layout(&area, &cfg, editing);
            let now = view.as_ref().map_or(0.0, View::now);
            // Some(None) = clickable, Some(Some(t)) = on cooldown, None = nothing to time there.
            let cells: Vec<Option<Option<String>>> = boxes.iter().map(|&(row, slot, _)| {
                let e = view.as_ref()?.enemies.get(row)?;
                hud::spell_cooldown(e.spells[slot])?;
                Some(timers.remaining(&e.name, e.spells[slot], now).map(hud::clock))
            }).collect();
            spells.show(&mut gfx, at, format!("{editing} {cells:?} {:?}", cfg.grid), |g| {
                for (&(row, slot, r), cell) in boxes.iter().zip(&cells) {
                    let size = r.right - r.left;
                    if editing {
                        g.fill(r, 3.0, rgb(0x0A0E13, 0.35));
                        let handle = Handle::at(row, slot);
                        g.outline(r, 3.0, 1.5, if handle.is_some() { GOLD } else { TEXT });
                        let n = match handle { Some(Handle::Move) => "1", Some(Handle::Pair) => "2", Some(Handle::Rows) => "3", Some(Handle::Size) => "4", None => "" };
                        g.text(n, r, size * 0.6, true, Align::Center, GOLD);
                    } else if let Some(time) = cell {
                        // Any alpha above zero makes the pixel clickable.
                        // Ready spells get nothing drawn on them.
                        g.fill(r, size * 0.22, rgb(0x0A0E13, if time.is_some() { 0.62 } else { 0.01 }));
                        if let Some(time) = time { g.text(time, r, size * 0.42, true, Align::Center, TEXT); }
                    }
                }
                if editing { draw_hint(g, (at.bottom - at.top) as f32); }
            });
        } else {
            spells.hide();
        }

        std::thread::sleep(Duration::from_millis(if editing { 10 } else if in_game { 30 } else { 400 }));
    }
}

/// Something to look at while placing the panel outside a game.
fn sample_view() -> View {
    let lane = |ally, enemy, ally_gold, enemy_gold, mine| hud::Lane { ally, enemy, ally_gold, enemy_gold, mine };
    View {
        game_time: 0.0, polled_at: Instant::now(), tier: "GOLD".into(), cs_min: 7.2, gold_min: 395.0, kda: 2.4,
        bench: Some(hud::Bench { cs_min: 7.2, gold_min: 381.0, kda: 2.8 }),
        lanes: vec![lane(0, 0, 3250.0, 2800.0, false), lane(0, 0, 2900.0, 3400.0, false), lane(0, 0, 4100.0, 3300.0, true),
            lane(0, 0, 3600.0, 3600.0, false), lane(0, 0, 1900.0, 1750.0, false)],
        enemies: vec![],
    }
}
