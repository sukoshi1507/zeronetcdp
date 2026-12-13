//! The help, as a small demo in the family's style: stars, a grid floor,
//! copper bars, the chiptune and the CardputerZero in 3D showing each gesture,
//! all drawn and synthesised by code (`zerostack-cardputer3d`). It animates
//! only while it is on screen.

use gh0st_app::gfx::{Canvas, Color, Font, Rect};
use gh0st_app::prelude::*;
use std::f32::consts::TAU;
use zerostack_cardputer3d::cardputer::{device_top, ports_edge};
use zerostack_cardputer3d::chiptune::{Music, Track};
use zerostack_cardputer3d::demo::fx::{background, copper, panel, wave_glyphs};
use zerostack_cardputer3d::demo::starfield::Starfield;
use zerostack_cardputer3d::{Camera, Rgb, Scene, Surface, V3, Xf, smooth, v3};

const MUSIC: &str = "zeronetcdp.music";
/// Between two frames.
const FRAME_MS: u64 = 70;
pub const PAGES: usize = 6;

/// Where the slider and the network port are on the ports edge of the model.
const SLIDER: (f32, f32) = (-1.0, 0.255);
const NETWORK: (f32, f32) = (1.15, -0.05);
/// The face of that edge.
const FACE: f32 = -0.36;

/// One RGB565 pixel from 0xRRGGBB, what the crate draws in.
pub(crate) fn to565(c: Rgb) -> Color {
    ((c >> 8 & 0xf800) | (c >> 5 & 0x07e0) | (c >> 3 & 0x001f)) as Color
}

pub(crate) struct Screen<'a>(pub(crate) &'a mut Canvas);

impl Screen<'_> {
    fn inside(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.0.bounds().w && y < self.0.bounds().h
    }
}

impl Surface for Screen<'_> {
    fn width(&self) -> i32 {
        self.0.bounds().w
    }

    fn height(&self) -> i32 {
        self.0.bounds().h
    }

    fn set(&mut self, x: i32, y: i32, c: Rgb) {
        if self.inside(x, y) {
            self.0.set(x, y, to565(c));
        }
    }

    fn get(&self, x: i32, y: i32) -> Option<Rgb> {
        self.inside(x, y).then(|| {
            let c = u32::from(self.0.get(x, y));
            let (r, g, b) = (c >> 11 & 31, c >> 5 & 63, c & 31);
            (r << 3 | r >> 2) << 16 | (g << 2 | g >> 4) << 8 | (b << 3 | b >> 2)
        })
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgb) {
        self.0.fill(Rect::new(x, y, w, h), to565(c));
    }
}

struct Text {
    title: &'static str,
    lines: &'static [&'static str],
}

const fn text(title: &'static str, lines: &'static [&'static str]) -> Text {
    Text { title, lines }
}

const FRENCH: [Text; PAGES] = [
    text("ZERONETCDP", &["Quel switch ? Quel port ?", "Quel VLAN ?"]),
    text(
        "1  HUB",
        &[
            "Interrupteur sur HUB, à l'opposé",
            "de l'écran. Sinon, pas de réseau.",
        ],
    ),
    text(
        "2  CABLE",
        &["Câble du switch dans la prise", "réseau (100 Mb/s)."],
    ),
    text(
        "3  ECOUTER",
        &[
            "30 à 60 s : le switch apparaît.",
            "Entrée : port, VLAN, détails.",
        ],
    ),
    text(
        "TOUCHES",
        &[
            "n réseau      t outils",
            "s segment     j journal",
            "p port   h aide   l langue",
            "w radar Wi-Fi/BT",
        ],
    ),
    text(
        "PRUDENCE",
        &[
            "La découverte n'émet rien.",
            "Sonde DHCP et outils émettent :",
            "réseau autorisé seulement.",
        ],
    ),
];

const ENGLISH: [Text; PAGES] = [
    text("ZERONETCDP", &["Which switch? Which port?", "Which VLAN?"]),
    text(
        "1  HUB",
        &[
            "Slider on HUB, away from the",
            "screen. Otherwise, no network.",
        ],
    ),
    text(
        "2  CABLE",
        &["The switch cable goes in the", "network port (100 Mb/s)."],
    ),
    text(
        "3  LISTEN",
        &[
            "30 to 60 s: the switch shows up.",
            "Enter: port, VLAN, details.",
        ],
    ),
    text(
        "KEYS",
        &[
            "n network     t tools",
            "s segment     j history",
            "p port   h help   l language",
            "w Wi-Fi/BT radar",
        ],
    ),
    text(
        "CARE",
        &[
            "Discovery sends nothing.",
            "DHCP probe and tools do send:",
            "only on a network you may test.",
        ],
    ),
];

fn scroller(french: bool) -> &'static str {
    if french {
        "ZERONETCDP SALUE LA ZEROSTACK ... BRANCHE, ECOUTE, TROUVE TON PORT ... "
    } else {
        "ZERONETCDP GREETS THE ZEROSTACK ... PLUG, LISTEN, FIND YOUR PORT ... "
    }
}

/// Letters on a sine wave; those an edge would cut are left out.
pub(crate) fn wave(canvas: &mut Canvas, font: &Font, text: &str, at: (i32, i32), t: f32, amp: f32) {
    let width = canvas.bounds().w;
    let (glyphs, _) = wave_glyphs(text, at.0, at.1, t, amp, 0.0, |s| font.measure(s));
    for g in &glyphs {
        if g.x >= 0 && g.x + font.measure(&g.ch) < width {
            let base = g.y + font.cap();
            font.draw(canvas, g.x + 1, base + 1, &g.ch, 0);
            font.draw(canvas, g.x, base, &g.ch, to565(g.color));
        }
    }
}

/// The unit lying flat, turning by `yaw`.
fn unit(screen: &mut Screen, yaw: f32, dist: f32, cy: f32) {
    let camera = Camera {
        yaw: 0.0,
        pitch: 0.0,
        pivot: V3::default(),
        dist,
        focal: 150.0,
        cx: 160.0,
        cy,
    };
    let mut scene = Scene::new(camera);
    let model = Xf {
        yaw,
        pitch: -0.85,
        roll: 0.0,
        pos: V3::default(),
    };
    device_top(&mut scene, &model, 0x37e0a0);
    scene.paint(screen);
}

/// A frame around a spot of the ports edge, blinking.
fn mark(
    screen: &mut Screen,
    scene: &Scene,
    model: &Xf,
    spot: (f32, f32),
    half: (i32, i32),
    t: f32,
) {
    if (t * 3.0).fract() > 0.7 {
        return;
    }
    let (x, y) = scene.screen(model, v3(spot.0, spot.1, FACE - 0.1));
    let (w, h) = half;
    let yellow = 0xffd23d;
    for grow in 0..2 {
        let (w, h) = (w + grow, h + grow);
        screen.fill_rect(x - w, y - h, 2 * w + 1, 1, yellow);
        screen.fill_rect(x - w, y + h, 2 * w + 1, 1, yellow);
        screen.fill_rect(x - w, y - h, 1, 2 * h + 1, yellow);
        screen.fill_rect(x + w, y - h, 1, 2 * h + 1, yellow);
    }
}

/// What the ports edge shows: the slider moving to HUB, or the cable going in.
enum Gesture {
    Slider,
    Cable,
}

fn ports(canvas: &mut Canvas, font: &Font, gesture: &Gesture, t: f32) {
    let camera = Camera {
        yaw: 0.0,
        pitch: 0.0,
        pivot: V3::default(),
        dist: 3.55,
        focal: 150.0,
        cx: 160.0,
        cy: 87.0,
    };
    let model = Xf {
        // A gentle sway shows it is a solid, without hiding the face.
        yaw: (t * 0.8).sin() * 0.16,
        pitch: -0.08,
        roll: 0.0,
        pos: V3::default(),
    };
    let cycle = t % 3.2;
    // 1 is the USB (CM0) end, near the screen; 0 is HUB.
    let slide = match gesture {
        Gesture::Slider => 1.0 - smooth(0.6, 1.6, cycle),
        Gesture::Cable => 0.0,
    };
    let mut screen = Screen(canvas);
    let mut scene = Scene::new(camera);
    ports_edge(&mut scene, &model, slide);
    scene.paint(&mut screen);
    match gesture {
        Gesture::Slider => {
            mark(&mut screen, &scene, &model, SLIDER, (22, 7), t);
            // Between the slider and the network port, clear of both.
            let (x, y) = scene.screen(&model, v3(0.05, SLIDER.1 - 0.05, FACE));
            let label = if slide < 0.5 { "HUB" } else { "USB" };
            let colour = if slide < 0.5 { 0x7fd48a } else { 0xff8a4d };
            let w = font.measure(label);
            screen.fill_rect(x - w / 2 - 3, y - 11, w + 6, 14, 0x0b0c10);
            font.draw(screen.0, x - w / 2, y, label, to565(colour));
        }
        Gesture::Cable => {
            // The plug slides in front of the port from the side, then goes in.
            let away = (1.0 - smooth(0.3, 2.0, cycle)) * 1.5;
            let mut plug = Scene::new(camera);
            if away > 0.05 {
                let at = |dx: f32| v3(NETWORK.0 + away + dx, NETWORK.1, FACE - 0.3);
                plug.cuboid(at(0.0), v3(0.56, 0.34, 0.30), 0xe8e0c8, &model);
                plug.cuboid(at(0.40), v3(0.34, 0.18, 0.18), 0x2c6fe0, &model);
            } else {
                // In: only the back of the plug and its cable stand out.
                let at = |dz: f32| v3(NETWORK.0, NETWORK.1, FACE + dz);
                plug.cuboid(at(-0.10), v3(0.54, 0.32, 0.12), 0xe8e0c8, &model);
                plug.cuboid(at(-0.34), v3(0.22, 0.20, 0.36), 0x2c6fe0, &model);
                // The link light, once the cable is in.
                mark(&mut screen, &scene, &model, NETWORK, (20, 14), t);
            }
            plug.paint(&mut screen);
        }
    }
}

pub struct Help {
    french: bool,
    /// False keeps the machine silent, whatever the setting says (tests).
    sound: bool,
    music_on: bool,
    music: Option<Music>,
    page: usize,
    /// Frames shown, the demo's clock.
    ticks: u32,
    frames: Option<Timer>,
}

impl Help {
    pub fn new(french: bool, sound: bool) -> Help {
        Help {
            french,
            sound,
            music_on: true,
            music: None,
            page: 0,
            ticks: 0,
            frames: None,
        }
    }

    /// Seconds into the demo.
    fn time(&self) -> f32 {
        self.ticks as f32 * FRAME_MS as f32 / 1000.0
    }

    fn play(&mut self) {
        self.music = if self.sound && self.music_on {
            Music::start(Track::Demo, self.time())
        } else {
            None
        };
    }

    fn turn(&mut self, by: usize) {
        self.page = (self.page + by) % PAGES;
    }
}

impl Page for Help {
    fn title(&self) -> &str {
        if self.french { "Aide" } else { "Help" }
    }

    fn bars(&self) -> Bars {
        Bars::none()
    }

    fn start(&mut self, cx: &mut Cx) {
        self.music_on = cx.settings().get_bool(MUSIC).unwrap_or(true);
        self.ticks = 0;
        self.frames = Some(cx.every(FRAME_MS));
        self.play();
    }

    fn timer(&mut self, _: Timer, cx: &mut Cx) {
        self.ticks = self.ticks.wrapping_add(1);
        cx.redraw();
    }

    /// Behind another app: no frames, no sound.
    fn front(&mut self, front: bool, cx: &mut Cx) {
        if let Some(timer) = self.frames.take() {
            cx.cancel(timer);
        }
        if front {
            self.frames = Some(cx.every(FRAME_MS));
            self.play();
        } else {
            self.music = None;
        }
    }

    fn stop(&mut self, _: &mut Cx) {
        self.music = None;
    }

    fn key(&mut self, key: Key, cx: &mut Cx) {
        match key {
            Key::Right | Key::Enter | Key::Down => self.turn(1),
            Key::Left | Key::Up => self.turn(PAGES - 1),
            Key::Char('m') => {
                self.music_on = !self.music_on;
                cx.settings().set_bool(MUSIC, self.music_on);
                self.play();
            }
            _ => {}
        }
    }

    fn draw(&self, ui: &mut Ui) {
        let t = self.time();
        let fonts = ui.theme().f;
        let canvas = ui.canvas();
        let (w, h) = (canvas.bounds().w, canvas.bounds().h);
        let page = &if self.french { FRENCH } else { ENGLISH }[self.page];

        let mut screen = Screen(canvas);
        if self.page.is_multiple_of(2) {
            let kick = 1.0 - (t / 0.4).fract();
            background(&mut screen, t, 0.45 + self.page as f32 * 0.09, kick);
        } else {
            Starfield {
                count: 90,
                speed: 0.25,
                centre: (w / 2, h / 2),
                sky: 0x03060f,
                star: 0xdfe8ff,
            }
            .draw(&mut screen, t);
        }
        copper(&mut screen, 2, 26, t);
        match self.page {
            0 => unit(&mut screen, (t * 0.7) % TAU, 4.6, 74.0),
            1 => ports(screen.0, &fonts.small, &Gesture::Slider, t),
            2 => ports(screen.0, &fonts.small, &Gesture::Cable, t),
            3 => unit(&mut screen, (t * 0.5).sin() * 0.35, 4.6, 72.0),
            _ => {}
        }

        let title_w = fonts.big.measure(page.title);
        wave(
            screen.0,
            &fonts.big,
            page.title,
            ((w - title_w) / 2, 6),
            t,
            2.0,
        );
        let lines = page.lines.len() as i32;
        let top = h - 18 - lines * 17;
        panel(&mut screen, 8, top - 4, w - 16, lines * 17 + 6, 0x37e0a0);
        let white = to565(0xeef2f7);
        for (i, line) in page.lines.iter().enumerate() {
            fonts
                .small
                .draw(screen.0, 16, top + 11 + i as i32 * 17, line, white);
        }
        if self.page == 0 {
            // The greetings cross the screen, then start again.
            let message = scroller(self.french);
            let length = fonts.body_bold.measure(message);
            let x = w - (t * 60.0) as i32 % (length + w);
            wave(screen.0, &fonts.body_bold, message, (x, 106), t * 1.4, 3.0);
        }
        let hint = format!(
            "< >  {}/{PAGES}   m {}   Esc",
            self.page + 1,
            if self.french { "musique" } else { "music" }
        );
        let hint_w = fonts.small.measure(&hint);
        fonts
            .small
            .draw(screen.0, (w - hint_w) / 2, h - 3, &hint, to565(0x9aa6b8));
    }
}
