//! The home screen, demo style: copper bars, a grid floor and the choices as
//! tiles that slide in, each with its name and what it knows right now.

use crate::help::{Screen, to565, wave};
use gh0st_app::gfx::icon::{self, IconSize};
use gh0st_app::gfx::{Canvas, Font};
use gh0st_app::prelude::*;
use zerostack_cardputer3d::demo::fx::{background, copper, panel};
use zerostack_cardputer3d::{Rgb, Surface, hsv, smooth};

pub const COLUMNS: usize = 3;
const WIDTH: i32 = 100;
const HEIGHT: i32 = 64;

pub struct Tile {
    /// A Lucide name the SDK has built in.
    pub icon: &'static str,
    pub name: String,
    /// One short line: the state behind the tile.
    pub status: String,
    /// Colour of the border and the icon.
    pub colour: Rgb,
}

/// The tile an arrow leads to.
pub fn step(selected: usize, key: Key, len: usize) -> usize {
    match key {
        Key::Right => (selected + 1) % len,
        Key::Left => (selected + len - 1) % len,
        Key::Down if selected + COLUMNS < len => selected + COLUMNS,
        Key::Up if selected >= COLUMNS => selected - COLUMNS,
        _ => selected,
    }
}

/// `text` cut to fit in `width` pixels.
fn fit(font: &Font, text: &str, width: i32) -> String {
    let mut out = text.to_owned();
    while font.measure(&out) > width && out.pop().is_some() {}
    out
}

fn centred(canvas: &mut Canvas, font: &Font, text: &str, middle: i32, base: i32, colour: Rgb) {
    let text = fit(font, text, WIDTH - 6);
    let x = middle - font.measure(&text) / 2;
    font.draw(canvas, x + 1, base + 1, &text, 0);
    font.draw(canvas, x, base, &text, to565(colour));
}

fn frame(screen: &mut Screen, x: i32, y: i32, w: i32, h: i32, colour: Rgb) {
    screen.fill_rect(x, y, w, 2, colour);
    screen.fill_rect(x, y + h - 2, w, 2, colour);
    screen.fill_rect(x, y, 2, h, colour);
    screen.fill_rect(x + w - 2, y, 2, h, colour);
}

/// `t` drives the movement, `age` the entrance of the tiles.
pub fn draw(ui: &mut Ui, tiles: &[Tile], selected: usize, t: f32, age: f32) {
    let fonts = ui.theme().f;
    let canvas = ui.canvas();
    let width = canvas.bounds().w;
    let mut screen = Screen(canvas);
    let kick = 1.0 - (t / 0.4).fract();
    background(&mut screen, t, 0.62, kick);
    copper(&mut screen, 2, 26, t);
    let title = "ZERONETCDP";
    let x = (width - fonts.big.measure(title)) / 2;
    wave(screen.0, &fonts.big, title, (x, 5), t, 2.0);
    for (i, tile) in tiles.iter().enumerate() {
        let (column, row) = ((i % COLUMNS) as i32, (i / COLUMNS) as i32);
        let arriving = 1.0 - smooth(0.0, 0.45, age - i as f32 * 0.07);
        let x = 5 + column * (WIDTH + 5);
        let y = 32 + row * (HEIGHT + 5) + (arriving * 150.0) as i32;
        if y >= screen.height() {
            continue;
        }
        let chosen = i == selected;
        let visible = HEIGHT.min(screen.height() - y);
        panel(&mut screen, x, y, WIDTH, visible, tile.colour);
        let mut bounce = 0;
        let mut name = 0xeef2f7;
        if chosen {
            let glow = hsv((t * 0.35).fract(), 0.65, 1.0);
            frame(&mut screen, x - 1, y - 1, WIDTH + 2, visible + 2, glow);
            bounce = -((t * 5.0).sin().abs() * 4.0) as i32;
            name = glow;
        }
        let middle = x + WIDTH / 2;
        icon::draw(
            screen.0,
            tile.icon,
            IconSize::Medium,
            middle - 13,
            y + 9 + bounce,
            to565(tile.colour),
        );
        centred(screen.0, &fonts.body_bold, &tile.name, middle, y + 47, name);
        centred(
            screen.0,
            &fonts.small,
            &tile.status,
            middle,
            y + 60,
            0x9aa6b8,
        );
    }
}
