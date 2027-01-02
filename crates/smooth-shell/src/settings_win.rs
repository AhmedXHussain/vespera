//! Standalone native Windows app window for Vespera Settings.
//! Appears in the Taskbar, Alt+Tab, and Task Manager Apps with its own Vespera icon,
//! stays open when other apps are used or taskbar items are hovered, and uses 0 KB RAM
//! when closed (full HWND + DirectComposition target destruction).
use crate::acts::At;
use crate::app::{App, Tick};
use crate::overlay::{Panel, Slot};
use crate::state::*;
use crate::surface::{Cx, Place, Surface};
use crate::ui::Ctx;
use crate::views::{self, settings, topic};
use crate::win::{self, Button, Ev};
use smooth_compose::parts::Lens;
use smooth_compose::reading::starts_rtl;
use smooth_compose::{Backdrop, Bitmap, Gfx, GlassStyle, Layer};
use smooth_core::config::Edge;
use smooth_core::edit::TextBox;
use smooth_core::{rect, Rect};
use smooth_motion::Motion;
use smooth_platform::{util, wins};
use std::rc::Rc;
use std::time::Instant;
use windows::core::*;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows_numerics::Vector2;

pub enum SettingsGrab {
    None,
    Press {
        in_menu: bool,
        place: Place,
        label: String,
        button: Button,
    },
    Slide(Slide, Rect, bool),
    Text(Field),
    Scroll(f32),
}

pub struct SettingsWin {
    pub hwnd: isize,
    pub monitor: isize,
    pub origin: (i32, i32),
    pub scale: f32,
    pub ctx: Ctx,
    pub page: Page,
    pub minimized: bool,
    gfx: Rc<Gfx>,
    _target: DesktopWindowTarget,
    root: ContainerVisual,
    style: GlassStyle,
    lens: Lens,
    wall: Option<Layer>,
    pub sheet: Surface,
    pub menu: Option<Surface>,
    pub menu_panel: Option<Panel>,
    pub hover: Option<(bool, Place)>,
    pub edge: bool,
    pub grab: SettingsGrab,
}

impl Drop for SettingsWin {
    fn drop(&mut self) {
        win::destroy(self.hwnd);
    }
}

impl SettingsWin {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        gfx: &Rc<Gfx>,
        st: &State,
        motion: Motion,
        m: &util::Monitor,
        saved_origin: Option<(i32, i32)>,
        solid: bool,
        wall: Option<&Rc<Bitmap>>,
        page: Page,
    ) -> Result<Self> {
        let scale = (m.scale * st.cfg.general.size / 100.0).max(0.75);
        let w_px = (settings::W * scale).round() as i32;
        let h_px = (settings::H * scale).round() as i32;
        let (x, y) = match saved_origin {
            Some((ox, oy)) => {
                let cx = ox.clamp(m.x, (m.x + m.w - w_px).max(m.x));
                let cy = oy.clamp(m.y, (m.y + m.h - h_px).max(m.y));
                (cx, cy)
            }
            None => (
                m.x + (m.w - w_px) / 2,
                m.y + (m.h - h_px) / 2,
            ),
        };
        let hwnd = win::settings_window(x, y, w_px, h_px)?;
        let res = (|| -> Result<Self> {
            let c = &gfx.compositor;
            let target = unsafe {
                c.cast::<windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop>()?
                    .CreateDesktopWindowTarget(util::hwnd(hwnd), false)?
            };
            let root = c.CreateContainerVisual()?;
            root.SetRelativeSizeAdjustment(Vector2 { X: 1.0, Y: 1.0 })?;
            target.SetRoot(&root)?;
            let mut wall_layer = None;
            let backdrop = match wall {
                _ if solid => Backdrop::Solid,
                Some(b) => {
                    let l = gfx.layer()?;
                    l.paint(b.w as f32, b.h as f32, 1.0, |p| p.image(b, p.area(), 0.0, 1.0))?;
                    l.stretch()?;
                    let brush = l.brush().cast()?;
                    wall_layer = Some(l);
                    Backdrop::Wallpaper(brush)
                }
                None => Backdrop::Live,
            };
            let shadow = (
                if st.pal.edge.is_some() { 0.0 } else { st.cfg.look.shadows / 100.0 } * if st.pal.dark { 1.0 } else { 0.55 },
                st.cfg.look.corners / 100.0,
            );
            let style = GlassStyle::new(gfx, backdrop, scale, shadow, Edge::Bottom.inward(-1.0))?;
            let lens = Lens::new(gfx)?;
            let ctx = Ctx {
                apps: 0,
                monitor: m.id,
                w: settings::W,
                h: settings::H,
            };
            let cx = Cx { gfx, st, motion, ctx, scale, lens: &lens };
            let sheet = Surface::new(
                &cx,
                &style,
                (w_px as f32, h_px as f32),
                &What::Settings(page),
                rect(0.0, 0.0, settings::W, settings::H),
                (0.5, 0.5),
            )?;
            root.Children()?.InsertAtTop(&sheet.glass.root)?;
            sheet.glass.flat()?;
            sheet.glass.show()?;
            Ok(Self {
                hwnd,
                monitor: m.id,
                origin: (x, y),
                scale,
                ctx,
                page,
                minimized: false,
                gfx: gfx.clone(),
                _target: target,
                root,
                style,
                lens,
                wall: wall_layer,
                sheet,
                menu: None,
                menu_panel: None,
                hover: None,
                edge: false,
                grab: SettingsGrab::None,
            })
        })();
        if res.is_err() {
            win::destroy(hwnd);
        }
        res
    }

    pub fn restyle(&mut self, st: &State, motion: Motion, solid: bool, wall: Option<&Rc<Bitmap>>) -> Result<()> {
        let backdrop = match wall {
            _ if solid => Backdrop::Solid,
            Some(b) => {
                let l = self.gfx.layer()?;
                l.paint(b.w as f32, b.h as f32, 1.0, |p| p.image(b, p.area(), 0.0, 1.0))?;
                l.stretch()?;
                let brush = l.brush().cast()?;
                self.wall = Some(l);
                Backdrop::Wallpaper(brush)
            }
            None => {
                self.wall = None;
                Backdrop::Live
            }
        };
        let shadow = (
            if st.pal.edge.is_some() { 0.0 } else { st.cfg.look.shadows / 100.0 } * if st.pal.dark { 1.0 } else { 0.55 },
            st.cfg.look.corners / 100.0,
        );
        self.style = GlassStyle::new(&self.gfx, backdrop, self.scale, shadow, Edge::Bottom.inward(-1.0))?;
        let cx = Cx {
            gfx: &self.gfx,
            st,
            motion,
            ctx: self.ctx,
            scale: self.scale,
            lens: &self.lens,
        };
        let _ = self.sheet.redo(&cx, &self.style);
        if let Some(m) = &mut self.menu {
            let _ = m.redo(&cx, &self.style);
        }
        Ok(())
    }

    pub fn refresh(&mut self, st: &State, motion: Motion, dirty: u32) -> Result<()> {
        if self.minimized {
            return Ok(());
        }
        let cx = Cx {
            gfx: &self.gfx,
            st,
            motion,
            ctx: self.ctx,
            scale: self.scale,
            lens: &self.lens,
        };
        self.sheet.update(
            &cx,
            &What::Settings(self.page),
            rect(0.0, 0.0, settings::W, settings::H),
            dirty,
            None,
        )?;
        if let (Some(m), Some(p)) = (&mut self.menu, &self.menu_panel) {
            let sz = views::size(st, &self.gfx.shared, self.ctx, &p.what);
            let r = menu_rect(self.ctx, st.rtl, p.from.x, p.from.y, sz);
            m.update(&cx, &p.what, r, dirty, None)?;
        }
        Ok(())
    }

    pub fn tick(&mut self, now: Instant) -> Option<Instant> {
        let a = self.sheet.tick(now);
        let b = self.menu.as_mut().and_then(|m| m.tick(now));
        match (a, b) {
            (Some(x), Some(y)) => Some(x.min(y)),
            (x, y) => x.or(y),
        }
    }

    pub fn open_menu(&mut self, st: &State, motion: Motion, what: What, x: f32, y: f32) -> Result<()> {
        self.close_menu();
        let sz = views::size(st, &self.gfx.shared, self.ctx, &what);
        let r = menu_rect(self.ctx, st.rtl, x, y, sz);
        let cx = Cx {
            gfx: &self.gfx,
            st,
            motion,
            ctx: self.ctx,
            scale: self.scale,
            lens: &self.lens,
        };
        let w_px = (settings::W * self.scale).round();
        let h_px = (settings::H * self.scale).round();
        let surf = Surface::new(
            &cx,
            &self.style,
            (w_px, h_px),
            &what,
            r,
            (if st.rtl { 1.0 } else { 0.0 }, 0.0),
        )?;
        self.root.Children()?.InsertAtTop(&surf.glass.root)?;
        surf.glass.pop_in((r.x * self.scale, r.y * self.scale), motion.content_in())?;
        self.menu_panel = Some(Panel {
            what,
            monitor: self.monitor,
            from: rect(x, y, 0.0, 0.0),
        });
        self.menu = Some(surf);
        Ok(())
    }

    pub fn close_menu(&mut self) {
        if let Some(m) = self.menu.take() {
            let _ = self.root.Children().and_then(|c| c.Remove(&m.glass.root));
        }
        self.menu_panel = None;
        if matches!(self.hover, Some((true, _))) {
            self.hover = None;
        }
    }

    fn local(&self, sx: i32, sy: i32) -> (f32, f32) {
        (
            (sx - self.origin.0) as f32 / self.scale,
            (sy - self.origin.1) as f32 / self.scale,
        )
    }

    fn hit(&self, x: f32, y: f32) -> Option<(bool, Option<Place>)> {
        if let Some(m) = &self.menu {
            if let Some((lx, ly)) = m.local(x, y) {
                return Some((true, m.page.hit(lx, ly)));
            }
            return None;
        }
        self.sheet.local(x, y).map(|(lx, ly)| (false, self.sheet.page.hit(lx, ly)))
    }

    fn surface(&self, in_menu: bool) -> Option<&Surface> {
        if in_menu {
            self.menu.as_ref()
        } else {
            Some(&self.sheet)
        }
    }
}

fn menu_rect(ctx: Ctx, rtl: bool, x: f32, y: f32, sz: (f32, f32)) -> Rect {
    let px = if rtl { x - sz.0 } else { x };
    let py = if y + sz.1 > ctx.h - 10.0 {
        (y - sz.1).max(10.0)
    } else {
        y
    };
    rect(
        px.clamp(8.0, (ctx.w - sz.0 - 8.0).max(8.0)),
        py.clamp(8.0, (ctx.h - sz.1 - 8.0).max(8.0)),
        sz.0,
        sz.1,
    )
}

impl App {
    pub fn open_settings(&mut self, p: Page) {
        self.close(false);
        self.prepare(&What::Settings(p));
        let solid = !self.st.look.transparency || self.st.contrast.is_some() || self.st.cfg.look.glass == smooth_core::config::Glass::Solid;
        let use_wall = self.st.cfg.look.glass == smooth_core::config::Glass::Wallpaper
            || (self.st.cfg.look.glass == smooth_core::config::Glass::Live && (!util::live_glass() || self.st.saving()));
        if let Some(sw) = &mut self.settings {
            let need_focus = sw.minimized || wins::foreground() != sw.hwnd;
            sw.page = p;
            sw.minimized = false;
            sw.close_menu();
            let hw = sw.hwnd;
            if need_focus {
                win::restore_window(hw);
                wins::activate(hw);
            }
            self.dirty |= topic::VIEW;
            self.after(Tick::Windows, 80);
            if p == Page::Ai {
                self.after(Tick::Limits, 0);
            }
            return;
        }
        let target_id = self.here();
        let all_mons = util::monitors();
        let Some(m) = all_mons.iter().find(|m| m.id == target_id).or_else(|| all_mons.first()).cloned() else {
            return;
        };
        let wall = self.walls.get(&m.id).filter(|_| use_wall);
        match SettingsWin::new(&self.gfx, &self.st, self.motion, &m, self.settings_origin, solid, wall, p) {
            Ok(sw) => {
                let hw = sw.hwnd;
                self.settings = Some(sw);
                win::restore_window(hw);
                wins::activate(hw);
                self.dirty |= topic::VIEW;
                self.after(Tick::Windows, 80);
                if p == Page::Ai {
                    self.after(Tick::Limits, 0);
                }
            }
            Err(_) => {
                self.dirty |= topic::VIEW;
            }
        }
    }

    pub fn rebuild_settings(&mut self) {
        let Some(old) = self.settings.take() else { return };
        let (page, old_monitor, origin, minimized) = (old.page, old.monitor, old.origin, old.minimized);
        self.settings_origin = Some(origin);
        drop(old);
        self.prepare(&What::Settings(page));
        let solid = !self.st.look.transparency || self.st.contrast.is_some() || self.st.cfg.look.glass == smooth_core::config::Glass::Solid;
        let use_wall = self.st.cfg.look.glass == smooth_core::config::Glass::Wallpaper
            || (self.st.cfg.look.glass == smooth_core::config::Glass::Live && (!util::live_glass() || self.st.saving()));
        let target_id = self.here();
        let all_mons = util::monitors();
        let Some(m) = all_mons
            .iter()
            .find(|m| m.id == old_monitor)
            .or_else(|| all_mons.iter().find(|m| m.id == target_id))
            .or_else(|| all_mons.first())
            .cloned()
        else {
            return;
        };
        let wall = self.walls.get(&m.id).filter(|_| use_wall);
        if let Ok(mut sw) = SettingsWin::new(&self.gfx, &self.st, self.motion, &m, Some(origin), solid, wall, page) {
            sw.minimized = minimized;
            let hw = sw.hwnd;
            self.settings = Some(sw);
            if minimized {
                win::minimize_window(hw);
            } else {
                win::restore_window(hw);
            }
            self.dirty |= topic::VIEW;
            self.after(Tick::Windows, 80);
        }
    }

    pub fn close_settings(&mut self) {
        self.commit_field();
        self.set_field(None);
        if let Some(sw) = self.settings.take() {
            self.settings_origin = Some(sw.origin);
            drop(sw);
            self.st.fonts.clear();
            self.force_trim = true;
            self.after(Tick::Windows, 80);
            self.later(Tick::Trim, 2000);
        }
    }

    pub fn settings_open_menu(&mut self, m: Menu, x: f32, y: f32) {
        let what = What::Menu(m);
        if what == What::Menu(Menu::Fonts) {
            self.st.fonts = self.gfx.shared.families();
        }
        if let Some(sw) = &mut self.settings {
            let _ = sw.open_menu(&self.st, self.motion, what, x, y);
        }
    }

    pub fn settings_close_menu(&mut self) {
        if let Some(sw) = &mut self.settings {
            sw.close_menu();
        }
    }

    pub fn settings_event(&mut self, e: Ev) -> bool {
        let sw_hwnd = match &self.settings {
            Some(sw) => sw.hwnd,
            None => return false,
        };
        match e {
            Ev::SettingsClose => {
                self.close_settings();
                true
            }
            Ev::SettingsSize(minimized) => {
                if let Some(sw) = &mut self.settings {
                    sw.minimized = minimized;
                    if minimized {
                        sw.close_menu();
                        self.commit_field();
                        self.set_field(None);
                        self.gfx.trim();
                        util::give_back();
                    } else {
                        self.dirty |= topic::VIEW;
                    }
                }
                self.after(Tick::Windows, 80);
                true
            }
            Ev::SettingsMoved => {
                if let Some(sw) = &mut self.settings {
                    if !sw.minimized {
                        if let Some(o) = win::window_origin(sw.hwnd) {
                            if o.0 > -16000 && o.1 > -16000 {
                                sw.origin = o;
                            }
                        }
                    }
                }
                true
            }
            Ev::Active(h, on) if h == sw_hwnd => {
                if !on {
                    self.settings_close_menu();
                    self.set_field(None);
                }
                true
            }
            Ev::Move(h, sx, sy) if h == sw_hwnd => {
                self.settings_move(sx, sy);
                true
            }
            Ev::Leave(h) if h == sw_hwnd => {
                if let Some(sw) = &mut self.settings {
                    if matches!(sw.grab, SettingsGrab::None) {
                        self.settings_point(None);
                    }
                }
                true
            }
            Ev::Press(h, b, sx, sy) if h == sw_hwnd => {
                self.settings_press(b, sx, sy);
                true
            }
            Ev::Release(h, b, sx, sy) if h == sw_hwnd => {
                self.settings_release(b, sx, sy);
                true
            }
            Ev::Wheel(h, wheel, _x, _y) if h == sw_hwnd => {
                self.settings_wheel(wheel);
                true
            }
            Ev::Lost if !win::captured() && self.settings.as_ref().is_some_and(|sw| !matches!(sw.grab, SettingsGrab::None)) => {
                if let Some(sw) = &mut self.settings {
                    sw.grab = SettingsGrab::None;
                }
                true
            }
            Ev::Key(k) if wins::foreground() == sw_hwnd => {
                self.settings_key(k);
                true
            }
            Ev::Char(c) if wins::foreground() == sw_hwnd => {
                self.settings_char(c);
                true
            }
            Ev::Ime(ime) if wins::foreground() == sw_hwnd => {
                self.settings_ime(ime);
                true
            }
            _ => false,
        }
    }

    fn settings_point(&mut self, at: Option<(f32, f32)>) {
        let Some(sw) = &mut self.settings else { return };
        let cx = Cx {
            gfx: &self.gfx,
            st: &self.st,
            motion: self.motion,
            ctx: sw.ctx,
            scale: sw.scale,
            lens: &sw.lens,
        };
        let on_edge = at.is_some_and(|(x, y)| sw.menu.is_none() && sw.sheet.page.edge(x, y).is_some());
        if on_edge != sw.edge {
            sw.edge = on_edge;
            let _ = sw.sheet.page.hold(&cx, on_edge);
        }
        let next = at.and_then(|(x, y)| sw.hit(x, y)).and_then(|(in_menu, p)| p.map(|pl| (in_menu, pl)));
        if next == sw.hover {
            return;
        }
        let prev = std::mem::replace(&mut sw.hover, next);
        if let Some((was_menu, _)) = prev {
            if next.is_none_or(|(nm, _)| nm != was_menu) {
                let surf = if was_menu { sw.menu.as_mut() } else { Some(&mut sw.sheet) };
                if let Some(surf) = surf {
                    let _ = surf.page.hover(&cx, None);
                }
            }
        }
        if let Some((in_menu, place)) = next {
            let surf = if in_menu { sw.menu.as_mut() } else { Some(&mut sw.sheet) };
            if let Some(surf) = surf {
                let _ = surf.page.hover(&cx, Some(place));
            }
        }
        let is_field = next.is_some_and(|(in_menu, place)| {
            sw.surface(in_menu)
                .and_then(|s| s.page.spot(place))
                .is_some_and(|sp| matches!(sp.act, Act::Field(_)))
        });
        win::text_cursor(is_field);
    }

    fn settings_move(&mut self, sx: i32, sy: i32) {
        let Some((x, y)) = self.settings.as_ref().map(|sw| sw.local(sx, sy)) else { return };
        let grab_step = match self.settings.as_ref().map(|sw| &sw.grab) {
            Some(SettingsGrab::Slide(s, r, thick)) => Some((Some((s.clone(), *r, *thick)), None, None)),
            Some(SettingsGrab::Scroll(d)) => Some((None, Some(*d), None)),
            Some(SettingsGrab::Text(f)) => Some((None, None, Some(*f))),
            _ => None,
        };
        if let Some((Some((s, r, thick)), _, _)) = grab_step {
            let x = if self.st.rtl { r.x + r.right() - x } else { x };
            let end = if thick { r.h / 2.0 } else { 0.0 };
            let v = ((x - r.x - end) / (r.w - 2.0 * end).max(1.0)).clamp(0.0, 1.0);
            self.slide_to(&s, v);
            return;
        }
        if let Some((_, Some(d), _)) = grab_step {
            if let Some(sw) = &mut self.settings {
                let cx = Cx {
                    gfx: &self.gfx,
                    st: &self.st,
                    motion: self.motion,
                    ctx: sw.ctx,
                    scale: sw.scale,
                    lens: &sw.lens,
                };
                let what = What::Settings(sw.page);
                let _ = sw.sheet.page.drag(&cx, &what, y - d);
            }
            return;
        }
        if let Some((_, _, Some(f))) = grab_step {
            self.settings_place_caret(f, x, true);
            return;
        }
        self.settings_point(Some((x, y)));
    }

    fn settings_press(&mut self, button: Button, sx: i32, sy: i32) {
        let Some((hw, x, y, has_menu)) = self.settings.as_ref().map(|sw| {
            let (lx, ly) = sw.local(sx, sy);
            (sw.hwnd, lx, ly, sw.menu.is_some())
        }) else {
            return;
        };
        let hit = self.settings.as_ref().and_then(|sw| sw.hit(x, y));
        if has_menu && !matches!(hit, Some((true, _))) {
            self.settings_close_menu();
            return;
        }
        if button == Button::Left && !has_menu {
            if let Some(d) = self.settings.as_ref().and_then(|sw| sw.sheet.page.edge(x, y)) {
                win::capture(Some(hw));
                if let Some(sw) = &mut self.settings {
                    sw.grab = SettingsGrab::Scroll(d);
                    let cx = Cx {
                        gfx: &self.gfx,
                        st: &self.st,
                        motion: self.motion,
                        ctx: sw.ctx,
                        scale: sw.scale,
                        lens: &sw.lens,
                    };
                    let what = What::Settings(sw.page);
                    let _ = sw.sheet.page.drag(&cx, &what, y - d);
                }
                return;
            }
        }
        let Some((in_menu, Some(place))) = hit else {
            if button == Button::Left && !has_menu {
                self.set_field(None);
                win::drag_window(hw);
            }
            return;
        };
        let spot_info = self.settings.as_ref().and_then(|sw| {
            let surf = sw.surface(in_menu)?;
            let sp = surf.page.spot(place)?;
            let r = surf.page.place(place)?.offset(surf.rect.x, surf.rect.y);
            Some((sp.act.clone(), sp.label.clone(), r, sp.r.h > 26.0))
        });
        let Some((act, label, r, thick)) = spot_info else { return };
        win::capture(Some(hw));
        match (&act, button) {
            (Act::Slide(s), Button::Left) => {
                let s = s.clone();
                if let Some(sw) = &mut self.settings {
                    sw.grab = SettingsGrab::Slide(s.clone(), r, thick);
                }
                let rx = if self.st.rtl { r.x + r.right() - x } else { x };
                let end = if thick { r.h / 2.0 } else { 0.0 };
                let v = ((rx - r.x - end) / (r.w - 2.0 * end).max(1.0)).clamp(0.0, 1.0);
                self.slide_to(&s, v);
            }
            (Act::Field(f), Button::Left) => {
                let f = *f;
                self.set_field(Some(f));
                self.settings_place_caret(f, x, win::held(VK_SHIFT));
                if let Some(sw) = &mut self.settings {
                    sw.grab = SettingsGrab::Text(f);
                }
            }
            _ => {
                if let Some(sw) = &mut self.settings {
                    let cx = Cx {
                        gfx: &self.gfx,
                        st: &self.st,
                        motion: self.motion,
                        ctx: sw.ctx,
                        scale: sw.scale,
                        lens: &sw.lens,
                    };
                    let surf = if in_menu { sw.menu.as_mut() } else { Some(&mut sw.sheet) };
                    if let Some(surf) = surf {
                        let _ = surf.page.press(&cx, place, Some((x - surf.rect.x, y - surf.rect.y)));
                    }
                    sw.grab = SettingsGrab::Press { in_menu, place, label, button };
                }
            }
        }
    }

    fn settings_release(&mut self, button: Button, sx: i32, sy: i32) {
        let Some((x, y, monitor, grab)) = self.settings.as_mut().map(|sw| {
            let (lx, ly) = sw.local(sx, sy);
            let g = std::mem::replace(&mut sw.grab, SettingsGrab::None);
            (lx, ly, sw.monitor, g)
        }) else {
            return;
        };
        win::capture(None);
        match grab {
            SettingsGrab::Press { in_menu, place, label, button: b } if b == button => {
                if let Some(sw) = &mut self.settings {
                    let cx = Cx {
                        gfx: &self.gfx,
                        st: &self.st,
                        motion: self.motion,
                        ctx: sw.ctx,
                        scale: sw.scale,
                        lens: &sw.lens,
                    };
                    let surf = if in_menu { sw.menu.as_mut() } else { Some(&mut sw.sheet) };
                    if let Some(surf) = surf {
                        let _ = surf.page.press(&cx, place, None);
                    }
                }
                let hit = self.settings.as_ref().and_then(|sw| sw.hit(x, y));
                if hit != Some((in_menu, Some(place))) {
                    return;
                }
                let act_info = self.settings.as_ref().and_then(|sw| {
                    let surf = sw.surface(in_menu)?;
                    let sp = surf.page.spot(place)?;
                    if sp.label != label {
                        return None;
                    }
                    let from = surf.page.place(place)?.offset(surf.rect.x, surf.rect.y);
                    Some((if button == Button::Left { sp.act.clone() } else { sp.alt.clone() }, from))
                });
                if let Some((act, from)) = act_info {
                    let at = At {
                        monitor,
                        slot: if in_menu { Slot::Menu } else { Slot::Sheet },
                        from,
                        x,
                        y,
                    };
                    match act {
                        Act::Open(What::Menu(m)) => self.settings_open_menu(m, x, y),
                        Act::CloseSettings => self.close_settings(),
                        Act::MinimizeSettings => {
                            if let Some(sw) = &self.settings {
                                win::minimize_window(sw.hwnd);
                            }
                        }
                        other => {
                            if in_menu {
                                self.settings_close_menu();
                            }
                            self.act(other, at);
                        }
                    }
                }
            }
            SettingsGrab::Slide(s, ..) => self.slide_end(&s),
            _ => {}
        }
    }

    fn settings_wheel(&mut self, turn: win::Wheel) {
        let Some(sw) = &mut self.settings else { return };
        let cx = Cx {
            gfx: &self.gfx,
            st: &self.st,
            motion: self.motion,
            ctx: sw.ctx,
            scale: sw.scale,
            lens: &sw.lens,
        };
        if let (Some(m), Some(p)) = (&mut sw.menu, &sw.menu_panel) {
            let _ = m.page.scroll(&cx, &p.what, None, turn);
        } else {
            let what = What::Settings(sw.page);
            let _ = sw.sheet.page.scroll(&cx, &what, None, turn);
        }
    }

    fn settings_place_caret(&mut self, f: Field, x: f32, select: bool) {
        let Some((r, size)) = self.settings.as_ref().and_then(|sw| sw.sheet.page.edit(f)) else { return };
        let sh = self.gfx.shared.clone();
        let masked = self.st.masked(f);
        let Some(t) = self.st.drafts.get_mut(&f) else { return };
        let shown = if masked { "•".repeat(t.len()) } else { t.text.clone() };
        let rtl = starts_rtl(&shown);
        let left = if self.st.rtl { r.right() - sh.typed(&shown, size, 400, rtl) } else { r.x };
        t.place(sh.char_at(&shown, size, 400, x - left, rtl), select);
        self.dirty |= topic::EDIT;
    }

    fn settings_key(&mut self, k: u16) {
        let k = VIRTUAL_KEY(k);
        self.key_used = false;
        if self.composing() {
            return;
        }
        let has_menu = self.settings.as_ref().is_some_and(|sw| sw.menu.is_some());
        let (ctrl, shift) = (win::held(VK_CONTROL), win::held(VK_SHIFT));
        match k {
            VK_ESCAPE if has_menu => {
                self.settings_close_menu();
                return;
            }
            VK_ESCAPE => {
                match self.st.field {
                    Some(f) if !self.st.draft(f).is_empty() && f == Field::Find => {
                        self.st.drafts.insert(f, TextBox::default());
                        self.dirty |= topic::EDIT;
                        self.edited(f);
                    }
                    Some(_) => self.set_field(None),
                    None => self.close_settings(),
                }
                return;
            }
            VK_RETURN => {
                if let Some(f) = self.st.field {
                    self.submit(f);
                }
                return;
            }
            _ => {}
        }
        if let Some(f) = self.st.field {
            if self.edit_key(f, k, ctrl, shift) {
                self.edited(f);
            }
        }
    }

    fn settings_char(&mut self, c: char) {
        if self.key_used || c.is_control() || (win::held(VK_CONTROL) && !win::held(VK_MENU)) {
            return;
        }
        if self.settings.as_ref().is_some_and(|sw| sw.menu.is_some()) {
            return;
        }
        if self.st.field.is_none() {
            self.set_field(Some(Field::Find));
        }
        let Some(f) = self.st.field else { return };
        self.st.drafts.entry(f).or_default().insert(c.encode_utf8(&mut [0; 4]));
        self.dirty |= topic::EDIT;
        self.edited(f);
    }

    fn settings_ime(&mut self, ime: win::Ime) {
        if self.settings.as_ref().is_some_and(|sw| sw.menu.is_some()) {
            return;
        }
        if self.st.field.is_none() {
            self.set_field(Some(Field::Find));
        }
        let Some(f) = self.st.field else { return };
        match ime {
            win::Ime::Preedit(s, cursor) => {
                self.st.drafts.entry(f).or_default().set_preedit(&s, cursor);
                self.dirty |= topic::EDIT;
            }
            win::Ime::Commit(s) => {
                let changed = !s.is_empty();
                self.st.drafts.entry(f).or_default().commit_preedit(&s);
                self.dirty |= topic::EDIT;
                if changed {
                    self.edited(f);
                }
            }
            win::Ime::End => {
                if let Some(t) = self.st.drafts.get_mut(&f) {
                    if t.preedit.take().is_some() {
                        self.dirty |= topic::EDIT;
                    }
                }
            }
        }
    }

    pub fn settings_check_focus(&mut self) {
        if self.st.field.is_some() {
            if let Some(sw) = &self.settings {
                if wins::foreground() == sw.hwnd {
                    if let Some(r) = sw.sheet.page.caret() {
                        let r = crate::surface::px(r, sw.scale);
                        win::caret(sw.hwnd, r.x as i32, r.y as i32, r.h as i32);
                    }
                }
            }
        }
    }
}
